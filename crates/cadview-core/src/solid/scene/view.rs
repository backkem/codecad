//! Where a render looks from and what it cuts away: the `view`, `camera`,
//! `projection`, `fit`, `clip` and `explode` render options.

use serde_json::Value;

use crate::scene3d::{
    Camera3d, ClipMode, ClipPlane, NamedView, Projection, Scene3d, DEFAULT_FOV_Y_DEG,
    MAX_CLIP_PLANES,
};
use crate::solid::types::Vec3;

use super::values::{num, p3, v3};

/// The camera, and whether the options place it (`camera`) rather than name
/// a view.
pub(super) fn camera_or_view(o: &Value) -> Result<(Camera3d, bool), String> {
    // A placed camera looks through a lens: perspective unless asked.
    let placed = o.get("camera").is_some_and(|c| !c.is_null());
    let projection = match o.get("projection").and_then(Value::as_str) {
        None if placed => Projection::Perspective,
        None | Some("orthographic") => Projection::Orthographic,
        Some("perspective") => Projection::Perspective,
        Some(other) => {
            return Err(format!(
                "projection is \"orthographic\" or \"perspective\", got '{other}'"
            ))
        }
    };
    Ok(match camera_option(o, projection)? {
        Some(camera) => (camera, true),
        None => (Camera3d::new(view_of(o)?, projection), false),
    })
}

fn view_of(o: &Value) -> Result<NamedView, String> {
    match o.get("view").and_then(Value::as_str) {
        None => Ok(NamedView::Isometric),
        // "iso" is the south-east isometric; the other three corners are
        // "iso-sw", "iso-ne" and "iso-nw".
        Some("iso" | "iso-se") => Ok(NamedView::Isometric),
        Some(s) => s.parse::<NamedView>(),
    }
}

/// The `camera` render option: `{eye, target, fov?, height?, up?}` in world
/// mm. Perspective by default, with `fov` the vertical field of view in
/// degrees (default 30); `height` (mm, the view's height) makes it
/// orthographic, and so does `projection: "orthographic"` (then the height
/// is what `fov` frames at the target). `up` is the world direction shown
/// as up (default +Z). `None` without one.
fn camera_option(o: &Value, projection: Projection) -> Result<Option<Camera3d>, String> {
    let Some(c) = o.get("camera").filter(|c| !c.is_null()) else {
        return Ok(None);
    };
    if !c.is_object() {
        return Err("camera is {eye: [x, y, z], target: [x, y, z], fov?, height?, up?}".into());
    }
    let eye = p3(c.get("eye").unwrap_or(&Value::Null), "camera.eye")?;
    let target = p3(c.get("target").unwrap_or(&Value::Null), "camera.target")?;
    let fov = num(c, "fov", "camera", 1.0, 170.0)?.unwrap_or(DEFAULT_FOV_Y_DEG);
    let height = num(c, "height", "camera", 1e-6, 1e9)?;
    let up = match c.get("up") {
        None | Some(Value::Null) => Vec3::Z,
        Some(u) => v3(u, "camera.up")?,
    };
    if (eye - target).length() <= 0.0 {
        return Err("camera.eye and camera.target must differ".into());
    }
    let (projection, lens) = match (height, projection) {
        (Some(h), _) => (Projection::Orthographic, h),
        (None, Projection::Orthographic) => (
            Projection::Orthographic,
            2.0 * (eye - target).length() * (0.5 * fov.to_radians()).tan(),
        ),
        (None, Projection::Perspective) => (Projection::Perspective, fov.to_radians()),
    };
    Camera3d::placed(eye, target, projection, lens, up)
        .map(Some)
        .ok_or_else(|| {
            "camera: eye and target must differ, and up must be a non-zero vector".into()
        })
}

/// The `fit` render option: fit the camera to the parts (true for a named
/// view by default, false for a placed `camera`).
pub(super) fn fit_option(o: &Value, placed: bool) -> Result<bool, String> {
    match o.get("fit") {
        None | Some(Value::Null) => Ok(!placed),
        Some(Value::Bool(b)) => Ok(*b),
        Some(_) => Err("fit is true or false".into()),
    }
}

pub(super) fn clip_planes(o: &Value) -> Result<Vec<ClipPlane>, String> {
    let one = |c: &Value| -> Result<ClipPlane, String> {
        let point = p3(c.get("point").unwrap_or(&Value::Null), "clip point")?;
        let normal = v3(c.get("normal").unwrap_or(&Value::Null), "clip normal")?;
        normal
            .normalized()
            .ok_or("clip normal must be a non-zero vector")?;
        Ok(ClipPlane { point, normal })
    };
    match o.get("clip") {
        None | Some(Value::Null) => Ok(Vec::new()),
        Some(Value::Array(a)) => {
            if a.len() > MAX_CLIP_PLANES {
                return Err(format!("at most {} clip planes", MAX_CLIP_PLANES));
            }
            a.iter().map(one).collect()
        }
        Some(c) => Ok(vec![one(c)?]),
    }
}

