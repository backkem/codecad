//! cadview-core: the CAD document model and everything that works on it,
//! for both peers (wasm32 in the browser, native on the server).
//!
//! - 2D: exact geometry in f64 ([`types`], [`document`]), DWG and PDF
//!   files ([`dwg`], [`pdf`]), construction, annotation, hatches and fills,
//!   and the display list every 2D renderer draws ([`render`]).
//! - 3D: solid parts as feature trees ([`solid`]), evaluated by a kernel a
//!   shell supplies, and the scene the 3D renderers draw ([`scene3d`]).
//! - Scripts reach all of it through one function, [`cad_call`]
//!   ([`dispatch`]), with selectors and set queries ([`select`],
//!   [`setquery`], [`setquery3d`]).
//! - Peers stay in step through [`sync`].
//!
//! No global document state, and no knowledge of what a drawing is about.

pub mod along;
pub mod annotate;
pub mod attrs;
pub mod construct;
pub mod dispatch;
pub mod dispatch_3d;
pub mod document;
pub mod dwg;
pub mod geo;
pub mod hatch;
pub mod ids;
pub mod lod;
pub mod pdf;
pub mod region;
pub mod render;
pub mod scene3d;
pub mod select;
pub mod setquery;
pub mod setquery3d;
pub mod solid;
pub mod spline;
pub mod sync;
pub mod tessellate;
pub mod text;
pub mod texture;
pub mod types;

#[cfg(test)]
mod tests;

// The names other crates use without their module. Everything else is
// reached through its module.
pub use dispatch::cad_call;
pub use document::{
    document_from_json, document_to_json, BlockDef, Document, DrawEntity, EntityJson, Layer,
};
pub use dwg::{
    dwg_attr_losses, export_dwg_bytes, export_pdf_bytes, load_dwg, load_dwg_bytes, save_dwg,
    save_dwg_overlay,
};
pub use tessellate::{flatten_bezpath_adaptive, flatten_fill_edges, triangulate_path};
pub use types::{Color, EntityId, FillEdge, LinetypeDef, LwVertex, Shape};

// Inside the crate, `crate::` also finds the rest of these modules.
pub(crate) use {document::*, tessellate::*, types::*};
