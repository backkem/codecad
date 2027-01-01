//! The images render options name, and how a material places them.

use std::collections::BTreeMap;
use std::sync::Arc;

use serde_json::Value;

use crate::document::Document;
use crate::scene3d::{Image, Mapping, TextureSpace, Texturing, MAX_TEXTURES};

use super::values::num;

/// The images a scene's options name, by index into the scene's list
/// (`Scene3d::textures`), looked up in the document's images.
pub struct Textures<'a> {
    images: &'a BTreeMap<String, Arc<Image>>,
    names: Vec<String>,
    list: Vec<Arc<Image>>,
    missing: Vec<String>,
}

impl<'a> Textures<'a> {
    pub fn new(doc: &'a Document) -> Textures<'a> {
        Textures {
            images: &doc.images,
            names: Vec::new(),
            list: Vec::new(),
            missing: Vec::new(),
        }
    }

    /// The index of the image named `name` (a path as the script wrote
    /// it), or `None` for one the document has not loaded: a viewer
    /// without the script's files draws the surface without it, and
    /// [`PartsScene::missing_images`] lists it.
    pub(super) fn index(&mut self, name: &str, what: &str) -> Result<Option<u32>, String> {
        if let Some(i) = self.names.iter().position(|n| n == name) {
            return Ok(Some(i as u32));
        }
        let Some(img) = self.images.get(name) else {
            if !self.missing.iter().any(|m| m == name) {
                self.missing.push(name.to_string());
            }
            return Ok(None);
        };
        if self.list.len() >= MAX_TEXTURES {
            return Err(format!(
                "{what}: at most {MAX_TEXTURES} images in one scene"
            ));
        }
        self.names.push(name.to_string());
        self.list.push(img.clone());
        Ok(Some((self.list.len() - 1) as u32))
    }

    /// The images in index order, and the names that were not loaded.
    pub fn finish(self) -> (Vec<Arc<Image>>, Vec<String>) {
        (self.list, self.missing)
    }
}

/// The texture keys of a material: `map`, `normalMap`, `roughnessMap`
/// (image paths), `projection` ("box", "planar" or "cylinder"), `axis`
/// (planar: "x", "y" or "z"), `scale` (mm per repeat, one number or
/// `[u, v]`), `rotation` (degrees), `offset` (`[u, v]` repeats), `space`
/// ("part" or "world"), `alphaCutoff` (0..1) and `normalScale`. `None`
/// when the material names no image.
pub(super) fn texturing(
    v: &Value,
    what: &str,
    tex: &mut Textures<'_>,
) -> Result<Option<Texturing>, String> {
    let mut image = |key: &str| -> Result<Option<u32>, String> {
        match v.get(key) {
            None | Some(Value::Null) => Ok(None),
            Some(Value::String(s)) => tex.index(s, &format!("{what}.{key}")),
            Some(_) => Err(format!("{what}.{key} is the path of a PNG or JPEG file")),
        }
    };
    let named = ["map", "normalMap", "roughnessMap"]
        .iter()
        .any(|k| v.get(*k).is_some_and(|x| !x.is_null()));
    let (map, normal, roughness) = (image("map")?, image("normalMap")?, image("roughnessMap")?);
    if !named {
        for key in [
            "projection",
            "axis",
            "space",
            "alphaCutoff",
            "normalScale",
            "offset",
        ] {
            if v.get(key).is_some_and(|x| !x.is_null()) {
                return Err(format!(
                    "{what}.{key} places a texture: give map, normalMap or roughnessMap"
                ));
            }
        }
        return Ok(None);
    }
    let mut t = Texturing {
        map,
        normal,
        roughness,
        ..Texturing::default()
    };
    let loaded = map.is_some() || normal.is_some() || roughness.is_some();
    let axis = match v.get("axis") {
        None | Some(Value::Null) => 2,
        Some(Value::String(a)) if a == "x" => 0,
        Some(Value::String(a)) if a == "y" => 1,
        Some(Value::String(a)) if a == "z" => 2,
        Some(_) => return Err(format!("{what}.axis is \"x\", \"y\" or \"z\"")),
    };
    t.mapping = match v.get("projection").and_then(Value::as_str) {
        None if v.get("projection").is_none_or(Value::is_null) => Mapping::Box,
        Some("box") => Mapping::Box,
        Some("planar") => Mapping::Planar(axis),
        Some("cylinder") => Mapping::Cylinder,
        _ => {
            return Err(format!(
                "{what}.projection is \"box\", \"planar\" or \"cylinder\""
            ))
        }
    };
    t.space = match v.get("space").and_then(Value::as_str) {
        None if v.get("space").is_none_or(Value::is_null) => TextureSpace::Part,
        Some("part") => TextureSpace::Part,
        Some("world") => TextureSpace::World,
        _ => return Err(format!("{what}.space is \"part\" or \"world\"")),
    };
    let pair = |key: &str, lo: f64, hi: f64| -> Result<Option<[f64; 2]>, String> {
        let bad = || format!("{what}.{key} is a number or [u, v], each from {lo} to {hi}");
        let ok = |x: Option<f64>| x.filter(|x| x.is_finite() && (lo..=hi).contains(x));
        match v.get(key) {
            None | Some(Value::Null) => Ok(None),
            Some(Value::Number(n)) => ok(n.as_f64()).map(|x| Some([x, x])).ok_or_else(bad),
            Some(Value::Array(a)) if a.len() == 2 => match (ok(a[0].as_f64()), ok(a[1].as_f64())) {
                (Some(x), Some(y)) => Ok(Some([x, y])),
                _ => Err(bad()),
            },
            Some(_) => Err(bad()),
        }
    };
    if let Some(s) = pair("scale", 1e-3, 1e7)? {
        t.scale = s;
    }
    if let Some(o) = pair("offset", -1e6, 1e6)? {
        t.offset = o;
    }
    if let Some(r) = num(v, "rotation", what, -3600.0, 3600.0)? {
        t.rotation = r;
    }
    if let Some(c) = num(v, "alphaCutoff", what, 0.0, 1.0)? {
        t.cutoff = c;
    }
    if let Some(k) = num(v, "normalScale", what, 0.0, 10.0)? {
        t.normal_strength = k;
    }
    Ok(loaded.then_some(t))
}

/// The image paths `o` (a render option object) names: in `materials`
/// (its map's entries and default), the ground's material and `cards`.
/// A shell reads them into the document ([`Document::add_image`]) before
/// it builds the scene.
pub fn texture_names(o: &Value) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let mut add = |v: Option<&Value>, keys: &[&str]| {
        if let Some(v) = v {
            for k in keys {
                if let Some(Value::String(s)) = v.get(*k) {
                    if !out.contains(s) {
                        out.push(s.clone());
                    }
                }
            }
        }
    };
    let keys = ["map", "normalMap", "roughnessMap"];
    if let Some(m) = o.get("materials") {
        if let Some(Value::Object(map)) = m.get("map") {
            for e in map.values() {
                add(Some(e), &keys);
            }
        }
        add(m.get("default"), &keys);
    }
    add(o.get("ground").and_then(|g| g.get("material")), &keys);
    let mut cards: Vec<&Value> = Vec::new();
    if let Some(Value::Array(list)) = o.get("cards") {
        cards.extend(list);
    }
    if let Some(Value::Array(groups)) = o.get("lods") {
        for g in groups {
            if let Some(Value::Array(levels)) = g.get("levels") {
                cards.extend(levels.iter().filter_map(|l| l.get("cards")));
            }
        }
    }
    for c in cards {
        add(Some(c), &["texture"]);
        add(c.get("material"), &keys);
    }
    out
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn texture_names_lists_every_image_once() {
        let o = json!({
            "materials": {"attr": "m", "map": {"a": {"map": "a.png", "normalMap": "n.png"},
                                               "b": {"map": "a.png"}},
                          "default": {"roughnessMap": "r.jpg"}},
            "ground": {"material": {"map": "grass.png"}},
            "cards": [{"texture": "tuft.png", "size": [100, 200], "points": []}]
        });
        assert_eq!(
            texture_names(&o),
            ["a.png", "n.png", "r.jpg", "grass.png", "tuft.png"]
        );
    }
}
