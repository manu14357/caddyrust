//! Lay out paragraph text (MTEXT): line breaks, alignment, columns, tabs and
//! stacked fractions, with the advances of the font that draws it.
//!
//! Positions are in the plane of the text, from its insertion point, x along
//! the writing direction and y up.

use crate::entities::mtext_format::{
    MTextColor, MTextLineAlignment, MTextLineSpacing, MTextParagraph, MTextParagraphAlignment,
    MTextScalar, StackingType, TabStop,
};
use crate::entities::{LineSpacingStyle, MText};
use crate::types::Color;

/// What to draw, and the size of the whole.
pub(crate) struct Layout {
    pub parts: Vec<Part>,
    pub width: f64,
    pub height: f64,
    /// Whether a line was broken to keep to the width of the text.
    pub wrapped: bool,
}

pub(crate) enum Part {
    Run {
        text: String,
        x: f64,
        y: f64,
        height: f64,
        width_factor: f64,
        /// Slant in radians, where the text sets one itself.
        oblique: Option<f64>,
        color: Option<Color>,
    },
    /// A line along or through the text, or the bar of a fraction.
    Rule {
        from: [f64; 2],
        to: [f64; 2],
        color: Option<Color>,
    },
}

/// Default distance between tab stops, in text heights.
const TAB: f64 = 4.0;

#[derive(Clone, PartialEq)]
struct Look {
    height: f64,
    width_factor: f64,
    oblique: Option<f64>,
    color: Option<Color>,
    align: MTextLineAlignment,
    under: bool,
    over: bool,
    through: bool,
}

#[derive(Clone)]
enum Content {
    Text(String),
    /// Blanks, where a line can be broken.
    Glue(String),
    Tab,
    Stack {
        upper: String,
        lower: String,
        upper_width: f64,
        lower_width: f64,
        kind: StackingType,
    },
}

#[derive(Clone)]
struct Piece {
    content: Content,
    look: Look,
    width: f64,
}

struct Line<'p> {
    pieces: Vec<Piece>,
    paragraph: &'p MTextParagraph,
    /// First and last line of its paragraph.
    first: bool,
    last: bool,
    height: f64,
}

/// Characters a line can be broken before and after without a blank.
fn breaks_anywhere(ch: char) -> bool {
    matches!(ch as u32, 0x2E80..=0x9FFF | 0xAC00..=0xD7AF | 0xF900..=0xFAFF | 0xFF00..=0xFFEF)
}

