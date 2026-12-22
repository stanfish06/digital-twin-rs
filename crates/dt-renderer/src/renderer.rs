//! Frame graph: cull -> visibility buffer -> 4 shadow cascades (each culled and drawn depth-only)
//! -> GTAO -> material and lighting pass into HDR -> part outlines -> scans -> scene paths
//! -> particles -> tone map -> FXAA into the target. Overlays (UI panels) are drawn over the target afterwards.

use crate::env::{EnvGpu, EnvImage, SPEC_MIPS};
use crate::gpu::{
    bind_group_entries, compute_with_layout, empty_buffer, init_buffer, layout, pipeline_layout, sampler, shader,
    storage, storage_texture, target, texture, uniform, wgsl_section,
};
use crate::scan::{ScanDraw, ScanKey, ScanPass, ScanPoolFull, ScanStats, ScanTree};
use crate::scene::{CLASS_TRIS, GpuInstance, RenderScene};
use crate::shadow::{self, CASCADES};
use crate::splat::{SplatDraw, SplatPass, SplatStats};
use bytemuck::{Pod, Zeroable};
use glam::Vec3;

const COMMON: &str = include_str!("shaders/common.wgsl");
const SELECT: &str = include_str!("shaders/select.wgsl");
const CULL: &str = include_str!("shaders/cull.wgsl");
const RASTER: &str = include_str!("shaders/raster.wgsl");
const PATTERN: &str = include_str!("shaders/pattern.wgsl");
const BRDF: &str = include_str!("shaders/brdf.wgsl");
const SHADE: &str = include_str!("shaders/shade.wgsl");
const AO: &str = include_str!("shaders/ao.wgsl");
const POST: &str = include_str!("shaders/post.wgsl");
const PICK: &str = include_str!("shaders/pick.wgsl");
const OVERLAY: &str = include_str!("shaders/overlay.wgsl");
const OUTLINE: &str = include_str!("shaders/outline.wgsl");
const PATH: &str = include_str!("shaders/path.wgsl");
const PARTICLE: &str = include_str!("shaders/particle.wgsl");
const SCAN: &str = include_str!("shaders/scan.wgsl");
const SPLAT: &str = include_str!("shaders/splat.wgsl");
const TONE: &str = include_str!("shaders/tone.wgsl");

/// WGSL source of each renderer module, composed from the shared files.
fn source(name: &str) -> String {
    let parts: Vec<String> = match name {
        "cull" => vec![COMMON.into(), SELECT.into(), CULL.into()],
        "raster" => vec![COMMON.into(), RASTER.into()],
        "shade" => vec![COMMON.into(), PATTERN.into(), BRDF.into(), SHADE.into()],
        "gtao" | "blur" => vec![COMMON.into(), wgsl_section(AO, name)],
        "tonemap" => vec![COMMON.into(), TONE.into(), wgsl_section(POST, name)],
        "fxaa" | "downsample" => vec![wgsl_section(POST, name)],
        "pick" => vec![COMMON.into(), PICK.into()],
        "overlay" => vec![OVERLAY.into()],
        "outline" => vec![OUTLINE.into()],
        "path" => vec![COMMON.into(), PATH.into()],
        "particle" => vec![COMMON.into(), PARTICLE.into()],
        "scan draw" => vec![COMMON.into(), wgsl_section(SCAN, "draw")],
        "scan resolve" => vec![COMMON.into(), TONE.into(), wgsl_section(SCAN, "resolve")],
        "splat project" => vec![TONE.into(), wgsl_section(SPLAT, "project")],
        "splat draw" => vec![wgsl_section(SPLAT, "draw")],
        "splat composite" => vec![COMMON.into(), TONE.into(), wgsl_section(SPLAT, "composite")],
        "splat pick" => vec![wgsl_section(SPLAT, "pick")],
        "histogram" | "prefix" | "reorder" => vec![wgsl_section(crate::sort::SORT, name)],
        _ => panic!("no shader module {name}"),
    };
    parts.join("\n")
}

#[cfg(test)]
const MODULES: [&str; 22] = [
    "cull",
    "raster",
    "shade",
    "gtao",
    "blur",
    "tonemap",
    "fxaa",
    "pick",
    "overlay",
    "outline",
    "path",
    "particle",
    "scan draw",
    "scan resolve",
    "splat project",
    "splat draw",
    "splat composite",
    "splat pick",
    "histogram",
    "prefix",
    "reorder",
    "downsample",
];

const VIS_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rg32Uint;
const DEPTH_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Depth32Float;
const HDR_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba16Float;
const LDR_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba8UnormSrgb;
const AO_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::R32Float;

/// Bytes of `Control` cleared before each cull; the rest is written by the shaders.
const CONTROL_COUNTERS: u64 = 36;
const CONTROL_SIZE: u64 = 64;
const ARGS_SIZE: u64 = 16 + 4 * 16;
const BUCKET_STRIDE: u64 = 256;
/// One camera per view (main + cascades) at this stride, for dynamic offsets.
const CAMERA_STRIDE: u64 = 512;
const NEAR: f32 = 0.05;

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct CameraUniform {
    view_proj: [[f32; 4]; 4],
    inv_view_proj: [[f32; 4]; 4],
    planes: [[f32; 4]; 6],
    eye: [f32; 4],
    params: [f32; 4],
    proj: [f32; 4],
    forward: [f32; 4],
    counts: [u32; 4],
    bucket_base: [u32; 4],
    bucket_cap: [u32; 4],
}
const CAMERA_SIZE: u64 = size_of::<CameraUniform>() as u64;

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct LightingUniform {
    sun_dir: [f32; 4],
    sun_color: [f32; 4],
    cascade_vp: [[[f32; 4]; 4]; 4],
    cascade_far: [f32; 4],
    cascade_texel: [f32; 4],
    sh: [[f32; 4]; 9],
    env: [f32; 4],
    post: [f32; 4],
    shadow: [f32; 4],
}
const LIGHTING_SIZE: u64 = size_of::<LightingUniform>() as u64;

