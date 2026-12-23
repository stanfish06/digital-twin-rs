//! Scans of the document (record D45): places the point clouds that `Document.scans` names, loads
//! the chunks that the renderer asks for (record D8), and answers what a pick on one hit and where
//! they block particles.

use crate::assets::{AssetFolder, Library, unique};
use crate::stream::{ScanFile, ScanStream, Use};
use crate::twin::Twin;
use dt_data::{ScanColorSpec, ScanSpec};
use dt_io::ScanMeta;
use dt_renderer::{Renderer, SCAN_CHUNK_DISKS, ScanColorBy, ScanDraw, ScanHit, ScanTree};
use dt_sim::ObstacleBox;
use glam::{DMat3, DVec3, Mat3, Mat4, Vec3};
use std::collections::HashMap;

// The renderer holds its own copy of the packed layout.
const _: () = assert!(dt_io::CHUNK_DISKS == SCAN_CHUNK_DISKS);
const _: () = assert!(size_of::<dt_io::ScanChunk>() == size_of::<dt_renderer::ScanChunk>());

/// Most chunks that go to the GPU in one frame: 3 MB.
const PER_FRAME: usize = 48;
/// Most chunks underway. When the camera turns, those asked for earlier still come first.
const UNDERWAY: usize = 128;
/// Points across a cell of a simulation that are enough to tell whether a surface fills it.
const ACROSS: f32 = 10.0;
/// Merged disks fill a cell when they cover this share of its smallest face and are at least three.
/// Fewer can come from stray points, each of which makes a whole disk.
const MERGED_SHARE: f32 = 0.1;
/// Most chunks read for one simulation; past it, coarser ones are.
const SOLID_CHUNKS: usize = 2000;
/// Most bytes that a browser reads for `nearest`.
const REFERENCE_BYTES: u64 = if cfg!(target_arch = "wasm32") {
    400 << 20
} else {
    1 << 40
};

/// Lowest corner, highest corner and cells of a simulation's grid.
pub type Domain = (Vec3, Vec3, [u32; 3]);

/// An entry's placement in the renderer's numbers.
struct Placed {
    rotation: Mat3,
    translation: Vec3,
    scale: f32,
}

pub struct ScanManager {
    files: Library<ScanFile, ScanStream>,
    /// The document's entries, and those of them that are used: the first of each id.
    given: Vec<ScanSpec>,
    specs: Vec<ScanSpec>,
    visible: Vec<bool>,
    /// Index in `specs` of each placement the renderer draws.
    drawn: Vec<usize>,
    stale: bool,
    revision: u64,
}

impl ScanManager {
    pub fn new(folder: AssetFolder) -> Self {
        Self {
            files: Library::new(folder),
            given: Vec::new(),
            specs: Vec::new(),
            visible: Vec::new(),
            drawn: Vec::new(),
            stale: false,
            revision: 0,
        }
    }

    pub fn is_empty(&self) -> bool {
        self.specs.is_empty()
    }

    /// Files or chunks are on their way.
    pub fn loading(&self) -> bool {
        self.files.loading() || self.files.iter().any(|f| f.underway() > 0)
    }

    /// Whether all is there that `obstacles` needs for `domains`. Asks for what is missing.
    pub fn obstacles_ready(&mut self, domains: &[Domain]) -> bool {
        let mut ready = true;
        for s in self.specs.iter().filter(|s| s.obstacle) {
            if self.files.is_loading(&s.source) {
                ready = false;
            }
            let Some(f) = self.files.get_mut(&s.source) else {
                continue;
            };
            let p = place(s, &f.index.meta);
            let nodes = domains.iter().flat_map(|d| solid_nodes(&f.tree, &p, d));
            let missing: Vec<u32> = nodes.filter(|i| !f.solid.contains_key(i)).collect();
            ready &= missing.is_empty();
            f.request(missing, Use::Solid, UNDERWAY);
        }
        ready
    }

    /// The solvers are built: frees what `obstacles_ready` loaded.
    pub fn obstacles_done(&mut self) {
        self.files.iter_mut().for_each(|f| f.solid = HashMap::new());
    }

