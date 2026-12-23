//! SPZ files, versions 1 to 4: one byte per value, compressed with gzip (1 to 3) or as one zstd
//! stream per attribute (4). The layout follows `load-spz.cc` of Niantic's spz library.

use crate::splat::{Builder, MAX_DEGREE, MAX_SPLATS, SH_COEFFS, Splat, sh_coeffs};
use anyhow::{Context, Result, ensure};
use glam::{Quat, Vec3};
use half::f16;
use std::io::Read;

const MAGIC: &[u8] = b"NGSP";
const LEGACY_HEADER: usize = 16;
const HEADER: usize = 32;
const FLAG_ANTIALIASED: u8 = 1;
/// Colors are stored as 0.5 plus this times the degree 0 coefficient.
const COLOR_SCALE: f32 = 0.15;

struct Header {
    version: u32,
    count: usize,
    degree: u32,
    fractional_bits: u8,
    flags: u8,
}

fn u32_at(b: &[u8], at: usize) -> Result<u32> {
    let v = b
        .get(at..)
        .and_then(|b| b.first_chunk())
        .context("SPZ file truncated")?;
    Ok(u32::from_le_bytes(*v))
}

fn size_at(b: &[u8], at: usize) -> Result<usize> {
    let v = b
        .get(at..)
        .and_then(|b| b.first_chunk())
        .context("SPZ file truncated")?;
    usize::try_from(u64::from_le_bytes(*v)).context("SPZ stream size")
}

impl Header {
    fn parse(b: &[u8]) -> Result<Self> {
        ensure!(b.starts_with(MAGIC), "not an SPZ file");
        let h = Self {
            version: u32_at(b, 4)?,
            count: u32_at(b, 8)? as usize,
            degree: *b.get(12).context("SPZ file truncated")? as u32,
            fractional_bits: *b.get(13).context("SPZ file truncated")?,
            flags: *b.get(14).context("SPZ file truncated")?,
        };
        ensure!(
            (1..=4).contains(&h.version),
            "SPZ version {} is not supported",
            h.version
        );
        ensure!(
            h.count <= MAX_SPLATS,
            "SPZ file with {} splats, more than {MAX_SPLATS}",
            h.count
        );
        ensure!(h.degree <= 4, "SPZ spherical harmonics of degree {}", h.degree);
        ensure!(
            h.fractional_bits < 24,
            "SPZ positions with {} fractional bits",
            h.fractional_bits
        );
        Ok(h)
    }

    /// Bytes per splat of each attribute, in file order: positions, opacities, colors, scales,
    /// rotations and spherical harmonics.
    fn widths(&self) -> [usize; 6] {
        [
            if self.version == 1 { 6 } else { 9 },
            1,
            3,
            3,
            if self.version < 3 { 3 } else { 4 },
            sh_coeffs(self.degree) * 3,
        ]
    }
}

/// Reads `want` bytes and no more, so that a small file cannot unpack into all of the memory.
fn read_exactly(from: impl Read, want: usize) -> Result<Vec<u8>> {
    let mut out = Vec::new();
    from.take(want as u64)
        .read_to_end(&mut out)
        .context("unpacking SPZ data")?;
    ensure!(out.len() == want, "SPZ data ends after {} of {want} bytes", out.len());
    Ok(out)
}