#[derive(Clone, Copy, Debug)]
pub struct Settings {
    /// Coarsest LOD whose projected error stays under this many pixels.
    pub lod_tolerance_px: f32,
    /// Parts whose bounding sphere projects below this many pixels are skipped.
    pub min_size_px: f32,
    /// Shadow map size per cascade.
    pub shadow_resolution: u32,
    /// Farthest view depth the four cascades cover, in meters. They span only the part of
    /// this range that holds scene geometry.
    pub shadow_distance: f32,
    /// LOD tolerance and minimum part size in shadow-map texels.
    pub shadow_lod_texels: f32,
    pub shadow_min_texels: f32,
    /// GTAO radius in meters.
    pub ao_radius: f32,
    /// Seconds; drives the dash motion of paths. The app sets it every frame before `prepare`.
    pub time: f32,
    /// Crisp core of part outlines, in pixels.
    pub outline_width: f32,
    /// Reach of the outline glow halo, in pixels.
    pub outline_glow: f32,
    /// Scan disks closer together than this many pixels are thinned.
    pub scan_spacing_px: f32,
    /// Most scan disks drawn per frame; past it, all scans get coarser.
    pub scan_budget: usize,
    /// Most scan chunks on the GPU, 64 KB each; past it, those unused for the longest time leave.
    pub scan_pool: usize,
    /// Most splats drawn per frame, up to `MAX_DRAWN_SPLATS`; past it, the least visible are left out.
    pub splat_budget: usize,
    /// Smooths edges in the final image.
    pub fxaa: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            lod_tolerance_px: 1.0,
            min_size_px: 1.0,
            shadow_resolution: 2048,
            shadow_distance: 150.0,
            shadow_lod_texels: 1.5,
            shadow_min_texels: 1.0,
            ao_radius: 0.8,
            time: 0.0,
            outline_width: 2.0,
            outline_glow: 8.0,
            scan_spacing_px: 1.5,
            scan_budget: 2_000_000,
            scan_pool: 4096,
            splat_budget: 2_000_000,
            fxaa: true,
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Camera {
    pub eye: Vec3,
    pub target: Vec3,
    pub fov_y_deg: f32,
}

impl Camera {
    /// World direction that points up in the image: +Z, or +Y for a camera looking along Z,
    /// where +Z would leave the view basis undefined.
    pub fn up(&self) -> Vec3 {
        let f = self.target - self.eye;
        if f.cross(Vec3::Z).length_squared() <= 1e-8 * f.length_squared() {
            Vec3::Y
        } else {
            Vec3::Z
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Lighting {
    /// Direction towards the sun (Z up).
    pub sun_direction: Vec3,
    /// Sun illuminance per channel, in the units of the environment radiance.
    pub sun_illuminance: Vec3,
    /// Scale of image-based lighting.
    pub env_intensity: f32,
    /// Scale of the visible background.
    pub background_intensity: f32,
    /// Render a dark procedural cosmic sky behind the scene while keeping full PBR lighting.
    pub cosmic_background: bool,
    pub exposure: f32,
    /// AO strength in [0, 1].
    pub ao_strength: f32,
    pub shadows: bool,
    /// 0 lit, 1 albedo, 2 normal, 3 roughness, 4 AO, 5 sun shadow.
    pub debug_view: u32,
}

impl Default for Lighting {
    fn default() -> Self {
        Self {
            sun_direction: Vec3::new(0.45, -0.35, 0.82).normalize(),
            sun_illuminance: Vec3::new(3.3, 3.1, 2.85),
            env_intensity: 1.0,
            background_intensity: 1.0,
            cosmic_background: false,
            exposure: 0.62,
            ao_strength: 1.0,
            shadows: true,
            debug_view: 0,
        }
    }
}

struct Capacities {
    work: u32,
    bucket_base: [u32; 4],
    bucket_cap: [u32; 4],
}

/// Sizes the work and visible lists from the scene's worst case, within one storage binding.
fn capacities(scene: &RenderScene, max_binding: u64) -> Capacities {
    let max_entries = (max_binding / 8).min(u32::MAX as u64);
    let work = scene.worst_case_work().clamp(1, max_entries) as u32;
    let worst = scene.worst_case_per_class();
    let total: u64 = worst.iter().sum::<u64>().max(1);
    let scale = (max_entries as f64 / total as f64).min(1.0);
    let mut base = [0u32; 4];
    let mut cap = [0u32; 4];
    let mut next = 0u32;
    for c in 0..4 {
        cap[c] = ((worst[c] as f64 * scale).floor() as u32).max(1);
        base[c] = next;
        next += cap[c];
    }
    Capacities {
        work,
        bucket_base: base,
        bucket_cap: cap,
    }
}

/// Cull outputs and the bind groups that read them. The main view and the shadow cascades each
/// have one set; cascades reuse theirs one after another.
struct Lists {
    caps: Capacities,
    visible: wgpu::Buffer,
    control: wgpu::Buffer,
    args: wgpu::Buffer,
    cull_bg: wgpu::BindGroup,
    args_bg: wgpu::BindGroup,
    geo_bg: wgpu::BindGroup,
    bucket_bg: wgpu::BindGroup,
}

struct Layouts {
    cull: wgpu::BindGroupLayout,
    args: wgpu::BindGroupLayout,
    geo: wgpu::BindGroupLayout,
    bucket: wgpu::BindGroupLayout,
    shade: wgpu::BindGroupLayout,
    gtao: wgpu::BindGroupLayout,
    blur: wgpu::BindGroupLayout,
    tonemap: wgpu::BindGroupLayout,
    fxaa: wgpu::BindGroupLayout,
    pick: wgpu::BindGroupLayout,
    overlay: wgpu::BindGroupLayout,
    outline: wgpu::BindGroupLayout,
    path: wgpu::BindGroupLayout,
    particle: wgpu::BindGroupLayout,
    downsample: wgpu::BindGroupLayout,
}

struct SceneBuffers {
    instances: wgpu::Buffer,
    meshes: wgpu::Buffer,
    lods: wgpu::Buffer,
    clusters: wgpu::Buffer,
    cluster_vertices: wgpu::Buffer,
    cluster_triangles: wgpu::Buffer,
    vertices: wgpu::Buffer,
    materials: wgpu::Buffer,
    /// Per instance `InstanceStyle` for the shading and outline passes.
    states: wgpu::Buffer,
    pick_at: wgpu::Buffer,
    pick_out: wgpu::Buffer,
}

/// Size-dependent targets and the bind groups that read them.
struct Targets {
    vis: wgpu::TextureView,
    depth: wgpu::TextureView,
    hdr: wgpu::TextureView,
    ldr: wgpu::TextureView,
    shade_bg: wgpu::BindGroup,
    gtao_bg: wgpu::BindGroup,
    blur_bg: wgpu::BindGroup,
    tonemap_bg: wgpu::BindGroup,
    fxaa_bg: wgpu::BindGroup,
    pick_bg: wgpu::BindGroup,
    outline_bg: wgpu::BindGroup,
    /// Backdrop blur chain for overlays: all levels for sampling, one render view per level, and
    /// the bind group reading each level's source (the LDR image for level 0).
    blur_chain: wgpu::TextureView,
    blur_levels: Vec<wgpu::TextureView>,
    blur_sources: Vec<wgpu::BindGroup>,
}

pub struct Renderer {
    layouts: Layouts,
    buffers: SceneBuffers,
    cameras: wgpu::Buffer,
    lighting: wgpu::Buffer,
    ao_params: wgpu::Buffer,
    main: Lists,
    shadow: Lists,
    cull_instances: wgpu::ComputePipeline,
    prepare: wgpu::ComputePipeline,
    cull_clusters: wgpu::ComputePipeline,
    write_draws: wgpu::ComputePipeline,
    geometry: wgpu::RenderPipeline,
    shadow_pipe: wgpu::RenderPipeline,
    shade: wgpu::RenderPipeline,
    gtao: wgpu::ComputePipeline,
    blur: wgpu::ComputePipeline,
    tonemap: wgpu::RenderPipeline,
    fxaa: wgpu::RenderPipeline,
    /// In place of `fxaa` when that is off.
    copy: wgpu::RenderPipeline,
    shadow_layers: Vec<wgpu::TextureView>,
    shadow_array: wgpu::TextureView,
    lin: wgpu::Sampler,
    cmp: wgpu::Sampler,
    env: EnvGpu,
    targets: Targets,
    instance_count: u32,
    instance_groups: (u32, u32),
    bounds: (Vec3, Vec3),
    size: (u32, u32),
    frame: u32,
    pub settings: Settings,
    pick: wgpu::ComputePipeline,
    pick_read: wgpu::Buffer,
    pick_state: PickState,
    /// The scans or splats changed after the pick was encoded: its id means nothing any more.
    pick_outdated: bool,
    pick_slot: std::sync::Arc<std::sync::Mutex<Option<bool>>>,
    last_inv_view_proj: glam::Mat4,
    last_view_proj: glam::Mat4,
    /// CPU copy of the instance buffer, so hidden-bit changes upload as a few contiguous writes.
    instances: Vec<GpuInstance>,
    hidden: Vec<bool>,
    overlay: wgpu::RenderPipeline,
    /// One `OverlayQuad` per overlay at `OVERLAY_STRIDE`.
    overlay_quads: wgpu::Buffer,
    /// 1x1 fallback R16Float texture bound when an overlay has no custom silhouette SDF.
    dummy_sdf: wgpu::TextureView,
    downsample: wgpu::RenderPipeline,
    /// (outline width, outline glow, time, 1 / exposure) for the outline and path passes.
    fx: wgpu::Buffer,
    outline: wgpu::RenderPipeline,
    /// Instances whose outline alpha is above zero; the outline pass is skipped at 0.
    outlined: Vec<bool>,
    outline_count: usize,
    path_pipe: wgpu::RenderPipeline,
    path_bg: wgpu::BindGroup,
    path_vertices: Option<wgpu::Buffer>,
    path_indices: Option<wgpu::Buffer>,
    path_index_count: u32,
    path_warned: bool,
    particle_pipe: wgpu::RenderPipeline,
    particle_slots: Vec<ParticleSlot>,
    particle_draw_count: usize,
    scan: ScanPass,
    splat: SplatPass,
}

struct ParticleSlot {
    params: wgpu::Buffer,
    source: wgpu::Buffer,
    bg: wgpu::BindGroup,
    count: u32,
}

const PICK_BYTES: u64 = 32;
const OVERLAY_QUAD_SIZE: u64 = size_of::<OverlayQuad>() as u64;
const _: () = assert!(OVERLAY_QUAD_SIZE <= OVERLAY_STRIDE);
/// Levels of the backdrop blur chain, the half-resolution base included.
const BLUR_LEVELS: u32 = 6;
const FX_SIZE: u64 = 16;
/// Path vertices per frame; points beyond it are dropped.
const MAX_PATH_VERTICES: usize = 65536;
/// Uniform offsets must be multiples of 256 bytes.
const OVERLAY_STRIDE: u64 = 512;
/// Overlays drawn per frame; more are dropped.
pub const MAX_OVERLAYS: usize = 64;

/// 3D curved or perspective surface projection of an overlay.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct OverlaySurface {
    /// True: world-space 3D mesh (`world_mvp`, meters); false: screen-space 3D HUD around `rect`.
    pub world: bool,
    pub bend_rad: f32,
    pub curve_y_rad: f32,
    pub pitch_rad: f32,
    pub yaw_rad: f32,
    /// Screen3d: focal distance in target pixels. World3d: texture width in meters.
    pub metric_x: f32,
    /// World3d: texture height in meters (0 for Screen3d).
    pub metric_y: f32,
    pub cols: u32,
    pub rows: u32,
    /// Column-major `view_proj * panel_model` for World3d; identity for Screen3d.
    pub world_mvp: [[f32; 4]; 4],
}

/// A textured panel drawn over the finished frame (flat, curved screen HUD or 3D world surface).
pub struct Overlay<'a> {
    /// Straight-alpha, sRGB-encoded texture, sampled with linear filtering.
    pub view: &'a wgpu::TextureView,
    /// x, y, width, height in target pixels, from the top left.
    pub rect: [f32; 4],
    /// Reverse-Z clip depth for the occlusion test (`Renderer::clip_depth`); `None` draws on top.
    pub depth: Option<f32>,
    /// Alpha factor where scene geometry is in front of the quad.
    pub occluded_alpha: f32,
    /// Multiplies the final alpha (fade in and out).
    pub opacity: f32,
    /// Frosted-glass blur of the frame behind the panel's background shape.
    pub backdrop: Option<Backdrop>,
    /// Custom silhouette SDF texture (`R16Float`, distance in texture pixels) and its domain
    /// `[x0, y0, x1, y1]` in texture pixels; `None` uses the analytic rounded-rect SDF.
    pub sdf: Option<(&'a wgpu::TextureView, [f32; 4])>,
    /// Optional 3D curved or perspective surface projection.
    pub surface: Option<OverlaySurface>,
    /// Halo radius around bright panel content, in target pixels; 0 for none. The texture needs
    /// a transparent margin this wide for the halo to show.
    pub glow: f32,
    /// Halo strength in [0, 1].
    pub glow_strength: f32,
    /// Ordered dither of the backdrop and the opening.
    pub dither: Option<OverlayDither>,
}

/// Ordered dither of an overlay in square cells of its texture, with an 8x8 Bayer matrix.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct OverlayDither {
    /// Cell side, and the x and y the cells are counted from, in texture pixels.
    pub cell: f32,
    pub origin: f32,
    /// Draws the scene in the backdrop's shape in this many tones between two sRGB colors
    /// (dark, light), instead of blur. Needs `Overlay::backdrop`.
    pub scene: Option<([u8; 4], [u8; 4], u32)>,
    /// Share of the cells drawn; 1 draws the whole overlay.
    pub reveal: f32,
}

/// Blurred scene behind an overlay, inside a rounded rectangle of the panel texture.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Backdrop {
    /// x0, y0, x1, y1 of the panel's background rounded rect, in panel texture pixels.
    pub shape: [f32; 4],
    /// Corner radius in texture pixels.
    pub radius: f32,
    /// Blur radius in target pixels (the frost, with `glass`).
    pub blur: f32,
    /// Liquid glass in the shape instead of a plain blur.
    pub glass: Option<Glass>,
}

/// How liquid glass bends the scene behind a panel.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GlassBend {
    /// The rim pulls the scene towards the centre, by `refraction` at the edge, fading as
    /// (1 - |d| / (depth * half the shorter side))^curve.
    Card,
    /// A bevel `depth` pixels wide bends the scene inwards by `refraction * edge^curve`, and lights
    /// the rim (`light`).
    Lens,
}

/// Liquid glass over the blurred scene: bend, colour split, saturation, tint, rim light, lines and
/// a drop shadow. Lengths are target pixels; colours are sRGB with alpha.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Glass {
    pub bend: GlassBend,
    /// Push at the rim.
    pub refraction: f32,
    /// Card: share of half the shorter side the bend reaches in. Lens: bevel width.
    pub depth: f32,
    pub curve: f32,
    /// Colour split along the bend, as a share of it.
    pub dispersion: f32,
    /// 1 keeps the scene's colours; above 1 makes them more vivid.
    pub saturation: f32,
    /// Tint colour; its alpha is how much of the glass it covers.
    pub tint: [u8; 4],
    /// Line just inside the rim, and its width.
    pub line: [u8; 4],
    pub line_width: f32,
    /// Outline on the very edge, and its width.
    pub outline: [u8; 4],
    pub outline_width: f32,
    /// Lens rim light, inner shading, top reflection and caustic, 0 for none.
    pub light: f32,
    /// Drop shadow opacity (0 for none), softness and downward offset.
    pub shadow: f32,
    pub shadow_blur: f32,
    pub shadow_offset: f32,
}

impl Glass {
    /// Target pixels the drop shadow reaches past the rect.
    fn reach(&self) -> f32 {
        if self.shadow > 0.0 {
            1.5 * self.shadow_blur + 1.6 * self.shadow_offset + 4.0
        } else {
            0.0
        }
    }
}

/// Mirrors `Quad` in `overlay.wgsl`.
#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct OverlayQuad {
    rect: [f32; 4],
    viewport: [f32; 2],
    depth: f32,
    occluded_alpha: f32,
    shape: [f32; 4],
    style: [f32; 4],
    extra: [f32; 4],
    glass: [f32; 4],
    glass2: [f32; 4],
    tint: [f32; 4],
    line: [f32; 4],
    outline: [f32; 4],
    shadow: [f32; 4],
    sdf_bounds: [f32; 4],
    surface: [f32; 4],
    surface2: [f32; 4],
    surface3: [f32; 4],
    world_mvp: [[f32; 4]; 4],
    dither: [f32; 4],
    dither_dark: [f32; 4],
    dither_light: [f32; 4],
}

fn unit_rgba(c: [u8; 4]) -> [f32; 4] {
    c.map(|v| v as f32 / 255.0)
}

/// A glowing ribbon through world points: an AGV route, a flow line, a ring under a part.
#[derive(Clone, Copy, Debug)]
pub struct Path<'a> {
    /// World meters, Z up.
    pub points: &'a [Vec3],
    /// Core width in meters.
    pub width: f32,
    /// sRGB, alpha = opacity.
    pub color: [u8; 4],
    /// 0 for none; the halo reaches `width * (1 + 3 * glow)` across.
    pub glow: f32,
    /// Dash period in meters along the path (half on, half off); 0 for solid.
    pub dash: f32,
    /// Dash motion along the path in m/s; negative runs backwards.
    pub speed: f32,
    /// Joins the last point to the first.
    pub closed: bool,
    /// True: the ribbon lies in the XY plane (floor markings). False: it faces the camera.
    pub flat: bool,
    /// HDR multiplier of the color; 1 keeps it as is (before exposure).
    pub intensity: f32,
}

/// Which per-particle value drives the color ramp.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ParticleColorBy {
    /// Particle speed `length(vel)` in m/s.
    #[default]
    Speed,
    /// Per-particle scalar stored in `vel_scalar.w` (e.g. temperature in degC).
    Scalar,
}

/// GPU-resident particle cloud drawn into HDR after paths, depth-tested against the scene.
/// `buffer` holds `count` tightly packed 48-byte records `(pos_age, vel_scalar, info)`.
#[derive(Clone, Copy, Debug)]
pub struct ParticleCloud<'a> {
    pub buffer: &'a wgpu::Buffer,
    pub count: u32,
    /// Base particle radius in world meters.
    pub radius: f32,
    /// Velocity streak multiplier in seconds (0 for circular sprites).
    pub stretch: f32,
    /// Maximum streak length in world meters.
    pub max_streak: f32,
    /// Opacity multiplier in [0, 1].
    pub opacity: f32,
    /// HDR luminance multiplier (before exposure).
    pub intensity: f32,
    pub color_by: ParticleColorBy,
    pub value_min: f32,
    pub value_max: f32,
    /// Four sRGB color stops `(rgb, t)` with `t` ascending in `[0, 1]`.
    pub stops: [([u8; 3], f32); 4],
}

