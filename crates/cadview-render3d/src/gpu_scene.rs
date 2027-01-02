//! The scene as the shaders in `wgsl/` read it: one buffer each for the
//! two levels of bounding volume hierarchies ([`crate::bvh`]), triangles,
//! vertex normals and lights, placed items and materials, and the `Globals`
//! block (camera and light). The path tracer traces it; the realtime render
//! shades with it and traces it for the light it caches.

use crate::bvh::{Aabb, Bvh, Node};
use crate::texture::GpuTextures;
use crate::trace::{TraceSettings, ADAPTIVE_MIN_SAMPLES};
use crate::Gpu;
use cadview_core::scene3d::{
    mat_inverse, mat_vec, Frame3d, FrameItem, Mat4, Pattern, RenderMesh, MAX_CLIP_PLANES,
    MAX_PORTALS,
};
use std::collections::HashMap;
use std::sync::Arc;
use wgpu::util::DeviceExt;

/// The shared shader sources in the order they depend on each other: the
/// scene and its bindings, surfaces, rays, lobes, surroundings.
pub(crate) fn shared_wgsl() -> String {
    [
        crate::texture::WGSL,
        include_str!("wgsl/scene.wgsl"),
        include_str!("wgsl/surface.wgsl"),
        include_str!("wgsl/rays.wgsl"),
        include_str!("wgsl/lobes.wgsl"),
        include_str!("wgsl/sky.wgsl"),
    ]
    .join("\n")
}

/// The core's tone curve, `tone_map`.
pub(crate) const TONE_WGSL: &str = include_str!("wgsl/tone.wgsl");

/// Bytes of one item of `Globals` in `trace.wgsl`.
pub(crate) const GLOBALS_SIZE: usize = (14 + MAX_CLIP_PLANES + 2 + 3 * MAX_PORTALS + 1) * 16;
/// Flags in the last word of an instance, beside 1 for holes: a spare item
/// ([`FrameItem::spare`]); one drawn somewhere else than it is at rest, with
/// its matrix at rest in the place of the inverse.
pub(crate) const INSTANCE_SPARE: u32 = 4;
pub(crate) const INSTANCE_TURNED: u32 = 2;
pub(crate) const INSTANCE_SIZE: usize = 2 * 64 + 16;
pub(crate) const MATERIAL_SIZE: usize = 13 * 16;
pub(crate) const TRI_SIZE: usize = 48;
/// Most emitting parts sampled directly (more emit, found only by paths).
pub const MAX_EMITTERS: usize = 128;
/// A cached mesh hierarchy unused for this many frames is dropped.
const CACHE_FRAMES: u64 = 3;

/// One mesh's hierarchy and triangles in leaf order, mesh frame.
struct MeshBvh {
    /// Keeps the allocation (and so the cache key) alive.
    _mesh: Arc<RenderMesh>,
    nodes: Vec<Node>,
    /// p0, e1, e2 as f32 with the vertex indices in the w components.
    tris: Vec<[f32; 12]>,
    normals: Vec<[f32; 4]>,
    /// Box of the mesh (its root).
    bounds: Aabb,
    last_used: u64,
}

impl MeshBvh {
    fn build(mesh: &Arc<RenderMesh>, now: u64) -> MeshBvh {
        let pos: Vec<[f32; 3]> = mesh
            .positions
            .iter()
            .map(|p| [p.x as f32, p.y as f32, p.z as f32])
            .collect();
        let boxes: Vec<Aabb> = mesh
            .triangles
            .iter()
            .map(|t| {
                let mut b = Aabb::EMPTY;
                for &i in t {
                    b.grow_point(pos[i as usize].map(f64::from));
                }
                b
            })
            .collect();
        let bvh = Bvh::build(&boxes);
        let tris = bvh
            .order
            .iter()
            .map(|&ti| {
                let [a, b, c] = mesh.triangles[ti as usize];
                let (p0, p1, p2) = (pos[a as usize], pos[b as usize], pos[c as usize]);
                let e1: [f32; 3] = std::array::from_fn(|k| p1[k] - p0[k]);
                let e2: [f32; 3] = std::array::from_fn(|k| p2[k] - p0[k]);
                [
                    p0[0],
                    p0[1],
                    p0[2],
                    f32::from_bits(a),
                    e1[0],
                    e1[1],
                    e1[2],
                    f32::from_bits(b),
                    e2[0],
                    e2[1],
                    e2[2],
                    f32::from_bits(c),
                ]
            })
            .collect();
        let normals = mesh
            .normals
            .iter()
            .map(|n| [n.x as f32, n.y as f32, n.z as f32, 0.0])
            .collect();
        let mut bounds = Aabb::EMPTY;
        for b in &boxes {
            bounds.grow(b);
        }
        MeshBvh {
            _mesh: Arc::clone(mesh),
            nodes: bvh.nodes,
            tris,
            normals,
            bounds,
            last_used: now,
        }
    }
}

