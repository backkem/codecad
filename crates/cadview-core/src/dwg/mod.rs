//! DWG files: reading one into a [`Document`] and writing one back, through
//! acadrust.
//!
//! - `read`: DWG entities, layers, linetypes and blocks as a `Document`.
//! - `read_hatch`: a hatch's boundary, pattern and fill as shapes.
//! - `write`: a `Document` as a DWG (or DXF), or laid over an existing DWG.
//! - `boundary`: hatch boundary paths as abstract fill edges, and back.
//! - `xdata`: attributes as extended data.
//! - `color`: DWG colours.

mod boundary;
mod color;
mod read;
mod read_hatch;
mod write;
mod xdata;

pub(crate) use color::aci_to_rgb;
pub use read::{load_dwg, load_dwg_bytes};
pub use write::{export_dwg_bytes, save_dwg, save_dwg_overlay};
pub use xdata::{decode_attrs_eed, dwg_attr_losses, encode_attrs_eed, ATTR_APP};

use crate::document::Document;
use crate::pdf;

/// Export a Document as a PDF. Returns the PDF bytes.
/// The caller writes to disk (server) or offers as download (WASM).
pub fn export_pdf_bytes(doc: &Document, opts: &pdf::PdfOptions) -> Vec<u8> {
    pdf::export_pdf(doc, opts)
}
