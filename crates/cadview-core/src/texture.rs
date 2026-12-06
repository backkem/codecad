//! Image textures for 3D materials, mapped without texture coordinates.
//!
//! An image (PNG or JPEG) is decoded once into 8-bit RGBA ([`Image`]) and
//! held by the document under the name a script gave it (its path). A
//! material refers to images by index into the scene's list
//! ([`Texturing`]) and says how they lie on the surface: a projection from
//! the surface point and normal to texture coordinates ([`texture_uv`]),
//! in the part's own frame (the texture moves with the part) or in the
//! world (it runs on across neighbouring parts, as paving does), with a
//! scale in mm per repeat and a rotation. Backends mirror [`texture_uv`]
//! and sample the images with [`sample`]'s rules (bilinear, repeating),
//! from layers of one common size ([`layer_size`], [`layer_pixels`]).
//!
//! Channels: the colour map's RGB is sRGB-encoded albedo that multiplies
//! the material's colour, and its alpha below [`Texturing::cutoff`] is a
//! hole (the surface is not there, for every ray). The normal map is a
//! tangent-space normal (OpenGL convention: green points along +v). The
//! roughness map's green channel multiplies the material's roughness
//! (glTF's metallic-roughness texture keeps roughness in green; a grey
//! image works the same).

use crate::solid::types::{Point3, Vec3};

/// The largest side of a decoded image (pixels); bigger files are refused.
pub const MAX_IMAGE_SIDE: u32 = 8192;

/// The largest layer a backend keeps (pixels per side): images are
/// resampled to one square size, the next power of two of the largest
/// image side, up to this.
pub const MAX_LAYER: u32 = 1024;

/// The most images one scene may use.
pub const MAX_TEXTURES: usize = 64;

/// A decoded image: `width * height` pixels of RGBA, 8 bits each, rows
/// from the top.
#[derive(Clone, PartialEq)]
pub struct Image {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

impl std::fmt::Debug for Image {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Image({}x{})", self.width, self.height)
    }
}

impl Image {
    /// The pixel at column `x`, row `y` (from the top), as 0..1 values.
    pub fn texel(&self, x: u32, y: u32) -> [f64; 4] {
        let i = 4 * (y as usize * self.width as usize + x as usize);
        let p = &self.rgba[i..i + 4];
        [p[0], p[1], p[2], p[3]].map(|c| c as f64 / 255.0)
    }

    /// The mean colour, linear light (sRGB decoded per pixel), weighted
    /// by alpha; white for a fully transparent image.
    pub fn mean_linear(&self) -> [f64; 3] {
        let lut: Vec<f64> = (0..=255u8).map(crate::scene3d::srgb_to_linear).collect();
        let (mut sum, mut w) = ([0.0f64; 3], 0.0);
        for p in self.rgba.as_chunks::<4>().0 {
            let a = p[3] as f64 / 255.0;
            for k in 0..3 {
                sum[k] += a * lut[p[k] as usize];
            }
            w += a;
        }
        if w <= 0.0 {
            return [1.0; 3];
        }
        sum.map(|s| s / w)
    }

    /// Whether any pixel is less than fully opaque.
    pub fn has_alpha(&self) -> bool {
        self.rgba.as_chunks::<4>().0.iter().any(|p| p[3] < 255)
    }
}

/// Decode a PNG or JPEG file's bytes (told apart by their first bytes).
pub fn decode_image(bytes: &[u8]) -> Result<Image, String> {
    let img = if bytes.starts_with(&[0x89, b'P', b'N', b'G']) {
        decode_png(bytes)?
    } else if bytes.starts_with(&[0xff, 0xd8]) {
        decode_jpeg(bytes)?
    } else {
        return Err("not a PNG or JPEG file".into());
    };
    if img.width == 0 || img.height == 0 {
        return Err("the image is empty".into());
    }
    if img.width > MAX_IMAGE_SIDE || img.height > MAX_IMAGE_SIDE {
        return Err(format!(
            "the image is {}x{}; the largest side allowed is {MAX_IMAGE_SIDE}",
            img.width, img.height
        ));
    }
    Ok(img)
}

