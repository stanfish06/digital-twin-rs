//! Trained Gaussian splats in the form the renderer draws: 32 bytes a splat, its view-dependent
//! color in a second list, in spatial chunks whose most visible splats come first (record D9 in
//! `docs/design.md`).
//!
//! Positions and orientations stay in the frame of the file. Its readers are in `ply.rs`,
//! `spz.rs` and `glb.rs`, and all of them build for wasm32.

use anyhow::{Result, bail, ensure};
use bytemuck::{Pod, Zeroable};
use glam::{Mat3, Quat, Vec3};
use half::f16;

/// Splats of every chunk but the last.
pub const CHUNK_SPLATS: usize = 4096;
/// Most splats in one file. Browsers have 4 GB of memory for everything, and reading takes about
/// 250 bytes per splat.
pub const MAX_SPLATS: usize = if cfg!(target_arch = "wasm32") { 1 << 22 } else { 1 << 24 };
/// Highest degree of the spherical harmonics that is kept.
pub const MAX_DEGREE: u32 = 3;
/// Coefficients per color channel above degree 0, at `MAX_DEGREE`.
pub const SH_COEFFS: usize = 15;
/// Value of the degree 0 spherical harmonic.
pub const SH_C0: f32 = 0.282_094_8;
/// A splat ends at this many standard deviations.
pub const CUTOFF: f32 = 3.0;
/// Splats below this opacity change no 8-bit pixel and are dropped.
const MIN_OPACITY: f32 = 1.0 / 255.0;

/// Coefficients per color channel above degree 0.
pub fn sh_coeffs(degree: u32) -> usize {
    ((degree + 1) * (degree + 1) - 1) as usize
}

/// 32-bit words that hold one splat's coefficients, one byte each.
pub fn sh_words(degree: u32) -> usize {
    (sh_coeffs(degree) * 3).div_ceil(4)
}

/// One splat with every value decoded.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Splat {
    pub position: Vec3,
    pub rotation: Quat,
    /// Standard deviations along the rotated axes.
    pub scale: Vec3,
    pub opacity: f32,
    /// Color without the view-dependent part, not clamped.
    pub color: Vec3,
    /// Coefficients of degrees 1 to 3, each for red, green and blue.
    pub sh: [Vec3; SH_COEFFS],
}

impl Splat {
    /// Color seen along the unit vector `dir`, which points from the camera to the splat.
    pub fn color_from(&self, dir: Vec3) -> Vec3 {
        let basis = sh_basis(dir);
        let view: Vec3 = self.sh.iter().zip(basis).map(|(c, b)| *c * b).sum();
        (self.color + view).max(Vec3::ZERO)
    }
}

/// Real spherical harmonics of degrees 1 to 3 with the Condon-Shortley phase, ordered by degree
/// and then from the lowest order to the highest.
pub fn sh_basis(d: Vec3) -> [f32; SH_COEFFS] {
    let Vec3 { x, y, z } = d;
    let (xx, yy, zz) = (x * x, y * y, z * z);
    [
        -0.488_602_5 * y,
        0.488_602_5 * z,
        -0.488_602_5 * x,
        1.092_548_4 * x * y,
        -1.092_548_4 * y * z,
        0.315_391_57 * (2.0 * zz - xx - yy),
        -1.092_548_4 * x * z,
        0.546_274_2 * (xx - yy),
        -0.590_043_6 * y * (3.0 * xx - yy),
        2.890_611_4 * x * y * z,
        -0.457_045_8 * y * (4.0 * zz - xx - yy),
        0.373_176_34 * z * (2.0 * zz - 3.0 * xx - 3.0 * yy),
        -0.457_045_8 * x * (4.0 * zz - xx - yy),
        1.445_305_7 * z * (xx - yy),
        -0.590_043_6 * x * (xx - 3.0 * yy),
    ]
}

/// Turns coefficients together with their splat. Built once per rotation.
pub struct ShRotation([[f32; SH_COEFFS]; SH_COEFFS]);

