//! Scans of the document (record D45): loads the point clouds that `Document.scans` names, places
//! them, hands them to the renderer, and answers what a pick on one hit and where they block
//! particles.
//!
//! The document comes from a runtime and only names files; the folder they lie in is the viewer's
//! own setting, and names that lead out of it are refused.

use crate::twin::Twin;
#[cfg(not(target_arch = "wasm32"))]
use anyhow::Context;
use dt_data::{ScanColorSpec, ScanSpec};
use dt_io::{Scan, ScanMeta};
use dt_renderer::{Renderer, SCAN_CHUNK_DISKS, ScanBuffers, ScanColorBy, ScanDraw, ScanHit, Tier};
use dt_sim::ObstacleBox;
use glam::{DMat3, DVec3, Mat3, Mat4, Vec3};
use std::collections::HashMap;
use std::sync::mpsc::{Receiver, Sender, channel};

// The renderer holds its own copy of the packed layout.
const _: () = assert!(dt_io::CHUNK_DISKS == SCAN_CHUNK_DISKS);
const _: () = assert!(size_of::<dt_io::ScanChunk>() == size_of::<dt_renderer::ScanChunk>());

/// Where scan files are.
#[derive(Clone, Debug, Default)]
pub enum ScanFolder {
    /// Nowhere: scans in a document are reported and not drawn.
    #[default]
    None,
    /// A directory. Files other than `.dtscan` are converted when they load.
    #[cfg(not(target_arch = "wasm32"))]
    Dir(std::path::PathBuf),
    /// A URL that holds `.dtscan` files.
    #[cfg(target_arch = "wasm32")]
    Url(String),
}

enum File {
    Loading,
    Ready { scan: Scan, buffers: ScanBuffers },
    Failed(String),
}

type Loaded = (String, Result<Scan, String>);

/// An entry's placement in the renderer's numbers.
struct Placed {
    rotation: Mat3,
    translation: Vec3,
    scale: f32,
}

pub struct ScanManager {
    folder: ScanFolder,
    /// The document's entries, and those of them that are used: the first of each id.
    given: Vec<ScanSpec>,
    specs: Vec<ScanSpec>,
    visible: Vec<bool>,
    files: HashMap<String, File>,
    inbox: (Sender<Loaded>, Receiver<Loaded>),
    /// Index in `specs` of each placement the renderer draws.
    drawn: Vec<usize>,
    stale: bool,
    revision: u64,
}

impl ScanManager {
    pub fn new(folder: ScanFolder) -> Self {
        Self {
            folder,
            given: Vec::new(),
            specs: Vec::new(),
            visible: Vec::new(),
            files: HashMap::new(),
            inbox: channel(),
            drawn: Vec::new(),
            stale: false,
            revision: 0,
        }
    }

    pub fn is_empty(&self) -> bool {
        self.specs.is_empty()
    }

    pub fn loading(&self) -> bool {
        self.files.values().any(|f| matches!(f, File::Loading))
    }

    /// A scan that blocks particles is still loading.
    pub fn obstacles_loading(&self) -> bool {
        self.specs
            .iter()
            .any(|s| s.obstacle && matches!(self.files.get(&s.source), Some(File::Loading)))
    }

    /// Changes whenever `obstacles` would.
    pub fn revision(&self) -> u64 {
        self.revision
    }

