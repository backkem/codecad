//! Where the realtime render keeps the light it caches: points on the
//! scene's surfaces ("nodes") and the cells between them.
//!
//! A surface is looked at along the world axis its normal is closest to (six
//! directions). Seen that way it is covered by square cells of a lattice;
//! each cell holds the light at the four corners of the part of it that the
//! surface fills, and a point in it takes the bilinear mean. The corners lie
//! on the surface itself, so the mean is exact where light changes linearly
//! and ends exactly at the surface's edge.
//!
//! - **Thin parts do not leak.** The two sides of a board face opposite
//!   ways, so they are different cells with nothing in common, however thin
//!   the board is. Depth along the axis is part of a cell's key in steps of
//!   a quarter of its size, which keeps parallel surfaces apart.
//! - **Contacts get small cells.** A cell is split in four as long as
//!   anything rises above its surface within about its own size: that is
//!   where shading changes fast. Open surfaces keep large cells, so the
//!   number of nodes follows the length of the contacts, not the area.
//! - **Nothing stands between the nodes of a cell.** Where a wall thinner
//!   than a cell stands on the surface, the cell would mix the light of both
//!   sides; such cells are split further ([`DEEPER`] levels). Nodes at a
//!   contact are moved a little into their cell and not shared.
//!
//! Cells are found by hashing (`wgsl/cells.wgsl`), from the largest size
//! down. Everything here depends on the scene only, not on the camera.

use crate::bvh::{Aabb, Bvh};
use cadview_core::scene3d::{mat_vec, Frame3d};
use std::collections::HashMap;
use std::f64::consts::PI;

type V3 = [f64; 3];

/// The `inst` of a node on the ground.
pub const GROUND: u32 = u32::MAX;
/// Half the side of the ground square that has cells, in units of the
/// scene's reach. Beyond it the ground is open (a part as tall as the scene
/// hides less than 1 % of its light there).
const GROUND_REACH: f64 = 5.0;
/// The cell size at level 0 is the reach over this.
const LEVEL0: f64 = 4.0;
/// Parts' cells start at this level (reach / 32).
pub const PART_LEVEL: u32 = 3;
/// Words per node and per table row.
pub const NODE_WORDS: usize = 8;
pub const ROW_WORDS: usize = 8;
/// Words before the nodes: see `wgsl/cells.wgsl`.
pub const HEADER_WORDS: usize = 16;
/// Levels beyond [`CellSettings::finest`] for cells with something between
/// their nodes.
const DEEPER: u32 = 3;
const NODE_PINNED: u32 = 1;
const NODE_BURIED: u32 = 2;
/// Which of the nine sets of ray directions a node sends, in its flags.
const NODE_RAYS: u32 = 8;
/// The set through the middle of every stratum.
const MIDDLE: u32 = 4;
/// The most neighbours a node's light is averaged with.
const NEIGHBOURS: usize = 8;
/// How far off, in its own cells, a node shares what single rays met.
const SHARE_REACH: f64 = 2.5;
const ROW_SPLIT: u32 = 1;

/// How finely to cover a scene.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CellSettings {
    /// The smallest cell size, as a level: reach / 4 / 2^level.
    pub finest: u32,
    /// The most nodes: cells stop splitting, and where even the largest
    /// ones are too many the whole lattice gets coarser.
    pub max_nodes: usize,
}

impl Default for CellSettings {
    fn default() -> Self {
        CellSettings {
            // One split at contacts. Finer cells did not bring the examples
            // measurably closer to the path tracer.
            finest: 4,
            max_nodes: 90_000,
        }
    }
}

/// A point on a surface whose light is cached.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LightNode {
    pub pos: [f32; 3],
    pub normal: [f32; 3],
    /// Index among the frame's non-empty items, or [`GROUND`].
    pub inst: u32,
    /// The size of the cell it was made for.
    pub size: f32,
    /// It belongs to one cell at a contact.
    pub pinned: bool,
    /// It lies under another part: no light reaches it.
    pub buried: bool,
    /// Its set of ray directions, 0 to 8: neighbours send different ones.
    pub rays: u32,
}

/// The nodes and cells of one scene, and what the shader needs to find them.
#[derive(Debug, Clone, Default)]
pub struct LightCells {
    pub nodes: Vec<LightNode>,
    /// Cells with nodes.
    pub leaves: usize,
    /// The level at which splitting stopped.
    pub finest: u32,
    /// The size of a level 0 cell and the lattice's origin.
    pub size0: f64,
    pub origin: V3,
    /// The hash table: rows of [`ROW_WORDS`], a power of two of them.
    table: Vec<[u32; ROW_WORDS]>,
    /// Per node the ones around it that its light is averaged with, in
    /// opposite pairs, the rest `u32::MAX`.
    around: Vec<[u32; NEIGHBOURS]>,
    /// Per node the ones in eight directions around it that it shares stray
    /// bright rays with, the rest `u32::MAX`.
    kin: Vec<[u32; NEIGHBOURS]>,
}

/// Which of the six directions a normal belongs to: 2 axis + (1 if it points
/// down that axis). The factors settle ties (a 45 degree chamfer) the same
/// way in f32 and f64. Mirrored in `wgsl/cells.wgsl`.
pub fn side_of(n: V3) -> u32 {
    let a = [n[0].abs() * 1.001, n[1].abs(), n[2].abs() * 1.002];
    let axis = if a[2] >= a[0] && a[2] >= a[1] {
        2
    } else if a[0] >= a[1] {
        0
    } else {
        1
    };
    2 * axis as u32 + u32::from(n[axis] < 0.0)
}

fn sub(a: V3, b: V3) -> V3 {
    std::array::from_fn(|k| a[k] - b[k])
}
fn dot(a: V3, b: V3) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}
fn cross(a: V3, b: V3) -> V3 {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}
fn unit(a: V3) -> Option<V3> {
    let l = dot(a, a).sqrt();
    (l > 1e-300).then(|| a.map(|v| v / l))
}

/// A triangle in world space.
struct WorldTri {
    p: [V3; 3],
    /// Vertex normals (unit).
    n: [V3; 3],
    flat: V3,
    inst: u32,
}

/// The part of triangle `tri` inside one cell.
#[derive(Clone)]
struct Piece {
    tri: u32,
    poly: Vec<V3>,
}

