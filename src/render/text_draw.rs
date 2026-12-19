//! Place SHX strokes for a single-line label.

use crate::types::{Matrix3, Transform, Vector3};

use super::shx::ShapeFont;

pub(crate) struct GlyphLabel<'a> {
    pub text: &'a str,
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
    let width_factor = if label.width_factor == 0.0 {
        1.0
    } else {
        label.width_factor
    };
    let above = font.above();
    let unit = if label.height > 0.0 {
        label.height / above
    } else {
        1.0
    };
    let named = label.shape_number.map(|number| {
        font.glyph_by_name(label.text)
            .filter(|_| !font.contains_number(number) && !label.text.is_empty())
            .unwrap_or_else(|| font.glyph(number))
    });
    let letters = label
        .text
        .chars()
        .filter(|&ch| label.shape_number.is_none() && ch != '\r')
        .map(|ch| font.glyph_for_char(ch));
    let glyphs = named.into_iter().chain(letters);

    let aligned = matches!(label.horizontal, 1 | 2 | 4);
    let width = if aligned {
        glyphs
            .clone()
            .fold(0.0, |width, (_, advance)| width + advance * width_factor)
    } else {
        0.0
    };
    let mut shift_x = match label.horizontal {
        1 | 4 => -width * 0.5,
        2 => -width,
        _ => 0.0,
    };
    let shift_y = match label.vertical {
        _ if label.horizontal == 4 => -above * 0.5,
        2 => -above * 0.5,
        3 => -above,
        _ => 0.0,
    };
    if label.backward {
        shift_x = -shift_x;
    }
    let anchor = if label.use_alignment {
        label.alignment
    } else {
        label.insertion
    };
    // In font units: mirrored, then slanted, then scaled, turned and moved.
    let plane = Matrix3::arbitrary_axis(label.normal) * Matrix3::rotation_z(label.rotation);
    let mirror = |on: bool| if on { -unit } else { unit };
    let right = transform.apply_rotation(plane * Vector3::new(mirror(label.backward), 0.0, 0.0));
    let slant = label.oblique.tan();
    let up = transform.apply_rotation(
        plane * Vector3::new(mirror(label.upside_down) * slant, mirror(label.upside_down), 0.0),
    );
    let baseline = transform.apply(anchor) + up * shift_y;
    let across = right * width_factor;

    let mut cursor = 0.0;
    for (strokes, advance) in glyphs {
        let start = baseline + right * (cursor + shift_x);
        for stroke in strokes {
            each(
                stroke
                    .iter()
                    .map(|point| start + across * point.x + up * point.y)
                    .collect(),
            );
        }
        cursor += advance * width_factor;
    }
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
