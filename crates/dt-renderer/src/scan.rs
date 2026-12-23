//! Scanned surfaces: the passes that draw oriented Gaussian disks into the HDR target, and the
//! per-frame choice of chunks and disk counts (record D45 in `docs/design.md`).

use crate::gpu::{
    bind_group_entries, empty_buffer, fullscreen_pipeline, init_buffer, layout, pipeline_layout, storage, target,
    texture, uniform,
};
use bytemuck::{Pod, Zeroable};
use glam::{Mat3, Vec3, Vec4};

pub(crate) const ID_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::R32Uint;
const SUM_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba16Float;
/// Disks per chunk; `CHUNK_SHIFT` in `scan.wgsl` is its logarithm.
pub const SCAN_CHUNK_DISKS: usize = 4096;
/// Chunks per buffer: 16-byte disks up to the 128 MiB a WebGPU storage binding holds by default.
const PART_CHUNKS: usize = (128 << 20) / 16 / SCAN_CHUNK_DISKS;
/// Extent of a disk in standard deviations, and disk radius over the cell edge it fills; mirror
/// `REACH` and `FILL` in `scan.wgsl`.
const REACH: f32 = 2.0;
const FILL: f32 = 0.7;
/// Detail levels per chunk.
pub const SCAN_LEVELS: usize = 12;

/// A chunk of `SCAN_CHUNK_DISKS` disks; mirrors `ScanChunk` in `scan.wgsl` and in dt-io.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, Pod, Zeroable)]
pub struct ScanChunk {
    pub origin: [f32; 3],
    pub size: f32,
    pub count: u32,
    /// Largest disk radius.
    pub radius: f32,
    /// Disks are stored coarse to fine: the first `levels[l]` reach every occupied cell of edge
    /// `size / 2^l`.
    pub levels: [u16; SCAN_LEVELS],
}

/// Disks on the GPU. Several placements can draw the same buffers.
#[derive(Clone, Debug)]
pub struct ScanBuffers {
    parts: Vec<PartBuffers>,
    disks: usize,
}

#[derive(Clone, Debug)]
struct PartBuffers {
    disks: wgpu::Buffer,
    chunks: wgpu::Buffer,
    table: Vec<ScanChunk>,
}

impl ScanBuffers {
    /// Uploads `disks` (the 16-byte records of dt-io's `PackedDisk`) with their chunks. Every
    /// chunk but the last must hold `SCAN_CHUNK_DISKS` disks.
    pub fn new(device: &wgpu::Device, disks: &[[u32; 4]], chunks: &[ScanChunk]) -> Self {
        assert_eq!(
            chunks.len(),
            disks.len().div_ceil(SCAN_CHUNK_DISKS),
            "one chunk per run of disks"
        );
        let st = wgpu::BufferUsages::STORAGE;
        let parts = disks
            .chunks(PART_CHUNKS * SCAN_CHUNK_DISKS)
            .zip(chunks.chunks(PART_CHUNKS))
            .map(|(d, c)| PartBuffers {
                disks: init_buffer(device, "scan disks", bytemuck::cast_slice(d), st),
                chunks: init_buffer(device, "scan chunks", bytemuck::cast_slice(c), st),
                table: c.to_vec(),
            })
            .collect();
        Self {
            parts,
            disks: disks.len(),
        }
    }

    pub fn disk_count(&self) -> usize {
        self.disks
    }
}

/// What gives a disk its color.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ScanColorBy {
    #[default]
    Rgb,
    /// Scanner intensity, 0 to 1 over the scan's range, through the ramp.
    Intensity,
    /// World height in meters through the ramp.
    Height,
    /// Classification code, one palette color per class.
    Class,
    Solid,
}

/// One placement of a scan in the scene.
#[derive(Clone, Copy, Debug)]
pub struct ScanDraw<'a> {
    pub buffers: &'a ScanBuffers,
    /// Scan to world: rotation, uniform scale, translation.
    pub rotation: Mat3,
    pub scale: f32,
    pub translation: Vec3,
    pub color_by: ScanColorBy,
    /// Values at the ends of the ramp.
    pub range: [f32; 2],
    /// sRGB ramp colors at even steps.
    pub stops: [[u8; 3]; 8],
    /// sRGB color of `ScanColorBy::Solid`.
    pub solid: [u8; 3],
    /// 0 shows the colors as they are, 1 shades them by the surface direction.
    pub shade: f32,
    /// Disk size factor.
    pub size: f32,
}

