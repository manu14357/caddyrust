//! Place SHX strokes for a single-line label.

use std::borrow::Cow;

use crate::types::{Matrix3, Transform, Vector2, Vector3};

use super::shx::ShapeFont;

#[derive(Clone)]
pub(crate) struct GlyphLabel<'a> {
    pub text: Cow<'a, str>,
    pub shape_number: Option<u16>,
    pub insertion: Vector3,
    pub alignment: Vector3,
    pub use_alignment: bool,
    pub height: f64,
    pub rotation: f64,
    pub width_factor: f64,
    pub oblique: f64,
    pub horizontal: u8,
    pub vertical: u8,
    pub normal: Vector3,
    pub backward: bool,
    pub upside_down: bool,
}

impl GlyphLabel<'_> {
    /// Text between two points: *aligned* (3) keeps the proportions of the
    /// letters, *fit* (5) their height.
    fn spans_two_points(&self) -> bool {
        matches!(self.horizontal, 3 | 5)
            && self.use_alignment
            && (self.alignment - self.insertion).length() > 1e-9
    }
}

/// The lines a control code draws along text.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum Rule {
    Under,
    Over,
    Through,
}

impl Rule {
    /// Height of the line above the baseline, in text heights.
    fn height(self) -> f64 {
        match self {
            Rule::Under => -0.2,
            Rule::Over => 1.2,
            Rule::Through => 0.5,
        }
    }
}

/// Single-line text without its control codes, and the lines along it as
/// ranges of characters.
///
/// `%%d`, `%%p` and `%%c` are the degree, plus-minus and diameter signs,
/// `%%nnn` is a character code and `%%%` a percent sign; `%%u`, `%%o` and
/// `%%k` switch underlining, overlining and striking through on and off.
/// `\U+XXXX` is a Unicode character.
pub(crate) fn control_codes(text: &str) -> (Cow<'_, str>, Vec<(Rule, usize, usize)>) {
    if !text.contains("%%") && !text.contains("\\U+") {
        return (Cow::Borrowed(text), Vec::new());
    }
    let mut out = String::with_capacity(text.len());
    let mut rules = Vec::new();
    let mut open: [Option<usize>; 3] = [None; 3];
    let mut count = 0;
    let mut rest = text;
    while let Some(ch) = rest.chars().next() {
        let hex = rest
            .strip_prefix("\\U+")
            .and_then(|code| code.get(..4))
            .and_then(|code| u32::from_str_radix(code, 16).ok())
            .and_then(char::from_u32);
        if let Some(symbol) = hex {
            out.push(symbol);
            count += 1;
            rest = &rest[7..];
            continue;
        }
        let Some(code) = rest.strip_prefix("%%") else {
            out.push(ch);
            count += 1;
            rest = &rest[ch.len_utf8()..];
            continue;
        };
        let digits = code.bytes().take(3).take_while(u8::is_ascii_digit).count();
        let letter = code.chars().next().map(|ch| ch.to_ascii_lowercase());
        let symbol = match letter {
            Some('d') => Some('\u{00B0}'),
            Some('p') => Some('\u{00B1}'),
            Some('c') => Some('\u{2300}'),
            Some('%') => Some('%'),
            _ if digits == 3 => code[..3].parse().ok().and_then(char::from_u32),
            _ => None,
        };
        let toggled = match letter {
            Some('u') => Some((0, Rule::Under)),
            Some('o') => Some((1, Rule::Over)),
            Some('k') => Some((2, Rule::Through)),
            _ => None,
        };
        if let Some(symbol) = symbol {
            out.push(symbol);
            count += 1;
            rest = &code[if digits == 3 { 3 } else { 1 }..];
        } else if let Some((slot, rule)) = toggled {
            match open[slot].take() {
                Some(from) => rules.push((rule, from, count)),
                None => open[slot] = Some(count),
            }
            rest = &code[1..];
        } else {
            out.push_str("%%");
            count += 2;
            rest = code;
        }
    }
    for (slot, rule) in [Rule::Under, Rule::Over, Rule::Through].into_iter().enumerate() {
        if let Some(from) = open[slot] {
            rules.push((rule, from, count));
        }
    }
    rules.retain(|(_, from, to)| to > from);
    (Cow::Owned(out), rules)
}

/// Whether a font file or typeface holds tolerancing symbols in the place of
/// the lower-case letters, as `gdt.shx`, `amgdt.shx` and AIGDT do.
pub(crate) fn is_symbol_font(name: &str) -> bool {
    name.to_ascii_lowercase().contains("gdt")
}

