//! GPU evidence for the realtime render, measured against closed forms:
//! sun, dome and lamps, penumbras, occlusion, bounced light, leaks, and that
//! a frame depends on the scene and camera only. Every test prints SKIPPED
//! and passes when the machine has no GPU adapter.

use cadview_core::lod::LodGroup;
use cadview_core::scene3d::LUX;
use cadview_core::scene3d::{
    card_mesh, shapes, spot_falloff, srgb_to_linear, Camera3d, Environment, Ground, Image, Light,
    LightFrame, LightShape, Mapping, Material, NamedView, Projection, Scene3d, SceneItem, Sun,
    Texturing,
};
use cadview_core::solid::{Placement, Point3, Vec3};
use cadview_render3d::{
    render_png, render_realtime_radiance, render_rgba, Quality, Render3dError, RenderOptions3d,
};
use std::f64::consts::PI;
use std::sync::Arc;

fn skip(test: &str, e: &Render3dError) -> bool {
    match e {
        Render3dError::Gpu(m) if m.contains("no GPU adapter") => {
            eprintln!("SKIPPED {test}: {m}");
            true
        }
        _ => false,
    }
}

/// Keep `r` as a PNG when CODECAD_REALTIME_OUT names a folder.
fn keep(name: &str, r: &Lin) {
    if let Ok(dir) = std::env::var("CODECAD_REALTIME_OUT") {
        let rgba: Vec<u8> = (r.px.iter())
            .flat_map(|v| {
                let c = cadview_core::scene3d::encode_srgb(v.clamp(0.0, 1.0));
                [c, c, c, 255]
            })
            .collect();
        let png = cadview_render::encode_png(&rgba, r.w, rgba.len() as u32 / 4 / r.w).unwrap();
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(std::path::Path::new(&dir).join(format!("{name}.png")), png).unwrap();
    }
}

/// Linear radiance (mean of the channels), `w` to a row.
struct Lin {
    px: Vec<f64>,
    w: u32,
}

impl Lin {
    /// Mean of the 3 x 3 pixels about (x, y).
    fn at(&self, (x, y): (u32, u32)) -> f64 {
        let mut sum = 0.0;
        for dy in 0..3 {
            for dx in 0..3 {
                sum += self.px[((y + dy - 1) * self.w + x + dx - 1) as usize];
            }
        }
        sum / 9.0
    }

    /// At (x, y) in pixels from the image's corner, between the centres of
    /// the four pixels around.
    fn between(&self, (x, y): (f64, f64)) -> f64 {
        let (u, v) = (x - 0.5, y - 0.5);
        let (i, j) = (u.floor(), v.floor());
        let at = |di: f64, dj: f64| {
            let share = (1.0 - (u - i - di).abs()) * (1.0 - (v - j - dj).abs());
            share * self.px[((j + dj) * f64::from(self.w) + i + di) as usize]
        };
        at(0.0, 0.0) + at(1.0, 0.0) + at(0.0, 1.0) + at(1.0, 1.0)
    }
}

fn linear(test: &str, scene: &Scene3d, w: u32, h: u32) -> Option<Lin> {
    match render_realtime_radiance(scene, &opts(w, h)) {
        Ok(px) => {
            let px = (px.iter())
                .map(|p| (f64::from(p[0]) + f64::from(p[1]) + f64::from(p[2])) / 3.0)
                .collect();
            let r = Lin { px, w };
            keep(test, &r);
            Some(r)
        }
        Err(e) if skip(test, &e) => None,
        Err(e) => panic!("{test}: {e}"),
    }
}

/// The camera as the scene places it.
fn opts(w: u32, h: u32) -> RenderOptions3d {
    RenderOptions3d {
        size: [w, h],
        quality: Quality::Realtime,
        fit: false,
        ..Default::default()
    }
}

/// A Lambert surface with albedo `rho` and no specular reflection.
fn lambert(rho: f64) -> Material {
    Material {
        base_color: [rho; 3],
        roughness: 1.0,
        ior: 1.0,
        ..Material::default()
    }
}

fn env(sky: f64, sun: Option<Sun>) -> Environment {
    Environment {
        zenith: [sky; 3],
        horizon: [sky; 3],
        ground: [0.0; 3],
        sun,
        intensity: 1.0,
        sweep: false,
        haze: 0.0,
    }
}

fn sun(direction: Vec3, angle_deg: f64, irradiance: f64) -> Option<Sun> {
    Some(Sun {
        direction,
        frame: LightFrame::World,
        angle_deg,
        irradiance,
        color: [1.0; 3],
    })
}

fn lit_by(environment: Environment) -> Scene3d {
    Scene3d {
        environment,
        edges: None,
        occlusion: None,
        ..Scene3d::default()
    }
}

/// An orthographic view from above, `height` mm of it in the image, about
/// `target`.
fn from_above(target: Point3, height: f64) -> Camera3d {
    let mut c = Camera3d::new(NamedView::Top, Projection::Orthographic);
    c.target = target;
    c.distance = 0.5 * height / (0.5 * c.fov_y).tan();
    c
}

/// The pixel that shows `p`.
fn pixel(scene: &Scene3d, w: u32, h: u32, p: Point3) -> (u32, u32) {
    let (x, y) = project(scene, w, h, p);
    (x as u32, y as u32)
}

/// Where the image shows `p`, in pixels from its corner.
fn project(scene: &Scene3d, w: u32, h: u32, p: Point3) -> (f64, f64) {
    let frame = cadview_core::scene3d::build_frame(scene, w, h);
    let q = cadview_core::scene3d::mat_vec(&frame.view_projection, [p.x, p.y, p.z, 1.0]);
    let x = (0.5 + 0.5 * q[0] / q[3]) * f64::from(w);
    let y = (0.5 - 0.5 * q[1] / q[3]) * f64::from(h);
    (x, y)
}

fn cuboid(s: &mut Scene3d, lo: [f64; 3], hi: [f64; 3], m: Material) {
    let p = |v: [f64; 3]| Point3::new(v[0], v[1], v[2]);
    s.add_mesh(&shapes::cuboid(p(lo), p(hi)), Placement::IDENTITY, m);
}

fn check(what: &str, got: f64, want: f64, tol: f64) {
    eprintln!(
        "{what}: {got:.5}, closed form {want:.5} ({:+.2} %)",
        (got - want) / want * 100.0
    );
    assert!((got - want).abs() <= tol * want, "{what}: {got} for {want}");
}

