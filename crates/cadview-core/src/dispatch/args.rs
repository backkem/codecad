//! Argument parsing and result helpers the method modules share.

use crate::document::{Document, DrawEntity};
use crate::types::{Color, EntityId, LwVertex, Shape};
use kurbo::Point;
use serde::Deserialize;
use serde_json::Value;

pub(super) type R = Result<String, String>;

pub(crate) fn parse_args<T: serde::de::DeserializeOwned>(args: &str) -> Result<T, String> {
    serde_json::from_str(args).map_err(|e| format!("bad args: {e}"))
}

pub(super) fn default_layer() -> String {
    "0".to_string()
}

pub(super) fn text_height() -> f64 {
    5.0
}

pub(super) fn default_true() -> bool {
    true
}

// ── Style ─────────────────────────────────────────────────────────────────

/// A color argument: an `[r, g, b]` array or an ACI index number.
#[derive(Debug, Clone)]
pub(super) enum ColorArg {
    Rgb([u8; 3]),
    Aci(u8),
}

impl ColorArg {
    pub(super) fn resolve(self) -> Color {
        match self {
            ColorArg::Rgb(c) => Color::rgb(c[0], c[1], c[2]),
            ColorArg::Aci(i) => crate::dwg::aci_to_rgb(i),
        }
    }
}

impl<'de> Deserialize<'de> for ColorArg {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        // Out of range is an error, never a wrapped-around other colour.
        let byte = |v: &Value, what: &str| {
            v.as_u64()
                .and_then(|n| u8::try_from(n).ok())
                .ok_or_else(|| {
                    serde::de::Error::custom(format!(
                        "{what} must be a whole number from 0 to 255, got {v}"
                    ))
                })
        };
        let v = Value::deserialize(d)?;
        match &v {
            Value::Array(arr) if arr.len() == 3 => Ok(ColorArg::Rgb([
                byte(&arr[0], "color r")?,
                byte(&arr[1], "color g")?,
                byte(&arr[2], "color b")?,
            ])),
            Value::Number(_) => Ok(ColorArg::Aci(byte(&v, "ACI color index")?)),
            _ => Err(serde::de::Error::custom(
                "color must be [r,g,b] array or ACI index number",
            )),
        }
    }
}

/// Style options accepted by every creation call.
#[derive(Deserialize, Default, Clone)]
pub(super) struct Style {
    #[serde(default)]
    layer: Option<String>,
    #[serde(default)]
    color: Option<ColorArg>,
    #[serde(default)]
    linetype: Option<String>,
    #[serde(default)]
    lineweight: Option<f64>,
    #[serde(default)]
    transparency: Option<u8>,
    #[serde(default, deserialize_with = "crate::attrs::deserialize")]
    attrs: crate::attrs::Attrs,
}

impl Style {
    fn layer(&self) -> String {
        self.layer.clone().unwrap_or_else(default_layer)
    }
    fn color(&self) -> Option<Color> {
        self.color.clone().map(ColorArg::resolve)
    }
}

pub(super) fn add_styled(doc: &mut Document, shape: Shape, style: &Style) -> EntityId {
    let layer = style.layer();
    doc.ensure_layer(&layer);
    let id = doc.alloc_id();
    doc.entities.push(DrawEntity {
        id,
        layer,
        color: style.color(),
        linetype: style.linetype.clone(),
        lineweight: style.lineweight,
        transparency: style.transparency.unwrap_or(0),
        shape,
        attrs: style.attrs.clone(),
    });
    id
}

// ── References and targets ────────────────────────────────────────────────

pub(crate) fn parse_entity_id(s: &str) -> Result<EntityId, String> {
    let num = s.strip_prefix("e_").unwrap_or(s);
    num.parse::<u64>()
        .map(EntityId)
        .map_err(|_| format!("bad entity id: {s}"))
}

/// Parse a target that can be a single ID string, array of ID strings,
/// array of entity objects (with .id field), or a selector object
/// (`{layer, attrs, has, type, bounds, ids}`, see `select.rs`).
pub(super) fn parse_target(doc: &Document, val: &Value) -> Result<Vec<EntityId>, String> {
    if crate::select::is_selector_object(val) {
        let sel = crate::select::Selector::parse(val)?;
        return crate::select::select_ids(doc, &sel);
    }
    match val {
        Value::String(s) => Ok(vec![parse_entity_id(s)?]),
        Value::Array(arr) => arr
            .iter()
            .map(|v| match v {
                Value::String(s) => parse_entity_id(s),
                Value::Object(obj) => obj
                    .get("id")
                    .and_then(|v| v.as_str())
                    .ok_or_else(|| "entity object missing 'id' field".to_string())
                    .and_then(parse_entity_id),
                _ => Err("target array elements must be strings or objects".to_string()),
            })
            .collect(),
        _ => Err(
            "target must be a string, array of strings, array of entity objects, or a selector"
                .to_string(),
        ),
    }
}