    /// Changes whenever `obstacles` would.
    pub fn revision(&self) -> u64 {
        self.revision
    }

    /// Follows the document: requests and drops files, takes in loaded ones, and updates the
    /// renderer when a placement, a color or a visibility changed. Chunks that the last frame lacked
    /// are requested, and those that arrived go to the GPU.
    pub fn sync(&mut self, device: &wgpu::Device, queue: &wgpu::Queue, renderer: &mut Renderer, twin: &mut Twin) {
        // (id, disks) to report as `scan/<id>/loaded` and `points`.
        let mut news: Vec<(String, u64)> = Vec::new();
        let changed = self.given != twin.world.document.scans;
        if changed {
            self.given = twin.world.document.scans.clone();
            let specs = unique(&self.given, |s| &s.id);
            if !blocks(&self.specs).eq(blocks(&specs)) {
                self.revision += 1;
            }
            let gone = self.specs.iter().filter(|a| specs.iter().all(|b| a.id != b.id));
            news.extend(gone.map(|s| (s.id.clone(), 0)));
            self.specs = specs;
            let sources = self.specs.iter().map(|s| s.source.as_str());
            for dropped in self.files.want(sources, renderer.tier()) {
                renderer.forget_scan(dropped.tree.id);
            }
            self.stale = true;
        }
        let arrived = self.files.poll(|name, file| {
            let stream = ScanStream::new(file);
            let m = &stream.index.meta;
            log::info!("scan {name}: {} points in {} chunks", m.disks, stream.tree.nodes.len());
            stream
        });
        if !arrived.is_empty() {
            self.stale = true;
            if self.specs.iter().any(|s| s.obstacle && arrived.contains(&s.source)) {
                self.revision += 1;
            }
        }
        for s in self.specs.iter().filter(|s| changed || arrived.contains(&s.source)) {
            let points = self.files.get(&s.source).map_or(0, |f| f.index.meta.disks);
            news.push((s.id.clone(), points));
        }
        if !news.is_empty() {
            let signals: Vec<(String, f64)> = news
                .into_iter()
                .flat_map(|(id, points)| {
                    [
                        (format!("scan/{id}/loaded"), (points > 0) as u8 as f64),
                        (format!("scan/{id}/points"), points as f64),
                    ]
                })
                .collect();
            twin.write(signals.iter().map(|(k, v)| (k.as_str(), *v)), crate::sim::unix_now_ns());
        }
        let (catalog, store) = (&twin.world.catalog, &twin.world.store);
        let visible: Vec<bool> = self
            .specs
            .iter()
            .map(|s| s.visible.eval(catalog, store) >= 0.5)
            .collect();
        if visible != self.visible {
            self.visible = visible;
            self.stale = true;
        }
        if self.stale {
            self.stale = false;
            self.show(device, renderer, true);
        }
        self.stream(queue, renderer);
    }

    /// Hands chunks that arrived to the renderer and requests those that it lacks.
    fn stream(&mut self, queue: &wgpu::Queue, renderer: &mut Renderer) {
        let mut room = PER_FRAME;
        let mut left = Vec::new();
        for f in self.files.iter_mut() {
            f.receive();
            while room > 0
                && let Some((i, data)) = f.arrived.pop_front()
            {
                match renderer.load_scan_chunk(queue, &f.tree, i, bytemuck::cast_slice(&data.disks)) {
                    Ok(gone) => {
                        left.extend(gone);
                        f.held.insert(i, data);
                        room -= 1;
                    }
                    // Full of what the last frame drew. Chunks that it did not lack, as those of
                    // a scan hidden since, are read again when they are needed.
                    Err(_) => {
                        if renderer.wanted_scan_chunks().contains(&(f.tree.id, i)) {
                            f.arrived.push_front((i, data));
                            break;
                        }
                    }
                }
            }
        }
        for f in self.files.iter_mut() {
            for (_, i) in left.iter().filter(|k| k.0 == f.tree.id) {
                f.held.remove(i);
            }
            let wanted = renderer.wanted_scan_chunks().iter().filter(|k| k.0 == f.tree.id);
            // Those that this very frame brought are still on the list.
            let missing: Vec<u32> = wanted.map(|k| k.1).filter(|i| !f.held.contains_key(i)).collect();
            f.request(missing, Use::View, UNDERWAY);
        }
    }

