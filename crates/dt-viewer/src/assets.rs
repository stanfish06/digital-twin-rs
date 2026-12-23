//! Files that a document names: scans, splats and site maps. Loads them in the background from the viewer's own
//! folder, hands them and the live layers to the renderer, and answers what a pick hit and where
//! files block particles.
//!
//! The document comes from a runtime and only names files; names that lead out of the folder are
//! refused.

use crate::layer::{LayerManager, PER_FRAME};
use crate::map::MapManager;
use crate::scan::{Domain, ScanManager};
use crate::splat::SplatManager;
use crate::twin::Twin;
#[cfg(not(target_arch = "wasm32"))]
use anyhow::Context;
use dt_renderer::{Pick, Renderer, SplatHit, Tier};
use dt_sim::ObstacleBox;
use glam::Vec3;
use std::collections::HashMap;
use std::sync::mpsc::{Receiver, Sender, channel};

/// Where scan and splat files are.
#[derive(Clone, Debug, Default)]
pub enum AssetFolder {
    /// Nowhere: files in a document are reported and not drawn.
    #[default]
    None,
    /// A directory. Point clouds other than `.dtscan` are converted when they load.
    #[cfg(not(target_arch = "wasm32"))]
    Dir(std::path::PathBuf),
    /// A URL that holds `.dtscan` and splat files. Large scans need a server that sends parts of files
    /// (HTTP ranges).
    #[cfg(target_arch = "wasm32")]
    Url(String),
}

/// A kind of file that a [`Library`] can load.
pub(crate) trait Asset: Sized + Send + 'static {
    #[cfg(not(target_arch = "wasm32"))]
    fn open(path: &std::path::Path) -> anyhow::Result<Self>;
    #[cfg(target_arch = "wasm32")]
    fn fetch(url: String, name: String) -> impl Future<Output = anyhow::Result<Self>>;
}

enum File<T> {
    /// The request whose result counts: a file can be dropped and named again while it loads.
    Loading(u64),
    Ready(T),
    Failed(String),
}

/// File name, number of the request, result.
type Loaded<R> = (String, u64, Result<R, String>);

/// The files of one kind that the document names. `R` is what the reader returns, `T` what the
/// viewer keeps of it.
pub(crate) struct Library<R, T> {
    folder: AssetFolder,
    files: HashMap<String, File<T>>,
    inbox: (Sender<Loaded<R>>, Receiver<Loaded<R>>),
    requests: u64,
}

impl<R: Asset, T> Library<R, T> {
    pub fn new(folder: AssetFolder) -> Self {
        Self {
            folder,
            files: HashMap::new(),
            inbox: channel(),
            requests: 0,
        }
    }

