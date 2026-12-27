//! Trained Gaussian splats: projected and sorted on the GPU when the camera or the splats change,
//! blended back to front, then put over the scene (record D9 in `docs/design.md`).

use crate::gpu::{
    bind_group_entries, compute_with_layout, empty_buffer, init_buffer, layout, pipeline_layout, storage, target,
    texture, uniform,
};
use crate::sort::{RadixSort, SortBuffers};
use bytemuck::{Pod, Zeroable};
use glam::{Mat3, Vec3, Vec4};
use std::sync::atomic::{AtomicBool, Ordering};
use wgpu::BufferUsages as U;

const COLOR_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba16Float;
const SPLAT_DEPTH_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::R16Float;
/// Room for splats in a chunk.
pub const SPLAT_CHUNK: usize = 4096;
const SPLAT_BYTES: usize = 32;
/// Most splats drawn per frame: their projected form fills the 128 MiB that a WebGPU storage
/// binding holds by default.
pub const MAX_DRAWN_SPLATS: usize = (128 << 20) / SPLAT_BYTES;
/// Most chunks over all placements, so that every splat has its own 32-bit number.
const MAX_CHUNKS: usize = u32::MAX as usize / SPLAT_CHUNK;
/// Splats per instance of the draw; `BATCH` in splat.wgsl.
const BATCH: u32 = 1024;
/// Size of the pick's answer.
const NAMED_BYTES: u64 = 16;
/// Splats that the pick compares under a pixel; `PLACES` in splat.wgsl.
const PICK_LAYERS: u64 = 4096;
/// Most bytes of view-dependent color per splat.
const MAX_SH_BYTES: usize = 48;
/// Chunks per buffer, so that the largest color data fits a binding too.
const PART_CHUNKS: usize = (128 << 20) / MAX_SH_BYTES / SPLAT_CHUNK;
/// Workgroups of `project` per chunk.
const CHUNK_GROUPS: u32 = SPLAT_CHUNK as u32 / 64;

/// Splats on the GPU, in chunks that can be rewritten one by one. Several placements can draw the
/// same buffers.
#[derive(Clone, Debug)]
pub struct SplatBuffers {
    parts: Vec<PartBuffers>,
    degree: u32,
    antialiased: bool,
    linear: bool,
}

#[derive(Clone, Debug)]
struct PartBuffers {
    splats: wgpu::Buffer,
    sh: wgpu::Buffer,
    chunks: Vec<Chunk>,
}

#[derive(Clone, Copy, Debug, Default)]
struct Chunk {
    min: Vec3,
    max: Vec3,
    count: u32,
}

fn sh_words(degree: u32) -> usize {
    [0, 3, 6, 12][degree as usize]
}

impl SplatBuffers {
    /// Empty buffers with room for `chunks` chunks. `degree` is that of the spherical harmonics, 0
    /// to 3. `antialiased` and `linear` say how the splats were trained, as in dt-io's `Splats`.
    pub fn new(device: &wgpu::Device, chunks: usize, degree: u32, antialiased: bool, linear: bool) -> Self {
        assert!(degree <= 3, "spherical harmonics of degree {degree}");
        let parts = (0..chunks.div_ceil(PART_CHUNKS))
            .map(|p| {
                let n = (chunks - p * PART_CHUNKS).min(PART_CHUNKS);
                let make = |label, bytes| {
                    empty_buffer(
                        device,
                        label,
                        (n * SPLAT_CHUNK * bytes) as u64,
                        U::STORAGE | U::COPY_DST,
                    )
                };
                PartBuffers {
                    splats: make("splats", SPLAT_BYTES),
                    sh: make("splat harmonics", sh_words(degree) * 4),
                    chunks: vec![Chunk::default(); n],
                }
            })
            .collect();
        Self {
            parts,
            degree,
            antialiased,
            linear,
        }
    }