fn decode_png(bytes: &[u8]) -> Result<Image, String> {
    let mut dec = png::Decoder::new(std::io::Cursor::new(bytes));
    dec.set_transformations(png::Transformations::normalize_to_color8());
    let mut reader = dec.read_info().map_err(|e| format!("PNG: {e}"))?;
    let size = reader
        .output_buffer_size()
        .ok_or("PNG: the image is too large")?;
    let mut buf = vec![0; size];
    let info = reader
        .next_frame(&mut buf)
        .map_err(|e| format!("PNG: {e}"))?;
    let (w, h) = (info.width, info.height);
    let px = (w * h) as usize;
    let src = &buf[..info.buffer_size()];
    let rgba = match info.color_type {
        png::ColorType::Rgba => src.to_vec(),
        png::ColorType::Rgb => src
            .as_chunks::<3>()
            .0
            .iter()
            .flat_map(|p| [p[0], p[1], p[2], 255])
            .collect(),
        png::ColorType::GrayscaleAlpha => src
            .as_chunks::<2>()
            .0
            .iter()
            .flat_map(|p| [p[0], p[0], p[0], p[1]])
            .collect(),
        png::ColorType::Grayscale => src.iter().flat_map(|&g| [g, g, g, 255]).collect(),
        png::ColorType::Indexed => return Err("PNG: palette not expanded".into()),
    };
    if rgba.len() != 4 * px {
        return Err("PNG: unexpected pixel layout".into());
    }
    Ok(Image {
        width: w,
        height: h,
        rgba,
    })
}

fn decode_jpeg(bytes: &[u8]) -> Result<Image, String> {
    use zune_jpeg::zune_core::bytestream::ZCursor;
    use zune_jpeg::zune_core::colorspace::ColorSpace;
    use zune_jpeg::zune_core::options::DecoderOptions;
    let opts = DecoderOptions::default().jpeg_set_out_colorspace(ColorSpace::RGBA);
    let mut dec = zune_jpeg::JpegDecoder::new_with_options(ZCursor::new(bytes), opts);
    let rgba = dec.decode().map_err(|e| format!("JPEG: {e:?}"))?;
    let info = dec.info().ok_or("JPEG: no image")?;
    let (w, h) = (info.width as u32, info.height as u32);
    if rgba.len() != 4 * (w * h) as usize {
        return Err("JPEG: unexpected pixel layout".into());
    }
    Ok(Image {
        width: w,
        height: h,
        rgba,
    })
}

/// How a texture's coordinates follow from a surface point.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Mapping {
    /// Each face takes the plane of the axis its normal is closest to
    /// (x: `(±y, z)`, y: `(∓x, z)`, z: `(x, ±y)`, the sign chosen so the
    /// image reads the right way round from outside): bricks, tiles,
    /// boards on any box-like solid.
    #[default]
    Box,
    /// Straight through along one axis (0 x, 1 y, 2 z): coordinates
    /// `(y, z)`, `(x, z)` or `(x, y)`. Paving and lawns seen from above.
    Planar(u8),
    /// Around the z axis through the mesh's box centre: `u` the angle,
    /// repeated a whole number of times round (as near the scale as the
    /// point's radius allows), `v` the height. Bark, posts, columns.
    Cylinder,
}

/// Which frame the projection works in.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum TextureSpace {
    /// The mesh's own frame: the texture moves with the part.
    #[default]
    Part,
    /// The world frame: the texture runs on across parts.
    World,
}

/// The images of a material and how they lie on its surface.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Texturing {
    /// Colour (albedo) and alpha: an index into the scene's images.
    pub map: Option<u32>,
    /// Tangent-space normals.
    pub normal: Option<u32>,
    /// Roughness (green channel).
    pub roughness: Option<u32>,
    pub mapping: Mapping,
    pub space: TextureSpace,
    /// mm per repeat along u and v.
    pub scale: [f64; 2],
    /// Turns the image on the surface (degrees, counter-clockwise).
    pub rotation: f64,
    /// Shifts the image, in repeats, after scaling.
    pub offset: [f64; 2],
    /// Alpha below this is a hole; 0 for none.
    pub cutoff: f64,
    /// How strongly the normal map tilts the normal (1 as authored).
    pub normal_strength: f64,
}

