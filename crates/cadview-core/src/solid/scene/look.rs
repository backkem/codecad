//! How a render is drawn: the `background`, `edges`, `occlusion`, `ground`
//! and `exposure` render options, and switches.

use serde_json::Value;

use crate::scene3d::{Background, Ground, Material, Occlusion, Scene3d, VIEWER_BACKGROUND};

use super::materials::material;
use super::textures::Textures;
use super::values::rgb;

/// Set the scene's exposure, background, edges, occlusion and ground from
/// the options.
pub(super) fn apply_look(
    scene: &mut Scene3d,
    o: &Value,
    tex: &mut Textures<'_>,
) -> Result<(), String> {
    match o.get("exposure") {
        None | Some(Value::Null) => {}
        Some(v) => {
            scene.exposure = v
                .as_f64()
                .filter(|e| e.is_finite() && e.abs() <= 20.0)
                .ok_or("exposure is a number of stops from -20 to 20")?
        }
    }
    match o.get("background") {
        None | Some(Value::Null) => {}
        Some(Value::String(s)) if s == "viewer" => {
            scene.background = Background::Solid(VIEWER_BACKGROUND)
        }
        Some(Value::String(s)) if s == "light" => scene.background = Background::default(),
        Some(v) => scene.background = Background::Solid(rgb(v, "background")?),
    }
    if o.get("edges").and_then(Value::as_bool) == Some(false) {
        scene.edges = None;
    }
    if let Some(v) = o.get("occlusion").filter(|v| !v.is_null()) {
        scene.occlusion = occlusion(v)?;
    }
    scene.ground = ground(o, tex)?;
    Ok(())
}

fn occlusion(v: &Value) -> Result<Option<Occlusion>, String> {
    let strength = match v {
        Value::Bool(true) => return Ok(Some(Occlusion::default())),
        Value::Bool(false) => return Ok(None),
        v => v
            .as_f64()
            .filter(|s| (0.0..=1.0).contains(s))
            .ok_or("occlusion is true, false or a strength from 0 to 1")?,
    };
    Ok(Some(Occlusion {
        strength,
        ..Occlusion::default()
    }))
}

/// The `ground` option: none unless asked for.
fn ground(o: &Value, tex: &mut Textures<'_>) -> Result<Option<Ground>, String> {
    let g = match o.get("ground") {
        None | Some(Value::Null) | Some(Value::Bool(false)) => return Ok(None),
        Some(Value::Bool(true)) => return Ok(Some(Ground::default())),
        Some(g @ Value::Object(_)) => g,
        Some(_) => return Err("ground is true, false or {height?, color?, material?}".into()),
    };
    let color = match g.get("color") {
        None | Some(Value::Null) => None,
        Some(c) => Some(rgb(c, "ground color")?),
    };
    // A material, like a part's, over the ground's colour.
    let [r, gr, b] = color.unwrap_or([255; 3]);
    let base = Material::from_srgb8(r, gr, b);
    let material = match g.get("material") {
        None | Some(Value::Null) => None,
        Some(m) => Some(material(m, base, "ground.material", tex)?),
    };
    Ok(Some(Ground {
        height: g.get("height").and_then(Value::as_f64),
        color,
        material,
    }))
}

/// The option `key`, true unless it says false; `error` for anything else.
pub(super) fn switch(o: &Value, key: &str, error: &str) -> Result<bool, String> {
    match o.get(key) {
        None | Some(Value::Null) => Ok(true),
        Some(Value::Bool(b)) => Ok(*b),
        Some(_) => Err(error.into()),
    }
}