pub(crate) fn push_f32(buf: &mut Vec<u8>, values: &[f32]) {
    for v in values {
        buf.extend_from_slice(&v.to_le_bytes());
    }
}

pub(crate) fn push_u32(buf: &mut Vec<u8>, values: &[u32]) {
    for v in values {
        buf.extend_from_slice(&v.to_le_bytes());
    }
}

pub(crate) fn mat_f32(m: &Mat4) -> [f32; 16] {
    let mut out = [0.0f32; 16];
    for c in 0..4 {
        for r in 0..4 {
            out[c * 4 + r] = m[c][r] as f32;
        }
    }
    out
}

pub(crate) fn v4(c: [f64; 3], w: f64) -> [f32; 4] {
    [c[0] as f32, c[1] as f32, c[2] as f32, w as f32]
}

pub(crate) fn lum(c: [f64; 3]) -> f64 {
    0.2126 * c[0] + 0.7152 * c[1] + 0.0722 * c[2]
}

/// The light table `trace.wgsl` reads after the vertex normals (see its
/// "Lights" section): the frame's lights, then the emitting items, each four
/// vec4; then the strings' bulbs and the emitting items' triangles in world
/// space. Indices are from the table's start.
struct LightTable {
    data: Vec<[f32; 4]>,
    entries: u32,
    /// Per frame item: 1 + its entry, or 0.
    emitter_of: Vec<u32>,
}

/// Does `m` emit light?
pub(crate) fn emits(m: &cadview_core::scene3d::Material) -> bool {
    m.emission.iter().any(|&e| e.is_finite() && e > 0.0)
}