impl Default for Texturing {
    fn default() -> Self {
        Texturing {
            map: None,
            normal: None,
            roughness: None,
            mapping: Mapping::Box,
            space: TextureSpace::Part,
            scale: [1000.0, 1000.0],
            rotation: 0.0,
            offset: [0.0, 0.0],
            cutoff: 0.5,
            normal_strength: 1.0,
        }
    }
}

/// Where a texture is at one surface point: coordinates in repeats (the
/// image's left-bottom corner at whole numbers, `v` up the image) and the
/// unit directions on the surface along which `u` and `v` grow, in the
/// projection's frame (for normal maps).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TexturePoint {
    pub uv: [f64; 2],
    pub tangent: Vec3,
    pub bitangent: Vec3,
}

/// The texture coordinates of point `p` with unit normal `n`, both in the
/// projection's frame ([`Texturing::space`]); `centre` is the mesh's box
/// centre in that frame (the cylinder's axis).
pub fn texture_uv(t: &Texturing, p: Point3, n: Vec3, centre: Point3) -> TexturePoint {
    let (a, b, tu, tv) = match t.mapping {
        Mapping::Box => {
            let (ax, ay, az) = (n.x.abs(), n.y.abs(), n.z.abs());
            if ax >= ay && ax >= az {
                let s = if n.x >= 0.0 { 1.0 } else { -1.0 };
                (s * p.y, p.z, Vec3::new(0.0, s, 0.0), Vec3::Z)
            } else if ay >= az {
                let s = if n.y >= 0.0 { -1.0 } else { 1.0 };
                (s * p.x, p.z, Vec3::new(s, 0.0, 0.0), Vec3::Z)
            } else {
                let s = if n.z >= 0.0 { 1.0 } else { -1.0 };
                (p.x, s * p.y, Vec3::X, Vec3::new(0.0, s, 0.0))
            }
        }
        Mapping::Planar(axis) => match axis {
            0 => (p.y, p.z, Vec3::Y, Vec3::Z),
            1 => (p.x, p.z, Vec3::X, Vec3::Z),
            _ => (p.x, p.y, Vec3::X, Vec3::Y),
        },
        Mapping::Cylinder => {
            let (dx, dy) = (p.x - centre.x, p.y - centre.y);
            let r = dx.hypot(dy);
            let turns = (std::f64::consts::TAU * r / t.scale[0].max(1e-9))
                .round()
                .max(1.0);
            let angle = dy.atan2(dx);
            let tangent = if r > 1e-12 {
                Vec3::new(-dy / r, dx / r, 0.0)
            } else {
                Vec3::X
            };
            // u in mm along the circumference of a circle that holds a
            // whole number of repeats.
            let u_mm = angle / std::f64::consts::TAU * turns * t.scale[0];
            (u_mm, p.z, tangent, Vec3::Z)
        }
    };
    let (s, c) = t.rotation.to_radians().sin_cos();
    let (ra, rb) = (c * a + s * b, -s * a + c * b);
    // The directions in which the rotated coordinates grow.
    let tangent = tu.scale(c) + tv.scale(s);
    let bitangent = tu.scale(-s) + tv.scale(c);
    TexturePoint {
        uv: [
            ra / t.scale[0].max(1e-9) + t.offset[0],
            rb / t.scale[1].max(1e-9) + t.offset[1],
        ],
        tangent,
        bitangent,
    }
}

/// The image at texture coordinates `uv` (repeats, `v` up), bilinear and
/// repeating, as 0..1 values (RGB still sRGB-encoded). Texel centres sit
/// at half-integers, as on a GPU.
pub fn sample(img: &Image, uv: [f64; 2]) -> [f64; 4] {
    let (w, h) = (img.width as f64, img.height as f64);
    let x = (uv[0] - uv[0].floor()) * w - 0.5;
    let y = (1.0 - (uv[1] - uv[1].floor())) * h - 0.5;
    let (x0, y0) = (x.floor(), y.floor());
    let (fx, fy) = (x - x0, y - y0);
    let wrap = |v: f64, n: u32| (v as i64).rem_euclid(n as i64) as u32;
    let (xa, xb) = (wrap(x0, img.width), wrap(x0 + 1.0, img.width));
    let (ya, yb) = (wrap(y0, img.height), wrap(y0 + 1.0, img.height));
    let (p00, p10, p01, p11) = (
        img.texel(xa, ya),
        img.texel(xb, ya),
        img.texel(xa, yb),
        img.texel(xb, yb),
    );
    std::array::from_fn(|i| {
        let top = p00[i] + (p10[i] - p00[i]) * fx;
        let bottom = p01[i] + (p11[i] - p01[i]) * fx;
        top + (bottom - top) * fy
    })
}

