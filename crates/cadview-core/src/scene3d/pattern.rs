//! Procedural patterns (bands, brushed, mottle), their noise, and where they
//! sit on a mesh.

use crate::solid::{Point3, Vec3};

use super::material::Material;
use super::math::box_center;
use super::mesh::RenderMesh;

/// A direction a pattern runs along, in a mesh's own frame.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum PatternAxis {
    /// The mesh's longest direction: the principal axis of its surface
    /// with the largest spread (the length of a board or a bar, whatever
    /// way it was modelled).
    Longest,
    /// The principal axis with the smallest spread (through the thickness
    /// of a board).
    Shortest,
    /// The principal axis whose spread differs most from the other two,
    /// which are about equal: the axis of a turned part (a disc, a shaft,
    /// a ring).
    Symmetry,
    /// A direction in the mesh's own frame (need not be unit).
    Vector(Vec3),
}

/// A procedural pattern on a surface, evaluated at the surface point in the
/// mesh's own frame, so it moves with the part. Patterns need no texture
/// coordinates. Only the presentation render draws them.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub enum Pattern {
    /// One colour.
    #[default]
    Flat,
    /// Rings about an axis, with noise ([`Bands`]): on a face that runs
    /// along the axis they show as bands along it (wood grain).
    Bands(Bands),
    /// Fine streaks along an axis and highlights stretched across it
    /// ([`Brushed`]): brushed or ground metal.
    Brushed(Brushed),
    /// A soft, large-scale variation toward a second colour ([`Mottle`]):
    /// an even surface (a lawn, a painted floor, a plastered wall) that
    /// should not look perfectly flat.
    Mottle(Mottle),
}

/// Rings about an axis: see [`Pattern::Bands`] and [`pattern_albedo`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Bands {
    /// The direction the rings run along.
    pub axis: PatternAxis,
    /// Distance between neighbouring rings (mm).
    pub spacing: f64,
    /// Linear colour at the dark edge of each ring.
    pub color: [f64; 3],
    /// How far toward `color` the dark edge goes, 0..1.
    pub strength: f64,
    /// How far the rings wander (mm, amplitude of the noise).
    pub warp: f64,
    /// Distance of the ring axis from the centre of the mesh's box, toward
    /// its thinnest side (mm). 0 puts the axis through the middle.
    pub distance: f64,
}

/// A soft variation: see [`Pattern::Mottle`] and [`mottle_weight`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Mottle {
    /// Size of the patches (mm): the larger of the two noise scales.
    pub scale: f64,
    /// The second colour (linear).
    pub color: [f64; 3],
    /// How far toward `color` the surface goes at most, 0..1.
    pub strength: f64,
}

/// Streaks along an axis: see [`Pattern::Brushed`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Brushed {
    /// The direction of the streaks.
    pub axis: PatternAxis,
    /// 0 = round highlights, 1 = highlights stretched far across the
    /// streaks (roughness along the streaks falls to a fifth).
    pub anisotropy: f64,
    /// Contrast of the visible streaks, 0..1.
    pub streaks: f64,
    /// Width of a streak (mm).
    pub scale: f64,
    /// Streaks run in circles about the axis (a turned or faced part)
    /// instead of along it.
    pub circular: bool,
}

/// Where a pattern sits on one drawn item: its axis and origin in the
/// mesh's own frame, and a seed so copies of one mesh do not look alike.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PatternFrame {
    /// Unit axis, mesh frame.
    pub axis: Vec3,
    /// A point on the axis, mesh frame.
    pub origin: Point3,
    /// Varies the noise per item.
    pub seed: u32,
}

/// The PCG hash (Jarzynski and Olano, "Hash Functions for GPU Rendering",
/// 2020), the integer hash the patterns and the path tracer's random
/// numbers are built on. Backends reproduce it bit for bit.
pub fn pcg_hash(x: u32) -> u32 {
    let state = x.wrapping_mul(747_796_405).wrapping_add(2_891_336_453);
    let word = ((state >> ((state >> 28).wrapping_add(4))) ^ state).wrapping_mul(277_803_737);
    (word >> 22) ^ word
}