fn light_table(frame: &Frame3d<'_>) -> LightTable {
    let mut entries: Vec<[[f32; 4]; 4]> = Vec::new();
    let mut tail: Vec<[f32; 4]> = Vec::new();
    // Tail indices are fixed up once the entry count is known.
    let mut fix: Vec<usize> = Vec::new();
    let f = |v: f64| v as f32;
    let bits = |v: u32| f32::from_bits(v);
    for l in &frame.lights {
        let y = lum(l.intensity);
        if l.centers.len() == 1 {
            let c = l.centers[0];
            let (kind, axis, co, ci) = match l.spot {
                Some((a, co, ci)) => (1.0, [a.x, a.y, a.z], co, ci),
                None => (0.0, [0.0; 3], -2.0, -1.0),
            };
            entries.push([
                [f(c.x), f(c.y), f(c.z), f(l.radius)],
                v4(l.intensity, kind),
                [f(axis[0]), f(axis[1]), f(axis[2]), f(co)],
                [f(ci), f(y), 0.0, 0.0],
            ]);
        } else {
            // A string: its bulbs' bounding sphere, then the bulbs.
            let n = l.centers.len();
            let mut lo = [f64::INFINITY; 3];
            let mut hi = [f64::NEG_INFINITY; 3];
            for c in &l.centers {
                for (k, v) in [c.x, c.y, c.z].into_iter().enumerate() {
                    lo[k] = lo[k].min(v);
                    hi[k] = hi[k].max(v);
                }
            }
            let mid: [f64; 3] = std::array::from_fn(|k| 0.5 * (lo[k] + hi[k]));
            let reach = l
                .centers
                .iter()
                .map(|c| {
                    ((c.x - mid[0]).powi(2) + (c.y - mid[1]).powi(2) + (c.z - mid[2]).powi(2))
                        .sqrt()
                })
                .fold(0.0, f64::max)
                + l.radius;
            fix.push(entries.len());
            entries.push([
                [f(mid[0]), f(mid[1]), f(mid[2]), f(reach * 1.0001 + 1e-3)],
                v4(l.intensity, 2.0),
                [bits(tail.len() as u32), bits(n as u32), f(l.radius), 0.0],
                [0.0, f(y * n as f64), 0.0, 0.0],
            ]);
            for c in &l.centers {
                tail.push([f(c.x), f(c.y), f(c.z), 0.0]);
            }
        }
    }
    let mut emitter_of = vec![0u32; frame.items.len()];
    let mut emitters = 0;
    for (i, it) in frame.items.iter().enumerate() {
        if emitters >= MAX_EMITTERS || !shines(it) {
            continue;
        }
        let m = it.mesh;
        let world: Vec<[f64; 3]> = m
            .positions
            .iter()
            .map(|p| {
                let w = mat_vec(&it.model, [p.x, p.y, p.z, 1.0]);
                [w[0], w[1], w[2]]
            })
            .collect();
        let mut tris = Vec::with_capacity(m.triangles.len());
        let mut area = 0.0;
        let (mut lo, mut hi) = ([f64::INFINITY; 3], [f64::NEG_INFINITY; 3]);
        for t in &m.triangles {
            let [a, b, c] = t.map(|k| world[k as usize]);
            let e1: [f64; 3] = std::array::from_fn(|k| b[k] - a[k]);
            let e2: [f64; 3] = std::array::from_fn(|k| c[k] - a[k]);
            let cr = [
                e1[1] * e2[2] - e1[2] * e2[1],
                e1[2] * e2[0] - e1[0] * e2[2],
                e1[0] * e2[1] - e1[1] * e2[0],
            ];
            let ta = 0.5 * (cr[0] * cr[0] + cr[1] * cr[1] + cr[2] * cr[2]).sqrt();
            if ta.is_nan() || ta <= 0.0 {
                continue;
            }
            for p in [a, b, c] {
                for k in 0..3 {
                    lo[k] = lo[k].min(p[k]);
                    hi[k] = hi[k].max(p[k]);
                }
            }
            area += ta;
            tris.push((a, e1, e2, area));
        }
        if tris.is_empty() {
            continue;
        }
        let mid: [f64; 3] = std::array::from_fn(|k| 0.5 * (lo[k] + hi[k]));
        let reach = 0.5
            * ((hi[0] - lo[0]).powi(2) + (hi[1] - lo[1]).powi(2) + (hi[2] - lo[2]).powi(2)).sqrt();
        let e = it
            .material
            .emission
            .map(|v| if v.is_finite() { v.max(0.0) } else { 0.0 });
        fix.push(entries.len());
        emitter_of[i] = entries.len() as u32 + 1;
        entries.push([
            [f(mid[0]), f(mid[1]), f(mid[2]), f(reach.max(1e-3))],
            v4(e, 3.0),
            [
                bits(tail.len() as u32),
                bits(tris.len() as u32),
                f(area),
                0.0,
            ],
            [0.0, f(lum(e) * area), 0.0, 0.0],
        ]);
        let n = tris.len();
        for (k, (a, e1, e2, run)) in tris.into_iter().enumerate() {
            // The running share of the area; the last is exactly 1.
            let share = if k + 1 == n { 1.0 } else { run / area };
            tail.push([f(a[0]), f(a[1]), f(a[2]), f(share)]);
            tail.push([f(e1[0]), f(e1[1]), f(e1[2]), 0.0]);
            tail.push([f(e2[0]), f(e2[1]), f(e2[2]), 0.0]);
        }
        emitters += 1;
    }
    let base = 4 * entries.len() as u32;
    for i in fix {
        let first = entries[i][2][0].to_bits() + base;
        entries[i][2][0] = f32::from_bits(first);
    }
    let mut data: Vec<[f32; 4]> = entries.iter().flatten().copied().collect();
    data.extend(tail);
    LightTable {
        data,
        entries: entries.len() as u32,
        emitter_of,
    }
}

/// Is the item in the light table, room permitting?
pub(crate) fn shines(it: &FrameItem<'_>) -> bool {
    emits(&it.material) && !it.mesh.triangles.is_empty() && !it.spare
}