    /// Replaces chunk `index` with up to `SPLAT_CHUNK` splats (the 32-byte records of dt-io's
    /// `PackedSplat`), the most visible first, and their coefficients. `min` and `max` bound them.
    /// Placements see the change after the next `Renderer::set_splats`.
    pub fn write_chunk(
        &mut self,
        queue: &wgpu::Queue,
        index: usize,
        splats: &[[u32; 8]],
        sh: &[u32],
        (min, max): (Vec3, Vec3),
    ) {
        let words = sh_words(self.degree);
        assert!(splats.len() <= SPLAT_CHUNK, "{} splats in a chunk", splats.len());
        assert_eq!(sh.len(), splats.len() * words, "coefficients per splat");
        let part = &mut self.parts[index / PART_CHUNKS];
        let k = index % PART_CHUNKS;
        let at = |bytes: usize| (k * SPLAT_CHUNK * bytes) as u64;
        queue.write_buffer(&part.splats, at(SPLAT_BYTES), bytemuck::cast_slice(splats));
        queue.write_buffer(&part.sh, at(words * 4), bytemuck::cast_slice(sh));
        part.chunks[k] = Chunk {
            min,
            max,
            count: splats.len() as u32,
        };
    }

    /// Chunks there is room for.
    pub fn chunk_count(&self) -> usize {
        self.parts.iter().map(|p| p.chunks.len()).sum()
    }

    /// Splats in chunk `index`.
    pub fn count(&self, index: usize) -> usize {
        self.parts[index / PART_CHUNKS].chunks[index % PART_CHUNKS].count as usize
    }

    pub fn splat_count(&self) -> usize {
        let chunks = self.parts.iter().flat_map(|p| &p.chunks);
        chunks.map(|c| c.count as usize).sum()
    }
}

/// One placement of splats in the scene.
#[derive(Clone, Copy, Debug)]
pub struct SplatDraw<'a> {
    pub buffers: &'a SplatBuffers,
    /// Splats to world: rotation, uniform scale, translation.
    pub rotation: Mat3,
    pub scale: f32,
    pub translation: Vec3,
}

/// Splats in the last prepared frame.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SplatStats {
    pub splats: usize,
    /// Splats projected and sorted.
    pub drawn_splats: usize,
    pub chunks: usize,
    pub drawn_chunks: usize,
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct Params {
    rows: [[f32; 4]; 3],
    eye: [f32; 4],
    info: [u32; 4],
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct ViewUniform {
    size: [f32; 2],
    near: f32,
    count: u32,
    focal: f32,
    pad: [f32; 3],
}

struct Part {
    params: wgpu::Buffer,
    items: wgpu::Buffer,
    bg: wgpu::BindGroup,
    chunks: Vec<Chunk>,
    rotation: Mat3,
    scale: f32,
    translation: Vec3,
    /// Degree, words per splat, flags, number of the first splat.
    info: [u32; 4],
    /// Chunks to project this frame.
    visible: u32,
    /// Placement this part belongs to, and the index of its first splat there.
    draw: usize,
    first: u32,
}

/// Buffers sized for the splats of all placements, or for `MAX_DRAWN_SPLATS`.
struct Shared {
    projected: wgpu::Buffer,
    args: wgpu::Buffer,
    sort: SortBuffers,
    draw_bg: wgpu::BindGroup,
    capacity: usize,
}

struct Targets {
    color: wgpu::TextureView,
    depth: wgpu::TextureView,
    scene: wgpu::Texture,
    composite_bg: wgpu::BindGroup,
    pick_bg: wgpu::BindGroup,
}

pub(crate) struct SplatPass {
    project_layout: wgpu::BindGroupLayout,
    draw_layout: wgpu::BindGroupLayout,
    composite_layout: wgpu::BindGroupLayout,
    pick_layout: wgpu::BindGroupLayout,
    project: wgpu::ComputePipeline,
    count_batches: wgpu::ComputePipeline,
    draw: wgpu::RenderPipeline,
    composite: wgpu::RenderPipeline,
    write_depth: wgpu::RenderPipeline,
    find: wgpu::ComputePipeline,
    weigh: wgpu::ComputePipeline,
    name: wgpu::ComputePipeline,
    sort: RadixSort,
    view: wgpu::Buffer,
    /// Indices of the two triangles of each splat in a batch.
    quads: wgpu::Buffer,
    /// Splats under the picked pixel, and which of them the pick names.
    under: wgpu::Buffer,
    named: wgpu::Buffer,
    parts: Vec<Part>,
    shared: Option<Shared>,
    targets: Option<Targets>,
    /// Places in use in the projected list.
    count: u32,
    stats: SplatStats,
    /// View that the projected list is for; None after the placements changed.
    seen_from: Option<Eye>,
    /// Whether that list is made. The draw reads it again in every frame until the view changes.
    projected: AtomicBool,
}

/// What the projected list depends on besides the placements. The planes follow from it.
#[derive(Clone, Copy, PartialEq)]
struct Eye {
    at: Vec3,
    axes: [Vec3; 3],
    focal: f32,
    near: f32,
    size: (u32, u32),
    budget: usize,
}

pub(crate) struct Modules<'a> {
    pub project: &'a wgpu::ShaderModule,
    pub draw: &'a wgpu::ShaderModule,
    pub composite: &'a wgpu::ShaderModule,
    pub pick: &'a wgpu::ShaderModule,
}

