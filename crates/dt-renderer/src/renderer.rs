//! Frame graph: cull -> visibility buffer -> 4 shadow cascades (each culled and drawn depth-only)
//! -> GTAO -> material and lighting pass into HDR -> tone map -> FXAA into the target.

use crate::env::{EnvGpu, EnvImage, SPEC_MIPS};
use crate::gpu::{
    bind_group_entries, compute_with_layout, empty_buffer, init_buffer, layout, pipeline_layout, sampler, shader,
    storage, storage_texture, target, texture, uniform, wgsl_section,
};
use crate::scene::{CLASS_TRIS, RenderScene};
use crate::shadow::{self, CASCADES};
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

/// WGSL source of each renderer module, composed from the shared files.
fn source(name: &str) -> String {
    let parts: Vec<String> = match name {
        "cull" => vec![COMMON.into(), SELECT.into(), CULL.into()],
        "raster" => vec![COMMON.into(), RASTER.into()],
        "shade" => vec![COMMON.into(), PATTERN.into(), BRDF.into(), SHADE.into()],
        "gtao" | "blur" => vec![COMMON.into(), wgsl_section(AO, name)],
        "tonemap" => vec![COMMON.into(), wgsl_section(POST, name)],
        "fxaa" => vec![wgsl_section(POST, name)],
        "pick" => vec![COMMON.into(), PICK.into()],
        "overlay" => vec![OVERLAY.into()],
        _ => panic!("no shader module {name}"),
    };
    parts.join("\n")
}