/// `poly` cut to `lo <= p[axis] <= hi`.
fn clip_slab(poly: &[V3], axis: usize, lo: f64, hi: f64) -> Vec<V3> {
    let half = |poly: &[V3], dist: &dyn Fn(&V3) -> f64| {
        let mut out = Vec::with_capacity(poly.len() + 1);
        for (i, a) in poly.iter().enumerate() {
            let b = &poly[(i + 1) % poly.len()];
            let (da, db) = (dist(a), dist(b));
            if da >= 0.0 {
                out.push(*a);
            }
            if (da >= 0.0) != (db >= 0.0) {
                let t = da / (da - db);
                out.push(std::array::from_fn(|k| a[k] + (b[k] - a[k]) * t));
            }
        }
        out
    };
    if poly.iter().all(|p| p[axis] >= lo && p[axis] <= hi) {
        return poly.to_vec();
    }
    let p = half(poly, &|p| p[axis] - lo);
    if p.is_empty() {
        return p;
    }
    half(&p, &|p| hi - p[axis])
}

fn range(poly: &[V3], axis: usize) -> (f64, f64) {
    poly.iter()
        .fold((f64::INFINITY, f64::NEG_INFINITY), |(l, h), p| {
            (l.min(p[axis]), h.max(p[axis]))
        })
}

/// The nearest point to `c` on the 2D polygon `q` (`c` itself inside it)
/// and its squared distance.
fn nearest_in(q: &[[f64; 2]], c: [f64; 2]) -> ([f64; 2], f64) {
    let mut best = (q[0], f64::INFINITY);
    let (mut pos, mut neg) = (false, false);
    for (i, a) in q.iter().enumerate() {
        let b = q[(i + 1) % q.len()];
        let e = [b[0] - a[0], b[1] - a[1]];
        let d = [c[0] - a[0], c[1] - a[1]];
        let s = e[0] * d[1] - e[1] * d[0];
        pos |= s > 0.0;
        neg |= s < 0.0;
        let l = e[0] * e[0] + e[1] * e[1];
        let t = if l > 0.0 {
            ((d[0] * e[0] + d[1] * e[1]) / l).clamp(0.0, 1.0)
        } else {
            0.0
        };
        let p = [a[0] + e[0] * t, a[1] + e[1] * t];
        let d2 = (p[0] - c[0]).powi(2) + (p[1] - c[1]).powi(2);
        if d2 < best.1 {
            best = (p, d2);
        }
    }
    if q.len() >= 3 && !(pos && neg) {
        return (c, 0.0);
    }
    best
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
struct Key {
    side: u32,
    u: u32,
    v: u32,
    w: u32,
}

impl Key {
    fn words(self, level: u32) -> [u32; 2] {
        [
            self.u | self.v << 16,
            self.w | self.side << 20 | level << 23 | 1 << 31,
        ]
    }
}

fn hash(k: [u32; 2]) -> u32 {
    let mut h = k[0].wrapping_mul(0x9e37_79b1) ^ k[1].wrapping_mul(0x85eb_ca77);
    h ^= h >> 15;
    h = h.wrapping_mul(0x2545_f491);
    h ^ (h >> 13)
}

/// A unit vector in 32 bits (octahedral, 16 bits each way).
fn pack_normal(n: V3) -> u32 {
    let l = n[0].abs() + n[1].abs() + n[2].abs();
    let (mut x, mut y) = (n[0] / l, n[1] / l);
    if n[2] < 0.0 {
        let s = |v: f64| if v >= 0.0 { 1.0 } else { -1.0 };
        (x, y) = ((1.0 - y.abs()) * s(x), (1.0 - x.abs()) * s(y));
    }
    let q = |v: f64| ((v.clamp(-1.0, 1.0) * 32767.0).round() as i32 as u32) & 0xffff;
    q(x) | q(y) << 16
}

struct Builder<'a> {
    tris: &'a [WorldTri],
    bvh: Bvh,
    origin: V3,
    size0: f64,
    ground: Option<f64>,
    out: LightCells,
    shared: HashMap<([i64; 3], u32, u32), u32>,
    rows: Vec<[u32; ROW_WORDS]>,
    /// Nodes of cells with something close to them.
    close: Vec<u32>,
}

