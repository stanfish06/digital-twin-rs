//! Site maps in panels (record D46): loads the files that `map` nodes name, turns and moves each map
//! under the pointer, draws it when something on it changed, and answers what a click hit.
//!
//! A map is drawn in its own frame: meters, turned and scaled as in the world, counted from the
//! origin of its mesh. World positions of georeferenced files are too large for f32.

use crate::assets::{Asset, AssetFolder, Library};
use crate::camera::Orbit;
use crate::stage::Button;
use crate::twin::Twin;
use dt_data::{MapFrom, MapPlace, MapSpec};
use dt_io::mesh::{Alpha, Image, Mesh, Vertex, Wrap, decode};
use dt_renderer::{
    Camera, MAX_MAP_AREAS, MapAreaTint, MapBuffers, MapImage, MapMaterial, MapModel, MapPass, MapTarget, MapVertex,
    MapView, Tier,
};
use dt_ui::{MapCamera, MapFace, MapHit, MapLabel, Ui};
use glam::{DVec3, Mat4, Quat, Vec2, Vec3};
use std::collections::HashMap;
use std::sync::mpsc::{Receiver, channel};

/// Vertical field of view of a map in degrees: narrow, so that far halls stay about as large as near.
const FOV: f32 = 30.0;
/// How far below the horizon the view on a map can go, and how close to straight down.
const PITCH: std::ops::RangeInclusive<f32> = 0.08..=1.54;
/// How much of a place its color covers, and the same with the pointer on it.
const TINT: (u8, u8) = (150, 215);
/// Light on a place without a color while the pointer is on it.
const HOVER: [u8; 4] = [255, 255, 255, 80];
/// Room between the site and the edges of the first view.
const MARGIN: f32 = 1.03;
/// Length of the marked field of view, in shares of the distance to the map.
const SEES: f32 = 0.11;

/// Points along each side of an area where the map below is looked up.
const AREA_GRID: usize = 5;

/// A map file with its images decoded.
pub struct MapFile {
    mesh: Mesh,
    images: Vec<Image>,
}

impl MapFile {
    fn new(bytes: &[u8]) -> anyhow::Result<Self> {
        let mut mesh = Mesh::from_bytes(bytes)?;
        let images = decode(&std::mem::take(&mut mesh.images))?;
        Ok(Self { mesh, images })
    }
}

impl Asset for MapFile {
    #[cfg(not(target_arch = "wasm32"))]
    fn open(path: &std::path::Path) -> anyhow::Result<Self> {
        Self::new(&std::fs::read(path)?)
    }

    #[cfg(target_arch = "wasm32")]
    async fn fetch(url: String, _name: String) -> anyhow::Result<Self> {
        Self::new(&g1_common::web::fetch_bytes(&url).await.map_err(anyhow::Error::msg)?)
    }
}

/// A map node of an open panel, with the colors its places have now.
pub(crate) struct MapNode {
    pub panel: String,
    pub path: Vec<usize>,
    pub source: String,
    pub spec: MapSpec,
    /// Logical size, where the node sets it.
    pub size: (Option<f32>, Option<f32>),
    pub colors: Vec<Option<[u8; 4]>>,
}

/// Where the main camera should go: to a point, and to a distance that fits `radius` when given.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Goal {
    pub to: Vec3,
    pub radius: Option<f32>,
}

struct Ready {
    mesh: Mesh,
    buffers: MapBuffers,
}

/// How the mesh stands in the map's frame, and where that frame is in the world.
#[derive(Clone, Copy)]
struct Frame {
    turn: Quat,
    yaw: f32,
    scale: f32,
    world: DVec3,
}

impl Frame {
    fn new(spec: &MapSpec, mesh: &Mesh) -> Self {
        let (_, world) = spec.placement(mesh.origin.to_array());
        let yaw = spec.yaw.to_radians() as f32;
        Self {
            turn: Quat::from_rotation_z(yaw),
            yaw,
            scale: spec.scale as f32,
            world,
        }
    }

    fn placed(&self, p: Vec3) -> Vec3 {
        self.turn * (p * self.scale)
    }

    fn ray(&self, mesh: &Mesh, from: Vec3, dir: Vec3) -> Option<(Vec3, u32)> {
        let back = self.turn.inverse();
        let hit = mesh.ray(back * from / self.scale, back * dir / self.scale)?;
        Some((from + dir * hit.distance, hit.object))
    }
}

