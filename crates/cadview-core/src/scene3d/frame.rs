//! The frame a backend draws: matrices, resolved light, and the items left
//! after levels of detail and culling.

use std::f64::consts::PI;
use std::sync::Arc;

use crate::lod::{Cull, FrameStats, LodMemory};
use crate::solid::{Aabb3, Point3, Vec3};
use crate::texture::Image;

use super::camera::Projection;
use super::cards::card_matrix;
use super::color::{encode_srgb, srgb_to_linear};
use super::edges::{EdgeStyle, Outline};
use super::environment::{
    exposure_scale, Environment, FrameEnvironment, FrameSun, MIN_SUN_ANGLE_DEG,
};
use super::lights::{frame_lights, FrameLight};
use super::material::{default_section_color, Material};
use super::math::{
    aabb_corners, bounds_of, box_center, mat_mul, placement_matrix, transform_dir, transform_point,
    union_box, Mat4,
};
use super::mesh::RenderMesh;
use super::occlusion::{ao_kernel, AO_RADIUS_FRACTION, AO_SAMPLES};
use super::pattern::{ground_pattern_frame, pattern_frame, PatternFrame};
use super::scene::{
    clip_planes_of, Background, ClipMode, Portal, Scene3d, SceneItem, GROUND_EXTENT, GROUND_FADE,
    MAX_PORTALS,
};
use super::shade::{shade, tone_map, working_glow, LightFrame, Lighting};

/// One item of a [`Frame3d`].
#[derive(Debug, Clone)]
pub struct FrameItem<'a> {
    /// The scene's shared mesh (a backend may key a cache on the `Arc`).
    pub mesh: &'a Arc<RenderMesh>,
    /// Mesh frame to world. Rigid, so it also turns normals.
    pub model: Mat4,
    pub material: Material,
    /// Linear-light flat colour of this item's cut faces.
    pub section_color: [f64; 3],
    /// Edges to draw in this view (vertex index pairs into `mesh`): every
    /// sharp edge plus the smooth edges that are silhouettes from this
    /// eye. Empty when the scene draws no edges. Hidden ones are left to
    /// the depth test.
    pub edges: Vec<[u32; 2]>,
    /// Where the material's pattern sits on this item ([`pattern_frame`]).
    pub pattern: PatternFrame,
    /// The centre of the mesh's box, mesh frame: the axis of a cylinder
    /// texture projection ([`super::texture_uv`]).
    pub centre: Point3,
    /// The index of the scene item.
    pub index: usize,
    /// What the working render draws: `mesh` or a coarser level of it
    /// ([`crate::lod`]). The presentation render traces `mesh`.
    pub draw: &'a Arc<RenderMesh>,
    /// Whether the working render draws this item. The presentation render
    /// traces every item of the frame.
    pub cull: Cull,
    /// Only in [`Frame3d::at_rest`]: an item of a coarser authored level,
    /// which some frames draw in place of the finest.
    pub spare: bool,
}

/// The ground as a backend draws it: a square of side `2 half_size` about
/// `center` at height `z`, flat `color` fading into the frame background
/// between the `fade` radii from `center`. Unlit; darkened only by the
/// ambient occlusion.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct FrameGround {
    pub z: f64,
    pub center: [f64; 2],
    pub half_size: f64,
    /// Inner and outer fade radius (mm).
    pub fade: (f64, f64),
    /// Linear-light colour.
    pub color: [f64; 3],
    /// The ground's material and where its pattern sits, if it has one.
    pub material: Option<(Material, PatternFrame)>,
}

impl FrameGround {
    /// The four corners, counter-clockwise seen from above.
    pub fn corners(&self) -> [Point3; 4] {
        let [x, y] = self.center;
        let h = self.half_size;
        [
            Point3::new(x - h, y - h, self.z),
            Point3::new(x + h, y - h, self.z),
            Point3::new(x + h, y + h, self.z),
            Point3::new(x - h, y + h, self.z),
        ]
    }

    /// The linear colour at world point `(x, y)` before occlusion.
    pub fn color_at(&self, x: f64, y: f64, background: [f64; 3]) -> [f64; 3] {
        let d = ((x - self.center[0]).powi(2) + (y - self.center[1]).powi(2)).sqrt();
        let (a, b) = self.fade;
        let t = ((d - a) / (b - a).max(1e-12)).clamp(0.0, 1.0);
        let s = t * t * (3.0 - 2.0 * t);
        std::array::from_fn(|i| self.color[i] + (background[i] - self.color[i]) * s)
    }
}