impl Builder<'_> {
    fn size(&self, level: u32) -> f64 {
        self.size0 / f64::from(1u32 << level)
    }

    /// Add `piece` (within the cell column it came from) to the cells of
    /// `level` it fills, on side `side`, no deeper or shallower than
    /// `within`.
    fn spread(
        &self,
        cells: &mut HashMap<Key, Vec<Piece>>,
        level: u32,
        side: u32,
        piece: &Piece,
        within: Option<(Key, u32)>,
    ) {
        let s = self.size(level);
        let axis = (side / 2) as usize;
        let (ua, va) = ((axis + 1) % 3, (axis + 2) % 3);
        // A point computed in f32 may fall just outside the exact cell.
        let eps = 1e-3 * s + 1e-4;
        let o = self.origin;
        let cells_of = |(lo, hi): (f64, f64), k: usize, size: f64| {
            let c = |v: f64| ((v - o[k]) / size).floor().max(0.0) as u32;
            c(lo - eps)..=c(hi + eps)
        };
        let inside = |child: u32, parent: u32, n: u32| child / n == parent;
        for u in cells_of(range(&piece.poly, ua), ua, s) {
            if within.is_some_and(|(k, _)| !inside(u, k.u, 2)) {
                continue;
            }
            let lo = o[ua] + f64::from(u) * s;
            let strip = clip_slab(&piece.poly, ua, lo - eps, lo + s + eps);
            if strip.is_empty() {
                continue;
            }
            for v in cells_of(range(&strip, va), va, s) {
                if within.is_some_and(|(k, _)| !inside(v, k.v, 2)) {
                    continue;
                }
                let lo = o[va] + f64::from(v) * s;
                let col = clip_slab(&strip, va, lo - eps, lo + s + eps);
                if col.is_empty() {
                    continue;
                }
                let q = 0.25 * s;
                for w in cells_of(range(&col, axis), axis, q) {
                    if within.is_some_and(|(k, _)| !inside(w, k.w, 2)) {
                        continue;
                    }
                    let lo = o[axis] + f64::from(w) * q;
                    let poly = clip_slab(&col, axis, lo - eps, lo + q + eps);
                    if !poly.is_empty() {
                        cells.entry(Key { side, u, v, w }).or_default().push(Piece {
                            tri: piece.tri,
                            poly,
                        });
                    }
                }
            }
        }
    }

    /// Does anything rise above the surface of these pieces within about
    /// one cell size?
    fn crowded(&self, pieces: &[Piece], s: f64) -> bool {
        let mut b = Aabb::EMPTY;
        let mut n = [0.0; 3];
        for p in pieces {
            let t = &self.tris[p.tri as usize];
            n = std::array::from_fn(|k| n[k] + t.flat[k]);
            for v in &p.poly {
                b.grow_point(*v);
            }
        }
        let Some(n) = unit(n) else {
            return true;
        };
        // The highest of the pieces' points: the surface itself is below.
        let top = pieces
            .iter()
            .flat_map(|p| &p.poly)
            .map(|v| dot(n, *v))
            .fold(f64::NEG_INFINITY, f64::max);
        self.risen(&b, s, n, top + 0.06 * s)
    }

    /// Does anything within `margin` of box `b` lie beyond `above` along
    /// `n`?
    fn risen(&self, b: &Aabb, margin: f64, n: V3, above: f64) -> bool {
        let b = Aabb {
            lo: b.lo.map(|v| v - margin),
            hi: b.hi.map(|v| v + margin),
        };
        if let Some(z) = self.ground {
            if b.lo[2] <= z && b.hi[2] >= z {
                let high = [b.lo[0], b.hi[0]]
                    .iter()
                    .flat_map(|x| [b.lo[1], b.hi[1]].map(|y| dot(n, [*x, y, z])))
                    .fold(f64::NEG_INFINITY, f64::max);
                // Only where the surface looks at the ground at all.
                if high > above && n[2] < 0.999 {
                    return true;
                }
            }
        }
        let mut stack = vec![0u32];
        while let Some(i) = stack.pop() {
            let node = &self.bvh.nodes[i as usize];
            if (0..3).any(|k| f64::from(node.lo[k]) > b.hi[k] || f64::from(node.hi[k]) < b.lo[k]) {
                continue;
            }
            if node.count == 0 {
                stack.extend([node.first, node.first + 1]);
                continue;
            }
            for k in node.first..node.first + node.count {
                let t = &self.tris[self.bvh.order[k as usize] as usize];
                if t.p.iter().all(|v| dot(n, *v) <= above) {
                    continue;
                }
                let mut poly = t.p.to_vec();
                for a in 0..3 {
                    poly = clip_slab(&poly, a, b.lo[a], b.hi[a]);
                    if poly.is_empty() {
                        break;
                    }
                }
                if poly.iter().any(|v| dot(n, *v) > above) {
                    return true;
                }
            }
        }
        false
    }

    /// Where a ray from `o` along `d` first meets a part, up to `far` times
    /// `d`: is it a part's inside?
    fn first_hit(&self, o: V3, d: V3, far: f64) -> Option<bool> {
        self.hit(o, d, far).map(|h| h.1)
    }

    /// The same, and how far along `d` it is.
    fn hit(&self, o: V3, d: V3, far: f64) -> Option<(f64, bool)> {
        let (mut best, mut inside) = (far, None);
        let mut stack = vec![0u32];
        while let Some(i) = stack.pop() {
            let node = &self.bvh.nodes[i as usize];
            let (mut t0, mut t1) = (0.0f64, best);
            for (k, &dk) in d.iter().enumerate() {
                let (a, b) = (f64::from(node.lo[k]) - o[k], f64::from(node.hi[k]) - o[k]);
                if dk.abs() < 1e-300 {
                    if a > 0.0 || b < 0.0 {
                        t1 = -1.0;
                    }
                    continue;
                }
                let (a, b) = (a / dk, b / dk);
                t0 = t0.max(a.min(b));
                t1 = t1.min(a.max(b));
            }
            if t0 > t1 {
                continue;
            }
            if node.count == 0 {
                stack.extend([node.first, node.first + 1]);
                continue;
            }
            for k in node.first..node.first + node.count {
                let t = &self.tris[self.bvh.order[k as usize] as usize];
                // Moeller and Trumbore.
                let (e1, e2) = (sub(t.p[1], t.p[0]), sub(t.p[2], t.p[0]));
                let q = cross(d, e2);
                let det = dot(e1, q);
                if det == 0.0 {
                    continue;
                }
                let r = sub(o, t.p[0]);
                let u = dot(r, q) / det;
                let w = cross(r, e1);
                let v = dot(d, w) / det;
                let at = dot(e2, w) / det;
                if u >= 0.0 && v >= 0.0 && u + v <= 1.0 && at > 0.0 && at < best {
                    best = at;
                    inside = Some(dot(t.flat, d) > 0.0);
                }
            }
        }
        inside.map(|i| (best, i))
    }

    /// Does node `n` of a cell of size `s` lie inside a part, or under one
    /// that stands on its surface?
    fn under(&self, n: &LightNode, s: f64) -> bool {
        let d = n.normal.map(f64::from);
        let o = std::array::from_fn(|k| f64::from(n.pos[k]) + 0.02 * s * d[k]);
        self.first_hit(o, d, f64::INFINITY) == Some(true)
    }

    /// Does something stand between two nodes of this cell that are both in
    /// the open?
    fn divided(&self, key: Key, level: u32, pieces: &[Piece]) -> bool {
        let s = self.size(level);
        let fill = self.fill(key, s, pieces);
        let nodes: [LightNode; 4] = std::array::from_fn(|c| {
            let (x, tri) = self.corner(key, s, pieces, &fill, c, 0.08);
            self.surface_point(x, tri, key.side, s)
        });
        // Above the surface by `up`.
        let above = |n: &LightNode, up: f64| -> V3 {
            std::array::from_fn(|k| f64::from(n.pos[k]) + up * f64::from(n.normal[k]))
        };
        let open = nodes.each_ref().map(|n| !self.under(n, s));
        (0..4).any(|i| {
            (0..i).any(|j| {
                let (a, b) = (&nodes[i], &nodes[j]);
                let c = dot(a.normal.map(f64::from), b.normal.map(f64::from));
                // High enough to pass over the surface's own bulge.
                let up = (0.02 + 0.2 * c.clamp(-1.0, 1.0).acos()) * s;
                let (p, q) = (above(a, up), above(b, up));
                open[i] && open[j] && self.first_hit(p, sub(q, p), 1.0).is_some()
            })
        })
    }

    /// What the surface fills of the cell, in 255ths of it.
    fn fill(&self, key: Key, s: f64, pieces: &[Piece]) -> [[f64; 2]; 2] {
        let axis = (key.side / 2) as usize;
        let (ua, va) = ((axis + 1) % 3, (axis + 2) % 3);
        let corner = self.cell_corner(key, s);
        let (mut lo, mut hi) = ([1.0f64; 2], [0.0f64; 2]);
        for p in pieces {
            for v in &p.poly {
                for (k, a) in [ua, va].into_iter().enumerate() {
                    let f = ((v[a] - corner[k]) / s).clamp(0.0, 1.0);
                    lo[k] = lo[k].min(f);
                    hi[k] = hi[k].max(f);
                }
            }
        }
        let lo = lo.map(|f| (f * 255.0 + 1e-6).floor().min(254.0));
        let hi = std::array::from_fn(|k| (hi[k] * 255.0 - 1e-6).ceil().max(lo[k] + 1.0));
        [lo, hi]
    }

    /// The cell's low corner in the plane across its axis.
    fn cell_corner(&self, key: Key, s: f64) -> [f64; 2] {
        let axis = (key.side / 2) as usize;
        [
            self.origin[(axis + 1) % 3] + f64::from(key.u) * s,
            self.origin[(axis + 2) % 3] + f64::from(key.v) * s,
        ]
    }

    /// The point of the surface nearest to corner `c` (bit 0: high u, bit 1:
    /// high v) of what it fills, `inset` of its width inside, and the
    /// triangle it is on.
    fn corner(
        &self,
        key: Key,
        s: f64,
        pieces: &[Piece],
        [lo, hi]: &[[f64; 2]; 2],
        c: usize,
        inset: f64,
    ) -> ([f64; 2], u32) {
        let axis = (key.side / 2) as usize;
        let (ua, va) = ((axis + 1) % 3, (axis + 2) % 3);
        let corner = self.cell_corner(key, s);
        let at: [f64; 2] = std::array::from_fn(|k| {
            let by = inset * (hi[k] - lo[k]);
            let f = if (c >> k) & 1 == 1 {
                hi[k] - by
            } else {
                lo[k] + by
            };
            corner[k] + f / 255.0 * s
        });
        // Of several layers (a panel close to a wall) the top one: it hides
        // the others.
        let out = if key.side.is_multiple_of(2) {
            1.0
        } else {
            -1.0
        };
        let (mut best, mut best_d, mut best_h) = (None, f64::INFINITY, 0.0);
        for p in pieces {
            let q: Vec<[f64; 2]> = p.poly.iter().map(|v| [v[ua], v[va]]).collect();
            let (x, d) = nearest_in(&q, at);
            let h = out * p.poly.iter().map(|v| v[axis]).sum::<f64>() / q.len() as f64;
            if d < best_d - 1e-6 * s || (d <= best_d + 1e-6 * s && h > best_h) {
                (best, best_d, best_h) = (Some((x, p.tri)), d, h);
            }
        }
        best.expect("a cell has pieces")
    }

    /// The row of a cell with light: its four corners become nodes.
    fn leaf(&mut self, key: Key, level: u32, pieces: &[Piece], contact: bool) {
        let s = self.size(level);
        let fill = self.fill(key, s, pieces);
        let [lo, hi] = fill;
        let mut row = [0u32; ROW_WORDS];
        row[..2].copy_from_slice(&key.words(level));
        row[2] = lo[0] as u32 | (lo[1] as u32) << 8 | (hi[0] as u32) << 16 | (hi[1] as u32) << 24;
        // A sliver of a cell (mostly where a surface touches the next one)
        // needs no two nodes across it.
        let thin: [bool; 2] = std::array::from_fn(|k| hi[k] - lo[k] < 8.0);
        for c in 0..4usize {
            if let Some(k) = (0..2).find(|k| thin[*k] && (c >> k) & 1 == 1) {
                row[4 + c] = row[4 + (c & !(1 << k))];
                continue;
            }
            let (x, tri) = self.corner(key, s, pieces, &fill, c, 0.0);
            let mut node = self.surface_point(x, tri, key.side, s);
            if contact {
                // On or behind another surface: move into the cell, away
                // from it, and do not share the node with cells beyond.
                let (p, n) = (node.pos.map(f64::from), node.normal.map(f64::from));
                let mut b = Aabb::EMPTY;
                b.grow_point(p);
                if self.risen(&b, 0.05 * s, n, dot(p, n) + 0.02 * s) {
                    let (x, tri) = self.corner(key, s, pieces, &fill, c, 0.08);
                    node = self.surface_point(x, tri, key.side, s);
                    node.pinned = true;
                }
            }
            node.buried = self.under(&node, s);
            row[4 + c] = self.add(node);
        }
        self.out.leaves += 1;
        self.rows.push(row);
        if contact {
            self.close.extend(&row[4..]);
        }
    }

    /// The node on triangle `tri` at `x` in the plane across `side`'s axis.
    fn surface_point(&self, x: [f64; 2], tri: u32, side: u32, s: f64) -> LightNode {
        let t = &self.tris[tri as usize];
        let axis = (side / 2) as usize;
        let (ua, va) = ((axis + 1) % 3, (axis + 2) % 3);
        let [a, b, c] = t.p;
        let (e1, e2) = (sub(b, a), sub(c, a));
        let det = e1[ua] * e2[va] - e1[va] * e2[ua];
        let d = [x[0] - a[ua], x[1] - a[va]];
        let (mut i, mut j) = if det.abs() > 1e-300 {
            (
                (d[0] * e2[va] - d[1] * e2[ua]) / det,
                (e1[ua] * d[1] - e1[va] * d[0]) / det,
            )
        } else {
            (1.0 / 3.0, 1.0 / 3.0)
        };
        i = i.clamp(0.0, 1.0);
        j = j.clamp(0.0, 1.0 - i);
        let w = [1.0 - i - j, i, j];
        let mix = |v: &[V3; 3]| -> V3 {
            std::array::from_fn(|k| w[0] * v[0][k] + w[1] * v[1][k] + w[2] * v[2][k])
        };
        let pos = mix(&t.p);
        let normal = unit(mix(&t.n)).unwrap_or(t.flat);
        LightNode {
            pos: pos.map(|v| v as f32),
            normal: normal.map(|v| v as f32),
            inst: t.inst,
            size: s as f32,
            pinned: false,
            buried: false,
            rays: MIDDLE,
        }
    }

    /// How far it is from node `i` to what stands around it, in eight
    /// directions along the surface and straight up, up to two cells.
    fn clearance(&self, i: usize) -> [f64; 9] {
        let n = &self.out.nodes[i];
        let normal = n.normal.map(f64::from);
        let axis = (side_of(normal) / 2) as usize;
        let far = 2.0 * f64::from(n.size);
        let o: V3 = std::array::from_fn(|k| f64::from(n.pos[k]) + 0.02 * far * normal[k]);
        std::array::from_fn(|q| {
            let mut d = normal;
            if q < 8 {
                let (sin, cos) = (0.25 * PI * q as f64).sin_cos();
                let mut along = [0.0; 3];
                along[(axis + 1) % 3] = cos;
                along[(axis + 2) % 3] = sin;
                let up = dot(along, normal);
                // 20 degrees above the surface.
                let flat = unit(std::array::from_fn(|k| along[k] - up * normal[k]));
                let flat = flat.unwrap_or(along);
                d = std::array::from_fn(|k| 0.94 * flat[k] + 0.34 * normal[k]);
            }
            far * (self.hit(o, d.map(|v| v * far), 1.0)).map_or(1.0, |h| h.0)
        })
    }

    /// Who averages light with whom. A node sends few rays for a small
    /// bright thing (the inside of a lampshade); neighbours send theirs in
    /// between, and where the same things stand at the same distance they
    /// see the same: all around in the open, along a corner at its foot.
    /// Only opposite pairs count, so that light that changes evenly stays as
    /// it is, at the edge of a surface too.
    fn pair_up(&mut self) {
        let count = self.out.nodes.len();
        let mut clear: Vec<Option<[f64; 9]>> = vec![None; count];
        for i in &self.close {
            let i = *i as usize;
            if clear[i].is_none() {
                clear[i] = Some(self.clearance(i));
            }
        }
        // Nodes by surface, cell size and place, 1.5 cells to a bucket.
        let bucket = |n: &LightNode| -> [i64; 3] {
            n.pos
                .map(|v| (f64::from(v) / (1.5 * f64::from(n.size))).floor() as i64)
        };
        let of = |n: &LightNode| (n.inst, side_of(n.normal.map(f64::from)), n.size.to_bits());
        let mut buckets: HashMap<_, Vec<u32>> = HashMap::new();
        for (i, n) in self.out.nodes.iter().enumerate() {
            (buckets.entry((of(n), bucket(n))).or_default()).push(i as u32);
        }
        let near: Vec<Vec<u32>> = (self.out.nodes.iter().enumerate())
            .map(|(i, n)| {
                let at = bucket(n);
                let mut all: Vec<(f64, u32)> = Vec::new();
                for k in 0..27 {
                    let to = [at[0] + k % 3 - 1, at[1] + k / 3 % 3 - 1, at[2] + k / 9 - 1];
                    for j in buckets.get(&(of(n), to)).into_iter().flatten() {
                        let m = &self.out.nodes[*j as usize];
                        let d: V3 =
                            std::array::from_fn(|k| f64::from(m.pos[k]) - f64::from(n.pos[k]));
                        let d = dot(d, d).sqrt() / f64::from(n.size);
                        if *j as usize != i && d > 0.5 && d < 1.5 {
                            all.push((d, *j));
                        }
                    }
                }
                all.sort_by(|a, b| a.0.total_cmp(&b.0).then(a.1.cmp(&b.1)));
                all.into_iter().map(|a| a.1).collect()
            })
            .collect();
        let nodes = &mut self.out.nodes;
        self.out.around = (near.iter().enumerate())
            .map(|(i, near)| {
                let n = &nodes[i];
                let away = |j: u32| -> V3 {
                    let m = &nodes[j as usize];
                    std::array::from_fn(|k| f64::from(m.pos[k]) - f64::from(n.pos[k]))
                };
                let same = |j: &&u32| {
                    let m = &nodes[**j as usize];
                    let c = dot(m.normal.map(f64::from), n.normal.map(f64::from));
                    let near = match (&clear[i], &clear[**j as usize]) {
                        (None, None) => true,
                        (Some(a), Some(b)) => {
                            let size = f64::from(n.size.min(m.size));
                            a.iter().zip(b).all(|(a, b)| (a - b).abs() < 0.3 * size)
                        }
                        _ => false,
                    };
                    c > 0.95 && m.inst == n.inst && near
                };
                let near: Vec<u32> = near.iter().filter(same).copied().collect();
                let mut row = [u32::MAX; NEIGHBOURS];
                let mut count = 0;
                let mut taken = vec![false; near.len()];
                for a in 0..near.len() {
                    let d = away(near[a]);
                    let far = 0.2 * dot(d, d).sqrt();
                    let other = (a + 1..near.len()).find(|b| {
                        let e = away(near[*b]);
                        let gap: V3 = std::array::from_fn(|k| d[k] + e[k]);
                        !taken[*b] && dot(gap, gap).sqrt() < far
                    });
                    if let Some(b) = other.filter(|_| !taken[a] && count < NEIGHBOURS) {
                        row[count] = near[a];
                        row[count + 1] = near[b];
                        count += 2;
                        taken[b] = true;
                    }
                }
                row
            })
            .collect();
        for (n, around) in nodes.iter_mut().zip(&self.out.around) {
            if around[0] == u32::MAX {
                continue;
            }
            let axis = (side_of(n.normal.map(f64::from)) / 2) as usize;
            let at = |k: usize| {
                let a = (axis + k) % 3;
                let steps = (f64::from(n.pos[a]) - self.origin[a]) / f64::from(n.size);
                (steps.round() as i64).rem_euclid(3) as u32
            };
            // Along a row of nodes the sets differ both ways.
            n.rays = (at(1) + at(2)) % 3 + 3 * ((at(1) + 2 * at(2)) % 3);
        }
    }

    /// Who shares stray bright rays with whom (`light.wgsl`): unlike
    /// [`Self::pair_up`], nodes of any cell size, one-sided at an edge, near
    /// things or not, as long as nothing stands between. What such a ray
    /// met is small and far off, so its light changes little over the way.
    fn find_kin(&mut self) {
        let nodes = &self.out.nodes;
        let of = |n: &LightNode| (n.inst, side_of(n.normal.map(f64::from)));
        let mut largest: HashMap<_, f64> = HashMap::new();
        for n in nodes {
            let s = largest.entry(of(n)).or_default();
            *s = s.max(f64::from(n.size));
        }
        let bucket = |n: &LightNode| -> [i64; 3] {
            let s = SHARE_REACH * largest[&of(n)];
            n.pos.map(|v| (f64::from(v) / s).floor() as i64)
        };
        let mut buckets: HashMap<_, Vec<u32>> = HashMap::new();
        for (i, n) in nodes.iter().enumerate() {
            (buckets.entry((of(n), bucket(n))).or_default()).push(i as u32);
        }
        let mut close = vec![false; nodes.len()];
        for i in &self.close {
            close[*i as usize] = true;
        }
        let kin = (nodes.iter().enumerate())
            .map(|(i, n)| {
                let (at, axis) = (bucket(n), (of(n).1 / 2) as usize);
                let (size, normal) = (f64::from(n.size), n.normal.map(f64::from));
                // Per direction the nearest that is at least a cell away.
                let mut best = [(f64::INFINITY, u32::MAX); NEIGHBOURS];
                for k in 0..27 {
                    let to = [at[0] + k % 3 - 1, at[1] + k / 3 % 3 - 1, at[2] + k / 9 - 1];
                    for j in buckets.get(&(of(n), to)).into_iter().flatten() {
                        let m = &nodes[*j as usize];
                        let d: V3 =
                            std::array::from_fn(|k| f64::from(m.pos[k]) - f64::from(n.pos[k]));
                        let l = dot(d, d).sqrt() / size;
                        if !(0.9..SHARE_REACH).contains(&l)
                            || dot(m.normal.map(f64::from), normal) < 0.95
                        {
                            continue;
                        }
                        let a = d[(axis + 2) % 3].atan2(d[(axis + 1) % 3]);
                        let q = (a / (0.25 * PI)).round().rem_euclid(8.0) as usize % NEIGHBOURS;
                        if (l, *j) < best[q] {
                            best[q] = (l, *j);
                        }
                    }
                }
                best.map(|(_, j)| {
                    if j == u32::MAX {
                        return j;
                    }
                    let m = &nodes[j as usize];
                    let lift = 0.05 * size;
                    let up = |n: &LightNode| -> V3 {
                        std::array::from_fn(|k| f64::from(n.pos[k]) + lift * normal[k])
                    };
                    let (a, b) = (up(n), up(m));
                    let open = !(close[i] || close[j as usize])
                        || self.first_hit(a, sub(b, a), 1.0).is_none();
                    if open {
                        j
                    } else {
                        u32::MAX
                    }
                })
            })
            .collect();
        self.out.kin = kin;
    }

    /// Keep `node`; neighbouring cells share the ones they meet in.
    fn add(&mut self, node: LightNode) -> u32 {
        let id = self.out.nodes.len() as u32;
        if !node.pinned {
            let grid = self.size(self.out.finest) / 16.0;
            let q = std::array::from_fn(|k| {
                ((f64::from(node.pos[k]) - self.origin[k]) / grid).round() as i64
            });
            let key = (q, pack_normal(node.normal.map(f64::from)), node.inst);
            let old = *self.shared.entry(key).or_insert(id);
            if old != id {
                return old;
            }
        }
        self.out.nodes.push(node);
        id
    }
}