pub fn read(bytes: &[u8]) -> Result<Builder> {
    if bytes.starts_with(MAGIC) {
        let h = Header::parse(bytes)?;
        ensure!(h.version == 4, "SPZ version {} without compression", h.version);
        let streams = *bytes.get(15).context("SPZ file truncated")? as usize;
        let toc = u32_at(bytes, 16)? as usize;
        ensure!(toc >= HEADER, "SPZ table of streams starts in the header");
        let mut at = toc.checked_add(streams * 16).context("SPZ table of streams")?;
        let mut parts: [Vec<u8>; 6] = Default::default();
        for (i, (part, width)) in parts.iter_mut().zip(h.widths()).enumerate() {
            let want = width * h.count;
            if want == 0 {
                continue;
            }
            ensure!(i < streams, "SPZ file has {streams} streams, stream {i} is missing");
            // Streams follow each other in the order of the table.
            let packed = size_at(bytes, toc + i * 16)?;
            let end = at.checked_add(packed).context("SPZ stream size")?;
            let data = bytes.get(at..end).context("SPZ file truncated")?;
            let stream =
                ruzstd::decoding::StreamingDecoder::new(data).map_err(|e| anyhow::anyhow!("SPZ stream {i}: {e}"))?;
            *part = read_exactly(stream, want)?;
            at = end;
        }
        return unpack(&h, parts.each_ref().map(Vec::as_slice));
    }
    let mut stream = flate2::read::GzDecoder::new(bytes);
    let head = read_exactly(&mut stream, LEGACY_HEADER)?;
    let h = Header::parse(&head)?;
    ensure!(h.version < 4, "SPZ version 4 in a gzip stream");
    let widths = h.widths();
    let data = read_exactly(&mut stream, widths.iter().sum::<usize>() * h.count)?;
    let mut rest = data.as_slice();
    let parts = widths.map(|w| {
        let (part, tail) = rest.split_at(w * h.count);
        rest = tail;
        part
    });
    unpack(&h, parts)
}

fn unpack(h: &Header, [positions, opacities, colors, scales, rotations, sh]: [&[u8]; 6]) -> Result<Builder> {
    let mut out = Builder::new(h.degree, h.flags & FLAG_ANTIALIASED != 0, false);
    let [wp, _, _, _, wr, wsh] = h.widths();
    let kept = sh_coeffs(h.degree.min(MAX_DEGREE));
    let step = 1.0 / (1u32 << h.fractional_bits) as f32;
    for i in 0..h.count {
        let p = &positions[i * wp..][..wp];
        let position = Vec3::from_array([0, 1, 2].map(|k| {
            if h.version == 1 {
                f16::from_le_bytes([p[2 * k], p[2 * k + 1]]).to_f32()
            } else {
                // 24-bit signed, sign-extended by the shift back.
                let v = i32::from_le_bytes([0, p[3 * k], p[3 * k + 1], p[3 * k + 2]]) >> 8;
                v as f32 * step
            }
        }));
        let r = &rotations[i * wr..][..wr];
        let rotation = if h.version < 3 {
            first_three(r)
        } else {
            smallest_three(r)
        };
        let mut coeffs = [Vec3::ZERO; SH_COEFFS];
        for (c, b) in coeffs
            .iter_mut()
            .zip(sh[i * wsh..][..wsh].as_chunks::<3>().0)
            .take(kept)
        {
            *c = Vec3::from_array(b.map(|v| (v as f32 - 128.0) / 128.0));
        }
        let three = |b: &[u8]| Vec3::new(b[3 * i] as f32, b[3 * i + 1] as f32, b[3 * i + 2] as f32);
        out.push(&Splat {
            position,
            rotation,
            scale: (three(scales) / 16.0 - 10.0).exp(),
            opacity: opacities[i] as f32 / 255.0,
            color: (three(colors) / 255.0 - 0.5) / COLOR_SCALE * crate::splat::SH_C0 + 0.5,
            sh: coeffs,
        })?;
    }
    Ok(out)
}

/// x, y and z as bytes from -1 to 1; w is positive.
fn first_three(b: &[u8]) -> Quat {
    let v = Vec3::new(b[0] as f32, b[1] as f32, b[2] as f32) / 127.5 - 1.0;
    Quat::from_xyzw(v.x, v.y, v.z, (1.0 - v.length_squared()).max(0.0).sqrt())
}

/// The index of the largest component in the top 2 bits, then the other three from the highest
/// bits down, each a sign and 9 bits.
fn smallest_three(b: &[u8]) -> Quat {
    let mut packed = u32::from_le_bytes([b[0], b[1], b[2], b[3]]);
    let largest = (packed >> 30) as usize;
    let mut v = [0.0f32; 4];
    for i in (0..4).rev().filter(|i| *i != largest) {
        let size = (packed & 511) as f32 / 511.0 * std::f32::consts::FRAC_1_SQRT_2;
        v[i] = if packed & 512 != 0 { -size } else { size };
        packed >>= 10;
    }
    v[largest] = (1.0 - v.iter().map(|c| c * c).sum::<f32>()).max(0.0).sqrt();
    Quat::from_array(v)
}
