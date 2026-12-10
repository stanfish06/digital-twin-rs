//! The viewer's twin state: signal store, bindings, document rules and open panels, the event
//! bus with its hooks, and an optional runtime connection. The same code runs natively and in
//! the browser; only `dt_api::Connection` differs.
//!
//! Each frame: input emits events on the bus, `update` takes in what the runtime sent, runs the
//! hooks (built-in ones and the document's rules) and sends every event to the runtime, then
//! `upload` restyles changed instances and `sync_panels` hands panel content to `dt_ui`.

use dt_api::{ClientMsg, Connection, Incoming, Role, ServerMsg};
use dt_data::{
    Action, Bindings, Bus, Catalog, Document, Event, InstanceState, InstanceStates, PartInfo, Place, Resolver, RowSpec,
    SignalId, Store, Subject, SubjectFrom, action_sample,
};
use dt_renderer::{Camera, InstanceStyle, Pick, RenderScene, Renderer, STATE_SELECTED};

/// A panel on screen: the document's panel `spec`, about part `subject`, at `anchor`.
#[derive(Clone, Debug)]
pub struct Open {
    pub spec: usize,
    pub subject: Option<usize>,
    pub anchor: Option<[f32; 3]>,
}

/// What the hooks act on.
pub struct World {
    part_ids: Vec<u64>,
    families: Vec<String>,
    /// Position of each instance among the instances of its family (`{n}`).
    ordinals: Vec<usize>,
    pub catalog: Catalog,
    pub store: Store,
    bindings: Option<Bindings>,
    states: InstanceStates,
    pub document: Document,
    pub selected: Option<usize>,
    /// Instances whose style changed outside `states` (selection).
    restyle: Vec<usize>,
    pub open: Vec<Open>,
    resolver: Resolver,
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
        self.document = document;
    }

    /// Runs one rule or button action about part `subject`; `at` anchors opened world panels.
    pub fn run(&mut self, action: &Action, subject: Option<usize>, at: Option<[f32; 3]>) {
        match action {
            Action::Open(id) => {
                let Some(spec) = self.document.panels.iter().position(|p| &p.id == id) else {
                    log::warn!("no panel {id:?}");
                    return;
                };
                let world = self.document.panels[spec].place == Place::World;
                // One world panel at a time; a HUD panel opens once.
                let panels = &self.document.panels;
                self.open
                    .retain(|o| o.spec != spec && !(world && panels[o.spec].place == Place::World));
                self.open.push(Open {
                    spec,
                    subject,
                    anchor: at,
                });
            }
            Action::Close(id) => {
                let panels = &self.document.panels;
                self.open.retain(|o| {
                    let p = &panels[o.spec];
                    if id == "*" {
                        p.place != Place::World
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
                }
            }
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

    fn press_button(&mut self, e: &Event) {
        let (Some(panel), Some(row)) = (
            e.data.get("panel").and_then(|v| v.as_str()),
            e.data.get("row").and_then(|v| v.as_u64()),
        ) else {
            return;
        };
        let Some(spec) = self.document.panels.iter().find(|p| p.id == panel) else {
            return;
        };
        let Some(RowSpec::Button { actions, .. }) = spec.rows.get(row as usize) else {
            return;
        };
        let actions = actions.clone();
        let subject = self.event_part(e);
        for a in &actions {
            self.run(a, subject, None);
        }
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
}

impl Twin {
    /// `families` holds the mesh family of each mesh. With `url`, joins a runtime as a viewer.
    pub fn new(source: &str, scene: &RenderScene, families: &[String], url: Option<&str>) -> Self {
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
        let world = World {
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
            selected: None,
            restyle: Vec::new(),
            open: Vec::new(),
            resolver: Resolver::default(),
        };
        let mut bus = Bus::new(source, 256);
        // Built-in hooks; apps add their own with `bus.on`.
        bus.on("dt.part.click", |e, w: &mut World, _| {
            let i = w.event_part(e);
            w.select(i);
        });
        bus.on("dt.ui.button", |e, w, _| w.press_button(e));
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
        }
    }

    pub fn connected(&self) -> bool {
        self.conn.is_some() && self.closed.is_none()
    }

    /// Takes in what the runtime sent, runs the hooks of queued events, sends the events out and
    /// applies changed signals to instance states.
    pub fn update(&mut self) {
        if let Some(conn) = &self.conn {
            for inc in conn.poll() {
                match inc {
                    Incoming::Opened => log::info!("connected"),
                    Incoming::Closed(why) => {
                        log::warn!("connection closed: {why}");
                        self.closed = Some(why);
                    }
                    Incoming::Control(ServerMsg::Document { document }) => {
                        self.world.load(document);
                        self.got_document = true;
                    }
                    Incoming::Control(ServerMsg::Catalog { signals }) => {
                        for (sid, path) in signals {
                            let local = self.world.catalog.intern(&path);
                            if self.remap.len() <= sid as usize {
                                self.remap.resize(sid as usize + 1, None);
                            }
                            self.remap[sid as usize] = Some(local);
                        }
                    }
                    Incoming::Batch(mut samples) => {
                        samples.retain_mut(|s| match self.remap.get(s.id as usize).copied().flatten() {
                            Some(local) => {
                                s.id = local;
                                true
                            }
                            None => false,
                        });
                        self.world.store.write(&samples);
                        self.got_samples |= !samples.is_empty();
                    }
                    Incoming::Control(ServerMsg::Error { message }) => log::warn!("server: {message}"),
                    Incoming::Control(ServerMsg::Event { .. }) => {}
                }
            }
        }
        for event in self.bus.dispatch(&mut self.world) {
            if !event.conflates() {
                log::info!("event {} {}", event.kind, event.data);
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
    }

    fn style(&self, i: usize) -> InstanceStyle {
        let s: InstanceState = self.world.states.get(i);
        let selected = if self.world.selected == Some(i) {
            STATE_SELECTED
        } else {
            0
        };
        InstanceStyle {
            color: s.color,
            flags: s.flags | selected,
        }
    }

    /// Uploads changed instance styles.
    pub fn upload(&mut self, renderer: &mut Renderer, queue: &wgpu::Queue) {
        if let Some((a, b)) = self.world.states.take_dirty() {
            let styles: Vec<InstanceStyle> = (a..b).map(|i| self.style(i)).collect();
            renderer.set_styles(queue, a, &styles);
        }
        for i in std::mem::take(&mut self.world.restyle) {
            renderer.set_styles(queue, i, &[self.style(i)]);
        }
    }

    /// Resolves the open panels and hands them to `ui`; panels that closed are removed.
    pub fn sync_panels(&mut self, ui: &mut dt_ui::Ui) {
        let w = &mut self.world;
        let opens = w.open.clone();
        let mut keys = Vec::new();
        for o in &opens {
            let spec = &w.document.panels[o.spec];
            let anchor = match (spec.place, o.anchor) {
                (Place::Hud(c), _) => dt_ui::Anchor::Screen(match c {
                    dt_data::Corner::TopLeft => dt_ui::Corner::TopLeft,
                    dt_data::Corner::TopRight => dt_ui::Corner::TopRight,
                    dt_data::Corner::BottomLeft => dt_ui::Corner::BottomLeft,
                    dt_data::Corner::BottomRight => dt_ui::Corner::BottomRight,
                }),
                (Place::World, Some(a)) => dt_ui::Anchor::World(a),
                // A world panel opened without a position has nowhere to go.
                (Place::World, None) => continue,
            };
            let s = w
                .subject_of(o)
                .and_then(|i| subject_at(&w.part_ids, &w.families, &w.ordinals, i));
            let view = w
                .resolver
                .panel(spec, s.as_ref(), &mut w.catalog, &w.store, w.bindings.as_ref());
            let content = dt_ui::Content {
                title: view.title,
                rows: view
                    .rows
                    .into_iter()
                    .map(|r| dt_ui::Row {
                        label: r.label,
                        value: r.value,
                        color: r.color,
                        button: r.button.is_some(),
                    })
                    .collect(),
            };
            ui.show(&spec.id, anchor, content);
            keys.push(spec.id.clone());
        }
        ui.retain(|k| keys.iter().any(|x| x == k));
    }

    /// Turns a pick into a click or a hover event (sent when the hovered part changes).
    pub fn on_pick(&mut self, pick: Pick, click: bool) {
        let part = pick.hit.map(|h| h.part_id);
        if click {
            let data = match pick.hit {
                Some(h) => serde_json::json!({
                    "part_id": h.part_id,
                    "instance": h.instance,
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

    /// A click on a panel button: row `row` of panel `key`.
    pub fn press(&mut self, key: &str, row: usize) {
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
            .and_then(|p| match p.rows.get(row) {
                Some(RowSpec::Button { button, .. }) => Some(button.clone()),
                _ => None,
            });
        self.bus.emit(
            "dt.ui.button",
            serde_json::json!({
                "panel": key,
                "row": row,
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