/// Entries of `frame`'s light table (as [`light_table`] counts them).
pub(crate) fn light_entries(frame: &Frame3d<'_>) -> u32 {
    let emitters = frame
        .items
        .iter()
        .filter(|it| shines(it))
        .count()
        .min(MAX_EMITTERS);
    (frame.lights.len() + emitters) as u32
}

pub(crate) fn mesh_key(m: &Arc<RenderMesh>) -> usize {
    Arc::as_ptr(m) as usize
}

/// The world box of a mesh-frame box under `model`, padded for the f32
/// transforms in the shader.
pub(crate) fn world_box(b: &Aabb, model: &Mat4) -> Aabb {
    let mut out = Aabb::EMPTY;
    for i in 0..8 {
        let p = [
            if i & 1 == 0 { b.lo[0] } else { b.hi[0] },
            if i & 2 == 0 { b.lo[1] } else { b.hi[1] },
            if i & 4 == 0 { b.lo[2] } else { b.hi[2] },
        ];
        let w: [f64; 3] = std::array::from_fn(|r| {
            model[0][r] * p[0] + model[1][r] * p[1] + model[2][r] * p[2] + model[3][r]
        });
        out.grow_point(w);
    }
    let size = (0..3)
        .map(|k| {
            (out.hi[k] - out.lo[k])
                .abs()
                .max(out.hi[k].abs().max(out.lo[k].abs()))
        })
        .fold(0.0, f64::max);
    let pad = 1e-5 * size + 1e-9;
    for k in 0..3 {
        out.lo[k] -= pad;
        out.hi[k] += pad;
    }
    out
}

/// Irradiance (rgb) on a level surface in the open: the dome's and the
/// sun's, closed form.
pub(crate) fn level_irradiance(frame: &Frame3d<'_>) -> [f64; 3] {
    let mut e = frame.environment.dome.dome_horizontal_irradiance();
    if let Some(s) = frame.environment.sun {
        // Irradiance facing the sun per unit radiance: pi sin^2 r.
        let en = std::f64::consts::PI * (1.0 - s.cos_radius * s.cos_radius);
        for (k, ek) in e.iter_mut().enumerate() {
            *ek += s.radiance[k] * en * s.direction.z.max(0.0);
        }
    }
    e
}

/// Does the shader sum the per-pixel guides (for the denoiser or adaptive
/// sampling)?
pub(crate) fn guides(settings: &TraceSettings) -> bool {
    settings.denoise || settings.adaptive > 0.0
}

