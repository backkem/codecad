//! Dimensions: linear, radius, diameter and angle.

use super::args::{
    default_layer, entity_id_val, line_val, ok, parse_args, pt, shape_of, text_height, ColorArg, R,
};
use super::Method;
use crate::annotate::{self, DimDir, DimStyle, Emitter};
use crate::construct;
use crate::document::Document;
use crate::types::{EntityId, Shape};
use kurbo::Point;
use serde::Deserialize;
use serde_json::{json, Value};
use std::f64::consts::{PI, TAU};

pub(super) const METHODS: &[Method] = &[
    Method {
        name: "measure",
        args: "{from, to, offset?, dir?: h|v|aligned, label?, decimals?, text_height?, arrow?, shift?, layer?, color?}",
        desc: "Linear dimension: extension lines, filled arrows, TEXT label ('<>' = value)",
        run: measure,
    },
    Method {
        name: "dimRadius",
        args: "{id | center+radius, angle?, label?, decimals?, text_height?, layer?}",
        desc: "Radius dimension (default label 'R<>')",
        run: |doc, args| dim_circle(doc, args, false),
    },
    Method {
        name: "dimDiameter",
        args: "{id | center+radius, angle?, label?, decimals?, text_height?, layer?}",
        desc: "Diameter dimension (default label 'Ø<>')",
        run: |doc, args| dim_circle(doc, args, true),
    },
    Method {
        name: "dimAngle",
        args: "{center, p1, p2 | l1, l2, radius?, label?, decimals?, text_height?, layer?}",
        desc: "Angle dimension, CCW from p1 to p2 (degrees)",
        run: dim_angle,
    },
];

#[derive(Deserialize)]
struct DimCommon {
    #[serde(default = "text_height")]
    text_height: f64,
    #[serde(default)]
    arrow: Option<f64>,
    #[serde(default)]
    label: Option<String>,
    #[serde(default)]
    decimals: Option<usize>,
    #[serde(default)]
    layer: Option<String>,
    #[serde(default)]
    color: Option<ColorArg>,
}

impl DimCommon {
    fn style(&self) -> Result<DimStyle, String> {
        if self.text_height <= 0.0 {
            return Err("text_height must be > 0".into());
        }
        // More than the formatter takes: an error here, not a panic there.
        if self.decimals.is_some_and(|d| d > usize::from(u16::MAX)) {
            return Err("decimals must be at most 65535".into());
        }
        Ok(DimStyle::new(
            &self.layer.clone().unwrap_or_else(default_layer),
            self.color.clone().map(ColorArg::resolve),
            self.text_height,
            self.arrow,
        ))
    }
}

fn dim_result(
    doc: &Document,
    value: f64,
    label: &str,
    em_ids: &[EntityId],
    text: Option<EntityId>,
) -> R {
    let _ = doc;
    ok(json!({
        "value": value,
        "distance": value,
        "label": label,
        "ids": em_ids.iter().map(|i| format!("e_{}", i.0)).collect::<Vec<_>>(),
        "text": text.map(|i| format!("e_{}", i.0)),
    }))
}

fn label_of(doc: &Document, text: Option<EntityId>) -> String {
    text.and_then(|t| doc.entity(t))
        .and_then(|e| match &e.shape {
            Shape::Text { text, .. } => Some(text.clone()),
            _ => None,
        })
        .unwrap_or_default()
}

fn measure(doc: &mut Document, args: &str) -> R {
    #[derive(Deserialize)]
    struct A {
        from: [f64; 2],
        to: [f64; 2],
        #[serde(default = "default_offset")]
        offset: f64,
        #[serde(default)]
        dir: Option<String>,
        #[serde(default)]
        shift: f64,
        #[serde(flatten)]
        c: DimCommon,
    }
    let a: A = parse_args(args)?;
    let dir = DimDir::parse(a.dir.as_deref())?;
    let tpl = a.c.label.clone().unwrap_or_else(|| "<>".into());
    let mut em = Emitter::new(doc, a.c.style()?);
    let v = annotate::linear_dimension(
        &mut em,
        pt(a.from),
        pt(a.to),
        a.offset,
        dir,
        &tpl,
        a.c.decimals,
        a.shift,
    )?;
    let (ids, text) = (em.ids.clone(), em.text_id);
    let label = label_of(doc, text);
    dim_result(doc, v, &label, &ids, text)
}

