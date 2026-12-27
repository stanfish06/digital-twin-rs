//! The viewer's twin state: signal store, bindings, document rules and open panels, the event
//! bus with its hooks, and an optional runtime connection. The same code runs natively and in
//! the browser; only `dt_api::Connection` differs.
//!
//! Each frame: input emits events on the bus, `update` takes in what the runtime sent, runs the
//! hooks (built-in ones and the document's rules) and sends every event to the runtime, then
//! `upload` restyles changed instances and `sync_panels` hands panel content to `dt_ui`.

use crate::map::MapNode;
use crate::present::{self, Ctx, Parts};
use dt_api::{ClientMsg, Connection, Incoming, Role, ServerMsg};
use dt_data::{
    Action, BackTo, Bindings, Bus, CameraSpec, Catalog, Document, Event, GroupKeys, History, InstanceState,
    InstanceStates, LayerChange, Layers, MotionPart, Motions, Node, PanelSpec, PartInfo, Place, Quality, Resolver,
    Sample, SceneLink, SeeThrough, Shapes, SignalId, Store, Subject, SubjectFrom, ViewLink, action_sample,
};
use dt_renderer::{Camera, GpuInstance, InstanceStyle, Pick, RenderScene, Renderer, STATE_SELECTED};
use glam::{Affine3A, Vec3};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;

/// Entries of parts that force gives another mesh (record D39).
fn yields(document: &Document) -> &[dt_data::YieldSpec] {
    document.physics.as_ref().map_or(&[], |p| &p.yields)
}

/// A panel on screen: the document's panel `spec`, about part `subject`, at `anchor`.
#[derive(Clone, Debug)]
pub struct Open {
    pub spec: usize,
    pub subject: Option<usize>,
    /// In the subject's frame when there is a subject, so the panel moves with its part;
    /// otherwise in world space.
    pub anchor: Option<[f32; 3]>,
}

/// What a visitor left in a scene, by the ids that stay the same when it is opened again.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Saved {
    /// PartId of the selected part.
    pub selected: Option<u64>,
    pub panels: Vec<SavedPanel>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SavedPanel {
    pub id: String,
    pub part: Option<u64>,
    pub anchor: Option<[f32; 3]>,
}

/// A move of the camera or of the whole view that the document asked for, for `Show` to carry out.
#[derive(Clone, Debug, PartialEq)]
pub enum Wish {
    /// The start of the first document.
    Start(CameraSpec),
    View(ViewLink),
    /// Another scene; `at` is the bounding sphere of what was clicked.
    Scene {
        link: SceneLink,
        at: Option<[f32; 4]>,
    },
    Back(BackTo),
    /// To a camera that the viewer worked out itself.
    Go(crate::camera::Orbit),
}

/// Wishes kept for `Show`; a process without one (snapshots) drops the rest.
const MAX_WISHES: usize = 16;

/// What the hooks act on.
pub struct World {
    part_ids: Vec<u64>,
    families: Vec<String>,
    /// Position of each instance among the instances of its family (`{n}`).
    ordinals: Vec<usize>,
    /// World center xyz and radius of each instance, for markers.
    centers: Vec<[f32; 4]>,
    /// Scene transform of each instance, and its transform now (moved by `motions`).
    rest: Vec<Affine3A>,
    pub poses: Vec<Affine3A>,
    /// Mesh now, material and PartId words of each instance, for uploading changed instances.
    tails: Vec<[u32; 4]>,
    /// Parts that force gives another mesh (record D39), and the scene's mesh of those that have
    /// one now.
    shapes: Shapes,
    scene_mesh: HashMap<usize, u32>,
    /// Bounding sphere of each mesh (center xyz, radius) and its name.
    spheres: Vec<[f32; 4]>,
    mesh_names: Vec<String>,
    parents: Vec<Option<usize>>,
    groups: GroupKeys,
    /// Name of each material; empty when the scene file has none.
    materials: Vec<String>,
    /// Parts that the document draws see-through (record D56).
    see_through: SeeThrough,
    motions: Motions,
    /// Instances to upload again besides the moving ones: moved by the previous document's motions,
    /// or given another mesh.
    stale: Vec<usize>,
    /// Time of the last `animate`, in seconds.
    motion_time: Option<f64>,
    pub catalog: Catalog,
    pub store: Store,
    /// Recent samples of the signals charts and trails read.
    pub history: History,
    /// Signal patterns (`*` for template placeholders) that charts and trails read, so their
    /// history starts when the signal first appears rather than when a panel opens.
    history_patterns: Vec<String>,
    bindings: Option<Bindings>,
    states: InstanceStates,
    pub document: Document,
    /// Shapes that programs draw while the twin runs (record D41).
    pub layers: Layers,
    pub selected: Option<usize>,
    /// Instances whose style changed outside `states` (selection, see-through level).
    restyle: Vec<usize>,
    pub open: Vec<Open>,
    /// What lies over the maps in open panels, from `MapManager::sync`.
    pub(crate) maps: crate::map::Faces,
    resolver: Resolver,
    /// A document was loaded, so the next one is a change and not a start.
    loaded: bool,
    /// Selection and panels for the document still to come.
    saved: Option<Saved>,
    wishes: Vec<Wish>,
}

/// The template subject for instance `i`; takes the fields so callers can borrow the rest of
/// `World` mutably.
fn subject_at<'a>(part_ids: &[u64], families: &'a [String], ordinals: &[usize], i: usize) -> Option<Subject<'a>> {
    Some(Subject {
        instance: i,
        part_id: *part_ids.get(i)?,
        family: &families[i],
        n: ordinals[i],
    })
}

impl World {
    fn select(&mut self, instance: Option<usize>) {
        self.restyle.extend(self.selected);
        self.selected = instance;
        self.restyle.extend(self.selected);
    }

    fn load(&mut self, document: Document) {
        let parts: Vec<PartInfo> = self
            .part_ids
            .iter()
            .zip(&self.families)
            .map(|(&part_id, f)| PartInfo { part_id, family: f })
            .collect();
        self.states = InstanceStates::new(self.part_ids.len());
        self.bindings = match Bindings::resolve(&document.bindings, &parts, &mut self.catalog) {
            Ok(b) => {
                b.apply_all(&self.store, &mut self.states);
                Some(b)
            }
            Err(e) => {
                log::error!("bindings rejected: {e}");
                None
            }
        };
        self.states.mark_all();
        // Integrated motions keep their state unless the reload changes a motion: the panels or
        // the physics settings alone do not.
        if document.all_motions() != self.document.all_motions() {
            self.load_motions(&document);
        }
        if yields(&document) != yields(&self.document) {
            self.load_shapes(&document);
        }
        self.load_see_through(&document);
        self.open = document
            .panels
            .iter()
            .enumerate()
            .filter(|(_, p)| p.opens_at_load())
            .map(|(spec, _)| Open {
                spec,
                subject: None,
                anchor: None,
            })
            .collect();
        log::info!(
            "document: {} bindings over {} parts, {} panels, {} rules",
            document.bindings.len(),
            self.bindings.as_ref().map_or(0, |b| b.len()),
            document.panels.len(),
            document.rules.len()
        );
        self.history_patterns = history_patterns(&document);
        let known: Vec<SignalId> = self
            .catalog
            .entries_from(0)
            .filter(|(_, p)| self.history_patterns.iter().any(|g| dt_data::glob(g, p)))
            .map(|(id, _)| id)
            .collect();
        self.history.retain(|id| known.contains(&id));
        for id in known {
            self.history.track(id, History::DEFAULT_CAPACITY);
        }
        let camera = document
            .camera
            .clone()
            .filter(|c| Some(c) != self.document.camera.as_ref());
        self.document = document;
        if let Some(to) = camera {
            self.wish(if self.loaded {
                Wish::View(ViewLink { to, transition: None })
            } else {
                Wish::Start(to)
            });
        }
        self.loaded = true;
        if let Some(s) = self.saved.take() {
            self.restore(s);
        }
    }