/// Disks drawn in the last prepared frame.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ScanStats {
    pub disks: usize,
    pub drawn_disks: usize,
    pub chunks: usize,
    pub drawn_chunks: usize,
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct Params {
    rows: [[f32; 4]; 3],
    style: [f32; 4],
    range: [f32; 4],
    solid: [f32; 4],
    stops: [[f32; 4]; 8],
    first_id: [u32; 4],
}
const PARAMS_SIZE: u64 = size_of::<Params>() as u64;

struct Part {
    /// Per chunk: the cell edge that this frame's disks have to fill.
    fill: wgpu::Buffer,
    bg: wgpu::BindGroup,
    source: PartBuffers,
    /// World bounding sphere of each chunk.
    bounds: Vec<Vec4>,
    scale: f32,
    /// Disk size factor.
    size: f32,
    /// (chunk, disks) drawn this frame.
    draws: Vec<(u32, u32)>,
    /// Placement this part belongs to, and the index of its first disk there.
    scan: usize,
    first: u32,
}

struct Targets {
    ids: wgpu::TextureView,
    sums: wgpu::TextureView,
    resolve_bg: wgpu::BindGroup,
}

pub(crate) struct ScanPass {
    draw_layout: wgpu::BindGroupLayout,
    resolve_layout: wgpu::BindGroupLayout,
    depth: wgpu::RenderPipeline,
    color: wgpu::RenderPipeline,
    resolve: wgpu::RenderPipeline,
    parts: Vec<Part>,
    /// Allocated while there are scans to draw.
    targets: Option<Targets>,
    stats: ScanStats,
}

/// Disks to draw of `c` so that they lie at most `spacing` (in scan units) apart where the scan has
/// that many, and the cell edge they then fill; 0 when all are drawn.
fn keep(c: &ScanChunk, spacing: f32) -> (u32, f32) {
    let l = (c.size / spacing).log2().ceil().max(0.0) as usize;
    match c.levels.get(l) {
        Some(n) if (*n as u32) < c.count => (*n as u32, c.size / (1u32 << l) as f32),
        _ => (c.count, 0.0),
    }
}

/// Radius (in scan units) around the middle of `c` that holds its disks when they fill cells of
/// edge `cell`.
fn reach(c: &ScanChunk, cell: f32, size: f32) -> f32 {
    c.size * 0.5 * 3f32.sqrt() + REACH * c.radius.max(FILL * cell) * size
}

/// Smallest spacing in pixels, from `min_px` up, at which `chunks` (each with its size of a pixel
/// in scan units) stay within `budget` disks.
fn fit_budget(chunks: &[(&ScanChunk, f32)], min_px: f32, budget: usize) -> f32 {
    let total = |px: f32| chunks.iter().map(|(c, m)| keep(c, m * px).0 as usize).sum::<usize>();
    if total(min_px) <= budget {
        return min_px;
    }
    let (mut lo, mut hi) = (min_px, min_px * 2.0);
    // One disk per chunk is the least there is, whatever the budget.
    while total(hi) > budget.max(chunks.len()) && hi.is_finite() {
        (lo, hi) = (hi, hi * 2.0);
    }
    for _ in 0..12 {
        let mid = 0.5 * (lo + hi);
        if total(mid) > budget.max(chunks.len()) {
            lo = mid
        } else {
            hi = mid
        }
    }
    hi
}

pub(crate) struct View<'a> {
    pub planes: &'a [Vec4; 6],
    pub eye: Vec3,
    /// Pixels per meter at 1 m.
    pub focal: f32,
    pub min_px: f32,
    pub budget: usize,
}

