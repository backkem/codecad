//! `cad_call` for construction, annotation, fills, splines and blocks.

use super::cad_call;
use crate::document::Document;
use crate::types::*;
use serde_json::{json, Value};

fn call(doc: &mut Document, m: &str, a: Value) -> Value {
    let r = cad_call(doc, m, &a.to_string()).unwrap_or_else(|e| panic!("{m}: {e}"));
    serde_json::from_str(&r).unwrap()
}
fn call_err(doc: &mut Document, m: &str, a: Value) -> String {
    cad_call(doc, m, &a.to_string()).expect_err("expected an error")
}
fn id(v: &Value) -> String {
    v["id"].as_str().unwrap().to_string()
}
fn close(a: &Value, x: f64, y: f64) -> bool {
    (a[0].as_f64().unwrap() - x).abs() < 1e-6 && (a[1].as_f64().unwrap() - y).abs() < 1e-6
}

#[test]
fn fillet_via_cad_call_keeps_ids_and_adds_arc() {
    let mut d = Document::new();
    let a = call(
        &mut d,
        "addLine",
        json!({"start": [0, 0], "end": [100, 0], "layer": "OUT"}),
    );
    let b = call(
        &mut d,
        "addLine",
        json!({"start": [0, 0], "end": [0, 60], "layer": "OUT"}),
    );
    let r = call(
        &mut d,
        "fillet",
        json!({"a": id(&a), "b": id(&b), "radius": 10}),
    );
    assert_eq!(r["a"]["id"], a["id"]);
    assert_eq!(r["b"]["id"], b["id"]);
    assert_eq!(r["arc"]["type"], "arc");
    assert_eq!(r["arc"]["layer"], "OUT");
    assert!(close(&r["arc"]["center"], 10.0, 10.0));
    assert!(close(&r["a"]["start"], 10.0, 0.0));
    assert!(close(&r["b"]["start"], 0.0, 10.0));
    assert_eq!(d.entities.len(), 3);
    // Parallel / too large / same entity / zero radius
    let c = call(&mut d, "addLine", json!({"start": [0, 5], "end": [100, 5]}));
    assert!(call_err(
        &mut d,
        "fillet",
        json!({"a": id(&a), "b": id(&c), "radius": 1})
    )
    .contains("parallel"));
    let e = call(
        &mut d,
        "addLine",
        json!({"start": [200, 0], "end": [200, 3]}),
    );
    let f = call(
        &mut d,
        "addLine",
        json!({"start": [200, 0], "end": [203, 0]}),
    );
    assert!(call_err(
        &mut d,
        "fillet",
        json!({"a": id(&e), "b": id(&f), "radius": 50})
    )
    .contains("too large"));
    assert!(call_err(
        &mut d,
        "fillet",
        json!({"a": id(&e), "b": id(&e), "radius": 1})
    )
    .contains("different"));
    let z = call(
        &mut d,
        "fillet",
        json!({"a": id(&e), "b": id(&f), "radius": 0}),
    );
    assert!(z["arc"].is_null());
}

#[test]
fn fillet_with_pick_points_and_arc() {
    let mut d = Document::new();
    let l = call(
        &mut d,
        "addLine",
        json!({"start": [-60, 22], "end": [60, 22]}),
    );
    let a = call(
        &mut d,
        "addArc",
        json!({"center": [0, 0], "radius": 20, "from": 0, "to": 180}),
    );
    let r = call(
        &mut d,
        "fillet",
        json!({"a": id(&l), "b": a, "radius": 5, "pick": [[50, 22], [19, 6]]}),
    );
    assert_eq!(r["arc"]["radius"], 5.0);
    assert!(close(&r["a"]["end"], 60.0, 22.0));
}

#[test]
fn chamfer_via_cad_call() {
    let mut d = Document::new();
    let a = call(&mut d, "addLine", json!({"start": [0, 0], "end": [50, 0]}));
    let b = call(&mut d, "addLine", json!({"start": [0, 0], "end": [0, 50]}));
    let r = call(
        &mut d,
        "chamfer",
        json!({"a": id(&a), "b": id(&b), "d1": 5}),
    );
    assert!(close(&r["line"]["start"], 5.0, 0.0) && close(&r["line"]["end"], 0.0, 5.0));
    assert!(call_err(
        &mut d,
        "chamfer",
        json!({"a": id(&a), "b": id(&b), "d1": 500})
    )
    .contains("too large"));
}

