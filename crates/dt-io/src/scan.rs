//! The packed scan: disks, chunks and the file that carries them.

use anyhow::{Context, bail, ensure};
use bytemuck::{Pod, Zeroable};
use glam::{Vec2, Vec3};
use serde::{Deserialize, Serialize};

const MAGIC: &[u8; 4] = b"DTSC";
const VERSION: u32 = 2;
/// Extension of packed scan files.
#[cfg(feature = "convert")]
pub const EXTENSION: &str = "dtscan";

/// Disks per chunk; every chunk but the last is full, so a disk's chunk is its index divided by
/// this. `scan.wgsl` in dt-renderer relies on it.
pub const CHUNK_DISKS: usize = 4096;

/// Radii are stored as 8-bit exponents below the chunk's largest one, R: R * 2^((v - 255) * RADIUS_STEP),
/// down to R / 65536 in steps of 4.4%. Being relative, they fit source units of any size.
const RADIUS_STEP: f32 = 16.0 / 255.0;

/// One disk in source units, relative to `ScanMeta::origin`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Disk {
    pub position: Vec3,
    /// Unit normal; its sign carries no meaning, the renderer turns it to the viewer.
    pub normal: Vec3,
    /// Angle of the long axis from the first vector of [`tangent_basis`], in [0, pi).
    pub angle: f32,
    /// Standard deviations along the long and short axis.
    pub radius: Vec2,
    pub rgb: [u8; 3],
    /// Intensity scaled to `ScanMeta::intensity_range`.
    pub intensity: u8,
    pub class: u8,
}

/// A disk in 16 bytes. Low bits first:
/// `x16 y16 | z16 normal_x8 normal_y8 | r8 g8 b8 radius_long8 | angle8 radius_short8 intensity8 class8`.
/// Position is relative to the chunk, the normal octahedral. `scan.wgsl` in dt-renderer decodes it.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Pod, Zeroable)]
pub struct PackedDisk(pub [u32; 4]);

/// Detail levels of a chunk. Level l has a cell edge of `size / 2^l`.
pub const LEVELS: usize = 12;

