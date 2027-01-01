//! The `cad_call` methods that change what a session shows, not its
//! document: fitView, zoomTo, getView, setLayerVisible.

use crate::session::DocumentSession;
use cadview_core::render::{Camera, CameraCmd};
use cadview_core::EntityId;
use serde_json::{json, Value};

/// Run `method` if it is a viewport command; `None` if it is not.
pub(crate) fn run(
    session: &mut DocumentSession,
    method: &str,
    args_json: &str,
) -> Option<Result<Value, String>> {
    let command = match method {
        "fitView" => fit_view,
        "zoomTo" => zoom_to,
        "getView" => get_view,
        "setLayerVisible" => set_layer_visible,
        _ => return None,
    };
    let args = serde_json::from_str(args_json).unwrap_or_default();
    Some(command(session, &args))
}

fn fit_view(session: &mut DocumentSession, _args: &Value) -> Result<Value, String> {
    session.camera_cmd = Some(CameraCmd::FitAll);
    session.render_dirty = true;
    Ok(json!({ "ok": true }))
}

fn zoom_to(session: &mut DocumentSession, args: &Value) -> Result<Value, String> {
    let (cmd, camera) = if let Some(bounds) = args.get("bounds") {
        let (Some(min), Some(max)) = (point(bounds.get("min")), point(bounds.get("max"))) else {
            return Err("invalid bounds: {min: [x, y], max: [x, y]} expected".into());
        };
        zoom_to_box(session, (min.0, min.1, max.0, max.1))
    } else if let Some(id) = args.get("id").and_then(Value::as_str) {
        let entity = id
            .strip_prefix("e_")
            .unwrap_or(id)
            .parse()
            .ok()
            .and_then(|n| session.doc.entity(EntityId(n)))
            .ok_or("entity not found")?;
        let (x0, y0, x1, y1) = entity.shape.bbox();
        let pad = ((x1 - x0).max(y1 - y0) * 0.5).max(10.0);
        zoom_to_box(session, (x0 - pad, y0 - pad, x1 + pad, y1 + pad))
    } else if let (Some(center), Some(zoom)) = (args.get("center"), args.get("zoom")) {
        let (x, y) = point(Some(center)).ok_or("invalid center: [x, y] expected")?;
        let zoom = zoom
            .as_f64()
            .filter(|z| *z > 0.0)
            .ok_or("invalid zoom: a number above 0 expected")?;
        let camera = Camera {
            center_x: x,
            center_y: y,
            zoom,
        };
        (CameraCmd::SetView(x, y, zoom), camera)
    } else {
        return Err("zoomTo needs {bounds}, {id}, or {center, zoom}".into());
    };
    session.camera_cmd = Some(cmd);
    session.render_dirty = true;
    Ok(view_json(&camera))
}

/// The command that shows a box, and the camera it leads to.
fn zoom_to_box(session: &DocumentSession, b: (f64, f64, f64, f64)) -> (CameraCmd, Camera) {
    let (w, h) = session.screen_size;
    (
        CameraCmd::FitBounds(b.0, b.1, b.2, b.3),
        Camera::fit(b, w as f64, h as f64),
    )
}

fn get_view(session: &mut DocumentSession, _args: &Value) -> Result<Value, String> {
    Ok(view_json(&session.camera))
}

fn set_layer_visible(session: &mut DocumentSession, args: &Value) -> Result<Value, String> {
    let name = args.get("name").and_then(Value::as_str).unwrap_or("");
    let visible = args.get("visible").and_then(Value::as_bool).unwrap_or(true);
    if visible {
        session.hidden_layers.retain(|n| n != name);
    } else if !session.hidden_layers.iter().any(|n| n == name) {
        session.hidden_layers.push(name.to_string());
    }
    session.render_dirty = true;
    Ok(json!({ "ok": true }))
}

fn view_json(c: &Camera) -> Value {
    json!({ "center": [c.center_x, c.center_y], "zoom": c.zoom })
}

/// `[x, y]` as two numbers; extra elements are ignored.
fn point(v: Option<&Value>) -> Option<(f64, f64)> {
    let a = v?.as_array()?;
    Some((a.first()?.as_f64()?, a.get(1)?.as_f64()?))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn session() -> DocumentSession {
        let mut s = DocumentSession::new();
        s.call("addLine", r#"{"start":[0,0],"end":[100,0]}"#)
            .unwrap();
        s.render_dirty = false;
        s
    }

    fn zoom(s: &mut DocumentSession, args: Value) -> Result<Value, String> {
        run(s, "zoomTo", &args.to_string()).expect("a viewport command")
    }

    #[test]
    fn document_calls_are_not_viewport_commands() {
        assert!(run(&mut session(), "addLine", "{}").is_none());
    }

    #[test]
    fn zoom_to_bounds_id_and_centre() {
        let mut s = session();
        let v = zoom(&mut s, json!({"bounds": {"min": [0, 0], "max": [10, 20]}})).unwrap();
        assert_eq!(v["center"], json!([5.0, 10.0]));
        assert!(matches!(
            s.camera_cmd.take(),
            Some(CameraCmd::FitBounds(0.0, 0.0, 10.0, 20.0))
        ));
        assert!(s.render_dirty);
        let v = zoom(&mut s, json!({"id": "e_1"})).unwrap();
        assert_eq!(v["center"], json!([50.0, 0.0]));
        let v = zoom(&mut s, json!({"center": [3, 4], "zoom": 2})).unwrap();
        assert_eq!(v, json!({"center": [3.0, 4.0], "zoom": 2.0}));
    }

    #[test]
    fn bad_zoom_arguments_are_errors_and_change_nothing() {
        let mut s = session();
        for args in [
            json!({"bounds": {"min": [0], "max": [10, 20]}}),
            json!({"bounds": {"min": [0, 0], "max": []}}),
            json!({"bounds": {"min": [0, 0]}}),
            json!({"bounds": {"min": ["a", 0], "max": [1, 1]}}),
            json!({"center": [], "zoom": 1}),
            json!({"center": [1], "zoom": 1}),
            json!({"center": [1, 2], "zoom": 0}),
            json!({"id": "e_99"}),
            json!({"id": "nonsense"}),
            json!({}),
        ] {
            assert!(zoom(&mut s, args.clone()).is_err(), "{args}");
        }
        assert!(s.camera_cmd.is_none());
        assert!(!s.render_dirty);
    }

    #[test]
    fn layers_hide_and_show() {
        let mut s = session();
        for _ in 0..2 {
            run(&mut s, "setLayerVisible", r#"{"name":"W","visible":false}"#);
        }
        assert_eq!(s.hidden_layers, vec!["W"]);
        run(&mut s, "setLayerVisible", r#"{"name":"W","visible":true}"#);
        assert!(s.hidden_layers.is_empty());
    }
}
