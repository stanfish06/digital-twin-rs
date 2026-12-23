//! The scene on screen, the way from one scene or view to the next, and the way back (record D55).
//!
//! `Show` owns the `Stage` of the open scene. A jump, by the app or by a document's action, leaves a
//! `Stop` with the camera, the selection and the open panels, and `back` returns to it. For another
//! scene `Show` asks its owner for the file (`take_request`): the old scene stays on screen and live
//! until the owner hands over the new one (`open`) and its first frame is drawn.

use crate::assets::AssetFolder;
use crate::camera::{Ease, Orbit};
use crate::stage::{Meta, Stage};
use crate::twin::{Saved, Twin, Wish};
use anyhow::Result;
use dt_data::{BackTo, CameraSpec, Document, Event, SceneLink, TransitionSpec, TransitionStyle};
use dt_renderer::{BlendPass, BlendStyle, EnvImage, RenderScene};
use glam::Vec3;
use serde::{Deserialize, Serialize};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

/// A place to go back to.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Stop {
    pub scene: String,
    pub camera: Orbit,
    /// Where the camera went in when it left for another scene; the way back starts there.
    pub close: Option<Orbit>,
    pub saved: Saved,
    /// How it was left; the way back uses the same.
    pub transition: TransitionSpec,
}

/// Where the viewer is and where it can go back to, to go on after a restart.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Trail {
    pub here: Stop,
    /// Oldest first.
    pub stops: Vec<Stop>,
}

/// Stops kept; the oldest go first.
const MAX_STOPS: usize = 64;

/// A scene the owner has to load and hand to `open`, or give up with `fail`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Request {
    /// Tells this jump from others to the same scene.
    pub id: u32,
    pub scene: String,
    pub back: bool,
}

/// Leaving for another scene that is not there yet.
struct Departure {
    /// Of its `Request`.
    id: u32,
    to: String,
    view: Option<CameraSpec>,
    /// The place that is left.
    home: Stop,
    /// On the way back: the stop to return to, then those skipped over.
    returning: Vec<Stop>,
}

/// One picture turning into another.
struct Mix {
    /// The scene that goes, or none for a still picture of the same scene.
    from: Option<Box<Stage>>,
    style: BlendStyle,
    seconds: f32,
    t: f32,
    /// Set while the first frame of the new scene is not ready.
    wait: Option<Wait>,
    /// Flight into the new scene, once it shows.
    arrival: Option<(Orbit, f32)>,
}

/// A first frame, which compiles shaders and uploads tables.
struct Wait {
    since: web_time::Instant,
    /// The frame was sent to the GPU, and is done.
    drawn: Option<Arc<AtomicBool>>,
}

impl Wait {
    fn new() -> Self {
        Self {
            since: web_time::Instant::now(),
            drawn: None,
        }
    }

    /// Call after the frame is submitted.
    fn submitted(&mut self, queue: &wgpu::Queue) {
        let done = Arc::new(AtomicBool::new(false));
        let flag = done.clone();
        queue.on_submitted_work_done(move || flag.store(true, Ordering::Release));
        self.drawn = Some(done);
    }

    fn done(&self) -> bool {
        self.drawn.as_ref().is_some_and(|d| d.load(Ordering::Acquire))
    }

    fn overdue(&self) -> bool {
        self.since.elapsed().as_secs_f32() > MAX_WAIT_S
    }
}

/// Longest wait for the first frame of a scene, and for the document of its runtime.
const MAX_WAIT_S: f32 = 3.0;
/// Longest step of a transition: a slow frame delays it instead of skipping a part.
const MAX_STEP_S: f32 = 0.05;
/// Share of a `fly` transition in which the scenes fade.
const FLY_FADE: f32 = 0.7;
/// Seconds of the fade in place of a flight for people who asked for less motion.
const REDUCED_S: f32 = 0.3;

/// What `open` needs of the next scene.
pub struct Arrival<'a> {
    pub scene: &'a RenderScene,
    pub meta: Meta,
    pub env: &'a EnvImage,
    pub twin: Twin,
    pub assets: Option<AssetFolder>,
    pub document: Option<Document>,
}

