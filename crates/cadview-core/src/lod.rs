//! Level of detail and culling for the working render: what each frame
//! draws of a scene, decided once here for every backend (the 3D twin of
//! the 2D renderer's culling).
//!
//! - **Automatic levels.** Every mesh with enough triangles gets coarser
//!   copies, made by clustering its vertices on grids of growing cell size
//!   ([`decimate`]) and deriving normals and edges again. A frame draws,
//!   for each item, the coarsest copy whose cell is no larger than a pixel
//!   at the item's distance ([`pick_level`]), so the change is below what
//!   the image resolves. The presentation render always traces the full
//!   mesh.
//! - **Authored levels** ([`LodGroup`]): a script gives one object several
//!   representations, each up to a distance from the camera (the last one
//!   beyond); a frame keeps one level and drops the others' items, in both
//!   renders.
//! - **Culling.** An item whose box is outside the view, or whose bounding
//!   sphere is under a pixel across, is not drawn by the working render
//!   (it may still shadow or show in reflections in the presentation render,
//!   which ignores culling).
//! - **Hysteresis.** A viewer that keeps a [`LodMemory`] between frames
//!   switches a level only once the measure has moved [`HYSTERESIS`] past
//!   the threshold, so slow camera moves do not make it flicker.

use std::collections::HashMap;
use std::sync::Arc;

use crate::scene3d::{RenderMesh, DEFAULT_CREASE_DEG};
use crate::solid::kernel::TriMesh;
use crate::solid::types::Point3;

/// A mesh needs at least this many triangles to get coarser levels.
pub const LOD_MIN_TRIANGLES: usize = 64;

/// The grid cells of the levels, as fractions of the mesh's box diagonal.
pub const LOD_CELLS: [f64; 6] = [
    1.0 / 64.0,
    1.0 / 32.0,
    1.0 / 16.0,
    1.0 / 8.0,
    1.0 / 4.0,
    1.0 / 2.5,
];

/// A level is kept only if it has at most this share of the previous
/// level's triangles.
pub const LOD_KEEP: f64 = 0.7;

/// How far past a threshold (as a share) a measure must move before a
/// remembered level changes.
pub const HYSTERESIS: f64 = 0.15;

/// Items whose bounding sphere is less than this many pixels across are
/// not drawn by the working render.
pub const MIN_PIXELS: f64 = 1.0;

/// The coarser copies of one mesh: `(cell size in mm, mesh)`, finest
/// first. Empty for a mesh too small to need them.
#[derive(Debug, Clone, Default)]
pub struct MeshLods {
    pub levels: Vec<(f64, Arc<RenderMesh>)>,
}

/// Levels are derived from the mesh: two are the same when they hold the
/// same cells and share their meshes.
impl PartialEq for MeshLods {
    fn eq(&self, other: &Self) -> bool {
        self.levels.len() == other.levels.len()
            && self
                .levels
                .iter()
                .zip(&other.levels)
                .all(|(a, b)| a.0 == b.0 && Arc::ptr_eq(&a.1, &b.1))
    }
}

impl MeshLods {
    /// The levels of `mesh` ([`LOD_CELLS`], each kept only if it saves
    /// enough, [`LOD_KEEP`]).
    pub fn of(mesh: &RenderMesh) -> MeshLods {
        Self::of_with(mesh, |_| None)
    }

    /// [`MeshLods::of`], taking a level from `tessellate(cell)` (a kernel's
    /// tessellation at that chord, whose surface is within the cell too)
    /// where it gives one with fewer triangles than decimating would keep.
    pub fn of_with(mesh: &RenderMesh, tessellate: impl Fn(f64) -> Option<TriMesh>) -> MeshLods {
        let mut levels = Vec::new();
        let Some(b) = mesh.bounds else {
            return MeshLods::default();
        };
        if mesh.triangles.len() < LOD_MIN_TRIANGLES {
            return MeshLods::default();
        }
        let diag = b.min.distance(b.max);
        let mut last = mesh.triangles.len();
        for f in LOD_CELLS {
            let cell = diag * f;
            let coarse = match tessellate(cell) {
                Some(t)
                    if !t.triangles.is_empty()
                        && (t.triangles.len() as f64) <= LOD_KEEP * last as f64 =>
                {
                    RenderMesh::from_trimesh(&t, DEFAULT_CREASE_DEG)
                }
                _ => decimate(mesh, cell),
            };
            if coarse.triangles.is_empty() {
                break;
            }
            if (coarse.triangles.len() as f64) <= LOD_KEEP * last as f64 {
                last = coarse.triangles.len();
                levels.push((cell, Arc::new(coarse)));
            }
        }
        MeshLods { levels }
    }
}

