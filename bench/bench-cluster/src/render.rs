//! GPU-driven renderers for the G1 prototype.
//!
//! Both draw modes share the instance selection (frustum, small-part size, LOD pick), a
//! visibility-buffer geometry pass and one full-screen shading pass. Only WebGPU core features
//! are used, plus `indirect-first-instance` in looped mode, so the same code runs in a browser.
//!
//! - `Clusters`: cull instances into a work list of (instance, cluster) -> cull clusters into
//!   four size-class lists -> one indirect draw per list; vertices are pulled from storage buffers.
//! - `Looped`: count visible instances per mesh LOD -> prefix-sum into draw arguments -> scatter
//!   instance ids -> one indexed indirect draw per mesh LOD from a vertex and index buffer. This is
//!   the comparator for design decision D3.

use crate::prep::{CLASS_TRIS, GpuScene};
use crate::timer::GpuTimer;
use bytemuck::{Pod, Zeroable};
use glam::{Vec3, Vec4};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use wgpu::util::DeviceExt;

const COMMON: &str = include_str!("shaders/common.wgsl");
const SELECT: &str = include_str!("shaders/select.wgsl");
const SHADE: &str = include_str!("shaders/shade.wgsl");
const CULL: &str = include_str!("shaders/cull.wgsl");
const RASTER: &str = include_str!("shaders/raster.wgsl");
const LOOPED: &str = include_str!("shaders/looped.wgsl");
const RASTER_LOOPED: &str = include_str!("shaders/raster_looped.wgsl");

const VIS_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rg32Uint;
const DEPTH_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Depth32Float;
/// Bytes of the control buffer cleared each frame (counters only).
const CONTROL_COUNTERS: u64 = 36;
const CONTROL_SIZE: u64 = 64;
const ARGS_SIZE: u64 = 16 + 4 * 16;
/// Bytes of one DrawIndexedIndirectArgs.
const DRAW_INDEXED_SIZE: u64 = 20;
/// Dynamic uniform offset alignment for the per-class bucket uniform.
const BUCKET_STRIDE: u64 = 256;
const NEAR: f32 = 0.05;

#[derive(Clone, Copy, Debug, PartialEq, Eq, clap::ValueEnum)]
pub enum DrawMode {
    /// One indirect draw per cluster size class, vertex pulling.
    Clusters,
    /// One indexed indirect draw per mesh LOD.
    Looped,
}

