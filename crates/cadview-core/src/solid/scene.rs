//! The document's parts as a [`Scene3d`]: the 3D branch of `cad.render`.
//!
//! Every decision about what a part render shows is made here, in core,
//! from the render options a script passes (the same JSON object as the 2D
//! `cad.render`): which parts, their colours, the tessellation tolerance,
//! the view, edges, depth cues, cutaways and exploded views. Meshes come
//! from the document's evaluator (`Document::solids`), so this code links
//! no kernel; a shell only hands the scene to a backend
//! (`cadview-render3d`).
//!
//! Colours are a render option, not part data: by default each part gets
//! the next palette colour; `colorBy: "def"` gives the parts of one
//! definition one colour; `colorBy: {attr: "key"}` gives parts with equal
//! values of that attribute one colour, and a value written `"#rrggbb"` is
//! used as the colour itself. The core gives the attribute no meaning
//! beyond this option.
//!
//! Materials work the same way: `materials: {attr, map, default}` maps the
//! values of one attribute to physical parameters (colour, metallic,
//! roughness, transmission, index of refraction, emission, clear coat, a
//! procedural pattern). The names in the map are the script's; the core
//! sees only numbers. `environment` (a studio or sky dome with a sun) and
//! `exposure` (stops) light the presentation render.

use serde_json::Value;

use crate::document::Document;
use crate::scene3d::{
    card_mesh, palette_color, srgb_to_linear, Background, Bands, Brushed, Camera3d, CardFacing,
    ClipMode, ClipPlane, Environment, Ground, Image, LightFrame, Mapping, Material, Mottle,
    NamedView, Occlusion, Pattern, PatternAxis, Projection, Scene3d, TextureSpace, Texturing,
    MAX_TEXTURES, VIEWER_BACKGROUND,
};
use crate::solid::kernel::Aabb3;
use crate::solid::part::part_key;
use crate::solid::types::{Point3, Vec3};
use std::sync::Arc;

/// Margin the camera fit leaves around the scene (the 2D renderer's).
const FIT_SPAN: f64 = 1.2;

/// A scene of parts and what went into it.
#[derive(Debug, Clone)]
pub struct PartsScene {
    pub scene: Scene3d,
    /// Parts drawn.
    pub parts: usize,
    /// Cards drawn (the `cards` option).
    pub cards: usize,
    /// Images the options name that the document has not loaded: drawn
    /// without them (a shell that reads files loads them first, so for it
    /// this is empty).
    pub missing_images: Vec<String>,
    /// Triangles over all drawn parts.
    pub triangles: usize,
    /// Tessellation chord (mm).
    pub chord: f64,
    /// The kernel that tessellated.
    pub kernel: String,
    /// Fit the camera to the scene before drawing: true for a named view,
    /// false when the options place the camera themselves (`camera`).
    pub fit: bool,
}

/// Is this `cad.render` call a 3D one? `mode: "3d" | "2d"` decides; without
/// it a `view` option means 3D, and so does a document that has parts and
/// no 2D entities.
pub fn wants_3d(doc: &Document, o: &Value) -> Result<bool, String> {
    match o.get("mode").and_then(Value::as_str) {
        Some("3d") => Ok(true),
        Some("2d") => Ok(false),
        Some(other) => Err(format!("mode is \"2d\" or \"3d\", got '{other}'")),
        None if o.get("mode").is_some_and(|m| !m.is_null()) => {
            Err("mode is \"2d\" or \"3d\"".into())
        }
        None => Ok(o.get("view").is_some_and(|v| !v.is_null())
            || (!doc.parts.is_empty() && doc.entities.is_empty())),
    }
}

/// The chord (mm) for an image of `pixels` (the shorter side) showing a
/// scene whose box has diagonal `diag`: a quarter pixel, rounded down to a
/// power of two between 2^-7 and 2 mm, so nearby sizes share a cached mesh.
pub fn auto_chord(diag: f64, pixels: u32) -> f64 {
    let per_px = diag.max(1e-9) * FIT_SPAN / pixels.max(1) as f64;
    let c = 0.25 * per_px;
    2f64.powi(c.log2().floor() as i32).clamp(2f64.powi(-7), 2.0)
}

fn rgb(v: &Value, what: &str) -> Result<[u8; 3], String> {
    if let Some(s) = v.as_str() {
        return hex_color(s).ok_or_else(|| format!("{what}: colours are [r, g, b] or \"#rrggbb\""));
    }
    let a = v
        .as_array()
        .filter(|a| a.len() == 3)
        .ok_or_else(|| format!("{what}: colours are [r, g, b] or \"#rrggbb\""))?;
    let mut out = [0u8; 3];
    for (o, x) in out.iter_mut().zip(a) {
        *o = x
            .as_u64()
            .filter(|n| *n <= 255)
            .ok_or_else(|| format!("{what}: colour channels are 0 to 255"))? as u8;
    }
    Ok(out)
}

/// `#rrggbb` as sRGB bytes.
fn hex_color(s: &str) -> Option<[u8; 3]> {
    let h = s.strip_prefix('#')?;
    if h.len() != 6 || !h.is_ascii() {
        return None;
    }
    let b = |i: usize| u8::from_str_radix(&h[i..i + 2], 16).ok();
    Some([b(0)?, b(2)?, b(4)?])
}