/// `mesh` with its vertices merged on a grid of `cell` mm: every vertex
/// moves to the mean of the vertices in its cell, triangles that collapse
/// (or repeat) are dropped, and normals and edges are derived again at the
/// default crease angle. The surface moves by less than a cell's diagonal.
pub fn decimate(mesh: &RenderMesh, cell: f64) -> RenderMesh {
    let key = |p: &Point3| {
        (
            (p.x / cell).floor() as i64,
            (p.y / cell).floor() as i64,
            (p.z / cell).floor() as i64,
        )
    };
    let mut slot: HashMap<(i64, i64, i64), u32> = HashMap::new();
    let mut sums: Vec<([f64; 3], f64)> = Vec::new();
    let remap: Vec<u32> = mesh
        .positions
        .iter()
        .map(|p| {
            let k = key(p);
            let i = *slot.entry(k).or_insert_with(|| {
                sums.push(([0.0; 3], 0.0));
                (sums.len() - 1) as u32
            });
            let s = &mut sums[i as usize];
            s.0[0] += p.x;
            s.0[1] += p.y;
            s.0[2] += p.z;
            s.1 += 1.0;
            i
        })
        .collect();
    let positions: Vec<Point3> = sums
        .iter()
        .map(|(s, n)| Point3::new(s[0] / n, s[1] / n, s[2] / n))
        .collect();
    let mut seen = std::collections::HashSet::new();
    let mut triangles = Vec::new();
    for t in &mesh.triangles {
        let [a, b, c] = t.map(|i| remap[i as usize]);
        if a == b || b == c || a == c {
            continue;
        }
        // The same triangle twice (either winding) once.
        let mut k = [a, b, c];
        k.sort_unstable();
        if seen.insert(k) {
            triangles.push([a, b, c]);
        }
    }
    RenderMesh::from_trimesh(
        &TriMesh {
            positions,
            triangles,
        },
        DEFAULT_CREASE_DEG,
    )
}

/// The level to draw: the index into [`MeshLods::levels`] plus one (0 the
/// full mesh) of the coarsest level whose cell is at most `pixel` mm (the
/// size of a pixel at the item), keeping `previous` while the measure is
/// within [`HYSTERESIS`] of the threshold.
pub fn pick_level(lods: &MeshLods, pixel: f64, previous: Option<usize>) -> usize {
    let fits = |level: usize, slack: f64| level == 0 || lods.levels[level - 1].0 <= pixel * slack;
    let mut best = 0;
    for level in 1..=lods.levels.len() {
        if fits(level, 1.0) {
            best = level;
        }
    }
    match previous {
        Some(p) if p <= lods.levels.len() => {
            // Stay unless the current level is clearly too coarse, or a
            // coarser one clearly fits.
            if !fits(p, 1.0 + HYSTERESIS) {
                best.min(p)
            } else if best > p && fits(best, 1.0 - HYSTERESIS) {
                (p + 1..=best)
                    .rev()
                    .find(|&l| fits(l, 1.0 - HYSTERESIS))
                    .unwrap_or(p)
            } else {
                p
            }
        }
        _ => best,
    }
}

/// One object with authored levels: each level's items (indices into the
/// scene's items) are drawn while the camera is up to `up_to` mm from
/// `centre` (the last level: beyond the one before it).
#[derive(Debug, Clone, PartialEq)]
pub struct LodGroup {
    pub centre: Point3,
    /// `(items, up_to)`, nearest level first; `up_to` is infinite for the
    /// last.
    pub levels: Vec<(Vec<usize>, f64)>,
}

