//! Reading plain values (numbers, colours, points) out of render options.

use serde_json::Value;

use crate::scene3d::srgb_to_linear;
use crate::solid::types::{Point3, Vec3};

pub(super) fn num(
    v: &Value,
    key: &str,
    what: &str,
    lo: f64,
    hi: f64,
) -> Result<Option<f64>, String> {
    match v.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(x) => x
            .as_f64()
            .filter(|f| f.is_finite() && (lo..=hi).contains(f))
            .map(Some)
            .ok_or_else(|| format!("{what}.{key} is a number from {lo} to {hi}")),
    }
}

pub(super) fn p3(v: &Value, what: &str) -> Result<Point3, String> {
    let a = v
        .as_array()
        .filter(|a| a.len() == 3)
        .ok_or_else(|| format!("{what} is [x, y, z]"))?;
    let f = |i: usize| a[i].as_f64().ok_or_else(|| format!("{what} is [x, y, z]"));
    Ok(Point3::new(f(0)?, f(1)?, f(2)?))
}

/// A direction, written like a point.
pub(super) fn v3(v: &Value, what: &str) -> Result<Vec3, String> {
    p3(v, what).map(|p| Vec3::new(p.x, p.y, p.z))
}

pub(super) fn rgb(v: &Value, what: &str) -> Result<[u8; 3], String> {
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
pub(super) fn hex_color(s: &str) -> Option<[u8; 3]> {
    let h = s.strip_prefix('#')?;
    if h.len() != 6 || !h.is_ascii() {
        return None;
    }
    let b = |i: usize| u8::from_str_radix(&h[i..i + 2], 16).ok();
    Some([b(0)?, b(2)?, b(4)?])
}

pub(super) fn linear(c: [u8; 3]) -> [f64; 3] {
    c.map(srgb_to_linear)
}