/// Ambient occlusion as a backend runs it.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct FrameOcclusion {
    /// Sampling radius, world mm.
    pub radius: f64,
    pub strength: f64,
    /// A nearer surface counts as an occluder only when it is at least
    /// this much (mm) in front of the sample point, so flat and convex
    /// surfaces get none.
    pub bias: f64,
    /// Depth range, in radii: an occluder whose depth differs from the
    /// shaded point's by up to `range.0` radii counts fully, fading to
    /// nothing at `range.1` (so a part far in front of another does not
    /// darken it). The 4 x 4 average only mixes pixels within `range.0`
    /// radii in depth.
    pub range: (f64, f64),
    /// [`ao_kernel`].
    pub kernel: [Vec3; AO_SAMPLES],
}

/// What a backend draws for one image: the 3D twin of
/// [`crate::render::DisplayList`]. All of it in f64; backends cast to f32.
#[derive(Debug, Clone)]
pub struct Frame3d<'a> {
    pub width: u32,
    pub height: u32,
    /// World to eye.
    pub view: Mat4,
    /// Eye to clip (WebGPU depth range).
    pub projection: Mat4,
    /// `projection * view`.
    pub view_projection: Mat4,
    /// Where the viewer is, homogeneous: `(eye, 1)` for perspective, the
    /// unit direction toward the viewer `(back, 0)` for orthographic. The
    /// direction toward the viewer at `p` is `normalize(eye.xyz - p eye.w)`.
    pub eye: [f64; 4],
    /// Unit direction toward the key light, world frame.
    pub key_direction: Vec3,
    /// Unit direction toward the fill light, world frame.
    pub fill_direction: Vec3,
    pub lighting: Lighting,
    /// The edge style, if edges are drawn. Its colour and width also draw
    /// the line where a clip plane cuts a part's faces.
    pub edges: Option<EdgeStyle>,
    /// The contrasting outline for this background, if one is needed
    /// ([`EdgeStyle::outline`]).
    pub outline: Option<Outline>,
    /// Linear-light clear colour.
    pub background: [f64; 3],
    /// The ground, if any.
    pub ground: Option<FrameGround>,
    /// Ambient occlusion, if any.
    pub occlusion: Option<FrameOcclusion>,
    /// Clip planes as `[nx, ny, nz, w]` with a unit normal: a point `p` is
    /// beyond a plane where `n . p + w > 0`. At most [`super::MAX_CLIP_PLANES`].
    pub clip_planes: Vec<[f64; 4]>,
    /// A point is removed when it is beyond any plane, or beyond all of
    /// them ([`ClipMode`]).
    pub clip_mode: ClipMode,
    /// The clip range used by `projection`.
    pub near_far: (f64, f64),
    /// Device pixels per CSS pixel: scales the edge width. 1 from
    /// [`build_frame`]; a shell sets it.
    pub pixel_ratio: f64,
    /// The world size of one pixel at the target's depth (mm). Backends
    /// pull edge lines this far toward the eye so the faces they lie on do
    /// not hide them.
    pub pixel_world: f64,
    /// The presentation render's light ([`Scene3d::environment`]).
    pub environment: FrameEnvironment,
    /// The presentation render's exposure as a factor ([`exposure_scale`]).
    pub exposure: f64,
    /// The scene's portals (at most [`MAX_PORTALS`]).
    pub portals: Vec<Portal>,
    /// The scene's lights (at most [`super::MAX_LIGHTS`]); a light that is not
    /// valid ([`FrameLight::of`]) or has no power is left out.
    pub lights: Vec<FrameLight>,
    /// The images the items' materials refer to ([`super::Texturing`]).
    pub textures: &'a [Arc<Image>],
    /// The scene's items, less those that authored levels of detail leave
    /// out of this frame.
    pub items: Vec<FrameItem<'a>>,
    /// What levels of detail and culling did.
    pub stats: FrameStats,
    /// What the frame was built from.
    scene: &'a Scene3d,
}

/// Build the frame for `scene` at `width` x `height` pixels, with the
/// scene's camera as it is (call [`Scene3d::fit_camera`] first to frame
/// everything).
pub fn build_frame(scene: &Scene3d, width: u32, height: u32) -> Frame3d<'_> {
    build_frame_with(scene, width, height, None)
}