impl LightCells {
    /// Cover the surfaces of `frame`'s scene.
    pub fn build(frame: &Frame3d<'_>, settings: &CellSettings) -> LightCells {
        let mut scale = 1.0;
        loop {
            let cells = Self::build_at(frame, settings, scale);
            // Past a cell as large as the scene, coarser changes nothing.
            if cells.nodes.len() <= settings.max_nodes || scale > 64.0 {
                return cells;
            }
            scale *= 1.5;
        }
    }

    /// The same, level 0 cells `scale` times as large as usual.
    fn build_at(frame: &Frame3d<'_>, settings: &CellSettings, scale: f64) -> LightCells {
        let mut tris: Vec<WorldTri> = Vec::new();
        let mut bounds = Aabb::EMPTY;
        let parts = frame.items.iter().filter(|i| !i.mesh.triangles.is_empty());
        for (inst, it) in parts.enumerate().filter(|(_, it)| !it.spare) {
            let at = |p: V3, w: f64| {
                let v = mat_vec(&it.model, [p[0], p[1], p[2], w]);
                [v[0], v[1], v[2]]
            };
            let pos: Vec<V3> = (it.mesh.positions.iter())
                .map(|p| at([p.x, p.y, p.z], 1.0))
                .collect();
            let nor: Vec<V3> = (it.mesh.normals.iter())
                .map(|n| at([n.x, n.y, n.z], 0.0))
                .collect();
            for p in &pos {
                bounds.grow_point(*p);
            }
            for t in &it.mesh.triangles {
                let p = t.map(|i| pos[i as usize]);
                if let Some(flat) = unit(cross(sub(p[1], p[0]), sub(p[2], p[0]))) {
                    tris.push(WorldTri {
                        p,
                        n: t.map(|i| nor[i as usize]),
                        flat,
                        inst: inst as u32,
                    });
                }
            }
        }
        if bounds.is_empty() {
            return LightCells::default();
        }
        let size: V3 = sub(bounds.hi, bounds.lo);
        let reach = (0.5 * size[0].hypot(size[1])).max(0.5 * size[2]).max(1e-6);
        let size0 = scale * reach / LEVEL0;
        let boxes: Vec<Aabb> = tris
            .iter()
            .map(|t| {
                let mut b = Aabb::EMPTY;
                t.p.iter().for_each(|p| b.grow_point(*p));
                b
            })
            .collect();
        // Only parts crowd a surface from the hierarchy; the ground is a
        // plane.
        let bvh = Bvh::build(&boxes);
        let parts = tris.len();
        let mut lo = bounds.lo;
        let ground = frame.ground.map(|g| g.z);
        if let Some(z) = ground {
            let c = bounds.centre();
            let h = GROUND_REACH * reach;
            let p = |x: f64, y: f64| [c[0] + x * h, c[1] + y * h, z];
            lo = [c[0] - h, c[1] - h, lo[2].min(z)];
            let n = [0.0, 0.0, 1.0];
            for q in [
                [p(-1.0, -1.0), p(1.0, -1.0), p(1.0, 1.0)],
                [p(-1.0, -1.0), p(1.0, 1.0), p(-1.0, 1.0)],
            ] {
                tris.push(WorldTri {
                    p: q,
                    n: [n; 3],
                    flat: n,
                    inst: GROUND,
                });
            }
        }
        // An origin a little outside, so that surfaces at round distances
        // do not lie on the lattice's own planes.
        let origin = std::array::from_fn(|k| lo[k] - [0.61, 0.57, 0.53][k] * size0);
        let mut b = Builder {
            tris: &tris,
            bvh,
            origin,
            size0,
            ground,
            out: LightCells {
                size0,
                origin,
                finest: settings.finest.clamp(PART_LEVEL, 7),
                ..LightCells::default()
            },
            shared: HashMap::new(),
            rows: Vec::new(),
            close: Vec::new(),
        };
        let finest = b.out.finest;
        // Level by level: every cell is kept or split into the next level,
        // so that running out of nodes coarsens the whole scene alike.
        let mut level = 0;
        let mut cells: HashMap<Key, Vec<Piece>> = HashMap::new();
        loop {
            let starts = match level {
                0 => parts..tris.len(),
                PART_LEVEL => 0..parts,
                _ => 0..0,
            };
            for i in starts {
                let t = &tris[i];
                let mut sides: Vec<u32> = t.n.iter().map(|n| side_of(*n)).collect();
                sides.sort_unstable();
                sides.dedup();
                for side in sides {
                    if t.flat[(side / 2) as usize].abs() < 1e-3 {
                        continue;
                    }
                    let piece = Piece {
                        tri: i as u32,
                        poly: t.p.to_vec(),
                    };
                    b.spread(&mut cells, level, side, &piece, None);
                }
            }
            let mut list: Vec<(Key, Vec<Piece>)> = cells.drain().collect();
            list.sort_unstable_by_key(|(k, _)| *k);
            let crowded: Vec<bool> = list
                .iter()
                .map(|(_, p)| b.crowded(p, b.size(level)))
                .collect();
            // A split cell makes up to six nodes at a contact.
            let count = |flags: &[bool]| flags.iter().filter(|c| **c).count();
            let fits = |splits: usize| {
                b.out.nodes.len() + (list.len() - splits) + 6 * splits <= settings.max_nodes
            };
            let mut split = crowded.clone();
            if level >= PART_LEVEL && (level >= finest || !fits(count(&split))) {
                split = list
                    .iter()
                    .zip(&crowded)
                    .map(|((key, p), c)| *c && level < finest + DEEPER && b.divided(*key, level, p))
                    .collect();
                if !fits(count(&split)) {
                    split.fill(false);
                }
            }
            for (((key, pieces), crowded), split) in list.into_iter().zip(crowded).zip(split) {
                if split {
                    let mut row = [0u32; ROW_WORDS];
                    row[..2].copy_from_slice(&key.words(level));
                    row[3] = ROW_SPLIT;
                    b.rows.push(row);
                    for p in &pieces {
                        b.spread(&mut cells, level + 1, key.side, p, Some((key, level)));
                    }
                } else {
                    b.leaf(key, level, &pieces, crowded);
                }
            }
            level += 1;
            if level > PART_LEVEL && cells.is_empty() {
                break;
            }
        }
        b.pair_up();
        b.find_kin();
        let (mut out, rows) = (b.out, b.rows);
        out.finest = level - 1;
        let n = (2 * rows.len()).next_power_of_two().max(2);
        out.table = vec![[0u32; ROW_WORDS]; n];
        for r in rows {
            let mut i = hash([r[0], r[1]]) as usize & (n - 1);
            while out.table[i][1] != 0 {
                i = (i + 1) & (n - 1);
            }
            out.table[i] = r;
        }
        out
    }

