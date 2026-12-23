//! Scanned surfaces: the passes that draw oriented Gaussian disks into the HDR target, the pool of
//! chunks on the GPU, and the per-frame choice of chunks and disk counts (records D45 and D8 in
//! `docs/design.md`).
//!
//! A scan is a tree of chunks; children show the surface of their parent in more detail. Each frame
//! walks down until the disks are dense enough on screen. Where children are not in the pool yet,
//! their parent is drawn and they go on the list of wanted chunks, which the caller loads.

use crate::gpu::{
    bind_group_entries, empty_buffer, fullscreen_pipeline, init_buffer, layout, pipeline_layout, storage, target,
    texture, uniform,
};
use bytemuck::{Pod, Zeroable};
use glam::{Mat3, Vec3, Vec4};
use std::collections::{HashMap, HashSet};
use std::ops::Range;
use std::sync::Arc;

pub(crate) const ID_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::R32Uint;
const SUM_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba16Float;
/// Most disks in a chunk, and disks per slot of the pool; `CHUNK_SHIFT` in `scan.wgsl` is its
/// logarithm.
pub const SCAN_CHUNK_DISKS: usize = 4096;
/// Slots per buffer: 16-byte disks up to the 128 MiB a WebGPU storage binding holds by default.
const PART_SLOTS: usize = (128 << 20) / 16 / SCAN_CHUNK_DISKS;
/// Extent of a disk in standard deviations, and disk radius over the cell edge it fills; mirror
/// `REACH` and `FILL` in `scan.wgsl`.
const REACH: f32 = 2.0;
const FILL: f32 = 0.7;
/// Detail levels per chunk.
pub const SCAN_LEVELS: usize = 12;

/// A chunk of up to `SCAN_CHUNK_DISKS` disks; mirrors `ScanChunk` in `scan.wgsl` and in dt-io.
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

/// Place of a chunk in its scan's tree. Node 0 is the root.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct ScanNode {
    /// Edge of the cells that hold one disk each here; 0 in a leaf.
    pub spacing: f32,
    /// First child; the others follow it. Children come after their parent.
    pub first: u32,
    pub children: u32,
}

/// Bounds and detail of every chunk of a scan. The disks come later, with
/// `Renderer::load_scan_chunk`.
#[derive(Debug)]
pub struct ScanTree {
    /// Tells scans apart; no two may have the same one.
    pub id: u64,
    pub chunks: Vec<ScanChunk>,
    pub nodes: Vec<ScanNode>,
}

/// A chunk of a scan: `ScanTree::id` and the node number.
pub type ScanKey = (u64, u32);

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
    /// Several placements can show the same scan.
    pub tree: &'a Arc<ScanTree>,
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

/// The last prepared frame.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct ScanStats {
    pub drawn_disks: usize,
    pub drawn_chunks: usize,
    /// Chunks in the pool, and the most it holds.
    pub loaded_chunks: usize,
    pub slots: usize,
    /// Chunks that the view needs and the pool lacks.
    pub wanted: usize,
    /// Most pixels between neighbouring disks that the view asks for: `Settings::scan_spacing_px`, or
    /// more when the budget or the pool cannot hold that.
    pub spacing_px: f32,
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

/// One buffer of the pool.
struct Part {
    disks: wgpu::Buffer,
    /// `ScanChunk` of each slot.
    chunks: wgpu::Buffer,
    slots: Range<u32>,
}

#[derive(Clone, Copy, Default)]
struct Slot {
    key: Option<ScanKey>,
    /// Last frame that drew the chunk or one below it.
    used: u64,
}

/// Which chunks are on the GPU. When all slots are taken, the chunk that no frame needed for the
/// longest time makes room.
#[derive(Default)]
struct Pool {
    slots: Vec<Slot>,
    place: HashMap<ScanKey, u32>,
    /// Scans in the scene. Their roots stay, as every view of a scan starts there.
    placed: HashSet<u64>,
}