/// [`build_frame`], with the levels of detail of the frame before kept in
/// `memory` (and updated) for hysteresis: what an interactive view calls.
pub fn build_frame_with<'a>(
    scene: &'a Scene3d,
    width: u32,
    height: u32,
    memory: Option<&mut LodMemory>,
) -> Frame3d<'a> {
    let cam = &scene.camera;
    let aspect = width.max(1) as f64 / height.max(1) as f64;
    let bounds = scene.bounds();
    let Background::Solid(bg) = scene.background;
    let background = bg.map(srgb_to_linear);
    let ground = match (scene.ground, bounds) {
        (Some(g), Some(b)) => {
            let reach = 0.5 * ((b.max.x - b.min.x).hypot(b.max.y - b.min.y));
            let reach = reach.max(0.5 * (b.max.z - b.min.z)).max(1e-6);
            let c = box_center(&b);
            Some(FrameGround {
                z: g.height.unwrap_or(b.min.z),
                center: [c.x, c.y],
                half_size: GROUND_EXTENT * reach + (b.max.z - b.min.z),
                fade: (GROUND_FADE.0 * reach, GROUND_FADE.1 * reach),
                color: match g.material {
                    // A colour map: its mean colour stands in for it.
                    Some(m) => {
                        let mean = m
                            .texture
                            .and_then(|t| t.map)
                            .and_then(|i| scene.textures.get(i as usize))
                            .map_or([1.0; 3], |img| img.mean_linear());
                        std::array::from_fn(|k| (m.base_color[k] * mean[k]).clamp(0.0, 1.0))
                    }
                    None => g.color.map_or(background, |c| c.map(srgb_to_linear)),
                },
                material: g.material.map(|m| {
                    let z = g.height.unwrap_or(b.min.z);
                    (m, ground_pattern_frame(&m, Point3::new(c.x, c.y, z)))
                }),
            })
        }
        _ => None,
    };
    // The clip range also encloses the ground square.
    let depth_bounds = match (bounds, ground) {
        (Some(b), Some(g)) => {
            let c = g.corners();
            Some(union_box(&b, &Aabb3::new(c[0], c[2])))
        }
        (b, _) => b,
    };
    let near_far = cam.clip_range(depth_bounds.as_ref());
    let occlusion = match (scene.occlusion, bounds) {
        (Some(o), Some(b)) => {
            let diagonal = (b.max - b.min).length();
            let radius = o
                .radius
                .filter(|r| r.is_finite() && *r > 0.0)
                .unwrap_or(AO_RADIUS_FRACTION * diagonal)
                .max(1e-9);
            Some(FrameOcclusion {
                radius,
                strength: o.strength.clamp(0.0, 1.0),
                bias: 0.03 * radius,
                range: (0.5, 1.5),
                kernel: ao_kernel(),
            })
        }
        _ => None,
    };
    let clip_planes = clip_planes_of(&scene.clip_planes);
    let view = cam.view_matrix();
    let projection = cam.projection_matrix(aspect, near_far.0, near_far.1);
    let eye = match cam.projection {
        Projection::Perspective => {
            let e = cam.eye();
            [e.x, e.y, e.z, 1.0]
        }
        Projection::Orthographic => {
            let b = cam.back();
            [b.x, b.y, b.z, 0.0]
        }
    };
    let l = scene.lighting;
    let to_world = |d: Vec3| {
        let w = match l.frame {
            LightFrame::World => d,
            LightFrame::Camera => {
                cam.right().scale(d.x) + cam.up().scale(d.y) + cam.back().scale(d.z)
            }
        };
        w.normalized().unwrap_or(cam.back())
    };
    let env = scene.environment;
    let k = env.intensity.max(0.0);
    let environment = FrameEnvironment {
        dome: Environment {
            zenith: env.zenith.map(|v| v.max(0.0) * k),
            horizon: env.horizon.map(|v| v.max(0.0) * k),
            ground: env.ground.map(|v| v.max(0.0) * k),
            sun: None,
            intensity: 1.0,
            sweep: env.sweep,
            haze: env.haze,
        },
        sun: env.sun.and_then(|s| {
            let d = match s.frame {
                LightFrame::World => s.direction,
                LightFrame::Camera => {
                    cam.right().scale(s.direction.x)
                        + cam.up().scale(s.direction.y)
                        + cam.back().scale(s.direction.z)
                }
            }
            .normalized()?;
            if !(s.irradiance.is_finite() && s.irradiance > 0.0 && k > 0.0) {
                return None;
            }
            let radius = (0.5 * s.angle_deg.clamp(MIN_SUN_ANGLE_DEG, 90.0)).to_radians();
            let sin2 = radius.sin().powi(2);
            let scale = k * s.irradiance / (PI * sin2);
            Some(FrameSun {
                direction: d,
                cos_radius: radius.cos(),
                radiance: s.color.map(|c| c.max(0.0) * scale),
            })
        }),
    };
    let view_projection = mat_mul(&projection, &view);
    let pixel_world = 2.0 * cam.half_height() / height.max(1) as f64;
    let (items, stats) = frame_items(
        scene,
        FrameView {
            eye,
            up: cam.up(),
            view_projection,
            // The world size of a pixel per mm of distance (perspective), or
            // everywhere (orthographic).
            pixel_per_mm: 2.0 * (0.5 * cam.fov_y).tan() / height.max(1) as f64,
            pixel_world,
            distance: cam.distance,
        },
        memory,
    );
    Frame3d {
        width,
        height,
        view,
        projection,
        view_projection,
        eye,
        key_direction: to_world(l.key_direction),
        fill_direction: to_world(l.fill_direction),
        lighting: l,
        edges: scene.edges,
        outline: scene.edges.and_then(|e| e.outline(bg)),
        background,
        ground,
        occlusion,
        clip_planes,
        clip_mode: scene.clip_mode,
        near_far,
        pixel_ratio: 1.0,
        pixel_world,
        environment,
        exposure: exposure_scale(scene.exposure),
        portals: scene.portals.iter().take(MAX_PORTALS).copied().collect(),
        lights: frame_lights(&scene.lights),
        textures: &scene.textures,
        items,
        stats,
        scene,
    }
}

