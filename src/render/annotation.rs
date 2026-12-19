//! Annotations that take their look from the drawing: paragraph text, leaders,
//! tolerance frames and the cached pictures of objects from other programs.

use crate::entities::modification::explode::{explode_leader, mtext_axes};
use crate::entities::{
    AttributeEntity, CheckedProxyGraphicRecord, CheckedProxyGraphics, EntityCommon, EntityType,
    ExtendedEntityData, Insert, Leader, LeaderPathType, Line, MText, ProxyGraphicCommand, Text, Tolerance,
};
use crate::tables::DimStyle;
use crate::types::{Color, Handle, LineWeight, Matrix3, Matrix4, Transform, Vector3};
use crate::xdata::XDataValue;

use super::compile::{world, Compiler};
use super::curves::{arc_points_xy, fan_triangles};
use super::mtext_layout::{lay_out, Layout, Part};
use super::scene::EntityRef;
use super::style::Frame;
use super::text_draw::{control_codes, symbols};

/// Arrowheads the line of a leader runs through to the tip.
const FULL_LENGTH_ARROWS: [&str; 6] =
    ["_none", "_oblique", "_archtick", "_small", "_dotsmall", "_integral"];

/// The overrides an object keeps of its dimension style: pairs of a DXF code
/// and a value, under `DSTYLE` in the data of `ACAD`.
fn style_override(common: &EntityCommon, code: i16) -> Option<&XDataValue> {
    let values = &common.extended_data.get_record("ACAD")?.values;
    let start = values
        .iter()
        .position(|value| matches!(value, XDataValue::String(name) if name == "DSTYLE"))?;
    values[start + 1..]
        .iter()
        .skip_while(|value| matches!(value, XDataValue::ControlString(_)))
        .collect::<Vec<_>>()
        .chunks_exact(2)
        .find(|pair| matches!(pair[0], XDataValue::Integer16(found) if *found == code))
        .map(|pair| pair[1])
}

fn override_real(common: &EntityCommon, code: i16) -> Option<f64> {
    match style_override(common, code)? {
        XDataValue::Real(value) | XDataValue::Distance(value) | XDataValue::ScaleFactor(value) => {
            Some(*value)
        }
        _ => None,
    }
}

fn override_short(common: &EntityCommon, code: i16) -> Option<i16> {
    match style_override(common, code)? {
        XDataValue::Integer16(value) => Some(*value),
        _ => None,
    }
}

/// A size of the dimension style with the overall scale applied.
fn scaled_size(
    common: &EntityCommon,
    style: Option<&DimStyle>,
    code: i16,
    of: impl Fn(&DimStyle) -> f64,
) -> Option<f64> {
    let size = override_real(common, code).or(style.map(of))?.abs();
    let scale = override_real(common, 40)
        .or(style.map(|style| style.dimscale))
        .map(f64::abs)
        // 0 stands for the scale of the viewport.
        .filter(|scale| scale.is_finite() && *scale > 0.0)
        .unwrap_or(1.0);
    let size = size * scale;
    size.is_finite().then_some(size)
}

/// `common` in the colour a dimension style sets; 0 leaves the object's own.
fn tinted(common: &EntityCommon, color: Option<i16>) -> EntityCommon {
    let mut common = common.clone();
    match color {
        Some(256) => common.color = Color::ByLayer,
        Some(index) if index > 0 => common.color = Color::from_index(index),
        _ => {}
    }
    common
}