impl Pool {
    /// A slot for a new chunk and the chunk that had it. None when frames from `keep` on used all of
    /// them.
    fn take(&mut self, key: ScanKey, keep: u64) -> Option<(u32, Option<ScanKey>)> {
        let free = |s: &Slot| s.key.is_none();
        let stays = |k: ScanKey| k.1 == 0 && self.placed.contains(&k.0);
        let old = |s: &Slot| s.used < keep && s.key.is_some_and(|k| !stays(k));
        let (i, slot) = (self.slots.iter().enumerate())
            .filter(|(_, s)| free(s) || old(s))
            .min_by_key(|(_, s)| if free(s) { 0 } else { s.used + 1 })?;
        let gone = slot.key;
        if let Some(k) = gone {
            self.place.remove(&k);
        }
        // Counts as used in the frame it came for.
        self.slots[i] = Slot {
            key: Some(key),
            used: keep,
        };
        self.place.insert(key, i as u32);
        Some((i as u32, gone))
    }

    fn touch(&mut self, key: ScanKey, frame: u64) {
        if let Some(i) = self.place.get(&key) {
            self.slots[*i as usize].used = frame;
        }
    }

    fn has(&self, key: ScanKey) -> bool {
        self.place.contains_key(&key)
    }
}

/// A scan at a place in the scene.
struct Placement {
    tree: Arc<ScanTree>,
    matrix: Mat3,
    translation: Vec3,
    scale: f32,
    size: f32,
    /// One per buffer of the pool.
    parts: Vec<PlacedPart>,
}

struct PlacedPart {
    /// Per slot: the cell edge that this frame's disks have to fill.
    fill: wgpu::Buffer,
    bg: wgpu::BindGroup,
    /// (slot in the part, disks) drawn this frame.
    draws: Vec<(u32, u32)>,
}

impl Placement {
    /// World bounding sphere of a chunk with all its disks.
    fn bounds(&self, i: u32) -> Vec4 {
        let c = &self.tree.chunks[i as usize];
        let half = c.size * 0.5;
        let center = self.matrix * (Vec3::from(c.origin) + Vec3::splat(half)) + self.translation;
        center.extend((half * 3f32.sqrt() + REACH * c.radius * self.size) * self.scale)
    }

