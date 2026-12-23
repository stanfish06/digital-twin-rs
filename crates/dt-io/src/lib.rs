//! Asset readers. A point cloud (LAS, LAZ, E57, PLY) becomes a [`Scan`]: one oriented Gaussian
//! disk per kept point, fitted to its nearest neighbours and packed into 16 bytes, in chunks the
//! renderer culls and thins by distance (record D45 in `docs/design.md`).
//!
//! Trained Gaussian splats (PLY, SPZ, GLB) become [`splat::Splats`] (record D9). Triangle meshes of
//! sites (GLB) become a [`mesh::Mesh`] (record D46).
//!
//! The `convert` feature holds the point cloud readers and the fit; browser builds leave it out and
//! load the packed file that `scan-convert` writes. Splat files need no conversion.

#[cfg(feature = "convert")]
mod fit;
mod glb;
mod gltf;
#[cfg(feature = "convert")]
mod knn;
pub mod mesh;
mod ply;
#[cfg(feature = "convert")]
mod points;
mod scan;
pub mod splat;
mod spz;

#[cfg(feature = "convert")]
pub use fit::{FitOptions, fit};
#[cfg(feature = "convert")]
pub use points::{PointCloud, read_points};
pub use scan::{CHUNK_DISKS, Disk, LEVELS, PackedDisk, Scan, ScanChunk, ScanMeta, tangent_basis};

/// Opens a scan: a packed file as it is, any other point cloud read and fitted with `options`.
#[cfg(feature = "convert")]
pub fn open(path: &std::path::Path, options: &FitOptions) -> anyhow::Result<Scan> {
    use anyhow::Context;
    if path
        .extension()
        .is_some_and(|e| e.eq_ignore_ascii_case(scan::EXTENSION))
    {
        let bytes = std::fs::read(path).with_context(|| format!("reading {}", path.display()))?;
        return Scan::from_bytes(&bytes);
    }
    let cloud = read_points(path)?;
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    fit(&cloud, &name, options)
}
