//! The images of a frame's materials on the GPU: one 2D array texture
//! (RGBA8, linear values; colour maps are decoded from sRGB in the shader)
//! of square layers of one size with a full mip chain, and a repeating
//! trilinear sampler. Both backends bind it; a frame without images binds
//! a one-pixel placeholder. Kept until the frame's images change.

use std::sync::Arc;

use cadview_core::scene3d::{Image, Mapping, Material, TextureSpace};
pub use cadview_core::texture::layer_size;
use cadview_core::texture::{half_level, layer_pixels};

/// The texture array of one set of images.
pub struct GpuTextures {
    /// The images' allocations, in layer order: what the array was built
    /// from.
    key: Vec<usize>,
    _texture: wgpu::Texture,
    pub view: wgpu::TextureView,
    /// Trilinear with 8x anisotropy, for the raster (screen derivatives).
    pub sampler: wgpu::Sampler,
    /// Trilinear without anisotropy, for the tracer (explicit levels).
    pub sampler_level: wgpu::Sampler,
    /// Side of every layer (pixels).
    pub size: u32,
}

fn key_of(images: &[Arc<Image>]) -> Vec<usize> {
    images.iter().map(|i| Arc::as_ptr(i) as usize).collect()
}

impl GpuTextures {
    /// The array for `images`, reusing `slot`'s when it was built from the
    /// same ones.
    pub fn ensure<'a>(
        slot: &'a mut Option<GpuTextures>,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        images: &[Arc<Image>],
    ) -> &'a GpuTextures {
        let key = key_of(images);
        if slot.as_ref().is_none_or(|t| t.key != key) {
            *slot = Some(Self::build(device, queue, images, key));
        }
        slot.as_ref().expect("built")
    }

    fn build(
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        images: &[Arc<Image>],
        key: Vec<usize>,
    ) -> GpuTextures {
        let size = layer_size(images.iter().map(|i| i.as_ref()));
        let layers = images.len().max(1) as u32;
        let mips = 32 - size.leading_zeros();
        let texture = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("render3d_textures"),
            size: wgpu::Extent3d {
                width: size,
                height: size,
                depth_or_array_layers: layers,
            },
            mip_level_count: mips,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8Unorm,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        });
        let placeholder = [Arc::new(Image {
            width: 1,
            height: 1,
            rgba: vec![255; 4],
        })];
        let list = if images.is_empty() {
            &placeholder[..]
        } else {
            images
        };
        for (layer, img) in list.iter().enumerate() {
            let mut level = layer_pixels(img, size);
            let mut side = size;
            for mip in 0..mips {
                queue.write_texture(
                    wgpu::TexelCopyTextureInfo {
                        texture: &texture,
                        mip_level: mip,
                        origin: wgpu::Origin3d {
                            x: 0,
                            y: 0,
                            z: layer as u32,
                        },
                        aspect: wgpu::TextureAspect::All,
                    },
                    &level,
                    wgpu::TexelCopyBufferLayout {
                        offset: 0,
                        bytes_per_row: Some(4 * side),
                        rows_per_image: Some(side),
                    },
                    wgpu::Extent3d {
                        width: side,
                        height: side,
                        depth_or_array_layers: 1,
                    },
                );
                if side > 1 {
                    level = half_level(&level, side);
                    side /= 2;
                }
            }
        }
        let view = texture.create_view(&wgpu::TextureViewDescriptor {
            dimension: Some(wgpu::TextureViewDimension::D2Array),
            ..Default::default()
        });
        let sampler_with = |anisotropy_clamp| {
            device.create_sampler(&wgpu::SamplerDescriptor {
                label: Some("render3d_textures"),
                address_mode_u: wgpu::AddressMode::Repeat,
                address_mode_v: wgpu::AddressMode::Repeat,
                address_mode_w: wgpu::AddressMode::ClampToEdge,
                mag_filter: wgpu::FilterMode::Linear,
                min_filter: wgpu::FilterMode::Linear,
                mipmap_filter: wgpu::MipmapFilterMode::Linear,
                anisotropy_clamp,
                ..Default::default()
            })
        };
        let (sampler, sampler_level) = (sampler_with(8), sampler_with(1));
        GpuTextures {
            key,
            _texture: texture,
            view,
            sampler,
            sampler_level,
            size,
        }
    }
}

/// Bind group layout entries for the array (`binding`) and its sampler
/// (`binding + 1`).
pub fn layout_entries(binding: u32, stages: wgpu::ShaderStages) -> [wgpu::BindGroupLayoutEntry; 2] {
    [
        wgpu::BindGroupLayoutEntry {
            binding,
            visibility: stages,
            ty: wgpu::BindingType::Texture {
                sample_type: wgpu::TextureSampleType::Float { filterable: true },
                view_dimension: wgpu::TextureViewDimension::D2Array,
                multisampled: false,
            },
            count: None,
        },
        wgpu::BindGroupLayoutEntry {
            binding: binding + 1,
            visibility: stages,
            ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
            count: None,
        },
    ]
}