/// A place of the document on a loaded map.
struct Site {
    /// Box in the map's frame.
    min: Vec3,
    max: Vec3,
}

/// What a pointer on a map means, with the point in the map's frame.
struct Picked {
    point: Vec3,
    object: Option<u32>,
    place: Option<usize>,
}

/// What the last drawing showed; the same again needs no new one.
#[derive(PartialEq)]
struct Drawn {
    clip: Mat4,
    size: (u32, u32),
    tints: Vec<[u8; 4]>,
    areas: Vec<MapAreaTint>,
}

struct Shown {
    node: MapNode,
    /// Moved by the pointer; without one the map shows `start`.
    orbit: Option<Orbit>,
    /// The view that `MapSpec::from` asks for, and the size it fits.
    start: Option<(Orbit, (u32, u32))>,
    /// Pixels to draw, from the last layout of the panel.
    size: (u32, u32),
    /// Set once the file is there.
    frame: Option<Frame>,
    /// The first place that each object belongs to, and the places' boxes.
    of_object: Vec<Option<usize>>,
    sites: Vec<Option<Site>>,
    hover: Option<usize>,
    target: Option<MapTarget>,
    drawn: Option<Drawn>,
    /// Drawings so far.
    draws: u32,
    /// The main camera and the ground below it.
    below: Option<(Vec3, f32)>,
}

pub struct MapManager {
    files: Library<MapFile, Ready>,
    pass: Option<MapPass>,
    /// Brings the pass from the thread that builds it.
    compiled: Option<Receiver<MapPass>>,
    shown: Vec<Shown>,
}

fn upload(pass: &MapPass, device: &wgpu::Device, queue: &wgpu::Queue, file: MapFile) -> Ready {
    // The renderer holds its own copy of the layout.
    const _: () = assert!(size_of::<Vertex>() == size_of::<MapVertex>());
    let MapFile { mesh, images } = file;
    let wrap = |w: Wrap| match w {
        Wrap::Clamp => wgpu::AddressMode::ClampToEdge,
        Wrap::Mirror => wgpu::AddressMode::MirrorRepeat,
        Wrap::Repeat => wgpu::AddressMode::Repeat,
    };
    let materials: Vec<MapMaterial> = mesh
        .materials
        .iter()
        .map(|m| MapMaterial {
            color: m.color,
            image: m.image,
            wrap: m.wrap.map(wrap),
            cutoff: match m.alpha {
                Alpha::Mask(a) => a,
                _ => 0.0,
            },
            blend: m.alpha == Alpha::Blend,
            unlit: m.unlit,
        })
        .collect();
    let images: Vec<MapImage> = images
        .iter()
        .map(|i| MapImage {
            size: (i.width, i.height),
            rgba: &i.rgba,
        })
        .collect();
    let draws: Vec<_> = mesh.draws.iter().map(|d| (d.indices.clone(), d.material)).collect();
    let buffers = pass.upload(
        device,
        queue,
        &MapModel {
            vertices: bytemuck::cast_slice(&mesh.vertices),
            indices: &mesh.indices,
            draws: &draws,
            materials: &materials,
            images: &images,
        },
    );
    Ready { mesh, buffers }
}

/// Unit vectors to the right, up and forward of a view.
fn axes(o: &Orbit) -> [Vec3; 3] {
    let cam = o.camera();
    let forward = (cam.target - cam.eye).normalize();
    let right = forward.cross(Vec3::Z).normalize();
    [right, right.cross(forward), forward]
}

/// Half the width and height of the view, one meter in front of the camera.
fn half_view(size: (u32, u32)) -> Vec2 {
    let y = (FOV.to_radians() / 2.0).tan();
    Vec2::new(y * size.0 as f32 / size.1 as f32, y)
}

fn clip(o: &Orbit, size: (u32, u32)) -> Mat4 {
    let cam = o.camera();
    let aspect = size.0 as f32 / size.1 as f32;
    glam::camera::rh::proj::directx::perspective_infinite_reverse(FOV.to_radians(), aspect, o.distance * 0.01)
        * glam::camera::rh::view::look_at_mat4(cam.eye, cam.target, Vec3::Z)
}

/// Place on the map of a point in its frame, from (0, 0) at the top left; none behind the camera.
fn on_map(clip: &Mat4, p: Vec3) -> Option<[f32; 2]> {
    let c = *clip * p.extend(1.0);
    (c.w > 0.0).then(|| [0.5 + 0.5 * c.x / c.w, 0.5 - 0.5 * c.y / c.w])
}

