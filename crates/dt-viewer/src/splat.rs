//! Trained splats of the document (record D9): places the files that `Document.splats` names, hands
//! them to the renderer, and answers what a pick on one hit and where they block particles.

use crate::assets::{Asset, AssetFolder, Library, unique};
use crate::twin::Twin;
use dt_data::SplatSpec;
use dt_io::splat::{CHUNK_SPLATS, CUTOFF, Splat, Splats, sh_words};
use dt_renderer::{Camera, Renderer, SPLAT_CHUNK, SplatBuffers, SplatDraw, SplatHit};
use dt_sim::ObstacleBox;
use glam::{Mat2, Mat3, Vec2, Vec3};

// The renderer holds its own copy of the packed layout.
const _: () = assert!(CHUNK_SPLATS == SPLAT_CHUNK);

/// Splats at least this opaque block particles.
const SOLID_OPACITY: f32 = 0.5;

impl Asset for Splats {
    #[cfg(not(target_arch = "wasm32"))]
    fn open(path: &std::path::Path) -> anyhow::Result<Self> {
        let name = path.file_name().map(|n| n.to_string_lossy().into_owned());
        Splats::from_bytes(&name.unwrap_or_default(), &std::fs::read(path)?)
    }

    #[cfg(target_arch = "wasm32")]
    fn read(name: &str, bytes: &[u8]) -> anyhow::Result<Self> {
        Splats::from_bytes(name, bytes)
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

    /// Follows the document: requests and drops files, takes in loaded ones, and updates the
    /// renderer when a placement or a visibility changed.
    pub fn sync(&mut self, device: &wgpu::Device, queue: &wgpu::Queue, renderer: &mut Renderer, twin: &mut Twin) {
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
            self.files.want(self.specs.iter().map(|s| s.source.as_str()));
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
        if self.stale {
            self.stale = false;
            self.show(device, renderer, true);
        }
    }

    /// Hands the visible splats to the renderer, or none of them with `on` false.
    pub fn show(&mut self, device: &wgpu::Device, renderer: &mut Renderer, on: bool) {
        self.drawn.clear();
        let mut draws = Vec::new();
        for (i, s) in self.specs.iter().enumerate() {
            let Some(Ready { buffers, .. }) = self.files.get(&s.source) else {
                continue;
            };
            if !on || !self.visible[i] {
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
        renderer.set_splats(device, &draws);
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
            "rgb": s.color.to_array().map(|v| (v.clamp(0.0, 1.0) * 255.0).round() as u8),
        }))
    }

    /// Grid cells of a simulation domain that opaque splats of entries marked `obstacle` fill,
    /// hidden ones too.
    pub fn obstacles(&self, lo: Vec3, hi: Vec3, dims: [u32; 3]) -> Vec<ObstacleBox> {
        let step = ((hi - lo) / Vec3::from(dims.map(|d| d.max(2) as f32))).min_element() * 0.5;
        let mut out = Vec::new();
        for s in self.specs.iter().filter(|s| s.obstacle) {
            let Some(Ready { splats, .. }) = self.files.get(&s.source) else {
                continue;
            };
            let p = Placed::new(s);
            let points = (0..splats.splats.len())
                .filter(|i| splats.splats[*i].opacity as f32 / 65535.0 >= SOLID_OPACITY)
                .flat_map(|i| {
                    let s = splats.unpack(i);
                    spread(&s, step / p.scale).map(|q| p.point(q)).collect::<Vec<_>>()
                });
            // Three points: a lone stray splat blocks nothing.
            out.extend(dt_sim::occupied_cells(lo, hi, dims, points, 3));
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
                            color: s.color_from((s.position - eye).normalize()),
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

/// Points at most `step` apart over the splat's two longer axes, out to 1.5 standard deviations.
fn spread(s: &Splat, step: f32) -> impl Iterator<Item = Vec3> + use<> {
    let mut axes = [0, 1, 2].map(|k| (s.scale[k] * 1.5, s.rotation * Vec3::AXES[k]));
    axes.sort_by(|a, b| b.0.total_cmp(&a.0));
    let [(a, along_a), (b, along_b), _] = axes;
    // Capped: a splat larger than the domain would give millions of points.
    let count = |half: f32| ((half / step).ceil() as i32).clamp(0, 64);
    let (na, nb) = (count(a), count(b));
    let center = s.position;
    (-na..=na).flat_map(move |i| {
        (-nb..=nb).map(move |j| {
            let at = |n: i32, of: i32, half: f32| n as f32 / of.max(1) as f32 * half;
            center + along_a * at(i, na, a) + along_b * at(j, nb, b)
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

    #[test]
    fn large_splats_leave_no_gaps() {
        let s = Splat {
            position: Vec3::new(1.0, 2.0, 3.0),
            rotation: Quat::from_rotation_y(0.5),
            scale: Vec3::new(1.0, 0.001, 0.4),
            opacity: 1.0,
            color: Vec3::ONE,
            sh: [Vec3::ZERO; 15],
        };
        let points: Vec<Vec3> = spread(&s, 0.1).collect();
        // 1.5 m and 0.6 m to each side, in steps of at most 0.1 m.
        assert_eq!(points.len(), 31 * 13);
        assert!(
            points
                .iter()
                .all(|p| (s.rotation.inverse() * (*p - s.position)).y.abs() < 1e-5)
        );
        let small = Splat {
            scale: Vec3::splat(1e-4),
            ..s
        };
        assert!(spread(&small, 0.1).all(|p| p.distance(s.position) < 1e-3));
    }
}
