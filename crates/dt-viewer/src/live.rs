//! Connection to a runtime: bindings and signals in, instance styles to the renderer, UI events
//! out. The same code runs natively and in the browser; only `dt_api::Connection` differs.

use dt_api::{ClientMsg, Connection, Incoming, Role, ServerMsg};
use dt_data::{Bindings, Catalog, Event, InstanceState, InstanceStates, PartInfo, SignalId, Store};
use dt_renderer::{Camera, InstanceStyle, Pick, RenderScene, Renderer, STATE_SELECTED};

pub struct Live {
    conn: Connection,
    source: String,
    part_ids: Vec<u64>,
    families: Vec<String>,
    catalog: Catalog,
    /// Server signal id -> local id.
    remap: Vec<Option<SignalId>>,
    store: Store,
    bindings: Option<Bindings>,
    states: InstanceStates,
    selected: Option<usize>,
    /// Instances whose style changed outside `states` (selection).
    restyle: Vec<usize>,
    seq: u64,
    last_hover: Option<Option<u64>>,
    last_camera: Option<([f32; 3], [f32; 3])>,
    last_camera_sent: web_time::Instant,
    pub got_bindings: bool,
    pub got_samples: bool,
    pub closed: Option<String>,
}

impl Live {
    /// Connects as a viewer. `families` holds the mesh family of each mesh, by mesh index.
    pub fn connect(url: &str, source: &str, scene: &RenderScene, families: &[String]) -> Self {
        let conn = Connection::connect(url);
        conn.send(&ClientMsg::Hello {
            role: Role::Viewer,
            signals: Some("*".into()),
            events: Vec::new(),
            max_rate_hz: 60.0,
        });
        let n = scene.instances.len();
        Self {
            conn,
            source: source.to_owned(),
            part_ids: scene
                .instances
                .iter()
                .map(|i| i.part_lo as u64 | (i.part_hi as u64) << 32)
                .collect(),
            families: scene
                .instances
                .iter()
                .map(|i| families.get(i.mesh as usize).cloned().unwrap_or_default())
                .collect(),
            catalog: Catalog::default(),
            remap: Vec::new(),
            store: Store::default(),
            bindings: None,
            states: InstanceStates::new(n),
            selected: None,
            restyle: Vec::new(),
            seq: 0,
            last_hover: None,
            last_camera: None,
            last_camera_sent: web_time::Instant::now(),
            got_bindings: false,
            got_samples: false,
            closed: None,
        }
    }

    /// Drains the connection and applies what arrived to the instance states.
    pub fn poll(&mut self) {
        let mut dirty_signals = Vec::new();
        for inc in self.conn.poll() {
            match inc {
                Incoming::Opened => log::info!("connected"),
                Incoming::Closed(why) => {
                    log::warn!("connection closed: {why}");
                    self.closed = Some(why);
                }
                Incoming::Control(ServerMsg::Bindings { bindings }) => {
                    let parts: Vec<PartInfo> = self
                        .part_ids
                        .iter()
                        .zip(&self.families)
                        .map(|(&part_id, f)| PartInfo { part_id, family: f })
                        .collect();
                    match Bindings::resolve(&bindings, &parts, &mut self.catalog) {
                        Ok(b) => {
                            log::info!("{} bindings over {} parts", bindings.len(), b.len());
                            self.states = InstanceStates::new(self.part_ids.len());
                            b.apply_all(&self.store, &mut self.states);
                            self.states.mark_all();
                            self.bindings = Some(b);
                        }
                        Err(e) => log::error!("bindings rejected: {e}"),
                    }
                    self.got_bindings = true;
                }
                Incoming::Control(ServerMsg::Catalog { signals }) => {
                    for (sid, path) in signals {
                        let local = self.catalog.intern(&path);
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
                    self.store.write(&samples);
                    self.got_samples |= !samples.is_empty();
                }
                Incoming::Control(ServerMsg::Error { message }) => log::warn!("server: {message}"),
                Incoming::Control(ServerMsg::Event { .. }) => {}
            }
        }
        dirty_signals.extend(self.store.take_dirty());
        if let Some(b) = &self.bindings {
            b.apply(&self.store, &dirty_signals, &mut self.states);
        }
    }

    fn style(&self, i: usize) -> InstanceStyle {
        let s: InstanceState = self.states.get(i);
        let selected = if self.selected == Some(i) { STATE_SELECTED } else { 0 };
        InstanceStyle {
            color: s.color,
            flags: s.flags | selected,
        }
    }

    /// Uploads changed instance styles.
    pub fn upload(&mut self, renderer: &mut Renderer, queue: &wgpu::Queue) {
        if let Some((a, b)) = self.states.take_dirty() {
            let styles: Vec<InstanceStyle> = (a..b).map(|i| self.style(i)).collect();
            renderer.set_styles(queue, a, &styles);
        }
        for i in std::mem::take(&mut self.restyle) {
            renderer.set_styles(queue, i, &[self.style(i)]);
        }
    }

    pub fn emit(&mut self, kind: &str, data: serde_json::Value) {
        self.seq += 1;
        let event = Event::now(&self.source, self.seq, kind, data);
        log::info!("event {} {}", event.kind, event.data);
        self.conn.send(&ClientMsg::Event { event });
    }

    /// Turns a pick into a click (selects the part) or a hover event (sent when the part changes).
    pub fn on_pick(&mut self, pick: Pick, click: bool) {
        let part = pick.hit.map(|h| h.part_id);
        if click {
            let prev = self.selected;
            self.selected = pick.hit.map(|h| h.instance as usize);
            self.restyle.extend(prev);
            self.restyle.extend(self.selected);
            let data = match pick.hit {
                Some(h) => serde_json::json!({
                    "part_id": h.part_id,
                    "instance": h.instance,
                    "position": h.position.to_array(),
                    "pixel": [pick.pixel.0, pick.pixel.1],
                }),
                None => serde_json::json!({ "part_id": null, "pixel": [pick.pixel.0, pick.pixel.1] }),
            };
            self.emit("dt.part.click", data);
        } else if self.last_hover != Some(part) {
            self.last_hover = Some(part);
            self.emit("dt.part.hover", serde_json::json!({ "part_id": part }));
        }
    }

    /// Sends a camera event when the camera moved, at most 10 per second.
    pub fn camera(&mut self, cam: &Camera) {
        let now = (cam.eye.to_array(), cam.target.to_array());
        if self.last_camera == Some(now) || self.last_camera_sent.elapsed().as_millis() < 100 {
            return;
        }
        self.last_camera = Some(now);
        self.last_camera_sent = web_time::Instant::now();
        self.emit("dt.camera.move", serde_json::json!({ "eye": now.0, "target": now.1 }));
    }
}
