//! Closed meshes built from triangles, counter-clockwise from outside, for
//! tests and examples. Real parts come from a kernel's tessellation.

use std::f64::consts::PI;

use crate::solid::{Aabb3, Point3, TriMesh};

use super::math::aabb_corners;

/// An axis-aligned box from `min` to `max`: 8 positions, 12 triangles.
pub fn cuboid(min: Point3, max: Point3) -> TriMesh {
    let positions = aabb_corners(&Aabb3::new(min, max)).to_vec();
    // Corner index bits: x = 1, y = 2, z = 4.
    let quads: [[u32; 4]; 6] = [
        [0, 2, 3, 1], // z min (normal -Z)
        [4, 5, 7, 6], // z max
        [0, 1, 5, 4], // y min
        [2, 6, 7, 3], // y max
        [0, 4, 6, 2], // x min
        [1, 3, 7, 5], // x max
    ];
    let mut triangles = Vec::new();
    for [a, b, c, d] in quads {
        triangles.push([a, b, c]);
        triangles.push([a, c, d]);
    }
    TriMesh {
        positions,
        triangles,
    }
}

/// A closed cylinder about Z: radius `r`, from z = 0 to `h`, `n`
/// facets around (an inscribed prism).
pub fn cylinder(r: f64, h: f64, n: u32) -> TriMesh {
    let n = n.max(3);
    let mut positions = Vec::new();
    for i in 0..n {
        let a = std::f64::consts::TAU * i as f64 / n as f64;
        let (s, c) = a.sin_cos();
        positions.push(Point3::new(r * c, r * s, 0.0));
        positions.push(Point3::new(r * c, r * s, h));
    }
    let (bc, tc) = (2 * n, 2 * n + 1);
    positions.push(Point3::new(0.0, 0.0, 0.0));
    positions.push(Point3::new(0.0, 0.0, h));
    let mut triangles = Vec::new();
    for i in 0..n {
        let j = (i + 1) % n;
        let (b0, t0, b1, t1) = (2 * i, 2 * i + 1, 2 * j, 2 * j + 1);
        triangles.push([b0, b1, t1]);
        triangles.push([b0, t1, t0]);
        triangles.push([bc, b1, b0]);
        triangles.push([tc, t0, t1]);
    }
    TriMesh {
        positions,
        triangles,
    }
}

/// A UV sphere of radius `r` about the origin with `rings` latitude
/// bands and `segments` longitude segments.
pub fn sphere(r: f64, rings: u32, segments: u32) -> TriMesh {
    let (rings, segments) = (rings.max(2), segments.max(3));
    let mut positions = vec![Point3::new(0.0, 0.0, -r)];
    for i in 1..rings {
        let phi = PI * i as f64 / rings as f64;
        let (sp, cp) = phi.sin_cos();
        for j in 0..segments {
            let th = std::f64::consts::TAU * j as f64 / segments as f64;
            let (st, ct) = th.sin_cos();
            positions.push(Point3::new(r * sp * ct, r * sp * st, -r * cp));
        }
    }
    positions.push(Point3::new(0.0, 0.0, r));
    let top = positions.len() as u32 - 1;
    let at = |i: u32, j: u32| 1 + (i - 1) * segments + j % segments;
    let mut triangles = Vec::new();
    for j in 0..segments {
        triangles.push([0, at(1, j + 1), at(1, j)]);
        triangles.push([top, at(rings - 1, j), at(rings - 1, j + 1)]);
    }
    for i in 1..rings - 1 {
        for j in 0..segments {
            let (a, b) = (at(i, j), at(i, j + 1));
            let (c, d) = (at(i + 1, j), at(i + 1, j + 1));
            triangles.push([a, b, d]);
            triangles.push([a, d, c]);
        }
    }
    TriMesh {
        positions,
        triangles,
    }
}

/// A square plate `size` x `size` x `thick` (z from 0) with a square
/// through hole of side `hole` in the middle, built from triangles by
/// hand: a frame of four boxes would share inner faces, so the faces
/// are listed directly.
pub fn plate_with_square_hole(size: f64, hole: f64, thick: f64) -> TriMesh {
    let (o, i) = (size * 0.5, hole * 0.5);
    let ring = |z: f64| {
        [
            Point3::new(-o, -o, z),
            Point3::new(o, -o, z),
            Point3::new(o, o, z),
            Point3::new(-o, o, z),
            Point3::new(-i, -i, z),
            Point3::new(i, -i, z),
            Point3::new(i, i, z),
            Point3::new(-i, i, z),
        ]
    };
    let mut positions = ring(0.0).to_vec();
    positions.extend(ring(thick));
    let mut triangles = Vec::new();
    for k in 0..4u32 {
        let k1 = (k + 1) % 4;
        let (oa, ob, ia, ib) = (k, k1, 4 + k, 4 + k1);
        // Top (z = thick, +Z) and bottom (-Z) of the frame strip.
        triangles.push([8 + oa, 8 + ob, 8 + ib]);
        triangles.push([8 + oa, 8 + ib, 8 + ia]);
        triangles.push([oa, ib, ob]);
        triangles.push([oa, ia, ib]);
        // Outer wall (faces outward) and inner wall (faces the hole).
        triangles.push([oa, ob, 8 + ob]);
        triangles.push([oa, 8 + ob, 8 + oa]);
        triangles.push([ia, 8 + ib, ib]);
        triangles.push([ia, 8 + ia, 8 + ib]);
    }
    TriMesh {
        positions,
        triangles,
    }
}