/// What [`frame_items`] needs of the camera.
struct FrameView {
    eye: [f64; 4],
    up: Vec3,
    view_projection: Mat4,
    pixel_per_mm: f64,
    pixel_world: f64,
    /// The camera's distance from its target.
    distance: f64,
}

impl FrameView {
    /// The world size of a pixel at distance `d` (perspective) or anywhere.
    fn pixel_at(&self, d: f64) -> f64 {
        if self.eye[3] == 0.0 {
            self.pixel_world
        } else {
            (d * self.pixel_per_mm).max(1e-12)
        }
    }

    /// Distance from the eye to the nearest point of `b` (orthographic: to
    /// the target, which sets the scale).
    fn distance(&self, b: &Aabb3) -> f64 {
        if self.eye[3] == 0.0 {
            return 0.0;
        }
        let e = [self.eye[0], self.eye[1], self.eye[2]];
        let lo = [b.min.x, b.min.y, b.min.z];
        let hi = [b.max.x, b.max.y, b.max.z];
        (0..3)
            .map(|k| (lo[k] - e[k]).max(e[k] - hi[k]).max(0.0).powi(2))
            .sum::<f64>()
            .sqrt()
    }

    /// Is `b` wholly outside one side of the view?
    fn outside(&self, b: &Aabb3) -> bool {
        let m = &self.view_projection;
        let clip: Vec<[f64; 4]> = aabb_corners(b)
            .iter()
            .map(|p| {
                std::array::from_fn(|r| m[0][r] * p.x + m[1][r] * p.y + m[2][r] * p.z + m[3][r])
            })
            .collect();
        let all = |f: &dyn Fn(&[f64; 4]) -> bool| clip.iter().all(f);
        all(&|c| c[0] < -c[3])
            || all(&|c| c[0] > c[3])
            || all(&|c| c[1] < -c[3])
            || all(&|c| c[1] > c[3])
            || all(&|c| c[3] <= 0.0)
    }
}

/// The world box of `mesh` placed by `model`: its box's corners moved.
fn placed_box(mesh: &RenderMesh, model: &Mat4) -> Option<Aabb3> {
    let b = mesh.bounds?;
    bounds_of(aabb_corners(&b).iter().map(|&p| transform_point(model, p)))
}

