//! Where texts, leaders, tolerances and fit-point curves land in a scene.

use crate::document::CadDocument;
use crate::entities::{
    AttachmentPoint, EntityCommon, EntityType, Leader, MText, Spline, Text,
    TextHorizontalAlignment, Tolerance,
};
use crate::tables::{TableEntry, TextStyle};
use crate::types::{Handle, Vector3};
use crate::xdata::{ExtendedDataRecord, XDataValue};

use super::text_draw::{control_codes, is_symbol_font, symbols, Rule};
use super::{compile, CompileOptions, Scene};

fn scene_of(entities: Vec<EntityType>) -> Scene {
    let mut doc = CadDocument::new();
    for entity in entities {
        doc.add_entity(entity).unwrap();
    }
    compile(&doc, &CompileOptions::default())
}

/// Left, bottom, right and top of everything in the scene.
fn bounds(scene: &Scene) -> [f64; 4] {
    let fills = scene.fills.iter().flat_map(|fill| fill.triangles.iter());
    let strokes = scene.strokes.iter().flat_map(|stroke| stroke.points.iter());
    let start = [f64::MAX, f64::MAX, f64::MIN, f64::MIN];
    strokes.chain(fills).fold(start, |b, p| {
        [b[0].min(p.x), b[1].min(p.y), b[2].max(p.x), b[3].max(p.y)]
    })
}

fn near(value: f64, wanted: f64, tolerance: f64) -> bool {
    (value - wanted).abs() <= tolerance
}

fn text(value: &str) -> Text {
    Text {
        value: value.to_string(),
        height: 1.0,
        ..Text::default()
    }
}

fn mtext(value: &str, attachment: AttachmentPoint) -> MText {
    let mut mtext = MText::with_value(value, Vector3::ZERO).with_height(1.0);
    mtext.attachment_point = attachment;
    mtext
}

fn with_dimension_overrides(common: &mut EntityCommon, pairs: Vec<(i16, XDataValue)>) {
    let mut record = ExtendedDataRecord::new("ACAD");
    record.add_value(XDataValue::String("DSTYLE".to_string()));
    record.add_value(XDataValue::ControlString("{".to_string()));
    for (code, value) in pairs {
        record.add_value(XDataValue::Integer16(code));
        record.add_value(value);
    }
    record.add_value(XDataValue::ControlString("}".to_string()));
    common.extended_data.add_record(record);
}

#[test]
fn control_codes_become_characters_and_lines() {
    assert_eq!(control_codes("plain").0, "plain");
    assert_eq!(control_codes("%%c12%%p0.1 45%%D").0, "\u{2300}12\u{00B1}0.1 45\u{00B0}");
    assert_eq!(control_codes("100%%%").0, "100%");
    assert_eq!(control_codes("%%065%%x \\U+2220").0, "A%%x \u{2220}");
    let (value, rules) = control_codes("a%%ubc%%u%%od");
    assert_eq!(value, "abcd");
    assert_eq!(rules, vec![(Rule::Under, 1, 3), (Rule::Over, 3, 4)]);
}

#[test]
fn a_plus_minus_code_draws_what_the_character_draws() {
    let of = |value: &str| {
        let scene = scene_of(vec![EntityType::Text(text(value))]);
        scene.strokes.iter().map(|s| s.points.clone()).collect::<Vec<_>>()
    };
    assert_eq!(of("%%p0.1"), of("\u{00B1}0.1"));
    assert_eq!(of("%%uAB").len(), of("AB").len() + 1);
}

#[test]
fn fit_text_fills_the_room_between_its_points() {
    for (alignment, height) in [(TextHorizontalAlignment::Fit, Some(1.0)), (TextHorizontalAlignment::Aligned, None)] {
        for degrees in [0.0_f64, 90.0] {
            let (sin, cos) = degrees.to_radians().sin_cos();
            let end = Vector3::new(20.0 * cos, 20.0 * sin, 0.0);
            let mut text = text("HELLO");
            text.horizontal_alignment = alignment;
            text.alignment_point = Some(end);
            let [left, bottom, right, top] = bounds(&scene_of(vec![EntityType::Text(text)]));
            let (along, across) = if degrees == 0.0 { (right, top - bottom) } else { (top, right - left) };
            assert!(near(along, 20.0, 1e-6), "{alignment:?} {degrees}: ends at {along}");
            match height {
                Some(height) => assert!(near(across, height, 0.1), "{across}"),
                None => assert!(across > 2.0, "{across}"),
            }
        }
    }
}

#[test]
fn text_seen_from_behind_is_placed_in_its_own_plane() {
    let mut text = text("I");
    text.normal = -Vector3::UNIT_Z;
    text.insertion_point = Vector3::new(10.0, 5.0, 0.0);
    let [left, bottom, right, top] = bounds(&scene_of(vec![EntityType::Text(text)]));
    assert!(left > -11.5 && right <= -9.5, "{left}..{right}");
    assert!(near(bottom, 5.0, 0.1) && near(top, 6.0, 0.1), "{bottom}..{top}");
}

