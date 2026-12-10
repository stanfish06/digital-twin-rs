//! Image-based lighting. An `EnvImage` is an equirectangular radiance map (Z up) from a Radiance
//! `.hdr` file or a procedural sky. `EnvGpu` bakes it once into a cubemap with a mip chain (for
//! the background), a GGX-prefiltered cubemap (specular, one roughness per mip) and the DFG lookup
//! table for the split-sum approximation with multiple-scattering compensation. Diffuse
//! irradiance is projected onto 9 spherical-harmonic coefficients on the CPU.

use crate::gpu::{bind_group_entries, compute_pipeline, shader, wgsl_section};
use anyhow::{Context, bail, ensure};
use glam::Vec3;
use std::f32::consts::PI;
use wgpu::util::DeviceExt;

pub(crate) const ENV_WGSL: &str = include_str!("shaders/env.wgsl");
#[cfg(test)]
pub(crate) const SECTIONS: [&str; 4] = ["to_cube", "downsample", "prefilter", "integrate_dfg"];

/// Face size of the background cubemap.
pub const SKY_SIZE: u32 = 512;
/// Face size and mip count of the prefiltered specular cubemap; mip k holds roughness k / (n - 1).
pub const SPEC_SIZE: u32 = 256;
pub const SPEC_MIPS: u32 = 6;
pub const DFG_SIZE: u32 = 128;

/// Equirectangular linear-RGB radiance. Row 0 is the zenith; column 0 faces -X and longitude grows
/// towards +Y, so direction = (cos lat cos lon, cos lat sin lon, sin lat).
#[derive(Clone)]
pub struct EnvImage {
    pub width: u32,
    pub height: u32,
    pub texels: Vec<[f32; 3]>,
    /// Rotation about +Z in radians, applied when baking.
    pub yaw: f32,
}

fn dir_of(u: f32, v: f32) -> Vec3 {
    let lon = u * 2.0 * PI - PI;
    let lat = 0.5 * PI - v * PI;
    Vec3::new(lat.cos() * lon.cos(), lat.cos() * lon.sin(), lat.sin())
}

impl EnvImage {
    /// Clear-sky dome lit by a sun in direction `sun` (towards the sun, Z up), with a grey-brown
    /// ground below the horizon. Radiance is in the same units as `Lighting::sun_illuminance`.
    pub fn sky(sun: Vec3, width: u32) -> Self {
        let height = width / 2;
        let sun = sun.normalize();
        let zenith = Vec3::new(0.22, 0.36, 0.66);
        let horizon = Vec3::new(0.80, 0.84, 0.88);
        let ground = Vec3::new(0.16, 0.145, 0.13);
        let mut texels = Vec::with_capacity((width * height) as usize);
        for y in 0..height {
            for x in 0..width {
                let d = dir_of((x as f32 + 0.5) / width as f32, (y as f32 + 0.5) / height as f32);
                let c = if d.z >= 0.0 {
                    let t = d.z.powf(0.45);
                    let base = horizon.lerp(zenith, t);
                    let mu = d.dot(sun).max(0.0);
                    // Forward-scattering glow around the sun; the disk itself is the analytic sun light.
                    base + Vec3::new(1.0, 0.92, 0.8) * (0.9 * mu.powf(48.0) + 0.25 * mu.powf(6.0))
                } else {
                    // Short fade so the horizon line is soft.
                    ground.lerp(horizon * 0.6, (1.0 + d.z * 12.0).clamp(0.0, 1.0))
                };
                // About 1.2 horizontal irradiance: a quarter of the default sun's, as on a clear day.
                texels.push((c * 0.6).to_array());
            }
        }
        Self {
            width,
            height,
            texels,
            yaw: 0.0,
        }
    }