/// Lay out `mtext`. `style_width` is the width factor of its text style,
/// `squeeze` a further factor for every letter, and `measure` the advance of a
/// text in text heights.
pub(crate) fn lay_out(
    mtext: &MText,
    style_width: f64,
    squeeze: f64,
    measure: &mut dyn FnMut(&str) -> f64,
) -> Layout {
    let document = crate::entities::mtext_format::parse_mtext(&mtext.value, true);
    let base = if mtext.height > 0.0 { mtext.height } else { 1.0 };
    let columns = &mtext.column_data;
    let in_columns = columns.column_type != 0 && columns.width > 0.0;
    let limit = if in_columns {
        columns.width
    } else {
        mtext.rectangle_width.max(0.0)
    };

    let mut lines: Vec<Line> = Vec::new();
    let mut current_height = base;
    let mut wrapped = false;
    for paragraph in &document.paragraphs {
        let pieces = pieces_of(paragraph, base, style_width, squeeze, measure);
        let margins = Margins::of(paragraph, base);
        let start = lines.len();
        let mut line: Vec<Piece> = Vec::new();
        let mut x = margins.first;
        let mut groups = pieces.into_iter().peekable();
        while let Some(piece) = groups.next() {
            // A word: everything up to the next place to break.
            let mut word = vec![piece];
            if matches!(word[0].content, Content::Text(_) | Content::Stack { .. }) {
                while let Some(next) = groups.peek() {
                    let joined = match (&word.last().unwrap().content, &next.content) {
                        (Content::Text(a), Content::Text(b)) => {
                            !a.ends_with(breaks_anywhere) && !b.starts_with(breaks_anywhere)
                        }
                        (_, Content::Glue(_) | Content::Tab) => false,
                        _ => true,
                    };
                    if !joined {
                        break;
                    }
                    word.extend(groups.next());
                }
            }
            let width: f64 = word.iter().map(|piece| piece.width).sum();
            let blank = matches!(word[0].content, Content::Glue(_) | Content::Tab);
            let has_ink = line
                .iter()
                .any(|piece| !matches!(piece.content, Content::Glue(_) | Content::Tab));
            if limit > 0.0 && has_ink && !blank && x + width > limit - margins.right + 1e-6 * base {
                wrapped = true;
                lines.push(Line::new(std::mem::take(&mut line), paragraph, current_height));
                x = margins.left;
            }
            if matches!(word[0].content, Content::Tab) {
                x = next_stop(x, paragraph, base).0;
            } else {
                // Blanks at a line break belong to neither line.
                if blank && line.is_empty() && lines.len() > start {
                    continue;
                }
                x += width;
            }
            line.extend(word);
        }
        if let Some(piece) = line.last() {
            current_height = piece.look.height;
        } else if let Some(height) = paragraph.end_properties.height {
            current_height = scaled(height, base);
        }
        lines.push(Line::new(line, paragraph, current_height));
        lines[start].first = true;
        lines.last_mut().unwrap().last = true;
    }
    // A last empty paragraph adds nothing below the text.
    while lines.len() > 1 && lines.last().is_some_and(|line| line.pieces.is_empty()) {
        lines.pop();
    }

    place(mtext, lines, base, limit, in_columns, wrapped)
}

fn scaled(height: MTextScalar, base: f64) -> f64 {
    let value = match height {
        MTextScalar::Factor(factor) => base * factor,
        MTextScalar::Absolute(value) => value,
    };
    if value.is_finite() && value > 0.0 {
        value
    } else {
        base
    }
}

struct Margins {
    first: f64,
    left: f64,
    right: f64,
}

impl Margins {
    fn of(paragraph: &MTextParagraph, base: f64) -> Self {
        let properties = &paragraph.properties;
        let left = properties.left_margin.unwrap_or(0.0) * base;
        Margins {
            first: left + properties.first_line_indent.unwrap_or(0.0) * base,
            left,
            right: properties.right_margin.unwrap_or(0.0) * base,
        }
    }
}

/// The tab stop after `x`, and where the text goes: 0 begins there, 1 ends
/// there, 0.5 has its middle there.
fn next_stop(x: f64, paragraph: &MTextParagraph, base: f64) -> (f64, f64) {
    let beyond = x + 1e-6 * base;
    let own = paragraph
        .properties
        .tab_stops
        .iter()
        .map(|stop| {
            let share = match stop {
                TabStop::Left(_) => 0.0,
                TabStop::Center(_) => 0.5,
                _ => 1.0,
            };
            (stop.position() * base, share)
        })
        .filter(|(position, _)| *position > beyond)
        .min_by(|a, b| a.0.total_cmp(&b.0));
    own.unwrap_or_else(|| (((beyond / (TAB * base)).floor() + 1.0) * TAB * base, 0.0))
}