    /// Hands the visible scans to the renderer, or none of them with `on` false.
    pub fn show(&mut self, device: &wgpu::Device, renderer: &mut Renderer, on: bool) {
        self.drawn.clear();
        let mut draws = Vec::new();
        for (i, s) in self.specs.iter().enumerate() {
            let Some(f) = self.files.get(&s.source) else {
                continue;
            };
            if !on || !self.visible[i] {
                continue;
            }
            let meta = &f.index.meta;
            let p = place(s, meta);
            let color_by = color_by(s.color, meta);
            draws.push(ScanDraw {
                tree: &f.tree,
                rotation: p.rotation,
                scale: p.scale,
                translation: p.translation,
                color_by,
                range: s.range.unwrap_or_else(|| match color_by {
                    ScanColorBy::Height => heights(&p, meta),
                    _ => [0.0, 1.0],
                }),
                stops: s.stops(),
                solid: s.solid_color(),
                shade: s.shade.unwrap_or(if color_by == ScanColorBy::Rgb { 0.0 } else { 0.75 }),
                size: s.size,
            });
            self.drawn.push(i);
        }
        renderer.set_scans(device, &draws);
    }

    /// The `dt.scan.click` event data of a pick.
    pub fn describe(&self, hit: &ScanHit) -> Option<serde_json::Value> {
        let spec = &self.specs[*self.drawn.get(hit.scan)?];
        let f = self.files.get(&spec.source)?;
        let (meta, data) = (&f.index.meta, f.held.get(&hit.node)?);
        let i = hit.disk as usize;
        let disk = data.disks.get(i)?.unpack(&f.index.chunks[hit.node as usize]);
        let p = place(spec, meta);
        let mut v = serde_json::json!({
            "scan": spec.id,
            "source": spec.source,
            // Position of the point in the source file, and its coordinates there. From afar one
            // point stands for those around it.
            "point": data.source[i],
            "source_position": f.index.source_position(disk.position),
            "position": (p.rotation * (disk.position * p.scale) + p.translation).to_array(),
            "normal": (p.rotation * disk.normal).to_array(),
        });
        if meta.has_rgb {
            v["rgb"] = serde_json::json!(disk.rgb);
        }
        if meta.has_intensity {
            let [lo, hi] = meta.intensity_range;
            v["intensity"] = serde_json::json!(lo + (hi - lo) * disk.intensity as f32 / 255.0);
        }
        if meta.has_class {
            v["class"] = serde_json::json!(disk.class);
        }
        Some(v)
    }

    /// Grid cells of a simulation domain that scans marked `obstacle` fill, once `obstacles_ready`
    /// says so. Hidden scans count too: hiding one is a matter of view, and the air must not change
    /// with it.
    pub fn obstacles(&self, domain: &Domain) -> Vec<ObstacleBox> {
        let (lo, hi, dims) = *domain;
        let cell = cell_size(domain);
        let mut out = Vec::new();
        for s in self.specs.iter().filter(|s| s.obstacle) {
            let Some(f) = self.files.get(&s.source) else {
                continue;
            };
            let p = place(s, &f.index.meta);
            let m = p.rotation * p.scale;
            let own = f.index.meta.median_radius * p.scale;
            // Radii are 0.6 point spacings.
            if own / 0.6 > cell.min_element() {
                log::warn!(
                    "scan {}: its points lie {:.2} m apart, wider than the {:.2} m cells of the simulation; \
                     particles will pass between them",
                    s.id,
                    own / 0.6,
                    cell.min_element()
                );
            }
            let nodes = solid_nodes(&f.tree, &p, domain);
            let points = nodes
                .iter()
                .filter_map(|i| Some((*i as usize, f.solid.get(i)?)))
                .flat_map(|(i, data)| {
                    let c = &f.index.chunks[i];
                    let merged = f.tree.nodes[i].spacing > 0.0;
                    let one = 1.0 / min_points(cell, own) as f32;
                    data.disks.iter().map(move |d| {
                        let d = d.unpack(c);
                        // A cell is filled when the weights in it add up to one. A merged disk counts
                        // with the area it stands for.
                        let weight = if merged {
                            let area = d.radius.element_product() * (p.scale / 0.6).powi(2);
                            (area / (MERGED_SHARE * smallest_face(cell))).min(1.0 / 3.0)
                        } else {
                            one
                        };
                        (m * d.position + p.translation, weight)
                    })
                });
            out.extend(dt_sim::occupied_cells(lo, hi, dims, points, 0.999));
        }
        out
    }