/// The `Globals` block for `frame` (sample range left zero).
pub(crate) fn globals(frame: &Frame3d<'_>, settings: &TraceSettings) -> Vec<u8> {
    let mut g = Vec::with_capacity(GLOBALS_SIZE);
    // Camera from the inverse view matrix (rigid) and the projection.
    let inv = mat_inverse(&frame.view).unwrap_or(cadview_core::scene3d::IDENTITY4);
    let col = |c: usize| [inv[c][0], inv[c][1], inv[c][2]];
    let (right, up, back, eye) = (col(0), col(1), col(2), col(3));
    let p = &frame.projection;
    let perspective = frame.eye[3] != 0.0;
    let (hw, hh) = (1.0 / p[0][0], 1.0 / p[1][1]);
    let origin = if perspective {
        eye
    } else {
        // Start at the near plane (it may lie behind the eye).
        let near = frame.near_far.0;
        std::array::from_fn(|k| eye[k] - back[k] * near)
    };
    push_f32(&mut g, &v4(origin, if perspective { 1.0 } else { 0.0 }));
    push_f32(&mut g, &v4(right, hw));
    push_f32(&mut g, &v4(up, hh));
    push_f32(&mut g, &v4(back, 0.0));
    push_u32(&mut g, &[frame.width, frame.height, 0, 0]);
    let env = &frame.environment;
    let mut flags = 0u32;
    if frame.ground.is_some() {
        flags |= 1;
    }
    if env.sun.is_some() {
        flags |= 2;
    }
    if frame.clip_mode == cadview_core::scene3d::ClipMode::All {
        flags |= 4;
    }
    if guides(settings) {
        flags |= 8;
    }
    let sweep_on = frame.ground.is_some() && frame.environment.dome.sweep;
    if sweep_on {
        flags |= 16;
    }
    let portals: Vec<_> = frame.portals.iter().take(MAX_PORTALS).collect();
    if !portals.is_empty() {
        flags |= 32;
    }
    // Shadow rays look through transmissive parts only if there are any.
    if frame
        .items
        .iter()
        .any(|it| it.material.transmission > 0.0 && it.material.metallic < 1.0)
    {
        flags |= 64;
    }
    if frame.ground.and_then(|gr| gr.material).is_some() {
        flags |= 128;
    }
    let clips = frame.clip_planes.len().min(MAX_CLIP_PLANES) as u32;
    push_u32(&mut g, &[settings.seed, settings.max_bounces, flags, clips]);
    match env.sun {
        Some(s) => {
            push_f32(
                &mut g,
                &v4([s.direction.x, s.direction.y, s.direction.z], s.cos_radius),
            );
            push_f32(&mut g, &v4(s.radiance, s.solid_angle()));
        }
        None => {
            push_f32(&mut g, &[0.0, 0.0, 1.0, 2.0]);
            push_f32(&mut g, &[0.0, 0.0, 0.0, 1.0]);
        }
    }
    let dome = env.dome;
    push_f32(&mut g, &v4(dome.zenith, 0.0));
    push_f32(&mut g, &v4(dome.horizon, 0.0));
    push_f32(&mut g, &v4(dome.ground, 0.0));
    let (gc, gz) = frame.ground.map_or(([0.0; 3], 0.0), |gr| (gr.color, gr.z));
    push_f32(&mut g, &v4(gc.map(|c| c.clamp(0.0, 1.0)), gz));
    // A white surface in the open.
    let e = level_irradiance(frame);
    let white = lum(e) / std::f64::consts::PI;
    let white = if white.is_finite() && white > 1e-6 {
        white
    } else {
        1.0
    };
    // With lights or emitting parts, the environment may be all but
    // dark (night): the reference is then at least what the exposure
    // shows as white, so light that bounces off what the lamps light is
    // kept.
    let entries = light_entries(frame);
    let white = if entries > 0 && frame.exposure > 0.0 {
        white.max(1.0 / frame.exposure)
    } else {
        white
    };
    let clamp = if settings.clamp > 0.0 {
        settings.clamp * white
    } else {
        0.0
    };
    // y: aerial haze distance of the directly seen ground (0 for none).
    let haze = if frame.ground.is_some() {
        frame.environment.dome.haze.max(0.0)
    } else {
        0.0
    };
    let adaptive = settings.adaptive.max(0.0);
    push_f32(
        &mut g,
        &[
            clamp as f32,
            haze as f32,
            adaptive as f32,
            frame.exposure as f32,
        ],
    );
    let instances = frame
        .items
        .iter()
        .filter(|it| !it.mesh.triangles.is_empty())
        .count() as u32;
    // y: the ground's material, after the items' (flag 128).
    let min_samples = ADAPTIVE_MIN_SAMPLES.max(settings.spp / 8);
    push_u32(
        &mut g,
        &[instances, frame.items.len() as u32, min_samples, 0],
    );
    for i in 0..MAX_CLIP_PLANES {
        let c = frame
            .clip_planes
            .get(i)
            .copied()
            .unwrap_or([0.0, 0.0, 0.0, -1.0]);
        push_f32(&mut g, &c.map(|v| v as f32));
    }
    // The open ground's radiance: its albedo times the level
    // irradiance `e` (dome and sun, closed form) over pi.
    let sweep = if sweep_on {
        let k = std::f64::consts::PI;
        let gc = frame.ground.map_or([0.0; 3], |gr| gr.color);
        v4(
            std::array::from_fn(|i| gc[i].clamp(0.0, 1.0) * e[i] / k),
            cadview_core::scene3d::SWEEP_ELEVATION_DEG
                .to_radians()
                .sin(),
        )
    } else {
        [0.0; 4]
    };
    push_f32(&mut g, &sweep);
    push_u32(&mut g, &[portals.len() as u32, 0, 0, 0]);
    for i in 0..MAX_PORTALS {
        match portals.get(i) {
            Some(p) => {
                push_f32(&mut g, &v4([p.origin.x, p.origin.y, p.origin.z], p.area()));
                push_f32(&mut g, &v4([p.u.x, p.u.y, p.u.z], 0.0));
                push_f32(&mut g, &v4([p.v.x, p.v.y, p.v.z], 0.0));
            }
            None => push_f32(&mut g, &[0.0; 12]),
        }
    }
    // The light table starts after the vertex normals of the distinct
    // meshes (in rebuild's order).
    let mut seen = std::collections::HashSet::new();
    let base: usize = frame
        .items
        .iter()
        .filter(|it| !it.mesh.triangles.is_empty() && seen.insert(mesh_key(it.mesh)))
        .map(|it| it.mesh.normals.len())
        .sum();
    push_u32(&mut g, &[entries, base as u32, 0, 0]);
    debug_assert_eq!(g.len(), GLOBALS_SIZE);
    g
}