/// The items of a frame: authored levels, culling, automatic levels and
/// edges ([`crate::lod`]).
fn frame_items<'a>(
    scene: &'a Scene3d,
    fv: FrameView,
    mut memory: Option<&mut LodMemory>,
) -> (Vec<FrameItem<'a>>, FrameStats) {
    let mut stats = FrameStats::default();
    // Authored levels: the items of the levels not kept.
    let mut hidden = vec![false; scene.items.len()];
    for (g, group) in scene.lod_groups.iter().enumerate() {
        let d = if fv.eye[3] == 0.0 {
            // Orthographic: the camera's distance, at which a perspective
            // view shows the same scale.
            fv.distance
        } else {
            Point3::new(fv.eye[0], fv.eye[1], fv.eye[2]).distance(group.centre)
        };
        let previous = memory.as_ref().and_then(|m| m.groups.get(&g).copied());
        let keep = group.pick(d, previous);
        if let Some(m) = memory.as_deref_mut() {
            m.groups.insert(g, keep);
        }
        // Items of the other levels, unless the kept level has them too.
        let kept = &group.levels[keep].0;
        for (l, (members, _)) in group.levels.iter().enumerate() {
            if l != keep {
                for &i in members {
                    if let Some(h) = hidden.get_mut(i).filter(|_| !kept.contains(&i)) {
                        *h = true;
                    }
                }
            }
        }
    }
    let mut items = Vec::with_capacity(scene.items.len());
    for (index, it) in scene.items.iter().enumerate() {
        if it.mesh.triangles.is_empty() {
            continue;
        }
        if hidden[index] {
            stats.lod_hidden += 1;
            continue;
        }
        let model = match it.facing {
            None => placement_matrix(&it.placement),
            Some(f) => card_matrix(&it.placement, f, fv.eye, fv.up),
        };
        let full = it.mesh.triangles.len();
        stats.items += 1;
        stats.triangles_full += full;
        let mut draw = &it.mesh;
        let mut cull = Cull::Drawn;
        if let Some(b) = placed_box(&it.mesh, &model) {
            let pixel = fv.pixel_at(fv.distance(&b));
            if scene.cull && fv.outside(&b) {
                cull = Cull::Outside;
            } else if scene.cull && b.min.distance(b.max) < crate::lod::MIN_PIXELS * pixel {
                cull = Cull::Small;
            } else if let Some(Some(lods)) = scene.mesh_lods.get(index) {
                let previous = memory.as_ref().and_then(|m| m.items.get(&index).copied());
                let level = crate::lod::pick_level(lods, pixel, previous);
                if let Some(m) = memory.as_deref_mut() {
                    m.items.insert(index, level);
                }
                if level > 0 {
                    draw = &lods.levels[level - 1].1;
                }
            }
        }
        match cull {
            Cull::Drawn => {
                let n = draw.triangles.len();
                stats.triangles_drawn += n;
                if n < full {
                    stats.coarser += 1;
                    stats.saved_lod += full - n;
                }
            }
            Cull::Outside => {
                stats.outside += 1;
                stats.saved_outside += full;
            }
            Cull::Small => {
                stats.small += 1;
                stats.saved_small += full;
            }
        }
        let edges = if scene.edges.is_some() && cull == Cull::Drawn {
            visible_edges(draw, &model, fv.eye)
        } else {
            Vec::new()
        };
        items.push(FrameItem {
            mesh: &it.mesh,
            model,
            material: it.material,
            section_color: section_color(it),
            edges,
            pattern: pattern_frame(&it.material, &it.mesh, index),
            centre: it.mesh.bounds.map_or(Point3::ORIGIN, |b| box_center(&b)),
            index,
            draw,
            cull,
            spare: false,
        });
    }
    (items, stats)
}

impl<'a> Frame3d<'a> {
    /// The frame with every item of the scene, in the scene's order, whatever
    /// the camera: all authored levels (the coarser ones marked
    /// [`FrameItem::spare`]), camera-facing cards as they are placed, nothing
    /// culled, no edges. For a backend that keeps light from frame to frame.
    pub fn at_rest(&self) -> Frame3d<'a> {
        let scene = self.scene;
        let mut finest = vec![true; scene.items.len()];
        for g in &scene.lod_groups {
            for &i in g.levels.iter().skip(1).flat_map(|l| &l.0) {
                if let Some(f) = finest.get_mut(i) {
                    *f = g.levels[0].0.contains(&i);
                }
            }
        }
        let items = (scene.items.iter().enumerate())
            .filter(|(_, it)| !it.mesh.triangles.is_empty())
            .map(|(index, it)| FrameItem {
                mesh: &it.mesh,
                model: placement_matrix(&it.placement),
                material: it.material,
                section_color: section_color(it),
                edges: Vec::new(),
                pattern: pattern_frame(&it.material, &it.mesh, index),
                centre: it.mesh.bounds.map_or(Point3::ORIGIN, |b| box_center(&b)),
                index,
                draw: &it.mesh,
                cull: Cull::Drawn,
                spare: !finest[index],
            })
            .collect();
        Frame3d {
            items,
            clip_planes: self.clip_planes.clone(),
            portals: self.portals.clone(),
            lights: self.lights.clone(),
            ..*self
        }
    }
}

/// Linear-light flat colour of an item's cut faces.
fn section_color(it: &SceneItem) -> [f64; 3] {
    it.section.map_or_else(
        || default_section_color(&it.material),
        |c| c.map(srgb_to_linear),
    )
}

