//! The `materials` render option: physical parameters by attribute value.

use serde_json::Value;

use crate::attrs::AttrValue;
use crate::scene3d::{Bands, Brushed, Material, Mottle, Pattern, PatternAxis};
use crate::solid::Part;

use super::textures::{texturing, Textures};
use super::values::{linear, num, rgb, v3};

/// The `materials` render option: `{attr, map: {value: material}, default?}`.
/// A part whose attribute value is a key of `map` gets that material over
/// its `colorBy` colour; other parts get `default`, or keep the colour as a
/// plain material. The core gives the attribute no other meaning.
pub(super) struct MaterialMap {
    attr: Option<String>,
    map: Vec<(String, Value)>,
    default: Option<Value>,
}

impl MaterialMap {
    pub(super) fn from_options(o: &Value, tex: &mut Textures<'_>) -> Result<MaterialMap, String> {
        let none = MaterialMap {
            attr: None,
            map: Vec::new(),
            default: None,
        };
        let Some(v) = o.get("materials").filter(|v| !v.is_null()) else {
            return Ok(none);
        };
        let shape = "materials is {attr: \"key\", map: {value: {color, roughness, ...}}, default?}";
        if !v.is_object() {
            return Err(shape.into());
        }
        let attr = match v.get("attr") {
            None | Some(Value::Null) => None,
            Some(Value::String(s)) => Some(s.clone()),
            Some(_) => return Err(shape.into()),
        };
        let map = match v.get("map") {
            None | Some(Value::Null) => Vec::new(),
            Some(Value::Object(m)) => m.iter().map(|(k, v)| (k.clone(), v.clone())).collect(),
            Some(_) => return Err(shape.into()),
        };
        if attr.is_none() && !map.is_empty() {
            return Err("materials.map needs materials.attr (the attribute to look up)".into());
        }
        let m = MaterialMap {
            attr,
            map,
            default: v.get("default").filter(|d| !d.is_null()).cloned(),
        };
        // Check every entry now, so a mistake shows even when no part uses it.
        for (k, entry) in &m.map {
            material(
                entry,
                Material::default(),
                &format!("materials.map.{k}"),
                tex,
            )?;
        }
        if let Some(d) = &m.default {
            material(d, Material::default(), "materials.default", tex)?;
        }
        Ok(m)
    }

    pub(super) fn material_of(&self, p: &Part, base: Material, tex: &mut Textures<'_>) -> Material {
        let value = self
            .attr
            .as_ref()
            .and_then(|k| p.attrs.get(k))
            .map(|v| match v {
                AttrValue::Str(s) => s.clone(),
                AttrValue::Num(n) => n.to_string(),
                AttrValue::Bool(b) => b.to_string(),
            });
        let entry = value
            .and_then(|v| self.map.iter().find(|(k, _)| *k == v))
            .map(|(k, e)| (format!("materials.map.{k}"), e))
            .or_else(|| {
                self.default
                    .as_ref()
                    .map(|d| ("materials.default".into(), d))
            });
        match entry {
            // Checked in from_options.
            Some((what, e)) => material(e, base, &what, tex).unwrap_or(base),
            None => base,
        }
    }
}

/// One material of the `materials` option over `base` (the part's colour
/// from `colorBy`): `color` (sRGB), `metallic`, `roughness`,
/// `transmission`, `ior`, `emission` (a strength, or `{color, strength}`),
/// `clearcoat`, `clearcoatRoughness`, `pattern`.
pub(super) fn material(
    v: &Value,
    base: Material,
    what: &str,
    tex: &mut Textures<'_>,
) -> Result<Material, String> {
    if !v.is_object() {
        return Err(format!("{what} is an object of material parameters"));
    }
    let mut m = base;
    if let Some(t) = texturing(v, what, tex)? {
        // A colour map shows as it is unless a colour tints it.
        if t.map.is_some() {
            m.base_color = [1.0; 3];
        }
        m.texture = Some(t);
    }
    if let Some(c) = v.get("color").filter(|c| !c.is_null()) {
        m.base_color = linear(rgb(c, &format!("{what}.color"))?);
    }
    let set = |field: &mut f64, key: &str, lo: f64, hi: f64| -> Result<(), String> {
        if let Some(x) = num(v, key, what, lo, hi)? {
            *field = x;
        }
        Ok(())
    };
    set(&mut m.metallic, "metallic", 0.0, 1.0)?;
    set(&mut m.roughness, "roughness", 0.0, 1.0)?;
    set(&mut m.transmission, "transmission", 0.0, 1.0)?;
    set(&mut m.ior, "ior", 1.0, 3.0)?;
    set(&mut m.clearcoat, "clearcoat", 0.0, 1.0)?;
    set(&mut m.clearcoat_roughness, "clearcoatRoughness", 0.0, 1.0)?;
    match v.get("emission") {
        None | Some(Value::Null) => {}
        Some(Value::Number(n)) => {
            let s = n
                .as_f64()
                .filter(|s| s.is_finite() && *s >= 0.0)
                .ok_or_else(|| format!("{what}.emission is a strength >= 0"))?;
            m.emission = [s; 3];
        }
        Some(e @ Value::Object(_)) => {
            let s = num(e, "strength", &format!("{what}.emission"), 0.0, 1e6)?.unwrap_or(1.0);
            let c = match e.get("color") {
                None | Some(Value::Null) => [1.0; 3],
                Some(c) => linear(rgb(c, &format!("{what}.emission.color"))?),
            };
            m.emission = c.map(|c| c * s);
        }
        Some(_) => {
            return Err(format!(
                "{what}.emission is a strength or {{color, strength}}"
            ))
        }
    }
    if let Some(p) = v.get("pattern").filter(|p| !p.is_null()) {
        m.pattern = pattern(p, &m, what)?;
    }
    Ok(m)
}

