//! The lamps of the realtime render: the frame's lights and its small
//! emitting parts, as the shaders read them (`wgsl/lamps.wgsl`).
//!
//! Lamps stand still while the camera moves, so what hides them is worked
//! out once per scene, in two ways:
//!
//! - **Shadow maps.** The strongest lamps get one map (a spot) or six (a
//!   cube around the lamp), as sharp as the memory set aside allows. A
//!   penumbra is as wide as the glowing sphere makes it.
//! - **Seen from the nodes.** `light.wgsl` sends a few rays from every node
//!   of the light cells to every unit: the share that arrives, and its tint
//!   through glass. That share lights the bounces, hides the units without
//!   maps, and lets a pixel skip what is behind walls.
//!
//! A *unit* is what shares one answer: a lamp, or up to [`GROUP`] bulbs in a
//! row on a string. Every bulb is still shaded by itself.

use cadview_core::scene3d::{mat_vec, Frame3d};
use std::f64::consts::PI;

use crate::gpu_scene::{lum, shines, MAX_EMITTERS};

/// Bulbs of a string that share a unit.
const GROUP: usize = 8;
/// Most units; longer strings get larger groups of brighter bulbs.
const MAX_UNITS: usize = 192;
/// Most glowing spheres.
const MAX_SPHERES: usize = 512;
/// Strings of few bulbs are so many lamps.
const FEW_BULBS: usize = 12;
/// An emitting part up to this size (mm), and not much longer than wide, is
/// a lamp. Larger ones are sampled from the nodes.
const COMPACT: f64 = 160.0;
/// Texels of all maps together, and the side of one.
const MAP_TEXELS: u64 = 28 << 20;
const MAP_SIDES: [u32; 4] = [1024, 768, 512, 256];
/// Layers a texture has on every device.
const MAX_LAYERS: u32 = 256;
/// A spot this narrow (the cosine of its half-angle) needs one map.
const ONE_MAP: f64 = 0.45;
/// Words per row, unit and sphere in the shaders' table.
const UNIT_ROWS: usize = 4;
const NO_MAP: u32 = u32::MAX;

/// Lamps that share one visibility.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Unit {
    /// Centres of the glowing spheres.
    pub spheres: Vec<[f64; 3]>,
    pub radius: f64,
    /// Radiant intensity of each sphere (along the axis of a spot).
    pub intensity: [f64; 3],
    /// Unit axis, cosines of the outer and the inner cone.
    pub spot: Option<([f64; 3], f64, f64)>,
    /// A part that glows: drawn as such, so the sphere itself is not.
    pub part: bool,
    /// Nothing nearer than this casts a shadow: the glowing part itself.
    pub near: f64,
    /// Its first shadow map, one or six.
    pub map: Option<u32>,
}

impl Unit {
    /// Shadow maps it would need.
    pub fn faces(&self) -> u32 {
        match self.spot {
            Some((_, co, _)) if co >= ONE_MAP => 1,
            _ => 6,
        }
    }
}

/// Every lamp of a scene.
#[derive(Debug, Clone, PartialEq, Default)]
pub(crate) struct Lamps {
    pub units: Vec<Unit>,
    /// Per entry of the emitting parts (in the order of the tracer's light
    /// table): is it among `units`?
    pub compact: Vec<bool>,
    /// Side and number of the shadow maps.
    pub map_size: u32,
    pub layers: u32,
}

