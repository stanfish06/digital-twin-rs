//! The packed scan: disks, chunks, the detail tree over them and the file that carries them.
//!
//! A `.dtscan` file is a head of `HEAD` bytes, the data of every chunk, and an index with the tree
//! and all chunk bounds. A reader takes the head and the index and then any chunk by its byte range,
//! so a scan can be larger than memory (record D8).

use anyhow::{Context, bail, ensure};
use bytemuck::{Pod, Zeroable};
use glam::{Vec2, Vec3};
use serde::{Deserialize, Serialize};
use std::ops::Range;

const MAGIC: &[u8; 4] = b"DTSC";
const VERSION: u32 = 3;
/// Largest index that is read, in bytes: more than the 100 MB of a scan with 2^32 points.
const MAX_INDEX: u64 = 512 << 20;
/// Bytes at the start of a file: magic, version, and the byte position and length of the index.
pub const HEAD: usize = 24;
/// Bytes per disk in a file: the packed disk and the index of its point in the source file.
const DISK_BYTES: usize = size_of::<PackedDisk>() + 4;
/// Extension of packed scan files.
pub const EXTENSION: &str = "dtscan";

/// Most disks in a chunk.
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

/// Up to `CHUNK_DISKS` disks near each other, coarse to fine: the first `levels[l]` disks hold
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

/// Place of a chunk in the file and in the tree. The children of a node hold the same surface in
/// more detail, so a view draws either the node or its children. The leaves hold every kept point.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Pod, Zeroable)]
pub struct ScanNode {
    /// Byte position of the chunk's data in the file.
    pub offset: u64,
    /// Edge of the cells that hold one disk each here, in source units; 0 in a leaf.
    pub spacing: f32,
    /// Node number of the first child; the others follow it. Parents come before their children.
    pub first: u32,
    pub children: u32,
    pub reserved: u32,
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
    /// Points kept: the disks of all leaves.
    pub disks: u64,
    pub has_rgb: bool,
    pub has_intensity: bool,
    pub has_class: bool,
    /// Source intensities that map to 0 and 255.
    pub intensity_range: [f32; 2],
    pub median_radius: f32,
}

/// All of a scan but its disks.
#[derive(Clone, Debug, PartialEq)]
pub struct ScanIndex {
    pub meta: ScanMeta,
    /// Node 0 is the root.
    pub chunks: Vec<ScanChunk>,
    pub nodes: Vec<ScanNode>,
}

/// The disks of one chunk.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ScanData {
    pub disks: Vec<PackedDisk>,
    /// Index of each disk's point in the source file.
    pub source: Vec<u32>,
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

impl ScanData {
    #[cfg(feature = "convert")]
    pub(crate) fn write(&self, out: &mut impl std::io::Write) -> std::io::Result<u64> {
        out.write_all(bytemuck::cast_slice(&self.disks))?;
        out.write_all(bytemuck::cast_slice(&self.source))?;
        Ok((self.disks.len() * DISK_BYTES) as u64)
    }
}

/// The first bytes of a file whose index is at `index`.
#[cfg(feature = "convert")]
pub(crate) fn head(index: Range<u64>) -> [u8; HEAD] {
    let mut out = [0; HEAD];
    out[..4].copy_from_slice(MAGIC);
    out[4..8].copy_from_slice(&VERSION.to_le_bytes());
    out[8..16].copy_from_slice(&index.start.to_le_bytes());
    out[16..].copy_from_slice(&(index.end - index.start).to_le_bytes());
    out
}

impl ScanIndex {
    /// Where the index of a file is, from its first `HEAD` bytes.
    pub fn locate(head: &[u8]) -> anyhow::Result<Range<u64>> {
        ensure!(
            head.starts_with(MAGIC),
            "not a packed scan; convert point clouds with `make scan-convert`"
        );
        let word = |at: usize| -> anyhow::Result<u64> {
            let bytes = head.get(at..at + 8).context("scan file truncated")?;
            Ok(u64::from_le_bytes(bytes.try_into()?))
        };
        let version = (word(4)? & 0xffff_ffff) as u32;
        if version != VERSION {
            bail!("scan file version {version}, expected {VERSION}; convert it again");
        }
        let (start, len) = (word(8)?, word(16)?);
        let end = start.checked_add(len).context("scan file has a bad length")?;
        ensure!(start >= HEAD as u64, "scan file index lies in its head");
        ensure!(len <= MAX_INDEX, "scan file has an index of {len} bytes");
        Ok(start..end)
    }

