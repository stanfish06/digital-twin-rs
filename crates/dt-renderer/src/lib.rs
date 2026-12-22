//! GPU-driven renderer on wgpu (records D1 to D3 in `docs/design.md`).
//!
//! A frame culls instances and clusters on the GPU, draws a visibility buffer, renders four
//! shadow cascades, computes ambient occlusion from depth, shades every pixel once from the
//! visibility buffer with PBR materials and image-based lighting, then tone maps and applies
//! FXAA. Only WebGPU core features and default limits are used, so the same code runs natively
//! and in a browser.

mod env;
mod gpu;
mod material;
mod renderer;
mod scan;
mod scene;
mod shadow;
mod sort;
mod splat;

pub use env::EnvImage;
pub use material::{Material, Pattern};
pub use renderer::{
    Backdrop, Camera, Glass, GlassBend, InstanceStyle, Lighting, MAX_OVERLAYS, Overlay, OverlayDither, OverlaySurface,
    ParticleCloud, ParticleColorBy, Path, Pick, PickHit, Renderer, STATE_HIDDEN, STATE_HIGHLIGHT, STATE_SELECTED,
    ScanHit, Settings, SplatHit,
};
pub use scan::{
    SCAN_CHUNK_DISKS, ScanChunk, ScanColorBy, ScanDraw, ScanKey, ScanNode, ScanPoolFull, ScanStats, ScanTree,
};
pub use scene::{GpuCluster, GpuInstance, GpuLod, GpuMesh, InstanceInput, MeshInput, RenderScene};
#[cfg(not(target_arch = "wasm32"))]
pub use scene::{PrepOptions, build};
pub use splat::{MAX_DRAWN_SPLATS, SPLAT_CHUNK, SplatBuffers, SplatDraw, SplatStats};