    /// The bytes the shaders read: a header, the nodes, the table, the
    /// neighbours.
    pub fn bytes(&self) -> Vec<u8> {
        let mut w: Vec<u32> = Vec::with_capacity(
            HEADER_WORDS + self.nodes.len() * NODE_WORDS + self.table.len() * ROW_WORDS,
        );
        let f = |v: f64| (v as f32).to_bits();
        w.extend(self.origin.map(f));
        w.push(f(self.size0));
        w.extend([
            self.nodes.len() as u32,
            (HEADER_WORDS + self.nodes.len() * NODE_WORDS) as u32,
            (self.table.len() as u32).wrapping_sub(1),
            self.finest,
            PART_LEVEL,
            0,
            (HEADER_WORDS + self.nodes.len() * NODE_WORDS + self.table.len() * ROW_WORDS) as u32,
        ]);
        w.resize(HEADER_WORDS, 0);
        for n in &self.nodes {
            w.extend(n.pos.map(f32::to_bits));
            w.extend([
                pack_normal(n.normal.map(f64::from)),
                n.inst,
                n.size.to_bits(),
                n.rays << NODE_RAYS
                    | if n.pinned { NODE_PINNED } else { 0 }
                    | if n.buried { NODE_BURIED } else { 0 },
                0,
            ]);
        }
        for r in &self.table {
            w.extend(r);
        }
        for (r, kin) in self.around.iter().zip(&self.kin) {
            w.extend(r);
            w.extend(kin);
        }
        w.iter().flat_map(|v| v.to_le_bytes()).collect()
    }