    /// Bytes of the index: JSON metadata length and bytes, node count, chunks, nodes. Little endian.
    #[cfg(feature = "convert")]
    pub(crate) fn to_bytes(&self) -> Vec<u8> {
        let json = serde_json::to_vec(&self.meta).expect("scan metadata serializes");
        let mut out = Vec::with_capacity(8 + json.len() + self.nodes.len() * 72);
        out.extend_from_slice(&(json.len() as u32).to_le_bytes());
        out.extend_from_slice(&json);
        out.extend_from_slice(&(self.nodes.len() as u32).to_le_bytes());
        out.extend_from_slice(bytemuck::cast_slice(&self.chunks));
        out.extend_from_slice(bytemuck::cast_slice(&self.nodes));
        out
    }

    /// Reads the index from the bytes that `locate` named; `start` is where they were in the file.
    pub fn parse(bytes: &[u8], start: u64) -> anyhow::Result<Self> {
        let mut at = 0usize;
        let mut take = |n: usize| -> anyhow::Result<&[u8]> {
            let end = at.checked_add(n).context("scan file has a bad length")?;
            let s = bytes.get(at..end).context("scan file truncated")?;
            at = end;
            Ok(s)
        };
        let json = u32::from_le_bytes(take(4)?.try_into()?) as usize;
        let meta: ScanMeta = serde_json::from_slice(take(json)?)?;
        let n = u32::from_le_bytes(take(4)?.try_into()?) as usize;
        // pod_collect_to_vec copies, so the file bytes need no alignment.
        let chunks: Vec<ScanChunk> = bytemuck::pod_collect_to_vec(take(n.saturating_mul(size_of::<ScanChunk>()))?);
        let nodes: Vec<ScanNode> = bytemuck::pod_collect_to_vec(take(n.saturating_mul(size_of::<ScanNode>()))?);
        let index = Self { meta, chunks, nodes };
        index.check(start)?;
        Ok(index)
    }

    /// Draws, picks and the walk through the tree rely on these, so a damaged file must not get past
    /// here.
    fn check(&self, data_end: u64) -> anyhow::Result<()> {
        ensure!(!self.nodes.is_empty(), "scan file without chunks");
        let mut leaves = 0u64;
        // Children are numbered through in the order of their parents: every node but the root then
        // has one parent, which comes before it.
        let mut next = 1u64;
        for (i, (c, n)) in self.chunks.iter().zip(&self.nodes).enumerate() {
            ensure!(
                (1..=CHUNK_DISKS as u32).contains(&c.count),
                "scan chunk {i} has {} disks",
                c.count
            );
            let end = n.offset.checked_add(c.count as u64 * DISK_BYTES as u64);
            ensure!(
                n.offset >= HEAD as u64 && end.is_some_and(|e| e <= data_end),
                "scan chunk {i} lies outside the file"
            );
            ensure!(
                c.origin.iter().all(|v| v.is_finite()) && c.size.is_finite() && c.size > 0.0,
                "scan chunk {i} has no valid box"
            );
            ensure!(
                c.radius.is_finite() && c.radius >= 0.0 && n.spacing.is_finite() && n.spacing >= 0.0,
                "scan chunk {i} has a bad radius or spacing"
            );
            // Level 0 is one cell. The renderer coarsens until its budget holds and relies on that.
            ensure!(
                c.levels[0] == 1 && c.levels.is_sorted() && c.levels[LEVELS - 1] as u32 <= c.count,
                "scan chunk {i} has bad detail levels"
            );
            if n.children == 0 {
                leaves += c.count as u64;
                continue;
            }
            ensure!(
                n.first as u64 == next && next > i as u64,
                "scan chunk {i} has bad children"
            );
            next += n.children as u64;
            let children = self
                .nodes
                .get(n.first as usize..next as usize)
                .with_context(|| format!("scan chunk {i} has children outside the file"))?;
            ensure!(
                children.iter().all(|k| k.spacing <= n.spacing),
                "scan chunk {i} is finer than its children"
            );
        }
        ensure!(next == self.nodes.len() as u64, "scan file has chunks outside its tree");
        ensure!(leaves == self.meta.disks, "scan file disks do not match its index");
        Ok(())
    }

