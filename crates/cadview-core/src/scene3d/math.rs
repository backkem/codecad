//! Column-major 4x4 matrices, rigid placements as matrices, and boxes.

use crate::solid::{Aabb3, Placement, Point3, Vec3};

/// A 4x4 matrix, column-major: `m[column][row]`.
pub type Mat4 = [[f64; 4]; 4];

/// The identity matrix.
pub const IDENTITY4: Mat4 = [
    [1.0, 0.0, 0.0, 0.0],
    [0.0, 1.0, 0.0, 0.0],
    [0.0, 0.0, 1.0, 0.0],
    [0.0, 0.0, 0.0, 1.0],
];

/// `a * b` (apply `b` first).
pub fn mat_mul(a: &Mat4, b: &Mat4) -> Mat4 {
    let mut out = [[0.0; 4]; 4];
    for (c, col) in out.iter_mut().enumerate() {
        for (r, v) in col.iter_mut().enumerate() {
            *v = (0..4).map(|k| a[k][r] * b[c][k]).sum();
        }
    }
    out
}

/// `m * v` for a homogeneous column vector.
pub fn mat_vec(m: &Mat4, v: [f64; 4]) -> [f64; 4] {
    let mut out = [0.0; 4];
    for (r, o) in out.iter_mut().enumerate() {
        *o = (0..4).map(|c| m[c][r] * v[c]).sum();
    }
    out
}

/// The inverse of `m` (Gauss-Jordan with partial pivoting), or `None` when
/// `m` is singular.
pub fn mat_inverse(m: &Mat4) -> Option<Mat4> {
    // Work on rows: a[r][c] = m[c][r], augmented with the identity.
    let mut a = [[0.0f64; 8]; 4];
    for (r, row) in a.iter_mut().enumerate() {
        for c in 0..4 {
            row[c] = m[c][r];
        }
        row[4 + r] = 1.0;
    }
    for col in 0..4 {
        let pivot = (col..4).max_by(|&i, &j| a[i][col].abs().total_cmp(&a[j][col].abs()))?;
        // Also rejects NaN.
        if a[pivot][col].abs().is_nan() || a[pivot][col].abs() <= 1e-300 {
            return None;
        }
        a.swap(col, pivot);
        let p = a[col][col];
        for v in a[col].iter_mut() {
            *v /= p;
        }
        let pivot_row = a[col];
        for (r, row) in a.iter_mut().enumerate() {
            let f = row[col];
            if r != col && f != 0.0 {
                for (v, pv) in row.iter_mut().zip(pivot_row) {
                    *v -= f * pv;
                }
            }
        }
    }
    let mut out = [[0.0; 4]; 4];
    for (r, row) in a.iter().enumerate() {
        for c in 0..4 {
            out[c][r] = row[4 + c];
        }
    }
    Some(out)
}

/// The 4x4 matrix of a rigid [`Placement`]: `p -> R p + t`. The quaternion
/// is normalised first, so a slightly denormalised one still gives a
/// rotation.
pub fn placement_matrix(p: &Placement) -> Mat4 {
    let [w, x, y, z] = p.rotation;
    let n = (w * w + x * x + y * y + z * z).sqrt();
    let (w, x, y, z) = if n > 0.0 && n.is_finite() {
        (w / n, x / n, y / n, z / n)
    } else {
        (1.0, 0.0, 0.0, 0.0)
    };
    let t = p.translation;
    [
        [
            1.0 - 2.0 * (y * y + z * z),
            2.0 * (x * y + w * z),
            2.0 * (x * z - w * y),
            0.0,
        ],
        [
            2.0 * (x * y - w * z),
            1.0 - 2.0 * (x * x + z * z),
            2.0 * (y * z + w * x),
            0.0,
        ],
        [
            2.0 * (x * z + w * y),
            2.0 * (y * z - w * x),
            1.0 - 2.0 * (x * x + y * y),
            0.0,
        ],
        [t.x, t.y, t.z, 1.0],
    ]
}