impl ShRotation {
    pub fn new(rotation: Quat) -> Self {
        // The new coefficient m is the integral over the sphere of basis m times the turned
        // function. Four Gauss-Legendre rings of eight directions integrate it exactly, as the
        // product has degree 6.
        const RINGS: [(f32, f32); 4] = [
            (-0.861_136_3, 0.347_854_85),
            (-0.339_981_04, 0.652_145_15),
            (0.339_981_04, 0.652_145_15),
            (0.861_136_3, 0.347_854_85),
        ];
        const STEP: f32 = std::f32::consts::TAU / 8.0;
        let back = rotation.inverse();
        let mut m = [[0.0; SH_COEFFS]; SH_COEFFS];
        for (z, weight) in RINGS {
            let r = (1.0 - z * z).sqrt();
            for k in 0..8 {
                let (s, c) = (k as f32 * STEP).sin_cos();
                let d = Vec3::new(r * c, r * s, z);
                let (to, from) = (sh_basis(d), sh_basis(back * d));
                for (row, t) in m.iter_mut().zip(to) {
                    for (v, f) in row.iter_mut().zip(from) {
                        *v += weight * STEP * t * f;
                    }
                }
            }
        }
        Self(m)
    }

    pub fn apply(&self, sh: &[Vec3; SH_COEFFS]) -> [Vec3; SH_COEFFS] {
        self.0.map(|row| row.iter().zip(sh).map(|(w, c)| *c * *w).sum())
    }
}

/// A splat as the renderer's shader reads it.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Pod, Zeroable)]
pub struct PackedSplat {
    pub position: [f32; 3],
    /// See `pack_rotation`.
    pub rotation: u32,
    /// f16 standard deviations.
    pub scale: [u16; 3],
    /// f16 factor of the coefficients, which are stored as signed bytes.
    pub sh_scale: u16,
    /// f16 color without the view-dependent part.
    pub color: [u16; 3],
    /// 16-bit unorm.
    pub opacity: u16,
}

impl PackedSplat {
    pub fn scale(&self) -> Vec3 {
        Vec3::from_array(self.scale.map(|v| f16::from_bits(v).to_f32()))
    }

    pub fn color(&self) -> Vec3 {
        Vec3::from_array(self.color.map(|v| f16::from_bits(v).to_f32()))
    }
}

/// The three smaller components in 10 bits each, x in the lowest, and the index of the largest in
/// the top 2 bits. Zero is stored exactly.
pub fn pack_rotation(q: Quat) -> u32 {
    let v = q.to_array();
    let largest = (1..4).fold(0, |a, i| if v[i].abs() > v[a].abs() { i } else { a });
    // q and -q are the same rotation, so the largest component can be taken as positive.
    let sign = if v[largest] < 0.0 { -1.0 } else { 1.0 };
    let mut out = (largest as u32) << 30;
    for (k, i) in (0..4).filter(|i| *i != largest).enumerate() {
        let n = (v[i] * sign * std::f32::consts::SQRT_2 * 511.0)
            .round()
            .clamp(-511.0, 511.0);
        out |= ((n as i32 + 512) as u32) << (10 * k);
    }
    out
}

pub fn unpack_rotation(p: u32) -> Quat {
    let largest = (p >> 30) as usize;
    let mut v = [0.0f32; 4];
    let mut sum = 0.0;
    for (k, i) in (0..4).filter(|i| *i != largest).enumerate() {
        let n = ((p >> (10 * k)) & 1023) as f32 - 512.0;
        v[i] = n / 511.0 * std::f32::consts::FRAC_1_SQRT_2;
        sum += v[i] * v[i];
    }
    v[largest] = (1.0f32 - sum).max(0.0).sqrt();
    Quat::from_array(v).normalize()
}

/// A run of splats that are close to each other, ordered from the most visible to the least.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Pod, Zeroable)]
pub struct SplatChunk {
    /// Box around the splats out to `CUTOFF`.
    pub min: [f32; 3],
    pub first: u32,
    pub max: [f32; 3],
    pub count: u32,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Splats {
    pub name: String,
    /// Degree of the kept spherical harmonics, 0 to `MAX_DEGREE`.
    pub degree: u32,
    /// Trained with a filter that dims splats smaller than a pixel.
    pub antialiased: bool,
    /// Colors are linear instead of sRGB-encoded.
    pub linear: bool,
    /// Splats in the file, with the dropped ones.
    pub source_count: u32,
    pub splats: Vec<PackedSplat>,
    /// `sh_words(degree)` words per splat.
    pub sh: Vec<u32>,
    /// Index of each splat in the file.
    pub source: Vec<u32>,
    pub chunks: Vec<SplatChunk>,
}

impl Splats {
    /// Reads a PLY, SPZ or GLB file, told apart by its first bytes.
    pub fn from_bytes(name: &str, bytes: &[u8]) -> Result<Self> {
        let builder = match bytes {
            [b'p', b'l', b'y', ..] => crate::ply::read_splats(bytes)?,
            [b'N', b'G', b'S', b'P', ..] | [0x1f, 0x8b, ..] => crate::spz::read(bytes)?,
            [b'g', b'l', b'T', b'F', ..] => crate::glb::read(bytes)?,
            _ => bail!("splat files are PLY, SPZ or GLB"),
        };
        ensure!(!builder.splats.is_empty(), "the file has no visible splats");
        Ok(builder.finish(name))
    }