    /// Removes the sun from a captured environment and returns it as (direction towards the sun
    /// with the yaw applied, illuminance), so the renderer can draw it as a shadowed analytic
    /// light instead of an unshadowed bright spot in image-based lighting. Returns None when no
    /// texel stands out by more than `contrast` times the median luminance.
    pub fn extract_sun(&mut self, contrast: f32) -> Option<(Vec3, Vec3)> {
        let (w, h) = (self.width as usize, self.height as usize);
        let lum = |c: &[f32; 3]| 0.2126 * c[0] + 0.7152 * c[1] + 0.0722 * c[2];
        let mut sorted: Vec<f32> = self.texels.iter().map(lum).collect();
        let (peak_at, peak) = sorted.iter().copied().enumerate().max_by(|a, b| a.1.total_cmp(&b.1))?;
        let mid = sorted.len() / 2;
        let median = *sorted.select_nth_unstable_by(mid, f32::total_cmp).1;
        if peak < contrast * median.max(1e-6) {
            return None;
        }
        let uv = |i: usize| (((i % w) as f32 + 0.5) / w as f32, ((i / w) as f32 + 0.5) / h as f32);
        let (pu, pv) = uv(peak_at);
        let sun_dir = dir_of(pu, pv);
        // Sun core: texels within 4 degrees of the peak; replace them with the 4-6 degree ring.
        let (core, ring) = (4f32.to_radians().cos(), 6f32.to_radians().cos());
        let mut ring_sum = Vec3::ZERO;
        let mut ring_n = 0.0;
        let mut core_idx = Vec::new();
        // Search only the rows that can hold the 6 degree cap.
        let dv = (7f32.to_radians() / std::f32::consts::PI * h as f32).ceil() as usize + 1;
        let row = peak_at / w;
        for y in row.saturating_sub(dv)..(row + dv + 1).min(h) {
            for x in 0..w {
                let i = y * w + x;
                let (u, v) = uv(i);
                let c = dir_of(u, v).dot(sun_dir);
                if c >= core {
                    core_idx.push(i);
                } else if c >= ring {
                    ring_sum += Vec3::from(self.texels[i]);
                    ring_n += 1.0;
                }
            }
        }
        let fill = if ring_n > 0.0 { ring_sum / ring_n } else { Vec3::ZERO };
        let mut e = Vec3::ZERO;
        let mut weighted = Vec3::ZERO;
        let texel_angle = (2.0 * std::f32::consts::PI / w as f32) * (std::f32::consts::PI / h as f32);
        for i in core_idx {
            let (u, v) = uv(i);
            let cos_lat = ((0.5 - v) * std::f32::consts::PI).cos();
            let c = Vec3::from(self.texels[i]);
            let excess = (c - fill).max(Vec3::ZERO) * texel_angle * cos_lat;
            e += excess;
            weighted += dir_of(u, v) * lum(&excess.to_array());
            self.texels[i] = fill.min(c).to_array();
        }
        // Radiance-weighted centre of the core, not the first peak texel.
        let sun_dir = weighted.try_normalize().unwrap_or(sun_dir);
        let (s, c) = self.yaw.sin_cos();
        let world = Vec3::new(c * sun_dir.x - s * sun_dir.y, s * sun_dir.x + c * sun_dir.y, sun_dir.z);
        Some((world, e))
    }