/// Mirrors `ParticleParams` in `particle.wgsl`.
#[repr(C)]
#[derive(Clone, Copy, Debug, Pod, Zeroable)]
struct ParticleParamsUniform {
    style: [f32; 4],
    range: [f32; 4],
    stops: [[f32; 4]; 4],
}
const PARTICLE_PARAMS_SIZE: u64 = size_of::<ParticleParamsUniform>() as u64;

/// Mirrors `PathIn` in `path.wgsl`.
#[repr(C)]
#[derive(Clone, Copy, Debug, Pod, Zeroable)]
struct PathVertex {
    point: [f32; 4],
    dir: [f32; 4],
    color: [f32; 4],
    params: [f32; 4],
    mode: u32,
}

pub(crate) fn srgb_to_linear(c: u8) -> f32 {
    let c = c as f32 / 255.0;
    if c <= 0.04045 {
        c / 12.92
    } else {
        ((c + 0.055) / 1.055).powf(2.4)
    }
}

/// Ribbon geometry for `paths`: two vertices per point (sides -1 and 1) and two triangles per
/// segment. Paths that would take the vertex count past `max_vertices` are dropped; the flag
/// says whether any were.
fn path_geometry(paths: &[Path], max_vertices: usize) -> (Vec<PathVertex>, Vec<u32>, bool) {
    let mut verts = Vec::new();
    let mut indices = Vec::new();
    let perp = |d: Vec3| {
        let v = Vec3::new(-d.y, d.x, 0.0);
        if v.length_squared() > 1e-10 {
            v.normalize()
        } else {
            Vec3::X
        }
    };
    for path in paths {
        let mut pts: Vec<Vec3> = Vec::with_capacity(path.points.len());
        for &q in path.points {
            if pts.last().is_none_or(|l| l.distance_squared(q) > 1e-12) {
                pts.push(q);
            }
        }
        if path.closed && pts.len() > 2 && pts[0].distance_squared(pts[pts.len() - 1]) <= 1e-12 {
            pts.pop();
        }
        let closed = path.closed && pts.len() > 2;
        if pts.len() < 2 || path.width <= 0.0 {
            continue;
        }
        let n = pts.len();
        // A closed path repeats its first point at the end.
        let count = if closed { n + 1 } else { n };
        if verts.len() + 2 * count > max_vertices {
            return (verts, indices, true);
        }
        let i = path.intensity;
        let color = [
            srgb_to_linear(path.color[0]) * i,
            srgb_to_linear(path.color[1]) * i,
            srgb_to_linear(path.color[2]) * i,
            path.color[3] as f32 / 255.0,
        ];
        let params = [path.width, path.glow.max(0.0), path.dash.max(0.0), path.speed];
        let base = verts.len() as u32;
        let mut along = 0.0;
        for k in 0..count {
            let at = k % n;
            let p = pts[at];
            if k > 0 {
                along += pts[(k - 1) % n].distance(p);
            }
            let d_in = (closed || k > 0).then(|| (p - pts[(at + n - 1) % n]).normalize());
            let d_out = (closed || k + 1 < count).then(|| (pts[(at + 1) % n] - p).normalize());
            let dir = match (d_in, d_out) {
                (Some(a), Some(b)) if path.flat => {
                    // Miter in the XY plane, its length capped at about 3.3 half-widths.
                    let (pa, pb) = (perp(a), perp(b));
                    let m = pa + pb;
                    if m.length_squared() < 1e-6 {
                        pb
                    } else {
                        let m = m.normalize();
                        m / m.dot(pa).max(0.3)
                    }
                }
                (Some(a), Some(b)) => {
                    let t = a + b;
                    if t.length_squared() < 1e-6 { b } else { t.normalize() }
                }
                (Some(d), None) | (None, Some(d)) => {
                    if path.flat {
                        perp(d)
                    } else {
                        d
                    }
                }
                (None, None) => unreachable!("a path has at least two points"),
            };
            for side in [-1.0, 1.0] {
                verts.push(PathVertex {
                    point: [p.x, p.y, p.z, along],
                    dir: [dir.x, dir.y, dir.z, side],
                    color,
                    params,
                    mode: path.flat as u32,
                });
            }
        }
        for k in 0..count as u32 - 1 {
            let a = base + 2 * k;
            indices.extend_from_slice(&[a, a + 1, a + 2, a + 1, a + 3, a + 2]);
        }
    }
    (verts, indices, false)
}
/// `GpuInstance` size.
const INSTANCE_BYTES: u64 = 64;
const INSTANCE_HIDDEN: u32 = 0x8000_0000;

/// Flags of `InstanceStyle`.
pub const STATE_HIDDEN: u32 = 1;
pub const STATE_HIGHLIGHT: u32 = 2;
pub const STATE_SELECTED: u32 = 4;

/// How one instance is drawn, on top of its material.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Pod, Zeroable)]
pub struct InstanceStyle {
    /// Color override, sRGB RGBA8 with red in the low byte; alpha blends over the material color.
    pub color: u32,
    /// `STATE_HIDDEN`, `STATE_HIGHLIGHT`, `STATE_SELECTED`.
    pub flags: u32,
    /// Silhouette outline color, sRGB RGBA8 with red in the low byte; alpha scales intensity and
    /// 0 means no outline. Adjacent instances with the same outline color outline as one part.
    pub outline: u32,
    /// Padding to 16 bytes; leave it 0 (`..Default::default()`).
    pub _pad: u32,
}

/// What is under a pixel.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Pick {
    pub pixel: (u32, u32),
    /// None over the background, a scan and splats.
    pub hit: Option<PickHit>,
    /// The scanned point under the pixel, where a scan is in front.
    pub scan: Option<ScanHit>,
    /// The splat that adds most to the pixel, where splats hide what is behind them.
    pub splat: Option<SplatHit>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PickHit {
    pub instance: u32,
    pub part_id: u64,
    /// World position of the surface under the pixel.
    pub position: Vec3,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ScanHit {
    /// Index in the slice given to `set_scans`.
    pub scan: usize,
    /// Chunk of the scan and disk within it.
    pub node: u32,
    pub disk: u32,
    /// World position of the surface under the pixel.
    pub position: Vec3,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SplatHit {
    /// Index in the slice given to `set_splats`.
    pub draw: usize,
    /// Place in the placement's buffers: chunk times `SPLAT_CHUNK` plus the place in the chunk.
    pub splat: u32,
    /// World position at the mean depth of the splats in the pixel.
    pub position: Vec3,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum PickState {
    Idle,
    /// Requested; `encode` records the pass and `after_submit` starts the readback.
    Requested(u32, u32),
    /// Readback mapping.
    Mapping(u32, u32),
}

fn camera_binding(buf: &wgpu::Buffer) -> wgpu::BindingResource<'_> {
    wgpu::BindingResource::Buffer(wgpu::BufferBinding {
        buffer: buf,
        offset: 0,
        size: wgpu::BufferSize::new(CAMERA_SIZE),
    })
}

pub(crate) fn fullscreen_pipeline(
    device: &wgpu::Device,
    module: &wgpu::ShaderModule,
    pl: &wgpu::PipelineLayout,
    fs: &str,
    format: wgpu::TextureFormat,
    blend: Option<wgpu::BlendState>,
) -> wgpu::RenderPipeline {
    device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some(fs),
        layout: Some(pl),
        vertex: wgpu::VertexState {
            module,
            entry_point: Some("vs_fullscreen"),
            compilation_options: Default::default(),
            buffers: &[],
        },
        fragment: Some(wgpu::FragmentState {
            module,
            entry_point: Some(fs),
            compilation_options: Default::default(),
            targets: &[Some(wgpu::ColorTargetState {
                format,
                blend,
                write_mask: wgpu::ColorWrites::ALL,
            })],
        }),
        primitive: Default::default(),
        depth_stencil: None,
        multisample: Default::default(),
        multiview_mask: None,
        cache: None,
    })
}

impl Lists {
    fn new(
        device: &wgpu::Device,
        l: &Layouts,
        b: &SceneBuffers,
        cameras: &wgpu::Buffer,
        work: &wgpu::Buffer,
        caps: Capacities,
        label: &str,
    ) -> Self {
        let st = wgpu::BufferUsages::STORAGE;
        let visible_len: u64 = caps.bucket_cap.iter().map(|&c| c as u64).sum();
        let visible = empty_buffer(device, &format!("{label} visible"), visible_len * 8, st);
        let control = empty_buffer(
            device,
            &format!("{label} control"),
            CONTROL_SIZE,
            st | wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::COPY_SRC,
        );
        let args = empty_buffer(
            device,
            &format!("{label} args"),
            ARGS_SIZE,
            st | wgpu::BufferUsages::INDIRECT,
        );
        let mut bucket_data = vec![0u8; (BUCKET_STRIDE * 4) as usize];
        for (c, (base, tris)) in caps.bucket_base.iter().zip(CLASS_TRIS).enumerate() {
            let at = c * BUCKET_STRIDE as usize;
            bucket_data[at..at + 16].copy_from_slice(bytemuck::cast_slice(&[*base, tris, 0, 0]));
        }
        let bucket = init_buffer(
            device,
            &format!("{label} buckets"),
            &bucket_data,
            wgpu::BufferUsages::UNIFORM,
        );
        let cull_bg = bind_group_entries(
            device,
            &l.cull,
            &[
                camera_binding(cameras),
                b.instances.as_entire_binding(),
                b.meshes.as_entire_binding(),
                b.lods.as_entire_binding(),
                b.clusters.as_entire_binding(),
                work.as_entire_binding(),
                visible.as_entire_binding(),
                control.as_entire_binding(),
            ],
        );
        let args_bg = bind_group_entries(device, &l.args, &[args.as_entire_binding()]);
        let geo_bg = bind_group_entries(
            device,
            &l.geo,
            &[
                camera_binding(cameras),
                b.instances.as_entire_binding(),
                b.clusters.as_entire_binding(),
                b.cluster_vertices.as_entire_binding(),
                b.cluster_triangles.as_entire_binding(),
                b.vertices.as_entire_binding(),
                visible.as_entire_binding(),
            ],
        );
        let bucket_bg = bind_group_entries(
            device,
            &l.bucket,
            &[wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                buffer: &bucket,
                offset: 0,
                size: wgpu::BufferSize::new(16),
            })],
        );
        Self {
            caps,
            visible,
            control,
            args,
            cull_bg,
            args_bg,
            geo_bg,
            bucket_bg,
        }
    }
}