pub(super) fn transform_point(m: &Mat4, p: Point3) -> Point3 {
    let v = mat_vec(m, [p.x, p.y, p.z, 1.0]);
    Point3::new(v[0], v[1], v[2])
}

pub(super) fn transform_dir(m: &Mat4, d: Vec3) -> Vec3 {
    let v = mat_vec(m, [d.x, d.y, d.z, 0.0]);
    Vec3::new(v[0], v[1], v[2])
}

pub(crate) fn bounds_of(points: impl Iterator<Item = Point3>) -> Option<Aabb3> {
    let mut b: Option<Aabb3> = None;
    for p in points.filter(|p| p.is_finite()) {
        b = Some(match b {
            None => Aabb3::new(p, p),
            Some(b) => Aabb3::new(
                Point3::new(b.min.x.min(p.x), b.min.y.min(p.y), b.min.z.min(p.z)),
                Point3::new(b.max.x.max(p.x), b.max.y.max(p.y), b.max.z.max(p.z)),
            ),
        });
    }
    b
}

pub(super) fn aabb_corners(b: &Aabb3) -> [Point3; 8] {
    let (lo, hi) = (b.min, b.max);
    [
        Point3::new(lo.x, lo.y, lo.z),
        Point3::new(hi.x, lo.y, lo.z),
        Point3::new(lo.x, hi.y, lo.z),
        Point3::new(hi.x, hi.y, lo.z),
        Point3::new(lo.x, lo.y, hi.z),
        Point3::new(hi.x, lo.y, hi.z),
        Point3::new(lo.x, hi.y, hi.z),
        Point3::new(hi.x, hi.y, hi.z),
    ]
}

pub(crate) fn box_center(b: &Aabb3) -> Point3 {
    Point3::new(
        (b.min.x + b.max.x) * 0.5,
        (b.min.y + b.max.y) * 0.5,
        (b.min.z + b.max.z) * 0.5,
    )
}

pub(crate) fn union_box(a: &Aabb3, b: &Aabb3) -> Aabb3 {
    Aabb3::new(
        Point3::new(
            a.min.x.min(b.min.x),
            a.min.y.min(b.min.y),
            a.min.z.min(b.min.z),
        ),
        Point3::new(
            a.max.x.max(b.max.x),
            a.max.y.max(b.max.y),
            a.max.z.max(b.max.z),
        ),
    )
}

#[cfg(test)]
mod tests {
    use crate::scene3d::testing::{close, vclose};
    use crate::scene3d::{Camera3d, NamedView, Projection};
    use std::f64::consts::FRAC_PI_2;

    use super::*;

    #[test]
    fn placement_matrix_rotates_then_translates() {
        let p = Placement::axis_angle(Vec3::Z, FRAC_PI_2, Vec3::new(1.0, 2.0, 3.0));
        let m = placement_matrix(&p);
        let q = transform_point(&m, Point3::new(1.0, 0.0, 0.0));
        assert!(q.max_abs_diff(Point3::new(1.0, 3.0, 3.0)) < 1e-12);
        let d = transform_dir(&m, Vec3::Y);
        assert!(vclose(d, -Vec3::X, 1e-12));
    }

    #[test]
    fn matrix_inverse_round_trips() {
        let mut cam = Camera3d::new(NamedView::Isometric, Projection::Perspective);
        cam.distance = 300.0;
        for proj in [Projection::Perspective, Projection::Orthographic] {
            cam.projection = proj;
            let m = mat_mul(&cam.projection_matrix(1.5, 10.0, 900.0), &cam.view_matrix());
            let inv = mat_inverse(&m).unwrap();
            let id = mat_mul(&m, &inv);
            for (c, col) in id.iter().enumerate() {
                for (r, v) in col.iter().enumerate() {
                    let want = if r == c { 1.0 } else { 0.0 };
                    assert!(close(*v, want, 1e-9), "{proj:?} [{c}][{r}] = {v}");
                }
            }
        }
        assert!(mat_inverse(&[[0.0; 4]; 4]).is_none());
    }
}