    /// Parses a Radiance RGBE (.hdr) file, flat or run-length encoded, "-Y H +X W" orientation.
    pub fn from_hdr(bytes: &[u8]) -> anyhow::Result<Self> {
        let mut at = 0usize;
        let line = |at: &mut usize| -> anyhow::Result<String> {
            let end = bytes[*at..]
                .iter()
                .position(|&b| b == b'\n')
                .context("hdr header truncated")?;
            let s = String::from_utf8_lossy(&bytes[*at..*at + end]).into_owned();
            *at += end + 1;
            Ok(s)
        };
        let magic = line(&mut at)?;
        ensure!(magic.starts_with("#?"), "not a Radiance hdr file");
        loop {
            let l = line(&mut at)?;
            if l.is_empty() {
                break;
            }
            if let Some(f) = l.strip_prefix("FORMAT=") {
                ensure!(f == "32-bit_rle_rgbe", "unsupported hdr format {f}");
            }
        }
        let res = line(&mut at)?;
        let parts: Vec<&str> = res.split_whitespace().collect();
        ensure!(
            parts.len() == 4 && parts[0] == "-Y" && parts[2] == "+X",
            "unsupported hdr orientation {res}"
        );
        let height: usize = parts[1].parse()?;
        let width: usize = parts[3].parse()?;
        let mut rgbe = vec![[0u8; 4]; width * height];
        let data = &bytes[at..];
        let mut p = 0usize;
        let get = |p: &mut usize| -> anyhow::Result<u8> {
            let b = *data.get(*p).context("hdr pixel data truncated")?;
            *p += 1;
            Ok(b)
        };
        for y in 0..height {
            let row = &mut rgbe[y * width..][..width];
            let rle = (8..32768).contains(&width)
                && data.get(p..p + 2) == Some(&[2, 2])
                && data.get(p + 2).is_some_and(|b| b & 0x80 == 0);
            if !rle {
                for px in row.iter_mut() {
                    for c in px.iter_mut() {
                        *c = get(&mut p)?;
                    }
                }
                continue;
            }
            let w = ((data[p + 2] as usize) << 8) | data[p + 3] as usize;
            ensure!(w == width, "hdr scanline width {w}, expected {width}");
            p += 4;
            for c in 0..4 {
                let mut x = 0;
                while x < width {
                    let n = get(&mut p)? as usize;
                    if n > 128 {
                        let v = get(&mut p)?;
                        let n = n - 128;
                        ensure!(x + n <= width, "hdr run overflows scanline");
                        for px in &mut row[x..x + n] {
                            px[c] = v;
                        }
                        x += n;
                    } else {
                        if n == 0 {
                            bail!("hdr run of length 0");
                        }
                        ensure!(x + n <= width, "hdr run overflows scanline");
                        for px in &mut row[x..x + n] {
                            px[c] = get(&mut p)?;
                        }
                        x += n;
                    }
                }
            }
        }
        let texels = rgbe
            .iter()
            .map(|&[r, g, b, e]| {
                if e == 0 {
                    [0.0; 3]
                } else {
                    let f = 2f32.powi(e as i32 - 136);
                    [r as f32 * f, g as f32 * f, b as f32 * f]
                }
            })
            .collect();
        Ok(Self {
            width: width as u32,
            height: height as u32,
            texels,
            yaw: 0.0,
        })
    }

    /// Multiplies every texel by `k`.
    pub fn scaled(mut self, k: f32) -> Self {
        for t in &mut self.texels {
            *t = t.map(|c| c * k);
        }
        self
    }

    /// Irradiance divided by pi as 9 SH coefficients (rgb in xyz), with the cosine lobe folded in:
    /// the shader evaluates sum(c_i * Y_i(n)) and multiplies by albedo. The yaw is applied.
    pub fn irradiance_sh(&self) -> [[f32; 4]; 9] {
        let mut sh = [[0.0f64; 3]; 9];
        let (w, h) = (self.width as usize, self.height as usize);
        let d_lon = 2.0 * PI as f64 / w as f64;
        let d_lat = PI as f64 / h as f64;
        let (s, c) = self.yaw.sin_cos();
        for y in 0..h {
            let v = (y as f32 + 0.5) / h as f32;
            let lat = 0.5 * PI - v * PI;
            let d_omega = lat.cos() as f64 * d_lon * d_lat;
            for x in 0..w {
                let d0 = dir_of((x as f32 + 0.5) / w as f32, v);
                // Rotating the image by yaw rotates each texel's direction by yaw.
                let d = Vec3::new(c * d0.x - s * d0.y, s * d0.x + c * d0.y, d0.z);
                let basis = sh_basis(d);
                let t = self.texels[y * w + x];
                for (k, b) in basis.iter().enumerate() {
                    for ch in 0..3 {
                        sh[k][ch] += t[ch] as f64 * *b as f64 * d_omega;
                    }
                }
            }
        }
        // Cosine-lobe convolution per band, divided by pi.
        let band = [1.0, 2.0 / 3.0, 2.0 / 3.0, 2.0 / 3.0, 0.25, 0.25, 0.25, 0.25, 0.25];
        let mut out = [[0.0f32; 4]; 9];
        for k in 0..9 {
            for ch in 0..3 {
                out[k][ch] = (sh[k][ch] * band[k]) as f32;
            }
        }
        out
    }
}

