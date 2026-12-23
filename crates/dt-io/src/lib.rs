//! Asset readers. A point cloud (LAS, LAZ, E57, PLY) becomes a packed scan: one oriented Gaussian
//! disk per kept point, fitted to its nearest neighbours and packed into 16 bytes, in chunks with
//! coarser chunks above them (records D45 and D8 in `docs/design.md`). [`ScanIndex`] says where in
//! the file each chunk is.
//!
//! Trained Gaussian splats (PLY, SPZ, GLB) become [`splat::Splats`] (record D9). Triangle meshes of
//! sites (GLB) become a [`mesh::Mesh`] (record D46).
//!
//! The `convert` feature holds the point cloud readers and the fit; browser builds leave it out and
//! load the packed file that `scan-convert` writes. Splat files need no conversion.

#[cfg(feature = "convert")]
mod convert;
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
mod tree;

#[cfg(feature = "convert")]
pub use convert::convert;
#[cfg(feature = "convert")]
pub use fit::FitOptions;
#[cfg(feature = "convert")]
pub use points::{PointCloud, read_blocks};
pub use scan::{
    CHUNK_DISKS, Disk, HEAD, LEVELS, PackedDisk, ScanChunk, ScanData, ScanIndex, ScanMeta, ScanNode, tangent_basis,
};

/// Whether a file is a packed scan, by its extension.
pub fn is_packed(path: &std::path::Path) -> bool {
    path.extension()
        .is_some_and(|e| e.eq_ignore_ascii_case(scan::EXTENSION))
}