fn pieces_of(
    paragraph: &MTextParagraph,
    base: f64,
    style_width: f64,
    squeeze: f64,
    measure: &mut dyn FnMut(&str) -> f64,
) -> Vec<Piece> {
    let mut pieces = Vec::new();
    for span in &paragraph.spans {
        let properties = &span.properties;
        let look = Look {
            height: properties.height.map_or(base, |height| scaled(height, base)),
            width_factor: properties.width_factor.unwrap_or(style_width).max(1e-9) * squeeze,
            oblique: properties.oblique_angle.map(f64::to_radians),
            color: properties
                .color_rgb
                .map(|(r, g, b)| Color::Rgb { r, g, b })
                .or_else(|| properties.color.and_then(color_of)),
            align: properties.line_align.unwrap_or_default(),
            under: properties.underline(),
            over: properties.overline(),
            through: properties.strikethrough(),
        };
        let symbols = properties
            .font
            .as_ref()
            .is_some_and(|font| super::text_draw::is_symbol_font(&font.name));
        let spell = |text: &str| {
            if symbols {
                super::text_draw::symbols(text)
            } else {
                text.to_string()
            }
        };
        let scale = look.height * look.width_factor;
        if let Some(stack) = &span.stacking {
            let part = |text: &str| spell(&super::text_draw::control_codes(text.trim()).0);
            let (upper, lower) = (part(&stack.numerator), part(&stack.denominator));
            let (upper_width, lower_width) = (measure(&upper) * scale, measure(&lower) * scale);
            let width = match stack.stacking_type {
                StackingType::Diagonal => upper_width + lower_width + 0.5 * look.height,
                _ => upper_width.max(lower_width),
            };
            pieces.push(Piece {
                content: Content::Stack {
                    upper,
                    lower,
                    upper_width,
                    lower_width,
                    kind: stack.stacking_type,
                },
                look,
                width,
            });
            continue;
        }
        let text = spell(&span.text);
        let mut rest = text.as_str();
        while let Some(ch) = rest.chars().next() {
            let blank = |ch: char| ch == ' ';
            let length = if ch == '\t' {
                1
            } else if blank(ch) {
                rest.find(|ch| !blank(ch)).unwrap_or(rest.len())
            } else if breaks_anywhere(ch) {
                ch.len_utf8()
            } else {
                rest.find(|ch| blank(ch) || ch == '\t' || breaks_anywhere(ch))
                    .unwrap_or(rest.len())
            };
            let (part, after) = rest.split_at(length);
            rest = after;
            pieces.push(Piece {
                width: if ch == '\t' { 0.0 } else { measure(part) * scale },
                content: match ch {
                    '\t' => Content::Tab,
                    ' ' => Content::Glue(part.to_string()),
                    _ => Content::Text(part.to_string()),
                },
                look: look.clone(),
            });
        }
    }
    pieces
}

fn color_of(color: MTextColor) -> Option<Color> {
    match color {
        MTextColor::Index(index) => Some(Color::from_index(index as i16)),
        MTextColor::TrueColor(value) => Some(Color::from_true_color_value(value as i32)),
        MTextColor::ByLayer => Some(Color::ByLayer),
        MTextColor::ByBlock => Some(Color::ByBlock),
        MTextColor::None => None,
    }
}

impl<'p> Line<'p> {
    fn new(mut pieces: Vec<Piece>, paragraph: &'p MTextParagraph, empty_height: f64) -> Self {
        while matches!(pieces.last(), Some(Piece { content: Content::Glue(_), .. })) {
            pieces.pop();
        }
        let height = pieces
            .iter()
            .map(|piece| piece.look.height)
            .fold(None, |tallest: Option<f64>, height| {
                Some(tallest.map_or(height, |tallest| tallest.max(height)))
            })
            .unwrap_or(empty_height);
        Line {
            pieces,
            paragraph,
            first: false,
            last: false,
            height,
        }
    }

    /// How far stacked text reaches above the tallest letter and below the
    /// baseline.
    fn overhang(&self) -> (f64, f64) {
        self.pieces.iter().fold((0.0, 0.0), |(up, down): (f64, f64), piece| {
            let Content::Stack { kind, .. } = piece.content else {
                return (up, down);
            };
            let bottom = stack_bottom(&piece.look, kind, self.height);
            let top = bottom + stack_height(&piece.look, kind);
            (up.max(top - self.height), down.max(-bottom))
        })
    }
}

/// Space between the two texts of a stack, in their height.
fn stack_gap(kind: StackingType) -> f64 {
    match kind {
        StackingType::Horizontal => 0.5,
        _ => 0.25,
    }
}

fn stack_height(look: &Look, kind: StackingType) -> f64 {
    look.height * (2.0 + stack_gap(kind))
}