#[test]
fn trim_and_extend_to_boundaries() {
    let mut d = Document::new();
    let l = call(&mut d, "addLine", json!({"start": [0, 0], "end": [100, 0]}));
    let w = call(
        &mut d,
        "addLine",
        json!({"start": [40, -10], "end": [40, 10]}),
    );
    let c = call(
        &mut d,
        "addCircle",
        json!({"center": [70, 0], "radius": 10}),
    );
    let r = call(
        &mut d,
        "trimTo",
        json!({"id": id(&l), "boundary": [id(&w), id(&c)], "keep": [50, 0]}),
    );
    assert_eq!(r["id"], l["id"]);
    assert!(close(&r["start"], 40.0, 0.0) && close(&r["end"], 60.0, 0.0));
    let s = call(
        &mut d,
        "addLine",
        json!({"start": [0, 30], "end": [10, 30]}),
    );
    let wall = call(
        &mut d,
        "addLine",
        json!({"start": [80, 0], "end": [80, 50]}),
    );
    let r = call(
        &mut d,
        "extendTo",
        json!({"id": id(&s), "boundary": id(&wall)}),
    );
    assert!(close(&r["end"], 80.0, 30.0));
    assert!(call_err(
        &mut d,
        "extendTo",
        json!({"id": id(&s), "boundary": id(&wall), "end": "start"})
    )
    .contains("not reachable"));
    // Trimming the circle with the wall line through it
    let cut = call(
        &mut d,
        "addLine",
        json!({"start": [70, -20], "end": [70, 20]}),
    );
    let r = call(
        &mut d,
        "trimTo",
        json!({"id": id(&c), "boundary": id(&cut), "keep": [80, 0]}),
    );
    assert_eq!(r["type"], "arc");
    assert!(close(&r["start"], 70.0, -10.0) && close(&r["end"], 70.0, 10.0));
}

#[test]
fn intersections_and_tangents() {
    let mut d = Document::new();
    let a = call(&mut d, "addLine", json!({"start": [0, 0], "end": [10, 10]}));
    let p = call(
        &mut d,
        "lineLineIntersection",
        json!({"l1": id(&a), "l2": [[0, 10], [10, 0]]}),
    );
    assert!(close(&p, 5.0, 5.0));
    let n = call(
        &mut d,
        "lineLineIntersection",
        json!({"l1": [[0, 0], [1, 0]], "l2": [[0, 1], [1, 1]]}),
    );
    assert!(n.is_null());
    let n = call(
        &mut d,
        "lineLineIntersection",
        json!({"l1": [[0, 0], [1, 0]], "l2": [[5, -1], [5, 1]], "segments": true}),
    );
    assert!(n.is_null());
    let t = call(
        &mut d,
        "tangentLines",
        json!({"c1": [0, 0], "r1": 10, "c2": [50, 0], "r2": 5, "kind": "outer"}),
    );
    assert_eq!(t.as_array().unwrap().len(), 2);
    let t = call(
        &mut d,
        "tangentLines",
        json!({"c1": [0, 0], "r1": 10, "c2": [12, 0], "r2": 5, "kind": "inner"}),
    );
    assert_eq!(t.as_array().unwrap().len(), 0);
    let t = call(
        &mut d,
        "tangentFromPoint",
        json!({"point": [20, 0], "center": [0, 0], "radius": 10}),
    );
    assert_eq!(t.as_array().unwrap().len(), 2);
}

#[test]
fn arrays() {
    let mut d = Document::new();
    let c = call(&mut d, "addCircle", json!({"center": [50, 0], "radius": 4}));
    let r = call(
        &mut d,
        "array",
        json!({"target": [id(&c)], "polar": {"center": [0, 0], "count": 6}}),
    );
    assert_eq!(r.as_array().unwrap().len(), 5);
    assert!(close(
        &r[0]["center"],
        25.0,
        50.0 * (60f64).to_radians().sin()
    ));
    let l = call(&mut d, "addLine", json!({"start": [0, 0], "end": [1, 0]}));
    let r = call(
        &mut d,
        "array",
        json!({"target": id(&l), "rect": {"rows": 2, "cols": 3, "dx": 10, "dy": 5}}),
    );
    assert_eq!(r.as_array().unwrap().len(), 5);
    assert!(call_err(&mut d, "array", json!({"target": id(&l)})).contains("exactly one"));
}

