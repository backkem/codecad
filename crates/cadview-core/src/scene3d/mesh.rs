//! Render meshes: normals and edges derived from a bare triangle mesh at a
//! crease angle.

use std::collections::HashMap;

use crate::solid::{Aabb3, Point3, TriMesh, Vec3};

use super::math::bounds_of;

/// Default crease angle for [`RenderMesh::from_trimesh`], in degrees.
/// Neighbouring facets that meet at a smaller angle are shaded smooth (a
/// tessellated cylinder or fillet), larger angles stay sharp (box edges,
/// 45-degree chamfers).
pub const DEFAULT_CREASE_DEG: f64 = 40.0;

/// A triangle mesh ready to draw: every vertex carries a position and a
/// unit normal, and triangles index vertices (counter-clockwise from
/// outside, as in [`TriMesh`]). Derived data, never synced.
///
/// It also carries the mesh's edges, classified by the same crease angle
/// as the normals: a sharp edge is drawn in every view, a smooth edge only
/// where it is a silhouette (one neighbour faces the viewer, the other
/// does not; decided per frame in [`super::build_frame`]).
#[derive(Debug, Clone, PartialEq, Default)]
pub struct RenderMesh {
    /// Vertex positions in the mesh's own frame (mm).
    pub positions: Vec<Point3>,
    /// Unit vertex normals, one per position.
    pub normals: Vec<Vec3>,
    pub triangles: Vec<[u32; 3]>,
    /// Unit facet normal of each triangle.
    pub face_normals: Vec<Vec3>,
    /// Edges drawn in every view: creases (neighbouring facets at more
    /// than the crease angle), boundary edges (one facet) and non-manifold
    /// edges (three or more). Vertex indices.
    pub sharp_edges: Vec<[u32; 2]>,
    /// Edges between two facets within the crease angle: silhouette
    /// candidates. Edges inside a flat face are left out (they can never
    /// be a silhouette).
    pub smooth_edges: Vec<SmoothEdge>,
    /// The box of `positions`, or `None` for an empty mesh.
    pub bounds: Option<Aabb3>,
}

/// An edge shared by two facets that meet within the crease angle.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SmoothEdge {
    /// Vertex indices of the two ends.
    pub ends: [u32; 2],
    /// The two triangles that share it.
    pub faces: [u32; 2],
}

impl RenderMesh {
    /// Derive normals and edges for `mesh`.
    ///
    /// Each triangle corner gets the angle-weighted average of the facet
    /// normals around its position, counting only facets whose normal is
    /// within `crease_deg` of the corner's own facet. Corners at one
    /// position with the same resulting normal share a vertex; different
    /// normals split it, so creases stay sharp. Degenerate (zero-area)
    /// triangles are dropped. With `crease_deg = 0` every facet is flat.
    /// Edges are classified with the same angle (see [`RenderMesh`]).
    pub fn from_trimesh(mesh: &TriMesh, crease_deg: f64) -> RenderMesh {
        let pos = &mesh.positions;
        let cos_crease = crease_deg.clamp(0.0, 180.0).to_radians().cos();
        // Facet normals; drop degenerate or out-of-range triangles.
        let mut tris: Vec<([u32; 3], Vec3)> = Vec::with_capacity(mesh.triangles.len());
        for t in &mesh.triangles {
            if t.iter().any(|&i| i as usize >= pos.len()) {
                continue;
            }
            let [a, b, c] = t.map(|i| pos[i as usize]);
            if let Some(n) = (b - a).cross(c - a).normalized() {
                tris.push((*t, n));
            }
        }
        // Interior angle of each corner, and the corners around each position.
        let mut incident: Vec<Vec<(usize, f64)>> = vec![Vec::new(); pos.len()];
        for (ti, (t, _)) in tris.iter().enumerate() {
            for k in 0..3 {
                let p = pos[t[k] as usize];
                let u = pos[t[(k + 1) % 3] as usize] - p;
                let v = pos[t[(k + 2) % 3] as usize] - p;
                let angle = match (u.normalized(), v.normalized()) {
                    (Some(u), Some(v)) => u.dot(v).clamp(-1.0, 1.0).acos(),
                    _ => 0.0,
                };
                incident[t[k] as usize].push((ti, angle));
            }
        }
        let mut out = RenderMesh::default();
        let mut index: HashMap<(u32, [i64; 3]), u32> = HashMap::new();
        // One output vertex per input position, for edge ends.
        let mut any_vertex: Vec<u32> = vec![u32::MAX; pos.len()];
        for (t, n_face) in &tris {
            let mut tri = [0u32; 3];
            for k in 0..3 {
                let vi = t[k];
                let mut sum = Vec3::new(0.0, 0.0, 0.0);
                for &(s, angle) in &incident[vi as usize] {
                    let n_s = tris[s].1;
                    if n_s.dot(*n_face) >= cos_crease - 1e-12 {
                        sum = sum + n_s.scale(angle);
                    }
                }
                let n = sum.normalized().unwrap_or(*n_face);
                // Corners whose normals agree to about 1e-9 share a vertex.
                let q = |v: f64| (v * 1e9).round() as i64;
                let key = (vi, [q(n.x), q(n.y), q(n.z)]);
                tri[k] = *index.entry(key).or_insert_with(|| {
                    out.positions.push(pos[vi as usize]);
                    out.normals.push(n);
                    (out.positions.len() - 1) as u32
                });
                any_vertex[vi as usize] = tri[k];
            }
            out.triangles.push(tri);
            out.face_normals.push(*n_face);
        }
        // Edges by input position pair, in first-seen order (deterministic).
        let mut edge_faces: HashMap<(u32, u32), Vec<u32>> = HashMap::new();
        let mut edge_order: Vec<(u32, u32)> = Vec::new();
        for (ti, (t, _)) in tris.iter().enumerate() {
            for k in 0..3 {
                let (a, b) = (t[k], t[(k + 1) % 3]);
                let key = (a.min(b), a.max(b));
                let faces = edge_faces.entry(key).or_default();
                if faces.is_empty() {
                    edge_order.push(key);
                }
                faces.push(ti as u32);
            }
        }
        for key in edge_order {
            let faces = &edge_faces[&key];
            let ends = [any_vertex[key.0 as usize], any_vertex[key.1 as usize]];
            if let [f, g] = faces[..] {
                let d = out.face_normals[f as usize].dot(out.face_normals[g as usize]);
                if d < cos_crease - 1e-12 {
                    out.sharp_edges.push(ends);
                } else if d < 1.0 - 1e-12 {
                    out.smooth_edges.push(SmoothEdge {
                        ends,
                        faces: [f, g],
                    });
                }
            } else {
                out.sharp_edges.push(ends);
            }
        }
        out.bounds = bounds_of(out.positions.iter().copied());
        out
    }
}

