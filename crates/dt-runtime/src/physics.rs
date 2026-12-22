//! Rigid-body simulation of the document's `physics` entry (record D35) on its own thread.
//!
//! The thread copies the hub's signals, evaluates the document's motions to pose kinematic
//! bodies, steps a `dt_sim::rigid::RigidWorld` at the entry's fixed rate in real time, and
//! - publishes `dt.contact.begin` and `dt.contact.end` on the hub's event stream,
//! - runs the entry's rules on them, writing signals in the hub,
//! - writes each moved dynamic body's pose (`physics/<part>/x` ... `/qw`, which viewers read
//!   through a motion `pose` step) and each body's count of touching bodies
//!   (`physics/<part>/contacts`),
//! - answers the impulse and reset commands of `dt_api::physics` between steps and publishes its
//!   status and contact list there.
//!
//! A document change rebuilds the world from rest. Bodies use the convex hull of their mesh.

use dt_api::WriteSample;
use dt_api::physics::{
    BodyCounts, BodyRef, Command, CommandError, ContactNow, PhysicsLink, Request, Reset, Status, StepTimes,
};
use dt_api::server::Hub;
use dt_data::{
    Action, BodyKind, Catalog, Document, Event, KindSpec, Model, MotionPart, Motions, POSE_FIELDS, PhysicsSpec, Rule,
    Sample, SignalId, Store, Subject, expand,
};
use dt_sim::Scheduler;
use dt_sim::rigid::{self, BodyDesc, BodyId, ContactEvent, Material, RigidConfig, RigidWorld, ShapeId};
use glam::{Affine3A, Vec3};
use std::collections::{HashMap, VecDeque};
use std::sync::Arc;
use std::sync::mpsc::TryRecvError;
use std::time::{Duration, Instant};

/// Steps of simulation time the thread may run to catch up after a stall; more are dropped.
const MAX_SUBSTEPS: u32 = 4;
/// Dynamic bodies that moved less than this (meters, or about radians) keep their pose signals.
const POSE_EPS: f32 = 1e-4;
/// Step times kept for the status percentiles.
const TIMES: usize = 600;
const HEARTBEAT: Duration = Duration::from_secs(10);
const SOURCE: &str = "physics";

/// Starts the simulation thread.
pub fn spawn(hub: Hub, model: Arc<Model>, link: PhysicsLink) {
    std::thread::Builder::new()
        .name("physics".into())
        .spawn(move || Sim::new(hub, model, link).run())
        .expect("spawn the physics thread");
}

/// What the thread keeps per part for events and templates.
struct Part {
    part_id: u64,
    family: String,
    n: usize,
    name: String,
}

/// A world built from one physics entry.
struct Running {
    spec: PhysicsSpec,
    world: RigidWorld,
    motions: Motions,
    poses: Vec<Affine3A>,
    /// Part and kind of each body, by `BodyId`.
    bodies: Vec<(usize, BodyKind)>,
    body_of: HashMap<usize, BodyId>,
    kinematic: Vec<BodyId>,
    scheduler: Scheduler,
    /// Bodies each body touches now, and the counts last written.
    counts: Vec<u32>,
    written: Vec<u32>,
    times: VecDeque<f32>,
    problems: Vec<String>,
}

struct Sim {
    hub: Hub,
    model: Arc<Model>,
    link: PhysicsLink,
    document: tokio::sync::watch::Receiver<Document>,
    parts: Vec<Part>,
    /// Signals the motions read, copied from the hub.
    catalog: Catalog,
    store: Store,
    /// Local id of each hub signal id, and every hub path seen, for re-mapping on rebuilds.
    local: Vec<Option<SignalId>>,
    hub_paths: Vec<String>,
    catalog_seen: usize,
    epoch: u64,
    running: Option<Running>,
    /// Why there is no world.
    off: Vec<String>,
    seq: u64,
}

impl Sim {
    fn new(hub: Hub, model: Arc<Model>, link: PhysicsLink) -> Self {
        let parts = (0..model.parts())
            .map(|i| Part {
                part_id: model.part_id(i),
                family: model.family(i).to_owned(),
                n: model.ordinal(i),
                name: model.part_name(i).to_owned(),
            })
            .collect();
        let mut document = hub.subscribe_document();
        document.mark_changed();
        Self {
            hub,
            model,
            link,
            document,
            parts,
            catalog: Catalog::default(),
            store: Store::default(),
            local: Vec::new(),
            hub_paths: Vec::new(),
            catalog_seen: 0,
            epoch: 0,
            running: None,
            off: Vec::new(),
            seq: 0,
        }
    }