fn lattice(ix: i32, iy: i32, iz: i32, seed: u32) -> f64 {
    let h = pcg_hash(ix as u32 ^ pcg_hash(iy as u32 ^ pcg_hash(iz as u32 ^ pcg_hash(seed))));
    h as f64 / 4_294_967_296.0
}

/// Smooth value noise in [0, 1): random values on the integer lattice,
/// blended with the quintic fade `6t^5 - 15t^4 + 10t^3`.
pub fn value_noise(p: [f64; 3], seed: u32) -> f64 {
    let f = p.map(f64::floor);
    let i = f.map(|v| v as i32);
    let t = [p[0] - f[0], p[1] - f[1], p[2] - f[2]];
    let s = t.map(|t| t * t * t * (t * (t * 6.0 - 15.0) + 10.0));
    let lerp = |a: f64, b: f64, t: f64| a + (b - a) * t;
    let c = |dx: i32, dy: i32, dz: i32| lattice(i[0] + dx, i[1] + dy, i[2] + dz, seed);
    let x00 = lerp(c(0, 0, 0), c(1, 0, 0), s[0]);
    let x10 = lerp(c(0, 1, 0), c(1, 1, 0), s[0]);
    let x01 = lerp(c(0, 0, 1), c(1, 0, 1), s[0]);
    let x11 = lerp(c(0, 1, 1), c(1, 1, 1), s[0]);
    lerp(lerp(x00, x10, s[1]), lerp(x01, x11, s[1]), s[2])
}

/// Coordinates of `p` (mesh frame) relative to a pattern frame: distance
/// along the axis, and the offset across it.
fn pattern_coords(pf: &PatternFrame, p: Point3) -> (f64, Vec3) {
    let q = p - pf.origin;
    let along = q.dot(pf.axis);
    (along, q - pf.axis.scale(along))
}

/// The ring weight of [`Bands`] at `p` (mesh frame), in [0, 1]: 0 in the
/// light part of a ring, rising to 1 at its dark edge, then dropping
/// sharply to 0 (light early wood, a thin dark late-wood edge).
pub fn bands_weight(b: &Bands, pf: &PatternFrame, p: Point3) -> f64 {
    let (along, across) = pattern_coords(pf, p);
    let spacing = b.spacing.max(1e-6);
    // Noise in a frame stretched along the axis, so the rings wander
    // slowly along the grain.
    let k = 1.0 / (4.0 * spacing);
    let n = value_noise(
        [across.x * k, across.y * k, across.z * k + along * k * 0.125],
        pf.seed,
    );
    let r = across.length() + b.warp * (2.0 * n - 1.0);
    let f = (r / spacing).rem_euclid(1.0);
    f * f * f
}

/// Fine streak noise of a pattern at `p`, in [0, 1): long thin streaks
/// along the axis, `scale` mm wide; or, `circular`, circles about the axis
/// (noise of the radius and the height along the axis only).
fn streak_noise(pf: &PatternFrame, p: Point3, scale: f64, circular: bool) -> f64 {
    let (along, across) = pattern_coords(pf, p);
    let k = 1.0 / scale.max(1e-6);
    let q = if circular {
        [across.length() * k, along * k, 0.0]
    } else {
        [across.x * k, across.y * k, across.z * k + along * k * 0.02]
    };
    value_noise(q, pf.seed ^ 0x9e37_79b9)
}

/// The direction of the streaks at `p` (mesh frame, unit): the pattern's
/// axis, or for circular brushing the tangent of the circle about it (the
/// axis itself on the axis).
pub fn streak_direction(m: &Material, pf: &PatternFrame, p: Point3) -> Vec3 {
    match m.pattern {
        Pattern::Brushed(b) if b.circular => {
            pf.axis.cross(p - pf.origin).normalized().unwrap_or(pf.axis)
        }
        _ => pf.axis,
    }
}

