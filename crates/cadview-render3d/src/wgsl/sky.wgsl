// What surrounds the scene, seen along a direction. Included after
// `scene.wgsl`.

// ── Environment (cadview_core::scene3d::Environment::radiance) ─────────

fn dome(d: vec3<f32>) -> vec3<f32> {
    if (d.z >= 0.0) {
        return mix(g.horizon.rgb, g.zenith.rgb, sqrt(min(d.z, 1.0)));
    }
    return g.nadir.rgb;
}

fn in_sun(d: vec3<f32>) -> bool {
    return (g.params.z & 2u) != 0u && dot(d, g.sun_dir.xyz) >= g.sun_dir.w;
}

// ── The studio sweep ───────────────────────────────────────────────────

// The backdrop seen directly (by the camera, or in a mirror or through
// glass) toward d: the dome, except just above the horizon, where it
// blends up from the open ground's own radiance, as a studio floor curves
// up into the wall, so the floor meets the backdrop without a line. Light
// that reaches surfaces from the dome is not changed.
fn backdrop(d: vec3<f32>) -> vec3<f32> {
    let c = dome(d);
    if ((g.params.z & 16u) == 0u || d.z < 0.0) {
        return c;
    }
    let t = clamp(d.z / max(g.sweep.w, 1e-6), 0.0, 1.0);
    return mix(g.sweep.rgb, c, t * t * (3.0 - 2.0 * t));
}

// Aerial haze: the share of the horizon colour in ground seen directly at
// distance t (Environment::haze).
fn haze(t: f32) -> f32 {
    return 1.0 - exp(-t / g.misc.y);
}