pub struct Show {
    pub stage: Stage,
    format: wgpu::TextureFormat,
    /// The app's name for the open scene.
    scene: String,
    stops: Vec<Stop>,
    departure: Option<Departure>,
    request: Option<Request>,
    /// Id of the last request.
    requests: u32,
    mix: Option<Mix>,
    /// Made for the first transition that needs two pictures.
    blend: Option<BlendPass>,
    /// The camera was given, so the document's start does not move it.
    placed: bool,
    /// The view that the app asked for, and the camera it has without a document, which can name it
    /// too.
    asked: Option<(String, Orbit)>,
    /// Fades in place of flights.
    pub reduced_motion: bool,
    /// Events of scenes that are gone.
    events: Vec<Event>,
    /// Set until the very first frame is on screen.
    start: Option<Wait>,
    last_frame: web_time::Instant,
}

/// The camera in front of what was clicked, a ball that may have no size, or nearer to its target.
fn close_to(o: &Orbit, at: Option<[f32; 4]>) -> Orbit {
    let Some([x, y, z, r]) = at else {
        return o.scaled(0.45);
    };
    let near = o.around(Vec3::new(x, y, z), r * 0.4);
    let distance = if r > 0.0 {
        near.distance.min(o.distance * 0.6)
    } else {
        o.distance * 0.3
    };
    Orbit { distance, ..near }
}

impl Show {
    /// Shows `stage` as scene `name`, in the `format` that the stage was made for. `view` is the one
    /// that the app starts at, before the document's camera. `trail` goes on where another viewer
    /// stopped.
    pub fn new(
        stage: Stage,
        format: wgpu::TextureFormat,
        name: &str,
        view: Option<&str>,
        trail: Option<Trail>,
    ) -> Self {
        let asked = view.map(|v| (v.to_owned(), stage.orbit));
        let mut show = Self {
            stage,
            format,
            scene: name.to_owned(),
            stops: Vec::new(),
            departure: None,
            request: None,
            requests: 0,
            mix: None,
            blend: None,
            placed: asked.is_some(),
            asked,
            reduced_motion: false,
            events: Vec::new(),
            start: Some(Wait::new()),
            last_frame: web_time::Instant::now(),
        };
        if let Some(t) = trail {
            show.stops = t.stops;
            if t.here.scene == name {
                show.stage.jump(t.here.camera);
                show.stage.twin.restore(t.here.saved);
                show.placed = true;
                show.asked = None;
            }
        }
        show
    }

    pub fn scene(&self) -> &str {
        &self.scene
    }

    /// Gives scene `from` the name `to`, here and in the stops.
    pub fn rename(&mut self, from: &str, to: &str) {
        let home = self.departure.iter_mut().flat_map(|d| {
            let returning = d.returning.iter_mut().map(|s| &mut s.scene);
            [&mut d.home.scene].into_iter().chain(returning)
        });
        let stops = self.stops.iter_mut().map(|s| &mut s.scene);
        for name in home.chain(stops).chain([&mut self.scene]) {
            if name == from {
                *name = to.to_owned();
            }
        }
    }

    /// The places `back` returns to, oldest first.
    pub fn stops(&self) -> &[Stop] {
        &self.stops
    }

    /// Everything a new viewer needs to go on from here.
    pub fn trail(&self) -> Trail {
        match &self.departure {
            Some(d) => Trail {
                here: d.home.clone(),
                stops: self.stops.iter().chain(&d.returning).cloned().collect(),
            },
            None => Trail {
                here: self.here(TransitionSpec::default(), None),
                stops: self.stops.clone(),
            },
        }
    }

    /// Where the camera is, or will be when it stops.
    fn heading(&self) -> Orbit {
        match self.mix.as_ref().and_then(|m| m.arrival) {
            Some((to, _)) => to,
            None => self.stage.heading(),
        }
    }

    fn here(&self, transition: TransitionSpec, close: Option<Orbit>) -> Stop {
        Stop {
            scene: self.scene.clone(),
            camera: self.heading(),
            close,
            saved: self.stage.twin.save(),
            transition,
        }
    }