/// Entity reference: "e_12" or an entity object with `id`.
fn entity_ref(v: &Value) -> Option<Result<EntityId, String>> {
    match v {
        Value::String(s) => Some(parse_entity_id(s)),
        Value::Object(o) => o.get("id").and_then(|i| i.as_str()).map(parse_entity_id),
        _ => None,
    }
}

pub(super) fn entity_id_val(v: &Value) -> Result<EntityId, String> {
    entity_ref(v).unwrap_or_else(|| Err("expected an entity id or entity object".into()))
}

pub(super) fn shape_of(doc: &Document, id: EntityId) -> Result<Shape, String> {
    doc.entity(id)
        .map(|e| e.shape.clone())
        .ok_or_else(|| format!("entity e_{} not found", id.0))
}

// ── Points and lines ──────────────────────────────────────────────────────

pub(super) fn pt(v: [f64; 2]) -> Point {
    Point::new(v[0], v[1])
}

pub(super) fn point_val(v: &Value) -> Result<Point, String> {
    let a = v.as_array().ok_or("expected a point [x, y]")?;
    if a.len() < 2 {
        return Err("expected a point [x, y]".into());
    }
    let x = a[0].as_f64().ok_or("point x must be a number")?;
    let y = a[1].as_f64().ok_or("point y must be a number")?;
    Ok(Point::new(x, y))
}

/// A line given as [[x,y],[x,y]], {start, end}, or a line entity reference.
pub(super) fn line_val(doc: &Document, v: &Value) -> Result<(Point, Point), String> {
    if let Value::Array(a) = v {
        if a.len() == 2 {
            return Ok((point_val(&a[0])?, point_val(&a[1])?));
        }
        return Err("a line is [[x1,y1],[x2,y2]]".into());
    }
    if let Value::Object(o) = v {
        if let (Some(s), Some(e), None) = (o.get("start"), o.get("end"), o.get("id")) {
            return Ok((point_val(s)?, point_val(e)?));
        }
    }
    let id = entity_id_val(v)?;
    match doc.entity(id).map(|e| &e.shape) {
        Some(Shape::Line(l)) => Ok((l.p0, l.p1)),
        Some(_) => Err(format!("entity e_{} is not a line", id.0)),
        None => Err(format!("entity e_{} not found", id.0)),
    }
}

/// Polyline vertices as [x, y] or [x, y, bulge].
pub(super) fn parse_vertices(
    points: &[Vec<f64>],
    bulges: &Option<Vec<f64>>,
) -> Result<Vec<LwVertex>, String> {
    points
        .iter()
        .enumerate()
        .map(|(i, p)| {
            if p.len() < 2 || p.len() > 3 {
                return Err(format!("vertex {i} must be [x, y] or [x, y, bulge]"));
            }
            let b = bulges
                .as_ref()
                .and_then(|b| b.get(i).copied())
                .unwrap_or_else(|| p.get(2).copied().unwrap_or(0.0));
            Ok(LwVertex {
                point: Point::new(p[0], p[1]),
                bulge: b,
            })
        })
        .collect()
}

pub(super) fn verts_to_shape(v: Vec<LwVertex>, closed: bool) -> Shape {
    if v.iter().any(|x| x.bulge.abs() > 1e-12) {
        Shape::LwPolyline {
            vertices: v,
            closed,
        }
    } else {
        Shape::Polyline {
            points: v.into_iter().map(|x| x.point).collect(),
            closed,
        }
    }
}

// ── Results ───────────────────────────────────────────────────────────────

pub(super) fn ok(v: Value) -> R {
    Ok(v.to_string())
}

pub(super) fn ent_json(doc: &Document, id: EntityId) -> Value {
    doc.entity(id)
        .map(|e| serde_json::to_value(e.to_json(doc)).unwrap_or(Value::Null))
        .unwrap_or(Value::Null)
}

/// An entity as the text a call returns.
pub(super) fn entity_result(doc: &Document, id: EntityId) -> R {
    let ent = doc.entity(id).expect("entity was just added");
    serde_json::to_string(&ent.to_json(doc)).map_err(|e| e.to_string())
}