impl Compiler<'_> {
    /// The lines of paragraph text as single-line texts, and the rules and
    /// fraction bars between them.
    pub(super) fn mtext_parts(&mut self, mtext: &MText) -> Vec<EntityType> {
        let (style_width, style_oblique) = self.style_look(&mtext.style);
        let layout = self.fitted_layout(mtext, style_width);

        let normal = if mtext.normal.length_squared() > 1e-20 {
            mtext.normal.normalize()
        } else {
            Vector3::UNIT_Z
        };
        // TEXT keeps its position in the plane of its normal, MTEXT in space.
        let to_plane = Matrix3::arbitrary_axis(normal).transpose();
        let (x_axis, y_axis) = mtext_axes(mtext);
        let direction = to_plane * x_axis;
        let rotation = direction.y.atan2(direction.x);
        let place = |x: f64, y: f64| mtext.insertion_point + x_axis * x + y_axis * y;
        let common_of = |color: Option<Color>| {
            let mut common = mtext.common.clone();
            common.color = color.unwrap_or(common.color);
            common
        };
        layout
            .parts
            .into_iter()
            .map(|part| match part {
                Part::Run {
                    text,
                    x,
                    y,
                    height,
                    width_factor,
                    oblique,
                    color,
                } => EntityType::Text(Text {
                    common: common_of(color),
                    value: text,
                    insertion_point: to_plane * place(x, y),
                    height,
                    rotation,
                    // The style's own factor and slant come on top again.
                    width_factor: width_factor / style_width,
                    oblique_angle: oblique.map_or(0.0, |oblique| oblique - style_oblique),
                    style: mtext.style.clone(),
                    normal,
                    ..Text::default()
                }),
                Part::Rule { from, to, color } => EntityType::Line(Line {
                    common: common_of(color),
                    start: place(from[0], from[1]),
                    end: place(to[0], to[1]),
                    thickness: 0.0,
                    normal,
                }),
            })
            .collect()
    }

    /// The layout of `mtext` in the font that draws it. Where that stands in
    /// for a font of unknown letter widths, its letters are widened or narrowed until the
    /// text takes the room it was saved with.
    fn fitted_layout(&mut self, mtext: &MText, style_width: f64) -> Layout {
        let mut measure = |text: &str| self.advance(&mtext.style, text);
        let natural = lay_out(mtext, style_width, 1.0, &mut measure);
        let (width, height) = (mtext.extents_width, mtext.extents_height);
        let in_bounds = |factor: f64| factor.is_finite() && (0.4..=2.0).contains(&factor);
        // The saved width ends with the last letter, not with the gap after it.
        let gap = 0.2 * mtext.height * style_width;
        let wanted = (width + gap) / natural.width;
        if width <= 0.0 || !in_bounds(wanted) || !self.guesses_widths(&mtext.style) {
            return natural;
        }
        let mut measure = |text: &str| self.advance(&mtext.style, text);
        let off = |layout: &Layout| {
            (layout.height - height).abs() / height.max(1e-9)
                + (layout.width - gap - width).abs() / width
        };
        if !natural.wrapped && (height <= 0.0 || (natural.height / height - 1.0).abs() < 0.2) {
            let fitted = lay_out(mtext, style_width, wanted, &mut measure);
            return if off(&fitted) <= off(&natural) { fitted } else { natural };
        }
        if height <= 0.0 {
            return natural;
        }
        // Broken lines: the factor decides where they break.
        let mut best = natural;
        for step in 0..=12 {
            let layout = lay_out(mtext, style_width, 0.6 + 0.05 * step as f64, &mut measure);
            if off(&layout) + 1e-6 < off(&best) {
                best = layout;
            }
        }
        best
    }

    /// A multi-line attribute as the paragraph text it is.
    pub(super) fn attribute_mtext(attribute: &AttributeEntity) -> Option<MText> {
        let mut mtext = attribute.embedded_mtext.as_deref()?.clone();
        mtext.common = attribute.common.clone();
        // The text can keep a place from before its block was inserted; the
        // attribute itself says where it is.
        let plane = Matrix3::arbitrary_axis(attribute.normal);
        if attribute.horizontal_alignment as u8 != 0 || attribute.vertical_alignment as u8 != 0 {
            mtext.insertion_point = plane * attribute.alignment_point;
        }
        if mtext.style.is_empty() {
            mtext.style = attribute.text_style.clone();
        }
        Some(mtext)
    }

    /// A leader with the arrowhead, colours and hook line of its style.
    pub(super) fn leader_parts(&mut self, leader: &Leader) -> Vec<EntityType> {
        let style = self.doc.dim_styles.get(&leader.dimension_style);
        let size = scaled_size(&leader.common, style, 41, |style| style.dimasz)
            .or(Some(leader.arrow_size))
            .filter(|size| *size > 1e-9);
        let mut leader = leader.clone();
        let color = override_short(&leader.common, 176).or(style.map(|style| style.dimclrd));
        let weight = override_short(&leader.common, 371).or(style.map(|style| style.dimlwd));
        leader.common = tinted(&leader.common, color);
        if let Some(weight) = weight.filter(|weight| *weight >= 0) {
            leader.common.line_weight = LineWeight::from_value(weight);
        }
        let Some(size) = size else {
            leader.arrow_enabled = false;
            return explode_leader(&leader);
        };
        leader.arrow_size = size;
        add_hook_line(&mut leader, size);

        let block = match style_override(&leader.common, 341) {
            Some(XDataValue::Handle(handle)) => Some(*handle),
            _ => style.map(|style| style.dimldrblk),
        };
        let arrow = block
            .filter(|handle| !handle.is_null() && leader.arrow_enabled)
            .and_then(|handle| self.arrow_block(handle));
        let Some(name) = arrow else {
            return explode_leader(&leader);
        };
        leader.arrow_enabled = false;
        let (Some(&tip), Some(&next)) = (leader.vertices.first(), leader.vertices.get(1)) else {
            return Vec::new();
        };
        let insert = arrow_insert(name.clone(), tip, next, size, &leader.common, leader.normal);
        if !FULL_LENGTH_ARROWS.contains(&name.to_ascii_lowercase().as_str())
            && (next - tip).length() > size
        {
            leader.vertices[0] = tip + (next - tip).normalize() * size;
        }
        let mut parts = explode_leader(&leader);
        parts.push(insert);
        parts
    }

    /// Name of the block of an arrowhead.
    pub(super) fn arrow_block(&self, handle: Handle) -> Option<String> {
        self.doc
            .block_records
            .iter()
            .find(|record| record.handle == handle)
            .map(|record| record.name.clone())
    }

    /// The frames of a tolerance with their texts.
    pub(super) fn tolerance_parts(&mut self, tolerance: &Tolerance) -> Vec<EntityType> {
        let common = &tolerance.common;
        let by_name = self.doc.dim_styles.get(&tolerance.dimension_style_name);
        let style = by_name.or_else(|| {
            let handle = tolerance.dimension_style_handle?;
            self.doc.dim_styles.iter().find(|style| style.handle == handle)
        });
        let height = scaled_size(common, style, 140, |style| style.dimtxt)
            .filter(|height| *height > 0.0)
            .unwrap_or(tolerance.text_height);
        let gap = scaled_size(common, style, 147, |style| style.dimgap)
            .unwrap_or(tolerance.dimension_gap.abs());
        let frame = tinted(common, override_short(common, 176).or(style.map(|s| s.dimclrd)));
        let ink = tinted(common, override_short(common, 178).or(style.map(|s| s.dimclrt)));
        let text_style = style.map_or("Standard", |style| style.dimtxsty.as_str()).to_string();

        let normal = tolerance.normal;
        let x_axis = if tolerance.direction.length_squared() > 1e-20 {
            tolerance.direction.normalize()
        } else {
            Matrix3::arbitrary_axis(normal) * Vector3::UNIT_X
        };
        let y_axis = normal.cross(&x_axis).normalize();
        let place = |x: f64, y: f64| tolerance.insertion_point + x_axis * x + y_axis * y;
        let mut parts = Vec::new();
        let mut line = |from: Vector3, to: Vector3| {
            parts.push(EntityType::Line(Line {
                common: frame.clone(),
                start: from,
                end: to,
                thickness: 0.0,
                normal,
            }));
        };
        let row_height = height + 2.0 * gap;
        let letter_width = self.style_look(&text_style).0;
        let mut texts = Vec::new();
        let rows = tolerance.text.replace("^J", "\n").replace("\\P", "\n");
        for (row, cells) in rows.lines().enumerate() {
            let mut cells: Vec<&str> = cells.split("%%v").collect();
            while cells.last().is_some_and(|cell| cell.trim().is_empty()) {
                cells.pop();
            }
            let top = row_height * (0.5 - row as f64);
            let bottom = top - row_height;
            let mut x = 0.0;
            for cell in cells {
                if cell.trim().is_empty() {
                    continue;
                }
                let mut mtext = MText::with_value(cell, Vector3::ZERO).with_height(height);
                mtext.style = text_style.clone();
                mtext.attachment_point = crate::entities::AttachmentPoint::MiddleLeft;
                let width = lay_out(&mtext, letter_width, 1.0, &mut |text| self.advance(&text_style, text))
                    .width
                    .max(height);
                mtext.common = ink.clone();
                mtext.normal = normal;
                mtext.dwg_x_direction = Some(x_axis);
                mtext.insertion_point = place(x + gap, (top + bottom) * 0.5);
                texts.push(EntityType::MText(Box::new(mtext)));
                let right = x + width + 2.0 * gap;
                if x == 0.0 {
                    line(place(0.0, bottom), place(0.0, top));
                }
                line(place(x, top), place(right, top));
                line(place(right, top), place(right, bottom));
                line(place(right, bottom), place(x, bottom));
                x = right;
            }
        }
        parts.extend(texts);
        parts
    }

    /// Width factor and slant of a text style.
    fn style_look(&self, style: &str) -> (f64, f64) {
        self.doc.text_styles.get(style).map_or((1.0, 0.0), |style| {
            let width = style.width_factor;
            (if width == 0.0 { 1.0 } else { width }, style.oblique_angle)
        })
    }

    /// Width of `text` in `style`, in text heights at width factor 1.
    fn advance(&mut self, style: &str, text: &str) -> f64 {
        if text.is_empty() {
            return 0.0;
        }
        let spelled = if self.is_stand_in(style) && self.has_symbol_font(style) {
            symbols(text)
        } else {
            text.to_string()
        };
        // The factor of the style is part of the layout.
        let width = self.style_look(style).0;
        self.text_advance(&Text {
            value: spelled,
            height: 1.0,
            width_factor: 1.0 / width,
            style: style.to_string(),
            ..Text::default()
        })
    }

    /// Draw the cached picture of an object this library has no model for.
    /// Returns `false` when there was nothing to draw in it.
    pub(super) fn draw_cached_records(
        &mut self,
        entity: &EntityType,
        frame: &Frame,
        transform: &Transform,
        source: &EntityRef,
    ) -> Option<bool> {
        use ProxyGraphicCommand as Command;
        // A DXF file keeps the picture of a proxy with its data.
        let own = match entity {
            EntityType::Extended(extended) => match &extended.data {
                ExtendedEntityData::Proxy(proxy) => Some(proxy.graphics.data()),
                _ => None,
            },
            _ => None,
        };
        let data = entity.common().graphic_data.as_deref().or(own.as_deref())?;
        let graphics = CheckedProxyGraphics::decode_checked(data).ok()?;
        let mut look = entity.common().clone();
        let mut fill = false;
        let mut drew = false;
        let mut transforms = vec![transform.clone()];
        for record in &graphics.records {
            let current = transforms.last().expect("the outermost stays").clone();
            let command = match record {
                CheckedProxyGraphicRecord::FillOff => {
                    fill = false;
                    continue;
                }
                CheckedProxyGraphicRecord::UnicodeText(text) => {
                    let label = cached_text(
                        &look,
                        text.text.clone(),
                        text.position,
                        text.normal,
                        text.direction,
                        [text.height, text.width_factor, text.oblique_angle],
                    );
                    self.draw_inner(&label, frame, &current, &source.insert_path);
                    drew = true;
                    continue;
                }
                CheckedProxyGraphicRecord::Unknown { .. } => continue,
                CheckedProxyGraphicRecord::Command(command) => command,
            };
            let (points, area) = match command {
                Command::ColorIndex(index) => {
                    look.color = Color::from_index(*index as i16);
                    continue;
                }
                Command::EncodedColor(value) => {
                    look.color = encoded_color(*value).unwrap_or(look.color);
                    continue;
                }
                Command::LineWeight(weight) => {
                    look.line_weight = LineWeight::from_value(*weight as i16);
                    continue;
                }
                Command::LineTypeScale(scale) if *scale > 0.0 => {
                    look.linetype_scale = *scale;
                    continue;
                }
                Command::Fill(on) => {
                    fill = *on;
                    continue;
                }
                Command::PushTransform(matrix) => {
                    let mut own = Matrix4::identity();
                    for (index, value) in matrix.iter().enumerate() {
                        own.m[index / 4][index % 4] = *value;
                    }
                    transforms.push(Transform { matrix: current.matrix * own });
                    continue;
                }
                Command::PopTransform => {
                    if transforms.len() > 1 {
                        transforms.pop();
                    }
                    continue;
                }
                Command::StyledUnicodeText(text) => {
                    let label = cached_text(
                        &look,
                        text.text.clone(),
                        text.position,
                        text.normal,
                        text.direction,
                        [text.height, text.width_factor, text.oblique_angle],
                    );
                    self.draw_inner(&label, frame, &current, &source.insert_path);
                    drew = true;
                    continue;
                }
                Command::LegacyText(text) => {
                    let label = cached_text(
                        &look,
                        text.text.iter().map(|&byte| byte as char).collect(),
                        text.position,
                        text.normal,
                        text.direction,
                        [text.height, text.width_factor, text.oblique_angle],
                    );
                    self.draw_inner(&label, frame, &current, &source.insert_path);
                    drew = true;
                    continue;
                }
                Command::Polyline(points) => (points.clone(), false),
                Command::PolylineWithNormal { vertices, .. } => (vertices.clone(), false),
                Command::Polygon(points) => {
                    let mut ring = points.clone();
                    ring.extend(points.first());
                    (ring, true)
                }
                Command::Circle { center, radius, normal } => {
                    let basis = Matrix3::arbitrary_axis(*normal);
                    let axes = (basis * Vector3::UNIT_X, basis * Vector3::UNIT_Y);
                    (arc(*center, *radius, axes, std::f64::consts::TAU), true)
                }
                Command::Circle3(points) => (arc_through(points, true), true),
                Command::CircularArc {
                    center,
                    radius,
                    normal,
                    start_direction,
                    sweep_angle,
                    ..
                } => {
                    let x = start_direction.normalize();
                    let y = normal.normalize().cross(&x);
                    (arc(*center, *radius, (x, y), *sweep_angle), false)
                }
                Command::CircularArc3 { points, .. } => (arc_through(points, false), false),
                _ => continue,
            };
            if points.len() < 2 || points.iter().any(|point| !point.x.is_finite() || !point.y.is_finite()) {
                continue;
            }
            drew = true;
            let mut drawn = EntityType::Line(Line::from_points(points[0], points[1]));
            *drawn.common_mut() = look.clone();
            let points = world(&current, points);
            if area && fill {
                let triangles = fan_triangles(&points[..points.len() - 1]);
                if triangles.len() >= 3 {
                    self.emit_fill(&triangles, &drawn, frame, source.clone(), false);
                    continue;
                }
            }
            self.emit_dedicated(points, &drawn, frame, source.clone());
        }
        Some(drew)
    }
}