#[test]
fn tolerancing_fonts_are_spelled_out_in_symbols() {
    assert!(is_symbol_font("AMGDT.shx") && is_symbol_font("aigdt.ttf"));
    assert!(!is_symbol_font("romans.shx"));
    for letter in symbols("abcdefghijklmnopqrstuvwxyz").chars() {
        assert!(super::stroke_font_has(letter), "{letter:?} is not in the font");
    }
    assert_eq!(symbols("12.5"), "12.5");
}

#[test]
fn paragraph_text_keeps_its_attachment_when_it_is_formatted() {
    let plain = bounds(&scene_of(vec![EntityType::MText(Box::new(mtext("AB", AttachmentPoint::MiddleCenter)))]));
    let coded = bounds(&scene_of(vec![EntityType::MText(Box::new(mtext(
        "{\\C1;A}B",
        AttachmentPoint::MiddleCenter,
    )))]));
    for (a, b) in plain.iter().zip(coded) {
        assert!(near(*a, b, 1e-9), "{plain:?} {coded:?}");
    }
    assert!(near(coded[0], -coded[2], 0.4) && near(coded[1], -coded[3], 0.4), "{coded:?}");
}

#[test]
fn paragraph_text_is_broken_at_its_width() {
    let mut wrapped = mtext("{\\C1;AAAA} BBBB CCCC", AttachmentPoint::TopLeft);
    wrapped.rectangle_width = 6.0;
    let [left, bottom, right, top] = bounds(&scene_of(vec![EntityType::MText(Box::new(wrapped))]));
    assert!(left >= 0.0 && right <= 6.0, "{left}..{right}");
    // Three lines, 5/3 of the height apart.
    assert!(near(top - bottom, 1.0 + 2.0 * 5.0 / 3.0, 0.2), "{bottom}..{top}");
}

#[test]
fn a_stacked_tolerance_is_set_over_and_under() {
    let of = |value: &str| bounds(&scene_of(vec![EntityType::MText(Box::new(mtext(value, AttachmentPoint::MiddleLeft)))]));
    let stacked = of("\\A1;5{\\H0.7x;\\S+0.1^-0.2;}");
    let coded = of("\\A1;5{\\H0.7x;\\S%%p0.1^%%d;}");
    assert_eq!(coded, of("\\A1;5{\\H0.7x;\\S\u{00B1}0.1^\u{00B0};}"));
    let flat = of("5+0.1-0.2");
    assert!(stacked[3] - stacked[1] > flat[3] - flat[1] + 0.3, "{stacked:?}");
    assert!(stacked[2] < flat[2], "{stacked:?} {flat:?}");
}

#[test]
fn letters_of_a_missing_font_take_the_room_the_text_was_saved_with() {
    let mut doc = CadDocument::new();
    let mut style = TextStyle::new("NOTES");
    style.set_handle(doc.allocate_handle());
    style.font_file = "company.shx".to_string();
    style.width_factor = 0.7;
    doc.text_styles.add(style).unwrap();
    let mut saved = mtext("ABCDEFGH", AttachmentPoint::TopLeft);
    saved.style = "NOTES".to_string();
    saved.extents_width = 6.5;
    saved.extents_height = 1.0;
    doc.add_entity(EntityType::MText(Box::new(saved))).unwrap();
    let [left, _, right, _] = bounds(&compile(&doc, &CompileOptions::default()));
    assert!(near(right - left, 6.5, 0.3), "{left}..{right}");
}

#[test]
fn the_built_in_font_takes_the_room_of_the_font_it_stands_in_for() {
    let width = |font: &str| {
        let mut doc = CadDocument::new();
        let mut style = TextStyle::new("NOTES");
        style.set_handle(doc.allocate_handle());
        style.font_file = font.to_string();
        doc.text_styles.add(style).unwrap();
        let mut text = text("ABCDEFGH");
        text.style = "NOTES".to_string();
        doc.add_entity(EntityType::Text(text)).unwrap();
        let [left, _, right, _] = bounds(&compile(&doc, &CompileOptions::default()));
        right - left
    };
    // Eight letters, each as wide as the text is high, less the last gap.
    let txt = width("C:\\fonts\\TXT.SHX");
    assert!(near(txt, 7.8, 0.15), "{txt}");
    let simplex = width("simplex.shx");
    assert!(near(simplex, (18.0 + 4.0 * 21.0 + 19.0 + 18.0 + 22.0) / 21.0 - 0.2, 0.2), "{simplex}");
}