/// A Lambert plate tilted by beta under a uniform upper hemisphere reflects
/// `rho L (1 + cos beta) / 2`; under a small sun of irradiance E at theta
/// from its normal `rho E cos(theta) / pi`. Within 2 %.
#[test]
fn plates_match_closed_form_irradiance() {
    let test = "plates_match_closed_form_irradiance";
    let rho = 0.5;
    let plate = |env: Environment, beta: f64| {
        let n = Vec3::new(0.0, -beta.sin(), beta.cos());
        let mut s = lit_by(env);
        s.add_mesh(
            &shapes::cuboid(
                Point3::new(-50.0, -50.0, -0.5),
                Point3::new(50.0, 50.0, 0.0),
            ),
            Placement::axis_angle(Vec3::X, beta, Vec3::new(0.0, 0.0, 0.0)),
            lambert(rho),
        );
        s.camera = from_above(Point3::ORIGIN, 60.0);
        s.camera.pitch = n.z.asin();
        s.camera.yaw = (-1500.0f64).atan2(1400.0);
        s
    };
    for deg in [0.0f64, 30.0, 60.0, 90.0] {
        let b = deg.to_radians();
        let Some(r) = linear(test, &plate(env(1.0, None), b), 64, 64) else {
            return;
        };
        let want = rho * (1.0 + b.cos()) / 2.0;
        check(&format!("dome, tilt {deg} deg"), r.at((32, 32)), want, 0.02);
    }
    for deg in [0.0f64, 60.0] {
        let t = deg.to_radians();
        let e = env(0.0, sun(Vec3::new(t.sin(), 0.0, t.cos()), 0.53, 2.0));
        let r = linear(test, &plate(e, 0.0), 64, 64).unwrap();
        let want = rho * 2.0 * t.cos() / PI;
        check(&format!("sun at {deg} deg"), r.at((32, 32)), want, 0.02);
    }
}

/// The edge of a board 100 mm above the ground, under a sun straight above
/// as wide as the studio's key light: across the penumbra the ground gets
/// the share of the sun's disc that clears the edge, a circle's segment.
#[test]
fn a_penumbra_has_the_width_and_shape_of_the_sun() {
    let test = "a_penumbra_has_the_width_and_shape_of_the_sun";
    let (h, angle) = (100.0, 16.0f64);
    let mut s = lit_by(env(0.0, sun(Vec3::Z, angle, 2.0)));
    cuboid(
        &mut s,
        [-400.0, -200.0, h],
        [0.0, 200.0, h + 1.0],
        lambert(0.0),
    );
    s.ground = Some(Ground {
        height: Some(0.0),
        color: Some([230; 3]),
        ..Ground::default()
    });
    s.camera = from_above(Point3::new(0.0, 0.0, 0.0), 80.0);
    // From below the board nothing hides the ground; from above the board
    // would, so look at the open side only, and at the far end past it.
    let Some(r) = linear(test, &s, 160, 160) else {
        return;
    };
    let open = srgb_to_linear(230) * 2.0 / PI;
    let radius = h * (0.5 * angle).to_radians().tan();
    for x in [1.0, 3.0, 6.0, 9.0, 12.0, 16.0, 25.0] {
        let u = (x / radius).min(1.0);
        // The disc's share on the lit side of a chord at -u.
        let share = 0.5 + (u * (1.0 - u * u).sqrt() + u.asin()) / PI;
        let got = r.at(pixel(&s, 160, 160, Point3::new(x, 0.0, 0.0))) / open;
        eprintln!("{x} mm from the edge: {got:.3}, closed form {share:.3}");
        assert!((got - share).abs() <= 0.03, "{x} mm: {got} for {share}");
    }
}

/// The share of a hemisphere (cosine weighted) that a parallel rectangle
/// a x b hides from a point straight under its corner, c below it.
fn corner_factor(a: f64, b: f64, c: f64) -> f64 {
    let (x, y) = (a / c, b / c);
    let (p, q) = ((1.0 + x * x).sqrt(), (1.0 + y * y).sqrt());
    (x / p * (y / p).atan() + y / q * (x / q).atan()) / (2.0 * PI)
}

/// A black board over a grey block hides a part of a uniform sky that has a
/// closed form. Within 1.5 % of the open block.
#[test]
fn a_board_hides_its_share_of_the_sky() {
    let test = "a_board_hides_its_share_of_the_sky";
    let (rho, half, c) = (0.6, 100.0, 60.0);
    let mut s = lit_by(env(1.0, None));
    cuboid(
        &mut s,
        [-400.0, -400.0, -10.0],
        [400.0, 400.0, 0.0],
        lambert(rho),
    );
    cuboid(
        &mut s,
        [-half, -half, c],
        [half, half, c + 1.0],
        lambert(0.0),
    );
    // Level with the gap, looking a little down.
    s.camera = from_above(Point3::ORIGIN, 400.0);
    s.camera.pitch = 20f64.to_radians();
    let Some(r) = linear(test, &s, 240, 240) else {
        return;
    };
    for y in [-20.0, -60.0, -95.0, -105.0, -140.0, -200.0] {
        // Four rectangles that meet above the point.
        let strip = |to: f64| to.signum() * corner_factor(half, to.abs(), c);
        let hidden = 2.0 * (strip(half - y) - strip(-half - y));
        let got = r.at(pixel(&s, 240, 240, Point3::new(0.0, y, 0.0)));
        let want = rho * (1.0 - hidden);
        eprintln!("at y {y}: {got:.5}, closed form {want:.5}");
        assert!((got - want).abs() <= 0.015 * rho, "at y {y}");
    }
}

/// Six boards of 18 mm, butted into a closed box of `size` inside.
fn closed_box(s: &mut Scene3d, size: [f64; 3], m: Material) {
    let t = 18.0;
    let [x, y, z] = size;
    for (lo, hi) in [
        ([-t, -t, -t], [x + t, y + t, 0.0]),
        ([-t, -t, z], [x + t, y + t, z + t]),
        ([-t, -t, 0.0], [0.0, y + t, z]),
        ([x, -t, 0.0], [x + t, y + t, z]),
        ([0.0, -t, 0.0], [x, 0.0, z]),
        ([0.0, y, 0.0], [x, y + t, z]),
    ] {
        cuboid(s, lo, hi, m);
    }
}