    pub(crate) fn wish(&mut self, w: Wish) {
        if self.wishes.len() < MAX_WISHES {
            self.wishes.push(w);
        }
    }

    fn instance_of(&self, part_id: u64) -> Option<usize> {
        self.part_ids.iter().position(|&p| p == part_id)
    }

    /// Puts selection and panels back without the click events that made them. Parts and panels
    /// that are gone stay away.
    fn restore(&mut self, saved: Saved) {
        let i = saved.selected.and_then(|id| self.instance_of(id));
        self.select(i);
        self.open = saved
            .panels
            .into_iter()
            .filter_map(|p| {
                let subject = match p.part {
                    Some(id) => Some(self.instance_of(id)?),
                    None => None,
                };
                Some(Open {
                    spec: self.document.panels.iter().position(|s| s.id == p.id)?,
                    subject,
                    anchor: p.anchor,
                })
            })
            .collect();
    }

    /// Runs `f` on the parts, the mesh names and the catalog. Document entries select parts by the
    /// meshes of the scene, also those that force gave another one.
    fn resolve<T>(&mut self, f: impl FnOnce(&[MotionPart], &[String], &mut Catalog) -> T) -> T {
        let scene_mesh = |i: usize| self.scene_mesh.get(&i).copied().unwrap_or(self.tails[i][0]);
        let parts: Vec<MotionPart> = (0..self.part_ids.len())
            .map(|i| MotionPart {
                part_id: self.part_ids[i],
                family: &self.families[i],
                mesh: self
                    .mesh_names
                    .get(scene_mesh(i) as usize)
                    .map_or(&self.families[i], |m| m),
                n: self.ordinals[i],
                parent: self.parents[i],
                groups: self.groups.of(i),
            })
            .collect();
        f(&parts, &self.mesh_names, &mut self.catalog)
    }

    /// Follows the document's `see_through` from here on. The caller restyles all parts.
    fn load_see_through(&mut self, document: &Document) {
        let materials: Vec<u32> = self.tails.iter().map(|t| t[1]).collect();
        let names = std::mem::take(&mut self.materials);
        let name = |i: usize| names.get(materials[i] as usize).map(String::as_str);
        let resolved = self.resolve(|parts, _, _| SeeThrough::resolve(&document.see_through, parts, name));
        self.see_through = resolved.unwrap_or_else(|e| {
            log::error!("see_through rejected: {e}");
            SeeThrough::default()
        });
        self.see_through.problems().iter().for_each(|p| log::warn!("{p}"));
        self.see_through.update(&self.catalog, &self.store);
        self.materials = names;
    }

    /// Gives parts their own mesh back and follows the document's `yields` from here on.
    fn load_shapes(&mut self, document: &Document) {
        for (i, mesh) in std::mem::take(&mut self.scene_mesh) {
            self.tails[i][0] = mesh;
            self.stale.push(i);
        }
        let shapes = self.resolve(|parts, names, catalog| {
            let mesh = |name: &str| names.iter().position(|m| m == name);
            Shapes::resolve(yields(document), parts, mesh, catalog)
        });
        self.shapes = match shapes {
            Ok(s) => {
                s.problems().iter().for_each(|p| log::warn!("{p}"));
                s
            }
            Err(e) => {
                log::error!("yields rejected: {e}");
                Shapes::default()
            }
        };
    }

    fn load_motions(&mut self, document: &Document) {
        for &i in self.motions.affected() {
            self.poses[i] = self.rest[i];
            self.stale.push(i);
        }
        // With the poses of the runtime's dynamic bodies (record D35).
        let specs = document.all_motions();
        self.motions = match self.resolve(|parts, _, catalog| Motions::resolve(&specs, parts, catalog)) {
            Ok(m) => m,
            Err(e) => {
                log::error!("motions rejected: {e}");
                Motions::default()
            }
        };
        self.motion_time = None;
        if !specs.is_empty() {
            log::info!(
                "motions: {} entries moving {} parts",
                specs.len(),
                self.motions.affected().len()
            );
        }
    }

    /// Gives parts the mesh of the stage their signal says.
    fn reshape(&mut self) {
        for (i, mesh) in self.shapes.update(&self.store) {
            self.tails[i][0] = match mesh {
                Some(m) => {
                    self.scene_mesh.entry(i).or_insert(self.tails[i][0]);
                    m as u32
                }
                None => self.scene_mesh.remove(&i).unwrap_or(self.tails[i][0]),
            };
            self.stale.push(i);
        }
    }

    /// Index of the mesh instance `i` has now.
    pub fn mesh(&self, i: usize) -> usize {
        self.tails[i][0] as usize
    }

    /// World bounding sphere of instance `i` at its current pose.
    fn sphere(&self, i: usize) -> [f32; 4] {
        let s = self.spheres[self.mesh(i)];
        let c = self.poses[i].transform_point3(Vec3::new(s[0], s[1], s[2]));
        [c.x, c.y, c.z, s[3]]
    }