    fn push(&mut self, stop: Stop) {
        if self.stops.len() == MAX_STOPS {
            self.stops.remove(0);
        }
        self.stops.push(stop);
    }

    /// Tells rules and the app that `back` leads somewhere else now.
    fn tell_stops(&mut self) {
        let data = serde_json::json!({
            "scene": self.scene,
            "stops": self.stops.len(),
            "back": self.stops.last().map(|s| &s.scene),
        });
        self.stage.twin.emit("dt.stop.change", data);
    }

    /// The transition as it is shown to someone who may want less motion.
    fn shown(&self, t: &TransitionSpec) -> TransitionSpec {
        if self.reduced_motion && t.style == TransitionStyle::Fly {
            return TransitionSpec {
                seconds: Some(REDUCED_S),
                ..TransitionStyle::Fade.into()
            };
        }
        t.clone()
    }

    fn style(&self, t: &TransitionSpec, back: bool) -> BlendStyle {
        match t.style {
            TransitionStyle::Cut | TransitionStyle::Fade | TransitionStyle::Fly => BlendStyle::Fade,
            TransitionStyle::Dip => BlendStyle::Dip(t.color()),
            TransitionStyle::Dither => BlendStyle::Dither(t.cell() * self.stage.scale),
            TransitionStyle::Wipe => BlendStyle::Wipe((t.angle() + if back { 180.0 } else { 0.0 }).to_radians()),
        }
    }

    /// Goes to `spec` in this scene and leaves a stop; false when there is no such view or part.
    pub fn view(&mut self, spec: &CameraSpec, transition: Option<TransitionSpec>) -> bool {
        let Some(to) = self.stage.resolve(spec) else {
            return false;
        };
        self.go(to, transition.unwrap_or_default());
        true
    }

    /// Goes to a named view; false when there is none.
    pub fn go_to(&mut self, name: &str) -> bool {
        self.view(&CameraSpec::Named(name.into()), None)
    }

    /// Turns the camera to the part with `part_id` from its current direction, at a distance that
    /// fits the part's bounding sphere 4 times over; false when no part has the id.
    pub fn focus(&mut self, part_id: u64) -> bool {
        let Some([x, y, z, r]) = self.stage.twin.part_sphere(part_id) else {
            return false;
        };
        let to = self.heading().around(Vec3::new(x, y, z), r);
        self.go(to, TransitionSpec::default());
        true
    }

    fn go(&mut self, to: Orbit, transition: TransitionSpec) {
        // On the way to another scene, this one takes no more orders.
        if self.departure.is_some() || self.heading().near(&to) {
            return;
        }
        let stop = self.here(transition.clone(), None);
        self.push(stop);
        self.placed = true;
        self.transit(to, &transition, false);
        self.tell_stops();
    }

    /// Moves the camera within the scene.
    fn transit(&mut self, to: Orbit, t: &TransitionSpec, back: bool) {
        self.land();
        let t = self.shown(t);
        match t.style {
            TransitionStyle::Cut => self.stage.jump(to),
            TransitionStyle::Fly => self.stage.fly(to, t.given_seconds(), Ease::InOut),
            _ => {
                // The view that goes is a still picture: one scene cannot be drawn from two places.
                self.sync_pictures();
                if let Some(b) = &self.blend {
                    self.stage.render(b.before());
                    self.stage.finish();
                }
                self.mix = Some(Mix {
                    from: None,
                    style: self.style(&t, back),
                    seconds: t.duration(),
                    t: 0.0,
                    wait: None,
                    arrival: None,
                });
                self.stage.jump(to);
            }
        }
    }

    /// Ends the running transition at once.
    fn land(&mut self) {
        let Some(mut m) = self.mix.take() else { return };
        if let Some(from) = &mut m.from {
            self.events.extend(from.twin.take_events());
        }
        if let Some((to, _)) = m.arrival {
            self.stage.jump(to);
        }
        self.stage.touch();
    }

