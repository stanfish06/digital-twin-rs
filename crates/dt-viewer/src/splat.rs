//! Trained splats of the document (record D9): places the files that `Document.splats` names, hands
//! them to the renderer, and answers what a pick on one hit and where they block particles.

use crate::assets::{Asset, AssetFolder, Library, unique};
use crate::twin::Twin;
use dt_data::SplatSpec;
use dt_io::splat::{CHUNK_SPLATS, CUTOFF, Splat, Splats, sh_words};
use dt_renderer::{Camera, Renderer, SPLAT_CHUNK, SplatBuffers, SplatDraw, SplatHit, Tier};
use dt_sim::ObstacleBox;
use glam::{Mat2, Mat3, Vec2, Vec3};

// The renderer holds its own copy of the packed layout.
const _: () = assert!(CHUNK_SPLATS == SPLAT_CHUNK);

/// Splats at least this opaque block particles.
const SOLID_OPACITY: f32 = 0.5;
/// A grid cell is solid when splats in it cover this share of its smallest face. A lone stray splat
/// covers less.
const SOLID_SHARE: f32 = 0.1;

impl Asset for Splats {
    #[cfg(not(target_arch = "wasm32"))]
    fn open(path: &std::path::Path) -> anyhow::Result<Self> {
        let name = path.file_name().map(|n| n.to_string_lossy().into_owned());
        Splats::from_bytes(&name.unwrap_or_default(), &std::fs::read(path)?)
    }

    #[cfg(target_arch = "wasm32")]
    async fn fetch(url: String, name: String) -> anyhow::Result<Self> {
        let bytes = g1_common::web::fetch_bytes(&url).await.map_err(anyhow::Error::msg)?;
        Splats::from_bytes(&name, &bytes)
    }
}

struct Ready {
    splats: Splats,
    buffers: SplatBuffers,
}

/// An entry's placement in the renderer's numbers.
struct Placed {
    rotation: Mat3,
    translation: Vec3,
    scale: f32,
}

impl Placed {
    fn new(s: &SplatSpec) -> Self {
        let (r, t) = s.placement();
        Self {
            rotation: r.as_mat3(),
            translation: t.as_vec3(),
            scale: s.scale as f32,
        }
    }

    fn point(&self, p: Vec3) -> Vec3 {
        self.rotation * (p * self.scale) + self.translation
    }
}

pub struct SplatManager {
    files: Library<Splats, Ready>,
    /// The document's entries, and those of them that are used: the first of each id.
    given: Vec<SplatSpec>,
    specs: Vec<SplatSpec>,
    visible: Vec<bool>,
    /// Index in `specs` of each placement the renderer draws.
    drawn: Vec<usize>,
    stale: bool,
    revision: u64,
}

impl SplatManager {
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

    pub fn loading(&self) -> bool {
        self.files.loading()
    }

    /// Splats that block particles are still loading.
    pub fn obstacles_loading(&self) -> bool {
        self.specs
            .iter()
            .any(|s| s.obstacle && self.files.is_loading(&s.source))
    }

    /// Changes whenever `obstacles` would.
    pub fn revision(&self) -> u64 {
        self.revision
    }

