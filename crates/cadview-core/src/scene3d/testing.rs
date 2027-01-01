//! Helpers of this module's tests.

use crate::solid::{TriMesh, Vec3};

pub(super) fn close(a: f64, b: f64, tol: f64) -> bool {
    (a - b).abs() <= tol
}

pub(super) fn vclose(a: Vec3, b: Vec3, tol: f64) -> bool {
    close(a.x, b.x, tol) && close(a.y, b.y, tol) && close(a.z, b.z, tol)
}

/// Signed volume of a closed mesh (divergence theorem); positive when
/// triangles face out.
pub(super) fn volume(m: &TriMesh) -> f64 {
    m.triangles
        .iter()
        .map(|t| {
            let [a, b, c] = t.map(|i| m.positions[i as usize]);
            let (a, b, c) = (
                Vec3::new(a.x, a.y, a.z),
                Vec3::new(b.x, b.y, b.z),
                Vec3::new(c.x, c.y, c.z),
            );
            a.dot(b.cross(c)) / 6.0
        })
        .sum()
}
