//! Attributes, and the transparency older versions have no field for, as
//! DWG extended data.
//!
//! Entity attributes are written as extended data (XDATA) under one
//! registered application. Each attribute is a 1000 string (the key)
//! followed by its value: a 1000 string for ASCII text of up to 255 bytes,
//! a 1002 "{" ... "}" group of 1004 binary chunks (UTF-8) for any other
//! text, a 1040 real for a number, a 1070 integer (0 or 1) for a boolean.
//! The data starts with a 1071 format version (1). The bytes follow the
//! R2000 (AC1015) layout, the version `save_dwg` writes.
//!
//! Entities have a transparency field from R2004 (AC1018) on. Before that
//! it is written the way AutoCAD stores a layer's transparency: a 1071
//! integer under the application `AcCmTransparency`.

use acadrust::document::CadDocument;
use acadrust::entities::{EntityCommon, EntityType};
use acadrust::tables::{AppId, TableEntry};
use acadrust::types::transparency::Transparency;
use acadrust::types::DxfVersion;

use crate::attrs::{AttrValue, Attrs};
use crate::document::Document;

use super::write::shape_to_entity_type;

/// The registered application under which attributes are stored.
pub const ATTR_APP: &str = "CODECAD";

/// The registered application under which a transparency is stored.
const TRANSPARENCY_APP: &str = "AcCmTransparency";

/// Code page written with 1000 strings (ANSI_1252; keys are ASCII).
const EED_CODEPAGE: u16 = 30;
/// Longest 1004 binary chunk written.
const EED_CHUNK: usize = 127;

fn eed_string(out: &mut Vec<u8>, s: &str) {
    out.push(0); // 1000
    out.push(s.len() as u8);
    out.extend_from_slice(&EED_CODEPAGE.to_le_bytes());
    out.extend_from_slice(s.as_bytes());
}

/// Extended data bytes for a set of attributes.
pub fn encode_attrs_eed(attrs: &Attrs) -> Vec<u8> {
    let mut out = vec![71]; // 1071: format version
    out.extend_from_slice(&1i32.to_le_bytes());
    for (k, v) in attrs {
        eed_string(&mut out, k);
        match v {
            AttrValue::Str(s) if s.is_ascii() && s.len() <= 255 => eed_string(&mut out, s),
            AttrValue::Str(s) => {
                out.extend_from_slice(&[2, 0]); // 1002 "{"
                for chunk in s.as_bytes().chunks(EED_CHUNK) {
                    out.push(4); // 1004
                    out.push(chunk.len() as u8);
                    out.extend_from_slice(chunk);
                }
                out.extend_from_slice(&[2, 1]); // 1002 "}"
            }
            AttrValue::Num(n) => {
                out.push(40); // 1040
                out.extend_from_slice(&n.to_le_bytes());
            }
            AttrValue::Bool(b) => {
                out.push(70); // 1070
                out.extend_from_slice(&i16::from(*b).to_le_bytes());
            }
        }
    }
    out
}

/// One extended data item, as far as attributes need it.
enum EedItem {
    Str(String),
    Open,
    Close,
    Bin(Vec<u8>),
    Real(f64),
    Short(i16),
    Long(i32),
    Other,
}

/// Split off the first `n` bytes.
fn eed_take<'a>(b: &mut &'a [u8], n: usize) -> Option<&'a [u8]> {
    if b.len() < n {
        return None;
    }
    let (head, tail) = b.split_at(n);
    *b = tail;
    Some(head)
}

fn eed_items(mut b: &[u8]) -> Option<Vec<EedItem>> {
    let mut out = Vec::new();
    while let Some((&code, rest)) = b.split_first() {
        b = rest;
        let item = match code {
            0 => {
                let len = eed_take(&mut b, 1)?[0] as usize;
                eed_take(&mut b, 2)?;
                EedItem::Str(String::from_utf8_lossy(eed_take(&mut b, len)?).into_owned())
            }
            2 => match eed_take(&mut b, 1)?[0] {
                0 => EedItem::Open,
                _ => EedItem::Close,
            },
            3 | 5 => {
                eed_take(&mut b, 8)?;
                EedItem::Other
            }
            4 => {
                let len = eed_take(&mut b, 1)?[0] as usize;
                EedItem::Bin(eed_take(&mut b, len)?.to_vec())
            }
            10..=13 => {
                eed_take(&mut b, 24)?;
                EedItem::Other
            }
            40..=42 => EedItem::Real(f64::from_le_bytes(eed_take(&mut b, 8)?.try_into().ok()?)),
            70 => EedItem::Short(i16::from_le_bytes(eed_take(&mut b, 2)?.try_into().ok()?)),
            71 => EedItem::Long(i32::from_le_bytes(eed_take(&mut b, 4)?.try_into().ok()?)),
            _ => return None,
        };
        out.push(item);
    }
    Some(out)
}

/// Attributes from extended data bytes written by [`encode_attrs_eed`].
/// None when the bytes are not in that form.
pub fn decode_attrs_eed(bytes: &[u8]) -> Option<Attrs> {
    let items = eed_items(bytes)?;
    let mut it = items.into_iter().peekable();
    if let Some(EedItem::Long(v)) = it.peek() {
        if *v != 1 {
            return None;
        }
        it.next();
    }
    let mut out = Attrs::new();
    while let Some(key) = it.next() {
        let EedItem::Str(key) = key else {
            return None;
        };
        let value = match it.next()? {
            EedItem::Str(s) => AttrValue::Str(s),
            EedItem::Real(n) => AttrValue::Num(n),
            EedItem::Short(i) => AttrValue::Bool(i != 0),
            EedItem::Open => {
                let mut bytes = Vec::new();
                loop {
                    match it.next()? {
                        EedItem::Bin(b) => bytes.extend(b),
                        EedItem::Close => break,
                        _ => return None,
                    }
                }
                AttrValue::Str(String::from_utf8(bytes).ok()?)
            }
            _ => return None,
        };
        out.insert(key, value);
    }
    crate::attrs::check(&out).ok()?;
    Some(out)
}