/// The base colour of material `m` at `p` (mesh frame) after its pattern:
/// what the presentation render uses as albedo there. Backends reproduce
/// it (the noise to float precision).
///
/// - Bands: `mix(base, color, strength w) (1 - 0.12 strength g)` with the
///   ring weight `w` ([`bands_weight`]) and fine pores `g` (streak noise
///   at a fifth of the ring spacing).
/// - Brushed: `base (1 - 0.25 streaks s)` with streak noise `s`.
/// - Mottle: `mix(base, color, strength m)` with [`mottle_weight`] `m`.
pub fn pattern_albedo(m: &Material, pf: &PatternFrame, p: Point3) -> [f64; 3] {
    let base = m.base_color.map(|c| c.clamp(0.0, 1.0));
    match m.pattern {
        Pattern::Flat => base,
        Pattern::Bands(b) => {
            let s = b.strength.clamp(0.0, 1.0);
            let w = s * bands_weight(&b, pf, p);
            let g = streak_noise(pf, p, 0.2 * b.spacing, false);
            let dim = 1.0 - 0.12 * s * g;
            std::array::from_fn(|i| (base[i] + (b.color[i].clamp(0.0, 1.0) - base[i]) * w) * dim)
        }
        Pattern::Brushed(br) => {
            let s = streak_noise(pf, p, br.scale, br.circular);
            let dim = 1.0 - 0.25 * br.streaks.clamp(0.0, 1.0) * s;
            base.map(|c| c * dim)
        }
        Pattern::Mottle(mo) => {
            let w = mo.strength.clamp(0.0, 1.0) * mottle_weight(&mo, pf, p);
            std::array::from_fn(|i| base[i] + (mo.color[i].clamp(0.0, 1.0) - base[i]) * w)
        }
    }
}

/// The weight of [`Mottle`] at `p` (mesh frame), in [0, 1]: two octaves of
/// value noise, `0.65 n(q / scale) + 0.35 n(q / (0.37 scale))` with `q`
/// measured from the pattern frame's origin, so the patches are soft and
/// about `scale` across, with smaller ones inside.
pub fn mottle_weight(mo: &Mottle, pf: &PatternFrame, p: Point3) -> f64 {
    let q = p - pf.origin;
    let k = 1.0 / mo.scale.max(1e-6);
    let a = value_noise([q.x * k, q.y * k, q.z * k], pf.seed ^ 0x2545_f491);
    let k2 = k / 0.37;
    let b = value_noise([q.x * k2, q.y * k2, q.z * k2], pf.seed ^ 0x9e37_79b9);
    0.65 * a + 0.35 * b
}

/// The roughness of material `m` at `p` after its pattern, as `(along,
/// across)` the streaks ([`streak_direction`]): equal for no pattern and for bands; a
/// brushed surface is smoother along its streaks (by `1 - 0.8
/// anisotropy`) and its roughness varies with the streaks by up to 30 %.
pub fn pattern_roughness(m: &Material, pf: &PatternFrame, p: Point3) -> (f64, f64) {
    let r = m.roughness.clamp(0.0, 1.0);
    match m.pattern {
        Pattern::Brushed(br) => {
            let s = streak_noise(pf, p, br.scale, br.circular);
            let r = (r * (1.0 + 0.6 * br.streaks.clamp(0.0, 1.0) * (s - 0.5))).clamp(0.0, 1.0);
            (r * (1.0 - 0.8 * br.anisotropy.clamp(0.0, 1.0)), r)
        }
        _ => (r, r),
    }
}

/// The principal axes of a mesh's surface ([`principal_axes`]).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PrincipalAxes {
    /// Unit axes, the largest spread first.
    pub axes: [Vec3; 3],
    /// The variance of the surface along each axis (mm^2).
    pub spreads: [f64; 3],
    /// The area-weighted centroid of the surface.
    pub centroid: Point3,
}

impl PrincipalAxes {
    /// The axis whose spread differs most from the other two, which are
    /// closer to each other: the axis of a turned part.
    pub fn symmetry_axis(&self) -> Vec3 {
        let [a, b, c] = self.spreads.map(|s| s.max(1e-300));
        if (a / b).ln() < (b / c).ln() {
            self.axes[2]
        } else {
            self.axes[0]
        }
    }
}