impl DrawMode {
    /// Device features the mode needs beyond WebGPU core.
    pub fn features(self) -> wgpu::Features {
        match self {
            DrawMode::Clusters => wgpu::Features::empty(),
            // Draw k reads its instances from lod_list at first_instance.
            DrawMode::Looped => wgpu::Features::INDIRECT_FIRST_INSTANCE,
        }
    }
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct CameraUniform {
    view_proj: [[f32; 4]; 4],
    planes: [[f32; 4]; 6],
    eye: [f32; 4],
    params: [f32; 4],
    counts: [u32; 4],
    bucket_base: [u32; 4],
    bucket_cap: [u32; 4],
    light: [f32; 4],
    palette: [[f32; 4]; 16],
}

#[derive(Clone, Copy, Debug)]
pub struct Settings {
    /// Coarsest LOD whose projected error stays under this many pixels.
    pub lod_tolerance_px: f32,
    /// Parts whose bounding sphere projects below this many pixels are skipped.
    pub min_size_px: f32,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct Counters {
    pub visible_instances: u32,
    pub work_items: u32,
    pub clusters: [u32; 4],
    pub work_overflow: u32,
    pub cluster_overflow: u32,
    pub lod_triangles: u32,
    /// Looped mode: LOD draws with at least one instance.
    pub nonempty_draws: u32,
}

pub struct Capacities {
    pub work: u32,
    pub bucket_base: [u32; 4],
    pub bucket_cap: [u32; 4],
}

/// Sizes the work and visible lists from the scene's worst case, within one storage binding.
pub fn capacities(scene: &GpuScene, max_binding: u64) -> Capacities {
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

/// Resources of the cluster draw mode.
struct ClusterPath {
    caps: Capacities,
    args: wgpu::Buffer,
    cull_bg: wgpu::BindGroup,
    args_bg: wgpu::BindGroup,
    geo_bg: wgpu::BindGroup,
    bucket_bg: wgpu::BindGroup,
    cull_instances: wgpu::ComputePipeline,
    prepare: wgpu::ComputePipeline,
    cull_clusters: wgpu::ComputePipeline,
    write_draws: wgpu::ComputePipeline,
    geometry: wgpu::RenderPipeline,
    shade: wgpu::RenderPipeline,
}

/// Resources of the looped draw mode.
struct LoopedPath {
    lod_counts: wgpu::Buffer,
    draws: wgpu::Buffer,
    vertices: wgpu::Buffer,
    indices: wgpu::Buffer,
    cull_bg: wgpu::BindGroup,
    list_bg: wgpu::BindGroup,
    geo_bg: wgpu::BindGroup,
    count: wgpu::ComputePipeline,
    prefix: wgpu::ComputePipeline,
    scatter: wgpu::ComputePipeline,
    geometry: wgpu::RenderPipeline,
    shade: wgpu::RenderPipeline,
}

enum Path {
    Clusters(ClusterPath),
    Looped(LoopedPath),
}

pub struct Renderer {
    camera: wgpu::Buffer,
    control: wgpu::Buffer,
    control_readback: wgpu::Buffer,
    counters_ready: Arc<AtomicBool>,
    counters_pending: bool,
    tex_layout: wgpu::BindGroupLayout,
    tex_bg: wgpu::BindGroup,
    vis_view: wgpu::TextureView,
    depth_view: wgpu::TextureView,
    path: Path,
    instance_count: u32,
    instance_groups: (u32, u32),
    lod_count: u32,
    palette: [[f32; 4]; 16],
    pub timer: Option<GpuTimer>,
    pub settings: Settings,
    size: (u32, u32),
}

fn storage(binding: u32, read_only: bool, visibility: wgpu::ShaderStages) -> wgpu::BindGroupLayoutEntry {
    wgpu::BindGroupLayoutEntry {
        binding,
        visibility,
        ty: wgpu::BindingType::Buffer {
            ty: wgpu::BufferBindingType::Storage { read_only },
            has_dynamic_offset: false,
            min_binding_size: None,
        },
        count: None,
    }
}

fn uniform(binding: u32, visibility: wgpu::ShaderStages, dynamic: bool) -> wgpu::BindGroupLayoutEntry {
    wgpu::BindGroupLayoutEntry {
        binding,
        visibility,
        ty: wgpu::BindingType::Buffer {
            ty: wgpu::BufferBindingType::Uniform,
            has_dynamic_offset: dynamic,
            min_binding_size: None,
        },
        count: None,
    }
}

fn bind_group(
    device: &wgpu::Device,
    label: &str,
    layout: &wgpu::BindGroupLayout,
    buffers: &[&wgpu::Buffer],
) -> wgpu::BindGroup {
    let entries: Vec<_> = buffers
        .iter()
        .enumerate()
        .map(|(i, b)| wgpu::BindGroupEntry {
            binding: i as u32,
            resource: b.as_entire_binding(),
        })
        .collect();
    device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some(label),
        layout,
        entries: &entries,
    })
}

fn bind_layout(device: &wgpu::Device, label: &str, entries: &[wgpu::BindGroupLayoutEntry]) -> wgpu::BindGroupLayout {
    device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
        label: Some(label),
        entries,
    })
}

fn pipeline_layout(
    device: &wgpu::Device,
    label: &str,
    groups: &[Option<&wgpu::BindGroupLayout>],
) -> wgpu::PipelineLayout {
    device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
        label: Some(label),
        bind_group_layouts: groups,
        immediate_size: 0,
    })
}