/// The nearest view in direction `from` with all `points` in it, or the one around `MapFrom::target`.
fn fit(from: &MapFrom, points: &[Vec3], size: (u32, u32), world: DVec3) -> Orbit {
    let (lo, hi) = bounds(points.iter().copied());
    let mut o = Orbit {
        target: from
            .target
            .map_or((lo + hi) / 2.0, |t| (DVec3::from(t) - world).as_vec3()),
        yaw: from.yaw.to_radians(),
        pitch: from.pitch.to_radians().clamp(*PITCH.start(), *PITCH.end()),
        distance: 1.0,
        fov_y_deg: FOV,
    };
    let [right, up, forward] = axes(&o);
    let half = half_view(size) / MARGIN;
    // Along each axis of the picture the outermost points on both sides give two planes that the eye
    // lies behind. Where they meet is the nearest eye with these points at the edges.
    let meet = |axis: Vec3, half: f32| {
        let side = |s: f32| {
            let past = |p: &Vec3| s * (*p - o.target).dot(axis) - half * (*p - o.target).dot(forward);
            points.iter().map(past).fold(f32::NEG_INFINITY, f32::max)
        };
        let (a, b) = (side(1.0), side(-1.0));
        if from.target.is_some() {
            (0.0, a.max(b) / half)
        } else {
            ((a - b) / 2.0, (a + b) / (2.0 * half))
        }
    };
    let ((x, back_x), (y, back_y)) = (meet(right, half.x), meet(up, half.y));
    o.target += right * x + up * y;
    o.distance = from.distance.unwrap_or(back_x.max(back_y)).max(1e-3);
    o
}

fn bounds(points: impl Iterator<Item = Vec3>) -> (Vec3, Vec3) {
    points.fold((Vec3::INFINITY, Vec3::NEG_INFINITY), |(lo, hi), p| {
        (lo.min(p), hi.max(p))
    })
}

fn corners(min: Vec3, max: Vec3) -> [Vec3; 8] {
    std::array::from_fn(|i| {
        Vec3::new(
            if i & 1 == 0 { min.x } else { max.x },
            if i & 2 == 0 { min.y } else { max.y },
            if i & 4 == 0 { min.z } else { max.z },
        )
    })
}

/// Which objects belong to which place, and the box of each place in the map's frame.
fn find_places(places: &[MapPlace], mesh: &Mesh, frame: &Frame) -> (Vec<Option<usize>>, Vec<Option<Site>>) {
    let of_object: Vec<Option<usize>> = mesh
        .objects
        .iter()
        .map(|o| places.iter().position(|p| p.has_node(&o.names)))
        .collect();
    let sites = places
        .iter()
        .enumerate()
        .map(|(i, place)| {
            let (mut min, mut max) = (Vec3::INFINITY, Vec3::NEG_INFINITY);
            let mut add = |p: Vec3| (min, max) = (min.min(p), max.max(p));
            for (o, of) in mesh.objects.iter().zip(&of_object) {
                if *of == Some(i) && o.min.x <= o.max.x {
                    corners(o.min, o.max).into_iter().for_each(|c| add(frame.placed(c)));
                }
            }
            if let Some(area) = &place.area {
                for v in &mesh.vertices {
                    let p = frame.placed(v.position.into());
                    let w = p.as_dvec3() + frame.world;
                    if area.contains(w.x, w.y) {
                        add(p);
                    }
                }
                // Large triangles can cover the area without a corner in it.
                let above = corners(mesh.min, mesh.max)
                    .into_iter()
                    .map(|c| frame.placed(c).z)
                    .fold(f32::MIN, f32::max)
                    + 1.0;
                for i in 0..AREA_GRID * AREA_GRID {
                    let share = |i: usize| i as f64 / (AREA_GRID - 1) as f64;
                    let [x, y] = area.point(share(i % AREA_GRID), share(i / AREA_GRID));
                    let from = (DVec3::new(x, y, 0.0) - frame.world).as_vec3().with_z(above);
                    if let Some((p, _)) = frame.ray(mesh, from, Vec3::NEG_Z) {
                        add(p);
                    }
                }
            }
            if min.x > max.x {
                log::warn!("map place {:?} is not on the map", place.name);
                return None;
            }
            Some(Site { min, max })
        })
        .collect();
    (of_object, sites)
}

