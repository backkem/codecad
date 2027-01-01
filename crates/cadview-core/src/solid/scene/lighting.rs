//! What lights the presentation render: the `environment`, `portals` and
//! `lights` render options.

use serde_json::Value;

use crate::scene3d::{
    Environment, FrameLight, Light, LightFrame, LightShape, Portal, Sun, DEFAULT_BULB_RADIUS,
    MAX_LIGHTS, MAX_PORTALS, MIN_SUN_ANGLE_DEG,
};
use crate::solid::types::Vec3;

use super::values::{linear, num, p3, rgb, v3};

/// The `environment` render option: `"studio"`, `"sky"`, or `{preset?,
/// zenith?, horizon?, ground?, intensity?, sun?}` with sRGB colours and `sun`
/// false or `{direction, angle, irradiance, color, frame: "camera" |
/// "world"}`.
pub(super) fn environment(v: &Value) -> Result<Environment, String> {
    let preset = |name: &str| match name {
        "studio" => Ok(Environment::studio()),
        "sky" => Ok(Environment::sky()),
        "dusk" => Ok(Environment::dusk()),
        "night" => Ok(Environment::night()),
        other => Err(format!(
            "environment is \"studio\", \"sky\", \"dusk\", \"night\" or an object, got '{other}'"
        )),
    };
    let obj = match v {
        Value::String(s) => return preset(s),
        Value::Object(_) => v,
        _ => {
            return Err(
                "environment is \"studio\", \"sky\", \"dusk\", \"night\" or an object".into(),
            )
        }
    };
    let mut env = match obj.get("preset").and_then(Value::as_str) {
        None => Environment::studio(),
        Some(p) => preset(p)?,
    };
    for (key, field) in [
        ("zenith", &mut env.zenith),
        ("horizon", &mut env.horizon),
        ("ground", &mut env.ground),
    ] {
        if let Some(c) = obj.get(key).filter(|c| !c.is_null()) {
            *field = linear(rgb(c, &format!("environment.{key}"))?);
        }
    }
    if let Some(k) = num(obj, "intensity", "environment", 0.0, 1e6)? {
        env.intensity = k;
    }
    match obj.get("sweep") {
        None | Some(Value::Null) => {}
        Some(Value::Bool(b)) => env.sweep = *b,
        Some(_) => return Err("environment.sweep is true or false".into()),
    }
    if let Some(h) = num(obj, "haze", "environment", 0.0, 1e12)? {
        env.haze = h;
    }
    match obj.get("sun") {
        None | Some(Value::Null) => {}
        Some(Value::Bool(false)) => env.sun = None,
        Some(s @ Value::Object(_)) => {
            env.sun = Some(sun(s, env.sun)?);
        }
        Some(_) => {
            return Err(
                "environment.sun is false or {direction, angle, irradiance, color, frame}".into(),
            )
        }
    }
    Ok(env)
}

/// The `sun` of an environment object over `base`, the preset's sun.
fn sun(s: &Value, base: Option<Sun>) -> Result<Sun, String> {
    let mut sun = base.unwrap_or(Sun {
        direction: Vec3::new(-0.45, -0.45, 0.766),
        frame: LightFrame::World,
        angle_deg: 0.53,
        irradiance: 2.0,
        color: [1.0; 3],
    });
    if let Some(d) = s.get("direction").filter(|d| !d.is_null()) {
        sun.direction = v3(d, "environment.sun.direction")?
            .normalized()
            .ok_or("environment.sun.direction must be a non-zero vector")?;
        // A direction given without a frame is a world direction.
        sun.frame = LightFrame::World;
    }
    match s.get("frame").and_then(Value::as_str) {
        None => {}
        Some("camera") => sun.frame = LightFrame::Camera,
        Some("world") => sun.frame = LightFrame::World,
        Some(f) => {
            return Err(format!(
                "environment.sun.frame is \"camera\" or \"world\", got '{f}'"
            ))
        }
    }
    if let Some(a) = num(s, "angle", "environment.sun", MIN_SUN_ANGLE_DEG, 90.0)? {
        sun.angle_deg = a;
    }
    if let Some(e) = num(s, "irradiance", "environment.sun", 0.0, 1e6)? {
        sun.irradiance = e;
    }
    if let Some(c) = s.get("color").filter(|c| !c.is_null()) {
        sun.color = linear(rgb(c, "environment.sun.color")?);
    }
    Ok(sun)
}