fn module(device: &wgpu::Device, label: &str, parts: &[&str]) -> wgpu::ShaderModule {
    device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some(label),
        source: wgpu::ShaderSource::Wgsl(parts.join("\n").into()),
    })
}

fn compute(
    device: &wgpu::Device,
    module: &wgpu::ShaderModule,
    entry: &str,
    layout: &wgpu::PipelineLayout,
) -> wgpu::ComputePipeline {
    device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
        label: Some(entry),
        layout: Some(layout),
        module,
        entry_point: Some(entry),
        compilation_options: Default::default(),
        cache: None,
    })
}

/// Visibility-buffer geometry pipeline: back-face culled, reverse-Z depth.
fn geometry_pipeline(
    device: &wgpu::Device,
    module: &wgpu::ShaderModule,
    layout: &wgpu::PipelineLayout,
    (vs, fs): (&str, &str),
    buffers: &[Option<wgpu::VertexBufferLayout>],
) -> wgpu::RenderPipeline {
    device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some(vs),
        layout: Some(layout),
        vertex: wgpu::VertexState {
            module,
            entry_point: Some(vs),
            compilation_options: Default::default(),
            buffers,
        },
        fragment: Some(wgpu::FragmentState {
            module,
            entry_point: Some(fs),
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
    })
}

/// Full-screen pass that shades the visibility buffer into the surface.
fn shade_pipeline(
    device: &wgpu::Device,
    module: &wgpu::ShaderModule,
    layout: &wgpu::PipelineLayout,
    fs: &str,
    format: wgpu::TextureFormat,
) -> wgpu::RenderPipeline {
    device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some(fs),
        layout: Some(layout),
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

fn targets(device: &wgpu::Device, w: u32, h: u32) -> (wgpu::TextureView, wgpu::TextureView) {
    let make = |label, format, usage| {
        device
            .create_texture(&wgpu::TextureDescriptor {
                label: Some(label),
                size: wgpu::Extent3d {
                    width: w.max(1),
                    height: h.max(1),
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format,
                usage,
                view_formats: &[],
            })
            .create_view(&Default::default())
    };
    let usage = wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING;
    (
        make("visibility", VIS_FORMAT, usage),
        make("depth", DEPTH_FORMAT, wgpu::TextureUsages::RENDER_ATTACHMENT),
    )
}

/// Buffers both modes read.
struct Shared<'a> {
    device: &'a wgpu::Device,
    camera: &'a wgpu::Buffer,
    control: &'a wgpu::Buffer,
    instances: wgpu::Buffer,
    meshes: wgpu::Buffer,
    lods: wgpu::Buffer,
    tex_layout: &'a wgpu::BindGroupLayout,
    surface_format: wgpu::TextureFormat,
}

impl Shared<'_> {
    fn init(&self, label: &str, data: &[u8], usage: wgpu::BufferUsages) -> wgpu::Buffer {
        init_buffer(self.device, label, data, usage)
    }

    fn empty(&self, label: &str, size: u64, usage: wgpu::BufferUsages) -> wgpu::Buffer {
        self.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some(label),
            size: size.max(16),
            usage,
            mapped_at_creation: false,
        })
    }
}

fn init_buffer(device: &wgpu::Device, label: &str, data: &[u8], usage: wgpu::BufferUsages) -> wgpu::Buffer {
    // Empty buffers are invalid; pad to one element.
    let contents = if data.is_empty() { &[0u8; 16][..] } else { data };
    device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
        label: Some(label),
        contents,
        usage,
    })
}