impl Shown {
    fn new(node: MapNode) -> Self {
        Self {
            node,
            orbit: None,
            start: None,
            size: (1, 1),
            frame: None,
            of_object: Vec::new(),
            sites: Vec::new(),
            hover: None,
            target: None,
            drawn: None,
            draws: 0,
            below: None,
        }
    }

    fn view(&self) -> Option<Orbit> {
        self.orbit.or(self.start.map(|(o, _)| o))
    }

    /// What a pointer means: the place whose name it is on, or what lies under it.
    fn pick(&self, mesh: &Mesh, frame: &Frame, hit: &MapHit) -> Option<Picked> {
        if let Some(site) = hit.label.and_then(|i| self.sites.get(i)?.as_ref()) {
            return Some(Picked {
                point: (site.min + site.max) / 2.0,
                object: None,
                place: hit.label,
            });
        }
        self.under(mesh, frame, hit.at)
    }

    fn under(&self, mesh: &Mesh, frame: &Frame, at: [f32; 2]) -> Option<Picked> {
        let o = self.view()?;
        let [right, up, forward] = axes(&o);
        let v = half_view(self.size) * Vec2::new(2.0 * at[0] - 1.0, 1.0 - 2.0 * at[1]);
        let (point, object) = frame.ray(mesh, o.camera().eye, forward + right * v.x + up * v.y)?;
        let world = point.as_dvec3() + frame.world;
        let area = |p: &MapPlace| p.area.is_some_and(|a| a.contains(world.x, world.y));
        let place = self.of_object[object as usize].or_else(|| self.node.spec.places.iter().position(area));
        Some(Picked {
            point,
            object: Some(object),
            place,
        })
    }

    /// The main camera on the map: a dot on the ground below it, and what lies in front of it. None
    /// beside the site.
    fn camera(
        &mut self,
        mesh: &Mesh,
        frame: &Frame,
        clip: &Mat4,
        reach: f32,
        main: &Camera,
        fov: f32,
    ) -> Option<MapCamera> {
        let eye = (main.eye.as_dvec3() - frame.world).as_vec3();
        let own = (frame.turn.inverse() * eye / frame.scale).truncate();
        if own.cmplt(mesh.min.truncate()).any() || own.cmpgt(mesh.max.truncate()).any() {
            return None;
        }
        let ground = match self.below {
            Some((at, z)) if at == eye => z,
            _ => {
                let floor = frame.placed(mesh.min).z;
                let z = frame.ray(mesh, eye, Vec3::NEG_Z).map_or(floor, |(p, _)| p.z);
                self.below = Some((eye, z));
                z
            }
        };
        let foot = eye.with_z(ground);
        let at = on_map(clip, foot)?;
        let ahead = (main.target - main.eye).with_z(0.0).normalize_or_zero();
        let side = |angle: f32| on_map(clip, foot + Quat::from_rotation_z(angle) * ahead * reach);
        let sees = (ahead != Vec3::ZERO).then(|| Some([side(fov / 2.0)?, side(-fov / 2.0)?]));
        at.iter().all(|v| (0.0..=1.0).contains(v)).then_some(MapCamera {
            at,
            sees: sees.flatten(),
        })
    }
}

impl MapManager {
    pub fn new(folder: AssetFolder) -> Self {
        Self {
            files: Library::new(folder),
            pass: None,
            compiled: None,
            shown: Vec::new(),
        }
    }

    pub fn loading(&self) -> bool {
        self.files.loading() || self.compiled.is_some()
    }

    /// Builds the pass for the first map. Natively that takes half a second on a machine that has not
    /// compiled its shaders before, so a thread does it while the file loads. Browsers compile in
    /// another process.
    fn compile(&mut self, device: &wgpu::Device) {
        if self.pass.is_some() {
            return;
        }
        let (tx, rx) = channel();
        match &self.compiled {
            Some(rx) => self.pass = rx.try_recv().ok(),
            None => {
                let device = device.clone();
                let build = move || drop(tx.send(MapPass::new(&device)));
                #[cfg(not(target_arch = "wasm32"))]
                std::thread::spawn(build);
                #[cfg(target_arch = "wasm32")]
                build();
                self.compiled = Some(rx);
            }
        }
        if self.pass.is_some() {
            self.compiled = None;
        }
    }

    fn find(&mut self, panel: &str, path: &[usize]) -> Option<(&mut Shown, &Ready)> {
        let s = self
            .shown
            .iter_mut()
            .find(|s| s.node.panel == panel && s.node.path == path)?;
        let ready = self.files.get(&s.node.source)?;
        Some((s, ready))
    }

