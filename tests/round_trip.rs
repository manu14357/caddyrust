//! Writes a small drawing in every file version, reads it back and displays it.
//! Needs no fixture files, so it runs from a plain checkout.

use caddyrust::entities::{Circle, EntityType, Line, Text};
use caddyrust::types::{DxfVersion, Vector3};
use caddyrust::{CadDocument, DwgReader, DwgWriter, DxfReader, DxfWriter};
use std::io::Cursor;

const VERSIONS: [DxfVersion; 8] = [
    DxfVersion::AC1012,
    DxfVersion::AC1014,
    DxfVersion::AC1015,
    DxfVersion::AC1018,
    DxfVersion::AC1021,
    DxfVersion::AC1024,
    DxfVersion::AC1027,
    DxfVersion::AC1032,
];

fn drawing(version: DxfVersion) -> CadDocument {
    let mut doc = CadDocument::with_version(version);
    let mut text = Text::with_value("Plan A-1", Vector3::new(5.0, 5.0, 0.0));
    text.height = 2.5;
    let circle = Circle::from_center_radius(Vector3::new(50.0, 25.0, 0.0), 12.5);
    for entity in [
        EntityType::Line(Line::from_coords(0.0, 0.0, 0.0, 100.0, 50.0, 0.0)),
        EntityType::Circle(circle),
        EntityType::Text(text),
    ] {
        doc.add_entity(entity).unwrap();
    }
    doc
}

fn check(doc: &CadDocument, what: &str) {
    let (mut line, mut circle, mut text) = (0, 0, 0);
    for entity in doc.entities() {
        match entity {
            EntityType::Line(l) => {
                assert_eq!((l.end.x, l.end.y), (100.0, 50.0), "{what}");
                line += 1;
            }
            EntityType::Circle(c) => {
                assert_eq!((c.center.x, c.radius), (50.0, 12.5), "{what}");
                circle += 1;
            }
            EntityType::Text(t) => {
                assert_eq!(t.value, "Plan A-1", "{what}");
                text += 1;
            }
            _ => {}
        }
    }
    assert_eq!((line, circle, text), (1, 1, 1), "{what}");
}

#[test]
fn dwg() {
    for version in VERSIONS {
        let bytes = DwgWriter::write_to_vec(&drawing(version)).unwrap();
        let doc = DwgReader::from_stream(Cursor::new(bytes)).read().unwrap();
        check(&doc, &format!("DWG {version:?}"));
    }
}

#[test]
fn dxf() {
    for version in VERSIONS {
        let doc = drawing(version);
        let bytes = DxfWriter::new(&doc).write_to_vec().unwrap();
        let doc = DxfReader::from_reader(Cursor::new(bytes)).unwrap().read().unwrap();
        check(&doc, &format!("DXF {version:?}"));
    }
}

#[cfg(feature = "render")]
#[test]
fn display() {
    use caddyrust::render::{compile, CompileOptions};
    use caddyrust::DwgReadOptions;

    for version in VERSIONS {
        let bytes = DwgWriter::write_to_vec(&drawing(version)).unwrap();
        let doc = DwgReader::from_stream_with_options(Cursor::new(bytes), DwgReadOptions::display())
            .read()
            .unwrap();
        let scene = compile(&doc, &CompileOptions { curves: false, ..CompileOptions::default() });
        assert!(scene.strokes.len() >= 2, "{version:?}: {} strokes", scene.strokes.len());
    }
}