/// Per-item materials, in frame order, then the ground's if it has one
/// (at index `frame.items.len()`).
pub(crate) fn materials(frame: &Frame3d<'_>) -> Vec<u8> {
    let mut out = Vec::with_capacity((frame.items.len() + 1) * MATERIAL_SIZE);
    let layer = crate::texture::layer_size(frame.textures.iter().map(|i| i.as_ref()));
    let entries = frame
        .items
        .iter()
        .map(|it| (it.material, it.pattern, it.section_color, it.centre))
        .chain(
            frame
                .ground
                .and_then(|g| g.material)
                .map(|(m, pf)| (m, pf, [0.0; 3], cadview_core::solid::Point3::ORIGIN)),
        );
    for (m, pf, section, centre) in entries {
        let (kind, scale, color, strength, warp, aniso, circular) = match m.pattern {
            Pattern::Flat => (0.0, 1.0, [0.0; 3], 0.0, 0.0, 0.0, 0.0),
            Pattern::Bands(b) => (1.0, b.spacing, b.color, b.strength, b.warp, 0.0, 0.0),
            Pattern::Brushed(b) => (
                2.0,
                b.scale,
                [0.0; 3],
                b.streaks,
                0.0,
                b.anisotropy,
                if b.circular { 1.0 } else { 0.0 },
            ),
            Pattern::Mottle(mo) => (3.0, mo.scale, mo.color, mo.strength, 0.0, 0.0, 0.0),
        };
        push_f32(&mut out, &v4(m.base_color, m.metallic));
        push_f32(
            &mut out,
            &[
                m.roughness as f32,
                m.transmission as f32,
                m.ior as f32,
                m.clearcoat as f32,
            ],
        );
        push_f32(&mut out, &[m.clearcoat_roughness as f32, kind, 0.0, 0.0]);
        push_f32(&mut out, &v4(m.emission, 0.0));
        push_f32(&mut out, &v4([pf.axis.x, pf.axis.y, pf.axis.z], scale));
        push_f32(&mut out, &v4([pf.origin.x, pf.origin.y, pf.origin.z], 0.0));
        out.truncate(out.len() - 4);
        out.extend_from_slice(&pf.seed.to_le_bytes());
        push_f32(&mut out, &v4(color, strength));
        push_f32(&mut out, &[warp as f32, aniso as f32, circular, 0.0]);
        push_f32(&mut out, &v4(section, 0.0));
        for row in crate::texture::texturing_rows(&m, [centre.x, centre.y, centre.z], layer) {
            push_f32(&mut out, &row);
        }
    }
    if out.is_empty() {
        out.resize(MATERIAL_SIZE, 0);
    }
    out
}

/// The scene's storage buffers, bindings 1 to 6 of `wgsl/scene.wgsl`.
pub(crate) struct SceneBuffers {
    pub buffers: [wgpu::Buffer; 6],
    pub triangles: usize,
    pub instances: usize,
    /// What `buffers[4]` holds.
    pub instance_bytes: Vec<u8>,
    /// Mesh hierarchies built for this scene (the rest came from the cache).
    pub built: usize,
    pub bvh_ms: f64,
    pub upload_ms: f64,
}