impl LodGroup {
    /// The level for a camera `distance` mm away, keeping `previous` until
    /// the distance is [`HYSTERESIS`] past its boundary.
    pub fn pick(&self, distance: f64, previous: Option<usize>) -> usize {
        let plain = self
            .levels
            .iter()
            .position(|(_, up_to)| distance <= *up_to)
            .unwrap_or(self.levels.len().saturating_sub(1));
        match previous {
            Some(p) if p < self.levels.len() && p != plain => {
                let near = if p == 0 { 0.0 } else { self.levels[p - 1].1 };
                let far = self.levels[p].1;
                let inside =
                    distance >= near * (1.0 - HYSTERESIS) && distance <= far * (1.0 + HYSTERESIS);
                if inside {
                    p
                } else {
                    plain
                }
            }
            _ => plain,
        }
    }
}

/// What a viewer remembers between frames for hysteresis: the level each
/// item drew and each authored group kept.
#[derive(Debug, Clone, Default)]
pub struct LodMemory {
    pub items: HashMap<usize, usize>,
    pub groups: HashMap<usize, usize>,
}

/// Why the working render leaves an item out of a frame.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Cull {
    /// Drawn.
    Drawn,
    /// Its box is outside the view.
    Outside,
    /// Under [`MIN_PIXELS`] across.
    Small,
}

/// What a frame's level of detail and culling did, for reports.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct FrameStats {
    /// Items in the frame (after authored levels).
    pub items: usize,
    /// Items dropped by authored levels.
    pub lod_hidden: usize,
    pub outside: usize,
    pub small: usize,
    /// Items drawn at a coarser automatic level.
    pub coarser: usize,
    /// Triangles of the frame's items at full detail.
    pub triangles_full: usize,
    /// Triangles the working render draws.
    pub triangles_drawn: usize,
    /// Triangles saved by culling outside the view, small items and
    /// coarser levels.
    pub saved_outside: usize,
    pub saved_small: usize,
    pub saved_lod: usize,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scene3d::shapes;

    #[test]
    fn decimation_keeps_the_shape_within_a_cell() {
        let ball = RenderMesh::from_trimesh(&shapes::sphere(100.0, 32, 64), 40.0);
        let lods = MeshLods::of(&ball);
        assert!(lods.levels.len() >= 2, "{}", lods.levels.len());
        let mut last = ball.triangles.len();
        for (cell, m) in &lods.levels {
            assert!(m.triangles.len() < last);
            last = m.triangles.len();
            // Every vertex stays within a cell's diagonal of the sphere.
            for p in &m.positions {
                let r = p.distance(Point3::ORIGIN);
                assert!((r - 100.0).abs() <= cell * 3f64.sqrt(), "r {r} cell {cell}");
            }
        }
        eprintln!(
            "sphere {} triangles, levels {:?}",
            ball.triangles.len(),
            lods.levels
                .iter()
                .map(|(c, m)| (c.round(), m.triangles.len()))
                .collect::<Vec<_>>()
        );
    }

    #[test]
    fn levels_follow_the_pixel_with_hysteresis() {
        let lods = MeshLods {
            levels: [1.0, 2.0, 4.0]
                .iter()
                .map(|&c| {
                    (
                        c,
                        Arc::new(RenderMesh::from_trimesh(&TriMesh::default(), 30.0)),
                    )
                })
                .collect(),
        };
        assert_eq!(pick_level(&lods, 0.5, None), 0);
        assert_eq!(pick_level(&lods, 1.0, None), 1);
        assert_eq!(pick_level(&lods, 3.0, None), 2);
        assert_eq!(pick_level(&lods, 100.0, None), 3);
        // Just past a threshold, a remembered level stays.
        assert_eq!(pick_level(&lods, 2.1, Some(1)), 1);
        assert_eq!(pick_level(&lods, 1.9, Some(2)), 2);
        // Well past it, it changes.
        assert_eq!(pick_level(&lods, 2.5, Some(1)), 2);
        assert_eq!(pick_level(&lods, 1.5, Some(2)), 1);
    }

    #[test]
    fn authored_levels_switch_by_distance_with_hysteresis() {
        let g = LodGroup {
            centre: Point3::ORIGIN,
            levels: vec![
                (vec![0], 10_000.0),
                (vec![1], 40_000.0),
                (vec![2], f64::INFINITY),
            ],
        };
        assert_eq!(g.pick(5_000.0, None), 0);
        assert_eq!(g.pick(10_500.0, None), 1);
        assert_eq!(g.pick(10_500.0, Some(0)), 0);
        assert_eq!(g.pick(12_000.0, Some(0)), 1);
        assert_eq!(g.pick(1e9, Some(1)), 2);
    }
}
