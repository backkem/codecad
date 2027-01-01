//! The `cards` render option: flat images standing in the scene.

use std::ops::Range;
use std::sync::Arc;

use serde_json::Value;

use crate::scene3d::{
    card_mesh, pcg_hash, CardFacing, Mapping, Material, Scene3d, SceneItem, TextureSpace, Texturing,
};
use crate::solid::types::{Placement, Point3, Vec3};

use super::materials::material;
use super::textures::Textures;
use super::values::{num, v3};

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
        let h = |salt: u32| pcg_hash(seed ^ pcg_hash_pair(k as u32, salt)) as f64 / 4_294_967_296.0;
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
        Some(v @ Value::Array(_)) => Err(v3(v, &format!("{what}.facing"))
            .ok()
            .and_then(|n| n.normalized())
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
    pcg_hash(a ^ pcg_hash(b))
}

/// Add the `cards` option's cards to `scene`: one shared mesh per entry,
/// one item per card.
pub(super) fn add_cards(
    scene: &mut Scene3d,
    o: &Value,
    tex: &mut Textures<'_>,
) -> Result<usize, String> {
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
pub(super) fn add_cards_entry(
    scene: &mut Scene3d,
    c: &Value,
    what: &str,
    tex: &mut Textures<'_>,
    total: &mut usize,
) -> Result<Range<usize>, String> {
    let start = scene.items.len();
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
    let material = card_material(&e, image, what, tex)?;
    let (normal, facing) = match e.facing {
        Ok(f) => (Vec3::new(0.0, -1.0, 0.0), Some(f)),
        Err(n) => (n, None),
    };
    let mesh = Arc::new(card_mesh(w, h, normal));
    for p in e.points {
        scene.items.push(SceneItem {
            mesh: mesh.clone(),
            placement: Placement::translation(p.x, p.y, p.z),
            material,
            section: None,
            facing,
        });
    }
    Ok(start..scene.items.len())
}

/// The material of an entry's cards: their image over the whole card, with
/// the entry's own `material` on top.
fn card_material(
    e: &CardsEntry,
    image: u32,
    what: &str,
    tex: &mut Textures<'_>,
) -> Result<Material, String> {
    let base = Material {
        roughness: 0.8,
        texture: Some(Texturing {
            map: Some(image),
            mapping: Mapping::Planar(1),
            scale: e.size,
            offset: [0.5, 0.0],
            ..Texturing::default()
        }),
        ..Material::from_srgb8(255, 255, 255)
    };
    let Some(over) = &e.material else {
        return Ok(base);
    };
    let mut out = material(over, base, &format!("{what}.material"), tex)?;
    // The card's own image and placement stay.
    if let (Some(mut t), Some(b)) = (out.texture, base.texture) {
        t.map = b.map;
        t.mapping = b.mapping;
        t.scale = b.scale;
        t.offset = b.offset;
        t.space = TextureSpace::Part;
        t.rotation = 0.0;
        out.texture = Some(t);
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use crate::scene3d::{card_matrix, mat_vec};

    use super::*;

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
        let at = Placement::translation(100.0, 0.0, 0.0);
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