impl Lamps {
    pub fn of(frame: &Frame3d<'_>) -> Lamps {
        let mut units = Vec::new();
        let bulbs: usize = (frame.lights.iter())
            .filter(|l| l.centers.len() > 1)
            .map(|l| l.centers.len())
            .sum();
        // Bulbs merged into one, and then grouped.
        let merge = bulbs.div_ceil(MAX_SPHERES).max(1);
        let group = if bulbs <= FEW_BULBS {
            1
        } else {
            GROUP.max(bulbs.div_ceil(merge * 64))
        };
        for l in &frame.lights {
            let centers: Vec<[f64; 3]> = l.centers.iter().map(|c| [c.x, c.y, c.z]).collect();
            let string = centers.len() > 1;
            let n = if string { merge } else { 1 };
            let spheres: Vec<([f64; 3], f64)> = centers
                .chunks(n)
                .map(|c| {
                    let k = c.len() as f64;
                    let mid = std::array::from_fn(|i| c.iter().map(|p| p[i]).sum::<f64>() / k);
                    (mid, k)
                })
                .collect();
            for chunk in spheres.chunks(if string { group } else { 1 }) {
                let share = chunk.iter().map(|c| c.1).sum::<f64>() / chunk.len() as f64;
                units.push(Unit {
                    spheres: chunk.iter().map(|c| c.0).collect(),
                    radius: l.radius,
                    intensity: l.intensity.map(|v| v * share),
                    spot: l.spot.map(|(a, co, ci)| ([a.x, a.y, a.z], co, ci)),
                    part: false,
                    near: (0.57 * l.radius).max(0.5),
                    map: None,
                });
            }
        }
        let mut compact = Vec::new();
        for it in &frame.items {
            if compact.len() >= MAX_EMITTERS || !shines(it) {
                continue;
            }
            let p: Vec<[f64; 3]> = (it.mesh.positions.iter())
                .map(|p| {
                    let w = mat_vec(&it.model, [p.x, p.y, p.z, 1.0]);
                    [w[0], w[1], w[2]]
                })
                .collect();
            // Area, its centroid, and the box.
            let (mut area, mut mid) = (0.0, [0.0; 3]);
            let (mut lo, mut hi) = ([f64::INFINITY; 3], [f64::NEG_INFINITY; 3]);
            for t in &it.mesh.triangles {
                let [a, b, c] = t.map(|k| p[k as usize]);
                let e1: [f64; 3] = std::array::from_fn(|k| b[k] - a[k]);
                let e2: [f64; 3] = std::array::from_fn(|k| c[k] - a[k]);
                let n = [
                    e1[1] * e2[2] - e1[2] * e2[1],
                    e1[2] * e2[0] - e1[0] * e2[2],
                    e1[0] * e2[1] - e1[1] * e2[0],
                ];
                let s = 0.5 * n.iter().map(|v| v * v).sum::<f64>().sqrt();
                area += s;
                for k in 0..3 {
                    mid[k] += s * (a[k] + b[k] + c[k]) / 3.0;
                    lo[k] = lo[k].min(a[k]).min(b[k]).min(c[k]);
                    hi[k] = hi[k].max(a[k]).max(b[k]).max(c[k]);
                }
            }
            if area.is_nan() || area <= 0.0 {
                // Not in the tracer's table either.
                continue;
            }
            let size: [f64; 3] = std::array::from_fn(|k| hi[k] - lo[k]);
            let (long, short) = (
                size.iter().copied().fold(0.0, f64::max),
                size.iter().copied().fold(f64::INFINITY, f64::min),
            );
            let small = long <= COMPACT && long <= 2.5 * short && units.len() < MAX_UNITS;
            compact.push(small);
            if small {
                let mid = mid.map(|v| v / area);
                // A convex body shows a quarter of its surface on average,
                // as a sphere does.
                units.push(Unit {
                    spheres: vec![mid],
                    radius: (area / (4.0 * PI)).sqrt(),
                    intensity: (it.material.emission).map(|e| {
                        if e.is_finite() {
                            e.max(0.0) * 0.25 * area
                        } else {
                            0.0
                        }
                    }),
                    spot: None,
                    part: true,
                    near: 1.01
                        * (0..3)
                            .map(|k| (hi[k] - mid[k]).max(mid[k] - lo[k]))
                            .fold(0.0, f64::max),
                    map: None,
                });
            }
        }
        units.truncate(MAX_UNITS);
        let (map_size, layers) = give_maps(&mut units);
        Lamps {
            units,
            compact,
            map_size,
            layers,
        }
    }

    /// What the cached links depend on: where the lamps are, not how bright.
    pub fn key(&self) -> Vec<u8> {
        let mut k = Vec::new();
        let mut put = |v: f64| k.extend_from_slice(&v.to_le_bytes());
        for u in &self.units {
            u.spheres.iter().flatten().for_each(|v| put(*v));
            put(u.radius);
            put(u.near);
            if let Some((a, co, ci)) = u.spot {
                a.into_iter().chain([co, ci]).for_each(&mut put);
            }
        }
        k
    }

    /// Words of the table for `units` lamps, whatever their brightness.
    pub fn words(&self) -> Vec<u32> {
        let f = |v: f64| (v as f32).to_bits();
        let spheres_at = 4 + 4 * UNIT_ROWS * self.units.len();
        let count: usize = self.units.iter().map(|u| u.spheres.len()).sum();
        let mut w = vec![
            self.units.len() as u32,
            count as u32,
            spheres_at as u32,
            (spheres_at + 4 * count) as u32,
        ];
        let mut first = 0;
        for u in &self.units {
            let n = u.spheres.len();
            let mid: [f64; 3] =
                std::array::from_fn(|k| u.spheres.iter().map(|c| c[k]).sum::<f64>() / n as f64);
            w.extend(mid.map(f));
            w.push(f(u.radius));
            w.extend(u.intensity.map(f));
            w.push(u32::from(u.spot.is_some()) | u32::from(u.part) << 1);
            let (a, co, ci) = u.spot.unwrap_or(([0.0, 0.0, 1.0], -2.0, -1.0));
            w.extend(a.map(f));
            w.push(f(co));
            w.extend([f(ci), u.map.unwrap_or(NO_MAP), first, n as u32]);
            first += n as u32;
        }
        for (i, u) in self.units.iter().enumerate() {
            for c in &u.spheres {
                w.extend(c.map(f));
                w.push(i as u32);
            }
        }
        // The near distances, then which emitting parts are lamps.
        w.extend(self.units.iter().map(|u| f(u.near)));
        w.extend(self.compact.iter().map(|c| u32::from(*c)));
        w
    }
}

