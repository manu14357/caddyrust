//! ByLayer, ByBlock, and layer-0 resolution.

use foldhash::HashMap;
use std::sync::Arc;

use crate::document::CadDocument;
use crate::entities::EntityCommon;
use crate::tables::LineType;
use crate::types::{Color, LineWeight, Transparency};

use super::scene::Style;
use super::visual_style::ResolvedVisualStyle;

const DEFAULT_LINEWEIGHT_MM: f64 = 0.25;

#[derive(Clone)]
pub(crate) struct Frame {
    /// `true` while walking the contents of an insert.
    pub in_insert: bool,
    pub layer: String,
    pub color: Color,
    pub lineweight: LineWeight,
    pub linetype: String,
    pub transparency: Transparency,
}

impl Frame {
    pub(crate) fn model() -> Self {
        Self {
            in_insert: false,
            layer: "0".to_string(),
            color: Color::ByLayer,
            lineweight: LineWeight::ByLayer,
            linetype: "ByLayer".to_string(),
            transparency: Transparency::ByLayer,
        }
    }

    /// The paint a nested ByBlock or layer-0 entity inherits from this insert.
    ///
    /// `ByLayer` on the insert stays `ByLayer`. The child resolves it against
    /// the insert's effective layer, which is this frame's `layer`.
    pub(crate) fn from_insert(parent: &Self, common: &EntityCommon) -> Self {
        Self {
            in_insert: true,
            layer: effective_layer(&common.layer, parent),
            color: inherit_color(common.color, parent),
            lineweight: inherit_weight(common.line_weight, parent),
            linetype: inherit_linetype(&common.linetype, parent),
            transparency: inherit_transparency(common.transparency, parent),
        }
    }
}

pub(crate) fn resolve_style(
    doc: &CadDocument,
    common: &EntityCommon,
    frame: &Frame,
    visual: &ResolvedVisualStyle,
    sheet: bool,
) -> Style {
    let layer_name = effective_layer_ref(&common.layer, frame);
    let layer = doc.layers.get(&layer_name);
    let color = inherit_color(common.color, frame);
    let color = if matches!(color, Color::ByLayer) {
        layer.map(|layer| layer.color).unwrap_or(Color::WHITE)
    } else {
        color
    };
    let (aci7, rgb) = match color {
        Color::Index(7) => (true, [255, 255, 255]),
        Color::Rgb { r, g, b } => (false, [r, g, b]),
        Color::Index(index) => {
            let (r, g, b) = crate::types::aci_table::aci_to_rgb(index).unwrap_or((255, 255, 255));
            (false, [r, g, b])
        }
        Color::None => (false, [0, 0, 0]),
        Color::ByBlock | Color::ByLayer => (true, [255, 255, 255]),
    };
    let transparency = inherit_transparency(common.transparency, frame);
    let transparency = if transparency.is_by_layer() {
        layer
            .map(|layer| layer.transparency)
            .unwrap_or(Transparency::OPAQUE)
    } else {
        transparency
    };
    let opacity = 1.0 - transparency.alpha() as f32 / 255.0;

    let weight = inherit_weight(common.line_weight, frame);
    let weight = if matches!(weight, LineWeight::ByLayer) {
        layer
            .map(|layer| layer.line_weight)
            .unwrap_or(LineWeight::Default)
    } else {
        weight
    };
    let cosmetic = !visual.lineweights || !doc.header.lineweight_display;
    let lineweight_mm = if cosmetic {
        0.0
    } else {
        match weight {
            LineWeight::Value(value) => value as f64 / 100.0,
            LineWeight::Default | LineWeight::ByLayer | LineWeight::ByBlock => {
                DEFAULT_LINEWEIGHT_MM
            }
        }
    };

    Style {
        layer: layer_name.to_string(),
        aci7,
        rgb,
        opacity,
        lineweight_mm,
        cosmetic,
        sheet: sheet && !cosmetic,
    }
}

/// Distinct resolved styles, each allocated once and shared by every
/// primitive that looks the same (see [`Style`]).
///
/// Neighbours in a drawing mostly look alike, so the last answers are kept in
/// front of the map and of the layer and linetype tables.
#[derive(Default)]
pub(crate) struct StyleCache<'a> {
    shared: HashMap<StyleKey, Arc<Style>>,
    last_look: Option<(Look, Arc<Style>)>,
    last_linetype: Option<LinetypeLook<'a>>,
}

/// Everything [`resolve_style`] reads that differs between the entities of one
/// drawing.
struct Look {
    layer: String,
    color: Color,
    weight: LineWeight,
    transparency: Transparency,
    lineweights: bool,
    sheet: bool,
}

/// The names [`patterned_linetype`] reads, and its answer.
struct LinetypeLook<'a> {
    own: String,
    inherited: String,
    layer: String,
    linetype: Option<&'a LineType>,
}