impl ClusterPath {
    fn new(s: &Shared, scene: &GpuScene) -> Self {
        let device = s.device;
        let limits = device.limits();
        let caps = capacities(
            scene,
            limits.max_storage_buffer_binding_size.min(limits.max_buffer_size),
        );
        let st = wgpu::BufferUsages::STORAGE;
        let clusters = s.init("clusters", bytemuck::cast_slice(&scene.clusters), st);
        let cluster_vertices = s.init("cluster vertices", bytemuck::cast_slice(&scene.cluster_vertices), st);
        let cluster_triangles = s.init("cluster triangles", bytemuck::cast_slice(&scene.cluster_triangles), st);
        let positions = s.init("positions", bytemuck::cast_slice(&scene.positions), st);
        let work = s.empty("work list", caps.work as u64 * 8, st);
        let visible_len: u64 = caps.bucket_cap.iter().map(|&c| c as u64).sum();
        let visible = s.empty("visible clusters", visible_len * 8, st);
        let args = s.empty(
            "indirect args",
            ARGS_SIZE,
            st | wgpu::BufferUsages::INDIRECT | wgpu::BufferUsages::COPY_SRC,
        );
        let mut bucket_data = vec![0u8; (BUCKET_STRIDE * 4) as usize];
        for (c, (base, tris)) in caps.bucket_base.iter().zip(CLASS_TRIS).enumerate() {
            let at = c * BUCKET_STRIDE as usize;
            bucket_data[at..at + 16].copy_from_slice(bytemuck::cast_slice(&[*base, tris, 0, 0]));
        }
        let bucket = s.init("buckets", &bucket_data, wgpu::BufferUsages::UNIFORM);

        let cs = wgpu::ShaderStages::COMPUTE;
        let vf = wgpu::ShaderStages::VERTEX_FRAGMENT;
        let cull_layout = bind_layout(
            device,
            "cull",
            &[
                uniform(0, cs, false),
                storage(1, true, cs),
                storage(2, true, cs),
                storage(3, true, cs),
                storage(4, true, cs),
                storage(5, false, cs),
                storage(6, false, cs),
                storage(7, false, cs),
            ],
        );
        let args_layout = bind_layout(device, "args", &[storage(0, false, cs)]);
        let geo_layout = bind_layout(
            device,
            "geometry",
            &[
                uniform(0, vf, false),
                storage(1, true, vf),
                storage(2, true, vf),
                storage(3, true, vf),
                storage(4, true, vf),
                storage(5, true, vf),
                storage(6, true, vf),
            ],
        );
        let bucket_layout = bind_layout(device, "bucket", &[uniform(0, wgpu::ShaderStages::VERTEX, true)]);

        let cull_bg = bind_group(
            device,
            "cull",
            &cull_layout,
            &[
                s.camera,
                &s.instances,
                &s.meshes,
                &s.lods,
                &clusters,
                &work,
                &visible,
                s.control,
            ],
        );
        let args_bg = bind_group(device, "args", &args_layout, &[&args]);
        let geo_bg = bind_group(
            device,
            "geometry",
            &geo_layout,
            &[
                s.camera,
                &s.instances,
                &clusters,
                &cluster_vertices,
                &cluster_triangles,
                &positions,
                &visible,
            ],
        );
        let bucket_bg = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("bucket"),
            layout: &bucket_layout,
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                    buffer: &bucket,
                    offset: 0,
                    size: wgpu::BufferSize::new(16),
                }),
            }],
        });

        let cull_module = module(device, "cull", &[COMMON, SELECT, CULL]);
        let raster_module = module(device, "raster", &[COMMON, SHADE, RASTER]);
        let cull_only = pipeline_layout(device, "cull", &[Some(&cull_layout)]);
        let cull_args = pipeline_layout(device, "cull+args", &[Some(&cull_layout), Some(&args_layout)]);
        Self {
            caps,
            cull_instances: compute(device, &cull_module, "cull_instances", &cull_args),
            prepare: compute(device, &cull_module, "prepare_cluster_dispatch", &cull_args),
            cull_clusters: compute(device, &cull_module, "cull_clusters", &cull_only),
            write_draws: compute(device, &cull_module, "write_draws", &cull_args),
            geometry: geometry_pipeline(
                device,
                &raster_module,
                &pipeline_layout(device, "geometry", &[Some(&geo_layout), Some(&bucket_layout)]),
                ("vs_geometry", "fs_geometry"),
                &[],
            ),
            shade: shade_pipeline(
                device,
                &raster_module,
                &pipeline_layout(device, "shade", &[Some(&geo_layout), None, Some(s.tex_layout)]),
                "fs_shade",
                s.surface_format,
            ),
            args,
            cull_bg,
            args_bg,
            geo_bg,
            bucket_bg,
        }
    }
}