/// Principal axes of a mesh's surface: unit eigenvectors of the
/// area-weighted covariance of its triangles, the largest spread first.
/// Deterministic (Jacobi rotations); a degenerate mesh gives X, Y, Z.
pub fn principal_axes(mesh: &RenderMesh) -> PrincipalAxes {
    let mut area = 0.0;
    let mut mean = [0.0f64; 3];
    let mut tris = Vec::with_capacity(mesh.triangles.len());
    for t in &mesh.triangles {
        let [a, b, c] = t.map(|i| mesh.positions[i as usize]);
        let w = (b - a).cross(c - a).length() * 0.5;
        if !(w.is_finite() && w > 0.0) {
            continue;
        }
        let cen = [
            (a.x + b.x + c.x) / 3.0,
            (a.y + b.y + c.y) / 3.0,
            (a.z + b.z + c.z) / 3.0,
        ];
        for k in 0..3 {
            mean[k] += w * cen[k];
        }
        area += w;
        tris.push((w, [a, b, c]));
    }
    if area <= 0.0 {
        return PrincipalAxes {
            axes: [Vec3::X, Vec3::Y, Vec3::Z],
            spreads: [0.0; 3],
            centroid: Point3::ORIGIN,
        };
    }
    let mean = mean.map(|v| v / area);
    // Covariance of a uniform density over each triangle about `mean`:
    // (sum of outer products of the three corners plus nine times the
    // centroid's) / 12, weighted by area.
    let mut cov = [[0.0f64; 3]; 3];
    for (w, corners) in &tris {
        let d: Vec<[f64; 3]> = corners
            .iter()
            .map(|p| [p.x - mean[0], p.y - mean[1], p.z - mean[2]])
            .collect();
        let g: [f64; 3] = std::array::from_fn(|k| (d[0][k] + d[1][k] + d[2][k]) / 3.0);
        for i in 0..3 {
            for j in 0..3 {
                let s: f64 = d.iter().map(|v| v[i] * v[j]).sum::<f64>() + 9.0 * g[i] * g[j];
                cov[i][j] += w * s / 12.0;
            }
        }
    }
    let (values, vectors) = jacobi_eigen(cov);
    let mut order = [0usize, 1, 2];
    order.sort_by(|&a, &b| values[b].total_cmp(&values[a]));
    let axes = order.map(|k| {
        let v = Vec3::new(vectors[0][k], vectors[1][k], vectors[2][k]);
        // A fixed sign: the largest component positive.
        let big = [v.x, v.y, v.z]
            .into_iter()
            .max_by(|a, b| a.abs().total_cmp(&b.abs()))
            .unwrap_or(1.0);
        let v = if big < 0.0 { -v } else { v };
        v.normalized().unwrap_or(Vec3::X)
    });
    PrincipalAxes {
        axes,
        spreads: order.map(|k| values[k].max(0.0) / area),
        centroid: Point3::new(mean[0], mean[1], mean[2]),
    }
}

/// Eigenvalues and eigenvectors (columns) of a symmetric 3x3 matrix.
fn jacobi_eigen(mut a: [[f64; 3]; 3]) -> ([f64; 3], [[f64; 3]; 3]) {
    let mut v = [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]];
    for _ in 0..50 {
        let off = a[0][1].abs() + a[0][2].abs() + a[1][2].abs();
        let scale = a[0][0].abs() + a[1][1].abs() + a[2][2].abs();
        if off <= 1e-15 * scale.max(1e-300) {
            break;
        }
        for (p, q) in [(0, 1), (0, 2), (1, 2)] {
            if a[p][q].abs() <= 1e-300 {
                continue;
            }
            let theta = (a[q][q] - a[p][p]) / (2.0 * a[p][q]);
            let t = theta.signum() / (theta.abs() + (theta * theta + 1.0).sqrt());
            let t = if theta == 0.0 { 1.0 } else { t };
            let c = 1.0 / (t * t + 1.0).sqrt();
            let s = t * c;
            for row in a.iter_mut() {
                let (akp, akq) = (row[p], row[q]);
                row[p] = c * akp - s * akq;
                row[q] = s * akp + c * akq;
            }
            let (row_p, row_q) = (a[p], a[q]);
            for (k, (apk, aqk)) in row_p.into_iter().zip(row_q).enumerate() {
                a[p][k] = c * apk - s * aqk;
                a[q][k] = s * apk + c * aqk;
            }
            for row in v.iter_mut() {
                let (vp, vq) = (row[p], row[q]);
                row[p] = c * vp - s * vq;
                row[q] = s * vp + c * vq;
            }
        }
    }
    ([a[0][0], a[1][1], a[2][2]], v)
}