/// Maps for the strongest lamps, and the largest size that fits them all.
fn give_maps(units: &mut [Unit]) -> (u32, u32) {
    let mut order: Vec<usize> = (0..units.len())
        .filter(|i| units[*i].spheres.len() == 1)
        .collect();
    // Stable, so equal lamps keep their order.
    order.sort_by(|a, b| lum(units[*b].intensity).total_cmp(&lum(units[*a].intensity)));
    let mut layers = 0;
    let smallest = u64::from(MAP_SIDES[3]).pow(2);
    for i in order {
        let n = units[i].faces();
        if layers + n <= MAX_LAYERS && u64::from(layers + n) * smallest <= MAP_TEXELS {
            units[i].map = Some(layers);
            layers += n;
        }
    }
    let side = (MAP_SIDES.into_iter())
        .find(|s| u64::from(layers) * u64::from(*s).pow(2) <= MAP_TEXELS)
        .unwrap_or(MAP_SIDES[3]);
    (if layers == 0 { 1 } else { side }, layers)
}

#[cfg(test)]
mod tests {
    use super::*;
    use cadview_core::scene3d::{build_frame, shapes, Light, LightShape, Material, Scene3d};
    use cadview_core::solid::{Placement, Point3, Vec3};

    fn lamps(lights: Vec<Light>) -> Lamps {
        let mut s = Scene3d::default();
        let plate = shapes::cuboid(Point3::new(0.0, 0.0, -10.0), Point3::new(100.0, 100.0, 0.0));
        s.add_mesh(&plate, Placement::IDENTITY, Material::default());
        s.lights = lights;
        Lamps::of(&build_frame(&s, 8, 8))
    }

    fn light(shape: LightShape, power: f64) -> Light {
        Light {
            shape,
            color: [1.0; 3],
            power,
            radius: 20.0,
        }
    }

    #[test]
    fn the_strongest_lamps_get_maps_and_power_is_kept() {
        let point = |x: f64, p| {
            light(
                LightShape::Point {
                    position: Point3::new(x, 0.0, 1000.0),
                },
                p,
            )
        };
        let l = lamps(
            (0..60)
                .map(|i| point(100.0 * i as f64, 10.0 + i as f64))
                .collect(),
        );
        assert_eq!(l.units.len(), 60);
        assert_eq!(l.layers, 42 * 6);
        assert!(l.units[59].map.is_some() && l.units[0].map.is_none());
        assert!(u64::from(l.layers) * u64::from(l.map_size).pow(2) <= MAP_TEXELS);
        // A few lamps get the sharpest maps, a spot only one.
        let spot = LightShape::Spot {
            position: Point3::new(0.0, 0.0, 2000.0),
            direction: Vec3::new(0.0, 0.0, -1.0),
            angle_deg: 60.0,
            blend: 0.2,
        };
        let l = lamps(vec![point(0.0, 100.0), light(spot, 100.0)]);
        assert_eq!((l.layers, l.map_size), (7, 1024));
    }

    #[test]
    fn strings_are_grouped_and_keep_their_light() {
        let string = |len: f64| {
            light(
                LightShape::String {
                    path: vec![Point3::new(0.0, 0.0, 2000.0), Point3::new(len, 0.0, 2000.0)],
                    spacing: 100.0,
                    sag: 0.0,
                },
                5.0,
            )
        };
        let sum = |l: &Lamps| -> f64 {
            l.units
                .iter()
                .map(|u| lum(u.intensity) * u.spheres.len() as f64)
                .sum()
        };
        let one = sum(&lamps(vec![string(300.0)])) / 4.0;
        for len in [300.0, 3000.0, 60_000.0, 500_000.0] {
            let l = lamps(vec![string(len)]);
            let bulbs = len / 100.0 + 1.0;
            assert!(l.units.len() <= MAX_UNITS);
            assert!((sum(&l) - bulbs * one).abs() < 1e-6 * bulbs * one, "{len}");
            let spheres: usize = l.units.iter().map(|u| u.spheres.len()).sum();
            assert!(spheres <= MAX_SPHERES);
        }
    }
}