    /// Runs one rule or button action about part `subject`; `at` anchors opened world panels.
    pub fn run(&mut self, action: &Action, subject: Option<usize>, at: Option<[f32; 3]>) {
        match action {
            Action::Open(id) => {
                let Some(spec) = self.document.panels.iter().position(|p| &p.id == id) else {
                    log::warn!("no panel {id:?}");
                    return;
                };
                // One pop-up (a world panel without `at`) at a time; other panels open once.
                let panels = &self.document.panels;
                let popup = |p: &PanelSpec| p.place == Place::World && p.at.is_none();
                let replaces = popup(&panels[spec]);
                self.open
                    .retain(|o| o.spec != spec && !(replaces && popup(&panels[o.spec])));
                // Keep the anchor in the subject's frame so the panel follows a moving part.
                let anchor = match (at, subject) {
                    (Some(a), Some(i)) => Some(self.poses[i].inverse().transform_point3(Vec3::from(a)).to_array()),
                    (a, _) => a,
                };
                self.open.push(Open { spec, subject, anchor });
            }
            Action::Close(id) => {
                let panels = &self.document.panels;
                self.open.retain(|o| {
                    let p = &panels[o.spec];
                    if id == "*" {
                        // Escape closes pop-ups; panels pinned with `at` stay.
                        !(p.place == Place::World && p.at.is_none())
                    } else {
                        &p.id != id
                    }
                });
            }
            Action::Set { .. } | Action::Toggle(_) => {
                let now = web_time::SystemTime::now()
                    .duration_since(web_time::UNIX_EPOCH)
                    .map_or(0, |d| d.as_nanos() as i64);
                let s = subject.and_then(|i| subject_at(&self.part_ids, &self.families, &self.ordinals, i));
                if let Some(sample) = action_sample(action, s.as_ref(), &mut self.catalog, &self.store, now) {
                    self.store.write(&[sample]);
                    self.history.record(&[sample]);
                }
            }
            Action::View(link) => {
                let s = subject.and_then(|i| subject_at(&self.part_ids, &self.families, &self.ordinals, i));
                match link.to.about(s.as_ref()) {
                    Some(to) => self.wish(Wish::View(ViewLink { to, ..link.clone() })),
                    None => log::warn!("view {:?} needs a part", link.to),
                }
            }
            Action::Scene(link) => {
                let at = subject.map(|i| self.centers[i]).or(at.map(|[x, y, z]| [x, y, z, 0.0]));
                self.wish(Wish::Scene { link: link.clone(), at });
            }
            Action::Back(to) => self.wish(Wish::Back(*to)),
        }
    }

    /// The part an event is about: `data.instance`, and its PartId and family.
    fn event_part(&self, e: &Event) -> Option<usize> {
        e.data
            .get("instance")
            .and_then(|v| v.as_u64())
            .map(|i| i as usize)
            .filter(|&i| i < self.part_ids.len())
    }

    fn apply_rules(&mut self, e: &Event) {
        let instance = self.event_part(e);
        let part = instance.map(|i| (self.part_ids[i], self.families[i].as_str()));
        let at = e
            .data
            .get("position")
            .and_then(|p| serde_json::from_value::<[f32; 3]>(p.clone()).ok());
        let actions: Vec<Action> = self
            .document
            .rules
            .iter()
            .filter(|r| r.matches(e, part))
            .flat_map(|r| r.actions.clone())
            .collect();
        for a in &actions {
            self.run(a, instance, at);
        }
    }

    /// The panel and the node path that an event names.
    fn event_node(&self, e: &Event) -> Option<(usize, Vec<usize>)> {
        let panel = e.data.get("panel")?.as_str()?;
        let path = serde_json::from_value(e.data.get("node")?.clone()).ok()?;
        Some((self.document.panels.iter().position(|p| p.id == panel)?, path))
    }

    /// Runs the actions of the place that a click on a map hit.
    fn press_place(&mut self, e: &Event) {
        let Some((spec, path)) = self.event_node(e) else {
            return;
        };
        let Some(Node::Map { spec: map, .. }) = self.document.panels[spec].node_at(&path) else {
            return;
        };
        let place = e.data["place_index"].as_u64().and_then(|i| map.places.get(i as usize));
        let actions = place.map(|p| p.actions.clone()).unwrap_or_default();
        let subject = self
            .open
            .iter()
            .find(|o| o.spec == spec)
            .and_then(|o| self.subject_of(o));
        let at = serde_json::from_value(e.data["position"].clone()).ok();
        for a in &actions {
            self.run(a, subject, at);
        }
    }

    fn press_button(&mut self, e: &Event) {
        let Some((spec, path)) = self.event_node(e) else {
            return;
        };
        let spec = &self.document.panels[spec];
        let Some((_, actions)) = spec.pressed(&path) else {
            return;
        };
        let subject = self.event_part(e);
        // A `scene` action goes in where the panel stands; panels opened by an action keep to theirs.
        let at = subject.is_none().then(|| self.panel_point(e)).flatten();
        for a in &actions {
            self.run(a, subject, at.filter(|_| matches!(a, Action::Scene(_))));
        }
    }

    /// Where the world panel that an event names stands.
    fn panel_point(&mut self, e: &Event) -> Option<[f32; 3]> {
        let (spec, _) = self.event_node(e)?;
        let panel = &self.document.panels[spec];
        let Some(at) = &panel.at else {
            return self.open.iter().find(|o| o.spec == spec)?.anchor;
        };
        let mut p = [0.0f32; 3];
        for (p, c) in p.iter_mut().zip(at) {
            *p = Resolver::coord(c, None, &mut self.catalog, &self.store)? as f32;
        }
        Some(p)
    }

    fn subject_of(&self, o: &Open) -> Option<usize> {
        match self.document.panels[o.spec].subject {
            SubjectFrom::Event => o.subject,
            SubjectFrom::Selection => self.selected,
        }
    }
}

pub struct Twin {
    pub bus: Bus<World>,
    pub world: World,
    conn: Option<Connection>,
    /// Server signal id -> local id.
    remap: Vec<Option<SignalId>>,
    last_hover: Option<Option<u64>>,
    last_camera: Option<([f32; 3], [f32; 3])>,
    last_camera_sent: web_time::Instant,
    pub got_document: bool,
    pub got_samples: bool,
    pub closed: Option<String>,
    /// The last `sync_scene` drew something, so an empty document must clear it.
    had_marks: bool,
    /// What the last `sync_scene` drew, for headless checks: points, color, dash, closed.
    pub marks: Vec<serde_json::Value>,
    /// With `collect_events`, every dispatched event, until `take_events`.
    outbox: Vec<Event>,
    pub collect_events: bool,
}

fn gpu_instance(x: &Affine3A, [mesh, material, part_lo, part_hi]: [u32; 4]) -> GpuInstance {
    let (m, t) = (x.matrix3, x.translation);
    GpuInstance {
        rows: [
            [m.x_axis.x, m.y_axis.x, m.z_axis.x, t.x],
            [m.x_axis.y, m.y_axis.y, m.z_axis.y, t.y],
            [m.x_axis.z, m.y_axis.z, m.z_axis.z, t.z],
        ],
        mesh,
        material,
        part_lo,
        part_hi,
    }
}

/// Glob patterns of the signals the document's charts and trails read.
fn history_patterns(doc: &Document) -> Vec<String> {
    fn pattern(t: &str) -> String {
        ["{n}", "{part}", "{family}"]
            .iter()
            .fold(t.to_owned(), |s, p| s.replace(p, "*"))
    }
    fn walk(n: &Node, out: &mut Vec<String>) {
        if let Node::Chart { chart, x, .. } = n {
            out.extend(chart.iter().map(|c| pattern(c.signal())));
            out.extend(x.iter().map(|x| pattern(x)));
        }
        for c in n.children().unwrap_or(&[]) {
            walk(c, out);
        }
    }
    let mut out = Vec::new();
    for p in &doc.panels {
        for n in p.nodes() {
            walk(n, &mut out);
        }
    }
    for s in &doc.scene {
        if let dt_data::SceneSpec::Trail { trail, .. } = s {
            out.extend(trail.iter().map(|t| pattern(t)));
        }
    }
    out.sort();
    out.dedup();
    out
}

