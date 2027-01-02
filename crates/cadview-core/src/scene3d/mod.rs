//! Renderer-neutral 3D scene: meshes, materials, lighting, an orbit camera,
//! and the per-frame description every 3D backend draws.
//!
//! This is the 3D twin of [`crate::render`]. Every decision that must come
//! out the same on every backend is made here, once, in f64:
//!
//! - how normals are derived from a bare triangle mesh ([`RenderMesh`]:
//!   flat facets split at a crease angle, smooth across it);
//! - the camera: orbit parameters, named views, fit to a box, the view and
//!   projection matrices, and the near and far planes;
//! - where the key light points in world space, and the shading and tone
//!   curve ([`shade`], [`tone_map`], [`encode_srgb`]) a backend must
//!   reproduce, so a test can compare a backend's pixel with the formula.
//!
//! Backends (`cadview-render3d`) only upload a [`Frame3d`] and rasterize it.
//! Meshes come in as [`TriMesh`](crate::solid::TriMesh) from a kernel's
//! tessellation or from code; nothing here knows what a mesh depicts.
//!
//! # Conventions
//!
//! - World frame: right-handed, millimetres, **Z up** (design 4.4: parts lie
//!   on the XY plane, which is also the 2D drawing plane).
//! - Eye frame: right-handed, the camera looks down its own -Z, +X is screen
//!   right and +Y is screen up (the OpenGL convention).
//! - Clip space: the WebGPU convention. x and y in [-1, 1] with +y up,
//!   depth z in [0, 1] with 0 at the near plane.
//! - Pixels: origin at the top-left corner of the image, +y down, pixel
//!   centres at half-integers.
//! - Matrices ([`Mat4`]) are column-major, `m[column][row]`, the memory
//!   layout of a WGSL `mat4x4<f32>`, and act on column vectors (`M * v`).
//! - Colours in [`Material`] and [`Frame3d`] are linear-light RGB in [0, 1].

mod camera;
mod cards;
mod color;
mod edges;
mod environment;
mod frame;
mod lights;
mod material;
mod math;
mod mesh;
mod occlusion;
mod path;
mod pattern;
mod player;
mod scene;
mod shade;
pub mod shapes;
#[cfg(test)]
mod testing;

pub use crate::lod::{Cull, FrameStats, LodGroup, LodMemory, MeshLods};
pub use crate::texture::{texture_uv, Image, Mapping, TextureSpace, Texturing, MAX_TEXTURES};
pub use camera::*;
pub use cards::*;
pub use color::*;
pub use edges::*;
pub use environment::*;
pub use frame::*;
pub use lights::*;
pub use material::*;
pub use math::*;
pub use mesh::*;
pub use occlusion::*;
pub use path::*;
pub use pattern::*;
pub use player::Player;
pub use scene::*;
pub use shade::*;