impl LoopedPath {
    fn new(s: &Shared, scene: &GpuScene) -> Self {
        let device = s.device;
        let st = wgpu::BufferUsages::STORAGE;
        let n = scene.instances.len() as u64;
        let lod_n = scene.lods.len() as u64;
        let vertices = s.init(
            "positions",
            bytemuck::cast_slice(&scene.positions),
            wgpu::BufferUsages::VERTEX,
        );
        let indices = s.init(
            "indices",
            bytemuck::cast_slice(&scene.indices),
            wgpu::BufferUsages::INDEX,
        );
        // index_count, first_index and base_vertex are static; instance_count and first_instance
        // are written by prefix_lods each frame.
        let draw_data: Vec<[u32; 5]> = scene
            .lod_ranges
            .iter()
            .map(|r| [r.index_count, 0, r.first_index, r.base_vertex as u32, 0])
            .collect();
        let draws = s.init(
            "lod draws",
            bytemuck::cast_slice(&draw_data),
            st | wgpu::BufferUsages::INDIRECT,
        );
        let lod_counts = s.empty("lod counts", lod_n * 4, st | wgpu::BufferUsages::COPY_DST);
        let slots = s.empty("instance slots", n * 8, st);
        let lod_list = s.empty("lod list", n * 4, st);

        let cs = wgpu::ShaderStages::COMPUTE;
        let vf = wgpu::ShaderStages::VERTEX_FRAGMENT;
        let cull_layout = bind_layout(
            device,
            "looped cull",
            &[
                uniform(0, cs, false),
                storage(1, true, cs),
                storage(2, true, cs),
                storage(3, true, cs),
                storage(4, false, cs),
                storage(5, false, cs),
                storage(6, false, cs),
            ],
        );
        let list_layout = bind_layout(device, "looped lists", &[storage(0, false, cs), storage(1, false, cs)]);
        let geo_layout = bind_layout(
            device,
            "looped geometry",
            &[uniform(0, vf, false), storage(1, true, vf), storage(2, true, vf)],
        );
        let cull_bg = bind_group(
            device,
            "looped cull",
            &cull_layout,
            &[
                s.camera,
                &s.instances,
                &s.meshes,
                &s.lods,
                &lod_counts,
                &slots,
                s.control,
            ],
        );
        let list_bg = bind_group(device, "looped lists", &list_layout, &[&draws, &lod_list]);
        let geo_bg = bind_group(
            device,
            "looped geometry",
            &geo_layout,
            &[s.camera, &s.instances, &lod_list],
        );

        let cull_module = module(device, "looped cull", &[COMMON, SELECT, LOOPED]);
        let raster_module = module(device, "looped raster", &[COMMON, SHADE, RASTER_LOOPED]);
        let cull_pl = pipeline_layout(device, "looped cull", &[Some(&cull_layout), Some(&list_layout)]);
        let vertex_layout = wgpu::VertexBufferLayout {
            array_stride: 16,
            step_mode: wgpu::VertexStepMode::Vertex,
            attributes: &wgpu::vertex_attr_array![0 => Float32x3],
        };
        Self {
            count: compute(device, &cull_module, "count_lods", &cull_pl),
            prefix: compute(device, &cull_module, "prefix_lods", &cull_pl),
            scatter: compute(device, &cull_module, "scatter_lods", &cull_pl),
            geometry: geometry_pipeline(
                device,
                &raster_module,
                &pipeline_layout(device, "looped geometry", &[Some(&geo_layout)]),
                ("vs_looped", "fs_looped"),
                &[Some(vertex_layout)],
            ),
            shade: shade_pipeline(
                device,
                &raster_module,
                &pipeline_layout(device, "looped shade", &[Some(&geo_layout), None, Some(s.tex_layout)]),
                "fs_shade_looped",
                s.surface_format,
            ),
            lod_counts,
            draws,
            vertices,
            indices,
            cull_bg,
            list_bg,
            geo_bg,
        }
    }
}