    /// Follows the open panels, takes in loaded files and gives the twin what lies over each map.
    /// Goes before `Twin::sync_panels`. `main` is the main camera, `fov` how wide it sees in radians.
    pub fn sync(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        twin: &mut Twin,
        ui: &Ui,
        main: &Camera,
        fov: f32,
    ) {
        let nodes = twin.map_nodes();
        if nodes.is_empty() && self.shown.is_empty() {
            return;
        }
        let same = |s: &Shown, n: &MapNode| s.node.panel == n.panel && s.node.path == n.path;
        let mut before = std::mem::take(&mut self.shown);
        let mut asked = false;
        for node in nodes {
            let old = before
                .iter()
                .position(|s| same(s, &node))
                .map(|i| before.swap_remove(i));
            // A map that stands or starts differently is a new one; places can change under the view.
            let kept = old.filter(|s| {
                let (a, b) = (&s.node.spec, &node.spec);
                s.node.source == node.source
                    && (a.at, a.pivot, a.yaw, a.scale, a.from) == (b.at, b.pivot, b.yaw, b.scale, b.from)
            });
            self.shown.push(match kept {
                Some(mut s) => {
                    if s.node.spec.places != node.spec.places {
                        (s.frame, s.hover) = (None, None);
                    }
                    s.node = node;
                    s
                }
                None => {
                    asked = true;
                    Shown::new(node)
                }
            });
        }
        if asked || !before.is_empty() {
            let names: Vec<String> = self.shown.iter().map(|s| s.node.source.clone()).collect();
            self.files.want(names.iter().map(String::as_str), Tier::of(device));
        }
        self.compile(device);
        if let Some(pass) = &self.pass {
            self.files.poll(|name, file| {
                let m = &file.mesh;
                log::info!(
                    "map {name}: {} triangles, {} objects, {} images",
                    m.indices.len() / 3,
                    m.objects.len(),
                    file.images.len()
                );
                upload(pass, device, queue, file)
            });
        }

        twin.world.maps.clear();
        for s in &mut self.shown {
            let set = |v: Option<f32>, or: f32| ((v.unwrap_or(or) * ui.scale()).round() as u32).max(1);
            s.size = ui.map_size(&s.node.panel, &s.node.path).unwrap_or((
                set(s.node.size.0, dt_ui::MAP_SIZE.0),
                set(s.node.size.1, dt_ui::MAP_SIZE.1),
            ));
            let mut face = MapFace {
                path: s.node.path.clone(),
                ..Default::default()
            };
            if let Some(Ready { mesh, .. }) = self.files.get(&s.node.source) {
                let frame = *s.frame.get_or_insert_with(|| {
                    let frame = Frame::new(&s.node.spec, mesh);
                    (s.of_object, s.sites) = find_places(&s.node.spec.places, mesh, &frame);
                    if s.node.spec.places.iter().filter(|p| p.area.is_some()).count() > MAX_MAP_AREAS {
                        log::error!("map {}: only {MAX_MAP_AREAS} areas get a color", s.node.source);
                    }
                    frame
                });
                if s.start.is_none_or(|(_, size)| size != s.size) {
                    let points: Vec<Vec3> = mesh.vertices.iter().map(|v| frame.placed(v.position.into())).collect();
                    s.start = Some((fit(&s.node.spec.from, &points, s.size, frame.world), s.size));
                }
                let Some(orbit) = s.view() else { continue };
                let clip = clip(&orbit, s.size);
                face.camera = s.camera(mesh, &frame, &clip, SEES * orbit.distance, main, fov);
                for (i, place) in s.node.spec.places.iter().enumerate() {
                    if let Some(site) = &s.sites[i]
                        && !place.name.is_empty()
                        && let Some(at) = on_map(&clip, ((site.min + site.max) / 2.0).with_z(site.max.z))
                    {
                        face.labels.push(MapLabel {
                            id: i,
                            text: place.name.clone(),
                            at,
                            hot: s.hover == Some(i),
                        });
                    }
                }
            } else {
                face.note = match self.files.state(&s.node.source) {
                    "loading" => "Loading the map",
                    _ => "The map did not load",
                }
                .into();
            }
            twin.world
                .maps
                .insert((s.node.panel.clone(), s.node.path.clone()), face);
        }
    }