    /// Follows the document: requests and drops files, takes in loaded ones, and updates the
    /// renderer when a placement, a color or a visibility changed.
    pub fn sync(&mut self, device: &wgpu::Device, renderer: &mut Renderer, twin: &mut Twin) {
        // (id, disks) to report as `scan/<id>/loaded` and `points`.
        let mut news: Vec<(String, usize)> = Vec::new();
        let changed = self.given != twin.world.document.scans;
        if changed {
            self.given = twin.world.document.scans.clone();
            let specs = unique(&self.given);
            if !blocks(&self.specs).eq(blocks(&specs)) {
                self.revision += 1;
            }
            let gone = self.specs.iter().filter(|a| specs.iter().all(|b| a.id != b.id));
            news.extend(gone.map(|s| (s.id.clone(), 0)));
            self.specs = specs;
            // A file that failed gets another try: it may be there now.
            self.files
                .retain(|name, f| !matches!(f, File::Failed(_)) && self.specs.iter().any(|s| s.source == *name));
            for s in &self.specs {
                if !self.files.contains_key(&s.source) {
                    self.files.insert(s.source.clone(), File::Loading);
                    let tx = self.inbox.0.clone();
                    if renderer.tier() == Tier::Core {
                        request(&self.folder, &s.source, tx);
                    } else {
                        let _ = tx.send((s.source.clone(), Err("scans are not drawn with WebGL2".into())));
                    }
                }
            }
            self.stale = true;
        }
        let mut arrived = Vec::new();
        while let Ok((name, result)) = self.inbox.1.try_recv() {
            // The document can have changed while the file loaded.
            let Some(slot) = self.files.get_mut(&name) else {
                continue;
            };
            *slot = match result {
                Ok(scan) => {
                    log::info!("scan {name}: {} disks, {} chunks", scan.disks.len(), scan.chunks.len());
                    let buffers = ScanBuffers::new(
                        device,
                        bytemuck::cast_slice(&scan.disks),
                        bytemuck::cast_slice(&scan.chunks),
                    );
                    File::Ready { scan, buffers }
                }
                Err(e) => {
                    log::error!("scan {name}: {e}");
                    File::Failed(e)
                }
            };
            arrived.push(name);
        }
        if !arrived.is_empty() {
            self.stale = true;
            if self.specs.iter().any(|s| s.obstacle && arrived.contains(&s.source)) {
                self.revision += 1;
            }
        }
        for s in self.specs.iter().filter(|s| changed || arrived.contains(&s.source)) {
            let points = match self.files.get(&s.source) {
                Some(File::Ready { scan, .. }) => scan.disks.len(),
                _ => 0,
            };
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
    }

    /// Hands the visible scans to the renderer, or none of them with `on` false.
    pub fn show(&mut self, device: &wgpu::Device, renderer: &mut Renderer, on: bool) {
        self.drawn.clear();
        let mut draws = Vec::new();
        for (i, s) in self.specs.iter().enumerate() {
            let Some(File::Ready { scan, buffers }) = self.files.get(&s.source) else {
                continue;
            };
            if !on || !self.visible[i] {
                continue;
            }
            let p = place(s, &scan.meta);
            let color_by = color_by(s.color, &scan.meta);
            draws.push(ScanDraw {
                buffers,
                rotation: p.rotation,
                scale: p.scale,
                translation: p.translation,
                color_by,
                range: s.range.unwrap_or_else(|| match color_by {
                    ScanColorBy::Height => heights(&p, &scan.meta),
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
        let Some(File::Ready { scan, .. }) = self.files.get(&spec.source) else {
            return None;
        };
        let i = hit.disk as usize;
        let disk = scan.disk(i)?;
        let p = place(spec, &scan.meta);
        let mut v = serde_json::json!({
            "scan": spec.id,
            "source": spec.source,
            // Position of the point in the source file, and its coordinates there.
            "point": scan.source_index[i],
            "source_position": scan.source_position(i)?,
            "position": (p.rotation * (disk.position * p.scale) + p.translation).to_array(),
            "normal": (p.rotation * disk.normal).to_array(),
        });
        if scan.meta.has_rgb {
            v["rgb"] = serde_json::json!(disk.rgb);
        }
        if scan.meta.has_intensity {
            let [lo, hi] = scan.meta.intensity_range;
            v["intensity"] = serde_json::json!(lo + (hi - lo) * disk.intensity as f32 / 255.0);
        }
        if scan.meta.has_class {
            v["class"] = serde_json::json!(disk.class);
        }
        Some(v)
    }

    /// Grid cells of a simulation domain that scans marked `obstacle` fill. Hidden scans count
    /// too: hiding one is a matter of view, and the air must not change with it.
    pub fn obstacles(&self, lo: Vec3, hi: Vec3, dims: [u32; 3]) -> Vec<ObstacleBox> {
        let mut out = Vec::new();
        for s in self.specs.iter().filter(|s| s.obstacle) {
            let Some(File::Ready { scan, .. }) = self.files.get(&s.source) else {
                continue;
            };
            let p = place(s, &scan.meta);
            let m = p.rotation * p.scale;
            let points = scan
                .chunks
                .iter()
                .zip(scan.disks.chunks(dt_io::CHUNK_DISKS))
                .flat_map(|(c, disks)| {
                    let (origin, step) = (Vec3::from(c.origin), c.size / 65535.0);
                    disks.iter().map(move |d| {
                        let q = [d.0[0] & 0xffff, d.0[0] >> 16, d.0[1] & 0xffff].map(|v| v as f32);
                        m * (origin + Vec3::from(q) * step) + p.translation
                    })
                });
            let cell = (hi - lo) / Vec3::from(dims.map(|d| d.max(2) as f32));
            let radius = scan.meta.median_radius * p.scale;
            // Radii are 0.6 point spacings.
            if radius / 0.6 > cell.min_element() {
                log::warn!(
                    "scan {}: its points lie {:.2} m apart, wider than the {:.2} m cells of the simulation; \
                     particles will pass between them",
                    s.id,
                    radius / 0.6,
                    cell.min_element()
                );
            }
            out.extend(dt_sim::occupied_cells(lo, hi, dims, points, min_points(cell, radius)));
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
                let (state, disks, points) = match self.files.get(&s.source) {
                    Some(File::Ready { scan, .. }) => ("ready", scan.disks.len(), scan.meta.source_points),
                    Some(File::Failed(e)) => (e.as_str(), 0, 0),
                    _ => ("loading", 0, 0),
                };
                serde_json::json!({
                    "id": s.id, "source": s.source, "state": state, "visible": self.visible.get(i),
                    "disks": disks, "source_points": points, "obstacle": s.obstacle,
                })
            })
            .collect();
        let st = renderer.scan_stats();
        serde_json::json!({
            "scans": scans,
            "drawn_disks": st.drawn_disks,
            "drawn_chunks": st.drawn_chunks,
            "chunks": st.chunks,
        })
    }

    /// Distance from `eye` to the nearest disk center inside each of `pixels`, over every disk of
    /// the visible scans on the CPU: a reference for what the renderer shows there.
    pub fn nearest(&self, view_proj: Mat4, eye: Vec3, size: (u32, u32), pixels: &[(u32, u32)]) -> Vec<Option<f32>> {
        let index: HashMap<(u32, u32), usize> = pixels.iter().enumerate().map(|(i, p)| (*p, i)).collect();
        let mut out = vec![None::<f32>; pixels.len()];
        for i in &self.drawn {
            let s = &self.specs[*i];
            let Some(File::Ready { scan, .. }) = self.files.get(&s.source) else {
                continue;
            };
            let p = place(s, &scan.meta);
            for d in (0..scan.disks.len()).filter_map(|i| scan.disk(i)) {
                let world = p.rotation * (d.position * p.scale) + p.translation;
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
        }
        out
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

/// The entries to use: ids name signals and events, so a second entry with the same one is dropped.
fn unique(given: &[ScanSpec]) -> Vec<ScanSpec> {
    let mut out: Vec<ScanSpec> = Vec::with_capacity(given.len());
    for s in given {
        if out.iter().any(|o| o.id == s.id) {
            log::error!("scan {}: a second entry has this id and is ignored", s.id);
        } else {
            out.push(s.clone());
        }
    }
    out
}

/// What decides which grid cells the scans fill: not their color or visibility.
fn blocks(specs: &[ScanSpec]) -> impl Iterator<Item = impl PartialEq + '_> {
    specs
        .iter()
        .filter(|s| s.obstacle)
        .map(|s| (&s.source, s.at, s.pivot, s.yaw, s.up, s.scale))
}

/// Points a cell needs to count as filled: 2% of what a surface with disks of `radius` puts across
/// its smallest face, and at least 3, so that single stray returns block nothing. A scan too coarse
/// to put 6 there needs half of what it does put, and at least 1.
fn min_points(cell: Vec3, radius: f32) -> u32 {
    let face = (cell.x * cell.y).min(cell.y * cell.z).min(cell.x * cell.z);
    let full = face / (std::f32::consts::PI * radius * radius).max(1e-12);
    (full * 0.02).clamp(3.0, 1000.0).min((full * 0.5).max(1.0)) as u32
}

/// Refuses names that lead out of the scan folder. URL parsers drop tabs, line breaks and outer
/// spaces, so `.\t.` would be `..` in the browser.
fn check_name(name: &str) -> Result<(), String> {
    let plain = |part: &str| {
        !["", ".", ".."].contains(&part)
            && part == part.trim()
            && !part.contains(|c: char| c.is_control() || "\\:?#%".contains(c))
    };
    if name.split('/').all(plain) {
        Ok(())
    } else {
        Err(format!("{name:?} is not a plain path below the scan folder"))
    }
}

/// The file `name` in `dir`. Links are followed, but not out of `dir`.
#[cfg(not(target_arch = "wasm32"))]
fn find(dir: &std::path::Path, name: &str) -> anyhow::Result<std::path::PathBuf> {
    let dir = dir
        .canonicalize()
        .with_context(|| format!("scan folder {}", dir.display()))?;
    let path = dir.join(name).canonicalize()?;
    anyhow::ensure!(path.starts_with(&dir), "it is a link that leads out of the scan folder");
    Ok(path)
}

/// Loads `name` in the background and sends the result to `tx`.
fn request(folder: &ScanFolder, name: &str, tx: Sender<Loaded>) {
    let name = name.to_owned();
    if let Err(e) = check_name(&name) {
        let _ = tx.send((name, Err(e)));
        return;
    }
    match folder {
        ScanFolder::None => {
            let _ = tx.send((name, Err("this viewer has no scan folder".into())));
        }
        #[cfg(not(target_arch = "wasm32"))]
        ScanFolder::Dir(dir) => {
            let dir = dir.clone();
            std::thread::spawn(move || {
                // A reader that panics on a damaged file must not leave the scan loading forever.
                let load = || dt_io::open(&find(&dir, &name)?, &dt_io::FitOptions::default());
                let result = std::panic::catch_unwind(load)
                    .unwrap_or_else(|_| Err(anyhow::anyhow!("the reader failed on this file")))
                    .map_err(|e| format!("{e:#}"));
                let _ = tx.send((name, result));
            });
        }
        #[cfg(target_arch = "wasm32")]
        ScanFolder::Url(base) => {
            let url = format!("{base}/{name}");
            wasm_bindgen_futures::spawn_local(async move {
                let result = match g1_common::web::fetch_bytes(&url).await {
                    Ok(bytes) => Scan::from_bytes(&bytes).map_err(|e| format!("{e:#}")),
                    Err(e) => Err(format!("{e}")),
                };
                let _ = tx.send((name, result));
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_stay_in_the_folder() {
        for ok in ["room.dtscan", "tls-smf/stage 2.e57", "a/b/c.laz"] {
            assert!(check_name(ok).is_ok(), "{ok}");
        }
        for bad in [
            "",
            "/etc/passwd",
            "../a",
            "a/../../b",
            "a//b",
            "./a",
            "C:/a",
            "a\\..\\b",
            "%2e%2e/a",
            "a?b",
            ".\t./x.dtscan",
            ".. ",
            "a/ ../b",
        ] {
            assert!(check_name(bad).is_err(), "{bad}");
        }
    }

    #[cfg(unix)]
    #[test]
    fn links_do_not_lead_out_of_the_folder() {
        use std::os::unix::fs::symlink;
        let root = std::env::temp_dir().join(format!("dt-viewer-{}-links", std::process::id()));
        let scans = root.join("scans");
        std::fs::create_dir_all(scans.join("site")).unwrap();
        std::fs::write(root.join("secret.ply"), "").unwrap();
        std::fs::write(scans.join("site/a.ply"), "").unwrap();
        symlink(root.join("secret.ply"), scans.join("file.ply")).unwrap();
        symlink(&root, scans.join("up")).unwrap();
        symlink(scans.join("site"), scans.join("latest")).unwrap();
        // The folder itself may be a link.
        symlink(&scans, root.join("link")).unwrap();
        let found = ["site/a.ply", "latest/a.ply", "file.ply", "up/secret.ply", "missing.ply"]
            .map(|name| find(&root.join("link"), name).is_ok());
        std::fs::remove_dir_all(&root).unwrap();
        assert_eq!(found, [true, true, false, false, false]);
    }

    #[test]
    fn colors_fall_back_to_what_the_scan_has() {
        let meta = |rgb, intensity| ScanMeta {
            source: String::new(),
            origin: [0.0; 3],
            min: [0.0; 3],
            max: [1.0; 3],
            source_points: 1,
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
    fn only_the_shape_restarts_a_simulation() {
        let spec = |v: serde_json::Value| -> ScanSpec { serde_json::from_value(v).unwrap() };
        let a = [spec(serde_json::json!({ "id": "a", "source": "a", "obstacle": true }))];
        let mut b = a.clone();
        b[0].color = ScanColorSpec::Height;
        b[0].visible = dt_data::ParamValue::Const(0.0);
        assert!(blocks(&a).eq(blocks(&b)));
        b[0].at = [1.0, 0.0, 0.0];
        assert!(!blocks(&a).eq(blocks(&b)));
        assert_eq!(unique(&[a[0].clone(), b[0].clone()]), a);
    }
}