#[test]
fn a_leader_takes_arrow_size_and_colour_from_its_overrides() {
    let mut leader = Leader::from_vertices(vec![Vector3::ZERO, Vector3::new(30.0, 0.0, 0.0)]);
    leader.hookline_enabled = false;
    with_dimension_overrides(
        &mut leader.common,
        vec![
            (40, XDataValue::Real(2.0)),
            (41, XDataValue::Real(3.0)),
            (176, XDataValue::Integer16(1)),
            (341, XDataValue::Handle(Handle::NULL)),
        ],
    );
    let scene = scene_of(vec![EntityType::Leader(leader)]);
    let arrow = &scene.fills[0];
    let reach = arrow.triangles.iter().map(|point| point.x).fold(0.0, f64::max);
    assert!(near(reach, 6.0, 1e-9), "{reach}");
    assert_eq!(arrow.style.rgb, [255, 0, 0]);
    assert_eq!(scene.strokes[0].style.rgb, [255, 0, 0]);
}

#[test]
fn a_leader_bends_into_a_level_line_before_its_text() {
    let end = Vector3::new(10.0, 10.0, 0.0);
    let mut leader = Leader::from_vertices(vec![Vector3::ZERO, end]);
    leader.hookline_enabled = true;
    leader.horizontal_direction = Vector3::UNIT_X;
    with_dimension_overrides(
        &mut leader.common,
        vec![(40, XDataValue::Real(1.0)), (41, XDataValue::Real(2.0))],
    );
    let direction = leader.hookline_direction;
    let scene = scene_of(vec![EntityType::Leader(leader)]);
    let points: Vec<Vector3> = scene.strokes.iter().flat_map(|s| s.points.clone()).collect();
    let way = match direction {
        crate::entities::HooklineDirection::Same => 2.0,
        crate::entities::HooklineDirection::Opposite => -2.0,
    };
    let bend = end + Vector3::new(way, 0.0, 0.0);
    assert!(points.iter().any(|p| (*p - bend).length() < 1e-9), "{points:?}");
    assert!(points.iter().any(|p| (*p - end).length() < 1e-9), "{points:?}");
}

#[test]
fn a_tolerance_has_a_frame_for_each_cell() {
    let mut tolerance = Tolerance::new();
    tolerance.text = "{\\Fgdt;j}%%v%%c0.1%%vA%%v%%v".to_string();
    tolerance.insertion_point = Vector3::new(5.0, 5.0, 0.0);
    with_dimension_overrides(
        &mut tolerance.common,
        vec![
            (40, XDataValue::Real(1.0)),
            (140, XDataValue::Real(2.0)),
            (147, XDataValue::Real(1.0)),
        ],
    );
    let scene = scene_of(vec![EntityType::Tolerance(tolerance)]);
    assert!(scene.fallbacks.is_empty(), "{:?}", scene.fallbacks);
    // The frame is the text height and a gap above and below it.
    let uprights: Vec<f64> = scene
        .strokes
        .iter()
        .filter(|s| s.points.len() == 2 && near(s.points[0].x, s.points[1].x, 1e-9))
        .filter(|s| near((s.points[0].y - s.points[1].y).abs(), 4.0, 1e-9))
        .map(|s| s.points[0].x)
        .collect();
    assert_eq!(uprights.len(), 4, "one before and one after each of three cells");
    let [left, bottom, _, top] = bounds(&scene);
    assert!(near(left, 5.0, 1e-9) && near(bottom, 3.0, 1e-9) && near(top, 7.0, 1e-9));
}

#[test]
fn fit_points_are_joined_by_a_smooth_curve() {
    let mut spline = Spline::new();
    spline.degree = 3;
    spline.fit_points = [(0.0, 0.0), (1.0, 2.0), (3.0, -1.0), (6.0, 1.0)]
        .map(|(x, y)| Vector3::new(x, y, 0.0))
        .to_vec();
    let exact = spline.interpolate_fit_cubic().unwrap();
    let curve = crate::entities::spline::sample_cubics(&spline.fit_cubics(), 8);
    // The end tangents of both, and every fit point on the curve.
    assert!((exact.points[1] - spline.fit_cubics()[0][1]).length() < 1e-9);
    for point in &spline.fit_points {
        assert!(curve.iter().any(|p| (*p - *point).length() < 1e-9));
    }
    // No corner anywhere.
    for w in spline.fit_cubics().windows(2) {
        let (a, b) = ((w[0][3] - w[0][2]).normalize(), (w[1][1] - w[1][0]).normalize());
        assert!((a - b).length() < 1e-9);
    }
    let scene = scene_of(vec![EntityType::Spline(spline)]);
    assert!(!scene.strokes[0].curves.is_empty() || scene.strokes[0].points.len() > 10);
}

#[test]
fn a_rule_takes_the_colour_of_its_text() {
    let scene = scene_of(vec![EntityType::MText(Box::new(mtext(
        "{\\C1;\\LAB}",
        AttachmentPoint::TopLeft,
    )))]);
    assert!(scene.strokes.iter().all(|s| s.style.rgb == [255, 0, 0]));
}