fn inside(size: [f64; 3]) -> Camera3d {
    let mut c = Camera3d::new(NamedView::Front, Projection::Perspective);
    c.target = Point3::new(0.5 * size[0], 0.5 * size[1], 0.5 * size[2]);
    c.distance = 0.3 * size[1];
    c.yaw = -1.1;
    c.pitch = 0.3;
    c.fov_y = 80f64.to_radians();
    c
}

/// No light gets through a board of 18 mm, nor through the joints between
/// boards: a closed box under a bright sky and sun is black inside, a
/// cupboard as well as a hall whose light cells are wider than the boards.
#[test]
fn a_closed_box_is_dark_inside() {
    let test = "a_closed_box_is_dark_inside";
    for size in [[1200.0, 1000.0, 800.0], [7000.0, 6000.0, 3000.0]] {
        let mut s = lit_by(env(1.0, sun(Vec3::new(0.3, -0.5, 1.0), 16.0, 3.0)));
        closed_box(&mut s, size, lambert(0.8));
        s.ground = Some(Ground::default());
        s.camera = inside(size);
        let Some(r) = linear(test, &s, 160, 120) else {
            return;
        };
        let worst = r.px.iter().copied().fold(0.0, f64::max);
        // Open surfaces of the box are at about 1.
        eprintln!("{size:?}: the brightest pixel {worst:.5}");
        assert!(worst < 1e-3, "{worst}");
    }
}

/// A closed box whose walls glow with radiance e and reflect rho of what
/// they receive is at e / (1 - rho) everywhere: every bounce counted, none
/// twice.
#[test]
fn bounces_add_up_in_a_glowing_box() {
    let test = "bounces_add_up_in_a_glowing_box";
    let size = [1200.0, 1000.0, 800.0];
    let (e, rho) = (0.2, 0.5);
    let mut s = lit_by(env(0.0, None));
    closed_box(
        &mut s,
        size,
        Material {
            emission: [e; 3],
            ..lambert(rho)
        },
    );
    s.camera = inside(size);
    let Some(r) = linear(test, &s, 160, 120) else {
        return;
    };
    let want = e / (1.0 - rho);
    let (lo, hi) = (r.px.iter()).fold((f64::MAX, 0.0f64), |(a, b), v| (a.min(*v), b.max(*v)));
    let off = (r.px.iter())
        .filter(|v| (*v - want).abs() > 0.03 * want)
        .count();
    eprintln!("{lo:.4} to {hi:.4}, closed form {want:.4}; {off} pixels off by over 3 %");
    assert!(off == 0, "{off}");
}

/// White metal, smooth and brushed, in a uniform white surrounding loses
/// little: one reflection of GGX at these roughnesses keeps over 95 %.
#[test]
fn metal_keeps_the_light_of_a_uniform_sky() {
    let test = "metal_keeps_the_light_of_a_uniform_sky";
    for roughness in [0.05, 0.3] {
        let mut s = lit_by(Environment::uniform([1.0; 3]));
        s.add_mesh(
            &shapes::sphere(50.0, 32, 64),
            Placement::IDENTITY,
            Material {
                base_color: [1.0; 3],
                metallic: 1.0,
                roughness,
                ..Material::default()
            },
        );
        s.camera = from_above(Point3::ORIGIN, 90.0);
        let Some(r) = linear(test, &s, 64, 64) else {
            return;
        };
        let (a, b) = (r.at((32, 32)), r.at((20, 24)));
        eprintln!("roughness {roughness}: {a:.4}, {b:.4}");
        assert!((0.95..=1.01).contains(&a) && (0.95..=1.01).contains(&b));
    }
}

fn studio() -> Scene3d {
    let mut s = Scene3d {
        environment: Environment::studio(),
        ground: Some(Ground::default()),
        edges: None,
        occlusion: None,
        ..Scene3d::default()
    };
    s.add_mesh(
        &shapes::block_with_pocket(200.0, 120.0, 80.0, 60.0),
        Placement::IDENTITY,
        Material::from_srgb8(180, 90, 60),
    );
    s.add_mesh(
        &shapes::sphere(30.0, 24, 48),
        Placement::translation(260.0, 40.0, 30.0),
        Material {
            metallic: 1.0,
            roughness: 0.3,
            ..Material::from_srgb8(200, 200, 205)
        },
    );
    s.camera = Camera3d::new(NamedView::Isometric, Projection::Orthographic);
    s.fit_camera(1.5);
    s
}

/// The same scene and camera give the same bytes, also after other cameras
/// (the studio's key light turns with them) and other scenes.
#[test]
fn a_frame_depends_on_the_scene_and_camera_only() {
    let test = "a_frame_depends_on_the_scene_and_camera_only";
    let s = studio();
    let shot = |s: &Scene3d| render_rgba(s, &opts(120, 80));
    let first = match shot(&s) {
        Ok(r) => r,
        Err(e) if skip(test, &e) => return,
        Err(e) => panic!("{test}: {e}"),
    };
    assert_eq!(first.rgba, shot(&s).unwrap().rgba, "twice");
    let mut turned = s.clone();
    turned.camera.yaw += 0.7;
    assert_ne!(first.rgba, shot(&turned).unwrap().rgba);
    assert_eq!(first.rgba, shot(&s).unwrap().rgba, "after an orbit");
    let mut other = s.clone();
    other.items.pop();
    shot(&other).unwrap();
    assert_eq!(first.rgba, shot(&s).unwrap().rgba, "after another scene");
}