fn default_offset() -> f64 {
    10.0
}

fn dim_circle(doc: &mut Document, args: &str, diameter: bool) -> R {
    #[derive(Deserialize)]
    struct A {
        #[serde(default)]
        id: Option<Value>,
        #[serde(default)]
        center: Option<[f64; 2]>,
        #[serde(default)]
        radius: Option<f64>,
        /// Degrees; default 45 (or the arc's mid-angle).
        #[serde(default)]
        angle: Option<f64>,
        #[serde(flatten)]
        c: DimCommon,
    }
    let a: A = parse_args(args)?;
    let (c, r, default_ang) = if let Some(idv) = &a.id {
        let id = entity_id_val(idv)?;
        match shape_of(doc, id)? {
            Shape::Circle(ci) => (ci.center, ci.radius, PI / 4.0),
            Shape::Arc {
                center,
                radius,
                start_angle,
                end_angle,
            } => {
                let sw = (end_angle - start_angle).rem_euclid(TAU);
                (center, radius, start_angle + sw / 2.0)
            }
            _ => return Err(format!("entity e_{} is not a circle or arc", id.0)),
        }
    } else {
        (
            pt(a.center.ok_or("need id or center + radius")?),
            a.radius.ok_or("need id or center + radius")?,
            PI / 4.0,
        )
    };
    let ang = a.angle.map(f64::to_radians).unwrap_or(default_ang);
    let tpl =
        a.c.label
            .clone()
            .unwrap_or_else(|| if diameter { "Ø<>" } else { "R<>" }.into());
    let mut em = Emitter::new(doc, a.c.style()?);
    let v = if diameter {
        annotate::diameter_dimension(&mut em, c, r, ang, &tpl, a.c.decimals)?
    } else {
        annotate::radius_dimension(&mut em, c, r, ang, &tpl, a.c.decimals)?
    };
    let (ids, text) = (em.ids.clone(), em.text_id);
    let label = label_of(doc, text);
    dim_result(doc, v, &label, &ids, text)
}

fn dim_angle(doc: &mut Document, args: &str) -> R {
    #[derive(Deserialize)]
    struct A {
        #[serde(default)]
        center: Option<[f64; 2]>,
        #[serde(default)]
        p1: Option<[f64; 2]>,
        #[serde(default)]
        p2: Option<[f64; 2]>,
        #[serde(default)]
        l1: Option<Value>,
        #[serde(default)]
        l2: Option<Value>,
        #[serde(default)]
        radius: Option<f64>,
        #[serde(flatten)]
        c: DimCommon,
    }
    let a: A = parse_args(args)?;
    let (v, p1, p2) = match (a.center, a.p1, a.p2, &a.l1, &a.l2) {
        (Some(c), Some(p1), Some(p2), _, _) => (pt(c), pt(p1), pt(p2)),
        (_, _, _, Some(l1), Some(l2)) => {
            let (a0, a1) = line_val(doc, l1)?;
            let (b0, b1) = line_val(doc, l2)?;
            let x = construct::line_line_intersection(a0, a1, b0, b1, false)
                .ok_or("lines are parallel: no angle")?;
            let far = |p: Point, q: Point| {
                if (p - x).hypot() >= (q - x).hypot() {
                    p
                } else {
                    q
                }
            };
            (x, far(a0, a1), far(b0, b1))
        }
        _ => return Err("dimAngle needs {center, p1, p2} or {l1, l2}".into()),
    };
    let tpl = a.c.label.clone().unwrap_or_else(|| "<>°".into());
    let mut em = Emitter::new(doc, a.c.style()?);
    let deg = annotate::angle_dimension(&mut em, v, p1, p2, a.radius, &tpl, a.c.decimals)?;
    let (ids, text) = (em.ids.clone(), em.text_id);
    let label = label_of(doc, text);
    dim_result(doc, deg, &label, &ids, text)
}