fn p3(v: &Value, what: &str) -> Result<Point3, String> {
    let a = v
        .as_array()
        .filter(|a| a.len() == 3)
        .ok_or_else(|| format!("{what} is [x, y, z]"))?;
    let f = |i: usize| a[i].as_f64().ok_or_else(|| format!("{what} is [x, y, z]"));
    Ok(Point3::new(f(0)?, f(1)?, f(2)?))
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

fn clip_planes(o: &Value) -> Result<Vec<ClipPlane>, String> {
    let one = |c: &Value| -> Result<ClipPlane, String> {
        let point = p3(c.get("point").unwrap_or(&Value::Null), "clip point")?;
        let n = p3(c.get("normal").unwrap_or(&Value::Null), "clip normal")?;
        let normal = Vec3::new(n.x, n.y, n.z);
        normal
            .normalized()
            .ok_or("clip normal must be a non-zero vector")?;
        Ok(ClipPlane { point, normal })
    };
    match o.get("clip") {
        None | Some(Value::Null) => Ok(Vec::new()),
        Some(Value::Array(a)) => {
            if a.len() > crate::scene3d::MAX_CLIP_PLANES {
                return Err(format!(
                    "at most {} clip planes",
                    crate::scene3d::MAX_CLIP_PLANES
                ));
            }
            a.iter().map(one).collect()
        }
        Some(c) => Ok(vec![one(c)?]),
    }
}

fn num(v: &Value, key: &str, what: &str, lo: f64, hi: f64) -> Result<Option<f64>, String> {
    match v.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(x) => x
            .as_f64()
            .filter(|f| f.is_finite() && (lo..=hi).contains(f))
            .map(Some)
            .ok_or_else(|| format!("{what}.{key} is a number from {lo} to {hi}")),
    }
}

fn linear(c: [u8; 3]) -> [f64; 3] {
    c.map(srgb_to_linear)
}

