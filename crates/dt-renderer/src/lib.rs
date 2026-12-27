//! GPU-driven renderer on wgpu (records D1 to D3 in `docs/design.md`).
//!
//! A frame culls instances and clusters on the GPU, draws a visibility buffer, renders four
//! shadow cascades, computes ambient occlusion from depth, shades every pixel once from the
//! visibility buffer with PBR materials and image-based lighting, then tone maps and applies
//! FXAA. `Tier::Core` uses only WebGPU core features and default limits, so the same code runs
//! natively and in a browser. `Tier::WebGl2` draws the same passes without storage buffers and
//! compute: scene tables are data textures and culling runs on the CPU.

mod blend;
mod cull;
mod env;
mod gpu;
mod map;
mod material;
mod renderer;
mod scan;
mod scene;
mod see_through;
mod shadow;
mod sort;
mod splat;
mod table;

pub use blend::{BlendPass, BlendStyle};
pub use env::EnvImage;
pub use map::{
    MAX_MAP_AREAS, MapAreaTint, MapBuffers, MapImage, MapMaterial, MapModel, MapPass, MapTarget, MapVertex, MapView,
};
pub use material::{Material, Pattern};
pub use renderer::{
    Backdrop, Camera, Glass, GlassBend, InstanceStyle, Lighting, MAX_OVERLAYS, Overlay, OverlayDither, OverlaySurface,
    ParticleCloud, ParticleColorBy, Path, Pick, PickHit, Renderer, STATE_HIDDEN, STATE_HIGHLIGHT, STATE_SEE_THROUGH,
    STATE_SELECTED, ScanHit, Settings, SplatHit,
};
pub use scan::{
    SCAN_CHUNK_DISKS, ScanChunk, ScanColorBy, ScanDraw, ScanKey, ScanNode, ScanPoolFull, ScanStats, ScanTree,
};
pub use scene::{GpuCluster, GpuInstance, GpuLod, GpuMesh, InstanceInput, MeshInput, RenderScene};
#[cfg(not(target_arch = "wasm32"))]
pub use scene::{PrepOptions, build};
pub use splat::{MAX_DRAWN_SPLATS, SPLAT_CHUNK, SplatBuffers, SplatDraw, SplatStats};
pub use table::Tier;