/// Sharp edges plus the smooth edges that are silhouettes for `eye`
/// (homogeneous, as in [`Frame3d::eye`]), in the mesh's own frame.
fn visible_edges(mesh: &RenderMesh, model: &Mat4, eye: [f64; 4]) -> Vec<[u32; 2]> {
    // Bring the eye into the mesh frame: the inverse of a rigid transform
    // is the transposed rotation applied after removing the translation.
    let t = Vec3::new(model[3][0], model[3][1], model[3][2]);
    let e = Vec3::new(eye[0], eye[1], eye[2]);
    let e = if eye[3] != 0.0 { e + (-t) } else { e };
    let col = |c: usize| Vec3::new(model[c][0], model[c][1], model[c][2]);
    let local = Vec3::new(col(0).dot(e), col(1).dot(e), col(2).dot(e));
    let facing = |f: u32| {
        let n = mesh.face_normals[f as usize];
        if eye[3] == 0.0 {
            n.dot(local) > 0.0
        } else {
            let p = mesh.positions[mesh.triangles[f as usize][0] as usize];
            n.dot(Vec3::new(local.x - p.x, local.y - p.y, local.z - p.z)) > 0.0
        }
    };
    let mut edges = mesh.sharp_edges.clone();
    edges.extend(
        mesh.smooth_edges
            .iter()
            .filter(|e| facing(e.faces[0]) != facing(e.faces[1]))
            .map(|e| e.ends),
    );
    edges
}

impl Frame3d<'_> {
    /// The colour [`shade`] gives a surface at world point `p` with world
    /// normal `n`, tone mapped and sRGB-encoded: what a backend's pixel
    /// there should be (for an emissive material, its [`working_glow`]).
    /// The normal is flipped toward the viewer first, as backends do for
    /// back faces.
    pub fn expected_srgb(&self, p: Point3, n: Vec3, m: &Material) -> [u8; 3] {
        let e = self.eye;
        let v = Vec3::new(e[0] - p.x * e[3], e[1] - p.y * e[3], e[2] - p.z * e[3])
            .normalized()
            .unwrap_or(Vec3::Z);
        let n = n.normalized().unwrap_or(v);
        let n = if n.dot(v) < 0.0 { -n } else { n };
        if let Some(glow) = working_glow(m) {
            let k = 0.8 + 0.2 * n.dot(v).max(0.0);
            return glow.map(|c| encode_srgb(c * k));
        }
        tone_map(shade(
            n,
            v,
            self.key_direction,
            self.fill_direction,
            m,
            &self.lighting,
        ))
        .map(encode_srgb)
    }

    /// A world-space normal for a mesh-frame normal of `item`.
    pub fn world_normal(item: &FrameItem<'_>, n: Vec3) -> Vec3 {
        transform_dir(&item.model, n)
    }
}

#[cfg(test)]
mod tests {
    use crate::scene3d::shapes::{cuboid, cylinder, sphere};
    use crate::scene3d::testing::{close, vclose};
    use crate::scene3d::{Camera3d, ClipPlane, Ground, NamedView, DEFAULT_CREASE_DEG};
    use crate::solid::Placement;
    use crate::texture::Texturing;

    use super::*;

    /// The working render leaves out what is outside the view or under a
    /// pixel, and draws a ball a few pixels across at a coarser level; the
    /// frame's statistics count it.
    #[test]
    fn frames_cull_and_pick_coarser_levels_by_size_on_screen() {
        let mut s = Scene3d {
            camera: Camera3d {
                target: Point3::ORIGIN,
                distance: 1000.0,
                projection: Projection::Perspective,
                ..Camera3d::default()
            },
            ..Scene3d::default()
        };
        let ball = Arc::new(RenderMesh::from_trimesh(
            &sphere(100.0, 32, 64),
            DEFAULT_CREASE_DEG,
        ));
        let tiny = Arc::new(RenderMesh::from_trimesh(
            &sphere(0.05, 8, 16),
            DEFAULT_CREASE_DEG,
        ));
        s.add_shared(ball.clone(), Placement::IDENTITY, Material::default());
        s.add_shared(
            ball.clone(),
            Placement::translation(1e6, 0.0, 0.0),
            Material::default(),
        );
        s.add_shared(tiny, Placement::IDENTITY, Material::default());
        // Without levels: the ball whole, the other two culled.
        let f = build_frame(&s, 100, 100);
        let cull: Vec<Cull> = f.items.iter().map(|i| i.cull).collect();
        assert_eq!(cull, [Cull::Drawn, Cull::Outside, Cull::Small]);
        assert!(Arc::ptr_eq(f.items[0].draw, &ball));
        assert!(f.items[1].edges.is_empty() && f.items[2].edges.is_empty());
        assert_eq!((f.stats.outside, f.stats.small), (1, 1));
        assert_eq!(f.stats.triangles_drawn, ball.triangles.len());
        // With levels, at 25 px: about 19 mm a pixel at the ball, past the
        // first level's cell (11 mm).
        s.prepare_lods();
        let f = build_frame(&s, 25, 25);
        assert!(f.items[0].draw.triangles.len() < ball.triangles.len());
        assert_eq!(f.stats.coarser, 1);
        assert_eq!(
            f.stats.triangles_drawn + f.stats.saved_lod,
            ball.triangles.len()
        );
        // The presentation render's mesh stays the full one, and culling
        // can be turned off.
        assert!(Arc::ptr_eq(f.items[0].mesh, &ball));
        s.cull = false;
        let f = build_frame(&s, 100, 100);
        assert!(f.items.iter().all(|i| i.cull == Cull::Drawn));
    }