    fn run(mut self) {
        let mut last = Instant::now();
        let mut beat = Instant::now();
        loop {
            let now = Instant::now();
            let real = now.duration_since(last).as_secs_f32();
            last = now;
            match self.tick(real) {
                Some(true) => last = Instant::now(),
                Some(false) => {}
                None => return,
            }
            if beat.elapsed() >= HEARTBEAT {
                beat = Instant::now();
                self.heartbeat();
            }
            let period = self.running.as_ref().map_or(Duration::from_millis(100), |r| {
                Duration::from_secs_f32(1.0 / r.spec.rate_hz)
            });
            if let Some(rest) = period.checked_sub(now.elapsed()) {
                std::thread::sleep(rest);
            }
        }
    }

    /// One pass: a new document, commands, signals, the steps due after `real` seconds and the
    /// status. Some(true) when the world was rebuilt (its clock starts again), None once the hub
    /// is gone.
    fn tick(&mut self, real: f32) -> Option<bool> {
        let mut rebuilt = false;
        match self.document.has_changed() {
            Ok(true) => {
                let d = self.document.borrow_and_update().clone();
                self.rebuild(&d);
                rebuilt = true;
            }
            Ok(false) => {}
            Err(_) => return None,
        }
        if !self.commands() {
            return None;
        }
        self.sync();
        if !rebuilt {
            self.advance(real);
        }
        self.publish();
        Some(rebuilt)
    }

    /// Builds the world for document `d`, or none with the reason.
    fn rebuild(&mut self, d: &Document) {
        if let Some(old) = self.running.take() {
            self.withdraw(&old);
        }
        self.off.clear();
        self.catalog = Catalog::default();
        self.store = Store::default();
        let Some(spec) = d.physics.clone() else {
            self.off.push("the document has no physics entry".into());
            log::info!("physics: off, the document has no physics entry");
            return;
        };
        match self.build(spec, d) {
            Ok(r) => {
                let count = |k| r.bodies.iter().filter(|b| b.1 == k).count();
                log::info!(
                    "physics: {} static, {} kinematic, {} dynamic bodies at {} Hz",
                    count(BodyKind::Static),
                    count(BodyKind::Kinematic),
                    count(BodyKind::Dynamic),
                    r.spec.rate_hz
                );
                for p in &r.problems {
                    log::warn!("physics: {p}");
                }
                self.running = Some(r);
            }
            Err(e) => {
                log::error!("physics refused: {e}");
                self.off.push(e);
            }
        }
        // Copy every signal again: the new motions may read ones copied before.
        self.local = vec![None; self.hub_paths.len()];
        for (hub_id, path) in self.hub_paths.iter().enumerate() {
            self.local[hub_id] = self.catalog.get(path);
        }
        self.epoch = 0;
    }

    /// Puts what `old` wrote in the hub back to the start: no contacts, dynamic bodies at rest.
    /// The next world starts there and writes only changes, and may leave some of the bodies out.
    fn withdraw(&self, old: &Running) {
        let mut writes = Vec::new();
        for (&(part, kind), &contacts) in old.bodies.iter().zip(&old.written) {
            let id = self.parts[part].part_id;
            if contacts != 0 {
                writes.push(sample(format!("physics/{id}/contacts"), 0.0));
            }
            // A body that never moved has no pose signals.
            if kind == BodyKind::Dynamic && self.hub.value(&format!("physics/{id}/{}", POSE_FIELDS[0])).is_some() {
                write_pose(id, &self.model.rest()[part], &mut writes);
            }
        }
        if !writes.is_empty() {
            self.hub.write(&writes);
        }
    }