/// A card with a colour map: the opaque half shows its texel, the
/// transparent half neither hides nor shades the ground.
#[test]
fn textures_and_alpha_holes() {
    let test = "textures_and_alpha_holes";
    let mut s = lit_by(env(0.1, sun(Vec3::Z, 1.0, 2.0)));
    let (l, r) = ([20, 20, 20, 255], [255, 255, 255, 0]);
    s.textures = vec![Arc::new(Image {
        width: 4,
        height: 1,
        rgba: [l, l, r, r].concat(),
    })];
    s.items.push(SceneItem {
        mesh: Arc::new(card_mesh(100.0, 100.0, Vec3::Z)),
        placement: Placement::translation(0.0, -50.0, 50.0),
        material: Material {
            roughness: 1.0,
            ior: 1.0,
            texture: Some(Texturing {
                map: Some(0),
                mapping: Mapping::Planar(2),
                scale: [100.0, 100.0],
                offset: [0.5, 0.0],
                ..Texturing::default()
            }),
            ..Material::from_srgb8(255, 255, 255)
        },
        section: None,
        facing: None,
    });
    s.ground = Some(Ground {
        height: Some(0.0),
        color: Some([230; 3]),
        ..Ground::default()
    });
    s.camera = from_above(Point3::ORIGIN, 400.0);
    let Some(r) = linear(test, &s, 200, 200) else {
        return;
    };
    let at = |x: f64| r.at(pixel(&s, 200, 200, Point3::new(x, 0.0, 0.0)));
    let light = 0.1 + 2.0 / PI;
    check("open ground", at(150.0), srgb_to_linear(230) * light, 0.02);
    // The card's other half is nearly black, so it sends no light back.
    check(
        "through the hole",
        at(25.0),
        srgb_to_linear(230) * light,
        0.03,
    );
    check("the card", at(-25.0), srgb_to_linear(20) * light, 0.02);
}

/// A cut face shows the section colour in the light that falls on it, and
/// what was cut away is gone, its shadow included.
#[test]
fn a_cut_face_takes_open_light() {
    let test = "a_cut_face_takes_open_light";
    let mut s = lit_by(env(0.5, sun(Vec3::Z, 1.0, 1.0)));
    cuboid(
        &mut s,
        [-50.0, -50.0, 0.0],
        [50.0, 50.0, 100.0],
        lambert(0.5),
    );
    s.items[0].section = Some([150; 3]);
    s.clip_planes = vec![cadview_core::scene3d::ClipPlane {
        point: Point3::new(0.0, 0.0, 40.0),
        normal: Vec3::Z,
    }];
    s.camera = from_above(Point3::ORIGIN, 80.0);
    let Some(r) = linear(test, &s, 64, 64) else {
        return;
    };
    check(
        "cut face",
        r.at((32, 32)),
        srgb_to_linear(150) * (0.5 + 1.0 / PI),
        0.02,
    );
}

/// Glass and lamps are not finished, but draw.
#[test]
fn glass_and_lamps_render() {
    let test = "glass_and_lamps_render";
    let mut s = studio();
    s.add_mesh(
        &shapes::sphere(20.0, 16, 32),
        Placement::translation(-60.0, -60.0, 20.0),
        Material {
            transmission: 1.0,
            roughness: 0.0,
            ..Material::from_srgb8(255, 255, 255)
        },
    );
    s.lights.push(Light {
        shape: LightShape::Point {
            position: Point3::new(0.0, 0.0, 200.0),
        },
        color: [1.0; 3],
        power: 100.0,
        radius: 5.0,
    });
    match render_png(&s, &opts(96, 64)) {
        Ok(r) => {
            let l = r.realtime.expect("a realtime render");
            eprintln!("{} cells, {} nodes", l.cells, l.nodes);
            assert!(l.nodes > 0 && l.nodes < 200_000);
        }
        Err(e) if skip(test, &e) => {}
        Err(e) => panic!("{test}: {e}"),
    }
}

// ── Lamps ──────────────────────────────────────────────────────────────

/// A white light of radiant intensity `i` in every direction (or along its
/// axis, for a spot of full opening `spot` that fades over all of it).
fn lamp(at: [f64; 3], i: f64, radius: f64, spot: Option<f64>) -> Light {
    let position = Point3::new(at[0], at[1], at[2]);
    let (shape, omega) = match spot {
        None => (LightShape::Point { position }, 4.0 * PI),
        Some(angle_deg) => {
            // Falls off by smoothstep of the cosine from the axis out.
            let co = (0.5 * angle_deg).to_radians().cos();
            (
                LightShape::Spot {
                    position,
                    direction: Vec3::new(0.0, 0.0, -1.0),
                    angle_deg,
                    blend: 1.0,
                },
                2.0 * PI * 0.5 * (1.0 - co),
            )
        }
    };
    Light {
        shape,
        color: [1.0; 3],
        power: i * omega / (LUX * 1e6),
        radius,
    }
}

/// A table under lamps alone, seen from the +X side, past the lamps (which
/// show as glowing balls).
fn table(lights: Vec<Light>, rho: f64) -> Scene3d {
    let mut s = lit_by(env(0.0, None));
    cuboid(
        &mut s,
        [-1000.0, -1000.0, -20.0],
        [1000.0, 1000.0, 0.0],
        lambert(rho),
    );
    s.camera = from_above(Point3::ORIGIN, 1600.0);
    s.camera.yaw = 0.0;
    s.camera.pitch = 0.75;
    s.lights = lights;
    s
}

/// `rho I cos / (pi d^2)` under a lamp, and that times the falloff under a
/// spot. Within 1 %.
#[test]
fn lamps_match_the_inverse_square_law() {
    let test = "lamps_match_the_inverse_square_law";
    let (rho, h, i) = (0.5, 800.0, 2.0e6);
    for spot in [None, Some(100.0)] {
        let s = table(vec![lamp([0.0, 0.0, h], i, 5.0, spot)], rho);
        let Some(r) = linear(test, &s, 120, 120) else {
            return;
        };
        for x in [0.0, 300.0, 600.0] {
            let d2 = h * h + x * x;
            let c = h / d2.sqrt();
            let f = spot.map_or(1.0, |a| spot_falloff(c, (0.5 * a).to_radians().cos(), 1.0));
            let got = r.between(project(&s, 120, 120, Point3::new(x, 0.0, 0.0)));
            let want = rho * i * f * c / (PI * d2);
            check(&format!("{spot:?} at {x} mm"), got, want, 0.01);
        }
    }
}