    /// How far the disks of a chunk can reach out of its bounds, in meters, when they fill cells of
    /// edge `cell` (in scan units).
    fn grown(&self, cell: f32) -> f32 {
        REACH * FILL * cell * self.size * self.scale
    }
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
    pool: Pool,
    placements: Vec<Placement>,
    /// Chunks of all scans placed.
    tree_chunks: usize,
    /// Chunks the last frame lacked, the most missed first.
    wanted: Vec<ScanKey>,
    frame: u64,
    /// First frame whose chunks have to stay: a pick waits for its answer, and ids name slots.
    pinned: Option<u64>,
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

/// A chunk that some detail needs, itself or as the way to its children. It lies in the view, or so
/// close that disks of it can grow into the view.
struct Seen {
    placement: u32,
    node: u32,
    /// Size of a pixel at the chunk, in scan units.
    pixel: f32,
    /// Spacing in pixels from which on disks of it or of chunks below it can reach into the view.
    from: f32,
    /// The chunk is reached when disks have to lie closer than this many pixels.
    below: f32,
    /// Its children, in the list of all.
    children: Range<u32>,
}

impl Seen {
    /// Spacing in pixels from which on the chunk is dense enough and its children are not needed.
    fn enough(&self, node: &ScanNode) -> f32 {
        if node.children == 0 {
            0.0
        } else {
            node.spacing / self.pixel
        }
    }
}

/// Disks and chunks that the view needs at a spacing of `px` pixels.
fn cost(seen: &[Seen], trees: &[&ScanTree], px: f32) -> (usize, usize) {
    let (mut disks, mut chunks) = (0, 0);
    for s in seen.iter().filter(|s| px < s.below && px >= s.from) {
        let tree = trees[s.placement as usize];
        chunks += 1;
        if px >= s.enough(&tree.nodes[s.node as usize]) {
            disks += keep(&tree.chunks[s.node as usize], s.pixel * px).0 as usize;
        }
    }
    (disks, chunks)
}

/// Smallest spacing in pixels, from `min_px` up, at which the view stays within `budget` disks and
/// `slots` chunks.
fn fit_budget(seen: &[Seen], trees: &[&ScanTree], min_px: f32, budget: usize, slots: usize) -> f32 {
    // One disk of each root is the least there is, whatever the budget.
    let fits = |px: f32| {
        let (disks, chunks) = cost(seen, trees, px);
        disks <= budget.max(trees.len()) && chunks <= slots.max(trees.len())
    };
    if fits(min_px) {
        return min_px;
    }
    let (mut lo, mut hi) = (min_px, min_px * 2.0);
    while !fits(hi) && hi.is_finite() {
        (lo, hi) = (hi, hi * 2.0);
    }
    for _ in 0..12 {
        let mid = 0.5 * (lo + hi);
        if fits(mid) { hi = mid } else { lo = mid }
    }
    hi
}

/// What a frame draws and lacks.
#[derive(Default)]
struct Choice {
    /// Places in the list of seen chunks.
    draw: Vec<u32>,
    /// (how many times too coarse its place is drawn, chunk).
    wanted: Vec<(f32, ScanKey)>,
}

/// Walks from the roots, the first `roots` of `seen`, to the chunks that are dense enough at `px` or
/// the last ones on the way that the pool has.
fn choose(seen: &[Seen], roots: usize, trees: &[&ScanTree], px: f32, pool: &mut Pool, frame: u64) -> Choice {
    let mut out = Choice::default();
    let key = |i: u32| {
        let s = &seen[i as usize];
        (trees[s.placement as usize].id, s.node)
    };
    let in_view = |i: &u32| px >= seen[*i as usize].from;
    let mut stack: Vec<u32> = (0..roots as u32).filter(in_view).collect();
    for i in &stack {
        if !pool.has(key(*i)) {
            out.wanted.push((f32::INFINITY, key(*i)));
        }
    }
    stack.retain(|i| pool.has(key(*i)));
    while let Some(i) = stack.pop() {
        let s = &seen[i as usize];
        pool.touch(key(i), frame);
        let enough = s.enough(&trees[s.placement as usize].nodes[s.node as usize]);
        if px >= enough {
            out.draw.push(i);
            continue;
        }
        let lacking = out.wanted.len();
        for c in s.children.clone().filter(in_view) {
            if pool.has(key(c)) {
                // The others may take a while: these must still be there then.
                pool.touch(key(c), frame);
            } else {
                out.wanted.push((enough / px, key(c)));
            }
        }
        if out.wanted.len() == lacking {
            stack.extend(s.children.clone().filter(in_view));
        } else {
            out.draw.push(i);
        }
    }
    out.wanted.sort_by(|a, b| b.0.total_cmp(&a.0));
    // Two placements of a scan can want the same chunk.
    let mut once = HashSet::with_capacity(out.wanted.len());
    out.wanted.retain(|(_, k)| once.insert(*k));
    out
}

pub(crate) struct View<'a> {
    pub planes: &'a [Vec4; 6],
    pub eye: Vec3,
    /// Pixels per meter at 1 m.
    pub focal: f32,
    pub min_px: f32,
    pub budget: usize,
}