/// [`Style`] with its floats compared bit for bit, so it can key a map.
#[derive(PartialEq, Eq, Hash)]
struct StyleKey {
    layer: String,
    aci7: bool,
    rgb: [u8; 3],
    opacity: u32,
    lineweight_mm: u64,
    cosmetic: bool,
    sheet: bool,
}

impl<'a> StyleCache<'a> {
    /// The shared style of an entity, as [`resolve_style`] gives it.
    pub(crate) fn resolve(
        &mut self,
        doc: &CadDocument,
        common: &EntityCommon,
        frame: &Frame,
        visual: &ResolvedVisualStyle,
        sheet: bool,
    ) -> Arc<Style> {
        let layer = effective_layer_ref(&common.layer, frame);
        let color = inherit_color(common.color, frame);
        let weight = inherit_weight(common.line_weight, frame);
        let transparency = inherit_transparency(common.transparency, frame);
        if let Some((look, style)) = &self.last_look {
            if look.layer == layer
                && look.color == color
                && look.weight == weight
                && look.transparency == transparency
                && look.lineweights == visual.lineweights
                && look.sheet == sheet
            {
                return Arc::clone(style);
            }
        }
        let look = Look {
            layer: layer.to_string(),
            color,
            weight,
            transparency,
            lineweights: visual.lineweights,
            sheet,
        };
        let style = self.share(resolve_style(doc, common, frame, visual, sheet));
        self.last_look = Some((look, Arc::clone(&style)));
        style
    }

    /// The linetype whose pattern the curves of an entity show, or none when
    /// they are drawn continuous.
    pub(crate) fn linetype(
        &mut self,
        doc: &'a CadDocument,
        common: &EntityCommon,
        frame: &Frame,
        visual: &ResolvedVisualStyle,
    ) -> Option<&'a LineType> {
        if !visual.linetypes {
            return None;
        }
        let layer = effective_layer_ref(&common.layer, frame);
        let inherited = if frame.in_insert {
            frame.linetype.as_str()
        } else {
            "ByLayer"
        };
        if let Some(look) = &self.last_linetype {
            if look.own == common.linetype && look.layer == layer && look.inherited == inherited {
                return look.linetype;
            }
        }
        let linetype = patterned_linetype(doc, common, frame);
        self.last_linetype = Some(LinetypeLook {
            own: common.linetype.clone(),
            inherited: inherited.to_string(),
            layer: layer.to_string(),
            linetype,
        });
        linetype
    }

    /// The shared copy of `style`.
    pub(crate) fn share(&mut self, style: Style) -> Arc<Style> {
        let key = StyleKey {
            layer: style.layer,
            aci7: style.aci7,
            rgb: style.rgb,
            opacity: style.opacity.to_bits(),
            lineweight_mm: style.lineweight_mm.to_bits(),
            cosmetic: style.cosmetic,
            sheet: style.sheet,
        };
        if let Some(shared) = self.shared.get(&key) {
            return Arc::clone(shared);
        }
        let shared = Arc::new(Style {
            layer: key.layer.clone(),
            aci7: key.aci7,
            rgb: key.rgb,
            opacity: f32::from_bits(key.opacity),
            lineweight_mm: f64::from_bits(key.lineweight_mm),
            cosmetic: key.cosmetic,
            sheet: key.sheet,
        });
        self.shared.insert(key, Arc::clone(&shared));
        shared
    }

    /// The shared copy of `style` changed by `edit`.
    pub(crate) fn edit(&mut self, style: &Style, edit: impl FnOnce(&mut Style)) -> Arc<Style> {
        let mut style = style.clone();
        edit(&mut style);
        self.share(style)
    }
}

/// One fitted linetype element. Length is already multiplied by `LTSCALE`,
/// the entity scale and the scale of the inserts around the entity. Positive
/// is a dash, negative a gap, zero a dot. `scale` (the height of a text or
/// shape mark) leaves the insert scale out: the mark is drawn through the
/// insert transform, which applies it.
#[derive(Debug, Clone)]
pub(crate) struct PatternMark {
    pub length: f64,
    pub text: Option<String>,
    pub shape_number: Option<u16>,
    pub style_name: std::borrow::Cow<'static, str>,
    pub scale: f64,
    pub rotation: f64,
    pub absolute: bool,
    pub upright: bool,
    pub offset_along: f64,
    pub offset_perp: f64,
}

/// The linetype with a pattern that `common` is drawn with, or none when its
/// curves are continuous.
fn patterned_linetype<'a>(
    doc: &'a CadDocument,
    common: &EntityCommon,
    frame: &Frame,
) -> Option<&'a LineType> {
    let name = if common.linetype.is_empty() || common.linetype.eq_ignore_ascii_case("bylayer") {
        "ByLayer"
    } else if common.linetype.eq_ignore_ascii_case("byblock") {
        if frame.in_insert {
            frame.linetype.as_str()
        } else {
            "ByLayer"
        }
    } else {
        common.linetype.as_str()
    };
    let linetype = if name.eq_ignore_ascii_case("bylayer") {
        let layer_name = effective_layer_ref(&common.layer, frame);
        doc.layers
            .get(layer_name)
            .map(|layer| layer.line_type.as_str())
            .unwrap_or("Continuous")
    } else {
        name
    };
    lookup_linetype(doc, linetype)
        .filter(|linetype| !linetype.is_continuous() && !is_inherited_name(&linetype.name))
}