/// Bulbs of a string add up: with a shadow map each, and in groups that the
/// nodes see.
#[test]
fn a_string_is_the_sum_of_its_bulbs() {
    let test = "a_string_is_the_sum_of_its_bulbs";
    let (rho, h) = (0.5, 500.0);
    for bulbs in [5, 41] {
        let spacing = 1000.0 / (bulbs - 1) as f64;
        let i = 1.0e6 / bulbs as f64;
        let mut string = lamp([0.0; 3], i, 4.0, None);
        string.shape = LightShape::String {
            path: vec![Point3::new(-500.0, 0.0, h), Point3::new(500.0, 0.0, h)],
            spacing: spacing * (1.0 - 1e-9),
            sag: 0.0,
        };
        let s = table(vec![string], rho);
        let Some(r) = linear(test, &s, 120, 120) else {
            return;
        };
        for (x, y) in [(0.0, 0.0), (400.0, 300.0)] {
            let e: f64 = (0..bulbs)
                .map(|k| {
                    let dx = -500.0 + spacing * k as f64 - x;
                    let d2 = dx * dx + y * y + h * h;
                    i * h / (d2 * d2.sqrt())
                })
                .sum();
            let px = pixel(&s, 120, 120, Point3::new(x, y, 0.0));
            check(
                &format!("{bulbs} bulbs, ({x}, {y})"),
                r.at(px),
                rho * e / PI,
                0.02,
            );
        }
    }
}

/// The share of a disc of radius 1 on one side of a line at distance `t`.
fn segment(t: f64) -> f64 {
    let t = t.clamp(-1.0, 1.0);
    (t.acos() - t * (1.0 - t * t).sqrt()) / PI
}

/// The edge of a board between a glowing sphere and the table: across the
/// penumbra the table gets the share of the sphere's disc that clears the
/// edge.
#[test]
fn a_lamps_penumbra_follows_its_radius() {
    let test = "a_lamps_penumbra_follows_its_radius";
    let (h, edge, i) = (1000.0, 250.0, 1.0e6);
    for radius in [10.0, 40.0] {
        let mut s = table(vec![lamp([0.0, 0.0, h], i, radius, None)], 0.5);
        cuboid(
            &mut s,
            [-900.0, -900.0, edge],
            [0.0, 900.0, edge + 2.0],
            lambert(0.0),
        );
        s.camera.distance *= 0.05;
        let Some(r) = linear(test, &s, 160, 160) else {
            return;
        };
        // Half the penumbra on the table.
        let half = radius * edge / (h - edge);
        for k in [0.1, 0.3, 0.6, 0.9, 1.3] {
            let x = k * half;
            if x < 1.0 {
                continue;
            }
            let px = pixel(&s, 160, 160, Point3::new(x, 0.0, 0.0));
            let got = r.at(px) / (0.5 * i / (PI * h * h));
            let want = segment(-k);
            eprintln!("radius {radius}, {x:.1} mm out: {got:.3}, closed form {want:.3}");
            assert!((got - want).abs() < 0.05, "{got} for {want}");
        }
    }
}

/// A lamp in an open black shade lights a wall above and below the shade,
/// with the penumbra of its two rims, and nothing in between. The shade's
/// wall runs toward the lamp, which is the hard case for a shadow map: at
/// the dark end of the lower penumbra 4 % of the full light is too much.
#[test]
fn a_shade_opens_up_and_down() {
    let test = "a_shade_opens_up_and_down";
    let (i, rho, radius, wall) = (1.0e6, 0.5, 30.0, 480.0);
    let (half, top, bottom) = (150.0, 160.0, -140.0);
    let mut s = lit_by(env(0.0, None));
    s.lights = vec![lamp([0.0; 3], i, radius, None)];
    let black = lambert(0.0);
    for side in [-1.0, 1.0] {
        let at = |v: f64| (v * side, (v + 4.0) * side);
        let (a, b) = at(half);
        let (a, b) = (f64::min(a, b), f64::max(a, b));
        cuboid(
            &mut s,
            [a, -half - 4.0, bottom],
            [b, half + 4.0, top],
            black,
        );
        cuboid(&mut s, [-half, a, bottom], [half, b, top], black);
    }
    let w = lambert(rho);
    cuboid(
        &mut s,
        [-wall - 50.0, -900.0, -900.0],
        [-wall, 900.0, 900.0],
        w,
    );
    s.camera = from_above(Point3::new(-wall, 0.0, 0.0), 1800.0);
    s.camera.yaw = 0.0;
    s.camera.pitch = 0.0;
    // Past the shade.
    s.camera.projection = Projection::Perspective;
    s.camera.distance = 1200.0;
    s.camera.yaw = 0.9;
    s.camera.fov_y = 1.4;
    let Some(r) = linear(test, &s, 200, 200) else {
        return;
    };
    let mut worst: f64 = 0.0;
    for k in -32..=32 {
        let z = 25.0 * f64::from(k);
        let d = (wall * wall + z * z).sqrt();
        // How far the line from the wall to the lamp's centre clears the
        // rim (at the shade's outside), in radii of the lamp seen past it.
        let rim = |rim: f64| {
            let u = half / wall;
            // Height of the line to the lamp's centre over the rim, scaled
            // from the rim's distance to the lamp's.
            (z * u - rim) / (1.0 - u) * (wall / d) / radius
        };
        let share = if z > 0.0 {
            segment(-rim(top))
        } else {
            segment(rim(bottom))
        };
        let want = rho * i * wall / (d * d * d) / PI * share;
        let got = r.between(project(&s, 200, 200, Point3::new(-wall, 0.0, z)));
        eprintln!("z {z:6}: {got:.4}, closed form {want:.4}");
        worst = worst.max((got - want).abs());
    }
    assert!(worst < 0.015, "{worst}");
}

