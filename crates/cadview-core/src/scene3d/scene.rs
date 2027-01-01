//! What a 3D view shows: items, background, ground, clip planes, portals,
//! and the whole [`Scene3d`].

use std::collections::HashMap;
use std::sync::Arc;

use crate::lod::{LodGroup, MeshLods};
use crate::render::FIT_MARGIN;
use crate::solid::{Aabb3, Placement, Point3, TriMesh, Vec3};
use crate::texture::Image;

use super::camera::Camera3d;
use super::cards::CardFacing;
use super::edges::EdgeStyle;
use super::environment::Environment;
use super::lights::Light;
use super::material::Material;
use super::math::{
    aabb_corners, bounds_of, box_center, placement_matrix, transform_point, union_box,
};
use super::mesh::{RenderMesh, DEFAULT_CREASE_DEG};
use super::occlusion::Occlusion;
use super::shade::Lighting;

/// One drawable: a mesh placed rigidly in the world with a material.
#[derive(Debug, Clone, PartialEq)]
pub struct SceneItem {
    /// Shared, so many items can draw one mesh and the scene clones cheaply.
    /// Backends may key caches of prepared geometry on this allocation, so
    /// items that repeat a part should clone the `Arc`, not the mesh.
    pub mesh: Arc<RenderMesh>,
    pub placement: Placement,
    pub material: Material,
    /// sRGB colour of this part's cut faces in a cutaway view; `None` for
    /// [`super::default_section_color`].
    pub section: Option<[u8; 3]>,
    /// A card that turns toward the camera in every frame ([`super::card_matrix`]);
    /// `None` for an item drawn at its placement.
    pub facing: Option<CardFacing>,
}

/// Default background of a 3D render: a light neutral grey (sRGB). Edges,
/// shadows and the ground's contact shadow all read against it.
pub const LIGHT_BACKGROUND: [u8; 3] = [236, 237, 240];

/// The 2D viewer's dark background (sRGB), for 3D views that sit next to
/// it.
pub const VIEWER_BACKGROUND: [u8; 3] = {
    let c = crate::render::DEFAULT_BACKGROUND;
    [c.r, c.g, c.b]
};

/// Background of a 3D view.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Background {
    /// One colour, sRGB-encoded (drawn as given, not tone mapped).
    Solid([u8; 3]),
}

impl Background {
    /// The 2D viewer's dark background ([`VIEWER_BACKGROUND`]).
    pub const VIEWER: Background = Background::Solid(VIEWER_BACKGROUND);

    /// The colour, sRGB-encoded.
    pub fn srgb(&self) -> [u8; 3] {
        let Background::Solid(c) = *self;
        c
    }
}

impl Default for Background {
    /// [`LIGHT_BACKGROUND`].
    fn default() -> Self {
        Background::Solid(LIGHT_BACKGROUND)
    }
}

/// A ground plane under the scene. It is not part of the fit or the
/// scene's bounds and is never cut by clip planes. It receives the
/// ambient-occlusion darkening (the soft contact shadow) but no other
/// lighting.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Ground {
    /// World Z of the plane; `None` for the scene's lowest point.
    pub height: Option<f64>,
    /// sRGB colour; `None` for the background colour, which makes the
    /// ground a shadow catcher: only the contact shadow shows. A colour
    /// fades into the background with distance from the scene.
    pub color: Option<[u8; 3]>,
    /// A material for the presentation render (colour, roughness, a
    /// pattern such as [`super::Pattern::Mottle`]), in the ground's own frame
    /// ([`super::ground_pattern_frame`]). Its colour replaces `color`; the working
    /// render draws that colour only. `None`: a Lambert surface of `color`.
    pub material: Option<Material>,
}

/// Size of the drawn ground square: half its side is this many times the
/// scene's horizontal half-diagonal (plus the scene height, for tall thin
/// scenes).
pub const GROUND_EXTENT: f64 = 6.0;

/// A coloured ground fades into the background between these multiples of
/// the scene's horizontal half-diagonal from its centre.
pub const GROUND_FADE: (f64, f64) = (1.4, 3.0);

/// A clip plane for cutaway views: it removes the half-space its normal
/// points into. Parts are cut (the ground and nothing else is not); the cut
/// faces of a closed part are filled with its section colour, so it does
/// not look hollow.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ClipPlane {
    /// A point on the plane.
    pub point: Point3,
    /// Points into the removed side (need not be unit).
    pub normal: Vec3,
}

/// Most clip planes a scene may carry.
pub const MAX_CLIP_PLANES: usize = 4;