#[cfg(test)]
const MODULES: [&str; 9] = [
    "cull", "raster", "shade", "gtao", "blur", "tonemap", "fxaa", "pick", "overlay",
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
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Camera {
    pub eye: Vec3,
    pub target: Vec3,
    pub fov_y_deg: f32,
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

/// Sizes the work and visible lists from the scene's worst case, scaled by `fraction`, within
/// one storage binding.
fn capacities(scene: &RenderScene, max_binding: u64, fraction: f64) -> Capacities {
    let max_entries = (max_binding / 8).min(u32::MAX as u64);
    let work = ((scene.worst_case_work() as f64 * fraction) as u64).clamp(1, max_entries) as u32;
    let worst = scene.worst_case_per_class();
    let total: u64 = worst.iter().sum::<u64>().max(1);
    let scale = (max_entries as f64 / total as f64).min(1.0) * fraction;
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
    /// Per instance (color, flags) for the shading pass.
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
    pick_slot: std::sync::Arc<std::sync::Mutex<Option<bool>>>,
    last_inv_view_proj: glam::Mat4,
    last_view_proj: glam::Mat4,
    /// Mesh index of each instance, to rewrite `GpuInstance::mesh` with the hidden bit.
    instance_mesh: Vec<u32>,
    hidden: Vec<bool>,
    overlay: wgpu::RenderPipeline,
    /// One `OverlayQuad` per overlay at `OVERLAY_STRIDE`.
    overlay_quads: wgpu::Buffer,
}

const PICK_BYTES: u64 = 32;
const OVERLAY_QUAD_SIZE: u64 = 32;
/// Uniform offsets must be multiples of 256 bytes.
const OVERLAY_STRIDE: u64 = 256;
/// Overlays drawn per frame; more are dropped.
pub const MAX_OVERLAYS: usize = 64;

/// A textured rectangle drawn over the finished frame, such as a UI panel.
pub struct Overlay<'a> {
    /// Straight-alpha, sRGB-encoded texture, sampled with linear filtering.
    pub view: &'a wgpu::TextureView,
    /// x, y, width, height in target pixels, from the top left.
    pub rect: [f32; 4],
    /// Reverse-Z clip depth for the occlusion test (`Renderer::clip_depth`); `None` draws on top.
    pub depth: Option<f32>,
    /// Alpha factor where scene geometry is in front of the quad.
    pub occluded_alpha: f32,
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct OverlayQuad {
    rect: [f32; 4],
    viewport: [f32; 2],
    depth: f32,
    occluded_alpha: f32,
}
/// `GpuInstance` size and the offset of its `mesh` field.
const INSTANCE_BYTES: u64 = 64;
const INSTANCE_MESH_OFFSET: u64 = 48;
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
}

/// What is under a pixel.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Pick {
    pub pixel: (u32, u32),
    /// None over the background.
    pub hit: Option<PickHit>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PickHit {
    pub instance: u32,
    pub part_id: u64,
    /// World position of the surface under the pixel.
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

fn fullscreen_pipeline(
    device: &wgpu::Device,
    module: &wgpu::ShaderModule,
    pl: &wgpu::PipelineLayout,
    fs: &str,
    format: wgpu::TextureFormat,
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
            targets: &[Some(format.into())],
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
        caps: Capacities,
        label: &str,
    ) -> Self {
        let st = wgpu::BufferUsages::STORAGE;
        let work = empty_buffer(device, &format!("{label} work"), caps.work as u64 * 8, st);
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
                (scene.instances.len().max(1) * 8) as u64,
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
        let limits = device.limits();
        let max_binding = limits.max_storage_buffer_binding_size.min(limits.max_buffer_size);
        let main = Lists::new(
            device,
            &layouts,
            &buffers,
            &cameras,
            capacities(scene, max_binding, 1.0),
            "main",
        );
        // Shadow cascades draw coarser LODs and skip sub-texel parts, so their lists are smaller.
        let shadow = Lists::new(
            device,
            &layouts,
            &buffers,
            &cameras,
            capacities(scene, max_binding, 0.5),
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
        );
        let tonemap = fullscreen_pipeline(
            device,
            &tonemap_module,
            &pipeline_layout(device, "tonemap", &[Some(&layouts.tonemap)]),
            "fs_tonemap",
            LDR_FORMAT,
        );
        let fxaa = fullscreen_pipeline(
            device,
            &fxaa_module,
            &pipeline_layout(device, "fxaa", &[Some(&layouts.fxaa)]),
            "fs_fxaa",
            target_format,
        );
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
        let targets = Self::make_targets(
            device,
            &layouts,
            &buffers,
            &lighting,
            &cameras,
            &ao_params,
            &shadow_array,
            &env,
            &lin,
            &cmp,
            &main.visible,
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
                topology: wgpu::PrimitiveTopology::TriangleStrip,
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
        Self {
            overlay,
            overlay_quads,
            pick: compute_with_layout(
                device,
                &pick_module,
                "pick",
                &pipeline_layout(device, "pick", &[Some(&layouts.pick)]),
            ),
            pick_read,
            pick_state: PickState::Idle,
            pick_slot: Default::default(),
            last_inv_view_proj: glam::Mat4::IDENTITY,
            last_view_proj: glam::Mat4::IDENTITY,
            instance_mesh: scene.instances.iter().map(|i| i.mesh).collect(),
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
        shadow_array: &wgpu::TextureView,
        env: &EnvGpu,
        lin: &wgpu::Sampler,
        cmp: &wgpu::Sampler,
        visible: &wgpu::Buffer,
        size: (u32, u32),
    ) -> Targets {
        use wgpu::BindingResource::{Sampler, TextureView};
        use wgpu::TextureUsages as U;
        let rt = U::RENDER_ATTACHMENT | U::TEXTURE_BINDING;
        let view =
            |label, format, usage| target(device, label, size, 1, format, usage).create_view(&Default::default());
        let vis = view("visibility", VIS_FORMAT, rt);
        let depth = view("depth", DEPTH_FORMAT, rt);
        let hdr = view("hdr", HDR_FORMAT, rt);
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
        Targets {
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
        self.targets = Self::make_targets(
            device,
            &self.layouts,
            &self.buffers,
            &self.lighting,
            &self.cameras,
            &self.ao_params,
            &self.shadow_array,
            &self.env,
            &self.lin,
            &self.cmp,
            &self.main.visible,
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
        let view = glam::camera::rh::view::look_at_mat4(cam.eye, cam.target, Vec3::Z);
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
            Vec3::Z,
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
                0.0,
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
        fullscreen(encoder, "tonemap", &t.ldr, &self.tonemap, &[(&t.tonemap_bg, &[])]);
        fullscreen(encoder, "fxaa", target_view, &self.fxaa, &[(&t.fxaa_bg, &[])]);
        if let PickState::Requested(..) = self.pick_state {
            {
                let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
                    label: Some("pick"),
                    timestamp_writes: None,
                });
                pass.set_pipeline(&self.pick);
                pass.set_bind_group(0, &t.pick_bg, &[0]);
                pass.dispatch_workgroups(1, 1, 1);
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
        let mut data = vec![0u8; overlays.len() * OVERLAY_STRIDE as usize];
        for (i, o) in overlays.iter().enumerate() {
            let q = OverlayQuad {
                rect: o.rect,
                viewport: [self.size.0 as f32, self.size.1 as f32],
                depth: o.depth.unwrap_or(0.0),
                occluded_alpha: o.occluded_alpha,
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
                            resource: wgpu::BindingResource::TextureView(&self.targets.depth),
                        },
                    ],
                })
            })
            .collect();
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
        for g in &groups {
            pass.set_bind_group(0, g, &[]);
            pass.draw(0..4, 0..1);
        }
    }

    /// Number of instances; `set_styles` takes indices below it.
    pub fn instance_count(&self) -> usize {
        self.instance_mesh.len()
    }

    /// Writes the styles of instances `first..first + styles.len()`. `STATE_HIDDEN` removes an
    /// instance from culling in every view, shadows included.
    pub fn set_styles(&mut self, queue: &wgpu::Queue, first: usize, styles: &[InstanceStyle]) {
        if styles.is_empty() {
            return;
        }
        queue.write_buffer(&self.buffers.states, first as u64 * 8, bytemuck::cast_slice(styles));
        for (k, s) in styles.iter().enumerate() {
            let i = first + k;
            let hide = s.flags & STATE_HIDDEN != 0;
            if self.hidden[i] != hide {
                self.hidden[i] = hide;
                let mesh = self.instance_mesh[i] | if hide { INSTANCE_HIDDEN } else { 0 };
                queue.write_buffer(
                    &self.buffers.instances,
                    i as u64 * INSTANCE_BYTES + INSTANCE_MESH_OFFSET,
                    bytemuck::bytes_of(&mesh),
                );
            }
        }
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
    }

    /// The pick result once its readback has landed. Natively the device must be polled
    /// (`device.poll`) for it to land; in the browser it lands on its own.
    pub fn take_pick(&mut self) -> Option<Pick> {
        let PickState::Mapping(x, y) = self.pick_state else {
            return None;
        };
        let ok = (*self.pick_slot.lock().expect("pick slot"))?;
        self.pick_state = PickState::Idle;
        if !ok {
            return None;
        }
        let words: [u32; 8] = {
            let data = self.pick_read.get_mapped_range(..).ok()?;
            bytemuck::pod_read_unaligned(&data[..PICK_BYTES as usize])
        };
        self.pick_read.unmap();
        let hit = (words[0] == 1).then(|| {
            let (w, h) = (self.size.0 as f32, self.size.1 as f32);
            let ndc = glam::Vec4::new(
                (x as f32 + 0.5) / w * 2.0 - 1.0,
                1.0 - (y as f32 + 0.5) / h * 2.0,
                f32::from_bits(words[4]),
                1.0,
            );
            let p = self.last_inv_view_proj * ndc;
            PickHit {
                instance: words[1],
                part_id: words[2] as u64 | (words[3] as u64) << 32,
                position: p.truncate() / p.w,
            }
        });
        Some(Pick { pixel: (x, y), hit })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use wgpu::naga;

    fn validate(label: &str, src: &str) {
        let module = naga::front::wgsl::parse_str(src).unwrap_or_else(|e| panic!("{label}: {}", e.emit_to_string(src)));
        naga::valid::Validator::new(naga::valid::ValidationFlags::all(), naga::valid::Capabilities::empty())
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
}
