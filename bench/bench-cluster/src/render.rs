//! GPU-driven cluster renderer for the G1 prototype.
//!
//! Per frame: clear counters -> cull instances (frustum, small-part size, LOD) -> cull clusters
//! into four size-class lists -> one indirect draw per list into a visibility buffer -> one
//! full-screen shading pass. Only WebGPU core features are used, so the same path runs in a
//! browser.

use crate::prep::{CLASS_TRIS, GpuScene};
use crate::timer::GpuTimer;
use bytemuck::{Pod, Zeroable};
use glam::{Vec3, Vec4};
use wgpu::util::DeviceExt;

const COMMON: &str = include_str!("shaders/common.wgsl");
const CULL: &str = include_str!("shaders/cull.wgsl");
const RASTER: &str = include_str!("shaders/raster.wgsl");

const VIS_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rg32Uint;
const DEPTH_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Depth32Float;
/// Bytes of the control buffer cleared each frame (counters only).
const CONTROL_COUNTERS: u64 = 36;
const CONTROL_SIZE: u64 = 64;
const ARGS_SIZE: u64 = 16 + 4 * 16;
/// Dynamic uniform offset alignment for the per-class bucket uniform.
const BUCKET_STRIDE: u64 = 256;
const NEAR: f32 = 0.05;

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

pub struct Renderer {
    camera: wgpu::Buffer,
    control: wgpu::Buffer,
    args: wgpu::Buffer,
    control_readback: wgpu::Buffer,
    cull_bg: wgpu::BindGroup,
    args_bg: wgpu::BindGroup,
    geo_bg: wgpu::BindGroup,
    bucket_bg: wgpu::BindGroup,
    tex_layout: wgpu::BindGroupLayout,
    tex_bg: wgpu::BindGroup,
    vis_view: wgpu::TextureView,
    depth_view: wgpu::TextureView,
    cull_instances: wgpu::ComputePipeline,
    prepare: wgpu::ComputePipeline,
    cull_clusters: wgpu::ComputePipeline,
    write_draws: wgpu::ComputePipeline,
    geometry: wgpu::RenderPipeline,
    shade: wgpu::RenderPipeline,
    pub caps: Capacities,
    instance_count: u32,
    instance_groups: (u32, u32),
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

fn entries<'a>(buffers: &[&'a wgpu::Buffer]) -> Vec<wgpu::BindGroupEntry<'a>> {
    buffers
        .iter()
        .enumerate()
        .map(|(i, b)| wgpu::BindGroupEntry {
            binding: i as u32,
            resource: b.as_entire_binding(),
        })
        .collect()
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