/// Handles of the applications extended data is stored under, each `None`
/// when a file does not have it (or, for writing, does not need it).
pub(super) struct XdataApps {
    attrs: Option<u64>,
    transparency: Option<u64>,
}

impl XdataApps {
    /// Those a file has registered.
    pub(super) fn of(cad: &CadDocument) -> XdataApps {
        XdataApps {
            attrs: app_handle(cad, ATTR_APP),
            transparency: app_handle(cad, TRANSPARENCY_APP),
        }
    }

    /// Register in `cad` those that writing `doc` takes.
    pub(super) fn register(cad: &mut CadDocument, doc: &Document) -> XdataApps {
        let any_attrs = doc.entities.iter().any(|e| !e.attrs.is_empty())
            || doc
                .blocks
                .values()
                .any(|b| b.shape_attrs.iter().any(|a| !a.is_empty()));
        let any_transparent = doc.entities.iter().any(|e| e.transparency > 0);
        XdataApps {
            attrs: any_attrs.then(|| register_app(cad, ATTR_APP)).flatten(),
            transparency: (any_transparent && cad.version < DxfVersion::AC1018)
                .then(|| register_app(cad, TRANSPARENCY_APP))
                .flatten(),
        }
    }
}

fn app_handle(cad: &CadDocument, name: &str) -> Option<u64> {
    cad.app_ids
        .iter()
        .find(|a| a.name.eq_ignore_ascii_case(name))
        .map(|a| a.handle.value())
}

fn register_app(cad: &mut CadDocument, name: &str) -> Option<u64> {
    if let Some(handle) = app_handle(cad, name) {
        return Some(handle);
    }
    let mut app = AppId::new(name);
    let handle = cad.allocate_handle();
    app.set_handle(handle);
    cad.app_ids.add(app).ok()?;
    Some(handle.value())
}

pub(super) fn attach_attrs(et: &mut EntityType, attrs: &Attrs, apps: &XdataApps) {
    if let (Some(app), false) = (apps.attrs, attrs.is_empty()) {
        let data = &mut et.common_mut().extended_data.raw_dwg_eed;
        data.push((app, encode_attrs_eed(attrs)));
    }
}

/// Set an entity's transparency (0 opaque, 255 clear). A DWG stores the
/// opposite, an opacity.
pub(super) fn attach_transparency(et: &mut EntityType, transparency: u8, apps: &XdataApps) {
    if transparency == 0 {
        return;
    }
    // An opacity of 0 is read as "not set"; 1 looks the same.
    let opacity = Transparency::new((255 - transparency).max(1));
    let common = et.common_mut();
    common.transparency = opacity;
    if let Some(app) = apps.transparency {
        let mut data = vec![71]; // 1071
        data.extend_from_slice(&opacity.to_dxf_value().to_le_bytes());
        common.extended_data.raw_dwg_eed.push((app, data));
    }
}

/// The data stored under application `app`.
fn app_data(common: &EntityCommon, app: Option<u64>) -> Option<&[u8]> {
    let app = app?;
    common
        .extended_data
        .raw_dwg_eed
        .iter()
        .find(|(h, _)| *h == app)
        .map(|(_, data)| data.as_slice())
}

pub(super) fn entity_attrs(common: &EntityCommon, apps: &XdataApps) -> Attrs {
    app_data(common, apps.attrs)
        .and_then(decode_attrs_eed)
        .unwrap_or_default()
}

/// An entity's transparency (0 opaque, 255 clear); 0 for ByLayer and
/// ByBlock.
pub(super) fn entity_transparency(common: &EntityCommon, apps: &XdataApps) -> u8 {
    let stored = app_data(common, apps.transparency)
        .and_then(eed_items)
        .and_then(|items| match items[..] {
            [EedItem::Long(v)] => Some(Transparency::from_alpha_value(v as u32)),
            _ => None,
        })
        .unwrap_or(common.transparency);
    match stored.alpha() {
        0 => 0, // not set
        opacity => 255 - opacity,
    }
}

/// What a DWG save cannot keep of the attributes: the attributes of block
/// definitions themselves (they have no place in this DWG export), and
/// those of entities that have no DWG form. JSON (`saveJson`) keeps
/// everything.
pub fn dwg_attr_losses(doc: &Document) -> serde_json::Value {
    let mut blocks: Vec<&str> = doc
        .blocks
        .values()
        .filter(|b| !b.attrs.is_empty())
        .map(|b| b.name.as_str())
        .collect();
    blocks.sort_unstable();
    let entities: Vec<String> = doc
        .entities
        .iter()
        .filter(|e| {
            !e.attrs.is_empty()
                && shape_to_entity_type(&e.shape, &e.layer, acadrust::types::Color::ByLayer)
                    .is_none()
        })
        .map(|e| format!("e_{}", e.id.0))
        .collect();
    let kept = doc.entities.iter().filter(|e| !e.attrs.is_empty()).count() - entities.len();
    serde_json::json!({ "kept": kept, "droppedBlocks": blocks, "droppedEntities": entities })
}