    /// What `-scan.json` says about the loaded scans.
    pub fn report(&self, renderer: &Renderer) -> serde_json::Value {
        let scans: Vec<_> = self
            .specs
            .iter()
            .enumerate()
            .map(|(i, s)| {
                let state = self.files.state(&s.source);
                let (disks, points, chunks) = match self.files.get(&s.source) {
                    Some(f) => (f.index.meta.disks, f.index.meta.source_points, f.tree.nodes.len()),
                    None => (0, 0, 0),
                };
                serde_json::json!({
                    "id": s.id, "source": s.source, "state": state, "visible": self.visible.get(i),
                    "disks": disks, "source_points": points, "chunks": chunks, "obstacle": s.obstacle,
                })
            })
            .collect();
        let st = renderer.scan_stats();
        serde_json::json!({
            "scans": scans,
            "drawn_disks": st.drawn_disks,
            "drawn_chunks": st.drawn_chunks,
            "loaded_chunks": st.loaded_chunks,
            "slots": st.slots,
            "wanted_chunks": st.wanted,
            "spacing_px": st.spacing_px,
            "bytes_read": self.files.iter().map(|f| f.bytes_read).sum::<u64>(),
        })
    }

    /// Distance from `eye` to the nearest point inside each of `pixels`, over every point of the
    /// visible scans on the CPU: a reference for what the renderer shows there. None in a browser
    /// when that would be too much to read.
    pub async fn nearest(
        &self,
        view_proj: Mat4,
        eye: Vec3,
        size: (u32, u32),
        pixels: &[(u32, u32)],
    ) -> anyhow::Result<Option<Vec<Option<f32>>>> {
        let index: HashMap<(u32, u32), usize> = pixels.iter().enumerate().map(|(i, p)| (*p, i)).collect();
        let mut out = vec![None::<f32>; pixels.len()];
        for i in &self.drawn {
            let s = &self.specs[*i];
            let Some(f) = self.files.get(&s.source) else {
                continue;
            };
            let p = place(s, &f.index.meta);
            // Leaves whose box is not wholly on the outer side of an edge of the view.
            let in_view = |i: &u32| {
                let c = &f.index.chunks[*i as usize];
                let corners: [glam::Vec4; 8] = std::array::from_fn(|k| {
                    let corner = Vec3::new((k & 1) as f32, (k >> 1 & 1) as f32, (k >> 2) as f32);
                    let at = Vec3::from(c.origin) + corner * c.size;
                    view_proj * (p.rotation * (at * p.scale) + p.translation).extend(1.0)
                });
                let outside = |f: &dyn Fn(&glam::Vec4) -> bool| corners.iter().all(f);
                !(outside(&|v| v.x < -v.w)
                    || outside(&|v| v.x > v.w)
                    || outside(&|v| v.y < -v.w)
                    || outside(&|v| v.y > v.w)
                    || outside(&|v| v.w <= 0.0))
            };
            let leaves: Vec<u32> = (0..f.tree.nodes.len() as u32)
                .filter(|i| f.tree.nodes[*i as usize].children == 0)
                .filter(in_view)
                .collect();
            if leaves
                .iter()
                .map(|i| f.index.range(*i))
                .map(|r| r.end - r.start)
                .sum::<u64>()
                > REFERENCE_BYTES
            {
                return Ok(None);
            }
            f.visit(&leaves, |i, data| {
                let chunk = &f.index.chunks[i as usize];
                for d in &data.disks {
                    let world = p.rotation * (d.unpack(chunk).position * p.scale) + p.translation;
                    let clip = view_proj * world.extend(1.0);
                    if clip.w <= 0.0 || clip.z > clip.w {
                        continue;
                    }
                    let x = (clip.x / clip.w * 0.5 + 0.5) * size.0 as f32;
                    let y = (0.5 - clip.y / clip.w * 0.5) * size.1 as f32;
                    if x < 0.0 || y < 0.0 {
                        continue;
                    }
                    if let Some(&at) = index.get(&(x as u32, y as u32)) {
                        let dist = world.distance(eye);
                        out[at] = Some(out[at].map_or(dist, |o| o.min(dist)));
                    }
                }
            })
            .await?;
        }
        Ok(Some(out))
    }
}