impl Renderer {
    pub fn new(
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        scene: &GpuScene,
        surface_format: wgpu::TextureFormat,
        size: (u32, u32),
        settings: Settings,
    ) -> Self {
        let limits = device.limits();
        let caps = capacities(
            scene,
            limits.max_storage_buffer_binding_size.min(limits.max_buffer_size),
        );
        let init = |label: &str, data: &[u8], usage: wgpu::BufferUsages| {
            // Empty buffers are invalid; pad to one element.
            let contents = if data.is_empty() { &[0u8; 16][..] } else { data };
            device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some(label),
                contents,
                usage,
            })
        };
        let st = wgpu::BufferUsages::STORAGE;
        let instances = init("instances", bytemuck::cast_slice(&scene.instances), st);
        let meshes = init("meshes", bytemuck::cast_slice(&scene.meshes), st);
        let lods = init("lods", bytemuck::cast_slice(&scene.lods), st);
        let clusters = init("clusters", bytemuck::cast_slice(&scene.clusters), st);
        let cluster_vertices = init("cluster vertices", bytemuck::cast_slice(&scene.cluster_vertices), st);
        let cluster_triangles = init("cluster triangles", bytemuck::cast_slice(&scene.cluster_triangles), st);
        let positions = init("positions", bytemuck::cast_slice(&scene.positions), st);
        let empty = |label, size: u64, usage| {
            device.create_buffer(&wgpu::BufferDescriptor {
                label: Some(label),
                size,
                usage,
                mapped_at_creation: false,
            })
        };
        let work = empty("work list", caps.work as u64 * 8, st);
        let visible_len: u64 = caps.bucket_cap.iter().map(|&c| c as u64).sum();
        let visible = empty("visible clusters", visible_len * 8, st);
        let control = empty(
            "control",
            CONTROL_SIZE,
            st | wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::COPY_SRC,
        );
        let args = empty(
            "indirect args",
            ARGS_SIZE,
            st | wgpu::BufferUsages::INDIRECT | wgpu::BufferUsages::COPY_SRC,
        );
        let control_readback = empty(
            "control readback",
            CONTROL_SIZE + ARGS_SIZE,
            wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
        );
        let camera = empty(
            "camera",
            size_of::<CameraUniform>() as u64,
            wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
        );
        let mut bucket_data = vec![0u8; (BUCKET_STRIDE * 4) as usize];
        for (c, (base, tris)) in caps.bucket_base.iter().zip(CLASS_TRIS).enumerate() {
            let at = c * BUCKET_STRIDE as usize;
            bucket_data[at..at + 16].copy_from_slice(bytemuck::cast_slice(&[*base, tris, 0, 0]));
        }
        let bucket = init("buckets", &bucket_data, wgpu::BufferUsages::UNIFORM);

        let cs = wgpu::ShaderStages::COMPUTE;
        let vf = wgpu::ShaderStages::VERTEX_FRAGMENT;
        let cull_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("cull"),
            entries: &[
                uniform(0, cs, false),
                storage(1, true, cs),
                storage(2, true, cs),
                storage(3, true, cs),
                storage(4, true, cs),
                storage(5, false, cs),
                storage(6, false, cs),
                storage(7, false, cs),
            ],
        });
        let args_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("args"),
            entries: &[storage(0, false, cs)],
        });
        let geo_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("geometry"),
            entries: &[
                uniform(0, vf, false),
                storage(1, true, vf),
                storage(2, true, vf),
                storage(3, true, vf),
                storage(4, true, vf),
                storage(5, true, vf),
                storage(6, true, vf),
            ],
        });
        let bucket_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("bucket"),
            entries: &[uniform(0, wgpu::ShaderStages::VERTEX, true)],
        });
        let tex_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("visibility texture"),
            entries: &[wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Texture {
                    sample_type: wgpu::TextureSampleType::Uint,
                    view_dimension: wgpu::TextureViewDimension::D2,
                    multisampled: false,
                },
                count: None,
            }],
        });

        let cull_bg = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("cull"),
            layout: &cull_layout,
            entries: &entries(&[
                &camera, &instances, &meshes, &lods, &clusters, &work, &visible, &control,
            ]),
        });
        let args_bg = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("args"),
            layout: &args_layout,
            entries: &entries(&[&args]),
        });
        let geo_bg = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("geometry"),
            layout: &geo_layout,
            entries: &entries(&[
                &camera,
                &instances,
                &clusters,
                &cluster_vertices,
                &cluster_triangles,
                &positions,
                &visible,
            ]),
        });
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

        let cull_module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("cull"),
            source: wgpu::ShaderSource::Wgsl(format!("{COMMON}\n{CULL}").into()),
        });
        let raster_module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("raster"),
            source: wgpu::ShaderSource::Wgsl(format!("{COMMON}\n{RASTER}").into()),
        });
        let layout = |label, groups: &[Option<&wgpu::BindGroupLayout>]| {
            device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some(label),
                bind_group_layouts: groups,
                immediate_size: 0,
            })
        };
        let cull_only = layout("cull", &[Some(&cull_layout)]);
        let cull_args = layout("cull+args", &[Some(&cull_layout), Some(&args_layout)]);
        let compute = |entry: &str, layout: &wgpu::PipelineLayout| {
            device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                label: Some(entry),
                layout: Some(layout),
                module: &cull_module,
                entry_point: Some(entry),
                compilation_options: Default::default(),
                cache: None,
            })
        };
        let cull_instances = compute("cull_instances", &cull_args);
        let prepare = compute("prepare_cluster_dispatch", &cull_args);
        let cull_clusters = compute("cull_clusters", &cull_only);
        let write_draws = compute("write_draws", &cull_args);

        let geometry = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("geometry"),
            layout: Some(&layout("geometry", &[Some(&geo_layout), Some(&bucket_layout)])),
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
        let shade = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("shade"),
            layout: Some(&layout("shade", &[Some(&geo_layout), None, Some(&tex_layout)])),
            vertex: wgpu::VertexState {
                module: &raster_module,
                entry_point: Some("vs_fullscreen"),
                compilation_options: Default::default(),
                buffers: &[],
            },
            fragment: Some(wgpu::FragmentState {
                module: &raster_module,
                entry_point: Some("fs_shade"),
                compilation_options: Default::default(),
                targets: &[Some(surface_format.into())],
            }),
            primitive: Default::default(),
            depth_stencil: None,
            multisample: Default::default(),
            multiview_mask: None,
            cache: None,
        });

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
            args,
            control_readback,
            cull_bg,
            args_bg,
            geo_bg,
            bucket_bg,
            tex_layout,
            tex_bg,
            vis_view,
            depth_view,
            cull_instances,
            prepare,
            cull_clusters,
            write_draws,
            geometry,
            shade,
            caps,
            instance_count: n,
            instance_groups: (gx, groups.div_ceil(gx)),
            palette: scene.palette,
            timer,
            settings,
            size,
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
        let u = CameraUniform {
            view_proj: vp.to_cols_array_2d(),
            planes: planes.map(|p| p.to_array()),
            eye: [eye.x, eye.y, eye.z, h / (2.0 * (fov * 0.5).tan())],
            params: [w, h, self.settings.lod_tolerance_px, self.settings.min_size_px],
            counts: [self.instance_count, self.instance_groups.0, self.caps.work, 0],
            bucket_base: self.caps.bucket_base,
            bucket_cap: self.caps.bucket_cap,
            light: [light.x, light.y, light.z, 0.0],
            palette: self.palette,
        };
        queue.write_buffer(&self.camera, 0, bytemuck::bytes_of(&u));
    }

    /// Records the whole frame into `encoder`, shading into `target`.
    pub fn encode(&mut self, encoder: &mut wgpu::CommandEncoder, target: &wgpu::TextureView) {
        encoder.clear_buffer(&self.control, 0, Some(CONTROL_COUNTERS));
        {
            let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
                label: Some("cull"),
                timestamp_writes: self.timer.as_ref().map(|t| t.compute_writes(0)),
            });
            pass.set_bind_group(0, &self.cull_bg, &[]);
            pass.set_bind_group(1, &self.args_bg, &[]);
            pass.set_pipeline(&self.cull_instances);
            pass.dispatch_workgroups(self.instance_groups.0, self.instance_groups.1, 1);
            pass.set_pipeline(&self.prepare);
            pass.dispatch_workgroups(1, 1, 1);
            // The args buffer is the indirect source here, so it must not be bound as storage.
            pass.set_bind_group(1, None, &[]);
            pass.set_pipeline(&self.cull_clusters);
            pass.dispatch_workgroups_indirect(&self.args, 0);
            pass.set_bind_group(1, &self.args_bg, &[]);
            pass.set_pipeline(&self.write_draws);
            pass.dispatch_workgroups(1, 1, 1);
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
            pass.set_pipeline(&self.geometry);
            pass.set_bind_group(0, &self.geo_bg, &[]);
            for c in 0..4u32 {
                pass.set_bind_group(1, &self.bucket_bg, &[c * BUCKET_STRIDE as u32]);
                pass.draw_indirect(&self.args, 16 + c as u64 * 16);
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
            pass.set_pipeline(&self.shade);
            pass.set_bind_group(0, &self.geo_bg, &[]);
            pass.set_bind_group(2, &self.tex_bg, &[]);
            pass.draw(0..3, 0..1);
        }
        if let Some(t) = &mut self.timer {
            t.resolve(encoder);
        }
    }

    /// Copies this frame's counters for `read_counters`. Call after `encode`.
    pub fn copy_counters(&self, encoder: &mut wgpu::CommandEncoder) {
        encoder.copy_buffer_to_buffer(&self.control, 0, &self.control_readback, 0, CONTROL_SIZE);
        encoder.copy_buffer_to_buffer(&self.args, 0, &self.control_readback, CONTROL_SIZE, ARGS_SIZE);
    }

    /// Blocks until the counters copied by `copy_counters` are readable (native only).
    pub fn read_counters(&self, device: &wgpu::Device) -> Counters {
        self.control_readback.map_async(wgpu::MapMode::Read, .., |_| {});
        device.poll(wgpu::PollType::wait_indefinitely()).expect("device poll");
        let w: Vec<u32> = {
            let view = self.control_readback.get_mapped_range(..).expect("mapped counters");
            bytemuck::cast_slice(&view).to_vec()
        };
        self.control_readback.unmap();
        Counters {
            work_items: w[0].min(self.caps.work),
            clusters: [0, 1, 2, 3].map(|c| w[1 + c].min(self.caps.bucket_cap[c])),
            visible_instances: w[5],
            work_overflow: w[6],
            cluster_overflow: w[7],
            lod_triangles: w[8],
        }
    }
}