/// A `size` x `size` x `thick` block (z from 0) with a square blind
/// pocket of side `pocket` and depth `depth` in the middle of its top.
pub fn block_with_pocket(size: f64, pocket: f64, thick: f64, depth: f64) -> TriMesh {
    let (o, i) = (size * 0.5, pocket * 0.5);
    let square = |h: f64, z: f64| {
        [
            Point3::new(-h, -h, z),
            Point3::new(h, -h, z),
            Point3::new(h, h, z),
            Point3::new(-h, h, z),
        ]
    };
    // 0..4 outer top, 4..8 pocket rim, 8..12 pocket floor, 12..16 outer
    // bottom.
    let mut positions = square(o, thick).to_vec();
    positions.extend(square(i, thick));
    positions.extend(square(i, thick - depth));
    positions.extend(square(o, 0.0));
    let mut triangles = Vec::new();
    let mut quad = |a: u32, b: u32, c: u32, d: u32| {
        triangles.push([a, b, c]);
        triangles.push([a, c, d]);
    };
    for k in 0..4u32 {
        let k1 = (k + 1) % 4;
        quad(k, k1, 4 + k1, 4 + k); // top frame strip (+Z)
        quad(4 + k, 4 + k1, 8 + k1, 8 + k); // pocket wall, facing in
        quad(12 + k, 12 + k1, k1, k); // outer wall
    }
    quad(8, 9, 10, 11); // pocket floor (+Z)
    quad(12, 15, 14, 13); // bottom (-Z)
    TriMesh {
        positions,
        triangles,
    }
}

/// A closed box from `min` to `max` with a closed box-shaped cavity
/// from `cavity_min` to `cavity_max` inside it: the outer box faces
/// out, the cavity's faces point into the cavity.
pub fn box_with_cavity(
    min: Point3,
    max: Point3,
    cavity_min: Point3,
    cavity_max: Point3,
) -> TriMesh {
    let mut m = cuboid(min, max);
    let inner = cuboid(cavity_min, cavity_max);
    let base = m.positions.len() as u32;
    m.positions.extend(inner.positions);
    m.triangles.extend(
        inner
            .triangles
            .iter()
            .map(|[a, b, c]| [base + a, base + c, base + b]),
    );
    m
}

#[cfg(test)]
mod tests {
    use crate::scene3d::testing::{close, volume};
    use crate::scene3d::{RenderMesh, DEFAULT_CREASE_DEG};

    use super::*;

    #[test]
    fn procedural_meshes_are_closed_and_face_out() {
        let b = cuboid(Point3::new(0.0, 0.0, 0.0), Point3::new(2.0, 3.0, 4.0));
        assert!(close(volume(&b), 24.0, 1e-12));
        let n = 64;
        let c = cylinder(1.0, 2.0, n);
        let prism = 0.5 * n as f64 * (2.0 * PI / n as f64).sin() * 2.0;
        assert!(close(volume(&c), prism, 1e-12));
        let s = sphere(1.0, 32, 64);
        let v = volume(&s);
        assert!(
            v > 0.0 && close(v, 4.0 / 3.0 * PI, 0.03),
            "sphere volume {v}"
        );
        let p = plate_with_square_hole(10.0, 4.0, 1.0);
        assert!(close(volume(&p), 100.0 - 16.0, 1e-12));
    }

    #[test]
    fn pocket_and_cavity_meshes_are_closed_and_face_out() {
        let p = block_with_pocket(60.0, 20.0, 30.0, 18.0);
        assert!(close(
            volume(&p),
            60.0 * 60.0 * 30.0 - 20.0 * 20.0 * 18.0,
            1e-9
        ));
        let m = RenderMesh::from_trimesh(&p, DEFAULT_CREASE_DEG);
        // Every edge has two facets: no boundary edges counted as sharp
        // beyond the 12 + 12 + 4 real ones (outer box, pocket rim, walls
        // and floor).
        assert_eq!(m.sharp_edges.len(), 12 + 4 + 4 + 4);
        let c = box_with_cavity(
            Point3::ORIGIN,
            Point3::new(10.0, 10.0, 10.0),
            Point3::new(2.0, 2.0, 2.0),
            Point3::new(8.0, 8.0, 8.0),
        );
        assert!(close(volume(&c), 1000.0 - 216.0, 1e-9));
    }
}