/// A material's texturing as four vec4 for a shader (zeros for none):
/// (map, normal map, roughness map: layer + 1 each or 0; mapping: 0 box,
/// 1 to 3 planar along x, y, z, 4 cylinder), (scale u, scale v, rotation in
/// radians, alpha cutoff), (offset u, offset v, space: 0 part 1 world,
/// normal strength), (the mesh's box centre, mesh frame; w: the size of a
/// texel in mm, for the tracer's level of detail).
pub fn texturing_rows(m: &Material, centre: [f64; 3], layer: u32) -> [[f32; 4]; 4] {
    let Some(t) = m.texture else {
        return [[0.0; 4]; 4];
    };
    let idx = |i: Option<u32>| i.map_or(0.0, |i| (i + 1) as f32);
    let mapping = match t.mapping {
        Mapping::Box => 0.0,
        Mapping::Planar(a) => 1.0 + a.min(2) as f32,
        Mapping::Cylinder => 4.0,
    };
    // A colour map with no transparent pixel needs no alpha test; the
    // cutoff is passed as given and the shaders test only when the map
    // exists.
    [
        [idx(t.map), idx(t.normal), idx(t.roughness), mapping],
        [
            t.scale[0] as f32,
            t.scale[1] as f32,
            t.rotation.to_radians() as f32,
            t.cutoff as f32,
        ],
        [
            t.offset[0] as f32,
            t.offset[1] as f32,
            match t.space {
                TextureSpace::Part => 0.0,
                TextureSpace::World => 1.0,
            },
            t.normal_strength as f32,
        ],
        [
            centre[0] as f32,
            centre[1] as f32,
            centre[2] as f32,
            (t.scale[0].min(t.scale[1]) / layer.max(1) as f64) as f32,
        ],
    ]
}

/// Does `m` cut holes where its colour map is transparent? Only when the
/// map has a pixel below full opacity and the cutoff is above 0.
pub fn alpha_tested(m: &Material, images: &[Arc<Image>]) -> bool {
    m.texture.is_some_and(|t| {
        t.cutoff > 0.0
            && t.map
                .and_then(|i| images.get(i as usize))
                .is_some_and(|img| img.has_alpha())
    })
}

/// The WGSL shared by both backends: the texture projection (mirrors
/// `cadview_core::texture::texture_uv`) and the sRGB decode. Prepended to
/// each shader's source.
pub const WGSL: &str = r#"
struct TexPoint {
    uv: vec2<f32>,
    // Directions along which u and v grow, in the projection's frame.
    t: vec3<f32>,
    b: vec3<f32>,
};

// cadview_core::texture::texture_uv. rows: the four texturing vec4.
fn tex_point(r0: vec4<f32>, r1: vec4<f32>, r2: vec4<f32>, r3: vec4<f32>, p: vec3<f32>, n: vec3<f32>) -> TexPoint {
    let mapping = u32(r0.w + 0.5);
    var a = 0.0;
    var b = 0.0;
    var tu = vec3<f32>(1.0, 0.0, 0.0);
    var tv = vec3<f32>(0.0, 0.0, 1.0);
    if (mapping == 0u) {
        let an = abs(n);
        if (an.x >= an.y && an.x >= an.z) {
            let s = select(-1.0, 1.0, n.x >= 0.0);
            a = s * p.y;
            b = p.z;
            tu = vec3<f32>(0.0, s, 0.0);
        } else if (an.y >= an.z) {
            let s = select(1.0, -1.0, n.y >= 0.0);
            a = s * p.x;
            b = p.z;
            tu = vec3<f32>(s, 0.0, 0.0);
        } else {
            let s = select(-1.0, 1.0, n.z >= 0.0);
            a = p.x;
            b = s * p.y;
            tv = vec3<f32>(0.0, s, 0.0);
        }
    } else if (mapping == 1u) {
        a = p.y;
        b = p.z;
        tu = vec3<f32>(0.0, 1.0, 0.0);
    } else if (mapping == 2u) {
        a = p.x;
        b = p.z;
    } else if (mapping == 3u) {
        a = p.x;
        b = p.y;
        tv = vec3<f32>(0.0, 1.0, 0.0);
    } else {
        let dx = p.x - r3.x;
        let dy = p.y - r3.y;
        let r = sqrt(dx * dx + dy * dy);
        let turns = max(round(6.28318530718 * r / max(r1.x, 1e-9)), 1.0);
        if (r > 1e-12) {
            tu = vec3<f32>(-dy / r, dx / r, 0.0);
        }
        a = atan2(dy, dx) / 6.28318530718 * turns * r1.x;
        b = p.z;
    }
    let s = sin(r1.z);
    let c = cos(r1.z);
    var o: TexPoint;
    o.uv = vec2<f32>((c * a + s * b) / max(r1.x, 1e-9) + r2.x, (-s * a + c * b) / max(r1.y, 1e-9) + r2.y);
    o.t = tu * c + tv * s;
    o.b = -tu * s + tv * c;
    return o;
}

// The image's v runs up; the texture's rows run down.
fn tex_coord(uv: vec2<f32>) -> vec2<f32> {
    return vec2<f32>(uv.x, 1.0 - uv.y);
}

fn srgb_decode(c: vec3<f32>) -> vec3<f32> {
    let lo = c / 12.92;
    let hi = pow((c + vec3<f32>(0.055)) / 1.055, vec3<f32>(2.4));
    return select(hi, lo, c <= vec3<f32>(0.04045));
}

// A tangent-space normal from the map's texel, on a surface with unit
// normal n and texture directions t, b (all in one frame).
fn mapped_normal(texel: vec3<f32>, n: vec3<f32>, t_in: vec3<f32>, b_in: vec3<f32>, strength: f32) -> vec3<f32> {
    let k = texel * 2.0 - vec3<f32>(1.0);
    let t = t_in - n * dot(n, t_in);
    let b = b_in - n * dot(n, b_in);
    let tl = length(t);
    let bl = length(b);
    if (tl < 1e-6 || bl < 1e-6) {
        return n;
    }
    let m = (t / tl) * (k.x * strength) + (b / bl) * (k.y * strength) + n * max(k.z, 1e-3);
    return normalize(m);
}
"#;