#[cfg(test)]
mod tests {
    use crate::scene3d::shapes::{cuboid, cylinder};
    use crate::scene3d::testing::vclose;

    use super::*;

    #[test]
    fn box_normals_are_flat_facets() {
        let m = RenderMesh::from_trimesh(
            &cuboid(Point3::ORIGIN, Point3::new(1.0, 1.0, 1.0)),
            DEFAULT_CREASE_DEG,
        );
        // 6 faces x 4 corners, each with its face normal.
        assert_eq!(m.positions.len(), 24);
        assert_eq!(m.triangles.len(), 12);
        for t in &m.triangles {
            let [a, b, c] = t.map(|i| m.positions[i as usize]);
            let face = (b - a).cross(c - a).normalized().unwrap();
            for &i in t {
                assert!(vclose(m.normals[i as usize], face, 1e-12));
            }
        }
    }

    #[test]
    fn cylinder_normals_are_smooth_on_the_side_and_flat_on_the_caps() {
        let n = 24;
        let m = RenderMesh::from_trimesh(&cylinder(5.0, 10.0, n), DEFAULT_CREASE_DEG);
        // Side: one vertex per rim position (2n), with the exact radial
        // normal; caps: n rim vertices + centre each.
        assert_eq!(m.positions.len(), 2 * n as usize + 2 * (n as usize + 1));
        for (p, nrm) in m.positions.iter().zip(&m.normals) {
            let radial = Vec3::new(p.x, p.y, 0.0).normalized();
            let on_side = vclose(*nrm, radial.unwrap_or(Vec3::Z), 1e-9);
            let on_cap = vclose(*nrm, Vec3::Z, 1e-12) || vclose(*nrm, -Vec3::Z, 1e-12);
            assert!(on_side || on_cap, "normal {nrm:?} at {p:?}");
        }
        // Crease 0: every facet flat, no shared side vertices.
        let flat = RenderMesh::from_trimesh(&cylinder(5.0, 10.0, n), 0.0);
        assert_eq!(flat.positions.len(), 4 * n as usize + 2 * (n as usize + 1));
    }

    #[test]
    fn degenerate_triangles_are_dropped() {
        let mesh = TriMesh {
            positions: vec![
                Point3::ORIGIN,
                Point3::new(1.0, 0.0, 0.0),
                Point3::new(2.0, 0.0, 0.0),
                Point3::new(0.0, 1.0, 0.0),
            ],
            triangles: vec![[0, 1, 2], [0, 1, 3], [0, 1, 9]],
        };
        let m = RenderMesh::from_trimesh(&mesh, DEFAULT_CREASE_DEG);
        assert_eq!(m.triangles.len(), 1);
        assert!(vclose(m.normals[0], Vec3::Z, 1e-12));
    }

    #[test]
    fn box_edges_are_all_sharp() {
        let m = RenderMesh::from_trimesh(
            &cuboid(Point3::ORIGIN, Point3::new(1.0, 2.0, 3.0)),
            DEFAULT_CREASE_DEG,
        );
        // 12 box edges; the face diagonals are inside flat faces.
        assert_eq!(m.sharp_edges.len(), 12);
        assert!(m.smooth_edges.is_empty());
        for [a, b] in &m.sharp_edges {
            let d = m.positions[*a as usize] - m.positions[*b as usize];
            let axes = [d.x, d.y, d.z].iter().filter(|c| c.abs() > 0.0).count();
            assert_eq!(axes, 1, "box edge runs along one axis");
        }
    }
}