pub(crate) struct View<'a> {
    pub planes: &'a [Vec4; 6],
    pub eye: Vec3,
    /// Unit vectors to the right, up and forward in the image.
    pub axes: [Vec3; 3],
    /// Pixels per meter at 1 m.
    pub focal: f32,
    pub near: f32,
    pub size: (u32, u32),
    pub budget: usize,
}

/// True when the box reaches into the space inside all planes. `m` and `t` take it to the world.
fn in_view(c: &Chunk, planes: &[Vec4; 6], m: Mat3, t: Vec3) -> bool {
    let (center, half) = ((c.min + c.max) * 0.5, (c.max - c.min) * 0.5);
    let center = m * center + t;
    planes.iter().all(|p| {
        let n = p.truncate();
        let reach = (m.transpose() * n).abs().dot(half);
        n.dot(center) + p.w >= -reach
    })
}

impl SplatPass {
    pub fn new(
        device: &wgpu::Device,
        modules: &Modules,
        lighting_size: u64,
        depth_format: wgpu::TextureFormat,
        hdr_format: wgpu::TextureFormat,
    ) -> Self {
        use wgpu::{ShaderStages as S, TextureSampleType as T, TextureViewDimension as D};
        const VIEW: u64 = size_of::<ViewUniform>() as u64;
        let float = |b, s| texture(b, s, T::Float { filterable: false }, D::D2);
        let project_layout = layout(
            device,
            "splat project",
            &[
                uniform(0, S::COMPUTE, false, VIEW),
                uniform(1, S::COMPUTE, false, size_of::<Params>() as u64),
                storage(2, true, S::COMPUTE),
                storage(3, true, S::COMPUTE),
                storage(4, true, S::COMPUTE),
                storage(5, false, S::COMPUTE),
                storage(6, false, S::COMPUTE),
                storage(7, false, S::COMPUTE),
            ],
        );
        let draw_layout = layout(
            device,
            "splat draw",
            &[
                uniform(0, S::VERTEX, false, VIEW),
                storage(1, true, S::VERTEX),
                storage(2, true, S::VERTEX),
            ],
        );
        let composite_layout = layout(
            device,
            "splat composite",
            &[
                uniform(0, S::FRAGMENT, false, lighting_size),
                uniform(1, S::FRAGMENT, false, VIEW),
                float(2, S::FRAGMENT),
                float(3, S::FRAGMENT),
                float(4, S::FRAGMENT),
            ],
        );
        let pick_layout = layout(
            device,
            "splat pick",
            &[
                uniform(0, S::COMPUTE, false, VIEW),
                uniform(1, S::COMPUTE, false, 16),
                storage(2, true, S::COMPUTE),
                storage(3, false, S::COMPUTE),
                storage(4, false, S::COMPUTE),
                float(5, S::COMPUTE),
                float(6, S::COMPUTE),
                texture(
                    7,
                    S::COMPUTE,
                    wgpu::TextureSampleType::Depth,
                    wgpu::TextureViewDimension::D2,
                ),
            ],
        );
        let depth_state = |write| wgpu::DepthStencilState {
            format: depth_format,
            depth_write_enabled: Some(write),
            // Reverse-Z.
            depth_compare: Some(wgpu::CompareFunction::GreaterEqual),
            stencil: Default::default(),
            bias: Default::default(),
        };
        let over = wgpu::ColorTargetState {
            format: COLOR_FORMAT,
            blend: Some(wgpu::BlendState::PREMULTIPLIED_ALPHA_BLENDING),
            write_mask: wgpu::ColorWrites::ALL,
        };
        let raster =
            |module, layout: &wgpu::BindGroupLayout, vs, fs, targets: &[Option<wgpu::ColorTargetState>], depth| {
                device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                    label: Some(fs),
                    layout: Some(&pipeline_layout(device, fs, &[Some(layout)])),
                    vertex: wgpu::VertexState {
                        module,
                        entry_point: Some(vs),
                        compilation_options: Default::default(),
                        buffers: &[],
                    },
                    fragment: Some(wgpu::FragmentState {
                        module,
                        entry_point: Some(fs),
                        compilation_options: Default::default(),
                        targets,
                    }),
                    primitive: Default::default(),
                    depth_stencil: depth,
                    multisample: Default::default(),
                    multiview_mask: None,
                    cache: None,
                })
            };
        let depth_over = wgpu::ColorTargetState {
            format: SPLAT_DEPTH_FORMAT,
            ..over.clone()
        };
        let draw = raster(
            modules.draw,
            &draw_layout,
            "vs_splat",
            "fs_splat",
            &[Some(over), Some(depth_over)],
            Some(depth_state(false)),
        );
        let composite = raster(
            modules.composite,
            &composite_layout,
            "vs_fullscreen",
            "fs_composite",
            &[Some(hdr_format.into())],
            None,
        );
        let write_depth = raster(
            modules.composite,
            &composite_layout,
            "vs_fullscreen",
            "fs_depth",
            &[],
            Some(depth_state(true)),
        );
        let compute = |module, entry, l: &wgpu::BindGroupLayout| {
            compute_with_layout(device, module, entry, &pipeline_layout(device, entry, &[Some(l)]))
        };
        let quads: Vec<u16> = (0..BATCH as u16)
            .flat_map(|q| [0, 1, 2, 2, 1, 3].map(|corner| q * 4 + corner))
            .collect();
        Self {
            project: compute(modules.project, "project", &project_layout),
            count_batches: compute(modules.project, "count_batches", &project_layout),
            quads: init_buffer(device, "splat quads", bytemuck::cast_slice(&quads), U::INDEX),
            find: compute(modules.pick, "find_splats", &pick_layout),
            weigh: compute(modules.pick, "weigh_splats", &pick_layout),
            name: compute(modules.pick, "name_splat", &pick_layout),
            sort: RadixSort::new(device),
            view: empty_buffer(device, "splat view", VIEW, U::UNIFORM | U::COPY_DST),
            under: empty_buffer(device, "splat pick", 16 + PICK_LAYERS * 16, U::STORAGE),
            named: empty_buffer(device, "picked splat", NAMED_BYTES, U::STORAGE | U::COPY_SRC),
            project_layout,
            draw_layout,
            composite_layout,
            pick_layout,
            draw,
            composite,
            write_depth,
            parts: Vec::new(),
            shared: None,
            targets: None,
            count: 0,
            stats: SplatStats::default(),
            seen_from: None,
            projected: AtomicBool::new(false),
        }
    }

    pub fn is_empty(&self) -> bool {
        self.parts.is_empty()
    }

    pub fn stats(&self) -> SplatStats {
        self.stats
    }

    /// Allocates the size-dependent targets while there are splats and frees them otherwise.
    /// `pick_at` holds the picked pixel, `scene_depth` is the target of `encode`.
    pub fn rebuild_targets(
        &mut self,
        device: &wgpu::Device,
        lighting: &wgpu::Buffer,
        pick_at: &wgpu::Buffer,
        scene_depth: &wgpu::TextureView,
        hdr_format: wgpu::TextureFormat,
        size: (u32, u32),
    ) {
        use wgpu::{BindingResource::TextureView, TextureUsages as T};
        self.targets = self.shared.as_ref().map(|shared| {
            let make = |label, format, usage| target(device, label, size, 1, format, usage | T::TEXTURE_BINDING);
            let view = |t: &wgpu::Texture| t.create_view(&Default::default());
            let color = view(&make("splat color", COLOR_FORMAT, T::RENDER_ATTACHMENT));
            let depth = view(&make("splat depth", SPLAT_DEPTH_FORMAT, T::RENDER_ATTACHMENT));
            let scene = make("scene behind splats", hdr_format, T::COPY_DST);
            let composite_bg = bind_group_entries(
                device,
                &self.composite_layout,
                &[
                    lighting.as_entire_binding(),
                    self.view.as_entire_binding(),
                    TextureView(&color),
                    TextureView(&depth),
                    TextureView(&view(&scene)),
                ],
            );
            let pick_bg = bind_group_entries(
                device,
                &self.pick_layout,
                &[
                    self.view.as_entire_binding(),
                    pick_at.as_entire_binding(),
                    shared.projected.as_entire_binding(),
                    self.under.as_entire_binding(),
                    self.named.as_entire_binding(),
                    TextureView(&color),
                    TextureView(&depth),
                    TextureView(scene_depth),
                ],
            );
            Targets {
                color,
                depth,
                scene,
                composite_bg,
                pick_bg,
            }
        });
    }

    /// Replaces the placements. Call `rebuild_targets` when this returns true.
    pub fn set(&mut self, device: &wgpu::Device, draws: &[SplatDraw]) -> bool {
        let draws = &draws[..numbered(
            draws
                .iter()
                .map(|d| d.buffers.parts.iter().map(|p| p.chunks.len()).sum()),
        )];
        self.parts.clear();
        self.seen_from = None;
        self.count = 0;
        self.stats = SplatStats::default();
        let chunks: usize = draws
            .iter()
            .flat_map(|d| &d.buffers.parts)
            .map(|p| p.chunks.len())
            .sum();
        let need = (chunks * SPLAT_CHUNK).min(MAX_DRAWN_SPLATS);
        let have = self.shared.as_ref().map_or(0, |s| s.capacity);
        // Kept while they fit and are not four times too large, so that a layer that grows and
        // shrinks does not allocate every time.
        let resized = need > have || need < have / 4;
        if resized {
            self.shared = (need > 0).then(|| {
                let capacity = need.next_power_of_two().min(MAX_DRAWN_SPLATS);
                let projected = empty_buffer(device, "projected splats", (capacity * SPLAT_BYTES) as u64, U::STORAGE);
                let args = empty_buffer(device, "splat draw", 24, U::STORAGE | U::INDIRECT | U::COPY_DST);
                let sort = self.sort.buffers(device, capacity as u32);
                let draw_bg = bind_group_entries(
                    device,
                    &self.draw_layout,
                    &[
                        self.view.as_entire_binding(),
                        projected.as_entire_binding(),
                        sort.order.as_entire_binding(),
                    ],
                );
                Shared {
                    projected,
                    args,
                    sort,
                    draw_bg,
                    capacity,
                }
            });
        }
        let Some(shared) = &self.shared else { return resized };
        // Numbers start at 1; 0 is no splat. A chunk takes up all its places, filled or not.
        let mut number = 1u32;
        for (draw, d) in draws.iter().enumerate() {
            let mut first = 0u32;
            for b in &d.buffers.parts {
                let params = empty_buffer(
                    device,
                    "splat params",
                    size_of::<Params>() as u64,
                    U::UNIFORM | U::COPY_DST,
                );
                let items = empty_buffer(
                    device,
                    "splat chunks",
                    b.chunks.len() as u64 * 16,
                    U::STORAGE | U::COPY_DST,
                );
                let bg = bind_group_entries(
                    device,
                    &self.project_layout,
                    &[
                        self.view.as_entire_binding(),
                        params.as_entire_binding(),
                        b.splats.as_entire_binding(),
                        b.sh.as_entire_binding(),
                        items.as_entire_binding(),
                        shared.projected.as_entire_binding(),
                        shared.sort.keys.as_entire_binding(),
                        shared.args.as_entire_binding(),
                    ],
                );
                let places = (b.chunks.len() * SPLAT_CHUNK) as u32;
                let flags = d.buffers.antialiased as u32 | (d.buffers.linear as u32) << 1;
                self.parts.push(Part {
                    params,
                    items,
                    bg,
                    chunks: b.chunks.clone(),
                    rotation: d.rotation,
                    scale: d.scale,
                    translation: d.translation,
                    info: [d.buffers.degree, sh_words(d.buffers.degree) as u32, flags, number],
                    visible: 0,
                    draw,
                    first,
                });
                first += places;
                number += places;
            }
        }
        resized
    }

    /// Chooses this frame's chunks and how many splats of each to draw.
    pub fn prepare(&mut self, queue: &wgpu::Queue, view: &View) {
        let Some(shared) = &mut self.shared else { return };
        let eye = Eye {
            at: view.eye,
            axes: view.axes,
            focal: view.focal,
            near: view.near,
            size: view.size,
            budget: view.budget,
        };
        if self.seen_from.replace(eye) == Some(eye) {
            return;
        }
        *self.projected.get_mut() = false;
        let seen: Vec<Vec<(usize, u32)>> = self
            .parts
            .iter()
            .map(|p| {
                let m = p.rotation * p.scale;
                let chunks = p.chunks.iter().enumerate();
                chunks
                    .filter(|(_, c)| c.count > 0 && in_view(c, view.planes, m, p.translation))
                    .map(|(i, c)| (i, c.count))
                    .collect()
            })
            .collect();
        let total: usize = seen.iter().flatten().map(|(_, n)| *n as usize).sum();
        let budget = view.budget.min(shared.capacity);
        // Past the budget every chunk leaves out the same share, its least visible splats.
        let share = (budget as f64 / total.max(1) as f64).min(1.0);
        let mut at = 0u32;
        for (part, seen) in self.parts.iter_mut().zip(&seen) {
            let items: Vec<[u32; 4]> = seen
                .iter()
                .map(|(i, n)| {
                    let n = (*n as f64 * share) as u32;
                    at += n;
                    [(i * SPLAT_CHUNK) as u32, n, at - n, 0]
                })
                .collect();
            queue.write_buffer(&part.items, 0, bytemuck::cast_slice(&items));
            part.visible = items.len() as u32;
            let m = part.rotation * part.scale;
            let offset = part.translation - view.eye;
            let eye = part.rotation.transpose() * -offset / part.scale;
            let params = Params {
                rows: view.axes.map(|a| (m.transpose() * a).extend(a.dot(offset)).to_array()),
                eye: eye.extend(view.focal).to_array(),
                info: part.info,
            };
            queue.write_buffer(&part.params, 0, bytemuck::bytes_of(&params));
        }
        self.count = at;
        self.stats = SplatStats {
            splats: self
                .parts
                .iter()
                .flat_map(|p| &p.chunks)
                .map(|c| c.count as usize)
                .sum(),
            drawn_splats: at as usize,
            chunks: self.parts.iter().map(|p| p.chunks.len()).sum(),
            drawn_chunks: seen.iter().map(Vec::len).sum(),
        };
        let uniform = ViewUniform {
            size: [view.size.0 as f32, view.size.1 as f32],
            near: view.near,
            count: at,
            focal: view.focal,
            pad: [0.0; 3],
        };
        queue.write_buffer(&self.view, 0, bytemuck::bytes_of(&uniform));
        queue.write_buffer(&shared.args, 0, bytemuck::cast_slice(&[6 * BATCH, 0, 0, 0, 0, 0]));
        shared.sort.prepare(queue, at);
    }

    /// Draws the splats over `hdr`, hidden by what `depth` holds, and adds their depth to it. With
    /// `picking` it also looks up the splats under the picked pixel, for `encode_pick`.
    pub fn encode(
        &self,
        encoder: &mut wgpu::CommandEncoder,
        depth: &wgpu::TextureView,
        hdr: &wgpu::TextureView,
        picking: bool,
    ) {
        let (Some(t), Some(shared)) = (&self.targets, &self.shared) else {
            return;
        };
        if self.count == 0 {
            return;
        }
        if !self.projected.swap(true, Ordering::Relaxed) {
            let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
                label: Some("splat project and sort"),
                timestamp_writes: None,
            });
            pass.set_pipeline(&self.project);
            for part in self.parts.iter().filter(|p| p.visible > 0) {
                pass.set_bind_group(0, &part.bg, &[]);
                pass.dispatch_workgroups(CHUNK_GROUPS, part.visible, 1);
            }
            // With the arguments that every part has bound.
            pass.set_pipeline(&self.count_batches);
            pass.dispatch_workgroups(1, 1, 1);
            self.sort.encode(&mut pass, &shared.sort);
        }
        let color_target = |view, load| {
            Some(wgpu::RenderPassColorAttachment {
                view,
                depth_slice: None,
                resolve_target: None,
                ops: wgpu::Operations {
                    load,
                    store: wgpu::StoreOp::Store,
                },
            })
        };
        let depth_target = || wgpu::RenderPassDepthStencilAttachment {
            view: depth,
            depth_ops: Some(wgpu::Operations {
                load: wgpu::LoadOp::Load,
                store: wgpu::StoreOp::Store,
            }),
            stencil_ops: None,
        };
        let clear = wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT);
        {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("splats"),
                color_attachments: &[color_target(&t.color, clear), color_target(&t.depth, clear)],
                depth_stencil_attachment: Some(depth_target()),
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            pass.set_pipeline(&self.draw);
            pass.set_bind_group(0, &shared.draw_bg, &[]);
            pass.set_index_buffer(self.quads.slice(..), wgpu::IndexFormat::Uint16);
            pass.draw_indexed_indirect(&shared.args, 0);
        }
        encoder.copy_texture_to_texture(hdr.texture().as_image_copy(), t.scene.as_image_copy(), t.scene.size());
        {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("splat composite"),
                color_attachments: &[color_target(hdr, wgpu::LoadOp::Load)],
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            pass.set_pipeline(&self.composite);
            pass.set_bind_group(0, &t.composite_bg, &[]);
            pass.draw(0..3, 0..1);
        }
        // Before the splats write their depth: which of them the scene hides shows only now.
        if picking {
            let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
                label: Some("splat pick"),
                timestamp_writes: None,
            });
            pass.set_bind_group(0, &t.pick_bg, &[]);
            pass.set_pipeline(&self.find);
            pass.dispatch_workgroups(self.count.div_ceil(256), 1, 1);
            pass.set_pipeline(&self.weigh);
            pass.dispatch_workgroups((PICK_LAYERS as u32).div_ceil(256), 1, 1);
        }
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("splat depth"),
            color_attachments: &[],
            depth_stencil_attachment: Some(depth_target()),
            timestamp_writes: None,
            occlusion_query_set: None,
            multiview_mask: None,
        });
        pass.set_pipeline(&self.write_depth);
        pass.set_bind_group(0, &t.composite_bg, &[]);
        pass.draw(0..3, 0..1);
    }

    /// Writes (3, depth bits, splat number, 0) to `to` at byte `at` where splats cover the picked
    /// pixel, and zeros elsewhere.
    pub fn encode_pick(&self, encoder: &mut wgpu::CommandEncoder, to: &wgpu::Buffer, at: u64) {
        let Some(t) = self.targets.as_ref().filter(|_| self.count > 0) else {
            encoder.clear_buffer(to, at, Some(NAMED_BYTES));
            return;
        };
        {
            let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
                label: Some("splat pick result"),
                timestamp_writes: None,
            });
            pass.set_bind_group(0, &t.pick_bg, &[]);
            pass.set_pipeline(&self.name);
            pass.dispatch_workgroups(1, 1, 1);
        }
        encoder.copy_buffer_to_buffer(&self.named, 0, to, at, NAMED_BYTES);
    }

    /// (placement, place of the splat within it) of a number from the pick.
    pub fn locate(&self, number: u32) -> Option<(usize, u32)> {
        let part = self.parts.iter().rfind(|p| p.info[3] <= number)?;
        let at = number - part.info[3];
        (at < (part.chunks.len() * SPLAT_CHUNK) as u32).then_some((part.draw, part.first + at))
    }
}