    /// Draws the maps that changed. Goes between `Twin::sync_panels` and `Ui::paint`.
    pub fn draw(&mut self, device: &wgpu::Device, queue: &wgpu::Queue, ui: &mut Ui) {
        let Some(pass) = &self.pass else { return };
        for s in &mut self.shown {
            let (Some(ready), Some(frame)) = (self.files.get(&s.node.source), s.frame) else {
                continue;
            };
            let Some(orbit) = s.view() else { continue };
            let tint = |i: usize| match (s.node.colors[i], s.hover == Some(i)) {
                (Some([r, g, b, a]), hot) => {
                    let cover = if hot { TINT.1 } else { TINT.0 };
                    [r, g, b, (a as u32 * cover as u32 / 255) as u8]
                }
                (None, true) => HOVER,
                (None, false) => [0; 4],
            };
            let places = &s.node.spec.places;
            let areas = places
                .iter()
                .enumerate()
                .filter_map(|(i, p)| {
                    let a = p.area?;
                    Some(MapAreaTint {
                        middle: (DVec3::new(a.at[0], a.at[1], 0.0) - frame.world).truncate().as_vec2(),
                        size: Vec2::new(a.size[0] as f32, a.size[1] as f32),
                        yaw: a.yaw.to_radians() as f32,
                        tint: tint(i),
                    })
                })
                .filter(|a| a.tint[3] > 0)
                .collect();
            let now = Drawn {
                clip: clip(&orbit, s.size),
                size: s.size,
                tints: s.of_object.iter().map(|p| p.map_or([0; 4], tint)).collect(),
                areas,
            };
            if s.drawn.as_ref() == Some(&now) {
                continue;
            }
            let fits = |t: &MapTarget| (t.texture.width(), t.texture.height()) == s.size;
            let target = match s.target.take().filter(fits) {
                Some(t) if s.drawn.as_ref().is_some_and(|d| d.tints.len() == now.tints.len()) => t,
                _ => pass.target(device, s.size, now.tints.len()),
            };
            let mut enc = device.create_command_encoder(&Default::default());
            pass.draw(
                queue,
                &mut enc,
                &ready.buffers,
                &target,
                &MapView {
                    clip: now.clip,
                    eye: orbit.camera().eye,
                    yaw: frame.yaw,
                    scale: frame.scale,
                    areas: &now.areas,
                    tints: &now.tints,
                },
            );
            queue.submit([enc.finish()]);
            ui.set_map(&s.node.panel, &s.node.path, &target.texture);
            s.target = Some(target);
            s.drawn = Some(now);
            s.draws += 1;
        }
    }

    /// Whether a map waits for its file or for the size of its panel. A panel without a place, such as
    /// one whose anchor is unknown, has no size to wait for.
    pub fn working(&self, ui: &Ui) -> bool {
        self.loading()
            || self.shown.iter().any(|s| {
                let now = ui.map_size(&s.node.panel, &s.node.path);
                s.frame.is_some() && now.is_some() && s.drawn.as_ref().map(|d| d.size) != now
            })
    }

    /// Turns a map by a drag of (dx, dy) pixels with the left button, or moves it with the others.
    pub fn drag(&mut self, panel: &str, path: &[usize], button: Button, dx: f32, dy: f32) {
        let Some((s, ready)) = self.find(panel, path) else {
            return;
        };
        let Some(frame) = s.frame else { return };
        let Some(mut o) = s.view() else { return };
        if button == Button::Left {
            o.yaw -= dx * 0.008;
            o.pitch = (o.pitch + dy * 0.008).clamp(*PITCH.start(), *PITCH.end());
        } else {
            // Over the ground: what is under the pointer stays there.
            let [right, ..] = axes(&o);
            let ahead = Vec3::Z.cross(right);
            let meters = 2.0 * (FOV.to_radians() / 2.0).tan() * o.distance / s.size.1 as f32;
            o.target += (ahead * dy / o.pitch.sin().max(0.2) - right * dx) * meters;
            let (lo, hi) = bounds(
                corners(ready.mesh.min, ready.mesh.max)
                    .into_iter()
                    .map(|c| frame.placed(c)),
            );
            o.target = o.target.clamp(lo, hi);
        }
        s.orbit = Some(o);
    }

    /// Turns every map as a drag of `dx` pixels does.
    pub fn drag_all(&mut self, dx: f32) {
        let all: Vec<_> = self
            .shown
            .iter()
            .map(|s| (s.node.panel.clone(), s.node.path.clone()))
            .collect();
        for (panel, path) in all {
            self.drag(&panel, &path, Button::Left, dx, 0.0);
        }
    }