/// The chunks that a spacing of `min_px` or more can need. The roots come first, and the children of
/// a chunk follow each other.
fn look(placements: &[Placement], view: &View) -> (Vec<Seen>, usize) {
    let see = |placement: usize, node: u32, below: f32| -> Option<Seen> {
        let p = &placements[placement];
        let sphere = p.bounds(node);
        let c = sphere.truncate();
        // How far the chunk lies outside the view, and the cell edge whose disks reach that far.
        let inside = view.planes.iter().map(|q| q.truncate().dot(c) + q.w);
        let gap = -inside.fold(f32::INFINITY, f32::min) - sphere.w;
        let cell = gap / p.grown(1.0);
        // Cells grow up to the size of the chunk.
        if cell > p.tree.chunks[node as usize].size {
            return None;
        }
        // The nearest point of the chunk decides, so no part of it is too coarse.
        let dist = ((c - view.eye).length() - sphere.w).max(0.05);
        let pixel = dist / view.focal / p.scale;
        // Cells are at most as wide as the spacing, which is widest at the far side.
        let far = pixel + 2.0 * sphere.w / view.focal / p.scale;
        Some(Seen {
            placement: placement as u32,
            node,
            pixel,
            from: (cell / far).max(0.0),
            below,
            children: 0..0,
        })
    };
    let mut seen: Vec<Seen> = (0..placements.len()).filter_map(|p| see(p, 0, f32::INFINITY)).collect();
    let roots = seen.len();
    let mut i = 0;
    while i < seen.len() {
        let s = &seen[i];
        let placement = s.placement as usize;
        let node = placements[placement].tree.nodes[s.node as usize];
        let below = s.below.min(s.enough(&node));
        if below > view.min_px {
            let first = seen.len() as u32;
            seen.extend((node.first..node.first + node.children).filter_map(|c| see(placement, c, below)));
            seen[i].children = first..seen.len() as u32;
        }
        i += 1;
    }
    (seen, roots)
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
            pool: Pool::default(),
            placements: Vec::new(),
            tree_chunks: 0,
            wanted: Vec::new(),
            frame: 0,
            pinned: None,
            targets: None,
            stats: ScanStats::default(),
        }
    }

    /// None without scans.
    pub fn ids(&self) -> Option<&wgpu::TextureView> {
        self.targets.as_ref().map(|t| &t.ids)
    }

    pub fn is_empty(&self) -> bool {
        self.placements.is_empty()
    }

    pub fn wanted(&self) -> &[ScanKey] {
        &self.wanted
    }

    /// Keeps the chunks of the last frame in their slots until `false` is given.
    pub fn pin(&mut self, on: bool) {
        self.pinned = on.then_some(self.frame);
    }

    pub fn stats(&self) -> ScanStats {
        self.stats
    }

    /// Allocates the size-dependent targets while there are scans and frees them otherwise.
    pub fn rebuild_targets(&mut self, device: &wgpu::Device, lighting: &wgpu::Buffer, size: (u32, u32)) {
        self.targets = (!self.placements.is_empty()).then(|| {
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

    /// Replaces the placements. The pool grows up to `most` slots, as far as their scans can use them.
    pub fn set(
        &mut self,
        device: &wgpu::Device,
        camera: wgpu::BindingResource,
        lighting: &wgpu::Buffer,
        scans: &[ScanDraw],
        most: usize,
    ) {
        self.stats = ScanStats::default();
        self.wanted.clear();
        let trees: HashMap<u64, usize> = scans.iter().map(|s| (s.tree.id, s.tree.nodes.len())).collect();
        self.tree_chunks = trees.values().sum();
        // Chunks of hidden scans keep their slots while there is room.
        let hidden = self.pool.place.keys().filter(|k| !trees.contains_key(&k.0)).count();
        self.grow(device, (self.tree_chunks + hidden).min(most));
        self.pool.placed = trees.into_keys().collect();

        self.placements.clear();
        if scans.is_empty() {
            self.release();
        }
        // Ids start at 1; 0 is no scan.
        let mut id = 1u32;
        for s in scans {
            let ids = (self.pool.slots.len() * SCAN_CHUNK_DISKS) as u32;
            let Some(next) = id.checked_add(ids) else {
                log::error!(
                    "more than {} scans in one scene: the rest is not drawn",
                    self.placements.len()
                );
                break;
            };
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
                first_id: [0; 4],
            };
            let parts = self
                .parts
                .iter()
                .map(|p| {
                    let first_id = id + p.slots.start * SCAN_CHUNK_DISKS as u32;
                    let params = Params {
                        first_id: [first_id, 0, 0, 0],
                        ..params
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
                        p.slots.len() as u64 * 4,
                        wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
                    );
                    let bg = bind_group_entries(
                        device,
                        &self.draw_layout,
                        &[
                            camera.clone(),
                            params.as_entire_binding(),
                            p.disks.as_entire_binding(),
                            p.chunks.as_entire_binding(),
                            fill.as_entire_binding(),
                            lighting.as_entire_binding(),
                        ],
                    );
                    PlacedPart {
                        fill,
                        bg,
                        draws: Vec::new(),
                    }
                })
                .collect();
            self.placements.push(Placement {
                tree: s.tree.clone(),
                matrix: m,
                translation: t,
                scale: s.scale,
                size: s.size,
                parts,
            });
            id = next;
        }
    }

    /// Adds slots until there are `wanted`.
    fn grow(&mut self, device: &wgpu::Device, wanted: usize) {
        while self.pool.slots.len() < wanted {
            let have = self.pool.slots.len();
            let n = (wanted - have).min(PART_SLOTS);
            let buffer = |label, size: usize| {
                let usage = wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST;
                empty_buffer(device, label, (n * size) as u64, usage)
            };
            self.parts.push(Part {
                disks: buffer("scan disks", SCAN_CHUNK_DISKS * size_of::<[u32; 4]>()),
                chunks: buffer("scan chunks", size_of::<ScanChunk>()),
                slots: have as u32..(have + n) as u32,
            });
            self.pool.slots.resize(have + n, Slot::default());
        }
    }

    /// Puts the disks of a chunk into the pool. Returns the chunk that had to leave for it, or an
    /// error when the pool has no room now.
    pub fn load(
        &mut self,
        queue: &wgpu::Queue,
        tree: &ScanTree,
        node: u32,
        disks: &[[u32; 4]],
    ) -> Result<Option<ScanKey>, ScanPoolFull> {
        let chunk = &tree.chunks[node as usize];
        assert_eq!(disks.len(), chunk.count as usize, "disks of chunk {node}");
        let key = (tree.id, node);
        if self.pool.has(key) {
            return Ok(None);
        }
        let keep = self.pinned.unwrap_or(self.frame).min(self.frame);
        let (slot, gone) = self.pool.take(key, keep).ok_or(ScanPoolFull)?;
        let part = self
            .parts
            .iter()
            .find(|p| p.slots.contains(&slot))
            .expect("slots lie in parts");
        let at = (slot - part.slots.start) as u64;
        queue.write_buffer(
            &part.disks,
            at * (SCAN_CHUNK_DISKS * size_of::<[u32; 4]>()) as u64,
            bytemuck::cast_slice(disks),
        );
        queue.write_buffer(
            &part.chunks,
            at * size_of::<ScanChunk>() as u64,
            bytemuck::bytes_of(chunk),
        );
        Ok(gone)
    }

    /// Frees the slots of a scan, and the pool with the last one.
    pub fn forget(&mut self, id: u64) {
        self.pool.place.retain(|k, _| k.0 != id);
        for s in self.pool.slots.iter_mut().filter(|s| s.key.is_some_and(|k| k.0 == id)) {
            *s = Slot::default();
        }
        self.release();
    }

    /// Frees the pool when nothing is in it and nothing will come.
    fn release(&mut self) {
        if self.pool.place.is_empty() && self.placements.is_empty() {
            self.parts.clear();
            self.pool = Pool::default();
        }
    }

    /// Chooses this frame's chunks and disk counts.
    pub fn prepare(&mut self, queue: &wgpu::Queue, view: &View) {
        self.frame += 1;
        let (seen, roots) = look(&self.placements, view);
        let trees: Vec<&ScanTree> = self.placements.iter().map(|p| &*p.tree).collect();
        let slots = match self.pool.slots.len() {
            // All fit, and placements of one scan share them.
            n if self.tree_chunks <= n => usize::MAX,
            // Some stay free for chunks on their way.
            n => n * 9 / 10,
        };
        let px = fit_budget(&seen, &trees, view.min_px, view.budget, slots);
        let choice = choose(&seen, roots, &trees, px, &mut self.pool, self.frame);
        // A parent that stands in for children has more disks than those of them in view.
        let count = |px: f32| -> usize {
            let n = |i: &u32| {
                let s = &seen[*i as usize];
                keep(&trees[s.placement as usize].chunks[s.node as usize], s.pixel * px).0 as usize
            };
            choice.draw.iter().map(n).sum()
        };
        let mut coarse = px;
        while count(coarse) > view.budget.max(choice.draw.len()) {
            coarse *= 1.1;
        }
        self.stats = ScanStats {
            drawn_disks: count(coarse),
            drawn_chunks: choice.draw.len(),
            loaded_chunks: self.pool.place.len(),
            slots: self.pool.slots.len(),
            wanted: choice.wanted.len(),
            spacing_px: px,
        };
        self.wanted = choice.wanted.into_iter().map(|w| w.1).collect();
        let mut fill: Vec<Vec<f32>> = Vec::new();
        for p in &mut self.placements {
            for (part, placed) in self.parts.iter().zip(&mut p.parts) {
                placed.draws.clear();
                fill.push(vec![0.0; part.slots.len()]);
            }
        }
        let parts = self.parts.len();
        for i in choice.draw {
            let s = &seen[i as usize];
            let p = &mut self.placements[s.placement as usize];
            let (n, cell) = keep(&p.tree.chunks[s.node as usize], s.pixel * coarse);
            let slot = self.pool.place[&(p.tree.id, s.node)];
            let at = self
                .parts
                .iter()
                .position(|p| p.slots.contains(&slot))
                .expect("slots lie in parts");
            let slot = slot - self.parts[at].slots.start;
            fill[s.placement as usize * parts + at][slot as usize] = cell;
            p.parts[at].draws.push((slot, n));
        }
        for (placed, fill) in self.placements.iter().flat_map(|p| &p.parts).zip(&fill) {
            if !placed.draws.is_empty() {
                queue.write_buffer(&placed.fill, 0, bytemuck::cast_slice(fill));
            }
        }
    }

    fn draw(&self, pass: &mut wgpu::RenderPass) {
        let parts = self.placements.iter().flat_map(|p| &p.parts);
        for part in parts.filter(|p| !p.draws.is_empty()) {
            pass.set_bind_group(0, &part.bg, &[0]);
            for (slot, n) in &part.draws {
                let first = slot * SCAN_CHUNK_DISKS as u32;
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

    /// (placement, node, disk within its chunk) of a nonzero id from the id target.
    pub fn locate(&self, id: u32) -> Option<(usize, u32, u32)> {
        let rest = id.checked_sub(1)?;
        let slots = self.pool.slots.len();
        let (slot, disk) = (rest as usize / SCAN_CHUNK_DISKS, rest % SCAN_CHUNK_DISKS as u32);
        let placement = slot.checked_div(slots)?;
        let tree = &self.placements.get(placement)?.tree;
        let (scan, node) = self.pool.slots[slot % slots].key?;
        (scan == tree.id && disk < tree.chunks[node as usize].count).then_some((placement, node, disk))
    }
}

/// Every slot of the pool holds a chunk that the current view needs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ScanPoolFull;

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

    /// A tree of flat 4 x 4 m tiles: 1 root, 8 nodes and 64 leaves with 1 cm between their disks.
    fn tree(id: u64) -> ScanTree {
        let mut t = ScanTree {
            id,
            chunks: Vec::new(),
            nodes: Vec::new(),
        };
        let mut first = 1;
        for (n, spacing) in [(1u32, 0.08), (8, 0.028), (64, 0.0)] {
            for i in 0..n {
                let at = if n == 1 { 0.0 } else { (i as f32 / n as f32) * 4.0 };
                t.chunks.push(ScanChunk {
                    origin: [at, 0.0, 0.0],
                    size: if n == 1 { 4.0 } else { 4.0 / (n as f32).sqrt() },
                    radius: 0.01,
                    ..chunk()
                });
                let children = if n < 64 { 8 } else { 0 };
                t.nodes.push(ScanNode {
                    spacing,
                    first: if children > 0 { first } else { 0 },
                    children,
                });
                first += children;
            }
        }
        t
    }

    fn placed(tree: &Arc<ScanTree>, x: f32) -> Placement {
        Placement {
            tree: tree.clone(),
            matrix: Mat3::IDENTITY,
            translation: Vec3::X * x,
            scale: 1.0,
            size: 1.0,
            parts: Vec::new(),
        }
    }

    /// Looks at the tiles from `far` meters above, with everything in view.
    fn from_above(placements: &[Placement], far: f32, min_px: f32) -> (Vec<Seen>, usize) {
        look(
            placements,
            &View {
                planes: &[Vec4::new(0.0, 0.0, 0.0, 1.0); 6],
                eye: Vec3::new(2.0, 2.0, far),
                focal: 800.0,
                min_px,
                budget: 0,
            },
        )
    }

    /// The disks of `choice` cover the scan once: leaves below the drawn chunks, counted.
    fn covered(t: &ScanTree, seen: &[Seen], choice: &Choice) -> Vec<u32> {
        let mut leaves = Vec::new();
        for i in &choice.draw {
            let mut stack = vec![seen[*i as usize].node];
            while let Some(n) = stack.pop() {
                let node = t.nodes[n as usize];
                if node.children == 0 {
                    leaves.push(n);
                }
                stack.extend(node.first..node.first + node.children);
            }
        }
        leaves.sort_unstable();
        leaves
    }

    #[test]
    fn detail_arrives_from_coarse_to_fine_without_holes() {
        let t = Arc::new(tree(7));
        let scene = [placed(&t, 0.0)];
        let (seen, roots) = from_above(&scene, 5.0, 1.0);
        assert_eq!((seen.len(), roots), (73, 1));
        let mut pool = Pool {
            slots: vec![Slot::default(); 80],
            ..Default::default()
        };
        let c = choose(&seen, roots, &[&t], 1.0, &mut pool, 1);
        assert!(c.draw.is_empty());
        assert_eq!(c.wanted, [(f32::INFINITY, (7, 0))]);
        let all: Vec<u32> = (9..73).collect();
        let mut frames = 1;
        loop {
            // Three chunks arrive per frame, in the order they were asked for.
            let c = choose(&seen, roots, &[&t], 1.0, &mut pool, frames);
            for (_, key) in c.wanted.iter().take(3) {
                assert!(pool.take(*key, frames).is_some());
            }
            frames += 1;
            let c = choose(&seen, roots, &[&t], 1.0, &mut pool, frames);
            assert_eq!(covered(&t, &seen, &c), all, "frame {frames}");
            if c.wanted.is_empty() {
                assert_eq!(c.draw.len(), 64, "all leaves in the end");
                break;
            }
        }
        assert!((26..30).contains(&frames), "73 chunks, up to 3 a frame, took {frames}");
        // From afar the root is enough, and the rest stays for later.
        let (seen, roots) = from_above(&scene, 500.0, 1.0);
        let c = choose(&seen, roots, &[&t], 1.0, &mut pool, frames + 1);
        assert_eq!((c.draw.len(), c.wanted.len(), pool.place.len()), (1, 0, 73));
    }

    #[test]
    fn the_least_needed_chunk_leaves_first() {
        let mut pool = Pool {
            slots: vec![Slot::default(); 3],
            placed: HashSet::from([1]),
            ..Default::default()
        };
        for (n, frame) in [(0, 1), (1, 2), (2, 3)] {
            assert_eq!(pool.take((1, n), frame).map(|t| t.1), Some(None));
        }
        pool.touch((1, 1), 5);
        // The root is the oldest and stays.
        assert_eq!(pool.take((1, 3), 5), Some((2, Some((1, 2)))));
        assert!(pool.has((1, 3)) && !pool.has((1, 2)));
        assert_eq!(pool.take((1, 4), 5), None, "all of them are in use");
        assert_eq!(pool.take((1, 4), 6).and_then(|t| t.1), Some((1, 1)));
    }

    #[test]
    fn a_hidden_scan_gives_up_its_root() {
        let mut pool = Pool {
            slots: vec![Slot::default(); 2],
            placed: HashSet::from([1, 2]),
            ..Default::default()
        };
        for id in [1, 2] {
            assert!(pool.take((id, 0), 1).is_some());
        }
        assert_eq!(pool.take((3, 0), 9), None, "both scans are in the scene");
        pool.placed = HashSet::from([2, 3]);
        assert_eq!(pool.take((3, 0), 9).and_then(|t| t.1), Some((1, 0)));
    }

    #[test]
    fn chunks_beside_the_view_are_drawn_when_their_disks_reach_into_it() {
        let t = Arc::new(tree(1));
        let scene = [placed(&t, 0.0)];
        let mut pool = Pool {
            slots: vec![Slot::default(); 80],
            ..Default::default()
        };
        for n in 0..73 {
            pool.take((1, n), 0);
        }
        // The view ends at `x`, left of the 4 m wide scan. Whether the scan is drawn at a spacing.
        let mut drawn = |x: f32, px: f32| {
            let view = View {
                planes: &[Vec4::new(-1.0, 0.0, 0.0, x); 6],
                eye: Vec3::new(2.0, 2.0, 40.0),
                focal: 800.0,
                min_px: 1.0,
                budget: 0,
            };
            let (seen, roots) = look(&scene, &view);
            !choose(&seen, roots, &[&t], px, &mut pool, 1).draw.is_empty()
        };
        let sphere = scene[0].bounds(0);
        let edge = sphere.x - sphere.w;
        assert!(drawn(0.5, 1.0), "the first tiles are in view");
        assert!(!drawn(edge - 0.5, 1.0), "disks of 1 pixel stay beside it");
        // 40 pixels are 2 m there, and disks of 2 m cells reach 2.8 m.
        assert!(drawn(edge - 0.5, 40.0));
        assert!(!drawn(edge - 9.0, 1000.0), "no disk of a 4 m chunk reaches 9 m");
    }

    #[test]
    fn budget_and_slots_hold_and_are_used() {
        let t = Arc::new(tree(1));
        let scene: Vec<Placement> = (0..40).map(|i| placed(&t, i as f32 * 4.0)).collect();
        let trees: Vec<&ScanTree> = scene.iter().map(|p| &*p.tree).collect();
        let (seen, _) = from_above(&scene, 8.0, 1.0);
        let all = cost(&seen, &trees, 1.0);
        assert_eq!(fit_budget(&seen, &trees, 1.0, usize::MAX, usize::MAX), 1.0);
        let px = fit_budget(&seen, &trees, 1.0, all.0 / 3, usize::MAX);
        let (disks, _) = cost(&seen, &trees, px);
        assert!((all.0 / 10..=all.0 / 3).contains(&disks), "{disks} of {}", all.0);
        let px = fit_budget(&seen, &trees, 1.0, usize::MAX, 500);
        let (_, chunks) = cost(&seen, &trees, px);
        assert!((200..=500).contains(&chunks), "{chunks}");
        // An impossible budget ends with a disk per scan.
        let px = fit_budget(&seen, &trees, 1.0, 1, 1);
        assert_eq!(cost(&seen, &trees, px), (40, 40));
    }
}