/// Milliseconds of `f` (0 where there is no clock, wasm32).
pub(crate) fn timed<R>(f: impl FnOnce() -> R) -> (R, f64) {
    #[cfg(not(target_arch = "wasm32"))]
    {
        let t = std::time::Instant::now();
        let r = f();
        (r, t.elapsed().as_secs_f64() * 1e3)
    }
    #[cfg(target_arch = "wasm32")]
    (f(), 0.0)
}

/// What is kept between scenes: mesh hierarchies and the texture array.
#[derive(Default)]
pub(crate) struct SceneCache {
    meshes: HashMap<usize, MeshBvh>,
    frame_no: u64,
    pub textures: Option<GpuTextures>,
}

impl SceneCache {
    /// Mesh hierarchies held.
    pub fn len(&self) -> usize {
        self.meshes.len()
    }

    /// Make sure every mesh of `frame` has its hierarchy; drop stale ones.
    fn prepare_meshes(&mut self, frame: &Frame3d<'_>) -> usize {
        self.frame_no += 1;
        let now = self.frame_no;
        let mut built = 0;
        for it in &frame.items {
            if it.mesh.triangles.is_empty() {
                continue;
            }
            let key = mesh_key(it.mesh);
            if let Some(c) = self.meshes.get_mut(&key) {
                c.last_used = now;
                continue;
            }
            self.meshes.insert(key, MeshBvh::build(it.mesh, now));
            built += 1;
        }
        self.meshes.retain(|_, c| c.last_used + CACHE_FRAMES > now);
        built
    }

    /// Pack and upload the scene of `frame`.
    pub fn build(&mut self, gpu: Gpu<'_>, frame: &Frame3d<'_>) -> SceneBuffers {
        let (built, bvh_ms) = timed(|| self.prepare_meshes(frame));
        let (mut out, upload_ms) = timed(|| self.upload(gpu, frame));
        (out.built, out.bvh_ms, out.upload_ms) = (built, bvh_ms, upload_ms);
        out
    }