/// Real spherical harmonics up to band 2; must match `sh_irradiance` in shade.wgsl.
fn sh_basis(d: Vec3) -> [f32; 9] {
    [
        0.282095,
        0.488603 * d.y,
        0.488603 * d.z,
        0.488603 * d.x,
        1.092548 * d.x * d.y,
        1.092548 * d.y * d.z,
        0.315392 * (3.0 * d.z * d.z - 1.0),
        1.092548 * d.x * d.z,
        0.546274 * (d.x * d.x - d.y * d.y),
    ]
}

/// Baked environment textures.
pub struct EnvGpu {
    pub sky_view: wgpu::TextureView,
    pub spec_view: wgpu::TextureView,
    pub dfg_view: wgpu::TextureView,
    pub sh: [[f32; 4]; 9],
}

#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct BakeParams {
    size: u32,
    mip: u32,
    roughness: f32,
    yaw: f32,
    src_size: u32,
    samples: u32,
    _pad: [u32; 2],
}

fn cube(device: &wgpu::Device, label: &str, size: u32, mips: u32) -> wgpu::Texture {
    device.create_texture(&wgpu::TextureDescriptor {
        label: Some(label),
        size: wgpu::Extent3d {
            width: size,
            height: size,
            depth_or_array_layers: 6,
        },
        mip_level_count: mips,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::Rgba16Float,
        usage: wgpu::TextureUsages::STORAGE_BINDING | wgpu::TextureUsages::TEXTURE_BINDING,
        view_formats: &[],
    })
}

fn mip_view(t: &wgpu::Texture, mip: u32, dim: wgpu::TextureViewDimension) -> wgpu::TextureView {
    t.create_view(&wgpu::TextureViewDescriptor {
        dimension: Some(dim),
        base_mip_level: mip,
        mip_level_count: Some(1),
        ..Default::default()
    })
}