/// Chunks that show whether the cells of `domain` are filled: `ACROSS` points across a cell, or all
/// points where the scan has fewer.
fn solid_nodes(tree: &ScanTree, p: &Placed, domain: &Domain) -> Vec<u32> {
    let (lo, hi, _) = *domain;
    let mut spacing = cell_size(domain).min_element() / ACROSS / p.scale;
    loop {
        let mut out = Vec::new();
        let mut stack = vec![0u32];
        while let Some(i) = stack.pop() {
            let (c, n) = (&tree.chunks[i as usize], &tree.nodes[i as usize]);
            let half = c.size * 0.5;
            let middle = p.rotation * ((Vec3::from(c.origin) + half) * p.scale) + p.translation;
            if middle.distance(middle.clamp(lo, hi)) > half * 3f32.sqrt() * p.scale {
                continue;
            }
            if n.children == 0 || n.spacing <= spacing {
                out.push(i);
            } else {
                stack.extend(n.first..n.first + n.children);
            }
        }
        // The root alone ends this at the latest.
        if out.len() <= SOLID_CHUNKS {
            return out;
        }
        spacing *= 1.5;
    }
}

fn place(s: &ScanSpec, meta: &ScanMeta) -> Placed {
    let (r, t): (DMat3, DVec3) = s.placement(meta.origin);
    Placed {
        rotation: r.as_mat3(),
        translation: t.as_vec3(),
        scale: s.scale as f32,
    }
}

/// The color source to draw with: the entry's, or the next one the scan has data for.
fn color_by(c: ScanColorSpec, meta: &ScanMeta) -> ScanColorBy {
    match c {
        ScanColorSpec::Solid => ScanColorBy::Solid,
        ScanColorSpec::Rgb if meta.has_rgb => ScanColorBy::Rgb,
        ScanColorSpec::Class if meta.has_class => ScanColorBy::Class,
        ScanColorSpec::Rgb | ScanColorSpec::Intensity if meta.has_intensity => ScanColorBy::Intensity,
        _ => ScanColorBy::Height,
    }
}

/// Lowest and highest world z of the scan's bounding box.
fn heights(p: &Placed, meta: &ScanMeta) -> [f32; 2] {
    let (lo, hi) = (Vec3::from(meta.min), Vec3::from(meta.max));
    let z = (0..8).map(|i| {
        let c = Vec3::select(glam::BVec3::new(i & 1 != 0, i & 2 != 0, i & 4 != 0), hi, lo);
        (p.rotation * (c * p.scale) + p.translation).z
    });
    [
        z.clone().fold(f32::INFINITY, f32::min),
        z.fold(f32::NEG_INFINITY, f32::max),
    ]
}

/// What decides which grid cells the scans fill: not their color or visibility.
fn blocks(specs: &[ScanSpec]) -> impl Iterator<Item = impl PartialEq + '_> {
    specs
        .iter()
        .filter(|s| s.obstacle)
        .map(|s| (&s.source, s.at, s.pivot, s.yaw, s.up, s.scale))
}

/// Edges of a cell of a simulation's grid. Domains without a height, say, get a thin one, as in
/// `dt_sim::occupied_cells`.
fn cell_size(domain: &Domain) -> Vec3 {
    let (lo, hi, dims) = *domain;
    (hi - lo).max(Vec3::splat(1e-3)) / Vec3::from(dims.map(|d| d.max(2) as f32))
}