/// `text`, written for a tolerancing font, in Unicode.
pub(crate) fn symbols(text: &str) -> String {
    text.chars()
        .map(|ch| match ch {
            'a' => '\u{2220}', // angularity
            'b' => '\u{27C2}', // perpendicularity
            'c' => '\u{23E5}', // flatness
            'd' => '\u{2313}', // profile of a surface
            'e' => '\u{25CB}', // circularity
            'f' => '\u{2225}', // parallelism
            'g' => '\u{232D}', // cylindricity
            'h' => '\u{2197}', // circular runout
            'i' => '\u{232F}', // symmetry
            'j' => '\u{2316}', // position
            'k' => '\u{2312}', // profile of a line
            'l' => '\u{24C1}', // least material condition
            'm' => '\u{24C2}', // maximum material condition
            'n' => '\u{2300}', // diameter
            'o' => '\u{25A1}', // square
            'p' => '\u{24C5}', // projected tolerance zone
            'q' => '\u{2104}', // centre line
            'r' => '\u{25CE}', // concentricity
            's' => '\u{24C8}', // regardless of feature size
            't' => '\u{2330}', // total runout
            'u' => '\u{23E4}', // straightness
            'v' => '\u{2334}', // counterbore
            'w' => '\u{2335}', // countersink
            'x' => '\u{21A7}', // depth
            'y' => '\u{2332}', // conical taper
            'z' => '\u{2333}', // slope
            other => other,
        })
        .collect()
}

/// A character ready to draw. Distances are in text heights, at width factor 1.
#[derive(Clone)]
struct Letter<'f> {
    /// In font units.
    strokes: &'f [Vec<Vector2>],
    /// How far the pen moves.
    advance: f64,
    /// Text heights to a font unit, upwards and along the text.
    unit: f64,
    across: f64,
    /// From the pen to the origin of the strokes.
    before: f64,
}

impl<'f> Letter<'f> {
    /// `advance` is in font units.
    fn new(strokes: &'f [Vec<Vector2>], advance: f64, unit: f64) -> Self {
        Letter {
            strokes,
            advance: advance * unit,
            unit,
            across: unit,
            before: 0.0,
        }
    }

    /// The same character with another advance: stretched as far as it still
    /// looks like itself, then set in the middle.
    fn with_advance(mut self, advance: f64) -> Self {
        let stretch = (advance / self.advance.max(1e-9)).clamp(0.75, 1.3);
        self.before = (advance - self.advance * stretch) * 0.5;
        self.across = self.unit * stretch;
        self.advance = advance;
        self
    }
}

/// A character of a font. What the font lacks comes from the built-in one.
fn letter(font: &ShapeFont, ch: char) -> Letter<'_> {
    let known = u16::try_from(ch as u32).is_ok_and(|number| font.contains_number(number));
    if !known && super::stroke_font::stroke_font_has(ch) {
        let own = super::stroke_font::builtin();
        let (strokes, advance) = own.glyph_for_char(ch);
        return Letter::new(strokes, advance, 1.0 / own.above());
    }
    let (strokes, advance) = font.glyph_for_char(ch);
    let letter = Letter::new(strokes, advance, 1.0 / font.above());
    match &font.widths {
        Some(widths) => {
            let advance = widths.advance(ch, letter.advance);
            letter.with_advance(advance)
        }
        None => letter,
    }
}

/// How far the pen moves over `text`, in text heights at width factor 1.
pub(crate) fn advance_in_heights(font: &ShapeFont, text: &str) -> f64 {
    text.chars().map(|ch| letter(font, ch).advance).sum()
}