impl ScanPass {
    pub fn new(
        device: &wgpu::Device,
        draw_module: &wgpu::ShaderModule,
        resolve_module: &wgpu::ShaderModule,
        camera_size: u64,
        lighting_size: u64,
        depth_format: wgpu::TextureFormat,
        hdr_format: wgpu::TextureFormat,
    ) -> Self {
        use wgpu::{ShaderStages as S, TextureSampleType as T, TextureViewDimension as D};
        let draw_layout = layout(
            device,
            "scan",
            &[
                uniform(0, S::VERTEX, true, camera_size),
                uniform(1, S::VERTEX, false, PARAMS_SIZE),
                storage(2, true, S::VERTEX),
                storage(3, true, S::VERTEX),
                storage(4, true, S::VERTEX),
                uniform(5, S::VERTEX, false, lighting_size),
            ],
        );
        let resolve_layout = layout(
            device,
            "scan resolve",
            &[
                uniform(0, S::FRAGMENT, false, lighting_size),
                texture(1, S::FRAGMENT, T::Uint, D::D2),
                texture(2, S::FRAGMENT, T::Float { filterable: false }, D::D2),
            ],
        );
        let draw_pl = pipeline_layout(device, "scan", &[Some(&draw_layout)]);
        let pipeline = |vs, fs, target: wgpu::ColorTargetState, write_depth| {
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some(fs),
                layout: Some(&draw_pl),
                vertex: wgpu::VertexState {
                    module: draw_module,
                    entry_point: Some(vs),
                    compilation_options: Default::default(),
                    buffers: &[],
                },
                fragment: Some(wgpu::FragmentState {
                    module: draw_module,
                    entry_point: Some(fs),
                    compilation_options: Default::default(),
                    targets: &[Some(target)],
                }),
                primitive: Default::default(),
                depth_stencil: Some(wgpu::DepthStencilState {
                    format: depth_format,
                    depth_write_enabled: Some(write_depth),
                    // Reverse-Z.
                    depth_compare: Some(wgpu::CompareFunction::GreaterEqual),
                    stencil: Default::default(),
                    bias: Default::default(),
                }),
                multisample: Default::default(),
                multiview_mask: None,
                cache: None,
            })
        };
        let add = wgpu::BlendComponent {
            src_factor: wgpu::BlendFactor::One,
            dst_factor: wgpu::BlendFactor::One,
            operation: wgpu::BlendOperation::Add,
        };
        let depth = pipeline("vs_depth", "fs_depth", ID_FORMAT.into(), true);
        let color = pipeline(
            "vs_color",
            "fs_color",
            wgpu::ColorTargetState {
                format: SUM_FORMAT,
                blend: Some(wgpu::BlendState { color: add, alpha: add }),
                write_mask: wgpu::ColorWrites::ALL,
            },
            false,
        );
        let resolve = fullscreen_pipeline(
            device,
            resolve_module,
            Some(&pipeline_layout(device, "scan resolve", &[Some(&resolve_layout)])),
            "fs_resolve",
            hdr_format,
            None,
        );
        Self {
            draw_layout,
            resolve_layout,
            depth,
            color,
            resolve,
            parts: Vec::new(),
            targets: None,
            stats: ScanStats::default(),
        }
    }

    /// None without scans.
    pub fn ids(&self) -> Option<&wgpu::TextureView> {
        self.targets.as_ref().map(|t| &t.ids)
    }

    pub fn is_empty(&self) -> bool {
        self.parts.is_empty()
    }

    pub fn stats(&self) -> ScanStats {
        self.stats
    }

    /// Allocates the size-dependent targets while there are scans and frees them otherwise.
    pub fn rebuild_targets(&mut self, device: &wgpu::Device, lighting: &wgpu::Buffer, size: (u32, u32)) {
        self.targets = (!self.parts.is_empty()).then(|| {
            let usage = wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING;
            let view = |label, format| target(device, label, size, 1, format, usage).create_view(&Default::default());
            let (ids, sums) = (view("scan ids", ID_FORMAT), view("scan sums", SUM_FORMAT));
            let resolve_bg = bind_group_entries(
                device,
                &self.resolve_layout,
                &[
                    lighting.as_entire_binding(),
                    wgpu::BindingResource::TextureView(&ids),
                    wgpu::BindingResource::TextureView(&sums),
                ],
            );
            Targets { ids, sums, resolve_bg }
        });
    }

    pub fn set(
        &mut self,
        device: &wgpu::Device,
        camera: wgpu::BindingResource,
        lighting: &wgpu::Buffer,
        scans: &[ScanDraw],
    ) {
        self.parts.clear();
        self.stats = ScanStats::default();
        // Ids start at 1; 0 is no scan.
        let mut id = 1u32;
        for (scan, s) in scans.iter().enumerate() {
            let mut first = 0u32;
            for b in &s.buffers.parts {
                let m = s.rotation * s.scale;
                let t = s.translation;
                let row = |i: usize| [m.x_axis[i], m.y_axis[i], m.z_axis[i], t[i]];
                let linear = |c: [u8; 3]| {
                    let [r, g, b] = c.map(crate::renderer::srgb_to_linear);
                    [r, g, b, 1.0]
                };
                let params = Params {
                    rows: [row(0), row(1), row(2)],
                    style: [
                        s.scale,
                        s.size.max(0.01),
                        s.shade.clamp(0.0, 1.0),
                        s.color_by as u32 as f32,
                    ],
                    range: [s.range[0], s.range[1], 0.0, 0.0],
                    solid: linear(s.solid),
                    stops: s.stops.map(linear),
                    first_id: [id, 0, 0, 0],
                };
                let params = init_buffer(
                    device,
                    "scan params",
                    bytemuck::bytes_of(&params),
                    wgpu::BufferUsages::UNIFORM,
                );
                let fill = empty_buffer(
                    device,
                    "scan fill",
                    b.table.len() as u64 * 4,
                    wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
                );
                let bg = bind_group_entries(
                    device,
                    &self.draw_layout,
                    &[
                        camera.clone(),
                        params.as_entire_binding(),
                        b.disks.as_entire_binding(),
                        b.chunks.as_entire_binding(),
                        fill.as_entire_binding(),
                        lighting.as_entire_binding(),
                    ],
                );
                let bounds = b
                    .table
                    .iter()
                    .map(|c| {
                        let center = m * (Vec3::from(c.origin) + Vec3::splat(c.size * 0.5)) + t;
                        center.extend(reach(c, 0.0, s.size) * s.scale)
                    })
                    .collect();
                let disks: u32 = b.table.iter().map(|c| c.count).sum();
                self.parts.push(Part {
                    fill,
                    bg,
                    source: b.clone(),
                    bounds,
                    scale: s.scale,
                    size: s.size,
                    draws: Vec::new(),
                    scan,
                    first,
                });
                first += disks;
                id += disks;
            }
        }
    }

    /// Chooses this frame's chunks and disk counts.
    pub fn prepare(&mut self, queue: &wgpu::Queue, view: &View) {
        let mut seen: Vec<(&ScanChunk, f32)> = Vec::new();
        let mut at: Vec<(usize, u32)> = Vec::new();
        // Chunks outside the view whose disks may grow into it.
        let mut near = Vec::new();
        for (p, part) in self.parts.iter().enumerate() {
            for (i, (sphere, chunk)) in part.bounds.iter().zip(&part.source.table).enumerate() {
                let c = sphere.truncate();
                // How far the middle lies inside the view, negative outside.
                let inside = view
                    .planes
                    .iter()
                    .map(|q| q.truncate().dot(c) + q.w)
                    .fold(f32::INFINITY, f32::min);
                if inside < -part.scale * reach(chunk, chunk.size, part.size) {
                    continue;
                }
                // The nearest point of the chunk decides, so no part of it is too coarse.
                let dist = ((c - view.eye).length() - sphere.w).max(0.05);
                let pixel = dist / view.focal / part.scale;
                if inside < -sphere.w {
                    near.push((chunk, pixel, inside, (p, i as u32)));
                    continue;
                }
                seen.push((chunk, pixel));
                at.push((p, i as u32));
            }
        }
        let px = fit_budget(&seen, view.min_px, view.budget);
        for (chunk, pixel, inside, place) in near {
            let part = &self.parts[place.0];
            let (_, cell) = keep(chunk, pixel * px);
            if inside >= -part.scale * reach(chunk, cell, part.size) {
                seen.push((chunk, pixel));
                at.push(place);
            }
        }
        let mut fill: Vec<Vec<f32>> = self.parts.iter().map(|p| vec![0.0; p.bounds.len()]).collect();
        let mut draws: Vec<Vec<(u32, u32)>> = vec![Vec::new(); self.parts.len()];
        self.stats = ScanStats {
            disks: self
                .parts
                .iter()
                .flat_map(|p| &p.source.table)
                .map(|c| c.count as usize)
                .sum(),
            chunks: self.parts.iter().map(|p| p.bounds.len()).sum(),
            drawn_chunks: seen.len(),
            drawn_disks: 0,
        };
        for ((chunk, m), (p, i)) in seen.iter().zip(at) {
            let (n, cell) = keep(chunk, m * px);
            fill[p][i as usize] = cell;
            draws[p].push((i, n));
            self.stats.drawn_disks += n as usize;
        }
        for ((part, f), d) in self.parts.iter_mut().zip(&fill).zip(draws) {
            queue.write_buffer(&part.fill, 0, bytemuck::cast_slice(f));
            part.draws = d;
        }
    }

    fn draw(&self, pass: &mut wgpu::RenderPass) {
        for part in self.parts.iter().filter(|p| !p.draws.is_empty()) {
            pass.set_bind_group(0, &part.bg, &[0]);
            for (chunk, n) in &part.draws {
                let first = chunk * SCAN_CHUNK_DISKS as u32;
                pass.draw(0..6, first..first + n);
            }
        }
    }

    /// Draws the scans into `hdr` and their depth into `depth`.
    pub fn encode(&self, encoder: &mut wgpu::CommandEncoder, depth: &wgpu::TextureView, hdr: &wgpu::TextureView) {
        let Some(t) = &self.targets else { return };
        let mut pass =
            |label, view, load, depth_view: Option<&wgpu::TextureView>, run: &dyn Fn(&mut wgpu::RenderPass)| {
                let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                    label: Some(label),
                    color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                        view,
                        depth_slice: None,
                        resolve_target: None,
                        ops: wgpu::Operations {
                            load,
                            store: wgpu::StoreOp::Store,
                        },
                    })],
                    depth_stencil_attachment: depth_view.map(|view| wgpu::RenderPassDepthStencilAttachment {
                        view,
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
                run(&mut pass);
            };
        let clear = wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT);
        pass("scan depth", &t.ids, clear, Some(depth), &|p| {
            p.set_pipeline(&self.depth);
            self.draw(p);
        });
        pass("scan color", &t.sums, clear, Some(depth), &|p| {
            p.set_pipeline(&self.color);
            self.draw(p);
        });
        pass("scan resolve", hdr, wgpu::LoadOp::Load, None, &|p| {
            p.set_pipeline(&self.resolve);
            p.set_bind_group(0, &t.resolve_bg, &[]);
            p.draw(0..3, 0..1);
        });
    }

    /// (placement, disk within it) of a nonzero id from the id target.
    pub fn locate(&self, id: u32) -> Option<(usize, u32)> {
        locate(
            self.parts
                .iter()
                .map(|p| (p.scan, p.first, p.source.table.iter().map(|c| c.count).sum())),
            id,
        )
    }
}