    /// Leaves for another scene; `at` is the bounding sphere (center, radius) of what leads there. The
    /// owner finds the scene in `take_request`.
    pub fn depart(&mut self, link: SceneLink, at: Option<[f32; 4]>) {
        if link.to == self.scene && self.departure.is_none() {
            if let Some(v) = &link.view
                && !self.view(v, link.transition)
            {
                log::warn!("no view {v:?}");
            }
            return;
        }
        self.land();
        let transition = link
            .transition
            .or_else(|| self.stage.twin.world.document.transition.clone())
            .unwrap_or_default();
        // A second choice before the first scene came: the place to return to stays the same.
        let mut home = match self.departure.take() {
            Some(d) => {
                self.stops.extend(d.returning);
                d.home
            }
            None => self.here(transition.clone(), None),
        };
        let close = close_to(&home.camera, at);
        home.close = Some(close);
        home.transition = transition;
        self.leave(close, &home.transition.clone());
        let id = self.request(&link.to, false);
        self.departure = Some(Departure {
            id,
            to: link.to,
            view: link.view,
            home,
            returning: Vec::new(),
        });
    }

    /// Asks the owner for a scene; the new request replaces an older one.
    fn request(&mut self, scene: &str, back: bool) -> u32 {
        self.requests = self.requests.wrapping_add(1);
        self.request = Some(Request {
            id: self.requests,
            scene: scene.to_owned(),
            back,
        });
        self.requests
    }

    /// Starts the camera of the old scene on its way out.
    fn leave(&mut self, to: Orbit, t: &TransitionSpec) {
        let t = self.shown(t);
        if t.style == TransitionStyle::Fly {
            self.stage.fly(to, Some(t.duration()), Ease::Settle);
        }
    }

    /// Goes back to the last stop, or to where the last scene was left; false when there is none. On
    /// the way to a scene that has not come yet, it stays here.
    pub fn back(&mut self, to: BackTo) -> bool {
        if let Some(d) = &self.departure {
            let forward = d.returning.is_empty();
            if forward {
                self.fail();
            }
            return forward;
        }
        let found = match to {
            BackTo::Stop => self.stops.len().checked_sub(1),
            BackTo::Scene => self.stops.iter().rposition(|s| s.scene != self.scene),
        };
        let Some(i) = found else { return false };
        self.land();
        let returning = self.stops.split_off(i);
        let stop = returning[0].clone();
        if stop.scene == self.scene {
            self.transit(stop.camera, &stop.transition, true);
            self.stage.twin.restore(stop.saved);
            self.tell_stops();
            return true;
        }
        let home = self.here(stop.transition.clone(), None);
        self.leave(home.camera.scaled(1.7), &stop.transition);
        let id = self.request(&stop.scene, true);
        self.departure = Some(Departure {
            id,
            to: stop.scene,
            view: None,
            home,
            returning,
        });
        true
    }

    /// The scene to load, once per jump.
    pub fn take_request(&mut self) -> Option<Request> {
        self.request.take()
    }

    /// The scene did not come: the camera returns to where it was.
    pub fn fail(&mut self) {
        self.request = None;
        let Some(d) = self.departure.take() else { return };
        self.stops.extend(d.returning);
        self.stage.fly(d.home.camera, None, Ease::InOut);
    }

    /// Whether the viewer still waits for the scene of request `id`: another choice or the way back
    /// can have replaced it.
    pub fn awaits(&self, id: u32) -> bool {
        self.departure.as_ref().is_some_and(|d| d.id == id)
    }

    /// Whether the viewer waits for a scene.
    pub fn leaving(&self) -> bool {
        self.departure.is_some()
    }

    /// Shows the scene of request `id`; false when it is no longer wanted. After an error the owner
    /// calls `fail`.
    pub fn open(&mut self, id: u32, a: Arrival) -> Result<bool> {
        if !self.awaits(id) {
            return Ok(false);
        }
        let (stage, document) = self.build(a)?;
        self.arrive(stage, document);
        Ok(true)
    }