    /// A cylinder's rims are sharp; of its side edges only the two on the
    /// outline are drawn, for both projections.
    #[test]
    fn cylinder_draws_rims_and_two_silhouettes() {
        let n = 24;
        let m = RenderMesh::from_trimesh(&cylinder(5.0, 10.0, n), DEFAULT_CREASE_DEG);
        assert_eq!(m.sharp_edges.len(), 2 * n as usize);
        assert_eq!(m.smooth_edges.len(), n as usize);
        for proj in [Projection::Orthographic, Projection::Perspective] {
            let mut scene = Scene3d::default();
            scene.add_mesh(
                &cylinder(5.0, 10.0, n),
                Placement::translation(100.0, 50.0, 0.0),
                Material::default(),
            );
            scene.camera = Camera3d::new(NamedView::Front, proj);
            scene.fit_camera(1.5);
            let f = build_frame(&scene, 300, 200);
            let edges = &f.items[0].edges;
            assert_eq!(edges.len(), 2 * n as usize + 2, "{proj:?}");
            let mesh = f.items[0].mesh;
            let silhouettes: Vec<_> = edges[2 * n as usize..]
                .iter()
                .map(|[a, _]| mesh.positions[*a as usize].x)
                .collect();
            // Ortho: the outline is at x = +-r. Perspective: the tangent
            // from the eye, on a side edge next to x = +-r.
            let tol = match proj {
                Projection::Orthographic => 1e-9,
                Projection::Perspective => 5.0 * (1.0 - 15f64.to_radians().cos()) + 1e-9,
            };
            assert!(
                silhouettes.iter().all(|x| close(x.abs(), 5.0, tol)),
                "{proj:?} {silhouettes:?}"
            );
            assert!(silhouettes[0] * silhouettes[1] < 0.0);
        }
        // No edges when the scene draws none.
        let mut scene = Scene3d {
            edges: None,
            ..Scene3d::default()
        };
        scene.add_mesh(
            &cylinder(5.0, 10.0, n),
            Placement::IDENTITY,
            Material::default(),
        );
        assert!(build_frame(&scene, 30, 20).items[0].edges.is_empty());
    }

    #[test]
    fn frame_resolves_ground_occlusion_and_clip_planes() {
        let mut s = Scene3d::default();
        s.add_mesh(
            &cuboid(Point3::new(0.0, 0.0, 5.0), Point3::new(30.0, 40.0, 17.0)),
            Placement::IDENTITY,
            Material::default(),
        );
        s.ground = Some(Ground::default());
        s.clip_planes.push(ClipPlane {
            point: Point3::new(15.0, 0.0, 0.0),
            normal: Vec3::new(2.0, 0.0, 0.0),
        });
        s.fit_camera(1.5);
        let f = build_frame(&s, 300, 200);
        let g = f.ground.unwrap();
        assert_eq!(g.z, 5.0, "ground at the lowest point");
        assert_eq!(g.center, [15.0, 20.0]);
        assert_eq!(g.color, f.background, "shadow catcher by default");
        // The ground square lies inside the clip range.
        for c in g.corners() {
            let (_, _, z) = s.camera.project(c, 300, 200, f.near_far).unwrap();
            assert!((0.0..=1.0).contains(&z), "ground corner depth {z}");
        }
        let o = f.occlusion.unwrap();
        let diag = (30f64 * 30.0 + 40.0 * 40.0 + 12.0 * 12.0).sqrt();
        assert!(close(o.radius, AO_RADIUS_FRACTION * diag, 1e-12));
        assert_eq!(f.clip_planes, vec![[1.0, 0.0, 0.0, -15.0]]);
        // Section colour: derived, or as given.
        assert_eq!(
            f.items[0].section_color,
            default_section_color(&Material::default())
        );
        s.items[0].section = Some([255, 0, 0]);
        s.ground = Some(Ground {
            height: Some(-3.0),
            color: Some([0, 0, 0]),
            ..Ground::default()
        });
        s.occlusion = None;
        let f = build_frame(&s, 300, 200);
        assert_eq!(f.items[0].section_color, [1.0, 0.0, 0.0]);
        assert_eq!(f.ground.unwrap().z, -3.0);
        assert!(f.occlusion.is_none());
        // Faded colour: the ground colour inside, the background outside.
        let g = f.ground.unwrap();
        assert_eq!(g.color_at(15.0, 20.0, f.background), [0.0; 3]);
        assert_eq!(
            g.color_at(15.0 + g.fade.1, 20.0, f.background),
            f.background
        );
    }