/// `parts`: placement, index of the first disk in it, disk count; ids run through them from 1.
fn locate(parts: impl Iterator<Item = (usize, u32, u32)>, id: u32) -> Option<(usize, u32)> {
    let mut rest = id.checked_sub(1)?;
    for (scan, first, n) in parts {
        if rest < n {
            return Some((scan, first + rest));
        }
        rest -= n;
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A 1 m chunk of a flat surface: a cell half as wide has four times the disks.
    fn chunk() -> ScanChunk {
        ScanChunk {
            size: 1.0,
            count: 4096,
            levels: std::array::from_fn(|l| 4096.min(1u32 << (2 * l)) as u16),
            ..Default::default()
        }
    }

    #[test]
    fn far_chunks_keep_a_filled_level() {
        let c = chunk();
        assert_eq!(keep(&c, 1e-6), (4096, 0.0));
        assert_eq!(keep(&c, 0.01), (4096, 0.0));
        // The next cell edge below the spacing.
        assert_eq!(keep(&c, 0.1), (256, 1.0 / 16.0));
        assert_eq!(keep(&c, 5.0), (1, 1.0));
    }

    #[test]
    fn a_thinned_chunk_reaches_as_far_as_its_grown_disks() {
        let c = ScanChunk {
            radius: 0.01,
            ..chunk()
        };
        let half_diagonal = 0.75f32.sqrt();
        let (n, cell) = keep(&c, 5.0);
        assert_eq!((n, cell), (1, 1.0));
        // One disk for the whole chunk, 0.7 m in standard deviation, drawn to twice that.
        assert!((reach(&c, cell, 1.0) - half_diagonal - 1.4).abs() < 1e-5);
        assert!((reach(&c, 0.0, 1.0) - half_diagonal - 0.02).abs() < 1e-5);
    }

    #[test]
    fn budget_holds_and_is_used() {
        let c = chunk();
        let chunks: Vec<_> = (0..3000).map(|i| (&c, 1e-4 + i as f32 * 1e-5)).collect();
        let px = fit_budget(&chunks, 1.5, 2_000_000);
        let n: usize = chunks.iter().map(|(c, m)| keep(c, m * px).0 as usize).sum();
        assert!((1_900_000..=2_000_000).contains(&n), "{n}");
        assert_eq!(fit_budget(&chunks, 1.5, usize::MAX), 1.5);
        // An impossible budget ends with one disk per chunk.
        assert!(fit_budget(&chunks, 1.5, 1).is_finite());
    }

    #[test]
    fn ids_map_back_to_placement_and_disk() {
        let parts = [(0, 0, 10), (0, 10, 5), (1, 0, 3)];
        let at = |id| locate(parts.into_iter(), id);
        assert_eq!(at(0), None);
        assert_eq!(at(1), Some((0, 0)));
        assert_eq!(at(11), Some((0, 10)));
        assert_eq!(at(16), Some((1, 0)));
        assert_eq!(at(19), None);
    }
}