fn stack_bottom(look: &Look, kind: StackingType, line: f64) -> f64 {
    let total = stack_height(look, kind);
    match look.align {
        MTextLineAlignment::Bottom => 0.0,
        MTextLineAlignment::Middle => (line - total) * 0.5,
        MTextLineAlignment::Top => line - total,
    }
}

fn place(
    mtext: &MText,
    lines: Vec<Line>,
    base: f64,
    limit: f64,
    in_columns: bool,
    wrapped: bool,
) -> Layout {
    let columns = &mtext.column_data;
    let exact = mtext.line_spacing_style == LineSpacingStyle::Exactly;
    let factor = if mtext.line_spacing_factor > 0.0 {
        mtext.line_spacing_factor
    } else {
        1.0
    };

    // Positions of the pieces in their lines, and the widths of the lines.
    let mut widest: f64 = 0.0;
    let mut placed = Vec::with_capacity(lines.len());
    for line in &lines {
        let margins = Margins::of(line.paragraph, base);
        let mut x = if line.first { margins.first } else { margins.left };
        let start = x;
        let mut at = Vec::with_capacity(line.pieces.len());
        for (index, piece) in line.pieces.iter().enumerate() {
            if matches!(piece.content, Content::Tab) {
                let (stop, share) = next_stop(x, line.paragraph, base);
                let following: f64 = line.pieces[index + 1..]
                    .iter()
                    .take_while(|piece| !matches!(piece.content, Content::Tab))
                    .map(|piece| piece.width)
                    .sum();
                at.push(x);
                x = (stop - following * share).max(x);
                continue;
            }
            at.push(x);
            x += piece.width;
        }
        widest = widest.max(x);
        placed.push((start, x, at));
    }
    let box_width = if limit > 0.0 { limit } else { widest };

    // Baselines, measured down from the top of the text, column by column.
    let mut baselines = Vec::with_capacity(lines.len());
    let (mut column, mut depth, mut tallest) = (0usize, 0.0_f64, 0.0_f64);
    let mut fresh = true;
    let mut below = 0.0;
    for line in &lines {
        let spacing = line.paragraph.properties.line_spacing.unwrap_or_default();
        let (up, down) = line.overhang();
        let pitch = match spacing {
            MTextLineSpacing::Default if exact => spacing.line_pitch(base, factor),
            _ => spacing.line_pitch(line.height, factor) + up + below,
        };
        let before = line
            .first
            .then(|| line.paragraph.properties.spacing_before_distance(base))
            .flatten()
            .unwrap_or(0.0);
        let mut baseline = if fresh {
            spacing.baseline_offset(line.height) + up
        } else {
            depth + pitch + before
        };
        let room = if in_columns {
            columns
                .heights
                .get(column)
                .copied()
                .filter(|height| *height > 0.0)
                .or(mtext.rectangle_height.filter(|height| *height > 0.0))
        } else {
            None
        };
        let full = room.is_some_and(|room| baseline + down > room + 0.1 * line.height)
            && (column + 1 < columns.column_count.max(1) as usize || columns.auto_height);
        if !fresh && in_columns && (full || (line.first && line.paragraph.starts_column)) {
            column += 1;
            baseline = spacing.baseline_offset(line.height) + up;
        }
        fresh = false;
        baselines.push((column, baseline));
        tallest = tallest.max(baseline + down);
        depth = baseline
            + line
                .last
                .then(|| line.paragraph.properties.spacing_after_distance(base))
                .flatten()
                .unwrap_or(0.0);
        below = down;
    }

    let column_count = baselines.last().map_or(1, |(column, _)| column + 1);
    let step = box_width + columns.gutter.max(0.0);
    let total_width = step * (column_count - 1) as f64 + box_width;
    let attachment = mtext.attachment_point as i32;
    let side = (attachment - 1).rem_euclid(3);
    let row = (attachment - 1).div_euclid(3).clamp(0, 2);
    let left = -total_width * 0.5 * side as f64;
    let top = tallest * 0.5 * row as f64;

    let mut parts = Vec::new();
    for ((line, (start, end, at)), (column, baseline)) in
        lines.into_iter().zip(placed).zip(baselines)
    {
        let side = match line.paragraph.properties.alignment.unwrap_or_default() {
            MTextParagraphAlignment::Default => side,
            MTextParagraphAlignment::Center => 1,
            MTextParagraphAlignment::Right => 2,
            _ => 0,
        };
        let right = Margins::of(line.paragraph, base).right;
        let column = if columns.flow_reversed {
            column_count - 1 - column
        } else {
            column
        };
        let free = box_width - right - end + start;
        let shift = left
            + step * column as f64
            + match side {
                0 => 0.0,
                1 => free * 0.5 - start,
                _ => free - start,
            };
        emit_line(&line, &at, shift, top - baseline, &mut parts);
    }
    Layout {
        parts,
        width: widest,
        height: tallest,
        wrapped,
    }
}