/// The `portals` render option: up to [`MAX_PORTALS`]
/// rectangles `{origin, u, v}` (a corner and two perpendicular edges, mm)
/// through which the dome lights an interior.
pub(super) fn portals_option(o: &Value) -> Result<Vec<Portal>, String> {
    let shape = "portals is a list of {origin: [x, y, z], u: [x, y, z], v: [x, y, z]}";
    let list = match o.get("portals") {
        None | Some(Value::Null) => return Ok(Vec::new()),
        Some(Value::Array(a)) => a,
        Some(_) => return Err(shape.into()),
    };
    if list.len() > MAX_PORTALS {
        return Err(format!("at most {} portals", MAX_PORTALS));
    }
    list.iter()
        .map(|p| {
            if !p.is_object() {
                return Err(shape.to_string());
            }
            let origin = p3(p.get("origin").unwrap_or(&Value::Null), "portal origin")?;
            let u = v3(p.get("u").unwrap_or(&Value::Null), "portal u")?;
            let v = v3(p.get("v").unwrap_or(&Value::Null), "portal v")?;
            Portal::checked(origin, u, v)
        })
        .collect()
}

/// The `lights` render option: up to [`MAX_LIGHTS`] lights
/// `{kind: "point" | "spot" | "string", color?, power, radius?, ...}`, with
/// `position` (point, spot), `direction`, `angle`, `blend` (spot), and
/// `path`, `spacing`, `sag?`, `powerPerBulb` (string). Colours are sRGB,
/// powers lumens, lengths mm (see [`Light`]).
pub(super) fn lights_option(o: &Value) -> Result<Vec<Light>, String> {
    let list = match o.get("lights") {
        None | Some(Value::Null) => return Ok(Vec::new()),
        Some(Value::Array(a)) => a,
        Some(_) => return Err("lights is a list of {kind, ...}".into()),
    };
    if list.len() > MAX_LIGHTS {
        return Err(format!(
            "at most {MAX_LIGHTS} lights (a string counts as one)"
        ));
    }
    let out = list
        .iter()
        .enumerate()
        .map(|(i, l)| light(l, &format!("lights[{i}]")))
        .collect::<Result<Vec<_>, _>>()?;
    // The bulbs' limit, checked here so the script hears of it.
    let mut bulbs = 0;
    for (i, l) in out.iter().enumerate() {
        let f = FrameLight::of(l, bulbs).map_err(|e| format!("lights[{i}]: {e}"))?;
        bulbs += f.centers.len();
    }
    Ok(out)
}