#[test]
fn clear_all_resets_blocks_and_linetypes_and_undo_restores() {
    let mut d = Document::new();
    call(
        &mut d,
        "addLinetype",
        json!({"name": "MY", "pattern": [1, 1]}),
    );
    call(
        &mut d,
        "defineBlock",
        json!({"name": "B", "shapes": [{"type": "line", "start": [0, 0], "end": [1, 0]}]}),
    );
    call(&mut d, "addLine", json!({"start": [0, 0], "end": [1, 0]}));
    call(&mut d, "clear", json!({}));
    assert!(d.blocks.contains_key("B") && d.linetypes.contains_key("MY"));
    call(&mut d, "clear", json!({"all": true}));
    assert!(d.blocks.is_empty());
    assert!(!d.linetypes.contains_key("MY") && d.linetypes.contains_key("Dashed"));
    assert!(d.undo());
    assert!(d.blocks.contains_key("B"));
}

#[test]
fn add_text_alignment_and_rotation() {
    let mut d = Document::new();
    let t = call(
        &mut d,
        "addText",
        json!({"text": "AB", "at": [100, 50], "height": 10, "align": "center", "valign": "middle", "rotation": 0}),
    );
    let w = t["width"].as_f64().unwrap();
    assert!(close(&t["position"], 100.0 - w / 2.0, 45.0));
    let t = call(
        &mut d,
        "addText",
        json!({"text": "AB", "at": [0, 0], "height": 10, "align": "right", "rotation": 90}),
    );
    assert!(close(&t["position"], 0.0, -w));
    let e = d.entities.last().unwrap();
    match &e.shape {
        Shape::Text { rotation, .. } => {
            assert!((rotation - std::f64::consts::FRAC_PI_2).abs() < 1e-9)
        }
        _ => panic!(),
    }
    assert!(call_err(
        &mut d,
        "addText",
        json!({"text": "x", "at": [0, 0], "align": "diagonal"})
    )
    .contains("align"));
}

#[test]
fn measure_emits_text_entity_and_filled_arrows() {
    let mut d = Document::new();
    let r = call(
        &mut d,
        "measure",
        json!({"from": [0, 0], "to": [80, 0], "offset": 10, "text_height": 3.5, "label": "<> mm", "layer": "DIM"}),
    );
    assert_eq!(r["label"], "80 mm");
    assert_eq!(r["value"], 80.0);
    let text_id = r["text"].as_str().unwrap();
    let te = call(&mut d, "entity", json!({"id": text_id}));
    assert_eq!(te["type"], "text");
    assert_eq!(te["text"], "80 mm");
    assert!(!d
        .entities
        .iter()
        .any(|e| matches!(e.shape, Shape::CurvePath { .. })));
    assert_eq!(
        d.entities
            .iter()
            .filter(|e| matches!(e.shape, Shape::SolidFill { .. }))
            .count(),
        2
    );
    let r = call(
        &mut d,
        "measure",
        json!({"from": [0, 0], "to": [30, 40], "dir": "v", "decimals": 2}),
    );
    assert_eq!(r["label"], "40.00");
}

#[test]
fn radius_diameter_angle_dims() {
    let mut d = Document::new();
    let c = call(&mut d, "addCircle", json!({"center": [0, 0], "radius": 25}));
    let r = call(&mut d, "dimRadius", json!({"id": id(&c), "text_height": 3}));
    assert_eq!(r["label"], "R25");
    let r = call(
        &mut d,
        "dimDiameter",
        json!({"center": [0, 0], "radius": 25, "angle": 30, "text_height": 3}),
    );
    assert_eq!(r["label"], "Ø50");
    let a = call(&mut d, "addLine", json!({"start": [0, 0], "end": [50, 0]}));
    let b = call(&mut d, "addLine", json!({"start": [0, 0], "end": [0, 50]}));
    let r = call(
        &mut d,
        "dimAngle",
        json!({"l1": id(&a), "l2": id(&b), "radius": 20, "text_height": 3}),
    );
    assert_eq!(r["label"], "90°");
    assert!(call_err(&mut d, "dimRadius", json!({"id": id(&a)})).contains("not a circle"));
}