/// The pattern frame of an item: its pattern's axis resolved against the
/// mesh, the origin (the centre of the mesh's box, moved `distance` toward
/// the thinnest side for bands), and a seed from the item's place in the
/// scene.
pub fn pattern_frame(m: &Material, mesh: &RenderMesh, index: usize) -> PatternFrame {
    let seed = pcg_hash(index as u32 ^ 0x5bd1_e995);
    let centre = mesh.bounds.map_or(Point3::ORIGIN, |b| box_center(&b));
    let (axis, distance) = match m.pattern {
        Pattern::Flat => {
            return PatternFrame {
                axis: Vec3::Z,
                origin: centre,
                seed,
            }
        }
        Pattern::Bands(b) => (b.axis, b.distance),
        Pattern::Brushed(b) => (b.axis, 0.0),
        Pattern::Mottle(_) => (PatternAxis::Vector(Vec3::Z), 0.0),
    };
    let pa = principal_axes(mesh);
    let axes = pa.axes;
    let axis = match axis {
        PatternAxis::Longest => axes[0],
        PatternAxis::Shortest => axes[2],
        PatternAxis::Symmetry => pa.symmetry_axis(),
        PatternAxis::Vector(v) => v.normalized().unwrap_or(axes[0]),
    };
    // Circles about the axis centre on the surface's centroid, which lies
    // on the axis of a turned part.
    let centre = match m.pattern {
        Pattern::Brushed(b) if b.circular => pa.centroid,
        _ => centre,
    };
    // Move off-centre across the axis, toward the thinnest side that is
    // not the axis itself.
    let thin = if axes[2].dot(axis).abs() < 0.9 {
        axes[2]
    } else {
        axes[1]
    };
    let thin = (thin - axis.scale(thin.dot(axis)))
        .normalized()
        .unwrap_or(thin);
    PatternFrame {
        axis,
        origin: centre + thin.scale(distance),
        seed,
    }
}

/// The pattern frame of a ground's material ([`super::Ground::material`]): the
/// origin under the scene's centre at the ground's height `at`, a fixed
/// seed. The ground is endless, so a "longest" axis is world X and a
/// "shortest" or "symmetry" axis is Z; bands move their axis `distance`
/// below the ground (so the rings show as stripes along the axis, like
/// boards), as they move it toward a part's thinnest side.
pub fn ground_pattern_frame(m: &Material, at: Point3) -> PatternFrame {
    let (axis, distance) = match m.pattern {
        Pattern::Flat | Pattern::Mottle(_) => (PatternAxis::Vector(Vec3::Z), 0.0),
        Pattern::Bands(b) => (b.axis, b.distance),
        Pattern::Brushed(b) => (b.axis, 0.0),
    };
    let axis = match axis {
        PatternAxis::Longest => Vec3::X,
        PatternAxis::Shortest | PatternAxis::Symmetry => Vec3::Z,
        PatternAxis::Vector(v) => v.normalized().unwrap_or(Vec3::X),
    };
    PatternFrame {
        axis,
        origin: Point3::new(at.x, at.y, at.z - distance),
        seed: pcg_hash(0x6772_6e64),
    }
}

#[cfg(test)]
mod tests {
    use crate::scene3d::shapes::{cuboid, cylinder};
    use crate::scene3d::testing::{close, vclose};
    use crate::scene3d::DEFAULT_CREASE_DEG;

    use super::*;