    fn build(&self, a: Arrival) -> Result<(Stage, Option<Document>)> {
        let old = &self.stage;
        let mut stage = Stage::new(
            old.device.clone(),
            old.queue.clone(),
            a.scene,
            a.env,
            old.lighting,
            a.meta.views,
            "",
            a.twin,
            self.format,
            old.renderer.size(),
        )?;
        stage.set_scale(old.scale);
        for f in &old.fonts {
            stage.register_font(f.clone());
        }
        if let Some(folder) = a.assets {
            stage.set_asset_folder(folder);
        }
        Ok((stage, a.document))
    }

    fn arrive(&mut self, mut stage: Stage, document: Option<Document>) {
        let Some(mut d) = self.departure.take() else { return };
        stage.twin.inherit(&self.stage.twin);
        if let Some(doc) = document {
            stage.twin.load_document(doc);
        }
        self.asked = None;
        let back = !d.returning.is_empty();
        let from = std::mem::replace(&mut self.scene, d.to);
        let transition = d.home.transition.clone();
        let (camera, start) = if back {
            let stop = d.returning.swap_remove(0);
            stage.twin.restore(stop.saved);
            self.placed = true;
            (stop.camera, stop.close.unwrap_or(stop.camera.scaled(0.5)))
        } else {
            let start = stage.twin.take_wishes().into_iter().find_map(|w| match w {
                Wish::Start(s) => Some(s),
                _ => None,
            });
            let wanted = d.view.or(start);
            let found = wanted.as_ref().and_then(|v| stage.resolve(v));
            if let (Some(v), None) = (&wanted, found) {
                log::warn!("no view {v:?} in scene {:?}", self.scene);
            }
            self.placed = found.is_some();
            self.push(d.home);
            let camera = found.unwrap_or(stage.orbit);
            (camera, camera.scaled(1.6))
        };
        let shown = self.shown(&transition);
        let flies = shown.style == TransitionStyle::Fly;
        stage.jump(if flies { start } else { camera });
        let style = self.style(&shown, back);
        let seconds = shown.duration();
        let old = std::mem::replace(&mut self.stage, stage);
        self.mix = Some(Mix {
            from: Some(Box::new(old)),
            style,
            seconds: if flies { seconds * FLY_FADE } else { seconds },
            t: 0.0,
            wait: Some(Wait::new()),
            arrival: flies.then_some((camera, seconds)),
        });
        self.stage.twin.emit(
            "dt.scene.open",
            serde_json::json!({ "scene": self.scene, "from": from, "back": back }),
        );
        self.tell_stops();
    }

    /// Carries out what the document asked for since the last frame.
    fn grant(&mut self) {
        if self.stage.twin.got_document
            && let Some((name, start)) = self.asked.take()
        {
            match self.stage.resolve(&CameraSpec::Named(name.clone())) {
                // Somebody who moved the camera before the document came stays there.
                Some(to) if self.heading().near(&start) => self.stage.jump(to),
                Some(_) => {}
                None => {
                    log::warn!("no view {name:?} to start at");
                    self.placed = false;
                }
            }
        }
        for w in self.stage.twin.take_wishes() {
            match w {
                Wish::Start(spec) => {
                    if self.placed {
                        continue;
                    }
                    self.placed = true;
                    match (
                        self.stage.resolve(&spec),
                        self.mix.as_mut().and_then(|m| m.arrival.as_mut()),
                    ) {
                        (Some(to), Some(arrival)) => {
                            arrival.0 = to;
                            self.stage.jump(to.scaled(1.6));
                        }
                        (Some(to), None) => self.stage.jump(to),
                        (None, _) => log::warn!("no view {spec:?} to start at"),
                    }
                }
                Wish::View(link) => {
                    if !self.view(&link.to, link.transition) {
                        log::warn!("no view {:?}", link.to);
                    }
                }
                Wish::Scene { link, at } => self.depart(link, at),
                Wish::Back(to) => {
                    self.back(to);
                }
                Wish::Go(to) => self.go(to, TransitionSpec::default()),
            }
        }
    }