/// A run of `CHUNK_DISKS` disks near each other, coarse to fine: the first `levels[l]` disks hold
/// one from every cell of level l that any disk of the chunk lies in. A distant chunk is drawn from
/// such a prefix, with disks at least as large as the cells.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Pod, Zeroable)]
pub struct ScanChunk {
    pub origin: [f32; 3],
    /// Edge of the cube at `origin` that positions are quantized in.
    pub size: f32,
    pub count: u32,
    /// Largest disk radius, which the packed radii are relative to.
    pub radius: f32,
    pub levels: [u16; LEVELS],
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ScanMeta {
    /// File name of the point cloud.
    pub source: String,
    /// Source coordinate of local zero. Kept in f64: georeferenced scans lie millions of meters
    /// from their origin, where f32 steps are 0.25 m or more.
    pub origin: [f64; 3],
    /// Box of the disk centers, relative to `origin`.
    pub min: [f32; 3],
    pub max: [f32; 3],
    /// Points in the source file.
    pub source_points: u64,
    pub has_rgb: bool,
    pub has_intensity: bool,
    pub has_class: bool,
    /// Source intensities that map to 0 and 255.
    pub intensity_range: [f32; 2],
    pub median_radius: f32,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Scan {
    pub meta: ScanMeta,
    pub chunks: Vec<ScanChunk>,
    pub disks: Vec<PackedDisk>,
    /// Index of each disk's point in the source file.
    pub source_index: Vec<u32>,
}

/// Two unit vectors that complete `n` to a right-handed frame, without a branch on its
/// direction (Duff et al. 2017). `scan.wgsl` holds the same function.
pub fn tangent_basis(n: Vec3) -> (Vec3, Vec3) {
    let s = if n.z >= 0.0 { 1.0 } else { -1.0 };
    let a = -1.0 / (s + n.z);
    let b = n.x * n.y * a;
    (
        Vec3::new(1.0 + s * n.x * n.x * a, s * b, -s * n.x),
        Vec3::new(b, s + n.y * n.y * a, -n.y),
    )
}

fn unorm8(v: f32) -> u32 {
    (v.clamp(0.0, 1.0) * 255.0).round() as u32
}

fn oct_encode(n: Vec3) -> (u32, u32) {
    let p = n / (n.x.abs() + n.y.abs() + n.z.abs());
    let sign = |v: f32| if v >= 0.0 { 1.0 } else { -1.0 };
    let (x, y) = if p.z >= 0.0 {
        (p.x, p.y)
    } else {
        ((1.0 - p.y.abs()) * sign(p.x), (1.0 - p.x.abs()) * sign(p.y))
    };
    (unorm8(x * 0.5 + 0.5), unorm8(y * 0.5 + 0.5))
}

fn oct_decode(x: u32, y: u32) -> Vec3 {
    let (x, y) = (x as f32 / 255.0 * 2.0 - 1.0, y as f32 / 255.0 * 2.0 - 1.0);
    let z = 1.0 - x.abs() - y.abs();
    let t = (-z).max(0.0);
    let shift = |v: f32| if v >= 0.0 { v - t } else { v + t };
    Vec3::new(shift(x), shift(y), z).normalize()
}

/// The normal as it reads back from a packed disk. The long axis angle is measured in this
/// normal's frame, so it has to be taken after quantization.
#[cfg(feature = "convert")]
pub(crate) fn quantized_normal(n: Vec3) -> Vec3 {
    let (x, y) = oct_encode(n);
    oct_decode(x, y)
}

fn radius_code(r: f32, largest: f32) -> u32 {
    (255.0 + (r / largest).log2() / RADIUS_STEP).round().clamp(0.0, 255.0) as u32
}

fn radius_value(v: u32, largest: f32) -> f32 {
    largest * ((v as f32 - 255.0) * RADIUS_STEP).exp2()
}

impl PackedDisk {
    pub fn pack(d: &Disk, chunk: &ScanChunk) -> Self {
        let q = ((d.position - Vec3::from(chunk.origin)) / chunk.size).clamp(Vec3::ZERO, Vec3::ONE) * 65535.0;
        let q = q.round().as_uvec3();
        let (nx, ny) = oct_encode(d.normal);
        // The angle wraps at pi, where the axis is the same line again.
        let angle = (d.angle.rem_euclid(std::f32::consts::PI) / std::f32::consts::PI * 256.0).round() as u32 & 255;
        Self([
            q.x | q.y << 16,
            q.z | nx << 16 | ny << 24,
            d.rgb[0] as u32
                | (d.rgb[1] as u32) << 8
                | (d.rgb[2] as u32) << 16
                | radius_code(d.radius.x, chunk.radius) << 24,
            angle | radius_code(d.radius.y, chunk.radius) << 8 | (d.intensity as u32) << 16 | (d.class as u32) << 24,
        ])
    }

    pub fn unpack(&self, chunk: &ScanChunk) -> Disk {
        let [a, b, c, d] = self.0;
        let q = Vec3::new((a & 0xffff) as f32, (a >> 16) as f32, (b & 0xffff) as f32) / 65535.0;
        Disk {
            position: Vec3::from(chunk.origin) + q * chunk.size,
            normal: oct_decode(b >> 16 & 0xff, b >> 24),
            angle: (d & 0xff) as f32 / 256.0 * std::f32::consts::PI,
            radius: Vec2::new(
                radius_value(c >> 24, chunk.radius),
                radius_value(d >> 8 & 0xff, chunk.radius),
            ),
            rgb: [c as u8, (c >> 8) as u8, (c >> 16) as u8],
            intensity: (d >> 16) as u8,
            class: (d >> 24) as u8,
        }
    }
}

impl Scan {
    pub fn disk(&self, i: usize) -> Option<Disk> {
        Some(self.disks.get(i)?.unpack(self.chunks.get(i / CHUNK_DISKS)?))
    }

    /// Source coordinate of disk `i`, to the quantization step of its chunk.
    pub fn source_position(&self, i: usize) -> Option<[f64; 3]> {
        let p = self.disk(i)?.position;
        let o = self.meta.origin;
        Some([o[0] + p.x as f64, o[1] + p.y as f64, o[2] + p.z as f64])
    }

    /// Magic, version, JSON metadata length and bytes, then chunks, disks and source indices, each
    /// as a u64 byte length and its bytes. Little endian.
    pub fn to_bytes(&self) -> Vec<u8> {
        let json = serde_json::to_vec(&self.meta).expect("scan metadata serializes");
        let mut out = Vec::with_capacity(64 + json.len() + self.disks.len() * 20 + self.chunks.len() * 32);
        out.extend_from_slice(MAGIC);
        out.extend_from_slice(&VERSION.to_le_bytes());
        out.extend_from_slice(&(json.len() as u32).to_le_bytes());
        out.extend_from_slice(&json);
        let sections: [&[u8]; 3] = [
            bytemuck::cast_slice(&self.chunks),
            bytemuck::cast_slice(&self.disks),
            bytemuck::cast_slice(&self.source_index),
        ];
        for s in sections {
            out.extend_from_slice(&(s.len() as u64).to_le_bytes());
            out.extend_from_slice(s);
        }
        out
    }

    pub fn from_bytes(bytes: &[u8]) -> anyhow::Result<Self> {
        let mut at = 0usize;
        let mut take = |n: usize| -> anyhow::Result<&[u8]> {
            let end = at.checked_add(n).context("scan file has a bad length")?;
            let s = bytes.get(at..end).context("scan file truncated")?;
            at = end;
            Ok(s)
        };
        ensure!(
            take(4)? == MAGIC,
            "not a packed scan; convert point clouds with `make scan-convert`"
        );
        let version = u32::from_le_bytes(take(4)?.try_into()?);
        if version != VERSION {
            bail!("scan file version {version}, expected {VERSION}; convert it again");
        }
        let json_len = u32::from_le_bytes(take(4)?.try_into()?) as usize;
        let meta: ScanMeta = serde_json::from_slice(take(json_len)?)?;
        let mut section = |item: usize| -> anyhow::Result<&[u8]> {
            let n = usize::try_from(u64::from_le_bytes(take(8)?.try_into()?))?;
            ensure!(n.is_multiple_of(item), "scan file section of {n} bytes");
            take(n)
        };
        // pod_collect_to_vec copies, so the file bytes need no alignment.
        let chunks: Vec<ScanChunk> = bytemuck::pod_collect_to_vec(section(size_of::<ScanChunk>())?);
        let disks: Vec<PackedDisk> = bytemuck::pod_collect_to_vec(section(size_of::<PackedDisk>())?);
        let source_index: Vec<u32> = bytemuck::pod_collect_to_vec(section(4)?);
        // Draws and picks index by these, so a damaged file must not get past here.
        ensure!(
            chunks.len() == disks.len().div_ceil(CHUNK_DISKS),
            "scan file chunks do not match its disks"
        );
        ensure!(
            source_index.len() == disks.len(),
            "scan file indices do not match its disks"
        );
        for (i, c) in chunks.iter().enumerate() {
            let expected = (disks.len() - i * CHUNK_DISKS).min(CHUNK_DISKS);
            ensure!(c.count as usize == expected, "scan chunk {i} has {} disks", c.count);
            ensure!(
                c.origin.iter().all(|v| v.is_finite()) && c.size.is_finite() && c.size > 0.0,
                "scan chunk {i} has no valid box"
            );
            ensure!(
                c.radius.is_finite() && c.radius >= 0.0,
                "scan chunk {i} has a bad radius"
            );
            // Level 0 is one cell. The renderer coarsens until its budget holds and relies on that.
            ensure!(
                c.levels[0] == 1 && c.levels.is_sorted() && c.levels[LEVELS - 1] as usize <= expected,
                "scan chunk {i} has bad detail levels"
            );
        }
        Ok(Self {
            meta,
            chunks,
            disks,
            source_index,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn chunk() -> ScanChunk {
        ScanChunk {
            origin: [10.0, -4.0, 2.0],
            size: 5.0,
            count: 1,
            radius: 0.06,
            levels: [1; LEVELS],
        }
    }

    #[test]
    fn packing_keeps_position_normal_and_size() {
        let c = chunk();
        for i in 0..500 {
            let t = i as f32 * 0.7;
            let d = Disk {
                position: Vec3::new(
                    10.0 + (t * 0.37).fract() * 5.0,
                    -4.0 + (t * 0.11).fract() * 5.0,
                    2.0 + (t * 0.73).fract() * 5.0,
                ),
                normal: Vec3::new(t.sin(), (t * 1.3).cos(), (t * 0.6).sin()).normalize(),
                angle: (t * 0.9).rem_euclid(std::f32::consts::PI),
                radius: Vec2::new(0.02 + t * 1e-4, 0.01),
                rgb: [i as u8, 7, 250],
                intensity: 99,
                class: 6,
            };
            let u = PackedDisk::pack(&d, &c).unpack(&c);
            assert!(
                (u.position - d.position).length() < 1e-4,
                "position step is size / 65535"
            );
            assert!(
                u.normal.dot(d.normal) > (1.2f32).to_radians().cos(),
                "{} vs {}",
                u.normal,
                d.normal
            );
            let turn = (u.angle - d.angle).abs();
            assert!(turn.min(std::f32::consts::PI - turn) < 0.01);
            assert!((u.radius / d.radius - Vec2::ONE).abs().max_element() < 0.03);
            assert_eq!((u.rgb, u.intensity, u.class), (d.rgb, d.intensity, d.class));
        }
    }

    #[test]
    fn tangent_basis_is_orthonormal_everywhere() {
        for n in [
            Vec3::X,
            Vec3::NEG_X,
            Vec3::Y,
            Vec3::Z,
            Vec3::NEG_Z,
            Vec3::new(0.3, -0.5, -0.8).normalize(),
        ] {
            let (t, b) = tangent_basis(n);
            assert!((t.length() - 1.0).abs() < 1e-5 && (b.length() - 1.0).abs() < 1e-5);
            assert!(t.dot(n).abs() < 1e-5 && b.dot(n).abs() < 1e-5 && t.dot(b).abs() < 1e-5);
            assert!(t.cross(b).dot(n) > 0.999);
        }
    }

    #[test]
    fn file_round_trip_and_damage() {
        let scan = Scan {
            meta: ScanMeta {
                source: "a.las".into(),
                origin: [494_000.0, 4_877_000.5, 130.0],
                min: [0.0; 3],
                max: [1.0; 3],
                source_points: 9,
                has_rgb: true,
                has_intensity: false,
                has_class: false,
                intensity_range: [0.0, 1.0],
                median_radius: 0.01,
            },
            chunks: vec![chunk()],
            disks: vec![PackedDisk([1, 2, 3, 4])],
            source_index: vec![5],
        };
        let bytes = scan.to_bytes();
        assert_eq!(Scan::from_bytes(&bytes).unwrap(), scan);
        assert!(Scan::from_bytes(&bytes[..bytes.len() - 1]).is_err());
        assert!(
            Scan::from_bytes(b"ply\n")
                .unwrap_err()
                .to_string()
                .contains("scan-convert")
        );
        let damage: [fn(&mut ScanChunk); 4] = [
            |c| c.count = 4000,
            |c| c.levels = [0; LEVELS],
            |c| c.size = f32::NAN,
            |c| c.radius = f32::INFINITY,
        ];
        for (i, f) in damage.iter().enumerate() {
            let mut bad = scan.clone();
            f(&mut bad.chunks[0]);
            assert!(Scan::from_bytes(&bad.to_bytes()).is_err(), "damage {i}");
        }
    }
}