/// A post behind a lamp that stands on a post of its own: the lamp's housing,
/// close to it, must not hide from the search what stands farther off. The
/// shadow of the far post is black all along, and as wide as the lines past
/// its sides say.
#[test]
fn a_post_shades_the_lamp_of_the_next_one() {
    let test = "a_post_shades_the_lamp_of_the_next_one";
    let (i, rho) = (1.0e6, 0.5);
    let mut s = lit_by(env(0.0, None));
    cuboid(
        &mut s,
        [-1500.0, -1500.0, -20.0],
        [1500.0, 1500.0, 0.0],
        lambert(rho),
    );
    let black = lambert(0.0);
    let post = |s: &mut Scene3d, x: f64, half: f64, top: f64, foot: f64| {
        let (lo, hi) = ([x - half, -half, foot], [x + half, half, top]);
        cuboid(s, lo, hi, black);
    };
    // The lamp between a body and a cap, and a post a metre off.
    post(&mut s, -800.0, 50.0, 520.0, 0.0);
    post(&mut s, -800.0, 60.0, 640.0, 600.0);
    post(&mut s, 200.0, 50.0, 640.0, 0.0);
    s.lights = vec![lamp([-800.0, 0.0, 560.0], i, 12.0, None)];
    s.camera = from_above(Point3::new(300.0, 0.0, 0.0), 1500.0);
    let Some(r) = linear(test, &s, 200, 200) else {
        return;
    };
    for x in [300.0, 500.0, 700.0, 900.0] {
        let d2: f64 = 560.0 * 560.0 + (x + 800.0) * (x + 800.0);
        let open = rho * i * 560.0 / (PI * d2.powf(1.5));
        let at = |y: f64| r.between(project(&s, 200, 200, Point3::new(x, y, 0.0))) / open;
        // The line past the post's near side, from the lamp's middle.
        let side = 50.0 * (x + 800.0) / 950.0;
        let beside = at(side + 60.0) * (d2 + (side + 60.0).powi(2)).powf(1.5) / d2.powf(1.5);
        eprintln!(
            "x {x}: {:.4} in the shadow, {:.4} at its edge, {beside:.4} beside it",
            at(0.0),
            at(side)
        );
        assert!(at(0.0) < 0.01 && at(0.8 * side) < 0.02, "x {x}");
        assert!((beside - 1.0).abs() < 0.02, "x {x}");
    }
}

/// A lamp in a closed round drum of 4 mm: black from outside, its outline
/// included.
#[test]
fn no_light_shows_on_the_outline_of_a_drum() {
    let test = "no_light_shows_on_the_outline_of_a_drum";
    let mut s = lit_by(env(0.0, None));
    let w = lambert(0.8);
    let mut drum = shapes::cylinder(200.0, 300.0, 45);
    let inner = shapes::cylinder(196.0, 292.0, 45);
    let first = drum.positions.len() as u32;
    (drum.positions).extend((inner.positions.iter()).map(|p| Point3::new(p.x, p.y, p.z + 4.0)));
    (drum.triangles)
        .extend((inner.triangles.iter()).map(|t| [t[0], t[2], t[1]].map(|i| i + first)));
    s.add_mesh(&drum, Placement::IDENTITY, w);
    // Something far away, so that the light cells are as large as a room's.
    for x in [-3000.0, 3000.0] {
        cuboid(&mut s, [x, 0.0, 0.0], [x + 50.0, 50.0, 50.0], w);
    }
    s.lights = vec![lamp([0.0, 0.0, 150.0], 1.0e7, 30.0, None)];
    s.camera = Camera3d::new(NamedView::Front, Projection::Perspective);
    s.camera.target = Point3::new(0.0, 0.0, 150.0);
    s.camera.distance = 2000.0;
    s.camera.fov_y = 0.4;
    let Some(r) = linear(test, &s, 240, 160) else {
        return;
    };
    let lit: Vec<(usize, f64)> = (r.px.iter().copied().enumerate())
        .filter(|(_, v)| *v > 1e-4)
        .map(|(i, v)| (i, (v * 1e3).round() / 1e3))
        .collect();
    eprintln!("{} lit pixels {:?}", lit.len(), &lit[..lit.len().min(12)]);
    assert!(lit.is_empty());
}

/// A lamp inside a glass box reaches the table through its floor: twice
/// `1 - F` of normal incidence, and the glass's own tint once.
#[test]
fn a_lamp_shines_through_its_glass() {
    let test = "a_lamp_shines_through_its_glass";
    let (h, i, rho) = (800.0, 1.0e6, 0.5);
    let mut s = table(vec![lamp([0.0, 0.0, h], i, 10.0, None)], rho);
    let glass = Material {
        base_color: [0.8; 3],
        transmission: 1.0,
        roughness: 0.0,
        ior: 1.5,
        ..Material::default()
    };
    for (lo, hi) in [(h - 60.0, h - 56.0), (h + 56.0, h + 60.0)] {
        cuboid(&mut s, [-60.0, -60.0, lo], [60.0, 60.0, hi], glass);
    }
    let Some(r) = linear(test, &s, 120, 120) else {
        return;
    };
    let px = pixel(&s, 120, 120, Point3::ORIGIN);
    let want = rho * i / (PI * h * h) * 0.96 * 0.96 * 0.8;
    check("under the glass", r.at(px), want, 0.02);
}

/// A large glowing panel, sampled from the nodes: below its centre a square
/// of half side a at distance h gives
/// `4 L a / sqrt(a^2 + h^2) atan(a / sqrt(a^2 + h^2))`.
#[test]
fn a_glowing_panel_lights_by_its_view_factor() {
    let test = "a_glowing_panel_lights_by_its_view_factor";
    let (a, rho, l) = (300.0f64, 0.5, 2.0);
    for h in [700.0f64, 1500.0] {
        let mut s = table(Vec::new(), rho);
        cuboid(
            &mut s,
            [-a, -a, h],
            [a, a, h + 10.0],
            Material {
                emission: [l; 3],
                ..lambert(0.0)
            },
        );
        s.camera.pitch = 0.5;
        s.camera.distance = 0.4 * h;
        let Some(r) = linear(test, &s, 120, 120) else {
            return;
        };
        let px = pixel(&s, 120, 120, Point3::ORIGIN);
        let q = (a * a + h * h).sqrt();
        let want = rho * 4.0 * l * a / q * (a / q).atan() / PI;
        check(&format!("{h} mm below"), r.at(px), want, 0.03);
    }
}

/// A lamp in the middle of a hollow sphere: every point of the inside gets
/// the same light, and with all bounces `I / r^2 / (1 - rho)`.
#[test]
fn lamplight_adds_up_in_a_hollow_sphere() {
    let test = "lamplight_adds_up_in_a_hollow_sphere";
    let (radius, i, rho) = (1500.0, 2.0e6, 0.6);
    let mut ball = shapes::sphere(radius, 48, 96);
    for t in &mut ball.triangles {
        t.swap(1, 2);
    }
    let mut s = lit_by(env(0.0, None));
    s.add_mesh(&ball, Placement::IDENTITY, lambert(rho));
    s.lights = vec![lamp([0.0; 3], i, 20.0, None)];
    s.camera = inside([0.0, radius, 0.0]);
    s.camera.target = Point3::new(-700.0, 300.0, 200.0);
    let Some(r) = linear(test, &s, 96, 72) else {
        return;
    };
    let want = rho * i / (radius * radius) / PI / (1.0 - rho);
    let mut px = r.px.clone();
    px.sort_by(f64::total_cmp);
    let n = px.len();
    let (lo, mid, hi) = (px[n / 50], px[n / 2], px[n - 1 - n / 50]);
    eprintln!("{lo:.5}, {mid:.5}, {hi:.5} (2 %, median, 98 %), closed form {want:.5}");
    assert!((mid - want).abs() < 0.03 * want);
    assert!(lo > 0.94 * want && hi < 1.06 * want);
}