fn pattern_axis(v: Option<&Value>, what: &str) -> Result<PatternAxis, String> {
    match v {
        None | Some(Value::Null) => Ok(PatternAxis::Longest),
        Some(Value::String(s)) if s == "long" || s == "longest" => Ok(PatternAxis::Longest),
        Some(Value::String(s)) if s == "short" || s == "shortest" => Ok(PatternAxis::Shortest),
        Some(Value::String(s)) if s == "symmetry" => Ok(PatternAxis::Symmetry),
        Some(a) => {
            let p = p3(a, &format!("{what}.axis"))?;
            Vec3::new(p.x, p.y, p.z)
                .normalized()
                .map(PatternAxis::Vector)
                .ok_or_else(|| format!("{what}.axis must be a non-zero vector"))
        }
    }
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

/// One material of the `materials` option over `base` (the part's colour
/// from `colorBy`): `color` (sRGB), `metallic`, `roughness`,
/// `transmission`, `ior`, `emission` (a strength, or `{color, strength}`),
/// `clearcoat`, `clearcoatRoughness`, `pattern`.
fn material(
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

/// The images a scene's options name, by index into the scene's list
/// (`Scene3d::textures`), looked up in the document's images.
pub struct Textures<'a> {
    images: &'a std::collections::BTreeMap<String, Arc<Image>>,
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
    fn index(&mut self, name: &str, what: &str) -> Result<Option<u32>, String> {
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
fn texturing(v: &Value, what: &str, tex: &mut Textures<'_>) -> Result<Option<Texturing>, String> {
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

/// The most cards one scene may hold, over all entries.
pub const MAX_CARDS: usize = 200_000;

/// One entry of the `cards` option, checked: `{texture, size: [w, h],
/// points: [[x, y, z?], ...], facing?: "camera-y" | "camera" | [nx, ny,
/// nz], jitter?, seed?, material?}`. Each point is the middle of a card's
/// bottom edge; `jitter` moves each one up to that far in x and y (from
/// `seed`), `material` tints or changes the surface (colour, roughness,
/// ...).
pub struct CardsEntry {
    pub texture: String,
    pub size: [f64; 2],
    pub points: Vec<Point3>,
    pub facing: Result<CardFacing, Vec3>,
    pub material: Option<Value>,
}

/// Read entry `i` of the `cards` option.
pub fn cards_entry(c: &Value, what: &str) -> Result<CardsEntry, String> {
    let known = [
        "texture",
        "size",
        "points",
        "facing",
        "jitter",
        "seed",
        "material",
        "alphaCutoff",
    ];
    let Value::Object(m) = c else {
        return Err(format!(
            "{what} is {{texture, size, points, facing?, jitter?, seed?}}"
        ));
    };
    if let Some(k) = m.keys().find(|k| !known.contains(&k.as_str())) {
        return Err(format!(
            "{what}.{k} is not a card key ({})",
            known.join(", ")
        ));
    }
    let texture = match c.get("texture") {
        Some(Value::String(s)) => s.clone(),
        _ => return Err(format!("{what}.texture is the path of a PNG or JPEG file")),
    };
    let size = match c.get("size") {
        Some(Value::Array(a)) if a.len() == 2 => {
            let f = |v: &Value| v.as_f64().filter(|x| x.is_finite() && *x > 0.0 && *x < 1e6);
            match (f(&a[0]), f(&a[1])) {
                (Some(w), Some(h)) => [w, h],
                _ => return Err(format!("{what}.size is [width, height] in mm, each > 0")),
            }
        }
        _ => return Err(format!("{what}.size is [width, height] in mm")),
    };
    let pts = match c.get("points") {
        Some(Value::Array(a)) => a,
        _ => return Err(format!("{what}.points is a list of [x, y] or [x, y, z]")),
    };
    let jitter = num(c, "jitter", what, 0.0, 1e6)?.unwrap_or(0.0);
    let seed = match c.get("seed") {
        None | Some(Value::Null) => 1u32,
        Some(v) => v
            .as_u64()
            .filter(|s| *s <= u32::MAX as u64)
            .ok_or_else(|| format!("{what}.seed is a whole number from 0 to 4294967295"))?
            as u32,
    };
    let mut points = Vec::with_capacity(pts.len());
    for (k, p) in pts.iter().enumerate() {
        let xyz: Option<Vec<f64>> = p.as_array().and_then(|a| {
            (a.len() == 2 || a.len() == 3)
                .then(|| {
                    a.iter()
                        .map(|x| x.as_f64().filter(|x| x.is_finite()))
                        .collect()
                })
                .flatten()
        });
        let Some(xyz) = xyz else {
            return Err(format!("{what}.points[{k}] is [x, y] or [x, y, z]"));
        };
        let h = |salt: u32| {
            crate::scene3d::pcg_hash(seed ^ pcg_hash_pair(k as u32, salt)) as f64 / 4_294_967_296.0
        };
        points.push(Point3::new(
            xyz[0] + jitter * (2.0 * h(1) - 1.0),
            xyz[1] + jitter * (2.0 * h(2) - 1.0),
            xyz.get(2).copied().unwrap_or(0.0),
        ));
    }
    let facing = match c.get("facing") {
        None | Some(Value::Null) => Ok(CardFacing::CameraY),
        Some(Value::String(f)) if f == "camera-y" => Ok(CardFacing::CameraY),
        Some(Value::String(f)) if f == "camera" => Ok(CardFacing::Camera),
        Some(v @ Value::Array(_)) => Err(p3(v, &format!("{what}.facing"))
            .ok()
            .and_then(|p| Vec3::new(p.x, p.y, p.z).normalized())
            .ok_or_else(|| format!("{what}.facing as a normal is a non-zero [x, y, z]"))?),
        Some(_) => {
            return Err(format!(
                "{what}.facing is \"camera-y\", \"camera\" or a normal [x, y, z]"
            ))
        }
    };
    let mut material = c.get("material").filter(|m| !m.is_null()).cloned();
    if let Some(a) = c.get("alphaCutoff").filter(|a| !a.is_null()) {
        let m = material.get_or_insert_with(|| Value::Object(Default::default()));
        if let Value::Object(o) = m {
            o.insert("alphaCutoff".into(), a.clone());
        }
    }
    Ok(CardsEntry {
        texture,
        size,
        points,
        facing,
        material,
    })
}

fn pcg_hash_pair(a: u32, b: u32) -> u32 {
    crate::scene3d::pcg_hash(a ^ crate::scene3d::pcg_hash(b))
}

/// Add the `cards` option's cards to `scene`: one shared mesh per entry,
/// one item per card.
fn add_cards(scene: &mut Scene3d, o: &Value, tex: &mut Textures<'_>) -> Result<usize, String> {
    let list = match o.get("cards") {
        None | Some(Value::Null) => return Ok(0),
        Some(Value::Array(a)) => a,
        Some(_) => return Err("cards is a list of {texture, size, points, ...}".into()),
    };
    let mut total = 0;
    for (i, c) in list.iter().enumerate() {
        add_cards_entry(scene, c, &format!("cards[{i}]"), tex, &mut total)?;
    }
    Ok(total)
}

/// Add the cards of one entry as items and count them into `total`;
/// returns the range of the items added (empty when its image is not
/// loaded).
fn add_cards_entry(
    scene: &mut Scene3d,
    c: &Value,
    what: &str,
    tex: &mut Textures<'_>,
    total: &mut usize,
) -> Result<std::ops::Range<usize>, String> {
    let start = scene.items.len();
    {
        let e = cards_entry(c, what)?;
        *total += e.points.len();
        if *total > MAX_CARDS {
            return Err(format!("at most {MAX_CARDS} cards in one scene"));
        }
        // Cards whose image is not loaded are left out (see Textures).
        let Some(image) = tex.index(&e.texture, &format!("{what}.texture"))? else {
            return Ok(start..start);
        };
        let [w, h] = e.size;
        let base = Material {
            roughness: 0.8,
            texture: Some(Texturing {
                map: Some(image),
                mapping: Mapping::Planar(1),
                scale: [w, h],
                offset: [0.5, 0.0],
                ..Texturing::default()
            }),
            ..Material::from_srgb8(255, 255, 255)
        };
        let mut material = base;
        if let Some(m) = &e.material {
            material = crate::solid::scene::material(m, base, &format!("{what}.material"), tex)?;
            // The card's own image and placement stay.
            if let (Some(mut t), Some(b)) = (material.texture, base.texture) {
                t.map = b.map;
                t.mapping = b.mapping;
                t.scale = b.scale;
                t.offset = b.offset;
                t.space = TextureSpace::Part;
                t.rotation = 0.0;
                material.texture = Some(t);
            }
        }
        let (normal, facing) = match e.facing {
            Ok(f) => (Vec3::new(0.0, -1.0, 0.0), Some(f)),
            Err(n) => (n, None),
        };
        let mesh = Arc::new(card_mesh(w, h, normal));
        for p in e.points {
            scene.items.push(crate::scene3d::SceneItem {
                mesh: mesh.clone(),
                placement: crate::solid::types::Placement::translation(p.x, p.y, p.z),
                material,
                section: None,
                facing,
            });
        }
    }
    Ok(start..scene.items.len())
}

/// The level an impostor at `levels[l]` is made from: the first level
/// with parts (`select`; the most detailed), and that selector.
fn impostor_source<'v>(
    levels: &'v [Value],
    l: usize,
    what: &str,
) -> Result<(usize, &'v Value), String> {
    levels[..l]
        .iter()
        .enumerate()
        .find_map(|(i, v)| v.get("select").map(|s| (i, s)))
        .ok_or_else(|| format!("{what}: an impostor needs a level with parts before it"))
}

/// Pixels high of an impostor's image unless it says (`{impostor:
/// {pixels}}`).
pub const IMPOSTOR_PIXELS: u32 = 256;

/// One impostor card a shell renders: a far level of an object made from
/// its detailed level. The shell draws `options` (a 3D `cad.render`
/// options object: the detailed level's parts alone, from the front,
/// orthographic, framed to their box) at `pixels`, once on black and once
/// on white, takes the alpha from the difference, keeps the image as
/// `name` (`Document::add_image`) and passes [`with_impostor_cards`]'s
/// options on.
#[derive(Debug, Clone, PartialEq)]
pub struct ImpostorJob {
    /// Which `lods` entry and level.
    pub group: usize,
    pub level: usize,
    pub options: Value,
    pub pixels: (u32, u32),
    /// The card's width and height (mm): the box's x and z extents.
    pub size: [f64; 2],
    /// The middle of the card's bottom edge: the box's centre at its
    /// bottom.
    pub base: Point3,
    /// The image's name: a hash of what it shows, so a shell renders each
    /// once and a bake carries it.
    pub name: String,
}

/// The impostor levels of the `lods` option (`{impostor: true | {pixels},
/// upTo?}`), each made from the object's first level with parts.
pub fn impostor_jobs(doc: &Document, o: &Value) -> Result<Vec<ImpostorJob>, String> {
    let Some(Value::Array(groups)) = o.get("lods") else {
        return Ok(Vec::new());
    };
    let mut jobs = Vec::new();
    let mut by_id: Option<std::collections::HashMap<_, _>> = None;
    for (g, group) in groups.iter().enumerate() {
        let Some(Value::Array(levels)) = group.get("levels") else {
            continue;
        };
        for (l, level) in levels.iter().enumerate() {
            let Some(imp) = level.get("impostor") else {
                continue;
            };
            let what = format!("lods[{g}].levels[{l}]");
            let pixels = match imp {
                Value::Bool(true) => IMPOSTOR_PIXELS,
                Value::Object(m) => match m.get("pixels") {
                    None | Some(Value::Null) => IMPOSTOR_PIXELS,
                    Some(v) => v
                        .as_u64()
                        .filter(|p| (16..=1024).contains(p))
                        .ok_or_else(|| format!("{what}: impostor pixels is 16 to 1024"))?
                        as u32,
                },
                _ => return Err(format!("{what}: impostor is true or {{pixels}}")),
            };
            let (_, sel) = impostor_source(levels, l, &what)?;
            let ids = crate::dispatch_3d::select_parts_value(doc, sel)
                .map_err(|e| format!("{what}: {e}"))?;
            let solids = doc.solids.get()?;
            let by_id = by_id.get_or_insert_with(|| doc.parts.iter().map(|p| (p.id, p)).collect());
            let mut b: Option<Aabb3> = None;
            for id in &ids {
                let Some(p) = by_id.get(id) else {
                    continue;
                };
                let pb = solids
                    .bbox(&doc.part_defs, &doc.part_defs[&p.def], &p.placement)
                    .map_err(|e| format!("{what}: part {}: {e}", part_key(p.id)))?;
                b = Some(b.map_or(pb, |a| crate::scene3d::union_box(&a, &pb)));
            }
            let Some(b) = b else {
                return Err(format!("{what}: the impostor's source level has no parts"));
            };
            let (dx, dz) = ((b.max.x - b.min.x).max(1e-6), (b.max.z - b.min.z).max(1e-6));
            let c = Point3::new(
                0.5 * (b.min.x + b.max.x),
                0.5 * (b.min.y + b.max.y),
                0.5 * (b.min.z + b.max.z),
            );
            let w = ((pixels as f64 * dx / dz).round() as u32).clamp(1, 2048);
            // The look of the scene, the parts of the source level alone,
            // seen square from the front.
            let mut opts = o.as_object().cloned().unwrap_or_default();
            for k in [
                "lods",
                "cards",
                "ground",
                "camera",
                "view",
                "projection",
                "clip",
                "clipMode",
                "explode",
                "background",
                "fit",
                "lights",
                "portals",
                "size",
                "out",
                "quality",
                "spp",
            ] {
                opts.remove(k);
            }
            let reach = (b.max.y - b.min.y).max(dx).max(dz);
            opts.insert("select".into(), sel.clone());
            opts.insert("edges".into(), Value::Bool(false));
            opts.insert("lod".into(), Value::Bool(false));
            opts.insert("cull".into(), Value::Bool(false));
            opts.insert(
                "camera".into(),
                serde_json::json!({
                    "eye": [c.x, c.y - 2.0 * reach, c.z],
                    "target": [c.x, c.y, c.z],
                    "height": dz,
                }),
            );
            let options = Value::Object(opts);
            let name = format!(
                "impostor-{:016x}.png",
                fnv1a(format!("{options}{w}x{pixels}").as_bytes())
            );
            jobs.push(ImpostorJob {
                group: g,
                level: l,
                options,
                pixels: (w, pixels),
                size: [dx, dz],
                base: Point3::new(c.x, c.y, b.min.z),
                name,
            });
        }
    }
    Ok(jobs)
}

/// `o` with each of `jobs`' impostor levels made into its card: `{cards:
/// {texture: name, size, points: [base], facing: "camera-y"}, upTo}`.
pub fn with_impostor_cards(o: &Value, jobs: &[ImpostorJob]) -> Value {
    let mut out = o.clone();
    for j in jobs {
        let Some(level) = out
            .get_mut("lods")
            .and_then(|g| g.get_mut(j.group))
            .and_then(|g| g.get_mut("levels"))
            .and_then(|l| l.get_mut(j.level))
        else {
            continue;
        };
        let up_to = level.get("upTo").cloned();
        let mut card = serde_json::json!({
            "cards": {
                "texture": j.name,
                "size": j.size,
                "points": [[j.base.x, j.base.y, j.base.z]],
                "facing": "camera-y",
            }
        });
        if let Some(u) = up_to {
            card["upTo"] = u;
        }
        *level = card;
    }
    out
}

/// 64-bit FNV-1a: a hash that stays the same across builds.
fn fnv1a(bytes: &[u8]) -> u64 {
    bytes.iter().fold(0xcbf2_9ce4_8422_2325, |h, b| {
        (h ^ *b as u64).wrapping_mul(0x0100_0000_01b3)
    })
}

/// The `lods` render option: objects with levels of detail, each
/// `{levels: [{select, upTo?} | {cards, upTo?}, ...]}`, nearest level
/// first. A level is drawn while the camera is up to `upTo` mm from the
/// object (the centre of its first level's box) and beyond the level
/// before; the last level without `upTo` reaches to any distance, with it
/// the object is not drawn beyond. A level's parts are those of `select`
/// (a part selector) that the render draws; its cards are one `cards`
/// entry. `part_items` maps a drawn part to its item. Returns the cards
/// added.
fn add_lods(
    scene: &mut Scene3d,
    o: &Value,
    doc: &Document,
    part_items: &std::collections::HashMap<crate::types::EntityId, usize>,
    tex: &mut Textures<'_>,
    total: &mut usize,
) -> Result<(), String> {
    let groups = match o.get("lods") {
        None | Some(Value::Null) => return Ok(()),
        Some(Value::Array(a)) => a,
        Some(_) => return Err("lods is a list of {levels: [...]} (see cad.lod)".into()),
    };
    for (g, group) in groups.iter().enumerate() {
        let what = format!("lods[{g}]");
        let levels = match group.get("levels") {
            Some(Value::Array(l)) if !l.is_empty() => l,
            _ => return Err(format!("{what}: levels is a non-empty list")),
        };
        let mut out: Vec<(Vec<usize>, f64)> = Vec::new();
        let mut last_up_to = 0.0;
        for (l, level) in levels.iter().enumerate() {
            let what = format!("{what}.levels[{l}]");
            let Value::Object(m) = level else {
                return Err(format!("{what} is {{select, upTo?}} or {{cards, upTo?}}"));
            };
            if let Some(k) = m
                .keys()
                .find(|k| !["select", "cards", "impostor", "upTo"].contains(&k.as_str()))
            {
                return Err(format!(
                    "{what}: unknown key '{k}' (select, cards, impostor, upTo)"
                ));
            }
            let up_to = match m.get("upTo") {
                None | Some(Value::Null) if l + 1 == levels.len() => f64::INFINITY,
                None | Some(Value::Null) => {
                    return Err(format!(
                        "{what}: upTo (mm) is needed on all levels but the last"
                    ))
                }
                Some(v) => v
                    .as_f64()
                    .filter(|d| d.is_finite() && *d > last_up_to)
                    .ok_or_else(|| {
                        format!("{what}: upTo is a distance in mm, larger than the level before's")
                    })?,
            };
            last_up_to = up_to;
            let items = match (m.get("select"), m.get("cards")) {
                (Some(sel), None) => crate::dispatch_3d::select_parts_value(doc, sel)
                    .map_err(|e| format!("{what}.select: {e}"))?
                    .iter()
                    .filter_map(|id| part_items.get(id).copied())
                    .collect(),
                (None, Some(c)) if m.get("impostor").is_none() => {
                    add_cards_entry(scene, c, &format!("{what}.cards"), tex, total)?.collect()
                }
                // An impostor a shell has not made into a card (one that
                // renders does, see impostor_jobs): its source level's parts.
                (None, None) if m.get("impostor").is_some() => {
                    let (_, sel) = impostor_source(levels, l, &what)?;
                    crate::dispatch_3d::select_parts_value(doc, sel)
                        .map_err(|e| format!("{what}: {e}"))?
                        .iter()
                        .filter_map(|id| part_items.get(id).copied())
                        .collect()
                }
                _ => return Err(format!("{what} has one of select, cards or impostor")),
            };
            out.push((items, up_to));
        }
        if out.last().is_some_and(|l| l.1.is_finite()) {
            // Beyond the last level: nothing.
            out.push((Vec::new(), f64::INFINITY));
        }
        // The object's centre: its first level's box (the first level with
        // items, if the first has none).
        let boxes: Vec<_> = out
            .iter()
            .find(|l| !l.0.is_empty())
            .map(|l| l.0.iter().filter_map(|&i| scene.item_bounds(i)).collect())
            .unwrap_or_default();
        let Some(b) = crate::scene3d::bounds_of(boxes.iter().flat_map(|b| [b.min, b.max])) else {
            continue;
        };
        scene.lod_groups.push(crate::scene3d::LodGroup {
            centre: Point3::new(
                0.5 * (b.min.x + b.max.x),
                0.5 * (b.min.y + b.max.y),
                0.5 * (b.min.z + b.max.z),
            ),
            levels: out,
        });
    }
    Ok(())
}

/// The `materials` render option: `{attr, map: {value: material}, default?}`.
/// A part whose attribute value is a key of `map` gets that material over
/// its `colorBy` colour; other parts get `default`, or keep the colour as a
/// plain material. The core gives the attribute no other meaning.
struct MaterialMap {
    attr: Option<String>,
    map: Vec<(String, Value)>,
    default: Option<Value>,
}

impl MaterialMap {
    fn from_options(o: &Value, tex: &mut Textures<'_>) -> Result<MaterialMap, String> {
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

    fn material_of(
        &self,
        p: &crate::solid::Part,
        base: Material,
        tex: &mut Textures<'_>,
    ) -> Material {
        let value = self
            .attr
            .as_ref()
            .and_then(|k| p.attrs.get(k))
            .map(|v| match v {
                crate::attrs::AttrValue::Str(s) => s.clone(),
                crate::attrs::AttrValue::Num(n) => n.to_string(),
                crate::attrs::AttrValue::Bool(b) => b.to_string(),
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

/// The `environment` render option: `"studio"`, `"sky"`, or `{preset?,
/// zenith?, horizon?, ground?, intensity?, sun?}` with sRGB colours and `sun`
/// false or `{direction, angle, irradiance, color, frame: "camera" |
/// "world"}`.
fn environment(v: &Value) -> Result<Environment, String> {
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
            let mut sun = env.sun.unwrap_or(crate::scene3d::Sun {
                direction: Vec3::new(-0.45, -0.45, 0.766),
                frame: LightFrame::World,
                angle_deg: 0.53,
                irradiance: 2.0,
                color: [1.0; 3],
            });
            if let Some(d) = s.get("direction").filter(|d| !d.is_null()) {
                let p = p3(d, "environment.sun.direction")?;
                sun.direction = Vec3::new(p.x, p.y, p.z)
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
            if let Some(a) = num(
                s,
                "angle",
                "environment.sun",
                crate::scene3d::MIN_SUN_ANGLE_DEG,
                90.0,
            )? {
                sun.angle_deg = a;
            }
            if let Some(e) = num(s, "irradiance", "environment.sun", 0.0, 1e6)? {
                sun.irradiance = e;
            }
            if let Some(c) = s.get("color").filter(|c| !c.is_null()) {
                sun.color = linear(rgb(c, "environment.sun.color")?);
            }
            env.sun = Some(sun);
        }
        Some(_) => {
            return Err(
                "environment.sun is false or {direction, angle, irradiance, color, frame}".into(),
            )
        }
    }
    Ok(env)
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
    let fov = num(c, "fov", "camera", 1.0, 170.0)?.unwrap_or(crate::scene3d::DEFAULT_FOV_Y_DEG);
    let height = num(c, "height", "camera", 1e-6, 1e9)?;
    let up = match c.get("up") {
        None | Some(Value::Null) => Vec3::Z,
        Some(u) => {
            let p = p3(u, "camera.up")?;
            Vec3::new(p.x, p.y, p.z)
        }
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
fn fit_option(o: &Value, placed: bool) -> Result<bool, String> {
    match o.get("fit") {
        None | Some(Value::Null) => Ok(!placed),
        Some(Value::Bool(b)) => Ok(*b),
        Some(_) => Err("fit is true or false".into()),
    }
}

/// The `portals` render option: up to [`crate::scene3d::MAX_PORTALS`]
/// rectangles `{origin, u, v}` (a corner and two perpendicular edges, mm)
/// through which the dome lights an interior.
fn portals_option(o: &Value) -> Result<Vec<crate::scene3d::Portal>, String> {
    let shape = "portals is a list of {origin: [x, y, z], u: [x, y, z], v: [x, y, z]}";
    let list = match o.get("portals") {
        None | Some(Value::Null) => return Ok(Vec::new()),
        Some(Value::Array(a)) => a,
        Some(_) => return Err(shape.into()),
    };
    if list.len() > crate::scene3d::MAX_PORTALS {
        return Err(format!("at most {} portals", crate::scene3d::MAX_PORTALS));
    }
    list.iter()
        .map(|p| {
            if !p.is_object() {
                return Err(shape.to_string());
            }
            let origin = p3(p.get("origin").unwrap_or(&Value::Null), "portal origin")?;
            let u = p3(p.get("u").unwrap_or(&Value::Null), "portal u")?;
            let v = p3(p.get("v").unwrap_or(&Value::Null), "portal v")?;
            crate::scene3d::Portal::checked(
                origin,
                Vec3::new(u.x, u.y, u.z),
                Vec3::new(v.x, v.y, v.z),
            )
        })
        .collect()
}

/// The `lights` render option: up to [`crate::scene3d::MAX_LIGHTS`] lights
/// `{kind: "point" | "spot" | "string", color?, power, radius?, ...}`, with
/// `position` (point, spot), `direction`, `angle`, `blend` (spot), and
/// `path`, `spacing`, `sag?`, `powerPerBulb` (string). Colours are sRGB,
/// powers lumens, lengths mm (see [`crate::scene3d::Light`]).
fn lights_option(o: &Value) -> Result<Vec<crate::scene3d::Light>, String> {
    use crate::scene3d::{Light, LightShape, DEFAULT_BULB_RADIUS, MAX_LIGHTS};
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
    let mut out = Vec::with_capacity(list.len());
    for (i, l) in list.iter().enumerate() {
        let what = format!("lights[{i}]");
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
        let power = num(l, power_key, &what, 0.0, 1e9)?
            .ok_or_else(|| format!("{what}.{power_key} (lumens) is required"))?;
        let default_radius = if kind == "string" {
            DEFAULT_BULB_RADIUS
        } else {
            10.0
        };
        let radius = num(l, "radius", &what, 0.0, 1e6)?.unwrap_or(default_radius);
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
                    Some(d) => {
                        let p = p3(d, &format!("{what}.direction"))?;
                        Vec3::new(p.x, p.y, p.z)
                    }
                    None => Vec3::new(0.0, 0.0, -1.0),
                };
                if direction.normalized().is_none() {
                    return Err(format!("{what}.direction must be a non-zero vector"));
                }
                LightShape::Spot {
                    position: position()?,
                    direction,
                    angle_deg: num(l, "angle", &what, 0.1, 179.9)?.unwrap_or(60.0),
                    blend: num(l, "blend", &what, 0.0, 1.0)?.unwrap_or(0.15),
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
                    spacing: num(l, "spacing", &what, 1e-3, 1e9)?
                        .ok_or_else(|| format!("{what}.spacing (mm) is required"))?,
                    sag: num(l, "sag", &what, -1e9, 1e9)?.unwrap_or(0.0),
                }
            }
        };
        out.push(Light {
            shape,
            color,
            power,
            radius,
        });
    }
    // The bulbs' limit, checked here so the script hears of it.
    let mut bulbs = 0;
    for (i, l) in out.iter().enumerate() {
        let f =
            crate::scene3d::FrameLight::of(l, bulbs).map_err(|e| format!("lights[{i}]: {e}"))?;
        bulbs += f.centers.len();
    }
    Ok(out)
}

/// Builds the scene `cad.render` draws for the document's parts, for an
/// image of `pixels` (width, height in device pixels).
pub fn parts_scene(doc: &Document, o: &Value, pixels: (u32, u32)) -> Result<PartsScene, String> {
    let solids = doc.solids.get()?;
    let sel = o.get("select").cloned().unwrap_or(Value::Null);
    let ids = crate::dispatch_3d::select_parts_value(doc, &sel)?;
    if ids.is_empty() {
        return Err("no parts to draw (the document has none, or select picks none)".into());
    }
    // One pass over the parts (Document::part is a linear search).
    let by_id: std::collections::HashMap<_, _> = doc.parts.iter().map(|p| (p.id, p)).collect();
    let parts: Vec<_> = ids.iter().map(|id| by_id[id]).collect();

    // World boxes: the scene's size sets the tessellation tolerance.
    let mut all: Option<Aabb3> = None;
    for p in &parts {
        let def = &doc.part_defs[&p.def];
        let b = solids
            .bbox(&doc.part_defs, def, &p.placement)
            .map_err(|e| format!("part {}: {e}", part_key(p.id)))?;
        all = Some(match all {
            None => b,
            Some(a) => Aabb3::new(
                Point3::new(
                    a.min.x.min(b.min.x),
                    a.min.y.min(b.min.y),
                    a.min.z.min(b.min.z),
                ),
                Point3::new(
                    a.max.x.max(b.max.x),
                    a.max.y.max(b.max.y),
                    a.max.z.max(b.max.z),
                ),
            ),
        });
    }
    let all = all.expect("at least one part");
    let diag = all.min.distance(all.max);
    let chord = match o.get("chord") {
        None | Some(Value::Null) => auto_chord(diag, pixels.0.min(pixels.1)),
        Some(v) => v
            .as_f64()
            .filter(|c| c.is_finite() && *c > 0.0)
            .ok_or("chord must be a positive number (mm)")?,
    };

    // Colours.
    enum By {
        Part,
        Def,
        Attr(String),
    }
    let by = match o.get("colorBy") {
        None | Some(Value::Null) => By::Part,
        Some(Value::String(s)) if s == "part" => By::Part,
        Some(Value::String(s)) if s == "def" => By::Def,
        Some(v) if v.get("attr").and_then(Value::as_str).is_some() => {
            By::Attr(v["attr"].as_str().expect("checked").to_string())
        }
        Some(_) => return Err("colorBy is \"part\", \"def\" or {attr: \"key\"}".into()),
    };
    // A part's colour follows its place among all of the document's parts,
    // not among the selected ones, so a view of some parts shows each in
    // the colour it has in a view of all of them. Groups (by definition or
    // attribute value) are numbered in the same document order.
    let mut groups: Vec<String> = Vec::new();
    let mut color_of = |p: &crate::solid::Part, i: usize| -> [u8; 3] {
        let key = match &by {
            By::Part => return palette_color(i),
            By::Def => p.def.0.to_string(),
            By::Attr(k) => match p.attrs.get(k) {
                None => return [200, 200, 200],
                Some(crate::attrs::AttrValue::Str(s)) if hex_color(s).is_some() => {
                    return hex_color(s).expect("checked")
                }
                Some(v) => format!("{v:?}"),
            },
        };
        let n = groups.iter().position(|g| *g == key).unwrap_or_else(|| {
            groups.push(key);
            groups.len() - 1
        });
        palette_color(n)
    };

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
    let camera = camera_option(o, projection)?;
    let mut scene = Scene3d {
        camera: match camera {
            Some(c) => c,
            None => Camera3d::new(view_of(o)?, projection),
        },
        portals: portals_option(o)?,
        lights: lights_option(o)?,
        ..Scene3d::default()
    };
    // Number the colour groups in document order first (see color_of).
    let mut colors: std::collections::HashMap<crate::types::EntityId, [u8; 3]> =
        std::collections::HashMap::new();
    for (i, p) in doc.parts.iter().enumerate() {
        colors.insert(p.id, color_of(p, i));
    }
    let mut tex = Textures::new(doc);
    let materials = MaterialMap::from_options(o, &mut tex)?;
    let auto_lod = match o.get("lod") {
        None | Some(Value::Null) | Some(Value::Bool(true)) => true,
        Some(Value::Bool(false)) => false,
        Some(_) => return Err("lod is true (default: coarser meshes far away) or false".into()),
    };
    let mut triangles = 0;
    let mut mesh_lods = Vec::new();
    for p in &parts {
        let def = &doc.part_defs[&p.def];
        let mesh = solids
            .render_mesh(&doc.part_defs, def, chord)
            .map_err(|e| format!("part {}: {e}", part_key(p.id)))?;
        if auto_lod {
            // Levels are an optimisation: a part they fail for is drawn whole.
            mesh_lods.push(solids.mesh_lods(&doc.part_defs, def, chord).ok().flatten());
        }
        triangles += mesh.triangles.len();
        let [r, g, b] = colors[&p.id];
        let base = Material::from_srgb8(r, g, b);
        scene.add_shared(mesh, p.placement, materials.material_of(p, base, &mut tex));
    }
    let part_items: std::collections::HashMap<_, _> =
        parts.iter().enumerate().map(|(i, p)| (p.id, i)).collect();
    let mut cards = add_cards(&mut scene, o, &mut tex)?;
    if let Some(env) = o.get("environment").filter(|v| !v.is_null()) {
        scene.environment = environment(env)?;
    }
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
    match o.get("occlusion") {
        None | Some(Value::Null) | Some(Value::Bool(true)) => {}
        Some(Value::Bool(false)) => scene.occlusion = None,
        Some(v) => {
            let strength = v
                .as_f64()
                .filter(|s| (0.0..=1.0).contains(s))
                .ok_or("occlusion is true, false or a strength from 0 to 1")?;
            scene.occlusion = Some(Occlusion {
                strength,
                ..Occlusion::default()
            });
        }
    }
    match o.get("ground") {
        None | Some(Value::Null) | Some(Value::Bool(false)) => {}
        Some(Value::Bool(true)) => scene.ground = Some(Ground::default()),
        Some(g @ Value::Object(_)) => {
            let color = match g.get("color") {
                None | Some(Value::Null) => None,
                Some(c) => Some(rgb(c, "ground color")?),
            };
            // A material, like a part's, over the ground's colour.
            let base = Material::from_srgb8(
                color.map_or(255, |c| c[0]),
                color.map_or(255, |c| c[1]),
                color.map_or(255, |c| c[2]),
            );
            let material = match g.get("material") {
                None | Some(Value::Null) => None,
                Some(m) => Some(material(m, base, "ground.material", &mut tex)?),
            };
            scene.ground = Some(Ground {
                height: g.get("height").and_then(Value::as_f64),
                color,
                material,
            })
        }
        Some(_) => return Err("ground is true, false or {height?, color?, material?}".into()),
    }
    scene.clip_planes = clip_planes(o)?;
    scene.clip_mode = match o.get("clipMode").and_then(Value::as_str) {
        None if o.get("clipMode").is_none_or(Value::is_null) => ClipMode::Any,
        Some("any") => ClipMode::Any,
        Some("all") => ClipMode::All,
        _ => return Err(
            "clipMode is \"any\" (remove what is beyond any plane) or \"all\" (beyond every plane)"
                .into(),
        ),
    };
    match o.get("explode") {
        None | Some(Value::Null) => {}
        Some(v) => {
            let (factor, axes) = match v {
                Value::Number(n) => (n.as_f64().unwrap_or(0.0), "xyz".to_string()),
                Value::Object(m) => (
                    m.get("factor").and_then(Value::as_f64).unwrap_or(0.5),
                    m.get("axes")
                        .and_then(Value::as_str)
                        .unwrap_or("xyz")
                        .to_string(),
                ),
                _ => return Err("explode is a factor or {factor, axes: \"xyz\"}".into()),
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
        }
    }

    // Levels of detail last, on the placements as drawn (exploded).
    add_lods(&mut scene, o, doc, &part_items, &mut tex, &mut cards)?;
    if auto_lod {
        // Parts' levels come from the evaluator's cache; cards have none.
        mesh_lods.resize(scene.items.len(), None);
        scene.mesh_lods = mesh_lods;
    }
    match o.get("cull") {
        None | Some(Value::Null) | Some(Value::Bool(true)) => {}
        Some(Value::Bool(false)) => scene.cull = false,
        Some(_) => return Err("cull is true (default) or false".into()),
    }
    let (textures, missing_images) = tex.finish();
    scene.textures = textures;
    Ok(PartsScene {
        scene,
        cards,
        missing_images,
        parts: parts.len(),
        triangles,
        chord,
        kernel: solids.kernel_name(),
        fit: fit_option(o, camera.is_some())?,
    })
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use serde_json::json;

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
    fn camera_and_portal_options() {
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
        use crate::scene3d::{LightShape, DEFAULT_BULB_RADIUS};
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

    /// A small PNG: `w` x `h` pixels of `rgba`.
    pub(crate) fn png_bytes(w: u32, h: u32, rgba: [u8; 4]) -> Vec<u8> {
        let mut bytes = Vec::new();
        let mut enc = png::Encoder::new(&mut bytes, w, h);
        enc.set_color(png::ColorType::Rgba);
        enc.set_depth(png::BitDepth::Eight);
        let mut wr = enc.write_header().unwrap();
        let data: Vec<u8> = (0..w * h).flat_map(|_| rgba).collect();
        wr.write_image_data(&data).unwrap();
        drop(wr);
        bytes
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

    #[test]
    fn cards_entries_jitter_reproducibly_and_check_their_keys() {
        let c = json!({"texture": "t.png", "size": [300, 500], "points": [[0, 0], [1000, 0, 50]],
                       "jitter": 40, "seed": 7});
        let a = cards_entry(&c, "c").unwrap();
        let b = cards_entry(&c, "c").unwrap();
        assert_eq!(a.points, b.points);
        assert_eq!(a.points[1].z, 50.0);
        assert!(a
            .points
            .iter()
            .all(|p| p.x.abs() <= 1040.0 && p.y.abs() <= 40.0));
        assert_ne!(a.points[0], Point3::ORIGIN, "jitter moves it");
        assert_eq!(a.facing, Ok(CardFacing::CameraY));
        let fixed = cards_entry(
            &json!({"texture": "t.png", "size": [1, 1], "points": [],
                                         "facing": [0, 0, 2]}),
            "c",
        )
        .unwrap();
        assert_eq!(fixed.facing, Err(Vec3::Z));
        for (bad, says) in [
            (json!({"size": [1, 1], "points": []}), "texture"),
            (
                json!({"texture": "t.png", "size": [1], "points": []}),
                "size",
            ),
            (
                json!({"texture": "t.png", "size": [1, 1], "points": [[1]]}),
                "points[0]",
            ),
            (
                json!({"texture": "t.png", "size": [1, 1], "points": [], "facing": "up"}),
                "facing",
            ),
            (
                json!({"texture": "t.png", "size": [1, 1], "points": [], "spacing": 3}),
                "spacing",
            ),
        ] {
            let e = cards_entry(&bad, "c").err().unwrap();
            assert!(e.contains(says), "{bad}: {e}");
        }
    }

    #[test]
    fn cards_turn_toward_the_eye() {
        use crate::scene3d::{card_matrix, mat_vec};
        let at = crate::solid::types::Placement::translation(100.0, 0.0, 0.0);
        // Viewer up and off to +x +y: an upright card turns about z only.
        let eye = [1100.0, 1000.0, 3000.0, 1.0];
        let m = card_matrix(&at, CardFacing::CameraY, eye, Vec3::Z);
        let shown = mat_vec(&m, [0.0, -1.0, 0.0, 0.0]);
        let s = std::f64::consts::FRAC_1_SQRT_2;
        assert!(
            (shown[0] - s).abs() < 1e-12 && (shown[1] - s).abs() < 1e-12 && shown[2].abs() < 1e-12
        );
        assert_eq!(mat_vec(&m, [0.0, 0.0, 1.0, 0.0]), [0.0, 0.0, 1.0, 0.0]);
        assert_eq!(mat_vec(&m, [0.0, 0.0, 0.0, 1.0]), [100.0, 0.0, 0.0, 1.0]);
        // A full billboard faces the eye itself.
        let m = card_matrix(&at, CardFacing::Camera, eye, Vec3::Z);
        let shown = mat_vec(&m, [0.0, -1.0, 0.0, 0.0]);
        let toward = Vec3::new(1000.0, 1000.0, 3000.0).normalized().unwrap();
        assert!((Vec3::new(shown[0], shown[1], shown[2]) - toward).length() < 1e-12);
        // The mesh: bottom edge on the origin, facing -y, no edges.
        let mesh = card_mesh(300.0, 500.0, Vec3::new(0.0, -1.0, 0.0));
        let b = mesh.bounds.unwrap();
        assert_eq!(
            (b.min.x, b.max.x, b.min.z, b.max.z),
            (-150.0, 150.0, 0.0, 500.0)
        );
        assert!(mesh.sharp_edges.is_empty());
    }
}