/// The side of the square layers a backend keeps for `images`: the next
/// power of two of the largest side, at most [`MAX_LAYER`] (1 for none).
pub fn layer_size<'a>(images: impl IntoIterator<Item = &'a Image>) -> u32 {
    let side = images
        .into_iter()
        .map(|i| i.width.max(i.height))
        .max()
        .unwrap_or(1);
    side.next_power_of_two().min(MAX_LAYER)
}

/// `img` resampled to `size` x `size` pixels (RGBA8): each new pixel is
/// the image averaged over its footprint (a box filter, which also
/// stretches a non-square image to fill the square), so a smaller layer
/// does not alias.
pub fn layer_pixels(img: &Image, size: u32) -> Vec<u8> {
    let (sw, sh) = (img.width as usize, img.height as usize);
    let n = size as usize;
    if sw == n && sh == n {
        return img.rgba.clone();
    }
    // Per axis: for each output pixel, the source span it covers.
    let spans = |src: usize| -> Vec<(f64, f64)> {
        (0..n)
            .map(|i| {
                let a = i as f64 * src as f64 / n as f64;
                let b = (i + 1) as f64 * src as f64 / n as f64;
                (a, b)
            })
            .collect()
    };
    let (xs, ys) = (spans(sw), spans(sh));
    let mut out = vec![0u8; 4 * n * n];
    for (oy, &(y0, y1)) in ys.iter().enumerate() {
        for (ox, &(x0, x1)) in xs.iter().enumerate() {
            let mut acc = [0.0f64; 4];
            let mut wsum = 0.0;
            if x1 - x0 < 1.0 || y1 - y0 < 1.0 {
                // Enlarging along an axis: bilinear at the pixel's centre.
                let u = ((x0 + x1) * 0.5) / sw as f64;
                let v = 1.0 - ((y0 + y1) * 0.5) / sh as f64;
                acc = sample(img, [u, v]).map(|c| c * 255.0);
                wsum = 1.0;
            } else {
                let mut y = y0.floor() as usize;
                while (y as f64) < y1 && y < sh {
                    let wy = ((y + 1) as f64).min(y1) - (y as f64).max(y0);
                    let mut x = x0.floor() as usize;
                    while (x as f64) < x1 && x < sw {
                        let wx = ((x + 1) as f64).min(x1) - (x as f64).max(x0);
                        let i = 4 * (y * sw + x);
                        let w = wx * wy;
                        for (a, &v) in acc.iter_mut().zip(&img.rgba[i..i + 4]) {
                            *a += w * v as f64;
                        }
                        wsum += w;
                        x += 1;
                    }
                    y += 1;
                }
            }
            let o = 4 * (oy * n + ox);
            for c in 0..4 {
                out[o + c] = (acc[c] / wsum.max(1e-12)).round().clamp(0.0, 255.0) as u8;
            }
        }
    }
    out
}