/// How a scene's clip planes combine.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ClipMode {
    /// Remove what lies beyond any plane: one plane takes off a half, two
    /// keep a quarter.
    #[default]
    Any,
    /// Remove only what lies beyond every plane: two planes take out a
    /// wedge, the classic quarter cutaway.
    All,
}

/// A rectangle through which the environment's dome lights an interior: a
/// window or a door opening. A path tracer samples the dome through it
/// directly (next-event estimation), as it does the sun, instead of waiting
/// for a bounce to find the opening; that is what lets an interior lit
/// through a window converge. It changes how fast the image converges, not
/// what it converges to: light from the dome that does not come through a
/// portal still arrives the ordinary way.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Portal {
    /// One corner.
    pub origin: Point3,
    /// The two edges from that corner, perpendicular to each other.
    pub u: Vec3,
    pub v: Vec3,
}

/// Most portals a scene may carry.
pub const MAX_PORTALS: usize = 4;

impl Portal {
    /// The portal if its edges are finite, non-zero and perpendicular (to
    /// 1e-6 of their lengths), else why not.
    pub fn checked(origin: Point3, u: Vec3, v: Vec3) -> Result<Portal, String> {
        let (lu, lv) = (u.length(), v.length());
        if !(origin.is_finite() && lu.is_finite() && lv.is_finite() && lu > 0.0 && lv > 0.0) {
            return Err("a portal needs a finite corner and two non-zero edges".into());
        }
        if u.dot(v).abs() > 1e-6 * lu * lv {
            return Err("a portal's edges must be perpendicular (a rectangle)".into());
        }
        Ok(Portal { origin, u, v })
    }

    /// Area (mm^2).
    pub fn area(&self) -> f64 {
        self.u.cross(self.v).length()
    }
}

/// Everything a 3D view shows. Several parts are several items, each with
/// its own placement (an exploded view is a change of placements, see
/// [`Scene3d::explode`]) and material.
#[derive(Debug, Clone, PartialEq)]
pub struct Scene3d {
    pub items: Vec<SceneItem>,
    pub background: Background,
    pub lighting: Lighting,
    pub camera: Camera3d,
    /// Sharp edges and silhouettes drawn over the shading; `None` for
    /// shading only.
    pub edges: Option<EdgeStyle>,
    /// Ambient occlusion (depth cues and the ground's contact shadow);
    /// `None` for none.
    pub occlusion: Option<Occlusion>,
    /// A ground plane; `None` for none.
    pub ground: Option<Ground>,
    /// Cutaway: geometry on the far side of these is removed (at most
    /// [`MAX_CLIP_PLANES`]; [`super::build_frame`] keeps the first ones), on the
    /// far side of any of them or of all of them as `clip_mode` says.
    pub clip_planes: Vec<ClipPlane>,
    pub clip_mode: ClipMode,
    /// What lights the presentation render (the working render uses
    /// `lighting` instead).
    pub environment: Environment,
    /// Exposure of the presentation render in stops ([`super::exposure_scale`]);
    /// the working render ignores it.
    pub exposure: f64,
    /// Openings through which the dome lights an interior (at most
    /// [`MAX_PORTALS`]); the working render ignores them.
    pub portals: Vec<Portal>,
    /// Lights of the presentation render (at most [`super::MAX_LIGHTS`]); the
    /// working render ignores them.
    pub lights: Vec<Light>,
    /// The images materials refer to by index ([`super::Texturing`]), at most
    /// [`super::MAX_TEXTURES`].
    pub textures: Vec<Arc<Image>>,
    /// Objects with authored levels of detail: a frame keeps one level of
    /// each and leaves the other levels' items out, in both renders.
    pub lod_groups: Vec<LodGroup>,
    /// The automatic levels of each item's mesh ([`Scene3d::prepare_lods`]),
    /// shared by items that share a mesh; empty for none (every item drawn
    /// at full detail).
    pub mesh_lods: Vec<Option<Arc<MeshLods>>>,
    /// Leave items outside the view, or under a pixel across, out of the
    /// working render.
    pub cull: bool,
}

impl Default for Scene3d {
    /// Light background, default lighting and edges, ambient occlusion on,
    /// no ground, no clip planes, the studio environment at exposure 0.
    fn default() -> Self {
        Scene3d {
            items: Vec::new(),
            background: Background::default(),
            lighting: Lighting::default(),
            camera: Camera3d::default(),
            edges: Some(EdgeStyle::default()),
            occlusion: Some(Occlusion::default()),
            ground: None,
            clip_planes: Vec::new(),
            clip_mode: ClipMode::Any,
            environment: Environment::default(),
            exposure: 0.0,
            portals: Vec::new(),
            lights: Vec::new(),
            textures: Vec::new(),
            lod_groups: Vec::new(),
            mesh_lods: Vec::new(),
            cull: true,
        }
    }
}