    fn build(&mut self, spec: PhysicsSpec, d: &Document) -> Result<Running, String> {
        let m = &self.model;
        let parts: Vec<MotionPart> = (0..m.parts())
            .map(|i| MotionPart {
                part_id: m.part_id(i),
                family: m.family(i),
                mesh: m.mesh_name(i),
                n: m.ordinal(i),
                parent: m.mount(i),
            })
            .collect();
        // The document's own motions: dynamic bodies' pose motions are this thread's output.
        let motions = Motions::resolve(&d.motions, &parts, &mut self.catalog).map_err(|e| format!("motions: {e}"))?;
        let mut moved = vec![false; parts.len()];
        for &i in motions.affected() {
            moved[i] = true;
        }
        let resolved = spec.resolve(&parts, &moved)?;
        let mut problems: Vec<String> = resolved
            .empty
            .iter()
            .map(|id| format!("body entry {id:?} selects no part"))
            .collect();
        let mut world = RigidWorld::new(RigidConfig {
            gravity: Vec3::from(spec.gravity),
            dt: 1.0 / spec.rate_hz,
        });
        let mut hulls: HashMap<usize, ShapeId> = HashMap::new();
        let mut bodies = Vec::with_capacity(resolved.bodies.len());
        let mut body_of = HashMap::new();
        let mut kinematic = Vec::new();
        let defaults = Material::default();
        for b in &resolved.bodies {
            let mesh = m.part_mesh(b.part);
            let shape = *hulls.entry(mesh).or_insert_with(|| {
                let pts: Vec<Vec3> = m.meshes()[mesh].positions.iter().map(|p| Vec3::from(*p)).collect();
                world.add_hull(&pts)
            });
            let e = &spec.bodies[b.entry];
            let kind = match b.kind {
                BodyKind::Static => rigid::BodyKind::Static,
                BodyKind::Kinematic => rigid::BodyKind::Kinematic,
                BodyKind::Dynamic => rigid::BodyKind::Dynamic,
            };
            let id = world.add_body(BodyDesc {
                kind,
                shape,
                pose: m.rest()[b.part],
                material: Material {
                    density: e.density.unwrap_or(defaults.density),
                    friction: e.friction.unwrap_or(defaults.friction),
                    restitution: e.restitution.unwrap_or(defaults.restitution),
                },
                ignore: b.ignore,
            });
            if b.kind == BodyKind::Kinematic {
                kinematic.push(id);
            }
            body_of.insert(b.part, id);
            bodies.push((b.part, b.kind));
        }
        for &(x, y) in &resolved.mounted {
            world.ignore_pair(BodyId(x as u32), BodyId(y as u32));
        }
        if spec.bodies.iter().any(|b| b.kind == KindSpec::Kinematic)
            && kinematic.iter().any(|k| !moved[bodies[k.0 as usize].0])
        {
            problems.push("some kinematic bodies have no motion and stay at rest".into());
        }
        let n = bodies.len();
        Ok(Running {
            scheduler: Scheduler::new(1.0 / spec.rate_hz, MAX_SUBSTEPS),
            spec,
            world,
            motions,
            poses: m.rest().to_vec(),
            bodies,
            body_of,
            kinematic,
            counts: vec![0; n],
            written: vec![0; n],
            times: VecDeque::with_capacity(TIMES),
            problems,
        })
    }

    /// Answers waiting commands; false once the hub is gone.
    fn commands(&mut self) -> bool {
        loop {
            let Request { command, reply } = match self.link.commands.try_recv() {
                Ok(r) => r,
                Err(TryRecvError::Empty) => return true,
                Err(TryRecvError::Disconnected) => return false,
            };
            let _ = reply.send(self.command(command));
        }
    }

    fn command(&mut self, c: Command) -> Result<(), CommandError> {
        let Some(r) = &mut self.running else {
            return Err(CommandError::NotRunning(self.off.join("; ")));
        };
        let body = |part_id: u64| {
            let id = self
                .model
                .part_index(part_id)
                .and_then(|i| r.body_of.get(&i).copied())
                .ok_or(CommandError::UnknownBody(part_id))?;
            if r.world.kind(id) == rigid::BodyKind::Dynamic {
                Ok(id)
            } else {
                Err(CommandError::NotDynamic(part_id))
            }
        };
        match c {
            Command::Impulse(i) => {
                let id = body(i.part_id)?;
                r.world
                    .apply_impulse(id, Vec3::from(i.impulse), i.point.map(Vec3::from));
            }
            Command::Reset(Reset { part_ids }) => {
                let ids: Vec<BodyId> = match part_ids {
                    Some(list) => list.into_iter().map(body).collect::<Result<_, _>>()?,
                    None => (0..r.bodies.len() as u32)
                        .map(BodyId)
                        .filter(|&b| r.world.kind(b) == rigid::BodyKind::Dynamic)
                        .collect(),
                };
                for id in ids {
                    r.world.reset(id);
                }
            }
        }
        Ok(())
    }

    /// Copies catalog additions and the samples written since the last copy.
    fn sync(&mut self) {
        let c = self.hub.changes(self.catalog_seen, self.epoch);
        self.catalog_seen = c.catalog_len;
        self.epoch = c.epoch;
        for (hub_id, path) in c.added {
            let i = hub_id as usize;
            if self.hub_paths.len() <= i {
                self.hub_paths.resize(i + 1, String::new());
                self.local.resize(i + 1, None);
            }
            self.local[i] = self.catalog.get(&path);
            self.hub_paths[i] = path;
        }
        let samples: Vec<Sample> = c
            .samples
            .into_iter()
            .filter_map(|s| {
                let id = (*self.local.get(s.id as usize)?)?;
                Some(Sample { id, ..s })
            })
            .collect();
        self.store.write(&samples);
    }