fn expand_title(t: &str, s: Option<&Subject>) -> String {
    dt_data::expand(t, s).unwrap_or_else(|| dt_data::MISSING.to_owned())
}

impl Twin {
    /// `families` holds the mesh family of each mesh. With `url`, joins a runtime as a viewer.
    pub fn new(source: &str, scene: &RenderScene, meta: &crate::Meta, url: Option<&str>) -> Self {
        let families = &meta.families;
        let conn = url.map(|url| {
            let c = Connection::connect(url);
            c.send(&ClientMsg::Hello {
                role: Role::Viewer,
                signals: Some("*".into()),
                events: Vec::new(),
                max_rate_hz: 60.0,
            });
            c
        });
        let families: Vec<String> = scene
            .instances
            .iter()
            .map(|i| families.get(i.mesh as usize).cloned().unwrap_or_default())
            .collect();
        let mut counts = std::collections::HashMap::<&str, usize>::new();
        let ordinals = families
            .iter()
            .map(|f| {
                let c = counts.entry(f).or_default();
                *c += 1;
                *c - 1
            })
            .collect();
        let centers = scene
            .instances
            .iter()
            .map(|i| {
                let s = scene.meshes[i.mesh as usize].sphere;
                let r = i.rows;
                let c = Vec3::new(
                    r[0][0] * s[0] + r[0][1] * s[1] + r[0][2] * s[2] + r[0][3],
                    r[1][0] * s[0] + r[1][1] * s[1] + r[1][2] * s[2] + r[1][3],
                    r[2][0] * s[0] + r[2][1] * s[1] + r[2][2] * s[2] + r[2][3],
                );
                let k = Vec3::new(r[0][0], r[1][0], r[2][0]).length();
                [c.x, c.y, c.z, s[3] * k]
            })
            .collect();
        let rest: Vec<Affine3A> = scene
            .instances
            .iter()
            .map(|i| {
                let r = i.rows;
                Affine3A::from_cols_array(&[
                    r[0][0], r[1][0], r[2][0], r[0][1], r[1][1], r[2][1], r[0][2], r[1][2], r[2][2], r[0][3], r[1][3],
                    r[2][3],
                ])
            })
            .collect();
        let world = World {
            centers,
            poses: rest.clone(),
            rest,
            tails: scene
                .instances
                .iter()
                .map(|i| [i.mesh, i.material, i.part_lo, i.part_hi])
                .collect(),
            spheres: scene.meshes.iter().map(|m| m.sphere).collect(),
            mesh_names: meta.meshes.clone(),
            parents: (0..scene.instances.len())
                .map(|i| meta.parents.get(i).copied().flatten().map(|p| p as usize))
                .collect(),
            groups: meta.groups.clone(),
            materials: meta.materials.clone(),
            see_through: SeeThrough::default(),
            shapes: Shapes::default(),
            scene_mesh: HashMap::new(),
            motions: Motions::default(),
            stale: Vec::new(),
            motion_time: None,
            history: History::default(),
            history_patterns: Vec::new(),
            part_ids: scene
                .instances
                .iter()
                .map(|i| i.part_lo as u64 | (i.part_hi as u64) << 32)
                .collect(),
            ordinals,
            families,
            catalog: Catalog::default(),
            store: Store::default(),
            bindings: None,
            states: InstanceStates::new(scene.instances.len()),
            document: Document::default(),
            layers: Layers::default(),
            selected: None,
            restyle: Vec::new(),
            open: Vec::new(),
            maps: Default::default(),
            resolver: Resolver::default(),
            loaded: false,
            saved: None,
            wishes: Vec::new(),
        };
        let mut bus = Bus::new(source, 256);
        // Built-in hooks; apps add their own with `bus.on`.
        bus.on("dt.part.click", |e, w: &mut World, _| {
            let i = w.event_part(e);
            w.select(i);
        });
        bus.on("dt.ui.button", |e, w, _| w.press_button(e));
        bus.on("dt.map.click", |e, w, _| w.press_place(e));
        bus.on("dt.key.down", |e, w, _| {
            if e.data.get("key").and_then(|k| k.as_str()) == Some("Escape") {
                w.run(&Action::Close("*".into()), None, None);
            }
        });
        bus.on("*", |e, w, _| w.apply_rules(e));
        Self {
            bus,
            world,
            conn,
            remap: Vec::new(),
            last_hover: None,
            last_camera: None,
            last_camera_sent: web_time::Instant::now(),
            got_document: false,
            got_samples: false,
            closed: None,
            had_marks: false,
            marks: Vec::new(),
            outbox: Vec::new(),
            collect_events: false,
        }
    }

    /// Replaces the document (bindings, panels, rules, scene, theme), as a runtime would.
    pub fn load_document(&mut self, document: Document) {
        self.world.load(document);
        self.got_document = true;
    }

    /// Selection and open panels, to `restore` them in this scene later.
    pub fn save(&self) -> Saved {
        let w = &self.world;
        Saved {
            selected: w.selected.map(|i| w.part_ids[i]),
            panels: w
                .open
                .iter()
                .map(|o| SavedPanel {
                    id: w.document.panels[o.spec].id.clone(),
                    part: o.subject.map(|i| w.part_ids[i]),
                    anchor: o.anchor,
                })
                .collect(),
        }
    }

    /// Puts `saved` back; without a document yet, once it is there.
    pub fn restore(&mut self, saved: Saved) {
        if self.world.loaded {
            self.world.restore(saved);
        } else {
            self.world.saved = Some(saved);
        }
    }

    /// Takes over the signals of `from`, a twin of the same plant in another scene: latest values
    /// and the history that its charts kept.
    pub fn inherit(&mut self, from: &Twin) {
        let (old, new) = (&from.world, &mut self.world);
        let mut samples = Vec::new();
        for (id, path) in old.catalog.entries_from(0) {
            if old.store.get(id).is_none() {
                continue;
            }
            let local = new.catalog.intern(path);
            if old.history.is_tracked(id) {
                new.history.track(local, History::DEFAULT_CAPACITY);
                let past: Vec<Sample> = old
                    .history
                    .since(id, i64::MIN)
                    .map(|(time_ns, value)| Sample {
                        id: local,
                        time_ns,
                        quality: Quality::Good,
                        value,
                    })
                    .collect();
                new.history.record(&past);
            }
            samples.push(Sample {
                id: local,
                ..old.store.sample(id)
            });
        }
        new.store.write(&samples);
        self.got_samples |= !samples.is_empty();
    }

    pub(crate) fn has_wishes(&self) -> bool {
        !self.world.wishes.is_empty()
    }

    pub(crate) fn take_wishes(&mut self) -> Vec<Wish> {
        std::mem::take(&mut self.world.wishes)
    }