/// A wall on a floor that runs on beneath it, under an open sky: the corner
/// at the wall's foot sees the least light, so there is no bright line along it
/// (nodes hidden under the wall once let the rest of the view stand in).
#[test]
fn the_foot_of_a_wall_has_no_bright_line() {
    let test = "the_foot_of_a_wall_has_no_bright_line";
    for x in [0.0, 37.0, 71.0] {
        let mut s = lit_by(env(1.0, None));
        let w = lambert(0.6);
        cuboid(&mut s, [-3000.0, -3000.0, -20.0], [3000.0, 3000.0, 0.0], w);
        cuboid(&mut s, [x, -3000.0, 0.0], [x + 100.0, 3000.0, 2500.0], w);
        s.camera = Camera3d::new(NamedView::Left, Projection::Orthographic);
        s.camera.target = Point3::new(x, 0.0, 120.0);
        s.camera.distance = 0.5 * 300.0 / (0.5 * s.camera.fov_y).tan();
        let Some(r) = linear(test, &s, 300, 150) else {
            return;
        };
        let row = |z: f64| -> f64 {
            (-10..=10)
                .map(|k| r.at(pixel(&s, 300, 150, Point3::new(x, 12.0 * f64::from(k), z))))
                .sum::<f64>()
                / 21.0
        };
        let (foot, above) = (row(5.0), row(200.0));
        eprintln!("wall at {x}: {foot:.4} at its foot, {above:.4} above");
        assert!(foot < 1.005 * above, "{foot} {above}");
    }
}

/// A lit room beside a dark one, 100 mm of wall between them: nothing of
/// the light comes through.
#[test]
fn a_wall_keeps_a_dark_room_dark() {
    let test = "a_wall_keeps_a_dark_room_dark";
    let (x, y, z, t) = (4000.0, 3500.0, 2600.0, 100.0);
    let mut s = lit_by(env(0.0, None));
    let w = lambert(0.8);
    for (lo, hi) in [
        ([-x - 1.5 * t, -t, -t], [x + 1.5 * t, y + t, 0.0]),
        ([-x - 1.5 * t, -t, z], [x + 1.5 * t, y + t, z + t]),
        ([-x - 1.5 * t, -t, 0.0], [x + 1.5 * t, 0.0, z]),
        ([-x - 1.5 * t, y, 0.0], [x + 1.5 * t, y + t, z]),
        ([-x - 1.5 * t, 0.0, 0.0], [-x - 0.5 * t, y, z]),
        ([-0.5 * t, 0.0, 0.0], [0.5 * t, y, z]),
        ([x + 0.5 * t, 0.0, 0.0], [x + 1.5 * t, y, z]),
    ] {
        cuboid(&mut s, lo, hi, w);
    }
    let i = 1.0e7;
    s.lights = vec![
        lamp([-2000.0, 1700.0, 2200.0], i, 40.0, None),
        lamp([-300.0, 300.0, 300.0], i, 40.0, None),
        lamp([-2000.0, 1700.0, 2500.0], i, 30.0, Some(90.0)),
    ];
    let view = |side: f64| {
        let mut c = inside([2.0 * side * 2000.0, y, 2.0 * 1300.0]);
        c.distance = 1400.0;
        c
    };
    s.camera = view(-1.0);
    let Some(lit) = linear(test, &s, 120, 90) else {
        return;
    };
    s.camera = view(1.0);
    let dark = linear(test, &s, 120, 90).unwrap();
    let mean = lit.px.iter().sum::<f64>() / lit.px.len() as f64;
    let worst = dark.px.iter().copied().fold(0.0, f64::max);
    eprintln!("the lit room's mean {mean:.4}, the dark room's brightest pixel {worst:.6}");
    assert!(mean > 0.1 && worst < 1e-4 * mean);
}

/// A room with a few things in it, lit by a lamp, a spot and a string.
fn lamplit_room() -> Scene3d {
    let mut s = lit_by(env(0.0, None));
    let (x, y, z) = (3000.0, 2500.0, 2400.0);
    closed_box(&mut s, [x, y, z], lambert(0.7));
    cuboid(
        &mut s,
        [900.0, 1400.0, 300.0],
        [1900.0, 2000.0, 340.0],
        lambert(0.4),
    );
    for (px, py) in [
        (920.0, 1420.0),
        (1840.0, 1420.0),
        (920.0, 1940.0),
        (1840.0, 1940.0),
    ] {
        cuboid(
            &mut s,
            [px, py, 30.0],
            [px + 40.0, py + 40.0, 300.0],
            lambert(0.4),
        );
    }
    s.lights = vec![
        lamp([600.0, 700.0, 1700.0], 1.5e6, 30.0, None),
        lamp([2300.0, 1500.0, 2300.0], 1.0e6, 20.0, Some(70.0)),
        Light {
            shape: LightShape::String {
                path: vec![
                    Point3::new(300.0, 2400.0, 2100.0),
                    Point3::new(2700.0, 2400.0, 2100.0),
                ],
                spacing: 150.0,
                sag: 80.0,
            },
            ..lamp([0.0; 3], 2.0e4, 6.0, None)
        },
    ];
    s
}

