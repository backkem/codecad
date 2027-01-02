//! A walk through a small lamp-lit room at night, computed per pixel: the
//! content these videos are made of, without a renderer. Walls, floor and
//! boxes are lit by two lamps with the inverse-square law, so nearly all of
//! the picture is a dark, smooth gradient.

pub struct Shot {
    pub width: usize,
    pub height: usize,
}

type V = [f32; 3];

fn sub(a: V, b: V) -> V {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}
fn dot(a: V, b: V) -> f32 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}
fn cross(a: V, b: V) -> V {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}
fn unit(a: V) -> V {
    let l = dot(a, a).sqrt();
    a.map(|v| v / l)
}

/// Boxes as (low corner, high corner, colour), metres; the first is the room
/// itself, seen from inside.
const BOXES: [(V, V, V); 4] = [
    ([0.0, 0.0, 0.0], [6.0, 4.0, 2.6], [0.72, 0.68, 0.62]),
    ([1.0, 3.3, 0.0], [3.0, 3.9, 0.8], [0.35, 0.20, 0.10]),
    ([4.6, 2.6, 0.0], [5.6, 3.6, 1.9], [0.25, 0.27, 0.30]),
    ([2.6, 1.2, 0.0], [3.4, 2.0, 0.45], [0.50, 0.12, 0.08]),
];
/// Lamps as (place, colour and strength).
const LAMPS: [(V, V); 2] = [
    ([1.2, 3.0, 1.3], [0.34, 0.22, 0.12]),
    ([5.2, 0.8, 1.9], [0.10, 0.075, 0.05]),
];

/// Distance along `d` from `o` to the nearest surface, its normal and box.
fn hit(o: V, d: V) -> (f32, V, usize) {
    let mut best = (f32::INFINITY, [0.0; 3], 0);
    for (i, (lo, hi, _)) in BOXES.iter().enumerate() {
        let (mut near, mut far) = (f32::NEG_INFINITY, f32::INFINITY);
        let (mut near_axis, mut far_axis) = (0, 0);
        for k in 0..3 {
            let (a, b) = ((lo[k] - o[k]) / d[k], (hi[k] - o[k]) / d[k]);
            let (a, b) = (a.min(b), a.max(b));
            if a > near {
                (near, near_axis) = (a, k);
            }
            if b < far {
                (far, far_axis) = (b, k);
            }
        }
        let (t, axis) = if i == 0 {
            (far, far_axis)
        } else {
            (near, near_axis)
        };
        if near <= far && t > 1e-4 && t < best.0 {
            let mut n = [0.0; 3];
            n[axis] = -d[axis].signum();
            best = (t, n, i);
        }
    }
    best
}

impl Shot {
    /// The picture at `t` seconds in linear light: the camera walks 1.2 m a
    /// second and turns slowly.
    pub fn linear(&self, t: f32) -> Vec<V> {
        let eye = [0.6 + 1.2 * t * 0.8, 0.7 + 0.15 * t, 1.6];
        let yaw = 0.75 + 0.12 * t;
        let forward = [yaw.cos(), yaw.sin(), -0.12];
        let right = unit(cross(forward, [0.0, 0.0, 1.0]));
        let up = cross(right, unit(forward));
        let (w, h) = (self.width as f32, self.height as f32);
        let mut out = vec![[0.0; 3]; self.width * self.height];
        let rows = self.height.div_ceil(8) * self.width;
        std::thread::scope(|s| {
            for (part, px) in out.chunks_mut(rows).enumerate() {
                s.spawn(move || {
                    for (i, c) in px.iter_mut().enumerate() {
                        let i = part * rows + i;
                        let x = ((i % self.width) as f32 + 0.5 - w / 2.0) / h * 1.1;
                        let y = (h / 2.0 - (i / self.width) as f32 - 0.5) / h * 1.1;
                        let d = std::array::from_fn(|k| forward[k] + right[k] * x + up[k] * y);
                        *c = shade(eye, unit(d));
                    }
                });
            }
        });
        out
    }
}

fn shade(eye: V, d: V) -> V {
    let (t, n, i) = hit(eye, d);
    let p: V = std::array::from_fn(|k| eye[k] + d[k] * t);
    let mut color = BOXES[i].2;
    if i == 0 && n[2] > 0.5 {
        // Floor boards.
        let board = (p[1] / 0.14).floor() as i32;
        let tone = 0.8 + 0.08 * (board.rem_euclid(3)) as f32;
        color = [0.42 * tone, 0.27 * tone, 0.15 * tone];
    }
    // A little light from everywhere.
    let mut sum = [0.0035, 0.0032, 0.0034];
    for (at, power) in LAMPS {
        let l = sub(at, p);
        let d2 = dot(l, l);
        let l = unit(l);
        let (block, _, _) = hit(std::array::from_fn(|k| p[k] + n[k] * 1e-3), l);
        if block * block > d2 {
            let e = dot(n, l).max(0.0) / d2;
            for k in 0..3 {
                sum[k] += e * power[k];
            }
        }
    }
    std::array::from_fn(|k| sum[k] * color[k])
}

/// The sRGB curve: linear light to a display value from 0 to 255.
pub fn display(v: f32) -> f32 {
    let v = v.clamp(0.0, 1.0);
    255.0
        * if v <= 0.003_130_8 {
            12.92 * v
        } else {
            1.055 * v.powf(1.0 / 2.4) - 0.055
        }
}

/// As the renderers give it: sRGB RGBA8.
pub fn rgba(linear: &[V]) -> Vec<u8> {
    linear
        .iter()
        .flat_map(|c| {
            let [r, g, b] = c.map(|v| display(v).round() as u8);
            [r, g, b, 255]
        })
        .collect()
}