    /// Makes the two pictures of a transition have the size of the target.
    fn sync_pictures(&mut self) {
        let size = self.stage.renderer.size();
        match &mut self.blend {
            Some(b) if b.size() == size => {}
            Some(b) => b.resize(&self.stage.device, size),
            None => self.blend = Some(BlendPass::new(&self.stage.device, self.format, size)),
        }
    }

    pub fn resize(&mut self, size: (u32, u32)) {
        self.stage.resize(size);
        if let Some(m) = &mut self.mix {
            match &mut m.from {
                Some(from) => from.resize(size),
                // A still picture has the old size.
                None => self.mix = None,
            }
        }
    }

    pub fn set_scale(&mut self, scale: f32) {
        self.stage.set_scale(scale);
    }

    /// Writes signal values into the open scene and the one that leaves.
    pub fn write(&mut self, values: &[(String, f64)], time_ns: i64) {
        let from = self.mix.as_mut().and_then(|m| m.from.as_deref_mut());
        for stage in std::iter::once(&mut self.stage).chain(from) {
            stage.twin.write(values.iter().map(|(k, v)| (k.as_str(), *v)), time_ns);
            stage.touch();
        }
    }

    /// Events since the last call, of every scene that was open.
    pub fn take_events(&mut self) -> Vec<Event> {
        let mut out = std::mem::take(&mut self.events);
        if let Some(from) = self.mix.as_mut().and_then(|m| m.from.as_mut()) {
            out.extend(from.twin.take_events());
        }
        out.extend(self.stage.twin.take_events());
        out
    }

    pub fn wants_frame(&self) -> bool {
        self.mix.is_some() || self.start.is_some() || self.stage.wants_frame()
    }

    /// Whether there is nothing on screen yet, or the next scene is not ready to come in.
    pub fn loading(&self) -> bool {
        self.start.is_some() || self.departure.is_some() || self.mix.as_ref().is_some_and(|m| m.wait.is_some())
    }

    /// Whether a transition runs or a scene is on its way.
    pub fn moving(&self) -> bool {
        self.mix.is_some() || self.departure.is_some()
    }

    /// Renders the frame into `target`. Call `finish` after presenting.
    pub fn render(&mut self, target: &wgpu::TextureView) {
        self.grant();
        let now = web_time::Instant::now();
        let dt = (now - self.last_frame).as_secs_f32().min(MAX_STEP_S);
        self.last_frame = now;
        if self.mix.is_none() {
            self.stage.render(target);
            if let Some(w) = &mut self.start {
                if w.drawn.is_none() {
                    w.submitted(&self.stage.queue);
                } else if w.done() || w.overdue() {
                    self.start = None;
                }
            }
            return;
        }
        self.start = None;
        self.sync_pictures();
        let (Some(m), Some(blend)) = (&mut self.mix, &self.blend) else {
            return;
        };
        if let Some(from) = &mut m.from {
            from.render(blend.before());
        }
        let queue = self.stage.queue.clone();
        match &mut m.wait {
            None => {
                m.t += dt / m.seconds.max(1e-3);
                self.stage.render(blend.after());
            }
            // What is on screen goes on until the GPU is done with the new scene's first frame.
            Some(w) if w.drawn.is_none() => {
                self.stage.render(blend.after());
                w.submitted(&queue);
            }
            Some(w) => {
                self.stage.twin.update();
                let ready = w.done() && (self.stage.twin.got_document || !self.stage.twin.connected());
                if ready || w.overdue() {
                    m.wait = None;
                    if let Some((to, seconds)) = m.arrival.take() {
                        self.stage.fly(to, Some(seconds), Ease::Out);
                    }
                }
            }
        }
        let mut enc = self.stage.device.create_command_encoder(&Default::default());
        blend.encode(&queue, &mut enc, target, m.style, m.t);
        queue.submit([enc.finish()]);
    }

    /// After the frame is presented.
    pub fn finish(&mut self) {
        self.stage.finish();
        if let Some(from) = self.mix.as_mut().and_then(|m| m.from.as_mut()) {
            from.finish();
        }
        if self.mix.as_ref().is_some_and(|m| m.t >= 1.0) {
            self.land();
        }
    }
}