    /// Runs the steps due after `real` seconds and writes what changed to the hub.
    fn advance(&mut self, real: f32) {
        let Some(r) = &mut self.running else { return };
        let mut due = Vec::new();
        r.scheduler.advance(real, |t, dt| due.push((t, dt)));
        let mut writes = Vec::new();
        for (t, dt) in due {
            r.motions
                .evaluate(t, dt as f64, &self.store, self.model.rest(), &mut r.poses);
            for &k in &r.kinematic {
                let part = r.bodies[k.0 as usize].0;
                r.world.set_kinematic_pose(k, &r.poses[part]);
            }
            let t0 = Instant::now();
            let events = r.world.step();
            if r.times.len() == TIMES {
                r.times.pop_front();
            }
            r.times.push_back(t0.elapsed().as_secs_f32() * 1e3);
            for e in events {
                let (kind, a, b, data) = match e {
                    ContactEvent::Begin(c) => (
                        "dt.contact.begin",
                        c.a,
                        c.b,
                        serde_json::json!({
                            "point": c.point.to_array(),
                            "normal": c.normal.to_array(),
                            "depth": c.depth,
                            "speed": c.speed,
                        }),
                    ),
                    ContactEvent::End { a, b, steps } => (
                        "dt.contact.end",
                        a,
                        b,
                        serde_json::json!({ "duration": steps as f64 * dt as f64 }),
                    ),
                };
                let delta: i64 = if kind == "dt.contact.begin" { 1 } else { -1 };
                for x in [a, b] {
                    let c = &mut r.counts[x.0 as usize];
                    *c = (*c as i64 + delta).max(0) as u32;
                }
                let mut data = data;
                let (pa, pb) = (r.bodies[a.0 as usize], r.bodies[b.0 as usize]);
                data["a"] = serde_json::to_value(body_ref(&self.parts, r, a)).expect("body json");
                data["b"] = serde_json::to_value(body_ref(&self.parts, r, b)).expect("body json");
                data["sim_time"] = serde_json::json!(r.world.time());
                let event = Event::now(SOURCE, self.seq, kind, data);
                self.seq += 1;
                run_rules(&r.spec.rules, &event, [pa.0, pb.0], &self.parts, &self.hub, &mut writes);
                self.hub.publish(event);
            }
        }
        for (b, (c, w)) in r.counts.iter().zip(r.written.iter_mut()).enumerate() {
            if c != w {
                *w = *c;
                let part = &self.parts[r.bodies[b].0];
                writes.push(sample(format!("physics/{}/contacts", part.part_id), *c as f64));
            }
        }
        for (id, pose) in r.world.moved(POSE_EPS) {
            write_pose(self.parts[r.bodies[id.0 as usize].0].part_id, &pose, &mut writes);
        }
        if !writes.is_empty() {
            self.hub.write(&writes);
        }
    }

    fn publish(&self) {
        let Some(r) = &self.running else {
            self.link.publish(
                Status {
                    state: "off".into(),
                    problems: self.off.clone(),
                    ..Status::default()
                },
                Vec::new(),
            );
            return;
        };
        let mut bodies = BodyCounts::default();
        for (i, (_, k)) in r.bodies.iter().enumerate() {
            match k {
                BodyKind::Static => bodies.fixed += 1,
                BodyKind::Kinematic => bodies.kinematic += 1,
                BodyKind::Dynamic => {
                    bodies.dynamic += 1;
                    if !r.world.is_sleeping(BodyId(i as u32)) {
                        bodies.awake += 1;
                    }
                }
            }
        }
        let dt = r.world.dt() as f64;
        let contacts: Vec<ContactNow> = r
            .world
            .touching()
            .map(|(c, since)| ContactNow {
                a: body_ref(&self.parts, r, c.a),
                b: body_ref(&self.parts, r, c.b),
                point: c.point.to_array(),
                normal: c.normal.to_array(),
                depth: c.depth,
                since: since as f64 * dt,
            })
            .collect();
        let status = Status {
            state: "running".into(),
            rate_hz: r.spec.rate_hz,
            steps: r.world.steps(),
            sim_time: r.world.time(),
            bodies,
            step_ms: step_times(&r.times),
            contacts: contacts.len(),
            problems: r.problems.clone(),
        };
        self.link.publish(status, contacts);
    }

    fn heartbeat(&self) {
        match &self.running {
            Some(r) => {
                let t = step_times(&r.times);
                log::info!(
                    "physics: {} steps, {:.1} s simulated, {} bodies, {} touching pairs, step p50 {:.2} ms p95 {:.2} ms max {:.2} ms",
                    r.world.steps(),
                    r.world.time(),
                    r.bodies.len(),
                    r.world.touching().count(),
                    t.p50,
                    t.p95,
                    t.max
                );
            }
            None => log::debug!("physics: off"),
        }
    }
}

fn sample(path: String, value: f64) -> WriteSample {
    WriteSample {
        path,
        value,
        time_ns: None,
        quality: None,
    }
}

/// Adds the pose signals of part `id`, which viewers read through a motion `pose` step.
fn write_pose(id: u64, pose: &Affine3A, writes: &mut Vec<WriteSample>) {
    let (_, q, t) = pose.to_scale_rotation_translation();
    let v = [t.x, t.y, t.z, q.x, q.y, q.z, q.w];
    for (f, x) in POSE_FIELDS.iter().zip(v) {
        writes.push(sample(format!("physics/{id}/{f}"), x as f64));
    }
}