pub(super) fn clip_mode(o: &Value) -> Result<ClipMode, String> {
    match o.get("clipMode").and_then(Value::as_str) {
        None if o.get("clipMode").is_none_or(Value::is_null) => Ok(ClipMode::Any),
        Some("any") => Ok(ClipMode::Any),
        Some("all") => Ok(ClipMode::All),
        _ => Err(
            "clipMode is \"any\" (remove what is beyond any plane) or \"all\" (beyond every plane)"
                .into(),
        ),
    }
}

/// Move the scene's items apart as the `explode` option says.
pub(super) fn explode(scene: &mut Scene3d, o: &Value) -> Result<(), String> {
    let (factor, axes) = match o.get("explode") {
        None | Some(Value::Null) => return Ok(()),
        Some(Value::Number(n)) => (n.as_f64().unwrap_or(0.0), "xyz"),
        Some(Value::Object(m)) => (
            m.get("factor").and_then(Value::as_f64).unwrap_or(0.5),
            m.get("axes").and_then(Value::as_str).unwrap_or("xyz"),
        ),
        Some(_) => return Err("explode is a factor or {factor, axes: \"xyz\"}".into()),
    };
    if !(factor.is_finite() && factor >= 0.0) {
        return Err("explode factor must be a number >= 0".into());
    }
    if axes.is_empty() || !axes.chars().all(|c| "xyz".contains(c)) {
        return Err("explode axes is a string of x, y and z".into());
    }
    scene.explode(
        factor,
        [axes.contains('x'), axes.contains('y'), axes.contains('z')],
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use crate::solid::types::Point3;

    use super::*;

    #[test]
    fn camera_and_fit_options() {
        // A camera 3 m away at eye height, looking level along +y.
        let o = json!({"camera": {"eye": [100, -3000, 1600], "target": [100, 0, 1600], "fov": 40}});
        let c = camera_option(&o, Projection::Perspective).unwrap().unwrap();
        assert!((c.eye() - Point3::new(100.0, -3000.0, 1600.0)).length() < 1e-9);
        assert!((c.target - Point3::new(100.0, 0.0, 1600.0)).length() < 1e-12);
        assert!((c.fov_y.to_degrees() - 40.0).abs() < 1e-12);
        assert!(c.pitch.abs() < 1e-12);
        // Straight down.
        let o = json!({"camera": {"eye": [0, 0, 10], "target": [0, 0, 0]}});
        let c = camera_option(&o, Projection::Perspective).unwrap().unwrap();
        assert!((c.eye() - Point3::new(0.0, 0.0, 10.0)).length() < 1e-9);
        assert!(camera_option(&json!({}), Projection::Perspective)
            .unwrap()
            .is_none());
        // A height makes it orthographic, that many mm high.
        let o = json!({"camera": {"eye": [0, -2000, 0], "target": [0, 0, 0], "height": 800}});
        let c = camera_option(&o, Projection::Perspective).unwrap().unwrap();
        assert_eq!(c.projection, Projection::Orthographic);
        assert!((2.0 * c.half_height() - 800.0).abs() < 1e-9);
        // Up +X: +X shows as up on screen.
        let o = json!({"camera": {"eye": [0, -2000, 0], "target": [0, 0, 0], "up": [1, 0, 0]}});
        let c = camera_option(&o, Projection::Perspective).unwrap().unwrap();
        assert!((c.up() - Vec3::X).length() < 1e-12, "{:?}", c.up());
        // Fitting: named views fit, placed cameras do not, unless asked.
        assert!(fit_option(&json!({}), false).unwrap());
        assert!(!fit_option(&json!({}), true).unwrap());
        assert!(fit_option(&json!({"fit": true}), true).unwrap());
        assert!(fit_option(&json!({"fit": 1}), true).is_err());
        for bad in [
            json!({"camera": {"eye": [0, 0, 0], "target": [0, 0, 0]}}),
            json!({"camera": {"eye": [0, 0, 1]}}),
            json!({"camera": {"eye": [0, 0, 1], "target": [0, 0, 0], "fov": 180}}),
            json!({"camera": {"eye": [0, 0, 1], "target": [0, 0, 0], "up": [0, 0, 0]}}),
            json!({"camera": {"eye": [0, 0, 1], "target": [0, 0, 0], "height": -3}}),
            json!({"camera": 3}),
        ] {
            assert!(
                camera_option(&bad, Projection::Perspective).is_err(),
                "{bad}"
            );
        }
    }
}
