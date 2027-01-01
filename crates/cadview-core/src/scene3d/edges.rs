//! How edges and outlines are drawn over the shading.

use super::color::contrast_ratio;

/// How mesh edges are drawn over the shading.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct EdgeStyle {
    /// sRGB-encoded line colour (drawn as given, not lit or tone mapped).
    pub color: [u8; 3],
    /// Line width in CSS pixels (scaled by the render's pixel ratio).
    pub width_px: f64,
    /// Draw silhouettes against the background as an outline: the part of
    /// each line that lies over the background (or the ground) is drawn
    /// 1 px wider, in a colour that contrasts at least
    /// [`MIN_OUTLINE_CONTRAST`] with the background (see
    /// [`EdgeStyle::outline`]).
    pub outline: bool,
}

impl Default for EdgeStyle {
    /// Near-black lines, 1.5 px wide, with the outline on.
    fn default() -> Self {
        EdgeStyle {
            color: [20, 20, 20],
            width_px: 1.5,
            outline: true,
        }
    }
}

/// Least contrast ratio between a silhouette line and the background
/// (WCAG 2 contrast for graphical objects, success criterion 1.4.11).
pub const MIN_OUTLINE_CONTRAST: f64 = 3.0;

/// The light outline colour for dark backgrounds (sRGB).
pub const LIGHT_OUTLINE: [u8; 3] = [236, 236, 236];

/// The outline drawn over the background side of the edge lines.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Outline {
    /// sRGB-encoded colour.
    pub color: [u8; 3],
    /// Total line width in CSS pixels; the part over a part's own pixels
    /// is never drawn, so it shows only on the background side.
    pub width_px: f64,
}

impl EdgeStyle {
    /// The outline for `background`, or `None` when `outline` is off. Its
    /// colour is the line colour when that contrasts at least
    /// [`MIN_OUTLINE_CONTRAST`] with the background, otherwise whichever
    /// of the line colour and [`LIGHT_OUTLINE`] contrasts more. It is 1 px
    /// wider than the line (half a pixel on each side), so a silhouette is
    /// a slightly heavier line than an edge inside a part.
    pub fn outline(&self, background: [u8; 3]) -> Option<Outline> {
        if !self.outline {
            return None;
        }
        let ink = contrast_ratio(self.color, background);
        let color =
            if ink >= MIN_OUTLINE_CONTRAST || ink >= contrast_ratio(LIGHT_OUTLINE, background) {
                self.color
            } else {
                LIGHT_OUTLINE
            };
        Some(Outline {
            color,
            width_px: self.width_px + 1.0,
        })
    }
}

#[cfg(test)]
mod tests {
    use crate::scene3d::shapes::cuboid;
    use crate::scene3d::testing::close;
    use crate::scene3d::{
        build_frame, Background, Material, Scene3d, LIGHT_BACKGROUND, VIEWER_BACKGROUND,
    };
    use crate::solid::{Placement, Point3};

    use super::*;

    /// The outline keeps the default ink on the light default background,
    /// turns light on the dark viewer background, and contrasts at least
    /// 3:1 with every grey background.
    #[test]
    fn outline_contrasts_with_any_background() {
        let e = EdgeStyle::default();
        let light = e.outline(LIGHT_BACKGROUND).expect("outline on light");
        assert_eq!(light.color, e.color);
        let dark = e.outline(VIEWER_BACKGROUND).expect("outline on dark");
        assert_eq!(dark.color, LIGHT_OUTLINE);
        assert!(close(dark.width_px, e.width_px + 1.0, 1e-12));
        for v in (0..=255).step_by(5) {
            let bg = [v as u8; 3];
            let c = contrast_ratio(e.outline(bg).unwrap().color, bg);
            assert!(c >= MIN_OUTLINE_CONTRAST, "grey {v}: contrast {c:.2}");
        }
        let off = EdgeStyle {
            outline: false,
            ..e
        };
        assert!(off.outline(VIEWER_BACKGROUND).is_none());
        // The frame carries it.
        let mut s = Scene3d {
            background: Background::VIEWER,
            ..Scene3d::default()
        };
        s.add_mesh(
            &cuboid(Point3::ORIGIN, Point3::new(1.0, 1.0, 1.0)),
            Placement::IDENTITY,
            Material::default(),
        );
        assert_eq!(build_frame(&s, 10, 10).outline, Some(dark));
    }
}
