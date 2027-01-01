//! Colours between DWG (ACI index, RGB or inherited) and [`Color`].

use acadrust::types::Color as DwgColor;

use crate::types::Color;

/// Convert ACI index to our Color, using acadrust's canonical 256-entry table.
pub(crate) fn aci_to_rgb(index: u8) -> Color {
    let (r, g, b) = acadrust::types::ACI_COLORS[index as usize];
    Color::rgb(r, g, b)
}

/// White is written as ByLayer.
pub(super) fn to_dwg(c: &Color) -> DwgColor {
    if c.r == 255 && c.g == 255 && c.b == 255 {
        DwgColor::ByLayer
    } else {
        DwgColor::Rgb {
            r: c.r,
            g: c.g,
            b: c.b,
        }
    }
}

/// An entity's colour; `None` (inherited) is ByLayer.
pub(super) fn to_dwg_opt(c: &Option<Color>) -> DwgColor {
    c.as_ref().map_or(DwgColor::ByLayer, to_dwg)
}

/// A DWG colour; `None` for ByLayer and ByBlock (the entity inherits its
/// layer's colour at render time).
pub(super) fn from_dwg(c: &DwgColor) -> Option<Color> {
    match c {
        DwgColor::ByLayer | DwgColor::ByBlock => None,
        DwgColor::Index(i) => Some(aci_to_rgb(*i)),
        DwgColor::Rgb { r, g, b } => Some(Color::rgb(*r, *g, *b)),
    }
}