fn emit_line(line: &Line, at: &[f64], shift: f64, baseline: f64, parts: &mut Vec<Part>) {
    let mut index = 0;
    while index < line.pieces.len() {
        let piece = &line.pieces[index];
        let look = &piece.look;
        let x = shift + at[index];
        let run = |text: String, x: f64, y: f64| Part::Run {
            text,
            x,
            y,
            height: look.height,
            width_factor: look.width_factor,
            oblique: look.oblique,
            color: look.color,
        };
        match &piece.content {
            Content::Tab => index += 1,
            Content::Stack {
                upper,
                lower,
                upper_width,
                lower_width,
                kind,
            } => {
                let bottom = baseline + stack_bottom(look, *kind, line.height);
                let raised = bottom + look.height * (1.0 + stack_gap(*kind));
                let (upper_x, lower_x) = match kind {
                    StackingType::Horizontal => (
                        (piece.width - upper_width) * 0.5,
                        (piece.width - lower_width) * 0.5,
                    ),
                    StackingType::Diagonal => (0.0, upper_width + 0.5 * look.height),
                    _ => (0.0, 0.0),
                };
                if !upper.is_empty() {
                    parts.push(run(upper.clone(), x + upper_x, raised));
                }
                if !lower.is_empty() {
                    parts.push(run(lower.clone(), x + lower_x, bottom));
                }
                let bar = match kind {
                    StackingType::Horizontal => {
                        let y = bottom + look.height * (1.0 + stack_gap(*kind) * 0.5);
                        Some(([x, y], [x + piece.width, y]))
                    }
                    StackingType::Diagonal => {
                        let foot = x + upper_width;
                        Some((
                            [foot, bottom],
                            [foot + 0.4 * look.height, raised + look.height],
                        ))
                    }
                    _ => None,
                };
                if let Some((from, to)) = bar {
                    parts.push(Part::Rule {
                        from,
                        to,
                        color: look.color,
                    });
                }
                index += 1;
            }
            Content::Text(_) | Content::Glue(_) => {
                // Neighbours that look the same are one run.
                let mut text = String::new();
                let mut end = x;
                while let Some(next) = line.pieces.get(index) {
                    let (Content::Text(part) | Content::Glue(part)) = &next.content else {
                        break;
                    };
                    if next.look != *look {
                        break;
                    }
                    text.push_str(part);
                    end = shift + at[index] + next.width;
                    index += 1;
                }
                let y = baseline
                    + match look.align {
                        MTextLineAlignment::Bottom => 0.0,
                        MTextLineAlignment::Middle => (line.height - look.height) * 0.5,
                        MTextLineAlignment::Top => line.height - look.height,
                    };
                for (on, height) in [(look.under, -0.2), (look.over, 1.2), (look.through, 0.5)] {
                    if on {
                        let y = y + height * look.height;
                        parts.push(Part::Rule {
                            from: [x, y],
                            to: [end, y],
                            color: look.color,
                        });
                    }
                }
                if !text.trim().is_empty() {
                    parts.push(run(text, x, y));
                }
            }
        }
    }
}