fn hatch_lines(d: &Document) -> Vec<kurbo::Line> {
    d.entities
        .iter()
        .filter_map(|e| match e.shape {
            Shape::Line(l) => Some(l),
            _ => None,
        })
        .collect()
}

#[test]
fn hatch_with_hole_keeps_all_scanlines() {
    let mut d = Document::new();
    let r = call(
        &mut d,
        "addHatch",
        json!({"boundary": [[0, 0], [10, 0], [10, 10], [0, 10]],
               "holes": [[[3, 3], [7, 3], [7, 7], [3, 7]]],
               "angle": 0, "spacing": 1}),
    );
    // y = 1,2,8,9 -> one span; y = 3..6 -> two spans each; y = 7 lies
    // exactly on the hole's top edge and (half-open rule) stays one span
    // drawn along that edge, never through the hole's interior.
    assert_eq!(r["lines"], 13);
    for l in hatch_lines(&d) {
        let m = l.p0.midpoint(l.p1);
        assert!(
            !(m.x > 3.0 && m.x < 7.0 && m.y > 3.0 && m.y < 7.0),
            "line inside hole: {l:?}"
        );
    }
}

#[test]
fn hatch_through_touching_vertex_is_not_dropped() {
    // Notched square: the scanline y=5 touches the notch tip (5,5).
    let mut d = Document::new();
    call(
        &mut d,
        "addHatch",
        json!({"boundary": [[0, 0], [10, 0], [10, 10], [5, 5], [0, 10]], "angle": 0, "spacing": 5}),
    );
    let total: f64 = hatch_lines(&d).iter().map(|l| (l.p1 - l.p0).hypot()).sum();
    assert!((total - 10.0).abs() < 1e-9, "covered length {total}");
}

#[test]
fn hatch_circle_hole_and_cross_pattern() {
    let mut d = Document::new();
    let h = call(
        &mut d,
        "addCircle",
        json!({"center": [50, 50], "radius": 20}),
    );
    let r = call(
        &mut d,
        "addHatch",
        json!({"boundary": [[0, 0], [100, 0], [100, 100], [0, 100]], "holes": [id(&h)], "pattern": "cross", "spacing": 10}),
    );
    assert!(r["lines"].as_u64().unwrap() > 20);
    for l in hatch_lines(&d) {
        let m = l.p0.midpoint(l.p1);
        assert!((m - kurbo::Point::new(50.0, 50.0)).hypot() > 19.0 || (l.p1 - l.p0).hypot() < 1e-9);
    }
}

#[test]
fn add_fill_keeps_arc_holes_abstract() {
    let mut d = Document::new();
    let f = call(
        &mut d,
        "addFill",
        json!({"boundary": [[0, 0], [100, 0], [100, 60], [0, 60]], "holes": [{"center": [30, 30], "radius": 8}], "color": 8}),
    );
    assert_eq!(f["type"], "solid_fill");
    let e = d.entities.last().unwrap();
    let Shape::SolidFill { holes, .. } = &e.shape else {
        panic!()
    };
    assert!(matches!(holes[0][0], FillEdge::ArcTo { .. }));
    assert!(
        call_err(&mut d, "addFill", json!({"boundary": [[0, 0], [1, 0]]})).contains("3 points")
    );
    let s = call(
        &mut d,
        "addHatch",
        json!({"boundary": [[0, 0], [10, 0], [0, 10]], "pattern": "SOLID"}),
    );
    assert_eq!(s["type"], "solid_fill");
}

#[test]
fn spline_and_bulge_polyline() {
    let mut d = Document::new();
    let s = call(
        &mut d,
        "addSpline",
        json!({"points": [[0, 0], [10, 10], [20, 0], [30, 10]], "fit": true}),
    );
    assert_eq!(s["type"], "spline");
    let s2 = call(
        &mut d,
        "addSpline",
        json!({"points": [[0, 0], [10, 10], [20, 0]]}),
    );
    assert_eq!(s2["points"].as_array().unwrap().len(), 3);
    let p = call(
        &mut d,
        "addPolyline",
        json!({"points": [[0, 0, 1], [10, 0], [10, 10]], "closed": true}),
    );
    assert_eq!(p["type"], "lwpolyline");
    let p = call(&mut d, "addPolyline", json!({"points": [[0, 0], [10, 0]]}));
    assert_eq!(p["type"], "polyline");
    assert!(call_err(&mut d, "addSpline", json!({"points": [[0, 0]]})).contains("at least 2"));
}