    /// The color that the screen shows for a color of these splats.
    pub fn display(&self, color: Vec3) -> Vec3 {
        let encode = |v: f32| {
            if v <= 0.003_130_8 {
                v * 12.92
            } else {
                1.055 * v.powf(1.0 / 2.4) - 0.055
            }
        };
        if self.linear {
            Vec3::from_array(color.max(Vec3::ZERO).to_array().map(encode))
        } else {
            color
        }
    }

    pub fn unpack(&self, i: usize) -> Splat {
        let p = &self.splats[i];
        let f = |v: [u16; 3]| Vec3::from_array(v.map(|v| f16::from_bits(v).to_f32()));
        let words = sh_words(self.degree);
        let bytes: &[u8] = bytemuck::cast_slice(&self.sh[i * words..(i + 1) * words]);
        let k = f16::from_bits(p.sh_scale).to_f32() / 127.0;
        let mut sh = [Vec3::ZERO; SH_COEFFS];
        for (c, b) in sh.iter_mut().zip(bytes.as_chunks::<3>().0) {
            *c = Vec3::from_array(b.map(|v| v as i8 as f32 * k));
        }
        Splat {
            position: Vec3::from_array(p.position),
            rotation: unpack_rotation(p.rotation),
            scale: f(p.scale),
            opacity: p.opacity as f32 / 65535.0,
            color: f(p.color),
            sh,
        }
    }
}

/// Packs splats as a reader hands them over.
pub struct Builder {
    degree: u32,
    antialiased: bool,
    linear: bool,
    pushed: u32,
    splats: Vec<PackedSplat>,
    sh: Vec<u32>,
    source: Vec<u32>,
}

impl Builder {
    pub fn new(degree: u32, antialiased: bool, linear: bool) -> Self {
        Self {
            degree: degree.min(MAX_DEGREE),
            antialiased,
            linear,
            pushed: 0,
            splats: Vec::new(),
            sh: Vec::new(),
            source: Vec::new(),
        }
    }

    /// Adds the next splat of the file. Broken and invisible ones only use up their index.
    pub fn push(&mut self, s: &Splat) -> Result<()> {
        ensure!((self.pushed as usize) < MAX_SPLATS, "more than {MAX_SPLATS} splats");
        let index = self.pushed;
        self.pushed += 1;
        let turn = s.rotation.length_squared();
        let sound = s.position.is_finite()
            && s.scale.is_finite()
            && s.color.is_finite()
            && s.sh.iter().all(|c| c.is_finite())
            && turn.is_finite()
            && turn > 1e-12;
        let visible = s.opacity >= MIN_OPACITY;
        if !sound || !visible {
            return Ok(());
        }
        let coeffs = &s.sh[..sh_coeffs(self.degree)];
        let peak = coeffs.iter().fold(0.0f32, |m, c| m.max(c.abs().max_element()));
        // Rounded up, so that no coefficient ends above 1.
        let mut factor = f16::from_f32(peak.min(65504.0));
        if factor.to_f32() < peak && factor.to_bits() < f16::MAX.to_bits() {
            factor = f16::from_bits(factor.to_bits() + 1);
        }
        let k = if peak > 0.0 { 127.0 / factor.to_f32() } else { 0.0 };
        let mut bytes = [0u8; 48];
        for (b, v) in bytes.iter_mut().zip(coeffs.iter().flat_map(|c| c.to_array())) {
            *b = (v * k).round().clamp(-127.0, 127.0) as i8 as u8;
        }
        self.splats.push(PackedSplat {
            sh_scale: factor.to_bits(),
            ..pack(s)
        });
        self.sh.extend(
            bytes[..sh_words(self.degree) * 4]
                .as_chunks::<4>()
                .0
                .iter()
                .map(|b| u32::from_ne_bytes(*b)),
        );
        self.source.push(index);
        Ok(())
    }