/// Light belongs to the surfaces: when the camera moves by whole pixels the
/// picture moves along unchanged, and a place on a matt wall keeps its
/// brightness along a slow walk. So nothing crawls, pops or flickers.
#[test]
fn lamplight_stays_put_while_the_camera_walks() {
    let test = "lamplight_stays_put_while_the_camera_walks";
    let mut s = lamplit_room();
    let (w, h) = (160u32, 120u32);
    // A slice of the room from the front: 15 mm to a pixel.
    s.camera = Camera3d::new(NamedView::Front, Projection::Orthographic);
    s.camera.target = Point3::new(1500.0, 1250.0, 1200.0);
    s.camera.distance = 1200.0;
    s.camera.fov_y = 2.0 * (900.0f64 / 1200.0).atan();
    let Some(a) = linear(test, &s, w, h) else {
        return;
    };
    let (dx, dy) = (7usize, 4usize);
    s.camera.target.x += 15.0 * dx as f64;
    s.camera.target.z -= 15.0 * dy as f64;
    let b = linear(test, &s, w, h).unwrap();
    let (w, h) = (w as usize, h as usize);
    let mut worst: f64 = 0.0;
    for y in dy..h {
        for x in dx..w {
            let (p, q) = (a.px[y * w + x], b.px[(y - dy) * w + x - dx]);
            worst = worst.max((p - q).abs() / (p + q + 1e-3));
        }
    }
    eprintln!(
        "moved by whole pixels: {:.3} % at the worst pixel",
        200.0 * worst
    );

    // A walk of 12 mm steps, turning a little.
    let steps = 8;
    let frames: Vec<(Scene3d, Lin)> = (0..steps)
        .map(|k| {
            let k = f64::from(k);
            s.camera = inside([3000.0, 2500.0, 2400.0]);
            s.camera.target = Point3::new(1500.0 + 12.0 * k, 1600.0 + 5.0 * k, 1100.0);
            s.camera.yaw = -1.3 + 0.004 * k;
            s.camera.distance = 700.0;
            let r = linear(test, &s, 320, 240).unwrap();
            (s.clone(), r)
        })
        .collect();
    let mut flicker: f64 = 0.0;
    let mut places = 0;
    for i in 0..40 {
        for j in 0..30 {
            // The far wall.
            let p = Point3::new(75.0 * f64::from(i), 2500.0 - 18.0, 80.0 * f64::from(j));
            let seen: Vec<f64> = (frames.iter())
                .filter_map(|(s, r)| {
                    let (x, y) = pixel(s, 320, 240, p);
                    let inside = (2..318).contains(&x) && (2..238).contains(&y);
                    let at = |dx: u32, dy: u32| r.px[((y + dy - 2) * 320 + x + dx - 2) as usize];
                    // Away from outlines and bulbs.
                    let flat = || {
                        let all: Vec<f64> = (0..25).map(|k| at(k % 5, k / 5)).collect();
                        let hi = all.iter().copied().fold(0.0, f64::max);
                        let lo = all.iter().copied().fold(f64::MAX, f64::min);
                        hi < 1.15 * lo
                    };
                    (inside && flat()).then(|| r.between(project(s, 320, 240, p)))
                })
                .collect();
            if seen.len() == steps as usize {
                places += 1;
                for v in seen.windows(2) {
                    flicker = flicker.max((v[1] - v[0]).abs() / (0.5 * (v[0] + v[1])));
                }
            }
        }
    }
    eprintln!(
        "{places} places on the wall: {:.2} % from one step to the next",
        100.0 * flicker
    );
    assert!(200.0 * worst < 2.0 && places > 300 && flicker < 0.03);
}

/// Turning lamps up needs no new rays, and doubles what they light.
#[test]
fn a_walk_across_a_level_switch_keeps_the_light() {
    let test = "a_walk_across_a_level_switch_keeps_the_light";
    let mut s = lamplit_room();
    // A ball with three authored levels on the table.
    let at = Point3::new(1400.0, 1700.0, 540.0);
    let mut levels = Vec::new();
    for (segments, up_to) in [(64, 1000.0), (20, 1600.0), (10, f64::INFINITY)] {
        levels.push((vec![s.items.len()], up_to));
        s.add_mesh(
            &shapes::sphere(200.0, segments / 2, segments),
            Placement::translation(at.x, at.y, at.z),
            lambert(0.6),
        );
    }
    s.lod_groups.push(LodGroup { centre: at, levels });
    let (w, h) = (160, 120);
    let frames: Vec<Scene3d> = [800.0, 1300.0, 1900.0, 1300.0]
        .map(|d| {
            let mut s = s.clone();
            s.camera = inside([3000.0, 2500.0, 2400.0]);
            s.camera.target = at;
            s.camera.yaw = (-1500.0f64).atan2(1400.0);
            s.camera.pitch = 0.2;
            s.camera.distance = d;
            s
        })
        .into();
    let stats = |s: &Scene3d| render_png(s, &opts(w, h)).unwrap().realtime.unwrap();
    let mut walk = Vec::new();
    let mut made = Vec::new();
    let mut ball = Vec::new();
    for s in &frames {
        let Some(r) = linear(test, s, w, h) else {
            return;
        };
        keep(&format!("level-{}", walk.len()), &r);
        let (x, y) = pixel(s, w, h, Point3::new(at.x, at.y, at.z + 120.0));
        ball.push(r.at((x, y)));
        walk.push(r.px);
        let t = stats(s);
        made.push((t.cells_ms, t.links_ms, t.scene_ms));
    }
    eprintln!("cells, links, scene (ms): {made:?}; the ball: {ball:?}");
    assert!(made.iter().all(|m| *m == made[0]));
    // The levels draw different outlines and much the same light.
    assert!(walk[1] == walk[3] && walk[0] != walk[1] && walk[1] != walk[2]);
    // The same frame after another scene took the renderer's place.
    linear(test, &studio(), 32, 24).unwrap();
    assert!(linear(test, &frames[1], w, h).unwrap().px == walk[1]);
}

#[test]
fn dimming_traces_nothing() {
    let test = "dimming_traces_nothing";
    let mut s = lamplit_room();
    s.camera = inside([3000.0, 2500.0, 2400.0]);
    let Some(a) = linear(test, &s, 120, 90) else {
        return;
    };
    let stats = |s: &Scene3d| render_png(s, &opts(120, 90)).unwrap().realtime.unwrap();
    let before = stats(&s);
    for l in &mut s.lights {
        l.power *= 2.0;
    }
    let b = linear(test, &s, 120, 90).unwrap();
    let after = stats(&s);
    eprintln!("{before:?}\n{after:?}");
    assert_eq!(before.nodes, after.nodes);
    assert_eq!(
        (before.links_ms, before.cells_ms),
        (after.links_ms, after.cells_ms)
    );
    let sum = |r: &Lin| r.px.iter().sum::<f64>();
    let ratio = sum(&b) / sum(&a);
    eprintln!("twice the power: {ratio:.4} times the light");
    assert!((ratio - 2.0).abs() < 0.01);
}