impl Scene3d {
    /// Add `mesh` at `placement` with `material`, deriving normals at
    /// [`DEFAULT_CREASE_DEG`].
    pub fn add_mesh(&mut self, mesh: &TriMesh, placement: Placement, material: Material) {
        self.add_shared(
            Arc::new(RenderMesh::from_trimesh(mesh, DEFAULT_CREASE_DEG)),
            placement,
            material,
        );
    }

    /// Add one more placement of an already prepared mesh. Repeated parts
    /// share the mesh, and backends prepare it once.
    pub fn add_shared(&mut self, mesh: Arc<RenderMesh>, placement: Placement, material: Material) {
        self.items.push(SceneItem {
            mesh,
            placement,
            material,
            section: None,
            facing: None,
        });
    }

    /// Make the automatic levels of detail of every item's mesh
    /// ([`MeshLods::of`]), once per shared mesh. The working render then
    /// draws each item at the coarsest level its size on screen allows.
    pub fn prepare_lods(&mut self) {
        let mut made: HashMap<usize, Option<Arc<MeshLods>>> = HashMap::new();
        self.mesh_lods = self
            .items
            .iter()
            .map(|it| {
                made.entry(Arc::as_ptr(&it.mesh) as usize)
                    .or_insert_with(|| {
                        let l = MeshLods::of(&it.mesh);
                        (!l.levels.is_empty()).then(|| Arc::new(l))
                    })
                    .clone()
            })
            .collect();
    }

    /// The world box of every placed vertex, or `None` for an empty scene.
    pub fn bounds(&self) -> Option<Aabb3> {
        let boxes: Vec<Aabb3> = (0..self.items.len())
            .filter_map(|i| self.item_bounds(i))
            .collect();
        bounds_of(boxes.iter().flat_map(|b| [b.min, b.max]))
    }

    /// The world box of item `i`, or `None` for an empty mesh or a wrong
    /// index. Exact: an item that is only moved takes its mesh's box moved
    /// (the same numbers as moving every vertex); a turned one transforms
    /// every vertex.
    pub fn item_bounds(&self, i: usize) -> Option<Aabb3> {
        let item = self.items.get(i)?;
        if item.placement.rotation == [1.0, 0.0, 0.0, 0.0] {
            let b = item.mesh.bounds?;
            let t = item.placement.translation;
            let moved = |p: Point3| Point3::new(p.x + t.x, p.y + t.y, p.z + t.z);
            return Some(Aabb3::new(moved(b.min), moved(b.max)));
        }
        let m = placement_matrix(&item.placement);
        bounds_of(item.mesh.positions.iter().map(|&p| transform_point(&m, p)))
    }

    /// Fit the camera to the whole scene with the 2D renderer's margin
    /// ([`FIT_MARGIN`]). With clip planes that remove what lies beyond any
    /// of them, it fits the part of the scene's box that the planes keep
    /// (the whole box if they keep nothing); planes that only remove a
    /// wedge ([`ClipMode::All`]) keep the whole box in view.
    /// Returns `false` for an empty scene.
    pub fn fit_camera(&mut self, aspect: f64) -> bool {
        let Some(all) = self.bounds() else {
            return false;
        };
        let kept = match self.clip_mode {
            ClipMode::Any => clip_planes_of(&self.clip_planes)
                .iter()
                .try_fold(all, |b, p| clip_box(&b, p))
                .unwrap_or(all),
            ClipMode::All => all,
        };
        self.camera.fit(&kept, aspect, FIT_MARGIN)
    }

    /// Exploded view: move every item away from the assembly's centre (see
    /// [`explode_offsets`]). Fit the camera afterwards.
    pub fn explode(&mut self, factor: f64, axes: [bool; 3]) {
        let boxes: Vec<Option<Aabb3>> =
            (0..self.items.len()).map(|i| self.item_bounds(i)).collect();
        for (item, d) in self
            .items
            .iter_mut()
            .zip(explode_offsets(&boxes, factor, axes))
        {
            item.placement.translation = item.placement.translation + d;
        }
    }
}