    /// Follows the document: requests and drops files and takes in loaded ones. Returns whether the
    /// renderer needs the draws again, because a placement or a visibility changed.
    pub fn sync(&mut self, device: &wgpu::Device, queue: &wgpu::Queue, tier: Tier, twin: &mut Twin) -> bool {
        // (id, splats) to report as `splat/<id>/loaded` and `count`.
        let mut news: Vec<(String, usize)> = Vec::new();
        let changed = self.given != twin.world.document.splats;
        if changed {
            self.given = twin.world.document.splats.clone();
            let specs = unique(&self.given, |s| &s.id);
            if !blocks(&self.specs).eq(blocks(&specs)) {
                self.revision += 1;
            }
            let gone = self.specs.iter().filter(|a| specs.iter().all(|b| a.id != b.id));
            news.extend(gone.map(|s| (s.id.clone(), 0)));
            self.specs = specs;
            self.files.want(self.specs.iter().map(|s| s.source.as_str()), tier);
            self.stale = true;
        }
        let arrived = self.files.poll(|name, splats| {
            log::info!(
                "splats {name}: {} splats, {} chunks",
                splats.splats.len(),
                splats.chunks.len()
            );
            let buffers = upload(device, queue, &splats);
            Ready { splats, buffers }
        });
        if !arrived.is_empty() {
            self.stale = true;
            if self.specs.iter().any(|s| s.obstacle && arrived.contains(&s.source)) {
                self.revision += 1;
            }
        }
        for s in self.specs.iter().filter(|s| changed || arrived.contains(&s.source)) {
            let count = self.files.get(&s.source).map_or(0, |f| f.splats.splats.len());
            news.push((s.id.clone(), count));
        }
        if !news.is_empty() {
            let signals: Vec<(String, f64)> = news
                .into_iter()
                .flat_map(|(id, n)| {
                    [
                        (format!("splat/{id}/loaded"), (n > 0) as u8 as f64),
                        (format!("splat/{id}/count"), n as f64),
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
        std::mem::take(&mut self.stale)
    }

    /// The visible splats, for the renderer. Picks count them in this order.
    pub fn draws(&mut self) -> Vec<SplatDraw<'_>> {
        self.drawn.clear();
        let mut draws = Vec::new();
        for (i, s) in self.specs.iter().enumerate() {
            let Some(Ready { buffers, .. }) = self.files.get(&s.source) else {
                continue;
            };
            if !self.visible[i] {
                continue;
            }
            let p = Placed::new(s);
            draws.push(SplatDraw {
                buffers,
                rotation: p.rotation,
                scale: p.scale,
                translation: p.translation,
            });
            self.drawn.push(i);
        }
        draws
    }

    /// Placements in the last `draws`.
    pub fn drawn(&self) -> usize {
        self.drawn.len()
    }

    /// The `dt.splat.click` event data of a pick.
    pub fn describe(&self, hit: &SplatHit) -> Option<serde_json::Value> {
        let spec = &self.specs[*self.drawn.get(hit.draw)?];
        let splats = &self.files.get(&spec.source)?.splats;
        let i = hit.splat as usize;
        // Position of the splat in the source file.
        let index = *splats.source.get(i)?;
        let s = splats.unpack(i);
        Some(serde_json::json!({
            "splats": spec.id,
            "source": spec.source,
            "splat": index,
            "source_position": s.position.to_array(),
            "position": Placed::new(spec).point(s.position).to_array(),
            // Where the click meets the splats, which can lie beside this one's center.
            "hit": hit.position.to_array(),
            "opacity": s.opacity,
            "rgb": splats.display(s.color).to_array().map(|v| (v.clamp(0.0, 1.0) * 255.0).round() as u8),
        }))
    }

    /// Grid cells of a simulation domain that opaque splats of entries marked `obstacle` fill,
    /// hidden ones too.
    pub fn obstacles(&self, lo: Vec3, hi: Vec3, dims: [u32; 3]) -> Vec<ObstacleBox> {
        let cell = (hi - lo) / Vec3::from(dims.map(|d| d.max(2) as f32));
        let (step, face) = (cell.min_element() * 0.5, cell.element_product() / cell.max_element());
        let (middle, radius) = ((lo + hi) * 0.5, (hi - lo).length() * 0.5);
        let mut out = Vec::new();
        for s in self.specs.iter().filter(|s| s.obstacle) {
            let Some(Ready { splats, .. }) = self.files.get(&s.source) else {
                continue;
            };
            let p = Placed::new(s);
            let near = p.rotation.transpose() * (middle - p.translation) / p.scale;
            let points = (0..splats.splats.len())
                .filter(|i| splats.splats[*i].opacity as f32 / 65535.0 >= SOLID_OPACITY)
                .flat_map(|i| spread(&splats.unpack(i), step / p.scale, near, radius / p.scale))
                .map(|(q, area)| (p.point(q), area * p.scale * p.scale));
            out.extend(dt_sim::occupied_cells(lo, hi, dims, points, SOLID_SHARE * face));
        }
        out
    }

    /// What `-splat.json` says about the loaded splats.
    pub fn report(&self, renderer: &Renderer) -> serde_json::Value {
        let entries: Vec<_> = self
            .specs
            .iter()
            .enumerate()
            .map(|(i, s)| {
                let splats = self.files.get(&s.source).map(|f| &f.splats);
                serde_json::json!({
                    "id": s.id, "source": s.source, "state": self.files.state(&s.source),
                    "visible": self.visible.get(i), "obstacle": s.obstacle,
                    "splats": splats.map_or(0, |s| s.splats.len()),
                    "source_splats": splats.map_or(0, |s| s.source_count),
                    "degree": splats.map_or(0, |s| s.degree),
                })
            })
            .collect();
        let st = renderer.splat_stats();
        serde_json::json!({
            "splats": entries,
            "drawn_splats": st.drawn_splats,
            "drawn_chunks": st.drawn_chunks,
            "chunks": st.chunks,
        })
    }

    /// Blends every visible splat over `pixels` on the CPU: a reference for what the renderer
    /// shows there. `behind` is the depth of the scene in each pixel, in meters along the view.
    pub fn reference(
        &self,
        cam: &Camera,
        size: (u32, u32),
        pixels: &[(u32, u32)],
        behind: &[Option<f32>],
    ) -> Vec<Reference> {
        let forward = (cam.target - cam.eye).normalize();
        let right = forward.cross(cam.up()).normalize();
        // Rows of world to camera: x right, y down, z forward.
        let to_camera = Mat3::from_cols(right, forward.cross(right), forward).transpose();
        let focal = size.1 as f32 / (2.0 * (cam.fov_y_deg.to_radians() * 0.5).tan());
        let middle = Vec2::new(size.0 as f32, size.1 as f32) * 0.5;
        let mut layers: Vec<Vec<Layer>> = pixels.iter().map(|_| Vec::new()).collect();
        for (draw, i) in self.drawn.iter().enumerate() {
            let spec = &self.specs[*i];
            let Some(Ready { splats, .. }) = self.files.get(&spec.source) else {
                continue;
            };
            let p = Placed::new(spec);
            let eye = p.rotation.transpose() * (cam.eye - p.translation) / p.scale;
            for i in 0..splats.splats.len() {
                let s = splats.unpack(i);
                let world = p.point(s.position);
                let v = to_camera * (world - cam.eye);
                if v.z <= 0.05 {
                    continue;
                }
                // Covariance in camera space, then through the projection's derivative.
                let axes =
                    to_camera * p.rotation * Mat3::from_quat(s.rotation) * Mat3::from_diagonal(s.scale * p.scale);
                let cov = axes * axes.transpose();
                // Ellipsoids outside the view, as the renderer leaves them out.
                let outside = |k: usize| {
                    let edge = middle[k] / focal;
                    let n = Vec3::AXES[k] * v[k].signum() - Vec3::Z * edge;
                    v.dot(n) > CUTOFF * n.dot(cov * n).max(0.0).sqrt() + 2.0 * v.z / focal
                };
                if outside(0) || outside(1) {
                    continue;
                }
                let j = [Vec3::new(1.0, 0.0, -v.x / v.z), Vec3::new(0.0, 1.0, -v.y / v.z)].map(|r| r * (focal / v.z));
                let at = |a: usize, b: usize| j[a].dot(cov * j[b]);
                let blurred = Mat2::from_cols(Vec2::new(at(0, 0) + 0.3, at(0, 1)), Vec2::new(at(0, 1), at(1, 1) + 0.3));
                let mut opacity = s.opacity;
                if splats.antialiased {
                    let sharp = at(0, 0) * at(1, 1) - at(0, 1) * at(0, 1);
                    opacity *= (sharp.max(0.0) / blurred.determinant()).sqrt();
                }
                let inverse = blurred.inverse();
                let center = middle + Vec2::new(v.x, v.y) * (focal / v.z);
                let reach = CUTOFF * Vec2::new(blurred.x_axis.x, blurred.y_axis.y).sqrt();
                for ((pixel, behind), layers) in pixels.iter().zip(behind).zip(&mut layers) {
                    let d = Vec2::new(pixel.0 as f32 + 0.5, pixel.1 as f32 + 0.5) - center;
                    if d.abs().cmpgt(reach).any() {
                        continue;
                    }
                    let r2 = d.dot(inverse * d);
                    let alpha = opacity * (-0.5 * r2).exp();
                    if r2 <= CUTOFF * CUTOFF && alpha >= 1.0 / 255.0 {
                        layers.push(Layer {
                            hidden: behind.is_some_and(|b| v.z > b),
                            distance: v.length(),
                            depth: v.z,
                            alpha,
                            color: splats.display(s.color_from((s.position - eye).normalize())),
                            splat: (draw, i as u32),
                        });
                    }
                }
            }
        }
        layers
            .into_iter()
            .map(|mut layers| {
                layers.sort_by(|a, b| a.distance.total_cmp(&b.distance));
                let mut out = Reference {
                    hidden: layers.iter().filter(|l| l.hidden).count(),
                    ..Default::default()
                };
                let mut through = 1.0;
                for l in layers.iter().filter(|l| !l.hidden) {
                    let weight = l.alpha * through;
                    out.color += l.color * weight;
                    out.depth += l.depth * weight;
                    out.weights.push((l.splat, weight));
                    through *= 1.0 - l.alpha;
                }
                out.alpha = 1.0 - through;
                out.depth /= out.alpha.max(1e-6);
                out
            })
            .collect()
    }
}

struct Layer {
    /// The scene is in front of it.
    hidden: bool,
    distance: f32,
    depth: f32,
    alpha: f32,
    color: Vec3,
    splat: (usize, u32),
}

/// What a pixel should show, from `SplatManager::reference`.
#[derive(Clone, Debug, Default)]
pub struct Reference {
    pub alpha: f32,
    /// Display color times alpha.
    pub color: Vec3,
    /// Mean depth in meters along the view.
    pub depth: f32,
    /// Splats over the pixel that the scene hides.
    pub hidden: usize,
    /// What each splat adds to the pixel: (placement, place in its buffers) as in `SplatHit`.
    pub weights: Vec<((usize, u32), f32)>,
}

fn upload(device: &wgpu::Device, queue: &wgpu::Queue, s: &Splats) -> SplatBuffers {
    let mut buffers = SplatBuffers::new(device, s.chunks.len(), s.degree, s.antialiased, s.linear);
    let words = sh_words(s.degree);
    for (k, c) in s.chunks.iter().enumerate() {
        let range = c.first as usize..(c.first + c.count) as usize;
        buffers.write_chunk(
            queue,
            k,
            bytemuck::cast_slice(&s.splats[range.clone()]),
            &s.sh[range.start * words..range.end * words],
            (Vec3::from(c.min), Vec3::from(c.max)),
        );
    }
    buffers
}

/// Points at most `step` apart over the splat's two longer axes, out to 1.5 standard deviations, each
/// with the area it stands for. Leaves out most of those farther than `radius` from `near`.
fn spread(s: &Splat, step: f32, near: Vec3, radius: f32) -> impl Iterator<Item = (Vec3, f32)> + use<> {
    let mut axes = [0, 1, 2].map(|k| (s.scale[k] * 1.5, s.rotation * Vec3::AXES[k]));
    axes.sort_by(|a, b| b.0.total_cmp(&a.0));
    let [a, b, thin] = axes;
    let center = s.position;
    let reach = radius + thin.0;
    let beside = ((near - center).dot(thin.1)).abs() > reach;
    // (points, those of them within reach) along an axis. Points sit in the middle of equal parts.
    let along = |(half, axis): (f32, Vec3)| {
        let n = (2.0 * half / step).ceil().max(1.0);
        let place = |v: f32| ((v / half.max(1e-12) + 1.0) * 0.5 * n).clamp(0.0, n);
        let c = (near - center).dot(axis);
        let range = place(c - reach).floor() as u32..place(c + reach).ceil() as u32;
        (n, if beside { 0..0 } else { range })
    };
    let ((na, ia), (nb, ib)) = (along(a), along(b));
    let area = (2.0 * a.0 / na) * (2.0 * b.0 / nb);
    let at = |i: u32, n: f32| (i as f32 + 0.5) / n * 2.0 - 1.0;
    ia.flat_map(move |i| {
        ib.clone().filter_map(move |j| {
            let (u, v) = (at(i, na), at(j, nb));
            let p = center + a.1 * (u * a.0) + b.1 * (v * b.0);
            (u * u + v * v <= 1.0).then_some((p, area))
        })
    })
}

/// What decides which grid cells the splats fill: not their visibility.
fn blocks(specs: &[SplatSpec]) -> impl Iterator<Item = impl PartialEq + '_> {
    specs
        .iter()
        .filter(|s| s.obstacle)
        .map(|s| (&s.source, s.at, s.pivot, s.yaw, s.up, s.scale))
}

#[cfg(test)]
mod tests {
    use super::*;
    use glam::Quat;

    const FLOOR: Splat = Splat {
        position: Vec3::new(1.0, 1.0, 0.5),
        rotation: Quat::IDENTITY,
        scale: Vec3::new(9.0, 7.0, 0.001),
        opacity: 1.0,
        color: Vec3::ONE,
        sh: [Vec3::ZERO; 15],
    };

    fn cells(splats: &[Splat]) -> usize {
        let (lo, hi) = (Vec3::ZERO, Vec3::splat(2.0));
        let points = splats.iter().flat_map(|s| spread(s, 0.1, Vec3::ONE, hi.length() * 0.5));
        dt_sim::occupied_cells(lo, hi, [10; 3], points, SOLID_SHARE * 0.04).len()
    }

    #[test]
    fn a_large_splat_fills_its_layer_of_cells() {
        assert_eq!(cells(&[FLOOR]), 100);
        // Only the points near the domain are made.
        assert!(spread(&FLOOR, 0.1, Vec3::ONE, 1.8).count() < 2000);
        let far = Splat {
            position: Vec3::new(1.0, 1.0, 50.0),
            ..FLOOR
        };
        assert_eq!(spread(&far, 0.1, Vec3::ONE, 1.8).count(), 0);
    }

    #[test]
    fn stray_splats_fill_nothing_and_many_small_ones_do() {
        let small = |x: f32, y: f32| Splat {
            position: Vec3::new(x, y, 0.5),
            scale: Vec3::new(0.01, 0.01, 0.001),
            ..FLOOR
        };
        assert_eq!(cells(&[small(1.05, 1.05)]), 0);
        let patch: Vec<Splat> = (0..100)
            .map(|i| small(1.01 + (i % 10) as f32 * 0.02, 1.01 + (i / 10) as f32 * 0.02))
            .collect();
        assert_eq!(cells(&patch), 1);
    }
}