impl Renderer {
    pub fn new(
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        scene: &GpuScene,
        mode: DrawMode,
        surface_format: wgpu::TextureFormat,
        size: (u32, u32),
        settings: Settings,
    ) -> Self {
        let tex_layout = bind_layout(
            device,
            "visibility texture",
            &[wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Texture {
                    sample_type: wgpu::TextureSampleType::Uint,
                    view_dimension: wgpu::TextureViewDimension::D2,
                    multisampled: false,
                },
                count: None,
            }],
        );
        let camera = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("camera"),
            size: size_of::<CameraUniform>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let control = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("control"),
            size: CONTROL_SIZE,
            usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::COPY_SRC,
            mapped_at_creation: false,
        });
        let control_readback = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("control readback"),
            size: CONTROL_SIZE + ARGS_SIZE,
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        let st = wgpu::BufferUsages::STORAGE;
        let s = Shared {
            device,
            camera: &camera,
            control: &control,
            instances: init_buffer(device, "instances", bytemuck::cast_slice(&scene.instances), st),
            meshes: init_buffer(device, "meshes", bytemuck::cast_slice(&scene.meshes), st),
            lods: init_buffer(device, "lods", bytemuck::cast_slice(&scene.lods), st),
            tex_layout: &tex_layout,
            surface_format,
        };
        let path = match mode {
            DrawMode::Clusters => Path::Clusters(ClusterPath::new(&s, scene)),
            DrawMode::Looped => Path::Looped(LoopedPath::new(&s, scene)),
        };

        let (vis_view, depth_view) = targets(device, size.0, size.1);
        let tex_bg = Self::tex_bind_group(device, &tex_layout, &vis_view);
        let n = scene.instances.len() as u32;
        let groups = n.div_ceil(64);
        let gx = groups.clamp(1, 65535);
        let timer = device
            .features()
            .contains(wgpu::Features::TIMESTAMP_QUERY)
            .then(|| GpuTimer::new(device, queue));
        Self {
            camera,
            control,
            control_readback,
            counters_ready: Arc::new(AtomicBool::new(false)),
            counters_pending: false,
            tex_layout,
            tex_bg,
            vis_view,
            depth_view,
            path,
            instance_count: n,
            instance_groups: (gx, groups.div_ceil(gx)),
            lod_count: scene.lods.len() as u32,
            palette: scene.palette,
            timer,
            settings,
            size,
        }
    }

    /// Buffer sizing for the startup log.
    pub fn describe(&self) -> String {
        match &self.path {
            Path::Clusters(c) => format!(
                "clusters: work capacity {}, cluster capacity {:?}",
                c.caps.work, c.caps.bucket_cap
            ),
            Path::Looped(_) => format!("looped: {} LOD draws per frame", self.lod_count),
        }
    }

    fn tex_bind_group(
        device: &wgpu::Device,
        layout: &wgpu::BindGroupLayout,
        view: &wgpu::TextureView,
    ) -> wgpu::BindGroup {
        device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("visibility texture"),
            layout,
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: wgpu::BindingResource::TextureView(view),
            }],
        })
    }

    pub fn resize(&mut self, device: &wgpu::Device, size: (u32, u32)) {
        self.size = size;
        (self.vis_view, self.depth_view) = targets(device, size.0, size.1);
        self.tex_bg = Self::tex_bind_group(device, &self.tex_layout, &self.vis_view);
    }

    pub fn set_camera(&self, queue: &wgpu::Queue, eye: Vec3, target: Vec3, fov_y_deg: f32) {
        let (w, h) = (self.size.0.max(1) as f32, self.size.1.max(1) as f32);
        let fov = fov_y_deg.to_radians();
        let view = glam::camera::rh::view::look_at_mat4(eye, target, Vec3::Z);
        // directx convention: clip depth in [0, 1], as in WebGPU.
        let proj = glam::camera::rh::proj::directx::perspective_infinite_reverse(fov, w / h, NEAR);
        let vp = proj * view;
        let row = |i: usize| Vec4::new(vp.x_axis[i], vp.y_axis[i], vp.z_axis[i], vp.w_axis[i]);
        let (r0, r1, r2, r3) = (row(0), row(1), row(2), row(3));
        // Reverse-Z: clip z <= w is the near side, so the near plane is w - z >= 0.
        let mut planes = [
            r3 + r0,
            r3 - r0,
            r3 + r1,
            r3 - r1,
            r3 - r2,
            Vec4::new(0.0, 0.0, 0.0, 1.0),
        ];
        for p in &mut planes[..5] {
            *p /= p.truncate().length();
        }
        let light = Vec3::new(0.35, -0.5, 0.8).normalize();
        let (work, bucket_base, bucket_cap) = match &self.path {
            Path::Clusters(c) => (c.caps.work, c.caps.bucket_base, c.caps.bucket_cap),
            Path::Looped(_) => (0, [0; 4], [0; 4]),
        };
        let u = CameraUniform {
            view_proj: vp.to_cols_array_2d(),
            planes: planes.map(|p| p.to_array()),
            eye: [eye.x, eye.y, eye.z, h / (2.0 * (fov * 0.5).tan())],
            params: [w, h, self.settings.lod_tolerance_px, self.settings.min_size_px],
            counts: [self.instance_count, self.instance_groups.0, work, self.lod_count],
            bucket_base,
            bucket_cap,
            light: [light.x, light.y, light.z, 0.0],
            palette: self.palette,
        };
        queue.write_buffer(&self.camera, 0, bytemuck::bytes_of(&u));
    }

    /// Records the whole frame into `encoder`, shading into `target`.
    pub fn encode(&mut self, encoder: &mut wgpu::CommandEncoder, target: &wgpu::TextureView) {
        encoder.clear_buffer(&self.control, 0, Some(CONTROL_COUNTERS));
        if let Path::Looped(l) = &self.path {
            encoder.clear_buffer(&l.lod_counts, 0, None);
        }
        {
            let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
                label: Some("cull"),
                timestamp_writes: self.timer.as_ref().map(|t| t.compute_writes(0)),
            });
            let (gx, gy) = self.instance_groups;
            match &self.path {
                Path::Clusters(c) => {
                    pass.set_bind_group(0, &c.cull_bg, &[]);
                    pass.set_bind_group(1, &c.args_bg, &[]);
                    pass.set_pipeline(&c.cull_instances);
                    pass.dispatch_workgroups(gx, gy, 1);
                    pass.set_pipeline(&c.prepare);
                    pass.dispatch_workgroups(1, 1, 1);
                    // The args buffer is the indirect source here, so it must not be bound as storage.
                    pass.set_bind_group(1, None, &[]);
                    pass.set_pipeline(&c.cull_clusters);
                    pass.dispatch_workgroups_indirect(&c.args, 0);
                    pass.set_bind_group(1, &c.args_bg, &[]);
                    pass.set_pipeline(&c.write_draws);
                    pass.dispatch_workgroups(1, 1, 1);
                }
                Path::Looped(l) => {
                    pass.set_bind_group(0, &l.cull_bg, &[]);
                    pass.set_bind_group(1, &l.list_bg, &[]);
                    pass.set_pipeline(&l.count);
                    pass.dispatch_workgroups(gx, gy, 1);
                    pass.set_pipeline(&l.prefix);
                    pass.dispatch_workgroups(1, 1, 1);
                    pass.set_pipeline(&l.scatter);
                    pass.dispatch_workgroups(gx, gy, 1);
                }
            }
        }
        {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("geometry"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &self.vis_view,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                    view: &self.depth_view,
                    depth_ops: Some(wgpu::Operations {
                        load: wgpu::LoadOp::Clear(0.0),
                        store: wgpu::StoreOp::Discard,
                    }),
                    stencil_ops: None,
                }),
                timestamp_writes: self.timer.as_ref().map(|t| t.render_writes(1)),
                occlusion_query_set: None,
                multiview_mask: None,
            });
            match &self.path {
                Path::Clusters(c) => {
                    pass.set_pipeline(&c.geometry);
                    pass.set_bind_group(0, &c.geo_bg, &[]);
                    for k in 0..4u32 {
                        pass.set_bind_group(1, &c.bucket_bg, &[k * BUCKET_STRIDE as u32]);
                        pass.draw_indirect(&c.args, 16 + k as u64 * 16);
                    }
                }
                Path::Looped(l) => {
                    pass.set_pipeline(&l.geometry);
                    pass.set_bind_group(0, &l.geo_bg, &[]);
                    pass.set_vertex_buffer(0, l.vertices.slice(..));
                    pass.set_index_buffer(l.indices.slice(..), wgpu::IndexFormat::Uint32);
                    // One draw per LOD, including LODs with no visible instance: the CPU does not
                    // know the counts.
                    for k in 0..self.lod_count as u64 {
                        pass.draw_indexed_indirect(&l.draws, k * DRAW_INDEXED_SIZE);
                    }
                }
            }
        }
        {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("shade"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: target,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: None,
                timestamp_writes: self.timer.as_ref().map(|t| t.render_writes(2)),
                occlusion_query_set: None,
                multiview_mask: None,
            });
            let (shade, geo_bg) = match &self.path {
                Path::Clusters(c) => (&c.shade, &c.geo_bg),
                Path::Looped(l) => (&l.shade, &l.geo_bg),
            };
            pass.set_pipeline(shade);
            pass.set_bind_group(0, geo_bg, &[]);
            pass.set_bind_group(2, &self.tex_bg, &[]);
            pass.draw(0..3, 0..1);
        }
        if let Some(t) = &mut self.timer {
            t.resolve(encoder);
        }
    }

    /// Copies this frame's counters for `take_counters`. Call after `encode`; skipped while an
    /// earlier copy is still being read.
    pub fn copy_counters(&self, encoder: &mut wgpu::CommandEncoder) -> bool {
        if self.counters_pending {
            return false;
        }
        encoder.copy_buffer_to_buffer(&self.control, 0, &self.control_readback, 0, CONTROL_SIZE);
        if let Path::Clusters(c) = &self.path {
            encoder.copy_buffer_to_buffer(&c.args, 0, &self.control_readback, CONTROL_SIZE, ARGS_SIZE);
        }
        true
    }

    /// Starts mapping the counters copied by `copy_counters`. Call after submit.
    pub fn request_counters(&mut self) {
        self.counters_pending = true;
        let ready = self.counters_ready.clone();
        self.control_readback.map_async(wgpu::MapMode::Read, .., move |r| {
            if r.is_ok() {
                ready.store(true, Ordering::Release);
            }
        });
    }

    /// The requested counters once the map has completed; never blocks, so it also works in a
    /// browser. Callbacks run on `device.poll` natively and from the event loop on the web.
    pub fn take_counters(&mut self) -> Option<Counters> {
        if !self.counters_pending || !self.counters_ready.load(Ordering::Acquire) {
            return None;
        }
        let w: Vec<u32> = {
            let view = self.control_readback.get_mapped_range(..).expect("mapped counters");
            bytemuck::cast_slice(&view).to_vec()
        };
        self.control_readback.unmap();
        self.counters_ready.store(false, Ordering::Release);
        self.counters_pending = false;
        let mut c = Counters {
            visible_instances: w[5],
            lod_triangles: w[8],
            ..Default::default()
        };
        match &self.path {
            Path::Clusters(p) => {
                c.work_items = w[0].min(p.caps.work);
                c.clusters = [0, 1, 2, 3].map(|k| w[1 + k].min(p.caps.bucket_cap[k]));
                c.work_overflow = w[6];
                c.cluster_overflow = w[7];
            }
            Path::Looped(_) => c.nonempty_draws = w[9],
        }
        Some(c)
    }
}