/// One light of the `lights` option.
fn light(l: &Value, what: &str) -> Result<Light, String> {
    if !l.is_object() {
        return Err(format!("{what} is {{kind, ...}}"));
    }
    let kind = l.get("kind").and_then(Value::as_str).unwrap_or("point");
    let known: &[&str] = match kind {
        "point" => &["kind", "position", "color", "power", "radius"],
        "spot" => &[
            "kind",
            "position",
            "color",
            "power",
            "radius",
            "direction",
            "angle",
            "blend",
        ],
        "string" => &[
            "kind",
            "path",
            "spacing",
            "sag",
            "color",
            "powerPerBulb",
            "radius",
        ],
        other => {
            return Err(format!(
                "{what}.kind is \"point\", \"spot\" or \"string\", got '{other}'"
            ))
        }
    };
    if let Some(k) = l
        .as_object()
        .expect("checked")
        .keys()
        .find(|k| !known.contains(&k.as_str()))
    {
        let hint = if kind == "string" && k == "power" {
            " (a string's power is powerPerBulb)"
        } else {
            ""
        };
        return Err(format!(
            "{what}: unknown key '{k}' for a {kind} light{hint}"
        ));
    }
    let color = match l.get("color").filter(|c| !c.is_null()) {
        Some(c) => linear(rgb(c, &format!("{what}.color"))?),
        None => [1.0; 3],
    };
    let power_key = if kind == "string" {
        "powerPerBulb"
    } else {
        "power"
    };
    let power = num(l, power_key, what, 0.0, 1e9)?
        .ok_or_else(|| format!("{what}.{power_key} (lumens) is required"))?;
    let default_radius = if kind == "string" {
        DEFAULT_BULB_RADIUS
    } else {
        10.0
    };
    let radius = num(l, "radius", what, 0.0, 1e6)?.unwrap_or(default_radius);
    let position = || {
        p3(
            l.get("position").unwrap_or(&Value::Null),
            &format!("{what}.position"),
        )
    };
    let shape = match kind {
        "point" => LightShape::Point {
            position: position()?,
        },
        "spot" => {
            let direction = match l.get("direction").filter(|d| !d.is_null()) {
                Some(d) => v3(d, &format!("{what}.direction"))?,
                None => Vec3::new(0.0, 0.0, -1.0),
            };
            if direction.normalized().is_none() {
                return Err(format!("{what}.direction must be a non-zero vector"));
            }
            LightShape::Spot {
                position: position()?,
                direction,
                angle_deg: num(l, "angle", what, 0.1, 179.9)?.unwrap_or(60.0),
                blend: num(l, "blend", what, 0.0, 1.0)?.unwrap_or(0.15),
            }
        }
        _ => {
            let path = l
                .get("path")
                .and_then(Value::as_array)
                .filter(|a| a.len() >= 2)
                .ok_or_else(|| format!("{what}.path is a list of two or more [x, y, z]"))?
                .iter()
                .enumerate()
                .map(|(k, p)| p3(p, &format!("{what}.path[{k}]")))
                .collect::<Result<Vec<_>, _>>()?;
            LightShape::String {
                path,
                spacing: num(l, "spacing", what, 1e-3, 1e9)?
                    .ok_or_else(|| format!("{what}.spacing (mm) is required"))?,
                sag: num(l, "sag", what, -1e9, 1e9)?.unwrap_or(0.0),
            }
        }
    };
    Ok(Light {
        shape,
        color,
        power,
        radius,
    })
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn portal_options() {
        let p = portals_option(&json!({"portals": [
            {"origin": [0, 0, 900], "u": [1200, 0, 0], "v": [0, 0, 1200]}
        ]}))
        .unwrap();
        assert_eq!(p.len(), 1);
        assert!((p[0].area() - 1.44e6).abs() < 1e-6);
        for bad in [
            json!({"portals": {"origin": [0, 0, 0]}}),
            // Not a rectangle.
            json!({"portals": [{"origin": [0, 0, 0], "u": [1, 0, 0], "v": [1, 1, 0]}]}),
            json!({"portals": [{"origin": [0, 0, 0], "u": [0, 0, 0], "v": [0, 1, 0]}]}),
            json!({"portals": [{}, {}, {}, {}, {}]}),
        ] {
            assert!(portals_option(&bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn environment_option_presets_and_overrides() {
        assert_eq!(environment(&json!("sky")).unwrap(), Environment::sky());
        assert_eq!(
            environment(&json!("studio")).unwrap(),
            Environment::studio()
        );
        let e = environment(&json!({
            "preset": "sky", "intensity": 2, "zenith": "#000000",
            "sun": {"direction": [0, 0, 1], "angle": 5, "irradiance": 3}
        }))
        .unwrap();
        assert_eq!((e.intensity, e.zenith), (2.0, [0.0; 3]));
        let sun = e.sun.unwrap();
        assert_eq!(
            (sun.angle_deg, sun.irradiance, sun.frame),
            (5.0, 3.0, LightFrame::World)
        );
        assert_eq!(sun.direction, Vec3::Z);
        assert!(environment(&json!({"sun": false})).unwrap().sun.is_none());
        // The studio's floor sweeps into its dome; the sky's is endless.
        assert!(Environment::studio().sweep && !Environment::sky().sweep);
        assert!(
            !environment(&json!({"preset": "studio", "sweep": false}))
                .unwrap()
                .sweep
        );
        assert!(environment(&json!({"sweep": 1})).is_err());
        // Dusk and night are presets too, in lux.
        assert_eq!(environment(&json!("night")).unwrap(), Environment::night());
        assert_eq!(
            environment(&json!({"preset": "dusk", "intensity": 0.5}))
                .unwrap()
                .intensity,
            0.5
        );
        for bad in [
            json!("noon"),
            json!(3),
            json!({"sun": {"angle": 0}}),
            json!({"sun": {"direction": [0, 0, 0]}}),
            json!({"sun": {"frame": "eye"}}),
            json!({"intensity": -1}),
        ] {
            assert!(environment(&bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn lights_option_reads_points_spots_and_strings() {
        assert!(lights_option(&json!({})).unwrap().is_empty());
        let l = lights_option(&json!({"lights": [
            {"kind": "point", "position": [0, 0, 2000], "power": 400, "color": "#ffffff"},
            {"kind": "spot", "position": [0, 0, 3000], "power": 300, "angle": 40,
             "blend": 0.3, "direction": [0, 1, -1], "radius": 15},
            {"kind": "string", "path": [[0, 0, 2500], [4000, 0, 2500]], "spacing": 250,
             "sag": 150, "powerPerBulb": 8, "color": [255, 180, 110]}
        ]}))
        .unwrap();
        assert_eq!(l.len(), 3);
        assert_eq!(
            (l[0].power, l[0].radius, l[0].color),
            (400.0, 10.0, [1.0; 3])
        );
        match &l[1].shape {
            LightShape::Spot {
                angle_deg,
                blend,
                direction,
                ..
            } => assert_eq!((*angle_deg, *blend, direction.y), (40.0, 0.3, 1.0)),
            s => panic!("{s:?}"),
        }
        assert_eq!(l[1].radius, 15.0);
        match &l[2].shape {
            LightShape::String { path, spacing, sag } => {
                assert_eq!((path.len(), *spacing, *sag), (2, 250.0, 150.0))
            }
            s => panic!("{s:?}"),
        }
        assert_eq!((l[2].power, l[2].radius), (8.0, DEFAULT_BULB_RADIUS));
        // A spot points down unless told.
        let down = lights_option(&json!({"lights": [
            {"kind": "spot", "position": [0, 0, 1], "power": 1}
        ]}))
        .unwrap();
        assert!(matches!(down[0].shape, LightShape::Spot { direction, .. } if direction.z == -1.0));
        for bad in [
            json!({"lights": {}}),
            json!({"lights": [{"kind": "point", "position": [0, 0, 0]}]}),
            json!({"lights": [{"kind": "point", "power": 10}]}),
            json!({"lights": [{"kind": "lamp", "position": [0, 0, 0], "power": 1}]}),
            json!({"lights": [{"kind": "point", "position": [0, 0, 0], "power": -1}]}),
            json!({"lights": [{"kind": "point", "position": [0, 0, 0], "power": 1, "angle": 3}]}),
            json!({"lights": [{"kind": "spot", "position": [0, 0, 0], "power": 1, "direction": [0, 0, 0]}]}),
            json!({"lights": [{"kind": "string", "path": [[0, 0, 0], [1, 0, 0]], "spacing": 1, "power": 3}]}),
            json!({"lights": [{"kind": "string", "path": [[0, 0, 0]], "spacing": 1, "powerPerBulb": 3}]}),
            json!({"lights": [{"kind": "string", "path": [[0, 0, 0], [1, 0, 0]], "powerPerBulb": 3}]}),
            // 20 km at 1 mm: past the bulbs' limit.
            json!({"lights": [{"kind": "string", "path": [[0, 0, 0], [2.0e7, 0, 0]], "spacing": 1, "powerPerBulb": 3}]}),
        ] {
            assert!(lights_option(&bad).is_err(), "{bad}");
        }
        let e = lights_option(&json!({"lights": [
            {"kind": "string", "path": [[0, 0, 0], [1, 0, 0]], "spacing": 1, "power": 3}
        ]}))
        .unwrap_err();
        assert!(e.contains("powerPerBulb"), "{e}");
    }
}