    /// Requests the files that are not here yet and returns those not in `names`, which it drops. A
    /// file that failed gets another try: it may be there now. `Tier::WebGl2` draws no such files, so
    /// there every one fails without a request.
    pub fn want<'a>(&mut self, names: impl Iterator<Item = &'a str> + Clone, tier: Tier) -> Vec<T> {
        let gone = self
            .files
            .extract_if(|name, f| matches!(f, File::Failed(_)) || names.clone().all(|n| n != name));
        let dropped = gone
            .filter_map(|(_, f)| match f {
                File::Ready(t) => Some(t),
                _ => None,
            })
            .collect();
        for name in names {
            if !self.files.contains_key(name) {
                self.requests += 1;
                self.files.insert(name.to_owned(), File::Loading(self.requests));
                if tier == Tier::Core {
                    self.request(name, self.requests);
                } else {
                    let e = "scans and splats are not drawn with WebGL2".into();
                    let _ = self.inbox.0.send((name.to_owned(), self.requests, Err(e)));
                }
            }
        }
        dropped
    }

    /// Takes in the files that finished loading and returns their names.
    pub fn poll(&mut self, mut keep: impl FnMut(&str, R) -> T) -> Vec<String> {
        let mut arrived = Vec::new();
        while let Ok((name, request, result)) = self.inbox.1.try_recv() {
            // The document can have changed while the file loaded.
            let Some(slot) = self.files.get_mut(&name) else {
                continue;
            };
            if !matches!(slot, File::Loading(r) if *r == request) {
                continue;
            }
            *slot = match result {
                Ok(raw) => File::Ready(keep(&name, raw)),
                Err(e) => {
                    log::error!("{name}: {e}");
                    File::Failed(e)
                }
            };
            arrived.push(name);
        }
        arrived
    }

    pub fn get(&self, name: &str) -> Option<&T> {
        match self.files.get(name) {
            Some(File::Ready(t)) => Some(t),
            _ => None,
        }
    }

    pub fn get_mut(&mut self, name: &str) -> Option<&mut T> {
        match self.files.get_mut(name) {
            Some(File::Ready(t)) => Some(t),
            _ => None,
        }
    }

    /// The files that are ready.
    pub fn iter(&self) -> impl Iterator<Item = &T> {
        self.files.values().filter_map(|f| match f {
            File::Ready(t) => Some(t),
            _ => None,
        })
    }

    pub fn iter_mut(&mut self) -> impl Iterator<Item = &mut T> {
        self.files.values_mut().filter_map(|f| match f {
            File::Ready(t) => Some(t),
            _ => None,
        })
    }

    pub fn is_loading(&self, name: &str) -> bool {
        matches!(self.files.get(name), Some(File::Loading(_)))
    }

    pub fn loading(&self) -> bool {
        self.files.values().any(|f| matches!(f, File::Loading(_)))
    }

    /// "ready", "loading" or why the file failed.
    pub fn state(&self, name: &str) -> &str {
        match self.files.get(name) {
            Some(File::Ready(_)) => "ready",
            Some(File::Failed(e)) => e,
            _ => "loading",
        }
    }

    /// Loads `name` in the background and sends the result to the inbox.
    fn request(&self, name: &str, request: u64) {
        let (name, tx) = (name.to_owned(), self.inbox.0.clone());
        if let Err(e) = check_name(&name) {
            let _ = tx.send((name, request, Err(e)));
            return;
        }
        match &self.folder {
            AssetFolder::None => {
                let _ = tx.send((name, request, Err("this viewer has no scan folder".into())));
            }
            #[cfg(not(target_arch = "wasm32"))]
            AssetFolder::Dir(dir) => {
                let dir = dir.clone();
                std::thread::spawn(move || {
                    // A reader that panics on a damaged file must not leave it loading forever.
                    let result = std::panic::catch_unwind(|| R::open(&find(&dir, &name)?))
                        .unwrap_or_else(|_| Err(anyhow::anyhow!("the reader failed on this file")))
                        .map_err(|e| format!("{e:#}"));
                    let _ = tx.send((name, request, result));
                });
            }
            #[cfg(target_arch = "wasm32")]
            AssetFolder::Url(base) => {
                let url = format!("{base}/{name}");
                wasm_bindgen_futures::spawn_local(async move {
                    let result = R::fetch(url, name.clone()).await.map_err(|e| format!("{e:#}"));
                    let _ = tx.send((name, request, result));
                });
            }
        }
    }
}

/// Refuses names that lead out of the folder. URL parsers drop tabs, line breaks and outer spaces,
/// so `.\t.` would be `..` in the browser.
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

/// The entries to use: ids name signals and events, so a second entry with the same one is dropped.
pub(crate) fn unique<S: Clone>(given: &[S], id: impl Fn(&S) -> &str) -> Vec<S> {
    let mut out: Vec<S> = Vec::with_capacity(given.len());
    for s in given {
        if out.iter().any(|o| id(o) == id(s)) {
            log::error!("{}: a second entry has this id and is ignored", id(s));
        } else {
            out.push(s.clone());
        }
    }
    out
}

/// The document's scans, splats and site maps, and the live layers.
pub struct Assets {
    pub scans: ScanManager,
    pub splats: SplatManager,
    pub layers: LayerManager,
    pub maps: MapManager,
}

impl Assets {
    pub fn new(folder: AssetFolder) -> Self {
        Self {
            scans: ScanManager::new(folder.clone()),
            splats: SplatManager::new(folder.clone()),
            layers: LayerManager::default(),
            maps: MapManager::new(folder),
        }
    }