fn cached_text(
    look: &EntityCommon,
    value: String,
    position: Vector3,
    normal: Vector3,
    direction: Vector3,
    [height, width_factor, oblique_angle]: [f64; 3],
) -> EntityType {
    let to_plane = Matrix3::arbitrary_axis(normal).transpose();
    let along = to_plane * direction;
    EntityType::Text(Text {
        common: look.clone(),
        value: control_codes(&value).0.into_owned(),
        insertion_point: to_plane * position,
        height: height.abs().max(1e-6),
        rotation: along.y.atan2(along.x),
        width_factor: if width_factor == 0.0 { 1.0 } else { width_factor },
        oblique_angle,
        normal,
        ..Text::default()
    })
}

/// A colour as drawings store it: the top byte says what the rest is.
fn encoded_color(value: u32) -> Option<Color> {
    match value >> 24 {
        0xC0 => Some(Color::ByLayer),
        0xC1 => Some(Color::ByBlock),
        0xC2 => Some(Color::Rgb {
            r: (value >> 16) as u8,
            g: (value >> 8) as u8,
            b: value as u8,
        }),
        0xC3 => Some(Color::from_index((value & 0xFFFF) as i16)),
        _ => None,
    }
}

fn arc(center: Vector3, radius: f64, (x, y): (Vector3, Vector3), sweep: f64) -> Vec<Vector3> {
    arc_points_xy(
        crate::types::Vector2::new(0.0, 0.0),
        radius,
        radius,
        crate::types::Vector2::new(1.0, 0.0),
        crate::types::Vector2::new(0.0, 1.0),
        0.0,
        sweep,
        false,
    )
    .into_iter()
    .map(|point| center + x * point.x + y * point.y)
    .collect()
}