    /// Zooms by `steps` (positive goes closer) towards what is under the pointer.
    pub fn wheel(&mut self, panel: &str, hit: &MapHit, steps: f32) {
        let Some((s, ready)) = self.find(panel, &hit.path) else {
            return;
        };
        let Some(frame) = s.frame else { return };
        let mesh = &ready.mesh;
        let Some(mut o) = s.view() else { return };
        let size = (mesh.max - mesh.min).length() * frame.scale;
        let distance = (o.distance * 0.88f32.powf(steps)).clamp(size * 0.005, size * 4.0);
        if let Some(Picked { point, .. }) = s.under(mesh, &frame, hit.at) {
            o.target = point + (o.target - point) * (distance / o.distance);
        }
        o.distance = distance;
        s.orbit = Some(o);
    }

    /// Marks the place under the pointer.
    pub fn hover(&mut self, at: Option<(&str, &MapHit)>) {
        for s in &mut self.shown {
            let here = at.filter(|(panel, hit)| s.node.panel == *panel && s.node.path == hit.path);
            let now = here.and_then(|(_, hit)| {
                let ready = self.files.get(&s.node.source)?;
                s.pick(&ready.mesh, &s.frame?, hit)?.place
            });
            s.hover = now;
        }
    }

    /// A click on a map: tells the twin what it hit (`dt.map.click`) and returns where the main camera
    /// goes. Beside the model it shows the whole map again.
    pub fn click(&mut self, panel: &str, hit: &MapHit, twin: &mut Twin) -> Option<Goal> {
        let (s, ready) = self.find(panel, &hit.path)?;
        let frame = s.frame?;
        let Some(Picked { point, object, place }) = s.pick(&ready.mesh, &frame, hit) else {
            s.orbit = None;
            return None;
        };
        let world = point.as_dvec3() + frame.world;
        let file = frame.turn.inverse() * point / frame.scale;
        twin.emit(
            "dt.map.click",
            serde_json::json!({
                "panel": panel,
                "node": hit.path,
                "map": s.node.source,
                "place": place.map(|i| &s.node.spec.places[i].name),
                "place_index": place,
                "object": object.and_then(|o| ready.mesh.objects[o as usize].names.first().map(|n| &**n)),
                "position": world.to_array(),
                "source_position": (file.as_dvec3() + ready.mesh.origin).to_array(),
            }),
        );
        if !s.node.spec.fly {
            return None;
        }
        Some(match place.and_then(|i| s.sites[i].as_ref()) {
            Some(site) => Goal {
                to: (((site.min + site.max) / 2.0).as_dvec3() + frame.world).as_vec3(),
                radius: Some((site.max - site.min).length() / 2.0),
            },
            None => Goal {
                to: world.as_vec3(),
                radius: None,
            },
        })
    }

    /// The maps for headless checks: file, state, view and what the last drawing covers.
    pub fn report(&self) -> serde_json::Value {
        self.shown
            .iter()
            .map(|s| {
                let ready = self.files.get(&s.node.source);
                serde_json::json!({
                    "panel": s.node.panel,
                    "node": s.node.path,
                    "map": s.node.source,
                    "state": self.files.state(&s.node.source),
                    "triangles": ready.map(|r| r.mesh.indices.len() / 3),
                    "objects": ready.map(|r| r.mesh.objects.len()),
                    "size": s.size,
                    "draws": s.draws,
                    // From meters counted from `origin` to clip space, columns first.
                    "clip": s.drawn.as_ref().map(|d| d.clip.to_cols_array()),
                    "origin": s.frame.map(|f| f.world.to_array()),
                    "places": s.node.spec.places.iter().zip(&s.sites).zip(&s.node.colors).map(|((p, site), color)| {
                        let world = |v: Vec3| s.frame.map(|f| (v.as_dvec3() + f.world).to_array());
                        serde_json::json!({
                            "name": p.name,
                            "color": color,
                            "min": site.as_ref().and_then(|b| world(b.min)),
                            "max": site.as_ref().and_then(|b| world(b.max)),
                        })
                    }).collect::<Vec<_>>(),
                })
            })
            .collect()
    }
}

/// Faces by panel and node path.
pub(crate) type Faces = HashMap<(String, Vec<usize>), MapFace>;

#[cfg(test)]
mod tests {
    use super::*;

    const SIZE: (u32, u32) = (300, 200);