/// Clip planes as `[nx, ny, nz, w]` with unit normals (see
/// [`super::Frame3d::clip_planes`]); degenerate ones are dropped, at most
/// [`MAX_CLIP_PLANES`] kept.
pub(super) fn clip_planes_of(planes: &[ClipPlane]) -> Vec<[f64; 4]> {
    planes
        .iter()
        .filter_map(|p| {
            let n = p.normal.normalized()?;
            p.point.is_finite().then(|| {
                [
                    n.x,
                    n.y,
                    n.z,
                    -n.dot(Vec3::new(p.point.x, p.point.y, p.point.z)),
                ]
            })
        })
        .take(MAX_CLIP_PLANES)
        .collect()
}

/// The box of the part of `b` a clip plane keeps (`n . p + w <= 0`), or
/// `None` when it keeps nothing. Exact for one plane: the corners on the
/// kept side plus the points where the box's edges cross the plane.
fn clip_box(b: &Aabb3, [nx, ny, nz, w]: &[f64; 4]) -> Option<Aabb3> {
    let corners = aabb_corners(b);
    let f = |p: Point3| nx * p.x + ny * p.y + nz * p.z + w;
    let mut points: Vec<Point3> = corners.iter().copied().filter(|&p| f(p) <= 0.0).collect();
    // Edges join corners whose index differs in one bit (x = 1, y = 2, z = 4).
    for i in 0..8usize {
        for bit in [1usize, 2, 4] {
            let j = i | bit;
            if j == i {
                continue;
            }
            let (a, c) = (corners[i], corners[j]);
            let (fa, fc) = (f(a), f(c));
            if (fa < 0.0 && fc > 0.0) || (fa > 0.0 && fc < 0.0) {
                let t = fa / (fa - fc);
                points.push(a + (c - a).scale(t));
            }
        }
    }
    bounds_of(points.into_iter())
}

/// Exploded-view offsets: for each box, `factor` times the vector from the
/// centre of all boxes together to the box's own centre, with the
/// components of the axes not chosen (`[x, y, z]`) set to zero. An item
/// without a box (`None`) stays put. Knows boxes and nothing else.
pub fn explode_offsets(boxes: &[Option<Aabb3>], factor: f64, axes: [bool; 3]) -> Vec<Vec3> {
    let all = boxes.iter().flatten().fold(None, |acc: Option<Aabb3>, b| {
        Some(acc.map_or(*b, |a| union_box(&a, b)))
    });
    let Some(all) = all else {
        return vec![Vec3::new(0.0, 0.0, 0.0); boxes.len()];
    };
    let c = box_center(&all);
    let pick = |on: bool, v: f64| if on { v * factor } else { 0.0 };
    boxes
        .iter()
        .map(|b| match b {
            Some(b) => {
                let d = box_center(b) - c;
                Vec3::new(pick(axes[0], d.x), pick(axes[1], d.y), pick(axes[2], d.z))
            }
            None => Vec3::new(0.0, 0.0, 0.0),
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use crate::scene3d::shapes::cuboid;
    use crate::scene3d::testing::vclose;

    use super::*;

    #[test]
    fn explode_moves_items_away_from_the_centre() {
        let b = |x0: f64, x1: f64, z0: f64, z1: f64| {
            Some(Aabb3::new(
                Point3::new(x0, 0.0, z0),
                Point3::new(x1, 1.0, z1),
            ))
        };
        // Union box x 0..10, z 0..4: centre (5, 0.5, 2).
        let boxes = [b(0.0, 2.0, 0.0, 1.0), b(8.0, 10.0, 3.0, 4.0), None];
        let d = explode_offsets(&boxes, 0.5, [true, false, true]);
        assert!(vclose(d[0], Vec3::new(-2.0, 0.0, -0.75), 1e-12));
        assert!(vclose(d[1], Vec3::new(2.0, 0.0, 0.75), 1e-12));
        assert!(vclose(d[2], Vec3::new(0.0, 0.0, 0.0), 0.0));
        // On a scene: the translations move by the offsets, and a centred
        // item stays.
        let mut s = Scene3d::default();
        let unit = cuboid(Point3::ORIGIN, Point3::new(1.0, 1.0, 1.0));
        for x in [0.0, 4.5, 9.0] {
            s.add_mesh(
                &unit,
                Placement::translation(x, 0.0, 0.0),
                Material::default(),
            );
        }
        s.explode(1.0, [true, true, true]);
        let xs: Vec<f64> = s.items.iter().map(|i| i.placement.translation.x).collect();
        assert_eq!(xs, vec![-4.5, 4.5, 13.5]);
        assert!(explode_offsets(&[None], 1.0, [true; 3])[0].length() == 0.0);
    }
}