    /// The four nodes and weights at world point `p` with normal `n`, as
    /// the shader finds them, or `None` where no cell is.
    pub fn at(&self, p: V3, n: V3, ground: bool) -> Option<[(u32, f64); 4]> {
        if self.table.is_empty() {
            return None;
        }
        let side = side_of(n);
        let axis = (side / 2) as usize;
        let rel = sub(p, self.origin);
        let (u, v, w) = (rel[(axis + 1) % 3], rel[(axis + 2) % 3], rel[axis]);
        let start = if ground { 0 } else { PART_LEVEL };
        for level in start..=self.finest {
            let s = self.size0 / f64::from(1u32 << level);
            let key = Key {
                side,
                u: (u / s).floor() as u32,
                v: (v / s).floor() as u32,
                w: (w / (0.25 * s)).floor() as u32,
            };
            let words = key.words(level);
            let mut i = hash(words) as usize & (self.table.len() - 1);
            let row = loop {
                let r = &self.table[i];
                if r[1] == 0 {
                    return None;
                }
                if r[..2] == words {
                    break r;
                }
                i = (i + 1) & (self.table.len() - 1);
            };
            if row[3] & ROW_SPLIT != 0 {
                continue;
            }
            let b = |k: u32| f64::from((row[2] >> k) & 255) / 255.0;
            let f = |x: f64, lo: f64, hi: f64| (((x / s).fract() - lo) / (hi - lo)).clamp(0.0, 1.0);
            let (fu, fv) = (f(u, b(0), b(16)), f(v, b(8), b(24)));
            return Some([
                (row[4], (1.0 - fu) * (1.0 - fv)),
                (row[5], fu * (1.0 - fv)),
                (row[6], (1.0 - fu) * fv),
                (row[7], fu * fv),
            ]);
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use cadview_core::scene3d::{build_frame, shapes, Ground, Material, Scene3d};
    use cadview_core::solid::{Placement, Point3};

    /// Every point of every surface finds its cell, and the nodes' mean
    /// gives the point back (the nodes lie on the surface and the weights
    /// are right), to a fraction of the cell.
    fn check(scene: &Scene3d) -> LightCells {
        let frame = build_frame(scene, 64, 64);
        let cells = LightCells::build(
            &frame,
            &CellSettings {
                finest: 6,
                ..Default::default()
            },
        );
        let mut points = 0;
        for it in &frame.items {
            for t in &it.mesh.triangles {
                for (i, j) in [
                    (0.2, 0.3),
                    (0.01, 0.01),
                    (0.97, 0.02),
                    (0.5, 0.499),
                    (0.34, 0.33),
                ] {
                    let w = [1.0 - i - j, i, j];
                    let mix = |f: &dyn Fn(usize) -> V3| -> V3 {
                        let v: [V3; 3] = std::array::from_fn(|k| f(t[k] as usize));
                        std::array::from_fn(|k| (0..3).map(|m| w[m] * v[m][k]).sum())
                    };
                    let p = mix(&|i| {
                        let p = it.mesh.positions[i];
                        let v = mat_vec(&it.model, [p.x, p.y, p.z, 1.0]);
                        [v[0], v[1], v[2]]
                    });
                    let n = mix(&|i| {
                        let n = it.mesh.normals[i];
                        let v = mat_vec(&it.model, [n.x, n.y, n.z, 0.0]);
                        [v[0], v[1], v[2]]
                    });
                    let found = cells
                        .at(p, n, false)
                        .unwrap_or_else(|| panic!("no cell at {p:?} facing {n:?}"));
                    let size = f64::from(cells.nodes[found[0].0 as usize].size);
                    let mean: V3 = std::array::from_fn(|k| {
                        found
                            .iter()
                            .map(|(i, w)| w * f64::from(cells.nodes[*i as usize].pos[k]))
                            .sum()
                    });
                    let d = sub(mean, p);
                    assert!(
                        dot(d, d).sqrt() < 1.1 * size,
                        "{p:?}: mean {mean:?}, cell {size}"
                    );
                    for (i, _) in found {
                        let m = cells.nodes[i as usize].normal.map(f64::from);
                        assert!(dot(m, n) > 0.0, "a node faces away at {p:?}");
                    }
                    points += 1;
                }
            }
        }
        assert!(points > 0);
        cells
    }

    fn board(x: f64, y: f64, z: f64) -> cadview_core::solid::TriMesh {
        shapes::cuboid(Point3::new(0.0, 0.0, 0.0), Point3::new(x, y, z))
    }

    #[test]
    fn every_surface_point_finds_its_light() {
        let mut s = Scene3d {
            ground: Some(Ground::default()),
            ..Default::default()
        };
        let m = Material::default();
        // A shelf between two sides, an oblique board and a ball.
        s.add_mesh(&board(18.0, 300.0, 1000.0), Placement::IDENTITY, m);
        s.add_mesh(
            &board(18.0, 300.0, 1000.0),
            Placement::translation(600.0, 0.0, 0.0),
            m,
        );
        s.add_mesh(
            &board(582.0, 300.0, 18.0),
            Placement::translation(18.0, 0.0, 400.0),
            m,
        );
        let tilt = Placement::axis_angle(
            cadview_core::solid::Vec3::new(1.0, 2.0, 0.5),
            0.7,
            cadview_core::solid::Vec3::new(900.0, 0.0, 200.0),
        );
        s.add_mesh(&board(200.0, 100.0, 12.0), tilt, m);
        s.add_mesh(
            &shapes::sphere(60.0, 24, 48),
            Placement::translation(300.0, 150.0, 478.0),
            m,
        );
        let cells = check(&s);
        // Small cells at contacts, large ones in the open.
        let sizes = |p: V3, n: V3, g: bool| {
            let f = cells.at(p, n, g).unwrap();
            f64::from(cells.nodes[f[0].0 as usize].size)
        };
        let up = [0.0, 0.0, 1.0];
        let (near, far) = (
            sizes([20.0, 150.0, 418.0], up, false),
            sizes([160.0, 80.0, 418.0], up, false),
        );
        assert!(near * 4.0 <= far, "contact {near}, open {far}");
        assert!(sizes([-2000.0, -2000.0, 0.0], up, true) > 100.0);
        assert!(cells.nodes.len() < 60_000, "{}", cells.nodes.len());
    }

    /// The two sides of a thin board have no node in common.
    #[test]
    fn a_thin_board_keeps_its_sides_apart() {
        let mut s = Scene3d::default();
        s.add_mesh(
            &board(1.0, 800.0, 800.0),
            Placement::IDENTITY,
            Material::default(),
        );
        let cells = check(&s);
        for y in [100.0, 377.0, 640.0] {
            let a = cells.at([0.0, y, 300.0], [-1.0, 0.0, 0.0], false).unwrap();
            let b = cells.at([1.0, y, 300.0], [1.0, 0.0, 0.0], false).unwrap();
            assert!(a.iter().all(|(i, _)| b.iter().all(|(j, _)| i != j)));
        }
    }

    /// A wall on a floor that runs on beneath it: the floor's nodes under
    /// the wall are known as buried and no others, and no node shares its
    /// stray light with one on the other side.
    #[test]
    fn a_wall_buries_the_nodes_under_it_and_parts_the_others() {
        let mut s = Scene3d::default();
        let mut add = |lo: [f64; 3], hi: [f64; 3]| {
            let p = |v: [f64; 3]| Point3::new(v[0], v[1], v[2]);
            s.add_mesh(
                &shapes::cuboid(p(lo), p(hi)),
                Placement::IDENTITY,
                Material::default(),
            );
        };
        add([0.0, 0.0, -20.0], [4000.0, 3000.0, 0.0]);
        add([1900.0, 0.0, 0.0], [2000.0, 3000.0, 2500.0]);
        let cells = check(&s);
        let on_floor = |n: &LightNode| n.inst == 0 && n.normal[2] > 0.5;
        let (mut buried, mut kin) = (0, 0);
        for (n, row) in cells.nodes.iter().zip(&cells.kin) {
            let x = n.pos[0];
            if on_floor(n) && !(1899.0..1901.0).contains(&x) && !(1999.0..2001.0).contains(&x) {
                let under = (1900.0..2000.0).contains(&x);
                assert_eq!(n.buried, under, "{n:?}");
                buried += usize::from(under);
            }
            if on_floor(n) && !n.buried {
                for j in row.iter().filter(|j| **j != u32::MAX) {
                    let m = &cells.nodes[*j as usize];
                    assert!(
                        m.buried || (m.pos[0] < 1950.0) == (x < 1950.0),
                        "{n:?} {m:?}"
                    );
                    kin += 1;
                }
            }
        }
        assert!(buried > 10 && kin > 1000, "{buried} {kin}");
    }

    #[test]
    fn running_out_of_nodes_coarsens_and_builds_repeat() {
        let mut s = Scene3d::default();
        for i in 0..10 {
            s.add_mesh(
                &board(300.0, 300.0, 10.0),
                Placement::translation(0.0, 0.0, 30.0 * f64::from(i)),
                Material::default(),
            );
        }
        let frame = build_frame(&s, 64, 64);
        let fine = LightCells::build(&frame, &CellSettings::default());
        let few = CellSettings {
            max_nodes: fine.nodes.len() / 3,
            ..Default::default()
        };
        let coarse = LightCells::build(&frame, &few);
        let (a, b) = (&coarse, &fine);
        let sizes = (a.nodes.len(), b.nodes.len(), a.finest, b.finest);
        assert!(a.nodes.len() < b.nodes.len(), "{sizes:?}");
        assert!(a.nodes.len() <= few.max_nodes, "{sizes:?}");
        assert_eq!(
            fine.bytes(),
            LightCells::build(&frame, &CellSettings::default()).bytes()
        );
    }
}