    fn upload(&mut self, gpu: Gpu<'_>, frame: &Frame3d<'_>) -> SceneBuffers {
        let device = gpu.device;
        // Mesh hierarchies, concatenated in first-seen order.
        let mut blas: Vec<u8> = Vec::new();
        let mut tris: Vec<u8> = Vec::new();
        let mut normals: Vec<u8> = Vec::new();
        let mut roots: HashMap<usize, u32> = HashMap::new();
        let (mut node_base, mut tri_base, mut vert_base) = (0u32, 0u32, 0u32);
        let mut triangles = 0usize;
        for it in &frame.items {
            if it.mesh.triangles.is_empty() {
                continue;
            }
            let key = mesh_key(it.mesh);
            if roots.contains_key(&key) {
                continue;
            }
            let m = &self.meshes[&key];
            roots.insert(key, node_base);
            for n in &m.nodes {
                let first = if n.count > 0 {
                    n.first + tri_base
                } else {
                    n.first + node_base
                };
                push_f32(&mut blas, &n.lo);
                push_u32(&mut blas, &[first]);
                push_f32(&mut blas, &n.hi);
                push_u32(&mut blas, &[n.count]);
            }
            for t in &m.tris {
                for (k, v) in t.iter().enumerate() {
                    let v = if k % 4 == 3 {
                        f32::from_bits(v.to_bits() + vert_base)
                    } else {
                        *v
                    };
                    tris.extend_from_slice(&v.to_le_bytes());
                }
            }
            for n in &m.normals {
                push_f32(&mut normals, n);
            }
            node_base += m.nodes.len() as u32;
            tri_base += m.tris.len() as u32;
            vert_base += m.normals.len() as u32;
            triangles += m.tris.len();
        }
        let table = light_table(frame);
        debug_assert_eq!(table.entries, light_entries(frame));
        for d in &table.data {
            push_f32(&mut normals, d);
        }
        // Instances and the top-level hierarchy over their world boxes.
        // (a spare item is an instance, for drawing, that no ray meets).
        let mut inst_boxes = Vec::new();
        let mut inst_at: Vec<u32> = Vec::new();
        let mut inst: Vec<Vec<u8>> = Vec::new();
        for (i, it) in frame.items.iter().enumerate() {
            if it.mesh.triangles.is_empty() {
                continue;
            }
            let m = &self.meshes[&mesh_key(it.mesh)];
            if !it.spare {
                inst_boxes.push(world_box(&m.bounds, &it.model));
                inst_at.push(inst.len() as u32);
            }
            let mut b = Vec::with_capacity(INSTANCE_SIZE);
            let to_object = mat_inverse(&it.model).unwrap_or(cadview_core::scene3d::IDENTITY4);
            push_f32(&mut b, &mat_f32(&to_object));
            push_f32(&mut b, &mat_f32(&it.model));
            let alpha = crate::texture::alpha_tested(&it.material, frame.textures);
            push_u32(
                &mut b,
                &[
                    roots[&mesh_key(it.mesh)],
                    i as u32,
                    table.emitter_of[i],
                    u32::from(alpha) | if it.spare { INSTANCE_SPARE } else { 0 },
                ],
            );
            inst.push(b);
        }
        let mut tlas: Vec<u8> = Vec::new();
        let mut instances: Vec<u8> = Vec::new();
        if !inst_boxes.is_empty() {
            // Leaves of one instance each (the shader reads a leaf's
            // `first` as the instance index). Splitting halves a run whose
            // boxes share a centre, so the depth cap allows 2^40 instances.
            let top = Bvh::build_with(&inst_boxes, 1);
            for n in &top.nodes {
                let first = if n.count > 0 {
                    assert_eq!(n.count, 1, "one instance per top-level leaf");
                    inst_at[top.order[n.first as usize] as usize]
                } else {
                    n.first
                };
                push_f32(&mut tlas, &n.lo);
                push_u32(&mut tlas, &[first]);
                push_f32(&mut tlas, &n.hi);
                push_u32(&mut tlas, &[n.count]);
            }
        }
        for b in &inst {
            instances.extend_from_slice(b);
        }
        GpuTextures::ensure(&mut self.textures, device, gpu.queue, frame.textures);
        let make = |label, mut data: Vec<u8>| {
            if data.is_empty() {
                data.resize(32, 0);
            }
            device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some(label),
                contents: &data,
                usage: wgpu::BufferUsages::STORAGE,
            })
        };
        SceneBuffers {
            buffers: [
                make("render3d_scene_tlas", tlas),
                make("render3d_scene_blas", blas),
                make("render3d_scene_tris", tris),
                make("render3d_scene_normals", normals),
                make("render3d_scene_instances", instances.clone()),
                make("render3d_scene_materials", materials(frame)),
            ],
            triangles,
            instances: inst.len(),
            instance_bytes: instances,
            built: 0,
            bvh_ms: 0.0,
            upload_ms: 0.0,
        }
    }
}

/// A buffer binding of a layout.
pub(crate) fn buffer_entry(
    binding: u32,
    visibility: wgpu::ShaderStages,
    ty: wgpu::BufferBindingType,
) -> wgpu::BindGroupLayoutEntry {
    wgpu::BindGroupLayoutEntry {
        binding,
        visibility,
        ty: wgpu::BindingType::Buffer {
            ty,
            has_dynamic_offset: false,
            min_binding_size: None,
        },
        count: None,
    }
}

/// A whole buffer bound at `binding`.
pub(crate) fn bound(binding: u32, b: &wgpu::Buffer) -> wgpu::BindGroupEntry<'_> {
    wgpu::BindGroupEntry {
        binding,
        resource: b.as_entire_binding(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn layouts_match_the_shader() {
        assert_eq!(GLOBALS_SIZE, 528);
        assert_eq!(INSTANCE_SIZE, 144);
        assert_eq!(MATERIAL_SIZE, 208);
        assert_eq!(std::mem::size_of::<[f32; 12]>(), TRI_SIZE);
        let b = Aabb {
            lo: [0.0; 3],
            hi: [1.0; 3],
        };
        let (lo, hi) = crate::bvh::node_box(&b);
        assert_eq!((lo, hi), ([0.0; 3], [1.0; 3]));
        let m = cadview_core::scene3d::placement_matrix(
            &cadview_core::solid::Placement::translation(10.0, 0.0, 0.0),
        );
        let wb = world_box(&b, &m);
        assert!(wb.lo[0] < 10.0 && wb.hi[0] > 11.0 && wb.hi[0] < 11.001);
    }
}