/// The marks of `linetype` (see [`StyleCache::linetype`]) for an entity.
pub(crate) fn pattern_elements(
    doc: &CadDocument,
    linetype: &LineType,
    common: &EntityCommon,
    pattern_scale: f64,
    block_scale: f64,
) -> Vec<PatternMark> {
    let scale = doc.header.linetype_scale * common.linetype_scale * pattern_scale.abs();
    // Lengths along and across the curve, which is already in world units:
    // a block's linetype is generated in block space.
    let reach = scale * block_scale.abs();
    linetype
        .elements
        .iter()
        .map(|element| {
            let mut mark = PatternMark {
                length: element.length * reach,
                text: None,
                shape_number: None,
                style_name: std::borrow::Cow::Borrowed("Standard"),
                scale: scale,
                rotation: 0.0,
                absolute: false,
                upright: false,
                offset_along: 0.0,
                offset_perp: 0.0,
            };
            if let Some(complex) = element.complex.as_ref().filter(|complex| mark_draws(complex)) {
                mark.style_name = doc
                    .text_styles
                    .iter()
                    .find(|style| style.handle == complex.style_handle)
                    .map(|style| std::borrow::Cow::Owned(style.name.clone()))
                    .unwrap_or(std::borrow::Cow::Borrowed("Standard"));
                mark.scale = complex.scale * scale;
                mark.rotation = complex.rotation;
                mark.absolute = complex.absolute_rotation;
                mark.upright = complex.upright;
                mark.offset_along = complex.offset[0] * reach;
                mark.offset_perp = complex.offset[1] * reach;
                match &complex.content {
                    crate::tables::LineTypeComplexContent::Text { text } => {
                        mark.text = Some(text.clone());
                    }
                    crate::tables::LineTypeComplexContent::Shape { shape_number } => {
                        mark.shape_number = Some(*shape_number as u16);
                    }
                }
            }
            mark
        })
        .collect()
}

/// Whether a complex linetype element has anything to draw. Shape 0 is the
/// header record of a shape file, never a glyph, and an empty text draws
/// nothing: such an element is a plain dash, gap or dot. Some files store
/// every plain element of a simple linetype with the shape flag set, shape
/// 0, no style and scale 0 (the reader keeps the flag, so the linetype
/// writes back as it was read).
fn mark_draws(complex: &crate::tables::LineTypeComplexData) -> bool {
    match &complex.content {
        crate::tables::LineTypeComplexContent::Shape { shape_number } => *shape_number != 0,
        crate::tables::LineTypeComplexContent::Text { text } => !text.is_empty(),
    }
}

pub(crate) fn layer_is_hidden(doc: &CadDocument, layer_name: &str) -> bool {
    doc.layers
        .get(layer_name)
        .is_some_and(|layer| layer.flags.off || layer.flags.frozen)
}

fn effective_layer(layer: &str, frame: &Frame) -> String {
    effective_layer_ref(layer, frame).to_string()
}

fn effective_layer_ref<'a>(layer: &'a str, frame: &'a Frame) -> &'a str {
    if frame.in_insert && layer.eq_ignore_ascii_case("0") {
        frame.layer.as_str()
    } else if layer.is_empty() {
        "0"
    } else {
        layer
    }
}

fn inherit_color(color: Color, frame: &Frame) -> Color {
    if color == Color::ByBlock {
        if frame.in_insert {
            frame.color
        } else {
            Color::ByLayer
        }
    } else {
        color
    }
}

fn inherit_weight(weight: LineWeight, frame: &Frame) -> LineWeight {
    if weight == LineWeight::ByBlock {
        if frame.in_insert {
            frame.lineweight
        } else {
            LineWeight::ByLayer
        }
    } else {
        weight
    }
}

fn inherit_transparency(transparency: Transparency, frame: &Frame) -> Transparency {
    if transparency.is_by_block() {
        if frame.in_insert {
            frame.transparency
        } else {
            Transparency::ByLayer
        }
    } else {
        transparency
    }
}

fn inherit_linetype(name: &str, frame: &Frame) -> String {
    if name.is_empty() || name.eq_ignore_ascii_case("bylayer") {
        "ByLayer".to_string()
    } else if name.eq_ignore_ascii_case("byblock") {
        if frame.in_insert {
            frame.linetype.clone()
        } else {
            "ByLayer".to_string()
        }
    } else {
        name.to_string()
    }
}

fn is_inherited_name(name: &str) -> bool {
    name.eq_ignore_ascii_case("bylayer") || name.eq_ignore_ascii_case("byblock")
}

fn lookup_linetype<'a>(doc: &'a CadDocument, name: &str) -> Option<&'a LineType> {
    doc.line_types.get(name)
}