/// The arc from the first over the second to the third point, or the whole
/// circle through them. Points on a line give the line.
fn arc_through(points: &[Vector3; 3], whole: bool) -> Vec<Vector3> {
    let [a, b, c] = *points;
    let (u, v) = (b - a, c - a);
    let normal = u.cross(&v);
    let area = normal.length_squared();
    if area <= 1e-18 * u.length_squared().max(v.length_squared()).powi(2) {
        return points.to_vec();
    }
    let center = a
        + (normal.cross(&u) * v.length_squared() + v.cross(&normal) * u.length_squared())
            / (2.0 * area);
    let x = (a - center).normalize();
    let y = normal.normalize().cross(&x);
    let end = c - center;
    let sweep = if whole {
        std::f64::consts::TAU
    } else {
        end.dot(&y).atan2(end.dot(&x)).rem_euclid(std::f64::consts::TAU)
    };
    arc(center, (a - center).length(), (x, y), sweep)
}

/// Insert of an arrowhead block: one unit long, its tip at the origin and its
/// body towards negative x.
pub(super) fn arrow_insert(
    name: String,
    tip: Vector3,
    next: Vector3,
    size: f64,
    common: &EntityCommon,
    normal: Vector3,
) -> EntityType {
    let to_plane = Matrix3::arbitrary_axis(normal).transpose();
    let along = to_plane * (tip - next);
    let mut insert = Insert::new(name, to_plane * tip)
        .with_uniform_scale(size)
        .with_rotation(along.y.atan2(along.x));
    insert.common = common.clone();
    insert.common.extended_data = Default::default();
    insert.normal = normal;
    EntityType::Insert(insert)
}

/// The short level line before the text of a leader. The last vertex is its
/// end, so the line before it stops one arrow length short.
fn add_hook_line(leader: &mut Leader, size: f64) {
    if !leader.hookline_enabled || leader.path_type == LeaderPathType::Spline {
        return;
    }
    let (Some(&end), count) = (leader.vertices.last(), leader.vertices.len()) else {
        return;
    };
    let axis = leader.horizontal_direction;
    if count < 2 || axis.length_squared() < 1e-20 || !leader.derived_hookline_enabled() {
        return;
    }
    let way = match leader.hookline_direction {
        crate::entities::HooklineDirection::Same => 1.0,
        crate::entities::HooklineDirection::Opposite => -1.0,
    };
    let bend = end + axis.normalize() * (size * way);
    leader.vertices.insert(count - 1, bend);
}