impl EnvGpu {
    pub fn bake(device: &wgpu::Device, queue: &wgpu::Queue, img: &EnvImage) -> Self {
        let sh = img.irradiance_sh();
        let rgba: Vec<[f32; 4]> = img.texels.iter().map(|t| [t[0], t[1], t[2], 1.0]).collect();
        let equirect = device.create_texture_with_data(
            queue,
            &wgpu::TextureDescriptor {
                label: Some("env equirect"),
                size: wgpu::Extent3d {
                    width: img.width,
                    height: img.height,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: wgpu::TextureFormat::Rgba32Float,
                usage: wgpu::TextureUsages::TEXTURE_BINDING,
                view_formats: &[],
            },
            wgpu::util::TextureDataOrder::LayerMajor,
            bytemuck::cast_slice(&rgba),
        );
        let sky_mips = SKY_SIZE.ilog2() + 1;
        let sky = cube(device, "env sky", SKY_SIZE, sky_mips);
        let spec = cube(device, "env specular", SPEC_SIZE, SPEC_MIPS);
        let dfg = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("dfg"),
            size: wgpu::Extent3d {
                width: DFG_SIZE,
                height: DFG_SIZE,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba16Float,
            usage: wgpu::TextureUsages::STORAGE_BINDING | wgpu::TextureUsages::TEXTURE_BINDING,
            view_formats: &[],
        });
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("env bake"),
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            mipmap_filter: wgpu::MipmapFilterMode::Linear,
            ..Default::default()
        });

        let entry = |name: &str| {
            let module = shader(device, name, &[&wgsl_section(ENV_WGSL, name)]);
            compute_pipeline(device, &module, name)
        };
        let to_cube = entry("to_cube");
        let downsample = entry("downsample");
        let prefilter = entry("prefilter");
        let dfg_pipe = entry("integrate_dfg");
        let params = |p: BakeParams| {
            device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some("bake params"),
                contents: bytemuck::bytes_of(&p),
                usage: wgpu::BufferUsages::UNIFORM,
            })
        };
        let base = BakeParams {
            size: SKY_SIZE,
            mip: 0,
            roughness: 0.0,
            yaw: img.yaw,
            src_size: SKY_SIZE,
            samples: 0,
            _pad: [0; 2],
        };
        let mut enc = device.create_command_encoder(&Default::default());
        {
            let mut pass = enc.begin_compute_pass(&Default::default());
            let groups = |size: u32| size.div_ceil(8);
            // Equirect to cube mip 0.
            let p = params(base);
            let dst = mip_view(&sky, 0, wgpu::TextureViewDimension::D2Array);
            let eq_view = equirect.create_view(&Default::default());
            let bg = bind_group_entries(
                device,
                &to_cube.get_bind_group_layout(0),
                &[
                    p.as_entire_binding(),
                    wgpu::BindingResource::TextureView(&eq_view),
                    wgpu::BindingResource::TextureView(&dst),
                ],
            );
            pass.set_pipeline(&to_cube);
            pass.set_bind_group(0, &bg, &[]);
            pass.dispatch_workgroups(groups(SKY_SIZE), groups(SKY_SIZE), 6);
            // Mip chain by 2x2 box filter.
            for mip in 1..sky_mips {
                let size = SKY_SIZE >> mip;
                let p = params(BakeParams { size, mip, ..base });
                let src = mip_view(&sky, mip - 1, wgpu::TextureViewDimension::D2Array);
                let dst = mip_view(&sky, mip, wgpu::TextureViewDimension::D2Array);
                let bg = bind_group_entries(
                    device,
                    &downsample.get_bind_group_layout(0),
                    &[
                        p.as_entire_binding(),
                        wgpu::BindingResource::TextureView(&src),
                        wgpu::BindingResource::TextureView(&dst),
                    ],
                );
                pass.set_pipeline(&downsample);
                pass.set_bind_group(0, &bg, &[]);
                pass.dispatch_workgroups(groups(size), groups(size), 6);
            }
            // GGX prefilter, one roughness per mip.
            let sky_cube = sky.create_view(&wgpu::TextureViewDescriptor {
                dimension: Some(wgpu::TextureViewDimension::Cube),
                ..Default::default()
            });
            for mip in 0..SPEC_MIPS {
                let size = SPEC_SIZE >> mip;
                let p = params(BakeParams {
                    size,
                    mip,
                    roughness: mip as f32 / (SPEC_MIPS - 1) as f32,
                    samples: if mip == 0 { 1 } else { 256 },
                    ..base
                });
                let dst = mip_view(&spec, mip, wgpu::TextureViewDimension::D2Array);
                let bg = bind_group_entries(
                    device,
                    &prefilter.get_bind_group_layout(0),
                    &[
                        p.as_entire_binding(),
                        wgpu::BindingResource::TextureView(&sky_cube),
                        wgpu::BindingResource::Sampler(&sampler),
                        wgpu::BindingResource::TextureView(&dst),
                    ],
                );
                pass.set_pipeline(&prefilter);
                pass.set_bind_group(0, &bg, &[]);
                pass.dispatch_workgroups(groups(size), groups(size), 6);
            }
            let p = params(BakeParams {
                size: DFG_SIZE,
                samples: 512,
                ..base
            });
            let dfg_view = dfg.create_view(&Default::default());
            let bg = bind_group_entries(
                device,
                &dfg_pipe.get_bind_group_layout(0),
                &[p.as_entire_binding(), wgpu::BindingResource::TextureView(&dfg_view)],
            );
            pass.set_pipeline(&dfg_pipe);
            pass.set_bind_group(0, &bg, &[]);
            pass.dispatch_workgroups(groups(DFG_SIZE), groups(DFG_SIZE), 1);
        }
        queue.submit([enc.finish()]);
        let cube_view = |t: &wgpu::Texture| {
            t.create_view(&wgpu::TextureViewDescriptor {
                dimension: Some(wgpu::TextureViewDimension::Cube),
                ..Default::default()
            })
        };
        Self {
            sky_view: cube_view(&sky),
            spec_view: cube_view(&spec),
            dfg_view: dfg.create_view(&Default::default()),
            sh,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extracted_sun_carries_its_illuminance_and_direction() {
        let mut img = EnvImage {
            width: 512,
            height: 256,
            texels: vec![[0.5; 3]; 512 * 256],
            yaw: 0.0,
        };
        // A 3x3 texel sun of radiance 1e4 at u = 0.25 + texel, v = 0.25 (45 degrees up).
        let (w, h) = (512usize, 256usize);
        let (cx, cy) = (w / 4, h / 4);
        let mut expect = 0.0;
        let texel_angle = (2.0 * PI / w as f32) * (PI / h as f32);
        for y in cy - 1..=cy + 1 {
            for x in cx - 1..=cx + 1 {
                img.texels[y * w + x] = [1e4; 3];
                let v = (y as f32 + 0.5) / h as f32;
                expect += (1e4 - 0.5) * texel_angle * ((0.5 - v) * PI).cos();
            }
        }
        let (dir, e) = img.extract_sun(100.0).expect("sun found");
        assert!((e.x - expect).abs() / expect < 1e-3, "{} vs {expect}", e.x);
        let want = dir_of((cx as f32 + 0.5) / w as f32, (cy as f32 + 0.5) / h as f32);
        assert!(dir.dot(want) > 0.9999);
        assert!(img.texels.iter().all(|t| t[0] <= 0.5 + 1e-6), "sun texels are clamped");
        assert!(img.extract_sun(100.0).is_none(), "nothing left to extract");
    }

    #[test]
    fn uniform_environment_gives_flat_irradiance() {
        // Constant radiance L gives irradiance pi * L from every direction, so E / pi = L.
        let img = EnvImage {
            width: 256,
            height: 128,
            texels: vec![[0.5, 1.0, 2.0]; 256 * 128],
            yaw: 0.3,
        };
        let sh = img.irradiance_sh();
        for n in [Vec3::Z, -Vec3::Z, Vec3::X, Vec3::new(0.3, -0.5, 0.81).normalize()] {
            let b = sh_basis(n);
            for (ch, want) in [0.5f32, 1.0, 2.0].iter().enumerate() {
                let e: f32 = (0..9).map(|k| sh[k][ch] * b[k]).sum();
                assert!((e - want).abs() < 0.01 * want, "{n:?} ch {ch}: {e} vs {want}");
            }
        }
    }

    #[test]
    fn rgbe_flat_and_rle_scanlines_parse() {
        let header = b"#?RADIANCE\nFORMAT=32-bit_rle_rgbe\n\n-Y 2 +X 8\n";
        let mut flat = header.to_vec();
        // Row 0 flat: 8 pixels of (128, 64, 32, e=129) -> (0.5, 0.25, 0.125) * 2.
        for _ in 0..8 {
            flat.extend_from_slice(&[128, 64, 32, 129]);
        }
        // Row 1 RLE: each channel one run of 8.
        flat.extend_from_slice(&[2, 2, 0, 8]);
        for v in [128u8, 128, 128, 128] {
            flat.extend_from_slice(&[128 + 8, v]);
        }
        let img = EnvImage::from_hdr(&flat).expect("parses");
        assert_eq!((img.width, img.height), (8, 2));
        assert!((img.texels[0][0] - 1.0).abs() < 1e-6 && (img.texels[0][2] - 0.25).abs() < 1e-6);
        // e = 128 -> 2^-8 * 128 = 0.5.
        assert!((img.texels[8][1] - 0.5).abs() < 1e-6);
    }
}