    #[test]
    fn noise_and_patterns_are_deterministic_and_bounded() {
        assert_eq!(pcg_hash(0), 129_708_002);
        let mut lo: f64 = 1.0;
        let mut hi: f64 = 0.0;
        for i in 0..2000 {
            let p = [i as f64 * 0.37 - 300.0, i as f64 * 0.11, -(i as f64) * 0.05];
            let v = value_noise(p, 7);
            assert_eq!(v, value_noise(p, 7));
            lo = lo.min(v);
            hi = hi.max(v);
        }
        assert!(lo >= 0.0 && hi < 1.0 && hi - lo > 0.5, "{lo} {hi}");
        // At lattice points the noise is the lattice value itself.
        assert_eq!(value_noise([3.0, -2.0, 5.0], 1), lattice(3, -2, 5, 1));

        // A board 1000 x 200 x 20: its longest axis is X, shortest Z.
        let board = RenderMesh::from_trimesh(
            &cuboid(Point3::ORIGIN, Point3::new(1000.0, 200.0, 20.0)),
            DEFAULT_CREASE_DEG,
        );
        let axes = principal_axes(&board).axes;
        assert!(vclose(axes[0], Vec3::X, 1e-9), "{axes:?}");
        assert!(vclose(axes[2], Vec3::Z, 1e-9), "{axes:?}");
        let bands = Bands {
            axis: PatternAxis::Longest,
            spacing: 6.0,
            color: [0.2, 0.1, 0.05],
            strength: 0.8,
            warp: 2.0,
            distance: 100.0,
        };
        let m = Material {
            pattern: Pattern::Bands(bands),
            ..Material::from_srgb8(180, 140, 90)
        };
        let pf = pattern_frame(&m, &board, 3);
        assert!(vclose(pf.axis, Vec3::X, 1e-9));
        // The axis sits 100 mm off the centre through the thickness.
        assert!(close((pf.origin.z - 10.0).abs(), 100.0, 1e-9));
        assert_ne!(pf.seed, pattern_frame(&m, &board, 4).seed);
        let mut darkest: f64 = 1.0;
        for i in 0..500 {
            let p = Point3::new(i as f64 * 1.7, 100.0 + (i % 37) as f64, 20.0);
            let w = bands_weight(&bands, &pf, p);
            assert!((0.0..1.0).contains(&w));
            let a = pattern_albedo(&m, &pf, p);
            for (a, base) in a.iter().zip(m.base_color) {
                assert!(*a >= 0.0 && *a <= base + 1e-12);
            }
            darkest = darkest.min(a[0] / m.base_color[0]);
        }
        assert!(darkest < 0.6, "rings show: {darkest}");
        // Brushed: smoother along the streaks.
        let steel = Material {
            metallic: 1.0,
            roughness: 0.4,
            pattern: Pattern::Brushed(Brushed {
                axis: PatternAxis::Vector(Vec3::Y),
                anisotropy: 1.0,
                streaks: 0.0,
                scale: 0.1,
                circular: false,
            }),
            ..Material::default()
        };
        let pf = pattern_frame(&steel, &board, 0);
        assert!(vclose(pf.axis, Vec3::Y, 1e-12));
        let (along, across) = pattern_roughness(&steel, &pf, Point3::new(1.0, 2.0, 3.0));
        assert!(close(across, 0.4, 1e-12) && close(along, 0.08, 1e-12));
        assert_eq!(
            pattern_albedo(&Material::default(), &pf, Point3::ORIGIN),
            Material::default().base_color
        );
        assert!(close(Material::default().dielectric_f0(), 0.04, 1e-12));

        // Turned parts: a disc and a rod both turn about Z, whichever
        // spread is the odd one out.
        for (r, h) in [(50.0, 10.0), (5.0, 100.0)] {
            let m = RenderMesh::from_trimesh(&cylinder(r, h, 64), DEFAULT_CREASE_DEG);
            let pa = principal_axes(&m);
            assert!(vclose(pa.symmetry_axis(), Vec3::Z, 1e-9), "{pa:?}");
            assert!(pa.centroid.max_abs_diff(Point3::new(0.0, 0.0, h / 2.0)) < 1e-9);
            let turned = Material {
                metallic: 1.0,
                pattern: Pattern::Brushed(Brushed {
                    axis: PatternAxis::Symmetry,
                    anisotropy: 0.5,
                    streaks: 1.0,
                    scale: 0.2,
                    circular: true,
                }),
                ..Material::default()
            };
            let pf = pattern_frame(&turned, &m, 0);
            // Streaks run around the axis: the tangent at +X is +-Y.
            let d = streak_direction(&turned, &pf, Point3::new(r, 0.0, h / 2.0));
            assert!(close(d.y.abs(), 1.0, 1e-9), "{d:?}");
            // Circles: the albedo is the same all the way round.
            let at =
                |a: f64| pattern_albedo(&turned, &pf, Point3::new(r * a.cos(), r * a.sin(), 1.0));
            assert!(close(at(0.3)[0], at(2.0)[0], 1e-12));
        }
    }
}