    #[test]
    fn frame_resolves_camera_light_into_world() {
        let mut scene = Scene3d::default();
        scene.add_mesh(
            &cuboid(Point3::ORIGIN, Point3::new(1.0, 1.0, 1.0)),
            Placement::translation(10.0, 0.0, 0.0),
            Material::default(),
        );
        let b = scene.bounds().unwrap();
        assert!(b.min.max_abs_diff(Point3::new(10.0, 0.0, 0.0)) < 1e-12);
        scene.camera.set_view(NamedView::Front);
        scene.lighting.key_direction = Vec3::new(0.0, 0.0, 1.0);
        assert!(scene.fit_camera(1.5));
        let f = build_frame(&scene, 300, 200);
        // A camera-frame light along +Z points at the viewer: -Y in world.
        assert!(vclose(f.key_direction, -Vec3::Y, 1e-12));
        assert_eq!(f.eye[3], 0.0);
        assert_eq!(f.items.len(), 1);
        // The front face gets the full key light.
        let c = f.expected_srgb(Point3::new(10.5, 0.0, 0.5), -Vec3::Y, &Material::default());
        let lin = tone_map(shade(
            -Vec3::Y,
            -Vec3::Y,
            -Vec3::Y,
            f.fill_direction,
            &Material::default(),
            &scene.lighting,
        ));
        assert_eq!(c, lin.map(encode_srgb));
    }

    #[test]
    fn a_textured_ground_shows_its_maps_mean_in_the_working_render() {
        let mut s = Scene3d::default();
        s.add_mesh(
            &cuboid(Point3::ORIGIN, Point3::new(1.0, 1.0, 1.0)),
            Placement::IDENTITY,
            Material::default(),
        );
        // Half black, half white (and a transparent pixel that counts not).
        s.textures = vec![Arc::new(Image {
            width: 3,
            height: 1,
            rgba: vec![0, 0, 0, 255, 255, 255, 255, 255, 9, 9, 9, 0],
        })];
        s.ground = Some(Ground {
            height: None,
            color: None,
            material: Some(Material {
                base_color: [0.5, 1.0, 1.0],
                texture: Some(Texturing {
                    map: Some(0),
                    ..Texturing::default()
                }),
                ..Material::default()
            }),
        });
        let f = build_frame(&s, 64, 64);
        let c = f.ground.unwrap().color;
        assert!(
            (c[0] - 0.25).abs() < 1e-12 && (c[1] - 0.5).abs() < 1e-12,
            "{c:?}"
        );
    }

    /// At rest a frame has every item, the same from every camera: authored
    /// levels do not switch, cards do not turn and nothing is culled.
    #[test]
    fn a_frame_at_rest_does_not_depend_on_the_camera() {
        let mut s = Scene3d::default();
        let cube = cuboid(Point3::new(-1.0, -1.0, -1.0), Point3::new(1.0, 1.0, 1.0));
        for _ in 0..4 {
            s.add_mesh(&cube, Placement::IDENTITY, Material::default());
        }
        s.items[3].facing = Some(crate::scene3d::CardFacing::Camera);
        s.lod_groups.push(crate::lod::LodGroup {
            centre: Point3::ORIGIN,
            levels: vec![
                (vec![0], 10.0),
                (vec![0, 1], 100.0),
                (vec![2], f64::INFINITY),
            ],
        });
        let of = |s: &Scene3d| -> Vec<(usize, Mat4, bool)> {
            (build_frame(s, 64, 64).at_rest().items.iter())
                .map(|i| (i.index, i.model, i.spare))
                .collect()
        };
        s.camera.distance = 5.0;
        let near = of(&s);
        s.camera.distance = 5000.0;
        s.camera.yaw += 1.0;
        assert_eq!(near, of(&s));
        let spare: Vec<bool> = near.iter().map(|i| i.2).collect();
        assert_eq!(spare, [false, true, true, false]);
        assert_eq!(near[3].1, placement_matrix(&Placement::IDENTITY));
        assert_eq!(build_frame(&s, 64, 64).items.len(), 2);
    }
}