impl Renderer {
    pub fn new(
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        scene: &RenderScene,
        env: &EnvImage,
        target_format: wgpu::TextureFormat,
        size: (u32, u32),
        settings: Settings,
    ) -> Self {
        use wgpu::ShaderStages as S;
        use wgpu::TextureSampleType as T;
        use wgpu::TextureViewDimension as D;
        let cs = S::COMPUTE;
        let vf = S::VERTEX_FRAGMENT;
        let fs = S::FRAGMENT;
        let layouts = Layouts {
            cull: layout(
                device,
                "cull",
                &[
                    uniform(0, cs, true, CAMERA_SIZE),
                    storage(1, true, cs),
                    storage(2, true, cs),
                    storage(3, true, cs),
                    storage(4, true, cs),
                    storage(5, false, cs),
                    storage(6, false, cs),
                    storage(7, false, cs),
                ],
            ),
            args: layout(device, "args", &[storage(0, false, cs)]),
            geo: layout(
                device,
                "geometry",
                &[
                    uniform(0, vf, true, CAMERA_SIZE),
                    storage(1, true, vf),
                    storage(2, true, vf),
                    storage(3, true, vf),
                    storage(4, true, vf),
                    storage(5, true, vf),
                    storage(6, true, vf),
                ],
            ),
            bucket: layout(device, "bucket", &[uniform(0, S::VERTEX, true, 16)]),
            shade: layout(
                device,
                "shade",
                &[
                    storage(0, true, fs),
                    uniform(1, fs, false, LIGHTING_SIZE),
                    texture(2, fs, T::Uint, D::D2),
                    texture(3, fs, T::Float { filterable: false }, D::D2),
                    texture(4, fs, T::Depth, D::D2Array),
                    sampler(5, fs, wgpu::SamplerBindingType::Comparison),
                    texture(6, fs, T::Float { filterable: true }, D::Cube),
                    texture(7, fs, T::Float { filterable: true }, D::Cube),
                    texture(8, fs, T::Float { filterable: true }, D::D2),
                    sampler(9, fs, wgpu::SamplerBindingType::Filtering),
                    storage(10, true, fs),
                ],
            ),
            pick: layout(
                device,
                "pick",
                &[
                    uniform(0, cs, true, CAMERA_SIZE),
                    storage(1, true, cs),
                    storage(2, true, cs),
                    storage(3, false, cs),
                    texture(4, cs, T::Uint, D::D2),
                    texture(5, cs, T::Depth, D::D2),
                    uniform(6, cs, false, 16),
                    texture(7, cs, T::Uint, D::D2),
                ],
            ),
            gtao: layout(
                device,
                "gtao",
                &[
                    uniform(0, cs, true, CAMERA_SIZE),
                    texture(1, cs, T::Depth, D::D2),
                    storage_texture(2, AO_FORMAT),
                    uniform(3, cs, false, 16),
                ],
            ),
            blur: layout(
                device,
                "ao blur",
                &[
                    uniform(0, cs, true, CAMERA_SIZE),
                    texture(1, cs, T::Depth, D::D2),
                    texture(2, cs, T::Float { filterable: false }, D::D2),
                    storage_texture(3, AO_FORMAT),
                ],
            ),
            tonemap: layout(
                device,
                "tonemap",
                &[
                    uniform(0, fs, false, LIGHTING_SIZE),
                    texture(1, fs, T::Float { filterable: false }, D::D2),
                ],
            ),
            fxaa: layout(
                device,
                "fxaa",
                &[
                    texture(0, fs, T::Float { filterable: true }, D::D2),
                    sampler(1, fs, wgpu::SamplerBindingType::Filtering),
                ],
            ),
            overlay: layout(
                device,
                "overlay",
                &[
                    uniform(0, wgpu::ShaderStages::VERTEX_FRAGMENT, false, OVERLAY_QUAD_SIZE),
                    texture(1, fs, T::Float { filterable: true }, D::D2),
                    sampler(2, fs, wgpu::SamplerBindingType::Filtering),
                    texture(3, fs, T::Depth, D::D2),
                    texture(4, fs, T::Float { filterable: true }, D::D2),
                    texture(5, fs, T::Float { filterable: true }, D::D2),
                ],
            ),
            outline: layout(
                device,
                "outline",
                &[
                    uniform(0, fs, false, FX_SIZE),
                    texture(1, fs, T::Uint, D::D2),
                    storage(2, true, fs),
                    storage(3, true, fs),
                ],
            ),
            path: layout(
                device,
                "path",
                &[uniform(0, vf, true, CAMERA_SIZE), uniform(1, vf, false, FX_SIZE)],
            ),
            particle: layout(
                device,
                "particle",
                &[
                    uniform(0, vf, true, CAMERA_SIZE),
                    uniform(1, vf, false, PARTICLE_PARAMS_SIZE),
                    storage(2, true, wgpu::ShaderStages::VERTEX),
                ],
            ),
            downsample: layout(
                device,
                "downsample",
                &[
                    texture(0, fs, T::Float { filterable: true }, D::D2),
                    sampler(1, fs, wgpu::SamplerBindingType::Filtering),
                ],
            ),
        };
        let st = wgpu::BufferUsages::STORAGE;
        let buffers = SceneBuffers {
            instances: init_buffer(
                device,
                "instances",
                bytemuck::cast_slice(&scene.instances),
                st | wgpu::BufferUsages::COPY_DST,
            ),
            meshes: init_buffer(device, "meshes", bytemuck::cast_slice(&scene.meshes), st),
            lods: init_buffer(device, "lods", bytemuck::cast_slice(&scene.lods), st),
            clusters: init_buffer(device, "clusters", bytemuck::cast_slice(&scene.clusters), st),
            cluster_vertices: init_buffer(
                device,
                "cluster vertices",
                bytemuck::cast_slice(&scene.cluster_vertices),
                st,
            ),
            cluster_triangles: init_buffer(
                device,
                "cluster triangles",
                bytemuck::cast_slice(&scene.cluster_triangles),
                st,
            ),
            vertices: init_buffer(device, "vertices", bytemuck::cast_slice(&scene.vertices), st),
            materials: init_buffer(device, "materials", bytemuck::cast_slice(&scene.materials), st),
            states: empty_buffer(
                device,
                "instance states",
                (scene.instances.len().max(1) * size_of::<InstanceStyle>()) as u64,
                st | wgpu::BufferUsages::COPY_DST,
            ),
            pick_at: empty_buffer(
                device,
                "pick at",
                16,
                wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            ),
            pick_out: empty_buffer(device, "pick out", PICK_BYTES, st | wgpu::BufferUsages::COPY_SRC),
        };
        let cameras = empty_buffer(
            device,
            "cameras",
            CAMERA_STRIDE * (1 + CASCADES as u64),
            wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
        );
        let lighting = empty_buffer(
            device,
            "lighting",
            LIGHTING_SIZE,
            wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
        );
        let ao_params = empty_buffer(
            device,
            "ao params",
            16,
            wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
        );
        let fx = empty_buffer(
            device,
            "fx params",
            FX_SIZE,
            wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
        );
        let limits = device.limits();
        let max_binding = limits.max_storage_buffer_binding_size.min(limits.max_buffer_size);
        let main_caps = capacities(scene, max_binding);
        // Main and shadow culls run sequentially, so both share the work scratch buffer and keep
        // full worst-case capacity for every shadow cascade.
        let work = empty_buffer(
            device,
            "cull work",
            main_caps.work as u64 * 8,
            wgpu::BufferUsages::STORAGE,
        );
        let main = Lists::new(device, &layouts, &buffers, &cameras, &work, main_caps, "main");
        let shadow = Lists::new(
            device,
            &layouts,
            &buffers,
            &cameras,
            &work,
            capacities(scene, max_binding),
            "shadow",
        );

        let m = |name: &str| shader(device, name, &[&source(name)]);
        let cull_module = m("cull");
        let raster_module = m("raster");
        let shade_module = m("shade");
        let gtao_module = m("gtao");
        let blur_module = m("blur");
        let tonemap_module = m("tonemap");
        let fxaa_module = m("fxaa");
        let pick_module = m("pick");

        let cull_only = pipeline_layout(device, "cull", &[Some(&layouts.cull)]);
        let cull_args = pipeline_layout(device, "cull+args", &[Some(&layouts.cull), Some(&layouts.args)]);
        let geo_pl = pipeline_layout(device, "geometry", &[Some(&layouts.geo), Some(&layouts.bucket)]);
        let geometry = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("visibility"),
            layout: Some(&geo_pl),
            vertex: wgpu::VertexState {
                module: &raster_module,
                entry_point: Some("vs_geometry"),
                compilation_options: Default::default(),
                buffers: &[],
            },
            fragment: Some(wgpu::FragmentState {
                module: &raster_module,
                entry_point: Some("fs_geometry"),
                compilation_options: Default::default(),
                targets: &[Some(VIS_FORMAT.into())],
            }),
            primitive: wgpu::PrimitiveState {
                cull_mode: Some(wgpu::Face::Back),
                ..Default::default()
            },
            depth_stencil: Some(wgpu::DepthStencilState {
                format: DEPTH_FORMAT,
                depth_write_enabled: Some(true),
                depth_compare: Some(wgpu::CompareFunction::Greater),
                stencil: Default::default(),
                bias: Default::default(),
            }),
            multisample: Default::default(),
            multiview_mask: None,
            cache: None,
        });
        let shadow_pipe = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("shadow"),
            layout: Some(&geo_pl),
            vertex: wgpu::VertexState {
                module: &raster_module,
                entry_point: Some("vs_shadow"),
                compilation_options: Default::default(),
                buffers: &[],
            },
            fragment: None,
            // Both faces cast: CAD sheet parts are often open shells.
            primitive: Default::default(),
            depth_stencil: Some(wgpu::DepthStencilState {
                format: DEPTH_FORMAT,
                depth_write_enabled: Some(true),
                depth_compare: Some(wgpu::CompareFunction::Less),
                stencil: Default::default(),
                bias: wgpu::DepthBiasState {
                    constant: 0,
                    slope_scale: 1.5,
                    clamp: 0.0,
                },
            }),
            multisample: Default::default(),
            multiview_mask: None,
            cache: None,
        });
        let shade = fullscreen_pipeline(
            device,
            &shade_module,
            &pipeline_layout(device, "shade", &[Some(&layouts.geo), Some(&layouts.shade)]),
            "fs_shade",
            HDR_FORMAT,
            None,
        );
        let additive = wgpu::BlendComponent {
            src_factor: wgpu::BlendFactor::One,
            dst_factor: wgpu::BlendFactor::One,
            operation: wgpu::BlendOperation::Add,
        };
        let outline = fullscreen_pipeline(
            device,
            &m("outline"),
            &pipeline_layout(device, "outline", &[Some(&layouts.outline)]),
            "fs_outline",
            HDR_FORMAT,
            Some(wgpu::BlendState {
                color: additive,
                alpha: additive,
            }),
        );
        let downsample = fullscreen_pipeline(
            device,
            &m("downsample"),
            &pipeline_layout(device, "downsample", &[Some(&layouts.downsample)]),
            "fs_downsample",
            LDR_FORMAT,
            None,
        );
        let path_module = m("path");
        let path_pipe = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("path"),
            layout: Some(&pipeline_layout(device, "path", &[Some(&layouts.path)])),
            vertex: wgpu::VertexState {
                module: &path_module,
                entry_point: Some("vs_path"),
                compilation_options: Default::default(),
                buffers: &[Some(wgpu::VertexBufferLayout {
                    array_stride: size_of::<PathVertex>() as u64,
                    step_mode: wgpu::VertexStepMode::Vertex,
                    attributes: &wgpu::vertex_attr_array![
                        0 => Float32x4, 1 => Float32x4, 2 => Float32x4, 3 => Float32x4, 4 => Uint32
                    ],
                })],
            },
            fragment: Some(wgpu::FragmentState {
                module: &path_module,
                entry_point: Some("fs_path"),
                compilation_options: Default::default(),
                targets: &[Some(wgpu::ColorTargetState {
                    format: HDR_FORMAT,
                    blend: Some(wgpu::BlendState::ALPHA_BLENDING),
                    write_mask: wgpu::ColorWrites::ALL,
                })],
            }),
            primitive: Default::default(),
            // Reverse-Z: tested against the scene, never written.
            depth_stencil: Some(wgpu::DepthStencilState {
                format: DEPTH_FORMAT,
                depth_write_enabled: Some(false),
                depth_compare: Some(wgpu::CompareFunction::GreaterEqual),
                stencil: Default::default(),
                bias: Default::default(),
            }),
            multisample: Default::default(),
            multiview_mask: None,
            cache: None,
        });
        let path_bg = bind_group_entries(
            device,
            &layouts.path,
            &[camera_binding(&cameras), fx.as_entire_binding()],
        );
        let particle_module = m("particle");
        let particle_pipe = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("particle"),
            layout: Some(&pipeline_layout(device, "particle", &[Some(&layouts.particle)])),
            vertex: wgpu::VertexState {
                module: &particle_module,
                entry_point: Some("vs_particle"),
                compilation_options: Default::default(),
                buffers: &[],
            },
            fragment: Some(wgpu::FragmentState {
                module: &particle_module,
                entry_point: Some("fs_particle"),
                compilation_options: Default::default(),
                targets: &[Some(wgpu::ColorTargetState {
                    format: HDR_FORMAT,
                    blend: Some(wgpu::BlendState::ALPHA_BLENDING),
                    write_mask: wgpu::ColorWrites::ALL,
                })],
            }),
            primitive: Default::default(),
            depth_stencil: Some(wgpu::DepthStencilState {
                format: DEPTH_FORMAT,
                depth_write_enabled: Some(false),
                depth_compare: Some(wgpu::CompareFunction::GreaterEqual),
                stencil: Default::default(),
                bias: Default::default(),
            }),
            multisample: Default::default(),
            multiview_mask: None,
            cache: None,
        });
        let tonemap = fullscreen_pipeline(
            device,
            &tonemap_module,
            &pipeline_layout(device, "tonemap", &[Some(&layouts.tonemap)]),
            "fs_tonemap",
            LDR_FORMAT,
            None,
        );
        let [fxaa, copy] = ["fs_fxaa", "fs_copy"].map(|entry| {
            fullscreen_pipeline(
                device,
                &fxaa_module,
                &pipeline_layout(device, "fxaa", &[Some(&layouts.fxaa)]),
                entry,
                target_format,
                None,
            )
        });
        let gtao = compute_with_layout(
            device,
            &gtao_module,
            "gtao",
            &pipeline_layout(device, "gtao", &[Some(&layouts.gtao)]),
        );
        let blur = compute_with_layout(
            device,
            &blur_module,
            "blur",
            &pipeline_layout(device, "ao blur", &[Some(&layouts.blur)]),
        );

        let res = settings.shadow_resolution;
        let shadow_tex = target(
            device,
            "shadow map",
            (res, res),
            CASCADES as u32,
            DEPTH_FORMAT,
            wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
        );
        let shadow_layers = (0..CASCADES as u32)
            .map(|k| {
                shadow_tex.create_view(&wgpu::TextureViewDescriptor {
                    dimension: Some(wgpu::TextureViewDimension::D2),
                    base_array_layer: k,
                    array_layer_count: Some(1),
                    ..Default::default()
                })
            })
            .collect();
        let shadow_array = shadow_tex.create_view(&wgpu::TextureViewDescriptor {
            dimension: Some(wgpu::TextureViewDimension::D2Array),
            ..Default::default()
        });
        let lin = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("linear"),
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            mipmap_filter: wgpu::MipmapFilterMode::Linear,
            address_mode_u: wgpu::AddressMode::ClampToEdge,
            address_mode_v: wgpu::AddressMode::ClampToEdge,
            ..Default::default()
        });
        let cmp = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("shadow compare"),
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            compare: Some(wgpu::CompareFunction::LessEqual),
            ..Default::default()
        });
        let env = EnvGpu::bake(device, queue, env);
        let b = &scene.bounds;
        let n = scene.instances.len() as u32;
        let groups = n.div_ceil(64);
        let gx = groups.clamp(1, 65535);
        let scan = ScanPass::new(
            device,
            &m("scan draw"),
            &m("scan resolve"),
            CAMERA_SIZE,
            LIGHTING_SIZE,
            DEPTH_FORMAT,
            HDR_FORMAT,
        );
        let splat = SplatPass::new(
            device,
            &crate::splat::Modules {
                project: &m("splat project"),
                draw: &m("splat draw"),
                composite: &m("splat composite"),
                pick: &m("splat pick"),
            },
            LIGHTING_SIZE,
            DEPTH_FORMAT,
            HDR_FORMAT,
        );
        let targets = Self::make_targets(
            device,
            &layouts,
            &buffers,
            &lighting,
            &cameras,
            &ao_params,
            &fx,
            &shadow_array,
            &env,
            &lin,
            &cmp,
            &main.visible,
            scan.ids(),
            size,
        );
        let pick_read = empty_buffer(
            device,
            "pick readback",
            PICK_BYTES,
            wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
        );
        let overlay_module = m("overlay");
        let overlay = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("overlay"),
            layout: Some(&pipeline_layout(device, "overlay", &[Some(&layouts.overlay)])),
            vertex: wgpu::VertexState {
                module: &overlay_module,
                entry_point: Some("vs_overlay"),
                compilation_options: Default::default(),
                buffers: &[],
            },
            fragment: Some(wgpu::FragmentState {
                module: &overlay_module,
                entry_point: Some("fs_overlay"),
                compilation_options: Default::default(),
                targets: &[Some(wgpu::ColorTargetState {
                    format: target_format,
                    blend: Some(wgpu::BlendState::ALPHA_BLENDING),
                    write_mask: wgpu::ColorWrites::ALL,
                })],
            }),
            primitive: wgpu::PrimitiveState {
                topology: wgpu::PrimitiveTopology::TriangleList,
                ..Default::default()
            },
            depth_stencil: None,
            multisample: Default::default(),
            multiview_mask: None,
            cache: None,
        });
        let overlay_quads = empty_buffer(
            device,
            "overlay quads",
            OVERLAY_STRIDE * MAX_OVERLAYS as u64,
            wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
        );
        let dummy_sdf_tex = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("dummy sdf"),
            size: wgpu::Extent3d {
                width: 1,
                height: 1,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::R16Float,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        });
        queue.write_texture(
            wgpu::TexelCopyTextureInfo {
                texture: &dummy_sdf_tex,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            &[0u8; 2],
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(2),
                rows_per_image: Some(1),
            },
            wgpu::Extent3d {
                width: 1,
                height: 1,
                depth_or_array_layers: 1,
            },
        );
        let dummy_sdf = dummy_sdf_tex.create_view(&Default::default());
        Self {
            overlay,
            overlay_quads,
            dummy_sdf,
            downsample,
            fx,
            outline,
            outlined: vec![false; scene.instances.len()],
            outline_count: 0,
            path_pipe,
            path_bg,
            path_vertices: None,
            path_indices: None,
            path_index_count: 0,
            path_warned: false,
            particle_pipe,
            particle_slots: Vec::new(),
            particle_draw_count: 0,
            scan,
            splat,
            pick: compute_with_layout(
                device,
                &pick_module,
                "pick",
                &pipeline_layout(device, "pick", &[Some(&layouts.pick)]),
            ),
            pick_read,
            pick_state: PickState::Idle,
            pick_outdated: false,
            pick_slot: Default::default(),
            last_inv_view_proj: glam::Mat4::IDENTITY,
            last_view_proj: glam::Mat4::IDENTITY,
            instances: scene.instances.clone(),
            hidden: vec![false; scene.instances.len()],
            cull_instances: compute_with_layout(device, &cull_module, "cull_instances", &cull_args),
            prepare: compute_with_layout(device, &cull_module, "prepare_cluster_dispatch", &cull_args),
            cull_clusters: compute_with_layout(device, &cull_module, "cull_clusters", &cull_only),
            write_draws: compute_with_layout(device, &cull_module, "write_draws", &cull_args),
            layouts,
            buffers,
            cameras,
            lighting,
            ao_params,
            main,
            shadow,
            geometry,
            shadow_pipe,
            shade,
            gtao,
            blur,
            tonemap,
            fxaa,
            copy,
            shadow_layers,
            shadow_array,
            lin,
            cmp,
            env,
            targets,
            instance_count: n,
            instance_groups: (gx, groups.div_ceil(gx)),
            bounds: (Vec3::new(b[0], b[1], b[2]), Vec3::new(b[3], b[4], b[5])),
            size,
            frame: 0,
            settings,
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn make_targets(
        device: &wgpu::Device,
        l: &Layouts,
        b: &SceneBuffers,
        lighting: &wgpu::Buffer,
        cameras: &wgpu::Buffer,
        ao_params: &wgpu::Buffer,
        fx: &wgpu::Buffer,
        shadow_array: &wgpu::TextureView,
        env: &EnvGpu,
        lin: &wgpu::Sampler,
        cmp: &wgpu::Sampler,
        visible: &wgpu::Buffer,
        scan_ids: &wgpu::TextureView,
        size: (u32, u32),
    ) -> Targets {
        use wgpu::BindingResource::{Sampler, TextureView};
        use wgpu::TextureUsages as U;
        let rt = U::RENDER_ATTACHMENT | U::TEXTURE_BINDING;
        let view =
            |label, format, usage| target(device, label, size, 1, format, usage).create_view(&Default::default());
        let vis = view("visibility", VIS_FORMAT, rt);
        let depth = view("depth", DEPTH_FORMAT, rt);
        let hdr = view("hdr", HDR_FORMAT, rt | U::COPY_SRC);
        let ldr = view("ldr", LDR_FORMAT, rt);
        let ao_raw = view("ao raw", AO_FORMAT, U::STORAGE_BINDING | U::TEXTURE_BINDING);
        let ao = view("ao", AO_FORMAT, U::STORAGE_BINDING | U::TEXTURE_BINDING);
        let shade_bg = bind_group_entries(
            device,
            &l.shade,
            &[
                b.materials.as_entire_binding(),
                lighting.as_entire_binding(),
                TextureView(&vis),
                TextureView(&ao),
                TextureView(shadow_array),
                Sampler(cmp),
                TextureView(&env.sky_view),
                TextureView(&env.spec_view),
                TextureView(&env.dfg_view),
                Sampler(lin),
                b.states.as_entire_binding(),
            ],
        );
        let pick_bg = bind_group_entries(
            device,
            &l.pick,
            &[
                camera_binding(cameras),
                b.instances.as_entire_binding(),
                visible.as_entire_binding(),
                b.pick_out.as_entire_binding(),
                TextureView(&vis),
                TextureView(&depth),
                b.pick_at.as_entire_binding(),
                TextureView(scan_ids),
            ],
        );
        let gtao_bg = bind_group_entries(
            device,
            &l.gtao,
            &[
                camera_binding(cameras),
                TextureView(&depth),
                TextureView(&ao_raw),
                ao_params.as_entire_binding(),
            ],
        );
        let blur_bg = bind_group_entries(
            device,
            &l.blur,
            &[
                camera_binding(cameras),
                TextureView(&depth),
                TextureView(&ao_raw),
                TextureView(&ao),
            ],
        );
        let tonemap_bg = bind_group_entries(device, &l.tonemap, &[lighting.as_entire_binding(), TextureView(&hdr)]);
        let fxaa_bg = bind_group_entries(device, &l.fxaa, &[TextureView(&ldr), Sampler(lin)]);
        let outline_bg = bind_group_entries(
            device,
            &l.outline,
            &[
                fx.as_entire_binding(),
                TextureView(&vis),
                visible.as_entire_binding(),
                b.states.as_entire_binding(),
            ],
        );
        // Backdrop blur chain: half resolution, each level half the one before.
        let half = ((size.0 / 2).max(1), (size.1 / 2).max(1));
        let levels = BLUR_LEVELS.min(half.0.min(half.1).ilog2() + 1);
        let blur_tex = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("backdrop blur"),
            size: wgpu::Extent3d {
                width: half.0,
                height: half.1,
                depth_or_array_layers: 1,
            },
            mip_level_count: levels,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: LDR_FORMAT,
            usage: rt,
            view_formats: &[],
        });
        let blur_chain = blur_tex.create_view(&Default::default());
        let blur_levels: Vec<wgpu::TextureView> = (0..levels)
            .map(|k| {
                blur_tex.create_view(&wgpu::TextureViewDescriptor {
                    base_mip_level: k,
                    mip_level_count: Some(1),
                    ..Default::default()
                })
            })
            .collect();
        let blur_sources = (0..levels as usize)
            .map(|k| {
                let src = if k == 0 { &ldr } else { &blur_levels[k - 1] };
                bind_group_entries(device, &l.downsample, &[TextureView(src), Sampler(lin)])
            })
            .collect();
        Targets {
            outline_bg,
            blur_chain,
            blur_levels,
            blur_sources,
            vis,
            depth,
            hdr,
            ldr,
            shade_bg,
            gtao_bg,
            blur_bg,
            tonemap_bg,
            fxaa_bg,
            pick_bg,
        }
    }

    fn rebuild_targets(&mut self, device: &wgpu::Device) {
        self.scan.rebuild_targets(device, &self.lighting, self.size);
        self.targets = Self::make_targets(
            device,
            &self.layouts,
            &self.buffers,
            &self.lighting,
            &self.cameras,
            &self.ao_params,
            &self.fx,
            &self.shadow_array,
            &self.env,
            &self.lin,
            &self.cmp,
            &self.main.visible,
            self.scan.ids(),
            self.size,
        );
        self.splat.rebuild_targets(
            device,
            &self.lighting,
            (&self.buffers.pick_at, &self.buffers.pick_out),
            &self.targets.depth,
            HDR_FORMAT,
            self.size,
        );
    }

    pub fn resize(&mut self, device: &wgpu::Device, size: (u32, u32)) {
        self.size = (size.0.max(1), size.1.max(1));
        self.rebuild_targets(device);
    }

    /// Re-bakes image-based lighting from a new environment.
    pub fn set_environment(&mut self, device: &wgpu::Device, queue: &wgpu::Queue, env: &EnvImage) {
        self.env = EnvGpu::bake(device, queue, env);
        self.rebuild_targets(device);
    }

    pub fn size(&self) -> (u32, u32) {
        self.size
    }

    /// World to clip transform of the last `prepare` (reverse-Z, clip depth in [0, 1]).
    pub fn view_proj(&self) -> glam::Mat4 {
        self.last_view_proj
    }

    /// Writes this frame's camera, cascade and lighting uniforms.
    pub fn prepare(&mut self, queue: &wgpu::Queue, cam: &Camera, light: &Lighting) {
        self.frame = self.frame.wrapping_add(1);
        let (w, h) = (self.size.0 as f32, self.size.1 as f32);
        let fov = cam.fov_y_deg.to_radians();
        let aspect = w / h;
        let forward = (cam.target - cam.eye).normalize();
        let up = cam.up();
        let view = glam::camera::rh::view::look_at_mat4(cam.eye, cam.target, up);
        // directx convention: clip depth in [0, 1], as in WebGPU.
        let proj = glam::camera::rh::proj::directx::perspective_infinite_reverse(fov, aspect, NEAR);
        let vp = proj * view;
        self.last_inv_view_proj = vp.inverse();
        self.last_view_proj = vp;
        let s = &self.settings;
        let mut bytes = vec![0u8; (CAMERA_STRIDE * (1 + CASCADES as u64)) as usize];
        let mut put = |k: usize, u: CameraUniform| {
            let at = k * CAMERA_STRIDE as usize;
            bytes[at..at + CAMERA_SIZE as usize].copy_from_slice(bytemuck::bytes_of(&u));
        };
        let (gx, _) = self.instance_groups;
        put(
            0,
            CameraUniform {
                view_proj: vp.to_cols_array_2d(),
                inv_view_proj: vp.inverse().to_cols_array_2d(),
                planes: shadow::planes(vp, true).map(|p| p.to_array()),
                eye: [cam.eye.x, cam.eye.y, cam.eye.z, h / (2.0 * (fov * 0.5).tan())],
                params: [w, h, s.lod_tolerance_px, s.min_size_px],
                proj: [0.0, NEAR, (fov * 0.5).tan(), aspect],
                forward: [forward.x, forward.y, forward.z, 0.0],
                counts: [self.instance_count, gx, self.main.caps.work, 0],
                bucket_base: self.main.caps.bucket_base,
                bucket_cap: self.main.caps.bucket_cap,
            },
        );
        let sun = light.sun_direction.normalize();
        let res = s.shadow_resolution;
        // Fit the cascades to the view depths that hold geometry: from the box's nearest point
        // (seen at worst at the frustum corner) to its farthest corner.
        let (lo, hi) = self.bounds;
        let gap = (cam.eye.clamp(lo, hi) - cam.eye).length();
        let tan_y = (fov * 0.5).tan();
        let cos_corner = 1.0 / (1.0 + tan_y * tan_y * (1.0 + aspect * aspect)).sqrt();
        let deepest = (0..8)
            .map(|i| {
                let c = Vec3::new(
                    if i & 1 == 0 { lo.x } else { hi.x },
                    if i & 2 == 0 { lo.y } else { hi.y },
                    if i & 4 == 0 { lo.z } else { hi.z },
                );
                (c - cam.eye).dot(forward)
            })
            .fold(0.0f32, f32::max);
        let shadow_far = deepest.min(s.shadow_distance).max(1.0);
        let shadow_near = (gap * cos_corner).clamp(NEAR, shadow_far * 0.5);
        let cascades = shadow::cascades(
            cam.eye,
            forward,
            up,
            fov,
            aspect,
            shadow_near,
            shadow_far,
            sun,
            self.bounds,
            res,
        );
        for (k, c) in cascades.iter().enumerate() {
            put(
                k + 1,
                CameraUniform {
                    view_proj: c.view_proj.to_cols_array_2d(),
                    inv_view_proj: c.view_proj.inverse().to_cols_array_2d(),
                    planes: shadow::planes(c.view_proj, false).map(|p| p.to_array()),
                    eye: [0.0, 0.0, 0.0, c.texels_per_m],
                    params: [res as f32, res as f32, s.shadow_lod_texels, s.shadow_min_texels],
                    proj: [1.0, 0.0, 0.0, 1.0],
                    forward: [-sun.x, -sun.y, -sun.z, 0.0],
                    counts: [self.instance_count, gx, self.shadow.caps.work, 0],
                    bucket_base: self.shadow.caps.bucket_base,
                    bucket_cap: self.shadow.caps.bucket_cap,
                },
            );
        }
        queue.write_buffer(&self.cameras, 0, &bytes);
        if !self.scan.is_empty() {
            self.scan.prepare(
                queue,
                &crate::scan::View {
                    planes: &shadow::planes(vp, true),
                    eye: cam.eye,
                    focal: h / (2.0 * (fov * 0.5).tan()),
                    min_px: s.scan_spacing_px.max(0.1),
                    budget: s.scan_budget,
                },
            );
        }
        if !self.splat.is_empty() {
            let right = forward.cross(up).normalize();
            self.splat.prepare(
                queue,
                &crate::splat::View {
                    planes: &shadow::planes(vp, true),
                    eye: cam.eye,
                    axes: [right, right.cross(forward), forward],
                    focal: h / (2.0 * (fov * 0.5).tan()),
                    near: NEAR,
                    size: self.size,
                    budget: s.splat_budget,
                },
            );
        }
        let cvp: [[[f32; 4]; 4]; 4] = std::array::from_fn(|k| cascades[k].view_proj.to_cols_array_2d());
        let u = LightingUniform {
            sun_dir: [sun.x, sun.y, sun.z, 0.0],
            sun_color: [
                light.sun_illuminance.x,
                light.sun_illuminance.y,
                light.sun_illuminance.z,
                0.0,
            ],
            cascade_vp: cvp,
            cascade_far: std::array::from_fn(|k| cascades[k].far),
            cascade_texel: std::array::from_fn(|k| cascades[k].texel),
            sh: self.env.sh,
            env: [
                light.env_intensity,
                (SPEC_MIPS - 1) as f32,
                light.background_intensity,
                if light.cosmic_background { 1.0 } else { 0.0 },
            ],
            post: [
                light.exposure,
                light.ao_strength,
                light.debug_view as f32,
                self.frame as f32,
            ],
            shadow: [res as f32, 1.6, 1.5, if light.shadows { 1.0 } else { 0.0 }],
        };
        queue.write_buffer(&self.lighting, 0, bytemuck::bytes_of(&u));
        queue.write_buffer(
            &self.ao_params,
            0,
            bytemuck::cast_slice(&[s.ao_radius, 0.6, 96.0, self.frame as f32]),
        );
        queue.write_buffer(
            &self.fx,
            0,
            bytemuck::cast_slice(&[s.outline_width, s.outline_glow, s.time, 1.0 / light.exposure.max(1e-4)]),
        );
    }

    fn cull(&self, encoder: &mut wgpu::CommandEncoder, lists: &Lists, camera: u32) {
        encoder.clear_buffer(&lists.control, 0, Some(CONTROL_COUNTERS));
        let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
            label: Some("cull"),
            timestamp_writes: None,
        });
        let (gx, gy) = self.instance_groups;
        let off = camera * CAMERA_STRIDE as u32;
        pass.set_bind_group(0, &lists.cull_bg, &[off]);
        pass.set_bind_group(1, &lists.args_bg, &[]);
        pass.set_pipeline(&self.cull_instances);
        pass.dispatch_workgroups(gx, gy, 1);
        pass.set_pipeline(&self.prepare);
        pass.dispatch_workgroups(1, 1, 1);
        // The args buffer is the indirect source here, so it must not be bound as storage.
        pass.set_bind_group(1, None, &[]);
        pass.set_pipeline(&self.cull_clusters);
        pass.dispatch_workgroups_indirect(&lists.args, 0);
        pass.set_bind_group(1, &lists.args_bg, &[]);
        pass.set_pipeline(&self.write_draws);
        pass.dispatch_workgroups(1, 1, 1);
    }

    fn draw_clusters(&self, pass: &mut wgpu::RenderPass, lists: &Lists, camera: u32) {
        pass.set_bind_group(0, &lists.geo_bg, &[camera * CAMERA_STRIDE as u32]);
        for k in 0..4u32 {
            pass.set_bind_group(1, &lists.bucket_bg, &[k * BUCKET_STRIDE as u32]);
            pass.draw_indirect(&lists.args, 16 + k as u64 * 16);
        }
    }

    /// Records the whole frame into `encoder`; the result lands in `target`, whose format was
    /// given to `new` and whose size must match `resize`.
    pub fn encode(&self, encoder: &mut wgpu::CommandEncoder, target_view: &wgpu::TextureView) {
        let t = &self.targets;
        self.cull(encoder, &self.main, 0);
        {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("visibility"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &t.vis,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                    view: &t.depth,
                    depth_ops: Some(wgpu::Operations {
                        load: wgpu::LoadOp::Clear(0.0),
                        store: wgpu::StoreOp::Store,
                    }),
                    stencil_ops: None,
                }),
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            pass.set_pipeline(&self.geometry);
            self.draw_clusters(&mut pass, &self.main, 0);
        }
        for k in 0..CASCADES as u32 {
            self.cull(encoder, &self.shadow, k + 1);
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("shadow"),
                color_attachments: &[],
                depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                    view: &self.shadow_layers[k as usize],
                    depth_ops: Some(wgpu::Operations {
                        load: wgpu::LoadOp::Clear(1.0),
                        store: wgpu::StoreOp::Store,
                    }),
                    stencil_ops: None,
                }),
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            pass.set_pipeline(&self.shadow_pipe);
            self.draw_clusters(&mut pass, &self.shadow, k + 1);
        }
        {
            let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
                label: Some("ao"),
                timestamp_writes: None,
            });
            let (gx, gy) = (self.size.0.div_ceil(8), self.size.1.div_ceil(8));
            pass.set_pipeline(&self.gtao);
            pass.set_bind_group(0, &t.gtao_bg, &[0]);
            pass.dispatch_workgroups(gx, gy, 1);
            pass.set_pipeline(&self.blur);
            pass.set_bind_group(0, &t.blur_bg, &[0]);
            pass.dispatch_workgroups(gx, gy, 1);
        }
        let fullscreen = |encoder: &mut wgpu::CommandEncoder,
                          label: &str,
                          view: &wgpu::TextureView,
                          pipe: &wgpu::RenderPipeline,
                          groups: &[(&wgpu::BindGroup, &[u32])]| {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some(label),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            pass.set_pipeline(pipe);
            for (i, (bg, offsets)) in groups.iter().enumerate() {
                pass.set_bind_group(i as u32, *bg, offsets);
            }
            pass.draw(0..3, 0..1);
        };
        fullscreen(
            encoder,
            "shade",
            &t.hdr,
            &self.shade,
            &[(&self.main.geo_bg, &[0]), (&t.shade_bg, &[])],
        );
        let hdr_load = wgpu::RenderPassColorAttachment {
            view: &t.hdr,
            depth_slice: None,
            resolve_target: None,
            ops: wgpu::Operations {
                load: wgpu::LoadOp::Load,
                store: wgpu::StoreOp::Store,
            },
        };
        if self.outline_count > 0 {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("outline"),
                color_attachments: &[Some(hdr_load.clone())],
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            pass.set_pipeline(&self.outline);
            pass.set_bind_group(0, &t.outline_bg, &[]);
            pass.draw(0..3, 0..1);
        }
        // Scans write depth: paths, particles and world panels behind a scanned surface are hidden.
        self.scan.encode(encoder, &t.depth, &t.hdr);
        let picking = matches!(self.pick_state, PickState::Requested(..));
        self.splat.encode(encoder, &t.depth, &t.hdr, picking);
        if let (Some(vb), Some(ib), true) = (&self.path_vertices, &self.path_indices, self.path_index_count > 0) {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("paths"),
                color_attachments: &[Some(hdr_load.clone())],
                depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                    view: &t.depth,
                    depth_ops: Some(wgpu::Operations {
                        load: wgpu::LoadOp::Load,
                        store: wgpu::StoreOp::Store,
                    }),
                    stencil_ops: None,
                }),
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            pass.set_pipeline(&self.path_pipe);
            pass.set_bind_group(0, &self.path_bg, &[0]);
            pass.set_vertex_buffer(0, vb.slice(..));
            pass.set_index_buffer(ib.slice(..), wgpu::IndexFormat::Uint32);
            pass.draw_indexed(0..self.path_index_count, 0, 0..1);
        }
        if self.particle_draw_count > 0 {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("particles"),
                color_attachments: &[Some(hdr_load)],
                depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                    view: &t.depth,
                    depth_ops: Some(wgpu::Operations {
                        load: wgpu::LoadOp::Load,
                        store: wgpu::StoreOp::Store,
                    }),
                    stencil_ops: None,
                }),
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            pass.set_pipeline(&self.particle_pipe);
            for slot in &self.particle_slots[..self.particle_draw_count] {
                if slot.count > 0 {
                    pass.set_bind_group(0, &slot.bg, &[0]);
                    pass.draw(0..6, 0..slot.count);
                }
            }
        }
        fullscreen(encoder, "tonemap", &t.ldr, &self.tonemap, &[(&t.tonemap_bg, &[])]);
        let to_target = if self.settings.fxaa { &self.fxaa } else { &self.copy };
        fullscreen(encoder, "fxaa", target_view, to_target, &[(&t.fxaa_bg, &[])]);
        if picking {
            {
                let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
                    label: Some("pick"),
                    timestamp_writes: None,
                });
                pass.set_pipeline(&self.pick);
                pass.set_bind_group(0, &t.pick_bg, &[0]);
                pass.dispatch_workgroups(1, 1, 1);
                self.splat.encode_pick(&mut pass);
            }
            encoder.copy_buffer_to_buffer(&self.buffers.pick_out, 0, &self.pick_read, 0, PICK_BYTES);
        }
    }

    /// Draws `overlays` in order over `target_view`, after `encode` wrote the frame into it.
    pub fn encode_overlays(
        &self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        encoder: &mut wgpu::CommandEncoder,
        target_view: &wgpu::TextureView,
        overlays: &[Overlay],
    ) {
        let overlays = &overlays[..overlays.len().min(MAX_OVERLAYS)];
        if overlays.is_empty() {
            return;
        }
        let t = &self.targets;
        let max_level = (t.blur_levels.len() as f32 - 1.0).max(0.0);
        let mut data = vec![0u8; overlays.len() * OVERLAY_STRIDE as usize];
        let mut verts = Vec::with_capacity(overlays.len());
        for (i, o) in overlays.iter().enumerate() {
            let b = o.backdrop.unwrap_or(Backdrop {
                shape: [0.0; 4],
                radius: 0.0,
                blur: 0.0,
                glass: None,
            });
            let g = b.glass;
            let mode = match g.map(|g| g.bend) {
                None => 0.0,
                Some(GlassBend::Card) => 1.0,
                Some(GlassBend::Lens) => 2.0,
            };
            let g0 = g.unwrap_or(Glass {
                bend: GlassBend::Card,
                refraction: 0.0,
                depth: 0.0,
                curve: 1.0,
                dispersion: 0.0,
                saturation: 1.0,
                tint: [0; 4],
                line: [0; 4],
                line_width: 0.0,
                outline: [0; 4],
                outline_width: 0.0,
                light: 0.0,
                shadow: 0.0,
                shadow_blur: 0.0,
                shadow_offset: 0.0,
            });
            let reach = g0.reach();
            let (surf_mode, bend_rad, curve_y_rad, pitch_rad, yaw_rad, metric_x, metric_y, cols, rows, world_mvp) =
                match o.surface {
                    Some(s) => (
                        if s.world { 2.0 } else { 1.0 },
                        s.bend_rad,
                        s.curve_y_rad,
                        s.pitch_rad,
                        s.yaw_rad,
                        s.metric_x,
                        s.metric_y,
                        s.cols.clamp(1, 64),
                        s.rows.clamp(1, 32),
                        s.world_mvp,
                    ),
                    None => (
                        0.0,
                        0.0,
                        0.0,
                        0.0,
                        0.0,
                        0.0,
                        0.0,
                        1,
                        1,
                        glam::Mat4::IDENTITY.to_cols_array_2d(),
                    ),
                };
            verts.push(cols * rows * 6);
            let (use_sdf, sdf_bounds) = match o.sdf {
                Some((_, bounds)) => (1.0, bounds),
                None => (0.0, [0.0; 4]),
            };
            let pad_u = if reach > 0.0 { reach / o.rect[2].max(1.0) } else { 0.0 };
            let pad_v = if reach > 0.0 { reach / o.rect[3].max(1.0) } else { 0.0 };
            let d = o.dither.unwrap_or(OverlayDither {
                cell: 1.0,
                origin: 0.0,
                scene: None,
                reveal: 1.0,
            });
            let (dark, light, tones) = d.scene.map_or(([0; 4], [0; 4], 0), |(a, b, n)| (a, b, n.max(2)));
            let q = OverlayQuad {
                rect: o.rect,
                viewport: [self.size.0 as f32, self.size.1 as f32],
                depth: o.depth.unwrap_or(0.0),
                occluded_alpha: o.occluded_alpha,
                shape: b.shape,
                style: [b.radius, b.blur, o.glow.max(0.0), o.glow_strength.clamp(0.0, 1.0)],
                extra: [
                    o.opacity.clamp(0.0, 1.0),
                    if o.backdrop.is_some() { 1.0 } else { 0.0 },
                    max_level,
                    g0.shadow_offset,
                ],
                glass: [mode, g0.refraction, g0.depth.max(1e-3), g0.curve.max(1e-3)],
                glass2: [g0.dispersion, g0.saturation, g0.light, reach],
                tint: unit_rgba(g0.tint),
                line: unit_rgba(g0.line),
                outline: unit_rgba(g0.outline),
                shadow: [g0.line_width, g0.outline_width, g0.shadow, g0.shadow_blur.max(1.0)],
                sdf_bounds,
                surface: [surf_mode, bend_rad, curve_y_rad, metric_x],
                surface2: [pitch_rad, yaw_rad, cols as f32, rows as f32],
                surface3: [metric_y, use_sdf, pad_u, pad_v],
                world_mvp,
                dither: [d.cell.max(1.0), d.origin, tones as f32, d.reveal.clamp(0.0, 1.0)],
                dither_dark: unit_rgba(dark),
                dither_light: unit_rgba(light),
            };
            let at = i * OVERLAY_STRIDE as usize;
            data[at..at + OVERLAY_QUAD_SIZE as usize].copy_from_slice(bytemuck::bytes_of(&q));
        }
        queue.write_buffer(&self.overlay_quads, 0, &data);
        let groups: Vec<wgpu::BindGroup> = overlays
            .iter()
            .enumerate()
            .map(|(i, o)| {
                device.create_bind_group(&wgpu::BindGroupDescriptor {
                    label: Some("overlay"),
                    layout: &self.layouts.overlay,
                    entries: &[
                        wgpu::BindGroupEntry {
                            binding: 0,
                            resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                                buffer: &self.overlay_quads,
                                offset: i as u64 * OVERLAY_STRIDE,
                                size: wgpu::BufferSize::new(OVERLAY_QUAD_SIZE),
                            }),
                        },
                        wgpu::BindGroupEntry {
                            binding: 1,
                            resource: wgpu::BindingResource::TextureView(o.view),
                        },
                        wgpu::BindGroupEntry {
                            binding: 2,
                            resource: wgpu::BindingResource::Sampler(&self.lin),
                        },
                        wgpu::BindGroupEntry {
                            binding: 3,
                            resource: wgpu::BindingResource::TextureView(&t.depth),
                        },
                        wgpu::BindGroupEntry {
                            binding: 4,
                            resource: wgpu::BindingResource::TextureView(&t.blur_chain),
                        },
                        wgpu::BindGroupEntry {
                            binding: 5,
                            resource: wgpu::BindingResource::TextureView(o.sdf.map_or(&self.dummy_sdf, |(v, _)| v)),
                        },
                    ],
                })
            })
            .collect();
        // Blur chain from the tone-mapped frame (still intact in the LDR target after `encode`).
        if overlays.iter().any(|o| o.backdrop.is_some()) {
            for (view, source) in t.blur_levels.iter().zip(&t.blur_sources) {
                let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                    label: Some("backdrop downsample"),
                    color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                        view,
                        depth_slice: None,
                        resolve_target: None,
                        ops: wgpu::Operations {
                            load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                            store: wgpu::StoreOp::Store,
                        },
                    })],
                    depth_stencil_attachment: None,
                    timestamp_writes: None,
                    occlusion_query_set: None,
                    multiview_mask: None,
                });
                pass.set_pipeline(&self.downsample);
                pass.set_bind_group(0, source, &[]);
                pass.draw(0..3, 0..1);
            }
        }
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("overlay"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: target_view,
                depth_slice: None,
                resolve_target: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Load,
                    store: wgpu::StoreOp::Store,
                },
            })],
            depth_stencil_attachment: None,
            timestamp_writes: None,
            occlusion_query_set: None,
            multiview_mask: None,
        });
        pass.set_pipeline(&self.overlay);
        for (g, &n) in groups.iter().zip(&verts) {
            pass.set_bind_group(0, g, &[]);
            pass.draw(0..n, 0..1);
        }
    }

    /// Number of instances; `set_styles` takes indices below it.
    pub fn instance_count(&self) -> usize {
        self.instances.len()
    }

    /// Rewrites instances `first..first + instances.len()`: transform, mesh, material and
    /// PartId. Culling reads transforms on the GPU each frame, so this moves parts, shadows
    /// included. Hidden instances stay hidden.
    pub fn set_instances(&mut self, queue: &wgpu::Queue, first: usize, instances: &[GpuInstance]) {
        if instances.is_empty() {
            return;
        }
        let v = &mut self.instances[first..first + instances.len()];
        v.copy_from_slice(instances);
        for (k, inst) in v.iter_mut().enumerate() {
            if self.hidden[first + k] {
                inst.mesh |= INSTANCE_HIDDEN;
            }
        }
        queue.write_buffer(
            &self.buffers.instances,
            first as u64 * INSTANCE_BYTES,
            bytemuck::cast_slice(v),
        );
    }

    /// Writes the styles of instances `first..first + styles.len()`. `STATE_HIDDEN` removes an
    /// instance from culling in every view, shadows included.
    pub fn set_styles(&mut self, queue: &wgpu::Queue, first: usize, styles: &[InstanceStyle]) {
        if styles.is_empty() {
            return;
        }
        queue.write_buffer(
            &self.buffers.states,
            (first * size_of::<InstanceStyle>()) as u64,
            bytemuck::cast_slice(styles),
        );
        // Instances whose hidden bit changed, uploaded as runs: changes closer than GAP
        // instances share one write, so hiding most of a large scene is a few writes.
        const GAP: usize = 64;
        let mut run: Option<(usize, usize)> = None;
        let flush = |run: (usize, usize), instances: &[GpuInstance]| {
            queue.write_buffer(
                &self.buffers.instances,
                run.0 as u64 * INSTANCE_BYTES,
                bytemuck::cast_slice(&instances[run.0..run.1]),
            );
        };
        for (k, s) in styles.iter().enumerate() {
            let i = first + k;
            let outlined = s.outline >> 24 != 0;
            if self.outlined[i] != outlined {
                self.outlined[i] = outlined;
                if outlined {
                    self.outline_count += 1;
                } else {
                    self.outline_count -= 1;
                }
            }
            let hide = s.flags & STATE_HIDDEN != 0;
            if self.hidden[i] != hide {
                self.hidden[i] = hide;
                let mesh = &mut self.instances[i].mesh;
                *mesh = (*mesh & !INSTANCE_HIDDEN) | if hide { INSTANCE_HIDDEN } else { 0 };
                run = match run {
                    Some((a, b)) if i <= b + GAP => Some((a, i + 1)),
                    Some(r) => {
                        flush(r, &self.instances);
                        Some((i, i + 1))
                    }
                    None => Some((i, i + 1)),
                };
            }
        }
        if let Some(r) = run {
            flush(r, &self.instances);
        }
    }

    /// Replaces the scene paths drawn by `encode`; an empty slice clears them. Paths past
    /// `MAX_PATH_VERTICES` vertices (two per point) are dropped with a warning.
    pub fn set_paths(&mut self, device: &wgpu::Device, queue: &wgpu::Queue, paths: &[Path]) {
        let (verts, indices, dropped) = path_geometry(paths, MAX_PATH_VERTICES);
        if dropped && !self.path_warned {
            log::warn!("scene paths exceed {MAX_PATH_VERTICES} vertices; the rest are not drawn");
            self.path_warned = true;
        }
        self.path_index_count = indices.len() as u32;
        if indices.is_empty() {
            return;
        }
        // Grow each buffer to the next power of two that fits.
        let fit = |slot: &mut Option<wgpu::Buffer>, bytes: &[u8], label: &str, usage: wgpu::BufferUsages| {
            if slot.as_ref().is_none_or(|b| b.size() < bytes.len() as u64) {
                *slot = Some(empty_buffer(
                    device,
                    label,
                    (bytes.len() as u64).next_power_of_two(),
                    usage | wgpu::BufferUsages::COPY_DST,
                ));
            }
            if let Some(b) = slot {
                queue.write_buffer(b, 0, bytes);
            }
        };
        fit(
            &mut self.path_vertices,
            bytemuck::cast_slice(&verts),
            "path vertices",
            wgpu::BufferUsages::VERTEX,
        );
        fit(
            &mut self.path_indices,
            bytemuck::cast_slice(&indices),
            "path indices",
            wgpu::BufferUsages::INDEX,
        );
    }

    /// Replaces the GPU-resident particle clouds drawn by `encode`; an empty slice clears them.
    pub fn set_particle_clouds(&mut self, device: &wgpu::Device, queue: &wgpu::Queue, clouds: &[ParticleCloud<'_>]) {
        self.particle_draw_count = 0;
        for (i, cloud) in clouds.iter().enumerate() {
            if cloud.count == 0 {
                continue;
            }
            let stops = cloud.stops.map(|(rgb, t)| {
                [
                    srgb_to_linear(rgb[0]),
                    srgb_to_linear(rgb[1]),
                    srgb_to_linear(rgb[2]),
                    t,
                ]
            });
            let uniform = ParticleParamsUniform {
                style: [
                    cloud.radius.max(0.002),
                    cloud.stretch.max(0.0),
                    cloud.opacity.clamp(0.0, 1.0),
                    match cloud.color_by {
                        ParticleColorBy::Speed => 0.0,
                        ParticleColorBy::Scalar => 1.0,
                    },
                ],
                range: [
                    cloud.value_min,
                    cloud.value_max.max(cloud.value_min + 1e-4),
                    cloud.intensity.max(0.0),
                    cloud.max_streak.max(0.0),
                ],
                stops,
            };
            let slot_idx = self.particle_draw_count;
            if slot_idx < self.particle_slots.len() {
                let slot = &mut self.particle_slots[slot_idx];
                queue.write_buffer(&slot.params, 0, bytemuck::bytes_of(&uniform));
                if &slot.source != cloud.buffer {
                    slot.source = cloud.buffer.clone();
                    slot.bg = bind_group_entries(
                        device,
                        &self.layouts.particle,
                        &[
                            camera_binding(&self.cameras),
                            slot.params.as_entire_binding(),
                            cloud.buffer.as_entire_binding(),
                        ],
                    );
                }
                slot.count = cloud.count;
            } else {
                let params = init_buffer(
                    device,
                    &format!("particle params {i}"),
                    bytemuck::bytes_of(&uniform),
                    wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
                );
                let bg = bind_group_entries(
                    device,
                    &self.layouts.particle,
                    &[
                        camera_binding(&self.cameras),
                        params.as_entire_binding(),
                        cloud.buffer.as_entire_binding(),
                    ],
                );
                self.particle_slots.push(ParticleSlot {
                    params,
                    source: cloud.buffer.clone(),
                    bg,
                    count: cloud.count,
                });
            }
            self.particle_draw_count += 1;
        }
    }

    /// Replaces the scans drawn by `encode`; an empty slice clears them and frees their targets.
    /// Their chunks come with `load_scan_chunk`, and stay until `forget_scan` or until others need
    /// the room.
    pub fn set_scans(&mut self, device: &wgpu::Device, scans: &[ScanDraw]) {
        let was_empty = self.scan.is_empty();
        self.pick_outdated = true;
        self.scan.set(
            device,
            camera_binding(&self.cameras),
            &self.lighting,
            scans,
            self.settings.scan_pool,
        );
        if self.scan.is_empty() != was_empty {
            self.rebuild_targets(device);
        }
    }

    /// Chunks that the last `prepare` needed and lacked, the most missed first.
    pub fn wanted_scan_chunks(&self) -> &[ScanKey] {
        self.scan.wanted()
    }

    /// Hands over the disks of a chunk (the 16-byte records of dt-io's `PackedDisk`). Returns the
    /// chunk that left the GPU for it. An error means that there is no room now: try again next frame.
    pub fn load_scan_chunk(
        &mut self,
        queue: &wgpu::Queue,
        tree: &ScanTree,
        node: u32,
        disks: &[[u32; 4]],
    ) -> Result<Option<ScanKey>, ScanPoolFull> {
        self.scan.load(queue, tree, node, disks)
    }

    /// Drops all chunks of the scan with this `ScanTree::id`.
    pub fn forget_scan(&mut self, id: u64) {
        self.pick_outdated = true;
        self.scan.forget(id);
    }

    /// Replaces the splats drawn by `encode`; an empty slice clears them and frees their memory.
    pub fn set_splats(&mut self, device: &wgpu::Device, splats: &[SplatDraw]) {
        self.pick_outdated = true;
        if self.splat.set(device, splats) {
            self.rebuild_targets(device);
        }
    }

    /// Splats and chunks of the last `prepare`.
    pub fn splat_stats(&self) -> SplatStats {
        self.splat.stats()
    }

    /// Scan disks and chunks of the last `prepare`.
    pub fn scan_stats(&self) -> ScanStats {
        self.scan.stats()
    }

    /// Asks for what is under pixel (x, y) in the next encoded frame. Returns false while an
    /// earlier pick is still in flight; ask again next frame.
    pub fn request_pick(&mut self, queue: &wgpu::Queue, x: u32, y: u32) -> bool {
        if !matches!(self.pick_state, PickState::Idle | PickState::Requested(..)) {
            return false;
        }
        queue.write_buffer(&self.buffers.pick_at, 0, bytemuck::cast_slice(&[x, y, 0, 0]));
        self.pick_state = PickState::Requested(x, y);
        true
    }

    /// A pick was drawn and its answer is on the way. Replacing splats or scans now makes the next
    /// frame draw it again.
    pub fn reading_pick(&self) -> bool {
        matches!(self.pick_state, PickState::Mapping(..))
    }

    /// Call after submitting the encoder from `encode`: starts the pick readback, if any.
    pub fn after_submit(&mut self) {
        let PickState::Requested(x, y) = self.pick_state else {
            return;
        };
        let slot = self.pick_slot.clone();
        *slot.lock().expect("pick slot") = None;
        self.pick_read.map_async(wgpu::MapMode::Read, .., move |r| {
            *slot.lock().expect("pick slot") = Some(r.is_ok());
        });
        self.pick_state = PickState::Mapping(x, y);
        self.pick_outdated = false;
        self.scan.pin(true);
    }

    /// The pick result once its readback has landed. Natively the device must be polled
    /// (`device.poll`) for it to land; in the browser it lands on its own.
    pub fn take_pick(&mut self) -> Option<Pick> {
        let PickState::Mapping(x, y) = self.pick_state else {
            return None;
        };
        let ok = (*self.pick_slot.lock().expect("pick slot"))?;
        self.pick_state = PickState::Idle;
        self.scan.pin(false);
        if !ok {
            return None;
        }
        let words: [u32; 8] = {
            let data = self.pick_read.get_mapped_range(..).ok()?;
            bytemuck::pod_read_unaligned(&data[..PICK_BYTES as usize])
        };
        self.pick_read.unmap();
        if words[0] >= 2 && self.pick_outdated {
            // `pick_at` still holds the pixel; the next frame answers with the new ids.
            self.pick_state = PickState::Requested(x, y);
            return None;
        }
        let position = || {
            let (w, h) = (self.size.0 as f32, self.size.1 as f32);
            let ndc = glam::Vec4::new(
                (x as f32 + 0.5) / w * 2.0 - 1.0,
                1.0 - (y as f32 + 0.5) / h * 2.0,
                f32::from_bits(words[4]),
                1.0,
            );
            let p = self.last_inv_view_proj * ndc;
            p.truncate() / p.w
        };
        let hit = (words[0] == 1).then(|| PickHit {
            instance: words[1],
            part_id: words[2] as u64 | (words[3] as u64) << 32,
            position: position(),
        });
        let scan = (words[0] == 2)
            .then(|| self.scan.locate(words[5]))
            .flatten()
            .map(|(scan, node, disk)| ScanHit {
                scan,
                node,
                disk,
                position: position(),
            });
        let splat = (words[0] == 3)
            .then(|| self.splat.locate(words[5]))
            .flatten()
            .map(|(draw, splat)| SplatHit {
                draw,
                splat,
                position: position(),
            });
        Some(Pick {
            pixel: (x, y),
            hit,
            scan,
            splat,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use wgpu::naga;

    fn validate(label: &str, src: &str) {
        let module = naga::front::wgsl::parse_str(src).unwrap_or_else(|e| panic!("{label}: {}", e.emit_to_string(src)));
        let none = naga::valid::Capabilities::empty();
        naga::valid::Validator::new(naga::valid::ValidationFlags::all(), none)
            .validate(&module)
            .unwrap_or_else(|e| panic!("{label}: {}", e.emit_to_string(src)));
    }

    /// Every module parses and validates without optional capabilities, as WebGPU core requires.
    #[test]
    fn shaders_validate_for_webgpu_core() {
        for name in MODULES {
            validate(name, &source(name));
        }
        for name in crate::env::SECTIONS {
            validate(name, &wgsl_section(crate::env::ENV_WGSL, name));
        }
    }

    /// GPU-side mirrors: `InstanceStyle` is one vec4<u32>, `OverlayQuad` fits its uniform slot.
    #[test]
    fn mirrored_layouts() {
        assert_eq!(size_of::<InstanceStyle>(), 16);
        assert_eq!(size_of::<OverlayQuad>(), 352);
        assert_eq!(size_of::<PathVertex>(), 68);
    }

    fn path(points: &[Vec3], closed: bool, flat: bool) -> Path<'_> {
        Path {
            points,
            width: 0.2,
            color: [255, 128, 0, 255],
            glow: 1.0,
            dash: 0.0,
            speed: 0.0,
            closed,
            flat,
            intensity: 1.0,
        }
    }

    #[test]
    fn path_geometry_open_and_closed() {
        let square = [
            Vec3::new(0.0, 0.0, 0.0),
            Vec3::new(1.0, 0.0, 0.0),
            Vec3::new(1.0, 1.0, 0.0),
            Vec3::new(0.0, 1.0, 0.0),
        ];
        let (v, i, dropped) = path_geometry(&[path(&square, false, true)], MAX_PATH_VERTICES);
        assert!(!dropped);
        assert_eq!((v.len(), i.len()), (8, 18));
        assert_eq!(v[7].point[3], 3.0);
        // Flat miter at the 90 degree corner (1, 0): length sqrt(2), bisecting the sides.
        let m = Vec3::from_slice(&v[2].dir[..3]);
        assert!((m.length() - 2f32.sqrt()).abs() < 1e-4);
        assert!(m.z == 0.0);

        // Closed: the first point repeats at the end, distance runs the full perimeter, and a
        // duplicate closing point in the input is ignored.
        let mut closed = square.to_vec();
        closed.push(square[0]);
        let (v, i, _) = path_geometry(&[path(&closed, true, false)], MAX_PATH_VERTICES);
        assert_eq!((v.len(), i.len()), (10, 24));
        assert_eq!(v[9].point[3], 4.0);
        assert_eq!(v[0].dir, [v[8].dir[0], v[8].dir[1], v[8].dir[2], -1.0]);
        assert!(i.iter().all(|&k| (k as usize) < v.len()));

        // Degenerate paths draw nothing; the vertex cap drops whole paths.
        let (v, _, _) = path_geometry(&[path(&square[..1], false, true)], MAX_PATH_VERTICES);
        assert!(v.is_empty());
        let both = [path(&square, false, true), path(&square, false, true)];
        let (v, _, dropped) = path_geometry(&both, 10);
        assert_eq!((v.len(), dropped), (8, true));
    }
}