fn smallest_face(cell: Vec3) -> f32 {
    cell.element_product() / cell.max_element()
}

/// Points a cell needs to count as filled: 2% of what a surface with disks of `radius` puts across
/// its smallest face, and at least 3, so that single stray returns block nothing. A scan too coarse
/// to put 6 there needs half of what it does put, and at least 1.
fn min_points(cell: Vec3, radius: f32) -> u32 {
    let full = smallest_face(cell) / (std::f32::consts::PI * radius * radius).max(1e-12);
    (full * 0.02).clamp(3.0, 1000.0).min((full * 0.5).max(1.0)) as u32
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn colors_fall_back_to_what_the_scan_has() {
        let meta = |rgb, intensity| ScanMeta {
            source: String::new(),
            origin: [0.0; 3],
            min: [0.0; 3],
            max: [1.0; 3],
            source_points: 1,
            disks: 1,
            has_rgb: rgb,
            has_intensity: intensity,
            has_class: false,
            intensity_range: [0.0, 1.0],
            median_radius: 0.01,
        };
        assert_eq!(color_by(ScanColorSpec::Rgb, &meta(true, true)), ScanColorBy::Rgb);
        assert_eq!(color_by(ScanColorSpec::Rgb, &meta(false, true)), ScanColorBy::Intensity);
        assert_eq!(color_by(ScanColorSpec::Rgb, &meta(false, false)), ScanColorBy::Height);
        assert_eq!(color_by(ScanColorSpec::Class, &meta(true, true)), ScanColorBy::Height);
        assert_eq!(color_by(ScanColorSpec::Solid, &meta(false, false)), ScanColorBy::Solid);
    }

    #[test]
    fn stray_points_do_not_fill_a_cell() {
        // 10 cm cells, 5 mm disks: 127 disks cover a face.
        assert_eq!(min_points(Vec3::splat(0.1), 0.005), 3);
        assert_eq!(min_points(Vec3::splat(1.0), 0.005), 254);
        assert_eq!(min_points(Vec3::splat(1.0), 0.0), 1000);
        // Points 10 cm apart leave 2 on a 15 cm face, and points 25 cm apart less than one.
        assert_eq!(min_points(Vec3::splat(0.15), 0.06), 1);
        assert_eq!(min_points(Vec3::splat(0.2), 0.15), 1);
    }

    #[test]
    fn a_flat_domain_gets_coarser_chunks_too() {
        let chunk = |size| dt_renderer::ScanChunk {
            size,
            count: 1,
            ..Default::default()
        };
        let node = |spacing, first, children| dt_renderer::ScanNode {
            spacing,
            first,
            children,
        };
        // More leaves on the plane than are read at once.
        let n = SOLID_CHUNKS as u32 + 500;
        let tree = ScanTree {
            id: 0,
            chunks: std::iter::once(chunk(4.0)).chain((0..n).map(|_| chunk(1.0))).collect(),
            nodes: std::iter::once(node(0.1, 1, n))
                .chain((0..n).map(|_| node(0.0, 0, 0)))
                .collect(),
        };
        let p = Placed {
            rotation: Mat3::IDENTITY,
            scale: 1.0,
            translation: Vec3::ZERO,
        };
        let flat = (Vec3::ZERO, Vec3::new(4.0, 4.0, 0.0), [40, 40, 1]);
        assert_eq!(solid_nodes(&tree, &p, &flat), [0]);
    }

    #[test]
    fn only_the_shape_restarts_a_simulation() {
        let spec = |v: serde_json::Value| -> ScanSpec { serde_json::from_value(v).unwrap() };
        let a = [spec(serde_json::json!({ "id": "a", "source": "a", "obstacle": true }))];
        let mut b = a.clone();
        b[0].color = ScanColorSpec::Height;
        b[0].visible = dt_data::ParamValue::Const(0.0);
        assert!(blocks(&a).eq(blocks(&b)));
        b[0].at = [1.0, 0.0, 0.0];
        assert!(!blocks(&a).eq(blocks(&b)));
    }
}