    /// Writes signal values by path at `time_ns` (Unix nanoseconds), as a runtime batch would:
    /// bindings, panels, charts and rules see them on the next `update`.
    pub fn write<'a>(&mut self, values: impl IntoIterator<Item = (&'a str, f64)>, time_ns: i64) {
        let w = &mut self.world;
        let samples: Vec<Sample> = values
            .into_iter()
            .map(|(path, value)| {
                let id = w.catalog.intern(path);
                if !w.history.is_tracked(id) && w.history_patterns.iter().any(|g| dt_data::glob(g, path)) {
                    w.history.track(id, History::DEFAULT_CAPACITY);
                }
                Sample {
                    id,
                    time_ns,
                    quality: Quality::Good,
                    value,
                }
            })
            .collect();
        w.store.write(&samples);
        w.history.record(&samples);
        self.got_samples |= !samples.is_empty();
    }

    /// Queues an app event; hooks and rules see it on the next `update`.
    pub fn emit(&mut self, kind: &str, data: serde_json::Value) {
        self.bus.emit(kind, data);
    }

    /// Selects the instance with `part_id` (none: clears the selection) through a click event, so
    /// rules run as for a click in the view. False when no instance has that id.
    pub fn select_part(&mut self, part_id: Option<u64>) -> bool {
        let instance = match part_id {
            Some(id) => match self.world.part_ids.iter().position(|&p| p == id) {
                Some(i) => Some(i),
                None => return false,
            },
            None => None,
        };
        // Pop-ups anchor at the top of the part's bounding sphere, as a click would on its top.
        let position = instance.map(|i| {
            let c = self.world.centers[i];
            [c[0], c[1], c[2] + c[3]]
        });
        let w = &self.world;
        self.bus.emit(
            "dt.part.click",
            serde_json::json!({
                "part_id": part_id,
                "instance": instance,
                "family": instance.map(|i| &w.families[i]),
                "n": instance.map(|i| w.ordinals[i]),
                "position": position,
                "source": "app",
            }),
        );
        true
    }

    /// The part id of the `n`th part of `family` (the `{n}` of signal paths).
    pub fn part_id(&self, family: &str, n: usize) -> Option<u64> {
        let w = &self.world;
        (0..w.part_ids.len())
            .find(|&i| w.ordinals[i] == n && w.families[i] == family)
            .map(|i| w.part_ids[i])
    }

    /// Bounding sphere (center, radius) of the part with `part_id` in world space.
    pub fn part_sphere(&self, part_id: u64) -> Option<[f32; 4]> {
        let w = &self.world;
        w.part_ids.iter().position(|&p| p == part_id).map(|i| w.centers[i])
    }

    /// Part count per mesh family; `{n}` in a signal path runs from 0 below it.
    pub fn family_counts(&self) -> std::collections::BTreeMap<&str, usize> {
        let mut counts = std::collections::BTreeMap::new();
        for f in &self.world.families {
            *counts.entry(f.as_str()).or_default() += 1;
        }
        counts
    }

    /// Events dispatched since the last call (only with `collect_events`).
    pub fn take_events(&mut self) -> Vec<Event> {
        std::mem::take(&mut self.outbox)
    }

    pub fn connected(&self) -> bool {
        self.conn.is_some() && self.closed.is_none()
    }

    /// Applies changes to the live layers, as the runtime sends them.
    pub fn receive_layers(&mut self, changes: Vec<LayerChange>) {
        for c in changes {
            if let Err(e) = self.world.layers.follow(c) {
                log::error!("layer change refused: {e}");
            }
        }
    }

    /// Takes in catalog additions of a runtime's store: `(runtime signal id, path)` pairs, as a
    /// stream connection's `catalog` frame carries them. An in-process reader (the runtime's
    /// renderer) calls this and `receive_batch` instead of connecting.
    pub fn receive_catalog(&mut self, signals: Vec<(SignalId, String)>) {
        for (sid, path) in signals {
            let local = self.world.catalog.intern(&path);
            if self.world.history_patterns.iter().any(|g| dt_data::glob(g, &path)) {
                self.world.history.track(local, History::DEFAULT_CAPACITY);
            }
            if self.remap.len() <= sid as usize {
                self.remap.resize(sid as usize + 1, None);
            }
            self.remap[sid as usize] = Some(local);
        }
    }

    /// Takes in samples with runtime signal ids; ids not yet in a `receive_catalog` are dropped.
    pub fn receive_batch(&mut self, mut samples: Vec<Sample>) {
        samples.retain_mut(|s| match self.remap.get(s.id as usize).copied().flatten() {
            Some(local) => {
                s.id = local;
                true
            }
            None => false,
        });
        self.world.store.write(&samples);
        self.world.history.record(&samples);
        self.got_samples |= !samples.is_empty();
    }

    /// Takes in what the runtime sent, runs the hooks of queued events, sends the events out and
    /// applies changed signals to instance states.
    pub fn update(&mut self) {
        let incoming = self.conn.as_ref().map(Connection::poll).unwrap_or_default();
        for inc in incoming {
            match inc {
                Incoming::Opened => log::info!("connected"),
                Incoming::Closed(why) => {
                    log::warn!("connection closed: {why}");
                    self.closed = Some(why);
                }
                Incoming::Control(ServerMsg::Document { document }) => {
                    self.world.load(*document);
                    self.got_document = true;
                }
                Incoming::Control(ServerMsg::Catalog { signals }) => self.receive_catalog(signals),
                Incoming::Control(ServerMsg::Layers { changes }) => self.receive_layers(changes),
                Incoming::Batch(samples) => self.receive_batch(samples),
                Incoming::Control(ServerMsg::Error { message }) => log::warn!("server: {message}"),
                Incoming::Control(ServerMsg::Event { .. }) => {}
            }
        }
        for event in self.bus.dispatch(&mut self.world) {
            if !event.conflates() {
                log::info!("event {} {}", event.kind, event.data);
            }
            if self.collect_events {
                self.outbox.push(event.clone());
            }
            if let Some(conn) = &self.conn {
                conn.send(&ClientMsg::Event { event });
            }
        }
        let w = &mut self.world;
        let dirty = w.store.take_dirty();
        if let Some(b) = &w.bindings {
            b.apply(&w.store, &dirty, &mut w.states);
        }
        w.restyle.extend(w.see_through.update(&w.catalog, &w.store));
    }

    /// The style of instance `i` from its bindings, the selection and the document's `see_through`,
    /// as `upload` writes it.
    pub fn style(&self, i: usize) -> InstanceStyle {
        let s: InstanceState = self.world.states.get(i);
        let selected = if self.world.selected == Some(i) {
            STATE_SELECTED
        } else {
            0
        };
        InstanceStyle {
            color: s.color,
            flags: s.flags | selected,
            outline: s.outline,
            ..Default::default()
        }
        .see_through(self.world.see_through.level(i))
    }

    /// Whether document motions are moving parts, so every frame differs.
    pub fn animating(&self) -> bool {
        !self.world.motions.is_empty()
    }

    /// Moves parts to their motion poses at `time` seconds and gives yielding ones their mesh:
    /// updates poses and centers and rewrites the changed instances. Runs after `update`, so it
    /// sees this frame's signals.
    pub fn animate(&mut self, renderer: &mut Renderer, queue: &wgpu::Queue, time: f64) {
        let w = &mut self.world;
        w.reshape();
        if w.motions.is_empty() && w.stale.is_empty() {
            return;
        }
        let dt = w.motion_time.map_or(0.0, |t0| (time - t0).max(0.0));
        w.motion_time = Some(time);
        w.motions.evaluate(time, dt, &w.store, &w.rest, &mut w.poses);
        let mut moved = std::mem::take(&mut w.stale);
        moved.extend_from_slice(w.motions.affected());
        moved.sort_unstable();
        moved.dedup();
        for &i in &moved {
            w.centers[i] = w.sphere(i);
        }
        // One write per run of nearby instances; the gaps carry their current poses.
        const GAP: usize = 8;
        let mut k = 0;
        while k < moved.len() {
            let first = moved[k];
            let mut last = first;
            while k < moved.len() && moved[k] <= last + GAP {
                last = moved[k];
                k += 1;
            }
            let run: Vec<GpuInstance> = (first..=last).map(|i| gpu_instance(&w.poses[i], w.tails[i])).collect();
            renderer.set_instances(queue, first, &run);
        }
    }

    /// What motion did, for headless checks: every moved part with its mesh, parent, rest and
    /// current transforms (3x4 rows), and the signal values the motions read.
    pub fn motion_report(&self) -> serde_json::Value {
        let w = &self.world;
        let rows = |x: &Affine3A| gpu_instance(x, [0; 4]).rows;
        let parts: Vec<serde_json::Value> = w
            .motions
            .affected()
            .iter()
            .map(|&i| {
                serde_json::json!({
                    "instance": i,
                    "part": w.part_ids[i],
                    "mesh": w.mesh_names.get(w.mesh(i)),
                    "family": w.families[i],
                    "n": w.ordinals[i],
                    "parent": w.parents[i],
                    "own": w.motions.has_steps(i),
                    "rest": rows(&w.rest[i]),
                    "pose": rows(&w.poses[i]),
                })
            })
            .collect();
        let signals: serde_json::Map<String, serde_json::Value> = w
            .motions
            .signals()
            .into_iter()
            .filter_map(|id| Some((w.catalog.path(id)?.to_owned(), w.store.get(id)?.into())))
            .collect();
        serde_json::json!({ "parts": parts, "signals": signals })
    }

    /// Uploads changed instance styles.
    pub fn upload(&mut self, renderer: &mut Renderer, queue: &wgpu::Queue) {
        if let Some((a, b)) = self.world.states.take_dirty() {
            let styles: Vec<InstanceStyle> = (a..b).map(|i| self.style(i)).collect();
            renderer.set_styles(queue, a, &styles);
        }
        let mut restyle = std::mem::take(&mut self.world.restyle);
        restyle.sort_unstable();
        restyle.dedup();
        // One write per run of neighbours: a see-through amount can change thousands of parts.
        for run in restyle.chunk_by(|a, b| a + 1 == *b) {
            let styles: Vec<InstanceStyle> = run.iter().map(|&i| self.style(i)).collect();
            renderer.set_styles(queue, run[0], &styles);
        }
    }

    /// Resolves the open panels and hands them to `ui`; panels that closed are removed.
    /// The maps in open panels, with the colors that signals give their places now.
    pub(crate) fn map_nodes(&mut self) -> Vec<MapNode> {
        fn walk<'a>(
            nodes: impl Iterator<Item = &'a Node>,
            path: &mut Vec<usize>,
            out: &mut Vec<(Vec<usize>, &'a Node)>,
        ) {
            for (i, n) in nodes.enumerate() {
                path.push(i);
                if matches!(n, Node::Map { .. }) {
                    out.push((path.clone(), n));
                }
                walk(n.children().unwrap_or(&[]).iter(), path, out);
                path.pop();
            }
        }
        let w = &mut self.world;
        let mut out = Vec::new();
        for o in &w.open {
            let panel = &w.document.panels[o.spec];
            let mut found = Vec::new();
            walk(panel.nodes(), &mut Vec::new(), &mut found);
            let subject = w.subject_of(o);
            let s = subject.and_then(|i| subject_at(&w.part_ids, &w.families, &w.ordinals, i));
            for (path, node) in found {
                let Node::Map { map, spec, boxed } = node else {
                    continue;
                };
                let colors = spec.places.iter().map(|p| {
                    let v = Resolver::value(p.signal.as_ref()?, s.as_ref(), &mut w.catalog, &w.store)?;
                    v.is_finite().then(|| dt_data::map_color(&p.colors, v))?
                });
                out.push(MapNode {
                    panel: panel.id.clone(),
                    path,
                    source: map.clone(),
                    colors: colors.collect(),
                    spec: spec.clone(),
                    size: (boxed.width, boxed.height),
                });
            }
        }
        out
    }

    pub fn sync_panels(&mut self, ui: &mut dt_ui::Ui) {
        let w = &mut self.world;
        let opens = w.open.clone();
        let mut keys = Vec::new();
        for o in &opens {
            let subject = w.subject_of(o);
            let spec = &w.document.panels[o.spec];
            let s = subject.and_then(|i| subject_at(&w.part_ids, &w.families, &w.ordinals, i));
            let mut ctx = Ctx {
                catalog: &mut w.catalog,
                store: &w.store,
                history: &mut w.history,
                resolver: &mut w.resolver,
                bindings: w.bindings.as_ref(),
                maps: &w.maps,
                panel: &spec.id,
            };
            let anchor = match (spec.place, &spec.at, o.anchor) {
                (Place::Hud(d), ..) => dt_ui::Anchor::Screen(present::dock(d)),
                (Place::World, Some(at), _) => match ctx.point(at, s.as_ref()) {
                    Some(p) => dt_ui::Anchor::World(p.to_array()),
                    None => continue,
                },
                (Place::World, None, Some(a)) => dt_ui::Anchor::World(match o.subject {
                    Some(i) => w.poses[i].transform_point3(Vec3::from(a)).to_array(),
                    None => a,
                }),
                // A world panel opened without a position has nowhere to go.
                (Place::World, None, None) => continue,
            };
            let nodes: Vec<Node> = spec.nodes().cloned().collect();
            let body = ctx.nodes(&nodes, &[], s.as_ref());
            let content = dt_ui::Content {
                look: present::look(&spec.style.layered(&w.document.theme), spec.place == Place::World),
                title: expand_title(&spec.title, s.as_ref()),
                body,
                surface: spec.surface.as_ref().map(present::surface),
            };
            ui.show(&spec.id, anchor, content);
            keys.push(spec.id.clone());
        }
        ui.retain(|k| keys.iter().any(|x| x == k));
    }

    /// Resolves the document's scene overlays and hands them to the renderer; `time` (seconds)
    /// drives marker pulses.
    pub fn sync_scene(&mut self, renderer: &mut Renderer, device: &wgpu::Device, queue: &wgpu::Queue, time: f32) {
        let w = &mut self.world;
        if w.document.scene.is_empty() && !self.had_marks {
            return;
        }
        let parts = Parts {
            part_ids: &w.part_ids,
            families: &w.families,
            ordinals: &w.ordinals,
            centers: &w.centers,
        };
        let mut ctx = Ctx {
            catalog: &mut w.catalog,
            store: &w.store,
            history: &mut w.history,
            resolver: &mut w.resolver,
            bindings: w.bindings.as_ref(),
            maps: &w.maps,
            panel: "",
        };
        let marks = ctx.marks(&w.document.scene, &parts, time);
        let paths: Vec<dt_renderer::Path> = marks.iter().map(|m| m.path()).collect();
        renderer.set_paths(device, queue, &paths);
        self.had_marks = !marks.is_empty();
        self.marks = marks
            .iter()
            .map(|m| serde_json::json!({ "points": m.points.len(), "color": m.color, "dash": m.dash, "closed": m.closed }))
            .collect();
    }

    /// Turns a pick into a click or a hover event (sent when the hovered part changes).
    pub fn on_pick(&mut self, pick: Pick, click: bool) {
        let part = pick.hit.map(|h| h.part_id);
        if click {
            let data = match pick.hit {
                Some(h) => serde_json::json!({
                    "part_id": h.part_id,
                    "instance": h.instance,
                    "family": self.world.families.get(h.instance as usize),
                    "n": self.world.ordinals.get(h.instance as usize),
                    "position": h.position.to_array(),
                    "pixel": [pick.pixel.0, pick.pixel.1],
                }),
                None => serde_json::json!({ "part_id": null, "pixel": [pick.pixel.0, pick.pixel.1] }),
            };
            self.bus.emit("dt.part.click", data);
        } else if self.last_hover != Some(part) {
            self.last_hover = Some(part);
            self.bus.emit("dt.part.hover", serde_json::json!({ "part_id": part }));
        }
    }

    /// Sends `dt.scan.click` and writes the clicked point to `scan/<id>/pick/{x,y,z}` (its
    /// coordinates in the source file) and `scan/<id>/pick/point`, for panels to show.
    pub fn on_scan_click(&mut self, data: serde_json::Value) {
        self.write_pick("scan", "point", &data);
        self.bus.emit("dt.scan.click", data);
    }

    /// The same for splats: `dt.splat.click`, `splat/<id>/pick/{x,y,z}` and `splat/<id>/pick/splat`.
    pub fn on_splat_click(&mut self, data: serde_json::Value) {
        self.write_pick("splat", "splat", &data);
        self.bus.emit("dt.splat.click", data);
    }

    /// `index` names the field of `data` that holds the point's place in the file.
    fn write_pick(&mut self, kind: &str, index: &str, data: &serde_json::Value) {
        let id = if kind == "scan" { &data["scan"] } else { &data["splats"] };
        let (Some(id), Some(p)) = (id.as_str(), data["source_position"].as_array()) else {
            return;
        };
        let mut signals: Vec<(String, f64)> = ["x", "y", "z"]
            .iter()
            .zip(p)
            .filter_map(|(axis, v)| Some((format!("{kind}/{id}/pick/{axis}"), v.as_f64()?)))
            .collect();
        signals.extend(data[index].as_f64().map(|v| (format!("{kind}/{id}/pick/{index}"), v)));
        self.write(signals.iter().map(|(k, v)| (k.as_str(), *v)), crate::sim::unix_now_ns());
    }

    /// A click on a panel button at node `path` of panel `key`.
    pub fn press(&mut self, key: &str, path: &[usize]) {
        let w = &self.world;
        let subject = w
            .open
            .iter()
            .find(|o| w.document.panels[o.spec].id == key)
            .and_then(|o| w.subject_of(o));
        let label = w
            .document
            .panels
            .iter()
            .find(|p| p.id == key)
            .and_then(|p| p.pressed(path))
            .map(|(label, _)| label);
        self.bus.emit(
            "dt.ui.button",
            serde_json::json!({
                "panel": key,
                "node": path,
                "label": label,
                "instance": subject,
                "part_id": subject.map(|i| w.part_ids[i]),
            }),
        );
    }

    pub fn key(&mut self, key: &str) {
        self.bus.emit("dt.key.down", serde_json::json!({ "key": key }));
    }

    /// Sends a camera event when the camera moved, at most 10 per second.
    pub fn camera(&mut self, cam: &Camera) {
        let now = (cam.eye.to_array(), cam.target.to_array());
        if self.last_camera == Some(now) || self.last_camera_sent.elapsed().as_millis() < 100 {
            return;
        }
        self.last_camera = Some(now);
        self.last_camera_sent = web_time::Instant::now();
        self.bus
            .emit("dt.camera.move", serde_json::json!({ "eye": now.0, "target": now.1 }));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use dt_renderer::{InstanceInput, Material, MeshInput, PrepOptions};

    fn test_twin() -> Twin {
        let positions = [[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]];
        let normals = [[0.0, 0.0, 1.0]; 3];
        let indices = [0u32, 1, 2];
        let small = positions.map(|p| p.map(|v: f32| v * 0.5));
        let mesh = |positions| MeshInput {
            positions,
            normals: &normals,
            indices: &indices,
        };
        let scene = dt_renderer::build(
            &[mesh(&positions), mesh(&small)],
            &[InstanceInput {
                transform: Affine3A::IDENTITY,
                mesh: 0,
                material: 0,
                part_id: 1,
            }],
            vec![Material::paint([180, 180, 180])],
            &PrepOptions::default(),
        );
        let meta = crate::Meta {
            views: Vec::new(),
            families: vec!["roller".into()],
            meshes: vec!["roller_0".into(), "roller_0_flat".into()],
            parents: vec![None],
            groups: Default::default(),
            materials: vec!["wall".into()],
        };
        Twin::new("test", &scene, &meta, None)
    }

    #[test]
    fn history_drops_untracked_signals_on_document_reload() {
        let mut twin = test_twin();
        let doc_a: Document = serde_json::from_str(
            r#"{
                "panels": [{
                    "id": "p",
                    "place": { "hud": "top-left" },
                    "rows": [{ "chart": ["line/temp"], "window": 30 }]
                }]
            }"#,
        )
        .unwrap();
        twin.load_document(doc_a);
        twin.write([("line/temp", 55.0)], 1_000_000_000);
        let id = twin.world.catalog.get("line/temp").unwrap();
        assert!(twin.world.history.is_tracked(id));

        let doc_b: Document = serde_json::from_str(r#"{ "panels": [] }"#).unwrap();
        twin.load_document(doc_b);
        assert!(!twin.world.history.is_tracked(id));
    }

    #[test]
    fn a_see_through_level_follows_the_document_and_its_signal() {
        let mut twin = test_twin();
        let load = |twin: &mut Twin, doc: serde_json::Value| {
            twin.load_document(serde_json::from_value(doc).unwrap());
        };
        let level = |twin: &Twin| twin.style(0).flags & dt_renderer::STATE_SEE_THROUGH;
        let full = dt_renderer::STATE_SEE_THROUGH;
        assert_eq!(level(&twin), 0);
        let amount = serde_json::json!({ "signal": "view/walls", "default": 1 });
        load(
            &mut twin,
            serde_json::json!({ "see_through": [{ "material": "wall", "amount": amount }] }),
        );
        assert_eq!(level(&twin), full);
        twin.world.restyle.clear();
        twin.write([("view/walls", 0.0)], 1);
        twin.update();
        assert_eq!((level(&twin), &twin.world.restyle[..]), (0, &[0][..]));
        twin.write([("view/walls", 1.0)], 2);
        twin.update();
        assert_eq!(level(&twin), full);
        load(&mut twin, serde_json::json!({}));
        assert_eq!(level(&twin), 0);
    }

    #[test]
    fn a_part_shows_the_mesh_of_its_stage_and_its_own_again_after_a_reload() {
        let mut twin = test_twin();
        let doc = |over: u32| -> Document {
            serde_json::from_value(serde_json::json!({ "physics": { "bodies": [], "yields": [{
                "id": "y", "select": { "mesh": "roller_0" }, "stages": [{ "over": over, "mesh": "roller_0_flat" }]
            }] } }))
            .unwrap()
        };
        twin.load_document(doc(100));
        let stage = |twin: &mut Twin, k: f64| {
            twin.write([("physics/1/shape", k)], 1);
            twin.world.reshape();
            (
                twin.world.mesh(0),
                twin.world.sphere(0)[3],
                std::mem::take(&mut twin.world.stale),
            )
        };
        let (own, large, _) = stage(&mut twin, 0.0);
        assert_eq!(own, 0);
        let (flat, small, stale) = stage(&mut twin, 1.0);
        assert_eq!((flat, stale), (1, vec![0]));
        assert!((small - large * 0.5).abs() < 1e-5, "{large} -> {small}");
        assert!(
            stage(&mut twin, 1.0).2.is_empty(),
            "unchanged parts are not uploaded again"
        );
        // The new document picks by the scene's mesh, then finds the part at stage 1 as before.
        twin.load_document(doc(200));
        assert_eq!((twin.world.mesh(0), stage(&mut twin, 1.0).0), (0, 1));
        // A reload that leaves the yields as they are keeps its mesh.
        let mut moved = doc(200);
        moved.motions = serde_json::from_value(serde_json::json!([{
            "id": "m", "select": { "mesh": "roller_0" }, "motion": [{ "rotate": "y", "angle": 1.0 }]
        }]))
        .unwrap();
        twin.load_document(moved);
        assert_eq!((twin.world.mesh(0), twin.world.motions.affected()), (1, &[0][..]));
        assert_eq!(stage(&mut twin, 0.0).0, 0);
        assert!(twin.world.scene_mesh.is_empty());
    }

    #[test]
    fn a_click_on_a_map_runs_the_actions_of_its_place() {
        for file in ["site.json", "site-scan.json"] {
            let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../dt-runtime/documents");
            let doc = std::fs::read_to_string(path.join(file)).unwrap();
            let mut twin = test_twin();
            twin.load_document(serde_json::from_str(&doc).unwrap());
            let nodes = twin.map_nodes();
            assert_eq!(
                (nodes.len(), nodes[0].path.as_slice()),
                (1, [0, 0].as_slice()),
                "{file}"
            );
            // No signal has a value yet, so no place has a color.
            assert!(nodes[0].colors.iter().all(Option::is_none));
            let place = nodes[0].spec.places[2].clone();
            let signal = place.signal.unwrap();
            twin.write([(signal.as_str(), 2.0)], 1_000_000_000);
            assert!(twin.map_nodes()[0].colors[2].is_some());

            let click = |place: Option<usize>| serde_json::json!({ "panel": "site", "node": [0, 0], "place_index": place, "position": [1.0, 2.0, 0.0] });
            twin.emit("dt.map.click", click(None));
            twin.update();
            assert_eq!(
                twin.world.open.len(),
                1,
                "{file}: a click beside the places opens nothing"
            );
            twin.emit("dt.map.click", click(Some(2)));
            twin.update();
            assert_eq!(twin.world.open.len(), 2, "{file}");
        }
    }

    #[test]
    fn hud_only_document_reload_preserves_motion_state() {
        let mut twin = test_twin();
        let doc_a: Document = serde_json::from_str(
            r#"{
                "motions": [{
                    "id": "rollers",
                    "select": { "family": "roller" },
                    "motion": [{ "rotate": "y", "angle": { "signal": "belt/speed", "integrate": true, "scale": 10.0 } }]
                }],
                "panels": [{ "id": "a", "place": { "hud": "top-left" }, "rows": [] }]
            }"#,
        )
        .unwrap();
        twin.load_document(doc_a);
        twin.world.motion_time = Some(12.5);

        let doc_b: Document = serde_json::from_str(
            r#"{
                "motions": [{
                    "id": "rollers",
                    "select": { "family": "roller" },
                    "motion": [{ "rotate": "y", "angle": { "signal": "belt/speed", "integrate": true, "scale": 10.0 } }]
                }],
                "panels": [{ "id": "b", "place": { "hud": "top-right" }, "rows": [] }]
            }"#,
        )
        .unwrap();
        twin.load_document(doc_b);
        assert_eq!(twin.world.motion_time, Some(12.5));

        let doc_c: Document = serde_json::from_str(r#"{ "motions": [] }"#).unwrap();
        twin.load_document(doc_c);
        assert_eq!(twin.world.motion_time, None);
    }

    #[test]
    fn a_physics_reload_resets_motions_only_when_it_changes_which_bodies_are_dynamic() {
        let mut twin = test_twin();
        let doc = |gravity: f32, kind: &str| -> Document {
            serde_json::from_value(serde_json::json!({
                "motions": [{
                    "id": "rollers",
                    "select": { "family": "roller" },
                    "motion": [{ "rotate": "y", "angle": { "signal": "belt/speed", "integrate": true } }]
                }],
                "physics": {
                    "gravity": [0.0, 0.0, gravity],
                    "bodies": [{ "id": "crates", "select": { "family": "crate" }, "kind": kind }]
                }
            }))
            .unwrap()
        };
        twin.load_document(doc(-9.81, "dynamic"));
        twin.world.motion_time = Some(12.5);
        twin.load_document(doc(-1.62, "dynamic"));
        assert_eq!(twin.world.motion_time, Some(12.5));
        twin.load_document(doc(-1.62, "static"));
        assert_eq!(twin.world.motion_time, None);
    }
}