fn pattern(v: &Value, base: &Material, what: &str) -> Result<Pattern, String> {
    let what = format!("{what}.pattern");
    let kind = v.get("kind").and_then(Value::as_str).unwrap_or("flat");
    match kind {
        "flat" => Ok(Pattern::Flat),
        "bands" => {
            let spacing = num(v, "spacing", &what, 1e-3, 1e6)?.unwrap_or(4.0);
            let color = match v.get("color") {
                None | Some(Value::Null) => base.base_color.map(|c| c * 0.45),
                Some(c) => linear(rgb(c, &format!("{what}.color"))?),
            };
            Ok(Pattern::Bands(Bands {
                axis: pattern_axis(v.get("axis"), &what)?,
                spacing,
                color,
                strength: num(v, "strength", &what, 0.0, 1.0)?.unwrap_or(0.6),
                warp: num(v, "warp", &what, 0.0, 1e6)?.unwrap_or(0.6 * spacing),
                distance: num(v, "distance", &what, -1e7, 1e7)?.unwrap_or(40.0 * spacing),
            }))
        }
        "brushed" => Ok(Pattern::Brushed(Brushed {
            axis: pattern_axis(v.get("axis"), &what)?,
            anisotropy: num(v, "anisotropy", &what, 0.0, 1.0)?.unwrap_or(0.7),
            streaks: num(v, "streaks", &what, 0.0, 1.0)?.unwrap_or(0.5),
            scale: num(v, "scale", &what, 1e-4, 1e4)?.unwrap_or(0.15),
            circular: match v.get("circular") {
                None | Some(Value::Null) => false,
                Some(Value::Bool(b)) => *b,
                Some(_) => return Err(format!("{what}.circular is true or false")),
            },
        })),
        "mottle" => Ok(Pattern::Mottle(Mottle {
            scale: num(v, "scale", &what, 1e-3, 1e9)?.unwrap_or(500.0),
            color: match v.get("color") {
                None | Some(Value::Null) => base.base_color.map(|c| c * 0.6),
                Some(c) => linear(rgb(c, &format!("{what}.color"))?),
            },
            strength: num(v, "strength", &what, 0.0, 1.0)?.unwrap_or(0.5),
        })),
        other => Err(format!(
            "{what}.kind is \"flat\", \"bands\", \"brushed\" or \"mottle\", got '{other}'"
        )),
    }
}