#[test]
fn region_clip_ops() {
    let mut d = Document::new();
    let sq = |x: f64, y: f64, s: f64| json!([[x, y], [x + s, y], [x + s, y + s], [x, y + s]]);
    let r = call(
        &mut d,
        "regionClip",
        json!({"subject": sq(0., 0., 10.), "clip": sq(5., 5., 10.), "op": "intersect"}),
    );
    assert!((r[0]["area"].as_f64().unwrap() - 25.0).abs() < 1e-9);
    let c = call(&mut d, "addCircle", json!({"center": [5, 5], "radius": 2}));
    let r = call(
        &mut d,
        "regionClip",
        json!({"subject": [sq(0., 0., 10.)], "clip": id(&c), "op": "subtract"}),
    );
    assert_eq!(r[0]["holes"].as_array().unwrap().len(), 1);
    let a = r[0]["area"].as_f64().unwrap();
    assert!(
        (a - (100.0 - std::f64::consts::PI * 4.0)).abs() < 0.05,
        "{a}"
    );
}

#[test]
fn define_block_with_text_and_scaled_place() {
    let mut d = Document::new();
    call(
        &mut d,
        "defineBlock",
        json!({"name": "TAG", "shapes": [
            {"type": "circle", "center": [0, 0], "radius": 5},
            {"type": "text", "text": "A1", "at": [0, 0], "height": 3, "align": "center", "valign": "middle"},
            {"type": "polyline", "points": [[0, 0, 0.5], [5, 0]]}
        ]}),
    );
    assert!(matches!(d.blocks["TAG"].shapes[1].0, Shape::Text { .. }));
    assert!(matches!(
        d.blocks["TAG"].shapes[2].0,
        Shape::LwPolyline { .. }
    ));
    call(
        &mut d,
        "place",
        json!({"block": "TAG", "at": [10, 10], "scale": [2, 3]}),
    );
    match d.entities.last().unwrap().shape {
        Shape::BlockInsert {
            x_scale, y_scale, ..
        } => assert!(x_scale == 2.0 && y_scale == 3.0),
        _ => panic!(),
    }
    assert!(
        call_err(&mut d, "place", json!({"block": "NOPE", "at": [0, 0]})).contains("not defined")
    );
}

#[test]
fn methods_list_has_new_calls() {
    let mut d = Document::new();
    let m = call(&mut d, "methods", json!({}));
    let names: Vec<&str> = m
        .as_array()
        .unwrap()
        .iter()
        .map(|x| x["name"].as_str().unwrap())
        .collect();
    for n in [
        "fillet",
        "chamfer",
        "trimTo",
        "extendTo",
        "array",
        "lineLineIntersection",
        "tangentLines",
        "tangentFromPoint",
        "addFill",
        "addSpline",
        "regionClip",
        "dimRadius",
        "dimDiameter",
        "dimAngle",
    ] {
        assert!(names.contains(&n), "{n} missing");
    }
    // Every listed method is actually dispatchable (no "unknown method").
    for n in names {
        if let Err(e) = cad_call(&mut d, n, "{}") {
            assert!(!e.starts_with("unknown method"), "{n}: {e}");
        }
    }
}

#[test]
fn every_method_has_one_row_and_a_description() {
    let rows: Vec<_> = super::TABLES.iter().copied().flatten().collect();
    let mut names = std::collections::HashSet::new();
    for m in &rows {
        assert!(names.insert(m.name), "{} is listed twice", m.name);
        assert!(!m.desc.is_empty(), "{} has no description", m.name);
        assert!(m.args.starts_with('{'), "{}: args is an object", m.name);
    }
    let listed = call(&mut Document::new(), "methods", json!({}));
    assert_eq!(listed.as_array().unwrap().len(), rows.len());
    let e = call_err(&mut Document::new(), "noSuchMethod", json!({}));
    assert_eq!(e, "unknown method: noSuchMethod");
}