    /// Follows the document and the layers, and hands what changed to the renderer. `sun` points to
    /// the sun.
    pub fn sync(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        renderer: &mut Renderer,
        twin: &mut Twin,
        sun: Vec3,
    ) {
        self.scans.sync(device, queue, renderer, twin);
        let tier = renderer.tier();
        let splats = self.splats.sync(device, queue, tier, twin);
        // `Tier::WebGl2` draws no splats and so no shapes. Shapes that change all the time would make
        // every pick start over, so they wait for its answer.
        let layers =
            tier == Tier::Core && !renderer.reading_pick() && self.layers.sync(device, queue, twin, sun, PER_FRAME);
        if splats || layers {
            self.show_splats(device, renderer, true);
        }
    }

    /// Hands the splats of files and layers to the renderer, or none of them with `on` false.
    pub fn show_splats(&mut self, device: &wgpu::Device, renderer: &mut Renderer, on: bool) {
        // The layers come last, so a pick with a number past the files' is on them.
        let mut draws = self.splats.draws();
        draws.extend(self.layers.draw());
        renderer.set_splats(device, if on { &draws } else { &[] });
    }

    pub fn loading(&self) -> bool {
        self.scans.loading() || self.splats.loading() || self.layers.working()
    }

    /// Whether `obstacles` can answer for `domains`. Asks for what is missing.
    pub fn obstacles_ready(&mut self, domains: &[Domain]) -> bool {
        self.scans.obstacles_ready(domains) && !self.splats.obstacles_loading()
    }

    /// The solvers are built: frees what was loaded for `obstacles`.
    pub fn obstacles_done(&mut self) {
        self.scans.obstacles_done();
    }

    /// Changes whenever `obstacles` would. Both numbers only grow, so their sum does too.
    pub fn revision(&self) -> u64 {
        self.scans.revision() + self.splats.revision()
    }

    /// Grid cells of a simulation domain that entries marked `obstacle` fill.
    pub fn obstacles(&self, domain: &Domain) -> Vec<ObstacleBox> {
        let mut out = self.scans.obstacles(domain);
        out.extend(self.splats.obstacles(domain.0, domain.1, domain.2));
        out
    }

    /// The `dt.layer.click` event data of a pick on a layer.
    pub fn describe_layer(&self, hit: &SplatHit) -> Option<serde_json::Value> {
        (hit.draw == self.splats.drawn()).then(|| self.layers.describe(hit.splat, hit.position))?
    }

    /// Reports a click on a scan, on splats or on a layer to the twin.
    pub fn click(&self, pick: &Pick, twin: &mut Twin) {
        if let Some(data) = pick.scan.and_then(|h| self.scans.describe(&h)) {
            twin.on_scan_click(data);
        }
        if let Some(data) = pick.splat.and_then(|h| self.splats.describe(&h)) {
            twin.on_splat_click(data);
        }
        if let Some(data) = pick.splat.and_then(|h| self.describe_layer(&h)) {
            twin.bus.emit("dt.layer.click", data);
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
    fn the_first_entry_of_an_id_counts() {
        let entries = [("a", 1), ("b", 2), ("a", 3)];
        assert_eq!(unique(&entries, |e| e.0), [("a", 1), ("b", 2)]);
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn only_the_latest_request_counts() {
        struct Never;
        impl Asset for Never {
            fn open(_: &std::path::Path) -> anyhow::Result<Self> {
                anyhow::bail!("not here")
            }
        }
        let mut files: Library<Never, u8> = Library::new(AssetFolder::None);
        files.want(["a"].into_iter(), Tier::Core);
        files.want([].into_iter(), Tier::Core);
        files.want(["a"].into_iter(), Tier::Core);
        // The answer to the first request is in the inbox too, and only one of them counts.
        assert_eq!(files.poll(|_, _| 0), ["a"]);
        files.want(["a"].into_iter(), Tier::Core);
        assert!(files.is_loading("a"));
    }
}
