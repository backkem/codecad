//! Cards: flat rectangles that can turn toward the camera.

use crate::solid::{Placement, Point3, Vec3};

use super::math::{bounds_of, Mat4};
use super::mesh::RenderMesh;

/// How a card turns toward the camera ([`card_matrix`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CardFacing {
    /// Upright, turning about the world's z axis only (grass, flowers,
    /// shrubs).
    CameraY,
    /// Square to the view, its top toward the screen's top (a crown seen
    /// from above).
    Camera,
}

/// A card's mesh: a `width` x `height` rectangle, its bottom edge centred
/// on the origin, in the plane through `normal` (the side it shows) with
/// its top toward +z as far as the normal allows. For a camera-facing card
/// the normal is -y ([`card_matrix`] turns -y toward the eye). Two
/// triangles, no edges to draw.
pub fn card_mesh(width: f64, height: f64, normal: Vec3) -> RenderMesh {
    let n = normal.normalized().unwrap_or(Vec3::new(0.0, -1.0, 0.0));
    // Up on the card: +z made square to the normal (or +y for a card
    // lying flat).
    let up = (Vec3::Z - n.scale(n.z))
        .normalized()
        .unwrap_or_else(|| (Vec3::Y - n.scale(n.y)).normalized().unwrap_or(Vec3::Y));
    // Right as seen from the side the normal points to.
    let right = up.cross(n);
    let (hw, h) = (0.5 * width, height);
    let at = |x: f64, z: f64| Point3::ORIGIN + right.scale(x) + up.scale(z);
    let positions = vec![at(-hw, 0.0), at(hw, 0.0), at(hw, h), at(-hw, h)];
    let bounds = bounds_of(positions.iter().copied());
    RenderMesh {
        positions,
        normals: vec![n; 4],
        triangles: vec![[0, 1, 2], [0, 2, 3]],
        face_normals: vec![n; 2],
        sharp_edges: Vec::new(),
        smooth_edges: Vec::new(),
        bounds,
    }
}

/// The model matrix of a camera-facing card at `placement` (its
/// translation; the rotation is ignored) for a frame whose viewer is at
/// `eye` ([`super::Frame3d::eye`]) with screen-up `up`: the card's -y (the side
/// [`card_mesh`] shows) turns toward the viewer, about z only for
/// [`CardFacing::CameraY`].
pub fn card_matrix(placement: &Placement, facing: CardFacing, eye: [f64; 4], up: Vec3) -> Mat4 {
    let t = placement.translation;
    let p = Point3::new(t.x, t.y, t.z);
    let toward = Vec3::new(
        eye[0] - p.x * eye[3],
        eye[1] - p.y * eye[3],
        eye[2] - p.z * eye[3],
    );
    let (f, z) = match facing {
        CardFacing::CameraY => {
            let f = Vec3::new(toward.x, toward.y, 0.0)
                .normalized()
                .or_else(|| Vec3::new(-up.x, -up.y, 0.0).normalized())
                .unwrap_or(Vec3::new(0.0, -1.0, 0.0));
            (f, Vec3::Z)
        }
        CardFacing::Camera => {
            let f = toward.normalized().unwrap_or(Vec3::new(0.0, -1.0, 0.0));
            let z = (up - f.scale(up.dot(f))).normalized().unwrap_or(Vec3::Z);
            (f, z)
        }
    };
    let y = -f;
    let x = y.cross(z);
    [
        [x.x, x.y, x.z, 0.0],
        [y.x, y.y, y.z, 0.0],
        [z.x, z.y, z.z, 0.0],
        [t.x, t.y, t.z, 1.0],
    ]
}