fn pattern_axis(v: Option<&Value>, what: &str) -> Result<PatternAxis, String> {
    match v {
        None | Some(Value::Null) => Ok(PatternAxis::Longest),
        Some(Value::String(s)) if s == "long" || s == "longest" => Ok(PatternAxis::Longest),
        Some(Value::String(s)) if s == "short" || s == "shortest" => Ok(PatternAxis::Shortest),
        Some(Value::String(s)) if s == "symmetry" => Ok(PatternAxis::Symmetry),
        Some(a) => {
            let what = format!("{what}.axis");
            v3(a, &what)?
                .normalized()
                .map(PatternAxis::Vector)
                .ok_or_else(|| format!("{what} must be a non-zero vector"))
        }
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use crate::document::Document;
    use crate::scene3d::{srgb_to_linear, Mapping, TextureSpace};
    use crate::solid::scene::tests::png_bytes;

    use super::*;

    #[test]
    fn materials_option_maps_attribute_values_to_parameters() {
        let o = json!({"materials": {
            "attr": "material",
            "map": {
                "oak": {"color": "#b08a5a", "roughness": 0.6, "clearcoat": 0.3,
                        "pattern": {"kind": "bands", "spacing": 3, "axis": "long"}},
                "glass": {"transmission": 1, "ior": 1.52, "roughness": 0},
                "lamp": {"emission": {"color": [255, 128, 0], "strength": 4}},
                "turned": {"metallic": 1, "pattern": {"kind": "brushed", "axis": "symmetry", "circular": true}}
            },
            "default": {"roughness": 0.9}
        }});
        let doc = Document::new();
        let mut tex = Textures::new(&doc);
        let tex = &mut tex;
        let m = MaterialMap::from_options(&o, tex).unwrap();
        assert_eq!(m.attr.as_deref(), Some("material"));
        let base = Material::from_srgb8(10, 20, 30);
        let oak = material(
            &m.map.iter().find(|(k, _)| k == "oak").unwrap().1,
            base,
            "t",
            tex,
        )
        .unwrap();
        assert_eq!(oak.base_color, [0xb0, 0x8a, 0x5a].map(srgb_to_linear));
        assert_eq!((oak.roughness, oak.clearcoat), (0.6, 0.3));
        match oak.pattern {
            Pattern::Bands(b) => {
                assert_eq!((b.spacing, b.axis), (3.0, PatternAxis::Longest));
                // The ring colour defaults to a darker base colour.
                assert!(b.color[0] < oak.base_color[0]);
            }
            other => panic!("{other:?}"),
        }
        let glass = material(
            &m.map.iter().find(|(k, _)| k == "glass").unwrap().1,
            base,
            "t",
            tex,
        )
        .unwrap();
        assert_eq!((glass.transmission, glass.ior), (1.0, 1.52));
        // No colour given: the part's colour stays.
        assert_eq!(glass.base_color, base.base_color);
        let lamp = material(
            &m.map.iter().find(|(k, _)| k == "lamp").unwrap().1,
            base,
            "t",
            tex,
        )
        .unwrap();
        assert_eq!(lamp.emission, [4.0, 4.0 * srgb_to_linear(128), 0.0]);
        let turned = material(
            &m.map.iter().find(|(k, _)| k == "turned").unwrap().1,
            base,
            "t",
            tex,
        )
        .unwrap();
        assert!(matches!(
            turned.pattern,
            Pattern::Brushed(Brushed {
                axis: PatternAxis::Symmetry,
                circular: true,
                ..
            })
        ));

        for bad in [
            json!({"materials": 5}),
            json!({"materials": {"map": {"oak": {}}}}),
            json!({"materials": {"attr": "m", "map": {"oak": {"roughness": 2}}}}),
            json!({"materials": {"attr": "m", "map": {"oak": {"pattern": {"kind": "marble"}}}}}),
            json!({"materials": {"attr": "m", "map": {"oak": {"ior": 0.5}}}}),
            json!({"materials": {"attr": "m", "default": {"emission": "bright"}}}),
        ] {
            assert!(MaterialMap::from_options(&bad, tex).is_err(), "{bad}");
        }
        assert!(MaterialMap::from_options(&json!({}), tex)
            .unwrap()
            .map
            .is_empty());
    }

    #[test]
    fn materials_read_texture_keys() {
        let mut doc = Document::new();
        doc.add_image("brick.png", &png_bytes(4, 2, [200, 80, 60, 255]))
            .unwrap();
        doc.add_image("n.png", &png_bytes(2, 2, [128, 128, 255, 255]))
            .unwrap();
        let mut tex = Textures::new(&doc);
        let base = Material::from_srgb8(10, 20, 30);
        let m = material(
            &json!({"map": "brick.png", "normalMap": "n.png", "projection": "planar",
                    "axis": "y", "scale": [215, 65], "rotation": 90, "space": "world",
                    "alphaCutoff": 0.3}),
            base,
            "m",
            &mut tex,
        )
        .unwrap();
        let t = m.texture.unwrap();
        assert_eq!(m.base_color, [1.0; 3], "a map shows untinted");
        assert_eq!((t.map, t.normal, t.roughness), (Some(0), Some(1), None));
        assert_eq!(t.mapping, Mapping::Planar(1));
        assert_eq!((t.scale, t.rotation, t.cutoff), ([215.0, 65.0], 90.0, 0.3));
        assert_eq!(t.space, TextureSpace::World);
        // The same image twice is one entry; a colour tints the map.
        let m2 = material(
            &json!({"map": "brick.png", "color": "#808080"}),
            base,
            "m",
            &mut tex,
        )
        .unwrap();
        assert_eq!(m2.texture.unwrap().map, Some(0));
        assert!(m2.base_color[0] < 0.3);
        // An image that is not loaded leaves the surface untextured.
        let m3 = material(
            &json!({"map": "missing.png", "scale": 10}),
            base,
            "m",
            &mut tex,
        )
        .unwrap();
        assert_eq!(m3.texture, None);
        let (list, missing) = tex.finish();
        assert_eq!((list.len(), missing), (2, vec!["missing.png".to_string()]));
        // Mistakes.
        let mut tex = Textures::new(&doc);
        for (bad, says) in [
            (json!({"map": 3}), "path"),
            (
                json!({"map": "brick.png", "projection": "sphere"}),
                "projection",
            ),
            (json!({"map": "brick.png", "scale": [0, 10]}), "scale"),
            (json!({"projection": "box"}), "give map"),
        ] {
            let e = material(&bad, base, "m", &mut tex).unwrap_err();
            assert!(e.contains(says), "{bad}: {e}");
        }
    }
}