fn body_ref(parts: &[Part], r: &Running, b: BodyId) -> BodyRef {
    let (part, kind) = r.bodies[b.0 as usize];
    let p = &parts[part];
    BodyRef {
        part_id: p.part_id,
        name: p.name.clone(),
        family: p.family.clone(),
        n: p.n as u32,
        kind: kind.name(),
        mass: (kind == BodyKind::Dynamic).then(|| r.world.mass(b)),
    }
}

fn step_times(times: &VecDeque<f32>) -> StepTimes {
    if times.is_empty() {
        return StepTimes::default();
    }
    let mut v: Vec<f32> = times.iter().copied().collect();
    v.sort_by(f32::total_cmp);
    let at = |q: f32| v[((v.len() - 1) as f32 * q).round() as usize];
    StepTimes {
        p50: at(0.5),
        p95: at(0.95),
        max: v[v.len() - 1],
    }
}

/// Runs the rules matching `event`: once per body of the pair that a rule's `select` picks, with
/// that body as the template subject, or once about the first body when the rule has no
/// `select`. Writes go to `writes`; `toggle` reads the value the signal has after the writes
/// before it.
fn run_rules(
    rules: &[Rule],
    event: &Event,
    pair: [usize; 2],
    parts: &[Part],
    hub: &Hub,
    writes: &mut Vec<WriteSample>,
) {
    for rule in rules {
        let subjects: Vec<usize> = if rule.select.is_none() {
            if event.matches(&rule.on) {
                vec![pair[0]]
            } else {
                Vec::new()
            }
        } else {
            pair.iter()
                .copied()
                .filter(|&i| rule.matches(event, Some((parts[i].part_id, parts[i].family.as_str()))))
                .collect()
        };
        for i in subjects {
            let p = &parts[i];
            let subject = Subject {
                instance: i,
                part_id: p.part_id,
                family: &p.family,
                n: p.n,
            };
            for a in &rule.actions {
                match a {
                    Action::Set { signal, value } => {
                        if let Some(path) = expand(signal, Some(&subject)) {
                            writes.push(sample(path, *value));
                        }
                    }
                    Action::Toggle(signal) => {
                        if let Some(path) = expand(signal, Some(&subject)) {
                            // Writes waiting in this batch come before what the hub holds.
                            let waiting = writes.iter().rev().find(|w| w.path == path).map(|w| w.value);
                            let on = waiting.or_else(|| hub.value(&path)).is_some_and(|v| v != 0.0);
                            writes.push(sample(path, if on { 0.0 } else { 1.0 }));
                        }
                    }
                    // Refused when the entry resolves.
                    Action::Open(_) | Action::Close(_) => {}
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use dt_api::physics::Impulse;
    use glam::Vec3A;

    fn setup() -> (Sim, Hub) {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("documents/physics.json");
        let doc: Document = serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
        let scene = crate::factory::scene(20000, 1, 8);
        let model = Model::new(crate::factory::model(scene)).unwrap();
        let hub = Hub::with_model(doc, model).unwrap();
        let (p, link) = dt_api::physics::link();
        let hub = hub.with_physics(p);
        let mut sim = Sim::new(hub.clone(), hub.model().unwrap(), link);
        assert_eq!(sim.tick(0.0), Some(true));
        (sim, hub)
    }

    fn run(sim: &mut Sim, seconds: f32) {
        for _ in 0..(seconds * 60.0).round() as usize {
            sim.tick(1.0 / 60.0);
        }
    }

    fn events(rx: &mut tokio::sync::broadcast::Receiver<Event>) -> Vec<Event> {
        std::iter::from_fn(|| rx.try_recv().ok()).collect()
    }

    fn families(e: &Event) -> (String, String) {
        let f = |k: &str| e.data[k]["family"].as_str().unwrap().to_owned();
        (f("a"), f("b"))
    }

    fn part_of(e: &Event, family: &str) -> Option<u64> {
        ["a", "b"]
            .iter()
            .find(|k| e.data[**k]["family"] == family)
            .map(|k| e.data[*k]["part_id"].as_u64().unwrap())
    }

    fn pose_z(hub: &Hub, part_id: u64) -> Option<f64> {
        hub.value(&format!("physics/{part_id}/z"))
    }

    /// Joint angles in degrees that turn robot `base`'s links level and point them along the
    /// horizontal `dir`. Each link turns about its own y axis, the same axis for the whole arm,
    /// so a link's tilt from vertical is the sum of the bends above it.
    pub(super) fn level_arm(model: &Model, base: usize, dir: Vec3) -> [f64; 6] {
        let mut links = Vec::new();
        let mut at = base;
        while let Some(next) = (0..model.parts()).find(|&i| model.mount(i) == Some(at) && model.family(i) == "robot") {
            links.push(next);
            at = next;
        }
        assert_eq!(links.len(), 5);
        let rest = model.rest();
        let y = rest[links[0]].matrix3.y_axis;
        let d = y.cross(Vec3A::Z).normalize();
        let tilt = |i: usize| {
            let z = rest[i].matrix3.z_axis;
            z.dot(d).atan2(z.dot(Vec3A::Z)).to_degrees() as f64
        };
        let mut j = [0.0; 6];
        let mut above = 0.0;
        for (k, &l) in links.iter().enumerate() {
            let t = tilt(l);
            j[k + 1] = if k == 0 { 90.0 - t } else { -(t - above) };
            above = t;
        }
        let dir = Vec3A::from(dir);
        j[0] = d.cross(dir).z.atan2(d.dot(dir)).to_degrees() as f64;
        j
    }

    #[test]
    fn crates_settle_on_their_pallets_then_fall_to_the_floor_when_pushed_and_reset() {
        let (mut sim, hub) = setup();
        let mut rx = hub.subscribe_events();
        run(&mut sim, 4.0);
        let start = events(&mut rx);
        let r = sim.running.as_ref().unwrap();
        let crates: Vec<usize> = r
            .bodies
            .iter()
            .filter(|b| b.1 == BodyKind::Dynamic)
            .map(|b| b.0)
            .collect();
        assert_eq!(crates.len(), 168);
        // Every crate rests on its pallet: one begin per crate, all asleep near the rest pose.
        let on_pallets = start
            .iter()
            .filter(|e| e.kind == "dt.contact.begin" && families(e) == ("pallet".into(), "crate".into()));
        assert_eq!(
            on_pallets.count(),
            168,
            "{:?}",
            start.iter().map(families).collect::<Vec<_>>()
        );
        assert!(crates.iter().all(|&c| r.world.is_sleeping(r.body_of[&c])));
        for &c in &crates {
            let z = pose_z(&hub, sim.parts[c].part_id).unwrap_or(sim.model.rest()[c].translation.z as f64);
            assert!(
                (z - sim.model.rest()[c].translation.z as f64).abs() < 0.01,
                "crate {c} at z {z}"
            );
        }
        // The top crate of the first bay of line 0, pushed out of the rack at 2 m/s.
        let top = crates
            .iter()
            .copied()
            .filter(|&c| sim.parts[c].name.starts_with("Line 0 storage "))
            .max_by(|&a, &b| {
                sim.model.rest()[a]
                    .translation
                    .z
                    .total_cmp(&sim.model.rest()[b].translation.z)
            })
            .unwrap();
        let id = sim.parts[top].part_id;
        let mass = r.world.mass(r.body_of[&top]);
        let push = Impulse {
            part_id: id,
            impulse: [0.0, -2.0 * mass, 0.0],
            point: None,
        };
        assert_eq!(sim.command(Command::Impulse(push)), Ok(()));
        run(&mut sim, 5.0);
        let fall = events(&mut rx);
        let floor = fall
            .iter()
            .find(|e| e.kind == "dt.contact.begin" && part_of(e, "crate") == Some(id) && part_of(e, "plate").is_some());
        let floor = floor.unwrap_or_else(|| panic!("no crate-floor contact: {fall:?}"));
        assert!(
            floor.data["speed"].as_f64().unwrap() > 3.0,
            "it fell more than a meter: {}",
            floor.data
        );
        assert!((floor.data["b"]["mass"].as_f64().unwrap() - mass as f64).abs() < 1e-3);
        assert!(
            fall.iter().any(|e| e.kind == "dt.contact.end"
                && part_of(e, "crate") == Some(id)
                && part_of(e, "pallet").is_some())
        );
        let z = pose_z(&hub, id).unwrap();
        assert!(z < sim.model.rest()[top].translation.z as f64 - 1.0, "z {z}");
        let r = sim.running.as_ref().unwrap();
        // It rests on the floor and nothing else.
        let rests: Vec<&str> = r
            .world
            .touching()
            .filter(|(c, _)| c.a == r.body_of[&top] || c.b == r.body_of[&top])
            .map(|(c, _)| {
                let other = if c.a == r.body_of[&top] { c.b } else { c.a };
                sim.parts[r.bodies[other.0 as usize].0].family.as_str()
            })
            .collect();
        assert_eq!(rests, ["plate"]);
        assert!(r.world.is_sleeping(r.body_of[&top]));
        assert_eq!(hub.value(&format!("physics/{id}/contacts")), Some(1.0));
        // Static bodies and parts that are no bodies refuse impulses.
        let fence = (0..sim.parts.len()).find(|&i| sim.parts[i].family == "fence").unwrap();
        let fence_id = sim.parts[fence].part_id;
        let bolt = (0..sim.parts.len()).find(|&i| sim.parts[i].family == "bolt").unwrap();
        let bolt_id = sim.parts[bolt].part_id;
        let impulse = |part_id| {
            Command::Impulse(Impulse {
                part_id,
                impulse: [1.0, 0.0, 0.0],
                point: None,
            })
        };
        assert_eq!(sim.command(impulse(fence_id)), Err(CommandError::NotDynamic(fence_id)));
        assert_eq!(sim.command(impulse(bolt_id)), Err(CommandError::UnknownBody(bolt_id)));
        // Reset puts it back on its pallet.
        let reset = Command::Reset(Reset {
            part_ids: Some(vec![id]),
        });
        assert_eq!(sim.command(reset), Ok(()));
        run(&mut sim, 2.0);
        let z = pose_z(&hub, id).unwrap();
        assert!(
            (z - sim.model.rest()[top].translation.z as f64).abs() < 0.01,
            "back at z {z}"
        );
    }

    #[test]
    fn a_new_document_clears_the_contacts_and_poses_of_the_world_before() {
        let (mut sim, hub) = setup();
        run(&mut sim, 4.0);
        let r = sim.running.as_ref().unwrap();
        let &(part, _) = r.bodies.iter().find(|b| b.1 == BodyKind::Dynamic).unwrap();
        let (id, body) = (sim.parts[part].part_id, r.body_of[&part]);
        let push = Impulse {
            part_id: id,
            impulse: [0.0, -2.0 * r.world.mass(body), 0.0],
            point: None,
        };
        assert_eq!(sim.command(Command::Impulse(push)), Ok(()));
        run(&mut sim, 5.0);
        let rest = sim.model.rest()[part].translation;
        let at = |hub: &Hub| POSE_FIELDS.map(|f| hub.value(&format!("physics/{id}/{f}")).unwrap());
        assert!((at(&hub)[1] - rest.y as f64).abs() > 0.1, "{:?} from {rest}", at(&hub));
        let touched: Vec<String> = (sim.parts.iter())
            .map(|p| format!("physics/{}/contacts", p.part_id))
            .filter(|p| hub.value(p).is_some_and(|v| v > 0.0))
            .collect();
        assert!(touched.len() > 168, "crates and pallets: {}", touched.len());
        // The next world has the same bodies, or none.
        let with = sim.document.borrow().clone();
        let without = Document {
            physics: None,
            ..with.clone()
        };
        for d in [with, without] {
            hub.set_document(d).unwrap();
            assert_eq!(sim.tick(0.0), Some(true));
            for p in &touched {
                assert_eq!(hub.value(p), Some(0.0), "{p}");
            }
            for (now, start) in at(&hub).into_iter().zip(rest.to_array()) {
                assert!((now - start as f64).abs() < 1e-6, "{now} at rest at {start}");
            }
            run(&mut sim, 1.0);
        }
    }

    #[test]
    fn a_toggle_reads_the_writes_before_it_in_the_same_batch() {
        let (sim, hub) = setup();
        let rules = |json: &str| -> Vec<Rule> { serde_json::from_str(json).unwrap() };
        let event = Event::now(SOURCE, 0, "dt.contact.begin", serde_json::json!({}));
        let last = |rules: &[Rule], times: usize| {
            let mut writes = Vec::new();
            for _ in 0..times {
                run_rules(rules, &event, [0, 1], &sim.parts, &hub, &mut writes);
            }
            writes.last().unwrap().value
        };
        let toggle = rules(r#"[{"on": "dt.contact.begin", "do": [{"toggle": "lamp"}]}]"#);
        assert_eq!((last(&toggle, 1), last(&toggle, 2), last(&toggle, 3)), (1.0, 0.0, 1.0));
        let set = rules(
            r#"[{"on": "dt.contact.begin", "do": [{"set": {"signal": "lamp", "value": 1}}, {"toggle": "lamp"}]}]"#,
        );
        assert_eq!(last(&set, 1), 0.0);
        hub.write(&[sample("lamp".into(), 1.0)]);
        assert_eq!(last(&toggle, 1), 0.0);
    }

    #[test]
    fn an_arm_swung_through_the_fence_begins_and_ends_contacts_and_latches_the_fence_alarm() {
        let (mut sim, hub) = setup();
        run(&mut sim, 1.0);
        let base = (0..sim.parts.len())
            .find(|&i| sim.parts[i].family == "robotbase" && sim.parts[i].n == 0)
            .unwrap();
        assert!(sim.parts[base].name.starts_with("Line 0 robot 0"));
        // The fence runs along x on the robot's -y side.
        let j = level_arm(&sim.model, base, -Vec3::Y);
        let write = |hub: &Hub, j0: f64| {
            let s: Vec<WriteSample> = (0..6)
                .map(|k| sample(format!("robot/0/j{k}"), if k == 0 { j0 } else { j[k] }))
                .collect();
            hub.write(&s);
        };
        let mut rx = hub.subscribe_events();
        // Level, pointing 70 degrees away from the fence, then swung across it at 60 degrees/s.
        write(&hub, j[0] - 70.0);
        run(&mut sim, 2.0);
        let before = events(&mut rx);
        assert!(!before.iter().any(|e| part_of(e, "fence").is_some()), "{before:?}");
        for k in 0..=70 {
            write(&hub, j[0] - 70.0 + k as f64);
            sim.tick(1.0 / 60.0);
        }
        // Held pointing at the fence for a second: the outer links stay in contact.
        run(&mut sim, 1.0);
        let r = sim.running.as_ref().unwrap();
        let held: Vec<u64> = r
            .world
            .touching()
            .filter_map(|(c, _)| {
                let (pa, pb) = (r.bodies[c.a.0 as usize].0, r.bodies[c.b.0 as usize].0);
                let (fa, fb) = (sim.parts[pa].family.as_str(), sim.parts[pb].family.as_str());
                match (fa, fb) {
                    ("robot", "fence") => Some(sim.parts[pa].part_id),
                    ("fence", "robot") => Some(sim.parts[pb].part_id),
                    _ => None,
                }
            })
            .collect();
        assert!(!held.is_empty(), "a held arm keeps touching the fence");
        for id in &held {
            assert!(hub.value(&format!("physics/{id}/contacts")).is_some_and(|v| v >= 1.0));
        }
        for k in 71..=140 {
            write(&hub, j[0] - 70.0 + k as f64);
            sim.tick(1.0 / 60.0);
        }
        run(&mut sim, 1.0);
        let swing = events(&mut rx);
        let hits: Vec<&Event> = swing.iter().filter(|e| part_of(e, "fence").is_some()).collect();
        let begins: Vec<&&Event> = hits.iter().filter(|e| e.kind == "dt.contact.begin").collect();
        let ends: Vec<&&Event> = hits.iter().filter(|e| e.kind == "dt.contact.end").collect();
        assert!(!begins.is_empty(), "{swing:?}");
        assert_eq!(begins.len(), ends.len(), "every fence contact ends after the swing");
        for e in &begins {
            let (fa, fb) = families(e);
            assert!(fa == "robot" || fb == "robot", "{}", e.data);
            assert!(e.data["speed"].as_f64().unwrap() > 0.0, "{}", e.data);
            // The rule latched the fence panel's alarm, and its contact count is back at 0.
            let fence = part_of(e, "fence").unwrap();
            assert_eq!(hub.value(&format!("safety/fence/{fence}/hit")), Some(1.0));
            assert_eq!(hub.value(&format!("physics/{fence}/contacts")), Some(0.0));
        }
        // Swung back clear of the fence, nothing touches it.
        let r = sim.running.as_ref().unwrap();
        assert_eq!(
            r.world
                .touching()
                .filter(|(c, _)| {
                    let fam = |b: BodyId| sim.parts[r.bodies[b.0 as usize].0].family.as_str();
                    fam(c.a) == "fence" || fam(c.b) == "fence"
                })
                .count(),
            0
        );
    }
    /// Step times at the runtime's pace (a 16 ms sleep between steps) with every robot moving
    /// all joints and 20 crates pushed off their pallets; `--ignored --nocapture` prints them.
    #[test]
    #[ignore]
    fn loaded_step_times() {
        let (mut sim, hub) = setup();
        run(&mut sim, 4.0);
        let crates: Vec<u64> = {
            let r = sim.running.as_ref().unwrap();
            r.bodies
                .iter()
                .filter(|b| b.1 == BodyKind::Dynamic)
                .map(|b| sim.parts[b.0].part_id)
                .take(20)
                .collect()
        };
        for pace in [0u64, 16] {
            sim.running.as_mut().unwrap().times.clear();
            for &id in &crates {
                let r = sim.running.as_ref().unwrap();
                let body = r.bodies.iter().position(|b| sim.parts[b.0].part_id == id).unwrap();
                let mass = r.world.mass(BodyId(body as u32));
                let push = Impulse {
                    part_id: id,
                    impulse: [0.0, -2.0 * mass, 0.0],
                    point: None,
                };
                assert_eq!(sim.command(Command::Impulse(push)), Ok(()));
            }
            for k in 0..300 {
                let t = k as f64 / 60.0;
                let s: Vec<WriteSample> = (0..32)
                    .flat_map(|n| (0..6).map(move |j| (n, j)))
                    .map(|(n, j)| sample(format!("robot/{n}/j{j}"), 40.0 * (t * 1.3 + n as f64 + j as f64).sin()))
                    .collect();
                hub.write(&s);
                sim.tick(1.0 / 60.0);
                std::thread::sleep(Duration::from_millis(pace));
            }
            let r = sim.running.as_ref().unwrap();
            let t = step_times(&r.times);
            eprintln!(
                "pace {pace} ms, {} bodies, 192 kinematic moving, 20 crates pushed: step p50 {:.3} ms p95 {:.3} ms max {:.3} ms",
                r.bodies.len(),
                t.p50,
                t.p95,
                t.max
            );
            sim.command(Command::Reset(Reset { part_ids: None })).unwrap();
            run(&mut sim, 4.0);
        }
    }
}