    /// Where the data of chunk `i` is in the file.
    pub fn range(&self, i: u32) -> Range<u64> {
        let start = self.nodes[i as usize].offset;
        start..start + self.chunks[i as usize].count as u64 * DISK_BYTES as u64
    }

    /// The disks of chunk `i` from the bytes at `range(i)`.
    pub fn read(&self, i: u32, bytes: &[u8]) -> anyhow::Result<ScanData> {
        let n = self.chunks[i as usize].count as usize;
        ensure!(
            bytes.len() == n * DISK_BYTES,
            "scan chunk {i} came with {} bytes",
            bytes.len()
        );
        let (disks, source) = bytes.split_at(n * size_of::<PackedDisk>());
        Ok(ScanData {
            disks: bytemuck::pod_collect_to_vec(disks),
            source: bytemuck::pod_collect_to_vec(source),
        })
    }

    /// Source coordinate of a disk position.
    pub fn source_position(&self, p: Vec3) -> [f64; 3] {
        let o = self.meta.origin;
        [o[0] + p.x as f64, o[1] + p.y as f64, o[2] + p.z as f64]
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

    /// A root over two leaves of one disk each, with their data.
    fn index() -> ScanIndex {
        let node = |i: u64, spacing, first, children| ScanNode {
            offset: HEAD as u64 + i * DISK_BYTES as u64,
            spacing,
            first,
            children,
            reserved: 0,
        };
        ScanIndex {
            meta: ScanMeta {
                source: "a.las".into(),
                origin: [494_000.0, 4_877_000.5, 130.0],
                min: [0.0; 3],
                max: [1.0; 3],
                source_points: 9,
                disks: 2,
                has_rgb: true,
                has_intensity: false,
                has_class: false,
                intensity_range: [0.0, 1.0],
                median_radius: 0.01,
            },
            chunks: vec![chunk(); 3],
            nodes: vec![node(2, 0.5, 1, 2), node(0, 0.0, 0, 0), node(1, 0.0, 0, 0)],
        }
    }

    #[cfg(feature = "convert")]
    #[test]
    fn file_round_trip_and_damage() {
        let index = index();
        let end = HEAD as u64 + 3 * DISK_BYTES as u64;
        let bytes = index.to_bytes();
        assert_eq!(ScanIndex::parse(&bytes, end).unwrap(), index);
        assert!(ScanIndex::parse(&bytes[..bytes.len() - 1], end).is_err());
        assert!(ScanIndex::parse(&bytes, end - 1).is_err(), "data past its end");
        let head = head(end..end + bytes.len() as u64);
        assert_eq!(ScanIndex::locate(&head).unwrap(), end..end + bytes.len() as u64);
        assert!(ScanIndex::locate(&head[..20]).is_err());
        let mut old = head;
        old[4] = 2;
        for (bytes, says) in [(&old[..], "convert it again"), (b"ply\n", "scan-convert")] {
            let e = ScanIndex::locate(bytes).unwrap_err().to_string();
            assert!(e.contains(says), "{e}");
        }
        let damage: [fn(&mut ScanIndex); 11] = [
            |s| s.chunks[1].count = 0,
            |s| s.chunks[1].count = 5000,
            |s| s.chunks[2].levels = [0; LEVELS],
            |s| s.chunks[0].size = f32::NAN,
            |s| s.chunks[0].radius = f32::INFINITY,
            |s| s.nodes[1].offset = u64::MAX,
            |s| s.nodes[0].children = 3,
            |s| s.nodes[0].children = 1,
            |s| s.nodes[0].first = 0,
            |s| s.nodes[2].spacing = 0.6,
            |s| s.meta.disks = 3,
        ];
        for (i, f) in damage.iter().enumerate() {
            let mut bad = index.clone();
            f(&mut bad);
            assert!(ScanIndex::parse(&bad.to_bytes(), end).is_err(), "damage {i}");
        }
    }

    #[cfg(feature = "convert")]
    #[test]
    fn chunk_data_round_trip() {
        let data = ScanData {
            disks: vec![PackedDisk([1, 2, 3, 4])],
            source: vec![5],
        };
        let mut bytes = Vec::new();
        assert_eq!(data.write(&mut bytes).unwrap(), DISK_BYTES as u64);
        assert_eq!(index().read(1, &bytes).unwrap(), data);
        assert!(index().read(1, &bytes[1..]).is_err());
    }
}