    #[test]
    fn the_first_view_holds_the_whole_site_and_no_more() {
        let points = corners(Vec3::new(-80.0, -20.0, 0.0), Vec3::new(80.0, 20.0, 15.0));
        for yaw in [-90.0, -40.0, 10.0, 200.0] {
            let from = MapFrom {
                yaw,
                ..Default::default()
            };
            let c = clip(&fit(&from, &points, SIZE, DVec3::ZERO), SIZE);
            let on: Vec<[f32; 2]> = points.iter().map(|p| on_map(&c, *p).unwrap()).collect();
            let end = |axis: usize, s: f32| on.iter().map(|v| s * (v[axis] - 0.5)).fold(f32::MIN, f32::max);
            let ends = [[end(0, 1.0), end(0, -1.0)], [end(1, 1.0), end(1, -1.0)]];
            // All of it in the picture, and along one axis up to the margin on both sides.
            let edge = 0.5 / MARGIN;
            assert!(ends.iter().flatten().all(|e| *e < edge + 1e-3), "yaw {yaw}: {ends:?}");
            assert!(
                ends.iter().any(|e| e.iter().all(|e| *e > edge - 1e-3)),
                "yaw {yaw}: {ends:?}"
            );
        }
    }

    /// A map file with one square of 100 m on the ground, made of two triangles.
    fn square() -> Mesh {
        let bin: Vec<u8> = [
            [-50.0f32, 0.0, 50.0],
            [50.0, 0.0, 50.0],
            [50.0, 0.0, -50.0],
            [-50.0, 0.0, -50.0],
        ]
        .concat()
        .iter()
        .flat_map(|v| v.to_le_bytes())
        .collect();
        let json = serde_json::json!({
            "asset": { "version": "2.0" }, "scenes": [{ "nodes": [0] }], "nodes": [{ "mesh": 0 }],
            "meshes": [{ "primitives": [{ "attributes": { "POSITION": 0 }, "mode": 6 }] }],
            "accessors": [{ "bufferView": 0, "componentType": 5126, "count": 4, "type": "VEC3" }],
            "bufferViews": [{ "buffer": 0, "byteLength": bin.len() }],
            "buffers": [{ "byteLength": bin.len() }]
        });
        let mut json = json.to_string().into_bytes();
        json.resize(json.len().next_multiple_of(4), b' ');
        let mut out = b"glTF".to_vec();
        let word = |out: &mut Vec<u8>, v: usize| out.extend((v as u32).to_le_bytes());
        word(&mut out, 2);
        word(&mut out, 28 + json.len() + bin.len());
        word(&mut out, json.len());
        out.extend(b"JSON");
        out.extend(json);
        word(&mut out, bin.len());
        out.extend(b"BIN\0");
        out.extend(bin);
        Mesh::from_bytes(&out).unwrap()
    }

    #[test]
    fn an_area_inside_one_large_triangle_is_on_the_map() {
        let mesh = square();
        let spec = |at: [f64; 2]| -> MapSpec {
            serde_json::from_value(serde_json::json!({
                "map": "a.glb", "places": [{ "name": "Gate", "area": { "at": at, "size": [8.0, 4.0], "yaw": 90.0 } }]
            }))
            .unwrap()
        };
        let site = |at| {
            let spec = spec(at);
            find_places(&spec.places, &mesh, &Frame::new(&spec, &mesh)).1.remove(0)
        };
        let gate = site([20.0, 30.0]).expect("the ground lies under the area");
        assert!(
            (gate.max - gate.min - Vec3::new(4.0, 8.0, 0.0)).length() < 1e-3,
            "{:?} {:?}",
            gate.min,
            gate.max
        );
        assert!(site([200.0, 30.0]).is_none());
    }

    #[test]
    fn a_ray_through_a_point_of_the_map_meets_it() {
        let o = Orbit {
            target: Vec3::new(5.0, -3.0, 1.0),
            yaw: 0.7,
            pitch: 0.6,
            distance: 90.0,
            fov_y_deg: FOV,
        };
        let p = Vec3::new(14.0, 6.0, 0.0);
        let at = on_map(&clip(&o, SIZE), p).unwrap();
        let [right, up, forward] = axes(&o);
        let v = half_view(SIZE) * Vec2::new(2.0 * at[0] - 1.0, 1.0 - 2.0 * at[1]);
        let dir = (forward + right * v.x + up * v.y).normalize();
        assert!(dir.dot((p - o.camera().eye).normalize()) > 0.999_999);
        assert_eq!(on_map(&clip(&o, SIZE), o.camera().eye - forward), None);
    }
}