/// How many of the placements, given their chunks, can be numbered.
fn numbered(chunks: impl Iterator<Item = usize>) -> usize {
    let mut total = 0usize;
    let (mut kept, mut left_out) = (0, 0);
    for n in chunks {
        total = total.saturating_add(n);
        if total <= MAX_CHUNKS {
            kept += 1;
        } else {
            left_out += 1;
        }
    }
    if left_out > 0 {
        log::error!("{left_out} splat placements are not drawn: more than {MAX_CHUNKS} chunks");
    }
    kept
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn placements_past_the_numbers_are_left_out() {
        assert_eq!(numbered([245; 100].into_iter()), 100);
        assert_eq!(numbered([245; 5000].into_iter()), MAX_CHUNKS / 245);
    }

    #[test]
    fn chunks_outside_the_view_are_left_out() {
        // The space x < 10, the other planes pass everything.
        let mut planes = [Vec4::new(0.0, 0.0, 0.0, 1.0); 6];
        planes[2] = Vec4::new(-1.0, 0.0, 0.0, 10.0);
        let c = Chunk {
            min: Vec3::new(-1.0, -3.0, -1.0),
            max: Vec3::new(1.0, 3.0, 1.0),
            count: 1,
        };
        let at = |m, x| in_view(&c, &planes, m, Vec3::new(x, 0.0, 0.0));
        assert!(at(Mat3::IDENTITY, 10.9));
        assert!(!at(Mat3::IDENTITY, 11.1));
        assert!(at(Mat3::IDENTITY * 2.0, 11.9));
        // Turned a quarter, the long side points along x.
        let turned = Mat3::from_rotation_z(std::f32::consts::FRAC_PI_2);
        assert!(at(turned, 12.9));
        assert!(!at(turned, 13.1));
    }
}