    /// Orders the splats into chunks.
    pub fn finish(self, name: &str) -> Splats {
        let at = |i: u32| Vec3::from_array(self.splats[i as usize].position);
        let count = self.splats.len() as u32;
        let (lo, hi) = (0..count).fold((Vec3::MAX, Vec3::MIN), |(lo, hi), i| (lo.min(at(i)), hi.max(at(i))));
        let side = (hi - lo).max_element().max(f32::MIN_POSITIVE);
        let mut order: Vec<(u64, u32)> = (0..count).map(|i| (morton((at(i) - lo) / side), i)).collect();
        order.sort_unstable();
        let mut chunks = Vec::with_capacity(order.len().div_ceil(CHUNK_SPLATS));
        let mut order: Vec<u32> = order.into_iter().map(|(_, i)| i).collect();
        for (c, run) in order.chunks_mut(CHUNK_SPLATS).enumerate() {
            let (min, max) = order_chunk(&self.splats, run);
            chunks.push(SplatChunk {
                min: min.to_array(),
                first: (c * CHUNK_SPLATS) as u32,
                max: max.to_array(),
                count: run.len() as u32,
            });
        }
        let words = sh_words(self.degree);
        let order = || order.iter().map(|i| *i as usize);
        Splats {
            name: name.into(),
            degree: self.degree,
            antialiased: self.antialiased,
            linear: self.linear,
            source_count: self.pushed,
            sh: order()
                .flat_map(|i| &self.sh[i * words..(i + 1) * words])
                .copied()
                .collect(),
            source: order().map(|i| self.source[i]).collect(),
            splats: order().map(|i| self.splats[i]).collect(),
            chunks,
        }
    }
}

/// A splat without its coefficients.
pub fn pack(s: &Splat) -> PackedSplat {
    let half = |v: Vec3| {
        v.to_array()
            .map(|v| f16::from_f32(v.clamp(-65504.0, 65504.0)).to_bits())
    };
    PackedSplat {
        position: s.position.to_array(),
        rotation: pack_rotation(s.rotation.normalize()),
        scale: half(s.scale.abs()),
        sh_scale: 0,
        color: half(s.color),
        opacity: (s.opacity.clamp(0.0, 1.0) * 65535.0).round() as u16,
    }
}

/// Orders one chunk, the indices `run` into `splats`, from the most visible splat to the least, and
/// returns the box around it.
pub fn order_chunk(splats: &[PackedSplat], run: &mut [u32]) -> (Vec3, Vec3) {
    // What a splat adds to the picture: its opacity times its area.
    let weight = |i: u32| {
        let p = &splats[i as usize];
        let Vec3 { x, y, z } = p.scale();
        p.opacity as f32 * (x * y).max(y * z).max(x * z)
    };
    // Equal splats come in scattered order. The renderer leaves out the last ones when there are too
    // many, and neighbors would leave a hole.
    let scatter = |i: u32| i.wrapping_mul(0x9E37_79B9);
    run.sort_by_cached_key(|i| (std::cmp::Reverse(weight(*i).to_bits()), scatter(*i)));
    let (mut min, mut max) = (Vec3::MAX, Vec3::MIN);
    for i in run.iter() {
        let p = &splats[*i as usize];
        let at = Vec3::from_array(p.position);
        let axes = Mat3::from_quat(unpack_rotation(p.rotation)) * Mat3::from_diagonal(p.scale());
        let reach = CUTOFF * Vec3::from_array([0, 1, 2].map(|k| axes.row(k).length()));
        min = min.min(at - reach);
        max = max.max(at + reach);
    }
    (min, max)
}

/// Position along a Z-order curve, for coordinates from 0 to 1.
fn morton(p: Vec3) -> u64 {
    let spread = |v: f32| {
        let mut x = (v.clamp(0.0, 1.0) * 2_097_151.0) as u64;
        x = (x | x << 32) & 0x001f_0000_0000_ffff;
        x = (x | x << 16) & 0x001f_0000_ff00_00ff;
        x = (x | x << 8) & 0x100f_00f0_0f00_f00f;
        x = (x | x << 4) & 0x10c3_0c30_c30c_30c3;
        (x | x << 2) & 0x1249_2492_4924_9249
    };
    spread(p.x) | spread(p.y) << 1 | spread(p.z) << 2
}