/// The typed API calls methods by name; a name the core does not know
/// would only fail when a script first uses it.
#[test]
fn the_typed_api_calls_only_methods_that_exist() {
    let path = concat!(env!("CARGO_MANIFEST_DIR"), "/../../web/src/cad-api.ts");
    let api = std::fs::read_to_string(path).expect("web/src/cad-api.ts");
    // Answered by the browser shell, which has the camera.
    let viewport = ["setLayerVisible", "fitView", "zoomTo", "getView"];
    let called: Vec<&str> = api
        .split("call(\"")
        .skip(1)
        .filter_map(|rest| rest.split('"').next())
        .filter(|name| !viewport.contains(name))
        .collect();
    assert!(called.len() > 80, "found only {} calls", called.len());
    for name in called {
        assert!(
            super::BY_NAME.contains_key(name),
            "cad-api.ts calls {name}, which cad_call does not have"
        );
    }
}

#[test]
fn colors_out_of_range_are_errors() {
    let mut d = Document::new();
    for color in [
        json!(300),
        json!(256),
        json!(-1),
        json!(1.5),
        json!([0, 300, 0]),
        json!([0, 0, -5]),
        json!([0.5, 0, 0]),
    ] {
        // One call with its own arguments, one with the shared style, one
        // with neither.
        for (method, args) in [
            ("addLayer", json!({"name": "L", "color": color})),
            (
                "addLine",
                json!({"start": [0, 0], "end": [1, 0], "color": color}),
            ),
            (
                "defineBlock",
                json!({"name": "B", "shapes": [
                    {"type": "circle", "center": [0, 0], "radius": 1, "color": color}]}),
            ),
        ] {
            let e = call_err(&mut d, method, args);
            assert!(
                e.contains("must be a whole number from 0 to 255"),
                "{method} {color}: {e}"
            );
        }
    }
    assert!(d.entities.is_empty() && d.layers.is_empty() && d.blocks.is_empty());

    let e = call(
        &mut d,
        "addLine",
        json!({"start": [0, 0], "end": [1, 0], "color": [0, 255, 7]}),
    );
    assert_eq!(e["color"], json!([0, 255, 7]));
    let e = call(
        &mut d,
        "addLine",
        json!({"start": [0, 0], "end": [1, 0], "color": 255}),
    );
    assert_eq!(e["color"], json!([255, 255, 255]));
}

#[test]
fn line_circle_and_arc_take_every_style_field() {
    let mut d = Document::new();
    let style = json!({"layer": "S", "color": 1, "linetype": "Dashed", "lineweight": 0.5,
        "transparency": 100, "attrs": {"k": "v"}});
    for (method, mut args) in [
        ("addLine", json!({"start": [0, 0], "end": [1, 0]})),
        ("addCircle", json!({"center": [0, 0], "radius": 1})),
        ("addArc", json!({"center": [0, 0], "radius": 1, "to": 90})),
    ] {
        let fields = args.as_object_mut().unwrap();
        fields.extend(style.as_object().unwrap().clone());
        call(&mut d, method, args);
        let e = d.entities.last().unwrap();
        assert_eq!(e.layer, "S", "{method}");
        assert_eq!(e.color, Some(Color::rgb(255, 0, 0)), "{method}");
        assert_eq!(e.linetype.as_deref(), Some("Dashed"), "{method}");
        assert_eq!(e.lineweight, Some(0.5), "{method}");
        assert_eq!(e.transparency, 100, "{method}");
        assert_eq!(e.attrs.len(), 1, "{method}");
    }
    assert!(d.layers.iter().any(|l| l.name == "S"));
}

/// 2^32 + 1 must not wrap around to feature 1.
#[test]
fn a_feature_id_too_large_names_no_feature() {
    let mut d = Document::new();
    let p = call(
        &mut d,
        "extrude",
        json!({"profile": {"min": [0, 0], "max": [10, 10]}, "distance": 5}),
    );
    for feature in [7u64, (1 << 32) + 1] {
        let e = call_err(
            &mut d,
            "fillet3d",
            json!({"target": id(&p), "radius": 1, "edges": {"cap": "end", "feature": feature}}),
        );
        assert!(e.contains(&format!("no feature {feature}")), "{e}");
    }
}