/// The next smaller level of a square RGBA8 level of side `size` (the mean
/// of each 2x2 block).
pub fn half_level(level: &[u8], size: u32) -> Vec<u8> {
    let n = size as usize;
    let m = (n / 2).max(1);
    let mut out = vec![0u8; 4 * m * m];
    for y in 0..m {
        for x in 0..m {
            for c in 0..4 {
                let at = |xx: usize, yy: usize| {
                    level[4 * (yy.min(n - 1) * n + xx.min(n - 1)) + c] as u32
                };
                let s = at(2 * x, 2 * y)
                    + at(2 * x + 1, 2 * y)
                    + at(2 * x, 2 * y + 1)
                    + at(2 * x + 1, 2 * y + 1);
                out[4 * (y * m + x) + c] = ((s + 2) / 4) as u8;
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn checker() -> Image {
        // 2x2: red, green / blue, white with alpha 0.
        Image {
            width: 2,
            height: 2,
            rgba: vec![
                255, 0, 0, 255, 0, 255, 0, 255, //
                0, 0, 255, 255, 255, 255, 255, 0,
            ],
        }
    }

    #[test]
    fn decodes_png_and_rejects_other_bytes() {
        let img = checker();
        let mut bytes = Vec::new();
        {
            let mut enc = png::Encoder::new(&mut bytes, 2, 2);
            enc.set_color(png::ColorType::Rgba);
            enc.set_depth(png::BitDepth::Eight);
            let mut w = enc.write_header().unwrap();
            w.write_image_data(&img.rgba).unwrap();
        }
        assert_eq!(decode_image(&bytes).unwrap(), img);
        assert!(decode_image(b"GIF89a").is_err());
        assert!(img.has_alpha());
    }

    #[test]
    fn sampling_hits_texel_centres_and_repeats() {
        let img = checker();
        // Texel (0, 0) is the top-left: u 0.25, v 0.75.
        assert_eq!(sample(&img, [0.25, 0.75]), [1.0, 0.0, 0.0, 1.0]);
        assert_eq!(sample(&img, [1.25, -0.25]), [1.0, 0.0, 0.0, 1.0]);
        assert_eq!(sample(&img, [0.75, 0.25])[3], 0.0);
        // Halfway between red and green.
        let mid = sample(&img, [0.5, 0.75]);
        assert!((mid[0] - 0.5).abs() < 1e-12 && (mid[1] - 0.5).abs() < 1e-12);
    }

    #[test]
    fn projections_read_the_right_way_round() {
        let t = Texturing {
            scale: [100.0, 50.0],
            ..Texturing::default()
        };
        let c = Point3::ORIGIN;
        // Box, the +x face: u along +y, v up.
        let a = texture_uv(&t, Point3::new(5.0, 30.0, 20.0), Vec3::X, c);
        assert_eq!(a.uv, [0.3, 0.4]);
        assert_eq!((a.tangent, a.bitangent), (Vec3::Y, Vec3::Z));
        // The -y face (seen from -y, x runs to the right).
        let b = texture_uv(
            &t,
            Point3::new(30.0, -5.0, 20.0),
            Vec3::new(0.0, -1.0, 0.0),
            c,
        );
        assert_eq!(b.uv, [0.3, 0.4]);
        // The top face: (x, y).
        let top = texture_uv(&t, Point3::new(10.0, 25.0, 9.0), Vec3::Z, c);
        assert_eq!(top.uv, [0.1, 0.5]);
        // Rotation by 90 degrees: u follows +v of the unrotated plane.
        let r = Texturing {
            rotation: 90.0,
            scale: [100.0, 100.0],
            mapping: Mapping::Planar(2),
            ..Texturing::default()
        };
        let p = texture_uv(&r, Point3::new(0.0, 50.0, 0.0), Vec3::Z, c);
        assert!((p.uv[0] - 0.5).abs() < 1e-12 && p.uv[1].abs() < 1e-12);
        assert!((p.tangent - Vec3::Y).length() < 1e-12);
        // Cylinder: a whole number of repeats round.
        let cyl = Texturing {
            mapping: Mapping::Cylinder,
            scale: [100.0, 100.0],
            ..Texturing::default()
        };
        let r0 = 100.0 / std::f64::consts::TAU * 7.2;
        let q = texture_uv(
            &cyl,
            Point3::new(-r0, 1e-9, 0.0),
            Vec3::new(-1.0, 0.0, 0.0),
            c,
        );
        assert!((q.uv[0] - 3.5).abs() < 1e-6, "{:?}", q.uv);
    }

    #[test]
    fn layers_average_down_and_halve() {
        let img = Image {
            width: 4,
            height: 2,
            rgba: [[0u8, 0, 0, 255], [255, 255, 255, 255]]
                .iter()
                .cycle()
                .take(8)
                .flatten()
                .copied()
                .collect(),
        };
        assert_eq!(layer_size([&img]), 4);
        let l = layer_pixels(&img, 2);
        // Each output pixel covers one black and one white source pixel.
        assert!(l
            .as_chunks::<4>()
            .0
            .iter()
            .all(|p| p[0] == 128 && p[3] == 255));
        let h = half_level(&l, 2);
        assert_eq!(h.len(), 4);
        assert_eq!(h[0], 128);
    }
}