/// The strokes of a label, moved by the affine `transform`.
///
/// `each` takes the points of one pen stroke at a time. A drawing holds far
/// more letters than anything else, so a stroke is allocated once, at its final
/// size and place, and all steps from font units to the drawing are folded into
/// one origin and two axes.
pub(crate) fn place_label(
    font: &ShapeFont,
    label: &GlyphLabel<'_>,
    transform: &Transform,
    mut each: impl FnMut(Vec<Vector3>),
) {
    let mut width_factor = if label.width_factor == 0.0 {
        1.0
    } else {
        label.width_factor
    };
    let mut height = if label.height > 0.0 {
        label.height
    } else {
        font.above()
    };
    let named = label.shape_number.map(|number| {
        let (strokes, advance) = font
            .glyph_by_name(&label.text)
            .filter(|_| !font.contains_number(number) && !label.text.is_empty())
            .unwrap_or_else(|| font.glyph(number));
        Letter::new(strokes, advance, 1.0 / font.above())
    });
    let (text, rules) = if label.shape_number.is_some() {
        (Cow::Borrowed(""), Vec::new())
    } else {
        control_codes(&label.text)
    };
    let letters = text.chars().filter(|&ch| ch != '\r').map(|ch| letter(font, ch));
    let glyphs = named.into_iter().chain(letters);

    // Everything below is in text heights until the axes scale it.
    let width = match label.horizontal {
        1 | 2 | 4 => {
            glyphs
                .clone()
                .fold(0.0, |width, letter| width + letter.advance)
                * width_factor
        }
        _ => 0.0,
    };
    let mut rotation = label.rotation;
    let mut anchor = if label.use_alignment {
        label.alignment
    } else {
        label.insertion
    };
    let basis = Matrix3::arbitrary_axis(label.normal);
    if label.spans_two_points() {
        let ink = ink_width(glyphs.clone());
        let along = basis.transpose() * (label.alignment - label.insertion);
        let span = along.x.hypot(along.y);
        if ink > 1e-9 && span > 1e-9 {
            if label.horizontal == 5 {
                width_factor = span / (ink * height);
            } else {
                height = span / (ink * width_factor);
            }
            rotation = along.y.atan2(along.x);
            anchor = label.insertion;
        }
    }
    let mut shift_x = match label.horizontal {
        1 | 4 => -width * 0.5,
        2 => -width,
        _ => 0.0,
    };
    let shift_y = match label.vertical {
        _ if label.horizontal == 4 => -0.5,
        _ if label.spans_two_points() => 0.0,
        2 => -0.5,
        3 => -1.0,
        _ => 0.0,
    };
    if label.backward {
        shift_x = -shift_x;
    }
    // Mirrored, then slanted, then scaled, turned and moved.
    let plane = basis * Matrix3::rotation_z(rotation);
    let mirror = |on: bool| if on { -height } else { height };
    let right = transform.apply_rotation(plane * Vector3::new(mirror(label.backward), 0.0, 0.0));
    let slant = label.oblique.tan();
    let up = transform.apply_rotation(
        plane * Vector3::new(mirror(label.upside_down) * slant, mirror(label.upside_down), 0.0),
    );
    let baseline = transform.apply(anchor) + up * shift_y;

    let mut cursor = 0.0;
    let mut stops = Vec::new();
    for letter in glyphs {
        let start = baseline + right * (cursor + shift_x + letter.before * width_factor);
        let (x, y) = (right * (letter.across * width_factor), up * letter.unit);
        for stroke in letter.strokes {
            each(stroke.iter().map(|point| start + x * point.x + y * point.y).collect());
        }
        if !rules.is_empty() {
            stops.push(cursor);
        }
        cursor += letter.advance * width_factor;
    }
    stops.push(cursor);
    for (rule, from, to) in rules {
        let last = stops.len() - 1;
        let at = |index: usize| {
            baseline + right * (stops[index.min(last)] + shift_x) + up * rule.height()
        };
        each(vec![at(from), at(to)]);
    }
}

/// Width from the pen's start to the right edge of the last ink, in heights.
fn ink_width<'f>(glyphs: impl Iterator<Item = Letter<'f>>) -> f64 {
    let (mut cursor, mut ink) = (0.0_f64, 0.0_f64);
    for letter in glyphs {
        for point in letter.strokes.iter().flatten() {
            ink = ink.max(cursor + letter.before + point.x * letter.across);
        }
        cursor += letter.advance;
    }
    ink
}

pub(crate) fn quick_box(label: &GlyphLabel<'_>) -> Vec<Vector3> {
    let count = label.text.chars().count().max(1) as f64;
    let width = label.height * 0.6 * count * label.width_factor.abs().max(1.0);
    let height = label.height;
    let local = [
        Vector3::new(0.0, 0.0, 0.0),
        Vector3::new(width, 0.0, 0.0),
        Vector3::new(width, height, 0.0),
        Vector3::new(0.0, height, 0.0),
        Vector3::new(0.0, 0.0, 0.0),
    ];
    let basis = Matrix3::arbitrary_axis(label.normal);
    let rotation = Matrix3::rotation_z(label.rotation);
    let anchor = if label.use_alignment {
        label.alignment
    } else {
        label.insertion
    };
    local
        .into_iter()
        .map(|point| anchor + basis * (rotation * point))
        .collect()
}