/// This used to panic in the number formatter.
#[test]
fn absurd_decimals_are_an_error() {
    let mut d = Document::new();
    for (method, mut args) in [
        ("measure", json!({"from": [0, 0], "to": [1, 0]})),
        ("dimRadius", json!({"center": [0, 0], "radius": 1})),
        (
            "dimAngle",
            json!({"center": [0, 0], "p1": [1, 0], "p2": [0, 1]}),
        ),
    ] {
        args["decimals"] = json!(70_000);
        assert!(call_err(&mut d, method, args).contains("decimals"));
    }
    assert!(d.entities.is_empty());
}

#[test]
fn dwg_roundtrip_of_new_entities() {
    let mut d = Document::new();
    let a = call(
        &mut d,
        "addLine",
        json!({"start": [0, 0], "end": [100, 0], "layer": "OUT"}),
    );
    let b = call(
        &mut d,
        "addLine",
        json!({"start": [0, 0], "end": [0, 60], "layer": "OUT"}),
    );
    call(
        &mut d,
        "fillet",
        json!({"a": id(&a), "b": id(&b), "radius": 10}),
    );
    call(
        &mut d,
        "measure",
        json!({"from": [0, 0], "to": [100, 0], "offset": -15, "text_height": 3.5, "layer": "DIM"}),
    );
    call(
        &mut d,
        "addFill",
        json!({"boundary": [[200, 0], [300, 0], [300, 60], [200, 60]], "holes": [{"center": [250, 30], "radius": 15}], "layer": "FILL"}),
    );
    call(
        &mut d,
        "addPolyline",
        json!({"points": [[0, 100, 0.5], [50, 100], [50, 150]], "layer": "OUT"}),
    );
    let bytes = crate::dwg::export_dwg_bytes(&d).expect("export");
    let back = crate::dwg::load_dwg_bytes(&bytes).expect("reload");
    let count = |f: &dyn Fn(&Shape) -> bool| back.entities.iter().filter(|e| f(&e.shape)).count();
    assert_eq!(
        count(&|s| matches!(s, Shape::Arc { radius, .. } if (*radius - 10.0).abs() < 1e-9)),
        1
    );
    let texts: Vec<String> = back
        .entities
        .iter()
        .filter_map(|e| match &e.shape {
            Shape::Text { text, .. } => Some(text.clone()),
            _ => None,
        })
        .collect();
    assert_eq!(texts, vec!["100".to_string()]);
    // 2 arrowheads (SOLID) + the filled region with its hole
    assert!(count(&|s| matches!(s, Shape::SolidFill { holes, .. } if holes.is_empty())) >= 2);
    assert_eq!(
        count(&|s| matches!(s, Shape::SolidFill { holes, .. } if holes.len() == 1)),
        1
    );
    assert_eq!(count(&|s| matches!(s, Shape::LwPolyline { .. })), 1);
}

#[test]
fn points_along_a_drawn_curve() {
    let mut d = Document::new();
    let line = call(&mut d, "addLine", json!({"start": [0, 0], "end": [30, 40]}));
    let r = call(&mut d, "pointsAlong", json!({"id": line, "at": [0, 25]}));
    assert_eq!(r["length"], 50.0);
    assert_eq!(r["closed"], false);
    assert_eq!(r["points"], json!([[0.0, 0.0], [15.0, 20.0]]));
    assert_eq!(r["directions"], json!([[0.6, 0.8], [0.6, 0.8]]));
    let r = call(&mut d, "pointsAlong", json!({"id": line["id"], "count": 3}));
    assert_eq!(r["at"], json!([0.0, 25.0, 50.0]));
    assert!(call(&mut d, "pointsAlong", json!({"id": line}))["points"] == json!([]));

    let text = call(&mut d, "addText", json!({"text": "A", "at": [0, 0]}));
    for (args, want) in [
        (json!({"id": text["id"]}), "not a curve"),
        (json!({"id": "e_99"}), "not found"),
        (json!({"id": line["id"], "at": [1], "count": 2}), "not both"),
        (json!({"id": line["id"], "count": 1}), "2 or more"),
    ] {
        let e = cad_call(&mut d, "pointsAlong", &args.to_string()).unwrap_err();
        assert!(e.contains(want), "{args}: {e}");
    }
}
