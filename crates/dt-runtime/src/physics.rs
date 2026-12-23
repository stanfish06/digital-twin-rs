//! Rigid-body simulation of the document's `physics` entry (record D35) on its own thread.
//!
//! The thread copies the hub's signals, evaluates the document's motions to pose kinematic
//! bodies, its `forces` (record D37) on dynamic ones, its belts and `holds` (record D47) and its
//! `slides` (record D39), lets parts in at its `sources` and out at its `exits` (record D40),
//! steps a `dt_sim::rigid::RigidWorld` at the entry's fixed rate in real time, and
//! - publishes `dt.contact.begin` and `dt.contact.end` on the hub's event stream, and
//!   `dt.force.over` and `dt.force.clear` for bodies with a `force_limit`,
//! - publishes `dt.hold.begin` and `dt.hold.end` and writes the force each hold carries,
//! - gives a body of the entry's `yields` (record D39) its next shape when it is squeezed with more
//!   than the stage takes, writes the stage (`physics/<part>/shape`) and publishes
//!   `dt.shape.change`,
//! - publishes `dt.flow.in` and `dt.flow.out` for parts that enter and leave, and writes the count
//!   of each gate and exit (`physics/<part>/count`),
//! - counts parts in the zones of `sensors`, runs the `stations` (record D48), which set signals
//!   and move joints by steps, and publishes `dt.station.down` and `dt.station.up`,
//! - runs the entry's rules on them, writing signals in the hub,
//! - writes each moved dynamic body's pose (`physics/<part>/x` ... `/qw`, which viewers read
//!   through a motion `pose` step), each body's count of touching bodies
//!   (`physics/<part>/contacts`) and the sum of its contact forces (`physics/<part>/force`),
//! - runs the `set` and `toggle` actions of buttons pressed in viewers whose signal is an input
//!   of a force, belt, hold, slide, source or station; a viewer writes its own store only,
//! - answers the impulse and reset commands of `dt_api::physics` between steps and publishes its
//!   status and contact list there.
//!
//! A document change rebuilds the world from rest. Bodies use the convex hull of their mesh, or of
//! the mesh of the stage they yielded to.

use dt_api::WriteSample;
use dt_api::physics::{
    BodyCounts, BodyRef, Command, CommandError, ContactNow, PhysicsLink, Request, Reset, Status, StepTimes,
};
use dt_api::server::Hub;
use dt_data::{
    Action, BodyKind, CONTACTS_SIGNAL, Catalog, Document, EndNow, Event, FORCE_SIGNAL, Flow, ForceNow, Forces, Frame,
    HoldNow, Holds, KindSpec, Model, MotionPart, Motions, Node, POSE_FIELDS, PanelSpec, PhysicsSpec, Rule,
    SHAPE_SIGNAL, Sample, Sensors, SignalId, Slides, StationTotals, Stations, Store, Subject, Surfaces, Yields, expand,
};
use dt_sim::Scheduler;
use dt_sim::rigid::{
    self, Anchor, BodyDesc, BodyId, ContactEvent, Force, MAX_SPRING_LOAD, Material, RigidConfig, RigidWorld, ShapeId,
};
use glam::{Affine3A, Vec3};
use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::sync::Arc;
use std::sync::mpsc::TryRecvError;
use std::time::{Duration, Instant};

/// Steps of simulation time the thread may run to catch up after a stall; more are dropped.
const MAX_SUBSTEPS: u32 = 4;
/// Dynamic bodies that moved less than this (meters, or about radians) keep their pose signals.
const POSE_EPS: f32 = 1e-4;
/// A body's force signal is written again when it changed by more than this (N), or by more than
/// `FORCE_REL` of its value.
const FORCE_EPS: f32 = 0.1;
const FORCE_REL: f32 = 0.005;
/// A body over its `force_limit` clears once its force falls below this share of it.
const LIMIT_CLEAR: f32 = 0.9;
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

/// Time constant of a grip's load and of the squeeze on a yielding body, s. Controllers write joint
/// signals by their own clock, so some steps see no new target and the next sees two; the arm's
/// jerk loads single steps with several times the weight of what it carries. A ram that lands
/// loads single steps with more than its force.
const LOAD_AVERAGE_S: f32 = 0.1;

/// A holder of the entry's `holds` between steps.
struct Grip {
    body: Option<BodyId>,
    /// It lost its body to the limit and waits for its signal to go off.
    spent: bool,
    /// Force it carries, N, averaged over `LOAD_AVERAGE_S`.
    load: f32,
    /// Force last written, N.
    written: f32,
}

/// A body of the entry's `yields` between steps.
struct Yielding {
    body: BodyId,
    /// Entry of `Running::yields`.
    entry: usize,
    /// Shape of each stage; 0 is the part's own.
    shapes: Vec<ShapeId>,
    stage: usize,
    /// Stage last written to the hub.
    told: usize,
    /// Force it is squeezed with, N, averaged over `LOAD_AVERAGE_S`.
    load: f32,
    /// The load that started the stage.
    over: f32,
}

/// Where the parts of the entry's `sources` are, between steps.
#[derive(Default)]
struct Line {
    flow: Flow,
    /// Pool bodies that are out, the longest first.
    waiting: VecDeque<BodyId>,
    /// Pool bodies that are in, and since when (simulation time).
    inside: BTreeMap<BodyId, f64>,
    /// Parts each gate, then each exit, let through, and the count last written.
    counts: Vec<(u64, f64)>,
    /// Bodies in the zone of an exit (by index), and since when.
    leaving: BTreeMap<(usize, BodyId), f64>,
}

/// Totals of a line since its start.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Reading {
    /// Parts through the gates and through the exits.
    pub entered: u64,
    pub left: u64,
    /// Parts on the line now.
    pub inside: usize,
    /// By station id, in document order.
    pub stations: Vec<(String, StationTotals)>,
}

/// A pool body that went through a gate or an exit.
struct Passed {
    body: BodyId,
    /// Part of the gate or exit, and how many it has let through with this one.
    at: usize,
    count: u64,
    /// For an exit, the seconds the body was in.
    stay: Option<f64>,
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
    forces: Forces,
    surfaces: Surfaces,
    holds: Holds,
    grips: Vec<Grip>,
    slides: Slides,
    yields: Yields,
    yielding: Vec<Yielding>,
    /// Axis each yielding body is pressed together in.
    squeezed: BTreeMap<BodyId, Vec3>,
    line: Line,
    sensors: Sensors,
    /// Count each sensor last wrote.
    sensed: Vec<Option<usize>>,
    stations: Stations,
    /// Paths of the signals the entry's amounts read, which viewer buttons may set.
    inputs: HashSet<String>,
    /// Bodies with a `force_limit`: the limit in N and whether the force is over it.
    limits: Vec<(BodyId, f32, bool)>,
    scheduler: Scheduler,
    /// Bodies each body touches now, and the counts last written.
    counts: Vec<u32>,
    written: Vec<u32>,
    /// Force signals last written, N.
    loads: Vec<f32>,
    times: VecDeque<f32>,
    problems: Vec<String>,
}

pub(crate) struct Sim {
    hub: Hub,
    model: Arc<Model>,
    link: PhysicsLink,
    document: tokio::sync::watch::Receiver<Document>,
    parts: Vec<Part>,
    /// Hub events, read for button presses.
    events: tokio::sync::broadcast::Receiver<Event>,
    panels: Vec<PanelSpec>,
    /// Signals the motions and forces read, copied from the hub.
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
            events: hub.subscribe_events(),
            panels: Vec::new(),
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

    /// A simulation of its own, with no thread and no server; fails when the document does not run on
    /// `model` or an entry of it selects nothing.
    pub(crate) fn headless(document: Document, model: Model) -> Result<Self, String> {
        let hub = Hub::with_model(document, model)?;
        let (physics, link) = dt_api::physics::link();
        let hub = hub.with_physics(physics);
        let model = hub.model().ok_or("the hub has no model")?;
        let mut sim = Self::new(hub, model, link);
        sim.tick(0.0);
        match &sim.running {
            None => Err(sim.off.join("; ")),
            Some(r) if !r.problems.is_empty() => Err(r.problems.join("; ")),
            Some(_) => Ok(sim),
        }
    }

    /// Steps until the simulation time is `time` seconds, without waiting for it.
    pub(crate) fn run_until(&mut self, time: f64) {
        while let Some(r) = &self.running
            && r.world.time() < time - 0.5 / r.spec.rate_hz as f64
        {
            let dt = 1.0 / r.spec.rate_hz;
            self.tick(dt);
        }
    }

    /// What passed the gates and exits and what the stations did, since the start.
    pub(crate) fn reading(&self) -> Reading {
        let Some(r) = &self.running else {
            return Reading::default();
        };
        let (gates, exits) = r.line.counts.split_at(r.line.flow.gates());
        Reading {
            entered: gates.iter().map(|c| c.0).sum(),
            left: exits.iter().map(|c| c.0).sum(),
            inside: r.line.inside.len(),
            stations: (0..r.stations.len())
                .map(|k| (r.stations.id(k).to_owned(), r.stations.totals(k)))
                .collect(),
        }
    }

    /// One pass: a new document, commands, button presses, signals, the steps due after `real` seconds and the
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
        self.buttons();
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
            self.withdraw(old);
        }
        self.off.clear();
        self.catalog = Catalog::default();
        self.store = Store::default();
        self.panels = d.panels.clone();
        let Some(spec) = d.physics.clone() else {
            self.off.push("the document has no physics entry".into());
            log::info!("physics: off, the document has no physics entry");
            return;
        };
        match self.build(spec, d) {
            Ok(r) => {
                let count = |k| r.bodies.iter().filter(|b| b.1 == k).count();
                log::info!(
                    "physics: {} static, {} kinematic, {} dynamic bodies, {} forces at {} Hz",
                    count(BodyKind::Static),
                    count(BodyKind::Kinematic),
                    count(BodyKind::Dynamic),
                    r.forces.len(),
                    r.spec.rate_hz
                );
                for p in &r.problems {
                    log::warn!("physics: {p}");
                }
                let defaults: Vec<WriteSample> = (r.spec.defaults.iter())
                    .filter(|(path, _)| self.hub.value(path).is_none())
                    .map(|(path, v)| sample(path.clone(), *v))
                    .collect();
                if !defaults.is_empty() {
                    self.hub.write(&defaults);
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

    /// Puts what `old` wrote in the hub back to the start: no contacts, forces, loads on holds or
    /// counts, dynamic bodies at rest in their own shape, station signals at their start values.
    /// The next world starts there and writes only changes, and may leave some of the bodies out.
    fn withdraw(&self, mut old: Running) {
        let mut writes = Vec::new();
        for ((&(part, kind), &contacts), &load) in old.bodies.iter().zip(&old.written).zip(&old.loads) {
            let id = self.parts[part].part_id;
            if contacts != 0 {
                writes.push(sample(part_path(CONTACTS_SIGNAL, &self.parts[part]), 0.0));
            }
            if load != 0.0 {
                writes.push(sample(part_path(FORCE_SIGNAL, &self.parts[part]), 0.0));
            }
            // A body that never moved has no pose signals.
            if kind == BodyKind::Dynamic && self.hub.value(&format!("physics/{id}/{}", POSE_FIELDS[0])).is_some() {
                write_pose(id, &self.model.rest()[part], &mut writes);
            }
        }
        for (h, grip) in old.grips.iter().enumerate() {
            if grip.written != 0.0 {
                writes.push(sample(old.holds.load(h).to_string(), 0.0));
            }
        }
        for y in old.yielding.iter().filter(|y| y.told != 0) {
            let part = old.bodies[y.body.0 as usize].0;
            writes.push(sample(part_path(SHAPE_SIGNAL, &self.parts[part]), 0.0));
        }
        for (count, path) in old.line.counts.iter().zip(old.line.flow.counts()) {
            if count.1 > 0.0 {
                writes.push(sample(path.to_owned(), 0.0));
            }
        }
        for (k, n) in old.sensed.iter().enumerate() {
            if n.is_some_and(|n| n != 0) {
                writes.push(sample(old.sensors.signal(k).to_owned(), 0.0));
            }
        }
        let mut back = Vec::new();
        old.stations.restart(&mut back);
        writes.extend(back.into_iter().map(|(path, v)| sample(path, v)));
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
                groups: m.groups_of(i),
            })
            .collect();
        // The document's own motions: dynamic bodies' pose motions are this thread's output.
        let motions = Motions::resolve(&d.motions, &parts, &mut self.catalog).map_err(|e| format!("motions: {e}"))?;
        let mut moved = vec![false; parts.len()];
        for &i in motions.affected() {
            moved[i] = true;
        }
        let resolved = spec.resolve(&parts, &moved)?;
        let forces = Forces::resolve(&spec.forces, &parts, &resolved, &mut self.catalog)?;
        let surfaces = Surfaces::resolve(&spec, &parts, &resolved, &mut self.catalog)?;
        let holds = Holds::resolve(&spec.holds, &parts, &resolved, &mut self.catalog)?;
        let slides = Slides::resolve(&spec.slides, &parts, &resolved, &mut self.catalog)?;
        let yields = Yields::resolve(&spec.yields, &parts, |name| m.find_mesh(name))?;
        let flow = Flow::resolve(
            &spec.sources,
            &spec.exits,
            &parts,
            &resolved,
            &mut self.catalog,
            spec.seed,
        )?;
        let sensors = Sensors::resolve(&spec.sensors, &parts, &resolved)?;
        let stations = Stations::resolve(
            &spec.stations,
            &spec.poses,
            &spec.defaults,
            &mut self.catalog,
            spec.seed,
        )?;
        let inputs = (forces.signals().into_iter())
            .chain(surfaces.signals())
            .chain(holds.signals())
            .chain(slides.signals())
            .chain(flow.signals())
            .chain(stations.signals())
            .filter_map(|id| self.catalog.path(id).map(str::to_owned))
            .collect();
        let mut problems: Vec<String> = resolved
            .empty
            .iter()
            .map(|id| format!("body entry {id:?} selects no part"))
            .chain(
                forces
                    .empty
                    .iter()
                    .map(|id| format!("force entry {id:?} selects no part")),
            )
            .chain(
                holds
                    .empty
                    .iter()
                    .map(|id| format!("hold entry {id:?} has no part to hold or be held")),
            )
            .chain(
                slides
                    .empty
                    .iter()
                    .map(|id| format!("slide entry {id:?} selects no part")),
            )
            .chain(yields.problems.iter().cloned())
            .chain(
                flow.empty
                    .iter()
                    .map(|id| format!("source or exit entry {id:?} selects no part")),
            )
            .chain(
                sensors
                    .empty
                    .iter()
                    .map(|id| format!("sensor entry {id:?} selects no part")),
            )
            .collect();
        let mut world = RigidWorld::new(RigidConfig {
            gravity: Vec3::from(spec.gravity),
            dt: 1.0 / spec.rate_hz,
        });
        let mut hulls: HashMap<usize, ShapeId> = HashMap::new();
        let mut hull = |world: &mut RigidWorld, mesh: usize| {
            *hulls.entry(mesh).or_insert_with(|| {
                let pts: Vec<Vec3> = m.meshes()[mesh].positions.iter().map(|p| Vec3::from(*p)).collect();
                world.add_hull(&pts)
            })
        };
        let mut bodies = Vec::with_capacity(resolved.bodies.len());
        let mut body_of = HashMap::new();
        let mut kinematic = Vec::new();
        let mut limits = Vec::new();
        let defaults = Material::default();
        for b in &resolved.bodies {
            let shape = hull(&mut world, m.part_mesh(b.part));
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
            if let Some(limit) = e.force_limit {
                limits.push((id, limit, false));
            }
            body_of.insert(b.part, id);
            bodies.push((b.part, b.kind));
        }
        for &(x, y) in &resolved.mounted {
            world.ignore_pair(BodyId(x as u32), BodyId(y as u32));
        }
        check_springs(&world, &forces, |b| parts[bodies[b].0].part_id)?;
        for (body, axis, range) in slides.axes() {
            world.slide(BodyId(body as u32), axis.into(), range);
        }
        let waiting: VecDeque<BodyId> = flow.pooled().into_iter().map(|b| BodyId(b as u32)).collect();
        for &b in &waiting {
            if !world.take_out(b) {
                let id = m.part_id(bodies[b.0 as usize].0);
                return Err(format!("physics sources: part {id} slides, so it cannot come and go"));
            }
        }
        let line = Line {
            // A count nobody wrote yet is written as 0.
            counts: (flow.counts())
                .map(|path| (0, self.hub.value(path).unwrap_or(-1.0)))
                .collect(),
            flow,
            waiting,
            inside: BTreeMap::new(),
            leaving: BTreeMap::new(),
        };
        let mut yielding = Vec::new();
        for &(part, entry) in yields.items() {
            let body = (body_of.get(&part).copied()).filter(|&b| world.kind(b) == rigid::BodyKind::Dynamic);
            let body = body.ok_or_else(|| format!("physics yields: part {} is not a dynamic body", m.part_id(part)))?;
            let meshes = std::iter::once(m.part_mesh(part)).chain((1..).map_while(|k| yields.mesh(entry, k)));
            let shapes = meshes.map(|mesh| hull(&mut world, mesh)).collect();
            yielding.push(Yielding {
                body,
                entry,
                shapes,
                stage: 0,
                told: 0,
                load: 0.0,
                over: 0.0,
            });
        }
        let squeezed = (yielding.iter())
            .map(|y| (y.body, yields.axis(y.entry).into()))
            .collect();
        if spec.bodies.iter().any(|b| b.kind == KindSpec::Kinematic)
            && kinematic.iter().any(|k| !moved[bodies[k.0 as usize].0])
        {
            problems.push("some kinematic bodies have no motion and stay at rest".into());
        }
        let n = bodies.len();
        let grips = (0..holds.len())
            .map(|_| Grip {
                body: None,
                spent: false,
                load: 0.0,
                written: 0.0,
            })
            .collect();
        Ok(Running {
            scheduler: Scheduler::new(1.0 / spec.rate_hz, MAX_SUBSTEPS),
            spec,
            world,
            motions,
            poses: m.rest().to_vec(),
            bodies,
            body_of,
            kinematic,
            forces,
            surfaces,
            holds,
            grips,
            slides,
            yields,
            yielding,
            squeezed,
            line,
            sensed: vec![None; sensors.len()],
            sensors,
            stations,
            inputs,
            limits,
            counts: vec![0; n],
            written: vec![0; n],
            loads: vec![0.0; n],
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
                let point = i.point.map(Vec3::from);
                if !r.world.apply_impulse(id, Vec3::from(i.impulse), point) {
                    return Err(CommandError::Out(i.part_id));
                }
            }
            Command::Reset(Reset { part_ids }) => {
                let all = part_ids.is_none();
                let ids: Vec<BodyId> = match part_ids {
                    Some(list) => list.into_iter().map(body).collect::<Result<_, _>>()?,
                    None => (0..r.bodies.len() as u32)
                        .map(BodyId)
                        .filter(|&b| r.world.kind(b) == rigid::BodyKind::Dynamic)
                        .collect(),
                };
                for &id in &ids {
                    restore(r, id);
                }
                if all {
                    // The line starts over, with the pool in the order it had.
                    let l = &mut r.line;
                    l.waiting = l.flow.pooled().into_iter().map(|b| BodyId(b as u32)).collect();
                    l.flow.restart(r.scheduler.sim_time());
                    l.counts.iter_mut().for_each(|c| c.0 = 0);
                    let mut back = Vec::new();
                    r.stations.restart(&mut back);
                    let back: Vec<WriteSample> = back.into_iter().map(|(path, v)| sample(path, v)).collect();
                    self.hub.write(&back);
                }
            }
        }
        Ok(())
    }

    /// Runs the actions of buttons pressed in viewers that set an input of a force, belt, hold or
    /// slide. Viewers keep what their buttons write to themselves, so other signals stay as they are.
    fn buttons(&mut self) {
        use tokio::sync::broadcast::error::TryRecvError;
        let mut writes = Vec::new();
        loop {
            let e = match self.events.try_recv() {
                Ok(e) => e,
                Err(TryRecvError::Lagged(n)) => {
                    log::warn!("physics: {n} events passed unread, button presses among them are lost");
                    continue;
                }
                Err(TryRecvError::Empty | TryRecvError::Closed) => break,
            };
            let Some(r) = self.running.as_ref().filter(|_| e.kind == "dt.ui.button") else {
                continue;
            };
            let path: Option<Vec<usize>> = e.data["node"]
                .as_array()
                .and_then(|a| a.iter().map(|i| i.as_u64().map(|i| i as usize)).collect());
            let node = path.and_then(|path| {
                let panel = self.panels.iter().find(|p| e.data["panel"] == p.id.as_str())?;
                panel.node_at(&path)
            });
            let Some(Node::Button { actions, .. }) = node else {
                continue;
            };
            let part = e.data["part_id"].as_u64().and_then(|id| self.model.part_index(id));
            let subject = part.map(|i| subject(&self.parts, i));
            run_actions(actions, subject.as_ref(), &self.hub, &mut writes, |path| {
                r.inputs.contains(path)
            });
        }
        if !writes.is_empty() {
            self.hub.write(&writes);
        }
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

    /// Runs the steps due after `real` seconds. Each step reads what the one before wrote, however many
    /// are due at once, so a run does not depend on how it is timed.
    fn advance(&mut self, real: f32) {
        let Some(r) = &mut self.running else { return };
        let mut due = Vec::new();
        r.scheduler.advance(real, |t, dt| due.push((t, dt)));
        for (t, dt) in due {
            self.step(t, dt);
            self.sync();
        }
    }

    /// Runs one step and writes what changed to the hub.
    fn step(&mut self, t: f64, dt: f32) {
        let Some(r) = &mut self.running else { return };
        let mut writes = Vec::new();
        r.motions
            .evaluate(t, dt as f64, &self.store, self.model.rest(), &mut r.poses);
        for &k in &r.kinematic {
            let part = r.bodies[k.0 as usize].0;
            r.world.set_kinematic_pose(k, &r.poses[part]);
        }
        let now: Vec<(BodyId, Force)> = r
            .forces
            .evaluate(t, dt as f64, &self.store)
            .into_iter()
            .map(|(_, b, f)| (BodyId(b as u32), force(&r.world, BodyId(b as u32), f)))
            .collect();
        for p in pass(r, t, dt as f64, &self.store) {
            let at = &self.parts[p.at];
            let mut data = serde_json::json!({
                "at": { "part_id": at.part_id, "name": at.name, "family": at.family, "n": at.n },
                "body": body_ref(&self.parts, r, p.body),
                "count": p.count,
                "sim_time": r.world.time(),
            });
            let kind = match p.stay {
                None => "dt.flow.in",
                Some(stay) => {
                    data["stay"] = stay.into();
                    "dt.flow.out"
                }
            };
            let event = Event::now(SOURCE, self.seq, kind, data);
            self.seq += 1;
            let parts = [r.bodies[p.body.0 as usize].0, p.at];
            run_rules(&r.spec.rules, &event, &parts, &self.parts, &self.hub, &mut writes);
            self.hub.publish(event);
        }
        sense(r, &mut writes);
        let mut set = Vec::new();
        let failures = r.stations.run(t, dt as f64, &self.store, &mut set);
        writes.extend(set.into_iter().map(|(path, v)| sample(path, v)));
        for f in failures {
            let mut data = serde_json::json!({
                "station": r.stations.id(f.station),
                "failures": r.stations.totals(f.station).failures,
                "sim_time": r.world.time(),
            });
            if f.down {
                data["repair"] = f.seconds.into();
            }
            let kind = if f.down { "dt.station.down" } else { "dt.station.up" };
            let event = Event::now(SOURCE, self.seq, kind, data);
            self.seq += 1;
            run_rules(&r.spec.rules, &event, &[], &self.parts, &self.hub, &mut writes);
            self.hub.publish(event);
        }
        for (b, v) in r.surfaces.evaluate(t, dt as f64, &self.store) {
            r.world.set_surface(BodyId(b as u32), v.into());
        }
        for s in r.slides.evaluate(t, dt as f64, &self.store) {
            r.world.drive(BodyId(s.body as u32), s.to, s.speed, s.force);
        }
        let t0 = Instant::now();
        let on = r.holds.evaluate(t, dt as f64, &self.store);
        let mut handled = grip(r, &on);
        r.world.apply_forces(&now);
        let events = r.world.step();
        if r.times.len() == TIMES {
            r.times.pop_front();
        }
        handled.extend(check_grips(r, &on, dt));
        let reshaped = crush(r, dt);
        r.times.push_back(t0.elapsed().as_secs_f32() * 1e3);
        for g in handled {
            let by = BodyId(r.holds.by(g.holder) as u32);
            let mut data = serde_json::json!({
                "by": body_ref(&self.parts, r, by),
                "body": body_ref(&self.parts, r, g.body),
                "limit": on[g.holder].limit,
                "sim_time": r.world.time(),
            });
            let kind = match g.end {
                None => "dt.hold.begin",
                Some((reason, force)) => {
                    data["reason"] = reason.into();
                    data["force"] = force.into();
                    "dt.hold.end"
                }
            };
            let event = Event::now(SOURCE, self.seq, kind, data);
            self.seq += 1;
            let parts = [by, g.body].map(|b| r.bodies[b.0 as usize].0);
            run_rules(&r.spec.rules, &event, &parts, &self.parts, &self.hub, &mut writes);
            self.hub.publish(event);
        }
        for k in reshaped {
            let y = &r.yielding[k];
            let part = r.bodies[y.body.0 as usize].0;
            let mesh = r.yields.mesh(y.entry, y.stage).unwrap_or(self.model.part_mesh(part));
            let data = serde_json::json!({
                "body": body_ref(&self.parts, r, y.body),
                "stage": y.stage,
                "mesh": self.model.meshes()[mesh].name,
                "force": y.over,
                "reason": if y.stage == 0 { "reset" } else { "yield" },
                "sim_time": r.world.time(),
            });
            writes.push(sample(part_path(SHAPE_SIGNAL, &self.parts[part]), y.stage as f64));
            let event = Event::now(SOURCE, self.seq, "dt.shape.change", data);
            self.seq += 1;
            run_rules(&r.spec.rules, &event, &[part], &self.parts, &self.hub, &mut writes);
            self.hub.publish(event);
        }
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
                        "force": c.force,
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
            run_rules(
                &r.spec.rules,
                &event,
                &[pa.0, pb.0],
                &self.parts,
                &self.hub,
                &mut writes,
            );
            self.hub.publish(event);
        }
        let loads = r.world.loads();
        for k in 0..r.limits.len() {
            let (id, limit, over) = r.limits[k];
            let force = loads.get(&id).copied().unwrap_or(0.0);
            let kind = match over {
                false if force > limit => "dt.force.over",
                true if force < limit * LIMIT_CLEAR => "dt.force.clear",
                _ => continue,
            };
            r.limits[k].2 = !over;
            let data = serde_json::json!({
                "body": body_ref(&self.parts, r, id),
                "force": force,
                "limit": limit,
                "sim_time": r.world.time(),
            });
            let event = Event::now(SOURCE, self.seq, kind, data);
            self.seq += 1;
            let part = r.bodies[id.0 as usize].0;
            run_rules(&r.spec.rules, &event, &[part], &self.parts, &self.hub, &mut writes);
            self.hub.publish(event);
        }
        for (b, was) in r.loads.iter_mut().enumerate() {
            let now = loads.get(&BodyId(b as u32)).copied().unwrap_or(0.0);
            if force_changed(now, *was) {
                *was = now;
                writes.push(sample(part_path(FORCE_SIGNAL, &self.parts[r.bodies[b].0]), now as f64));
            }
        }
        for (h, g) in r.grips.iter_mut().enumerate() {
            if force_changed(g.load, g.written) {
                g.written = g.load;
                writes.push(sample(r.holds.load(h).to_owned(), g.load as f64));
            }
        }
        for ((now, was), path) in r.line.counts.iter_mut().zip(r.line.flow.counts()) {
            if *now as f64 != *was {
                *was = *now as f64;
                writes.push(sample(path.to_owned(), *was));
            }
        }
        for (b, (c, w)) in r.counts.iter().zip(r.written.iter_mut()).enumerate() {
            if c != w {
                *w = *c;
                writes.push(sample(
                    part_path(CONTACTS_SIGNAL, &self.parts[r.bodies[b].0]),
                    *c as f64,
                ));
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
                force: c.force,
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

/// Whether a force signal at `was` is written again. Back to 0 always is: nothing carries the
/// body any more.
fn force_changed(now: f32, was: f32) -> bool {
    (now - was).abs() > FORCE_EPS.max(FORCE_REL * was.abs()) || (now == 0.0 && was != 0.0)
}

/// Puts a body back at rest in its own shape; a pool body goes out of the line.
fn restore(r: &mut Running, id: BodyId) {
    for y in r.yielding.iter_mut().filter(|y| y.body == id) {
        if y.stage > 0 {
            r.world.set_shape(id, y.shapes[0]);
        }
        (y.stage, y.load, y.over) = (0, 0.0, 0.0);
    }
    if r.line.inside.remove(&id).is_some() {
        r.line.leaving.retain(|(_, b), _| *b != id);
        r.world.take_out(id);
        r.line.waiting.push_back(id);
    } else {
        r.world.reset(id);
    }
}

/// Takes out what is in an exit's zone, then puts a body in at each gate that is due and has room.
fn pass(r: &mut Running, t: f64, dt: f64, store: &Store) -> Vec<Passed> {
    let mut out = Vec::new();
    let held: HashSet<BodyId> = r.world.held().map(|h| h.body).collect();
    for e in 0..r.line.flow.exits() {
        let at = r.line.flow.exit_part(e);
        let to_exit = r.poses[at].inverse();
        let zone = r.line.flow.exit_spec(e).zone;
        let (there, away): (Vec<BodyId>, Vec<BodyId>) = (r.line.inside.keys().copied()).partition(|b| {
            !held.contains(b) && zone.holds(to_exit.transform_point3(r.world.center_of_mass(*b)).to_array())
        });
        for body in away {
            r.line.leaving.remove(&(e, body));
        }
        let (now, after) = (r.world.time(), r.line.flow.exit_spec(e).after);
        for body in there {
            // Half a step of slack, so rounding does not cost one.
            if now - *r.line.leaving.entry((e, body)).or_insert(now) < after - 0.5 * dt {
                continue;
            }
            let stay = r.world.time() - r.line.inside[&body];
            restore(r, body);
            let count = r.line.flow.gates() + e;
            r.line.counts[count].0 += 1;
            out.push(Passed {
                body,
                at,
                count: r.line.counts[count].0,
                stay: Some(stay),
            });
        }
    }
    for g in r.line.flow.due(t, dt, store) {
        let at = r.line.flow.gate_part(g);
        let spec = r.line.flow.gate_spec(g);
        let pose = r.poses[at] * Affine3A::from_translation(spec.at.into());
        let pool = r.line.flow.pool(g);
        let Some(k) = (r.line.waiting.iter()).position(|b| pool.contains(&(b.0 as usize))) else {
            continue;
        };
        let body = r.line.waiting[k];
        if !r.world.room(body, &pose, spec.gap) {
            continue;
        }
        r.line.waiting.remove(k);
        r.world.put_in(body, &pose);
        r.line.inside.insert(body, r.world.time());
        r.line.flow.passed(g, t, dt);
        r.line.counts[g].0 += 1;
        out.push(Passed {
            body,
            at,
            count: r.line.counts[g].0,
            stay: None,
        });
    }
    out
}

/// Counts the bodies in each sensor's zone and writes the counts that changed.
fn sense(r: &mut Running, writes: &mut Vec<WriteSample>) {
    for k in 0..r.sensors.len() {
        let to_sensor = r.poses[r.sensors.part(k)].inverse();
        let sees = |&b: &usize| {
            let b = BodyId(b as u32);
            let at = to_sensor.transform_point3(r.world.center_of_mass(b));
            !r.world.is_out(b) && r.sensors.zone(k).holds(at.to_array())
        };
        let n = r.sensors.takes(k).iter().filter(|b| sees(b)).count();
        if r.sensed[k] != Some(n) {
            r.sensed[k] = Some(n);
            writes.push(sample(r.sensors.signal(k).to_owned(), n as f64));
        }
    }
}

/// A body a holder took or, with the reason and the force it carried, let go.
struct Handled {
    holder: usize,
    body: BodyId,
    end: Option<(&'static str, f32)>,
}

/// Lets go where a holder's signal went off, and takes the nearest free body in reach where it is on.
fn grip(r: &mut Running, now: &[HoldNow]) -> Vec<Handled> {
    let mut out = Vec::new();
    let held: HashSet<BodyId> = r.world.held().map(|h| h.body).collect();
    let mut taken = held.clone();
    for (holder, (g, now)) in r.grips.iter_mut().zip(now).enumerate() {
        match g.body {
            // A reset let go of it.
            Some(body) if !held.contains(&body) => {
                g.body = None;
                let end = Some(("reset", 0.0));
                out.push(Handled { holder, body, end });
            }
            Some(body) if !now.on => {
                r.world.release(body);
                g.body = None;
                let end = Some(("release", g.load));
                out.push(Handled { holder, body, end });
            }
            _ => {}
        }
        g.spent &= now.on;
        if !now.on || g.spent || g.body.is_some() {
            continue;
        }
        let by = BodyId(r.holds.by(holder) as u32);
        let near = (r.holds.takes(holder).iter())
            .map(|&b| BodyId(b as u32))
            .filter(|b| !taken.contains(b))
            .filter_map(|b| Some((r.world.distance(by, b, r.holds.reach(holder))?, b)))
            .min_by(|a, b| a.0.total_cmp(&b.0));
        if let Some((_, body)) = near
            && r.world.hold(by, body)
        {
            g.body = Some(body);
            g.load = 0.0;
            taken.insert(body);
            out.push(Handled {
                holder,
                body,
                end: None,
            });
        }
    }
    out
}

/// Updates each grip's load with the step of `dt` just taken and lets go of bodies over the limit.
fn check_grips(r: &mut Running, now: &[HoldNow], dt: f32) -> Vec<Handled> {
    let held: HashMap<BodyId, f32> = r.world.held().map(|h| (h.body, h.force)).collect();
    let mut out = Vec::new();
    for (holder, (g, now)) in r.grips.iter_mut().zip(now).enumerate() {
        let Some(body) = g.body else {
            g.load = 0.0;
            continue;
        };
        let force = held.get(&body).copied().unwrap_or(0.0);
        g.load = averaged(g.load, force, dt);
        if now.limit.is_some_and(|limit| g.load > limit) {
            r.world.release(body);
            g.body = None;
            g.spent = true;
            let end = Some(("over", g.load));
            g.load = 0.0;
            out.push(Handled { holder, body, end });
        }
    }
    out
}

/// Gives bodies squeezed past their next stage its shape, one stage a step, and returns the entries
/// of `Running::yielding` whose stage the hub does not show yet, after resets too.
fn crush(r: &mut Running, dt: f32) -> Vec<usize> {
    if r.yielding.is_empty() {
        return Vec::new();
    }
    let forces = r.world.squeeze(&r.squeezed);
    let mut out = Vec::new();
    for (k, y) in r.yielding.iter_mut().enumerate() {
        y.load = averaged(y.load, forces.get(&y.body).copied().unwrap_or(0.0), dt);
        let next = r.yields.next(y.entry, y.stage, y.load);
        if next != y.stage {
            r.world.set_shape(y.body, y.shapes[next]);
            (y.stage, y.over) = (next, y.load);
            // The new shape is not pressed until the ram reaches it.
            y.load = 0.0;
        }
        if y.stage != y.told {
            y.told = y.stage;
            out.push(k);
        }
    }
    out
}

/// A load that averaged `was`, after a step of `dt` with `now`.
fn averaged(was: f32, now: f32, dt: f32) -> f32 {
    was + (now - was) * (1.0 - (-dt / LOAD_AVERAGE_S).exp())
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

/// Fills `{part}` of a signal template.
fn part_path(template: &str, part: &Part) -> String {
    template.replace("{part}", &part.part_id.to_string())
}

/// An evaluated force in the solver's terms.
fn force(world: &RigidWorld, body: BodyId, f: ForceNow) -> Force {
    let at3 = |p: Option<[f32; 3]>| p.map(Vec3::from);
    match f {
        ForceNow::Push { force, frame, at } => Force::Push {
            force: force.into(),
            local: frame == Frame::Part,
            at: at3(at),
        },
        ForceNow::Spring {
            to,
            at,
            length,
            stiffness,
            damping,
        } => Force::Spring {
            to: match to {
                EndNow::Point(p) => Anchor::World(p.into()),
                EndNow::Body(b, at) => Anchor::Body(BodyId(b as u32), at3(at)),
            },
            at: at3(at),
            length,
            stiffness,
            damping,
        },
        ForceNow::Drag {
            flow,
            area,
            cd,
            density,
        } => Force::Drag {
            flow: flow.into(),
            factor: 0.5 * density * cd * area.unwrap_or_else(|| world.mean_area(body)),
        },
    }
}

/// Refuses springs too stiff for the step length: held constant over a step, they would add
/// energy each step instead of settling.
fn check_springs(world: &RigidWorld, forces: &Forces, part_id: impl Fn(usize) -> u64) -> Result<(), String> {
    let mut load: BTreeMap<usize, f32> = BTreeMap::new();
    for (e, ends, stiffness, damping) in forces.springs() {
        for (b, at) in ends {
            let sum = load.entry(b).or_default();
            *sum += world.spring_load(BodyId(b as u32), at.map(Vec3::from), stiffness, damping);
            if *sum > MAX_SPRING_LOAD {
                return Err(format!(
                    "physics force {:?}: the springs on part {} are {:.1} times too stiff for {:.0} Hz; lower stiffness or damping, or raise rate_hz",
                    forces.id(e),
                    part_id(b),
                    *sum / MAX_SPRING_LOAD,
                    1.0 / world.dt()
                ));
            }
        }
    }
    Ok(())
}

fn subject(parts: &[Part], i: usize) -> Subject<'_> {
    let p = &parts[i];
    Subject {
        instance: i,
        part_id: p.part_id,
        family: &p.family,
        n: p.n,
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

/// Adds what the `set` and `toggle` actions about `subject` write to the paths `allow` accepts;
/// `toggle` reads the value it has after the writes before it.
fn run_actions(
    actions: &[Action],
    subject: Option<&Subject>,
    hub: &Hub,
    writes: &mut Vec<WriteSample>,
    allow: impl Fn(&str) -> bool,
) {
    for a in actions {
        let (signal, value) = match a {
            Action::Set { signal, value } => (signal, Some(*value)),
            Action::Toggle(signal) => (signal, None),
            // Panels are the viewers'; rules with these are refused when the entry resolves.
            Action::Open(_) | Action::Close(_) | Action::View(_) | Action::Scene(_) | Action::Back(_) => continue,
        };
        let Some(path) = expand(signal, subject).filter(|p| allow(p)) else {
            continue;
        };
        let value = value.unwrap_or_else(|| {
            // Writes waiting in this batch come before what the hub holds.
            let waiting = writes.iter().rev().find(|w| w.path == path).map(|w| w.value);
            let on = waiting.or_else(|| hub.value(&path)).is_some_and(|v| v != 0.0);
            if on { 0.0 } else { 1.0 }
        });
        writes.push(sample(path, value));
    }
}

/// Runs the rules matching `event`: once per body of the event that a rule's `select` picks, with
/// that body as the template subject, or once about the first body when the rule has no
/// `select`. An event without bodies runs the rules with no `select` or with `"none"` once. Writes go
/// to `writes`.
fn run_rules(
    rules: &[Rule],
    event: &Event,
    bodies: &[usize],
    parts: &[Part],
    hub: &Hub,
    writes: &mut Vec<WriteSample>,
) {
    for rule in rules {
        // An event about no part, such as a station's.
        if bodies.is_empty() {
            if rule.matches(event, None) {
                run_actions(&rule.actions, None, hub, writes, |_| true);
            }
            continue;
        }
        let subjects: Vec<usize> = if rule.select.is_none() {
            if event.matches(&rule.on) {
                bodies.iter().copied().take(1).collect()
            } else {
                Vec::new()
            }
        } else {
            bodies
                .iter()
                .copied()
                .filter(|&i| rule.matches(event, Some((parts[i].part_id, parts[i].family.as_str()))))
                .collect()
        };
        for i in subjects {
            run_actions(&rule.actions, Some(&subject(parts, i)), hub, writes, |_| true);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use dt_api::physics::Impulse;
    use glam::Vec3A;

    fn setup() -> (Sim, Hub) {
        setup_with(false)
    }

    fn setup_with(cell: bool) -> (Sim, Hub) {
        load("physics.json", |p| p.cell = cell)
    }

    /// A 20 000-part factory with a document of `documents/`.
    fn load(document: &str, change: impl FnOnce(&mut dt_scenegen::FactoryParams)) -> (Sim, Hub) {
        load_with(document, change, |_| {})
    }

    fn load_with(
        document: &str,
        change: impl FnOnce(&mut dt_scenegen::FactoryParams),
        edit: impl FnOnce(&mut PhysicsSpec),
    ) -> (Sim, Hub) {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("documents")
            .join(document);
        let mut doc: Document = serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
        edit(doc.physics.as_mut().unwrap());
        let mut params = dt_scenegen::FactoryParams {
            parts: 20_000,
            ..Default::default()
        };
        change(&mut params);
        let scene = dt_scenegen::factory(&params);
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

    pub(super) fn level_arm(model: &Model, base: usize, dir: Vec3) -> [f64; 6] {
        arm(model, base, dir, [90.0; 5])
    }

    /// Joint angles in degrees that point robot `base` along the horizontal `dir` with its links
    /// at `tilts` from vertical. Each link turns about its own y axis, the same axis for the whole
    /// arm, so a link's tilt is the sum of the bends above it.
    fn arm(model: &Model, base: usize, dir: Vec3, tilts: [f64; 5]) -> [f64; 6] {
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
            j[k + 1] = tilts[k] - t - above;
            above = tilts[k] - t;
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
    fn a_new_document_clears_the_contacts_forces_and_poses_of_the_world_before() {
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
        let loaded: Vec<String> = (sim.parts.iter())
            .map(|p| part_path(FORCE_SIGNAL, p))
            .filter(|p| hub.value(p).is_some_and(|v| v > 0.0))
            .collect();
        assert!(loaded.len() > 168, "crates and pallets: {}", loaded.len());
        // The next world has the same bodies, or none.
        let with = sim.document.borrow().clone();
        let without = Document {
            physics: None,
            ..with.clone()
        };
        for d in [with, without] {
            hub.set_document(d).unwrap();
            assert_eq!(sim.tick(0.0), Some(true));
            for p in touched.iter().chain(&loaded) {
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
                run_rules(rules, &event, &[0, 1], &sim.parts, &hub, &mut writes);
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

    /// The top crate of the first storage bay of line 0, its part id and mass.
    fn top_crate(sim: &Sim) -> (usize, u64, f64) {
        let r = sim.running.as_ref().unwrap();
        let z = |i: usize| sim.model.rest()[i].translation.z;
        let top = r
            .bodies
            .iter()
            .filter(|b| b.1 == BodyKind::Dynamic && sim.parts[b.0].name.starts_with("Line 0 storage "))
            .map(|b| b.0)
            .max_by(|&a, &b| z(a).total_cmp(&z(b)))
            .unwrap();
        (top, sim.parts[top].part_id, r.world.mass(r.body_of[&top]) as f64)
    }

    fn press(hub: &Hub, panel: &str, node: &[usize], part_id: u64) {
        let data = serde_json::json!({ "panel": panel, "node": node, "part_id": part_id });
        hub.publish(Event::now("viewer", 0, "dt.ui.button", data));
    }

    #[test]
    fn a_crate_reads_its_weight_and_a_button_push_slides_it_only_past_friction() {
        let (mut sim, hub) = setup();
        run(&mut sim, 4.0);
        let (top, id, mass) = top_crate(&sim);
        // Every crate rests alone on its pallet: each reads its own weight.
        {
            let r = sim.running.as_ref().unwrap();
            for b in r.bodies.iter().filter(|b| b.1 == BodyKind::Dynamic) {
                let part = sim.parts[b.0].part_id;
                let weight = r.world.mass(r.body_of[&b.0]) as f64 * 9.81;
                let reads = hub.value(&format!("physics/{part}/force")).unwrap();
                assert!(
                    (reads / weight - 1.0).abs() < 0.02,
                    "part {part}: {reads} N, weighs {weight} N"
                );
            }
        }
        // Friction 0.5 of the crate and 0.6 of the pallet average to 0.55.
        let limit = 0.55 * 9.81 * mass;
        let at = |hub: &Hub| hub.value(&format!("physics/{id}/y"));
        let rest = sim.model.rest()[top].translation.y as f64;
        let set = |value: f64| hub.write(&[sample(format!("force/{id}/push"), value)]);
        set(0.9 * limit);
        run(&mut sim, 2.0);
        assert!(
            (at(&hub).unwrap_or(rest) - rest).abs() < 0.005,
            "held at {:?}",
            at(&hub)
        );
        let r = sim.running.as_ref().unwrap();
        assert!(r.world.is_sleeping(r.body_of[&top]));
        // Past the limit the rest of the force accelerates it.
        set(1.5 * limit);
        run(&mut sim, 0.25);
        let r = sim.running.as_ref().unwrap();
        let v = -r.world.velocity(r.body_of[&top]).y as f64;
        let exact = 0.5 * limit / mass * 0.25;
        assert!((v / exact - 1.0).abs() < 0.1, "slides at {v}, expected {exact} m/s");

        // The panel's buttons set the same signal from a viewer.
        press(&hub, "crate", &[2, 0], id);
        run(&mut sim, 0.1);
        assert_eq!(hub.value(&format!("force/{id}/push")), Some(0.0));
        press(&hub, "crate", &[2, 3], id);
        run(&mut sim, 0.1);
        assert_eq!(hub.value(&format!("force/{id}/push")), Some(400.0));
        // Presses that name no button or no part change nothing.
        press(&hub, "crate", &[0], id);
        press(&hub, "crate", &[2, 0], u64::MAX);
        press(&hub, "nowhere", &[2, 0], id);
        run(&mut sim, 0.1);
        assert_eq!(hub.value(&format!("force/{id}/push")), Some(400.0));
    }

    /// Tilts that put a robot's gripper level, its tip `r` meters out and `h` above its first
    /// joint: links 2 and 3 in line, the elbow up.
    fn reach(r: f64, h: f64) -> [f64; 5] {
        let (a, b) = (0.8, 0.9 + 0.7);
        // The last two links and the gripper plates.
        let r = r - (0.3 + 0.15 + 0.12);
        let d = r.hypot(h);
        assert!(d < a + b && d > b - a, "{r} {h} is out of reach");
        let first = r.atan2(h) - ((a * a + d * d - b * b) / (2.0 * a * d)).acos();
        let second = (r - a * first.sin()).atan2(h - a * first.cos());
        [first, second, second, 90f64.to_radians(), 90f64.to_radians()].map(f64::to_degrees)
    }

    #[test]
    fn a_belt_brings_crates_and_a_gripper_moves_one_and_drops_one_over_its_limit() {
        let (mut sim, hub) = setup_with(true);
        let mut rx = hub.subscribe_events();
        let model = hub.model().unwrap();
        let cell: Vec<usize> = (0..sim.parts.len())
            .filter(|&i| sim.parts[i].name.starts_with("Line 0 handling cell"))
            .collect();
        let [small, large, pallet] = cell[..] else {
            panic!("{cell:?}")
        };
        let base = (0..sim.parts.len())
            .find(|&i| sim.parts[i].family == "robotbase")
            .unwrap();
        let n = sim.parts[base].n;
        let link = (0..sim.parts.len()).find(|&i| model.mount(i) == Some(base) && model.family(i) == "robot");
        let shoulder = model.rest()[link.unwrap()].translation;
        let id = |i: usize| sim.parts[i].part_id;
        let (small_id, large_id) = (id(small), id(large));
        let write = |path: &str, v: f64| hub.write(&[sample(path.into(), v)]);
        let pose = |i: usize, k: &str| hub.value(&format!("physics/{}/{k}", model.part_id(i)));
        let grip = |what: &str| format!("gripper/{n}/{what}");
        let joints = |j: [f64; 6]| {
            let w: Vec<WriteSample> = j
                .iter()
                .enumerate()
                .map(|(k, &v)| sample(format!("robot/{n}/j{k}"), v))
                .collect();
            hub.write(&w);
        };
        // The gripper's tip along `dir`, `r` from the robot's axis at world height `z`.
        let to = |dir: Vec3, r: f64, z: f64| arm(&model, base, dir, reach(r, z - shoulder.z as f64));
        // Eased from one arm pose to the next, without a jump in speed.
        let travel = |sim: &mut Sim, a: [f64; 6], mut b: [f64; 6], seconds: f64| {
            b[0] = a[0] + (b[0] - a[0] + 180.0).rem_euclid(360.0) - 180.0;
            let steps = (seconds * 60.0) as usize;
            for i in 1..=steps {
                let s = i as f64 / steps as f64;
                let s = s * s * s * (10.0 - 15.0 * s + 6.0 * s * s);
                // Two writes in 20 come late, as from a controller with its own clock.
                if i % 20 >= 2 || i == steps {
                    joints(std::array::from_fn(|k| a[k] + (b[k] - a[k]) * s));
                }
                run(sim, 1.0 / 60.0);
            }
            // The document smooths joint signals over 0.1 s.
            run(sim, 0.7);
            b
        };
        let (belt, side) = (Vec3::Y, Vec3::NEG_X);
        let top = model.rest()[small].translation.z as f64;
        let wait = to(belt, 1.5, top + 0.2);
        joints(wait);
        run(&mut sim, 3.0);

        // The belt carries both; it stops when the small one is in front of the robot.
        write("belt/speed", 0.5);
        let bring = |sim: &mut Sim, i: usize| {
            for _ in 0..60 * 20 {
                run(sim, 1.0 / 60.0);
                if pose(i, "x").is_some_and(|x| x >= shoulder.x as f64) {
                    write("belt/speed", 0.0);
                    run(sim, 1.5);
                    return;
                }
            }
            panic!("the belt did not bring part {i}: x {:?}", pose(i, "x"));
        };
        let from = pose(small, "x").unwrap_or(model.rest()[small].translation.x as f64);
        write("belt/speed", 0.5);
        run(&mut sim, 1.0);
        let a = pose(small, "x").unwrap();
        run(&mut sim, 2.0);
        assert!((pose(small, "x").unwrap() - a - 1.0).abs() < 0.02, "2 s at 0.5 m/s");
        assert!(a > from);
        bring(&mut sim, small);
        events(&mut rx);

        // The small crate, 0.2 m from its middle to its side, goes to the pallet.
        let out = (model.rest()[small].translation.y - shoulder.y) as f64;
        let at = to(belt, out - 0.204 - 0.01, top + 0.2);
        let mut arm_at = travel(&mut sim, wait, at, 1.0);
        write(&grip("limit"), 300.0);
        write(&grip("on"), 1.0);
        run(&mut sim, 0.5);
        let r = sim.running.as_ref().unwrap();
        let weight = r.world.mass(r.body_of[&small]) as f64 * 9.81;
        arm_at = travel(&mut sim, arm_at, to(belt, out - 0.214, top + 0.5), 1.5);
        let load = hub.value(&grip("load")).unwrap();
        assert!((load / weight - 1.0).abs() < 0.03, "{load} N of {weight} N");
        assert!(pose(small, "z").unwrap() > top + 0.28);
        // Over the conveyor's rail first, then down.
        arm_at = travel(&mut sim, arm_at, to(side, out - 0.214, top + 0.5), 3.0);
        let low = model.rest()[pallet].translation.z as f64 + 0.122 + 0.2;
        arm_at = travel(&mut sim, arm_at, to(side, out - 0.214, low + 0.005), 2.5);
        write(&grip("on"), 0.0);
        run(&mut sim, 1.0);
        assert_eq!(hub.value(&grip("load")), Some(0.0));
        let on_pallet = |sim: &Sim| {
            let r = sim.running.as_ref().unwrap();
            let pair = (r.body_of[&small], r.body_of[&pallet]);
            let hit = r
                .world
                .touching()
                .find(|(c, _)| (c.a, c.b) == pair || (c.b, c.a) == pair);
            hit.map_or(0.0, |(c, _)| c.force as f64)
        };
        assert!((on_pallet(&sim) / weight - 1.0).abs() < 0.05, "{} N", on_pallet(&sim));
        let holds = |rx: &mut _| -> Vec<(String, u64, String)> {
            events(rx)
                .into_iter()
                .filter(|e| e.kind.starts_with("dt.hold."))
                .map(|e| {
                    let reason = e.data["reason"].as_str().unwrap_or("").to_owned();
                    (e.kind.clone(), e.data["body"]["part_id"].as_u64().unwrap(), reason)
                })
                .collect()
        };
        let begin = |id| ("dt.hold.begin".to_owned(), id, String::new());
        let end = |id, why: &str| ("dt.hold.end".to_owned(), id, why.to_owned());
        assert_eq!(holds(&mut rx), [begin(small_id), end(small_id, "release")]);
        arm_at = travel(&mut sim, arm_at, to(side, 1.5, 0.9), 1.0);
        arm_at = travel(&mut sim, arm_at, wait, 2.0);

        // The large crate weighs more than the limit: it stays on the belt.
        write("belt/speed", 0.5);
        bring(&mut sim, large);
        let at = to(belt, out - 0.306 - 0.01, top + 0.3);
        arm_at = travel(&mut sim, arm_at, at, 1.0);
        write(&grip("on"), 1.0);
        run(&mut sim, 0.5);
        let up = to(belt, out - 0.316, top + 0.6);
        travel(&mut sim, arm_at, up, 1.5);
        assert_eq!(holds(&mut rx), [begin(large_id), end(large_id, "over")]);
        assert!((pose(large, "z").unwrap() - top).abs() < 0.02);
        // With a higher limit it goes up, and falls once the limit drops under its weight.
        arm_at = travel(&mut sim, up, at, 1.5);
        write(&grip("on"), 0.0);
        write(&grip("limit"), 800.0);
        run(&mut sim, 0.2);
        write(&grip("on"), 1.0);
        run(&mut sim, 0.2);
        arm_at = travel(&mut sim, arm_at, up, 1.5);
        assert!(pose(large, "z").unwrap() > top + 0.28);
        travel(&mut sim, arm_at, to(Vec3::new(-1.0, 1.0, 0.0), 1.9, top + 0.6), 1.5);
        write(&grip("limit"), 400.0);
        run(&mut sim, 3.0);
        assert_eq!(holds(&mut rx), [begin(large_id), end(large_id, "over")]);
        assert_eq!(hub.value(&grip("load")), Some(0.0));
        assert!(pose(large, "z").unwrap() < top - 0.3, "it fell: {:?}", pose(large, "z"));
    }

    #[test]
    fn a_press_leaves_a_crate_whole_under_its_limit_and_flattens_it_in_stages_over_it() {
        let (mut sim, hub) = setup_with(true);
        let model = hub.model().unwrap();
        let find = |name: &str, family: &str| {
            let mut i = (0..sim.parts.len()).filter(|&i| sim.parts[i].name.starts_with(name));
            i.find(|&i| sim.parts[i].family == family).unwrap()
        };
        let (small, ram) = (find("Line 0 handling cell", "crate"), find("Line 0 press", "ram"));
        let (small_id, ram_id) = (model.part_id(small), model.part_id(ram));
        let write = |path: &str, v: f64| hub.write(&[sample(path.into(), v)]);
        let read = |part: u64, k: &str| hub.value(&format!("physics/{part}/{k}"));
        let rest = |i: usize| model.rest()[i].translation;
        // Every crate of the scene can yield; nothing has.
        run(&mut sim, 2.0);
        assert_eq!(read(small_id, "shape"), None);
        assert_eq!(sim.running.as_ref().unwrap().problems, [""; 0]);

        // Under the ram.
        write("belt/speed", 0.5);
        let under = |sim: &mut Sim| {
            for _ in 0..60 * 20 {
                run(sim, 1.0 / 60.0);
                if read(small_id, "x").is_some_and(|x| x >= rest(ram).x as f64) {
                    write("belt/speed", 0.0);
                    run(sim, 1.0);
                    return;
                }
            }
            panic!("the belt did not bring the crate: x {:?}", read(small_id, "x"));
        };
        under(&mut sim);
        let r = sim.running.as_ref().unwrap();
        let mass = r.world.mass(r.body_of[&small]);
        let belt = read(small_id, "z").unwrap();
        let mut rx = hub.subscribe_events();
        let mut press = |sim: &mut Sim, force: f64, to: f64| {
            hub.write(&[sample("press/0/force".into(), force), sample("press/0/to".into(), to)]);
            run(sim, 5.0);
            let seen: Vec<(u64, u64, String, String)> = events(&mut rx)
                .into_iter()
                .filter(|e| e.kind == "dt.shape.change")
                .map(|e| {
                    let text = |k: &str| e.data[k].as_str().unwrap().to_owned();
                    let part = e.data["body"]["part_id"].as_u64().unwrap();
                    (part, e.data["stage"].as_u64().unwrap(), text("mesh"), text("reason"))
                })
                .collect();
            // Gap between the belt and the ram, and the force on the ram.
            let gap = read(ram_id, "z").unwrap_or(rest(ram).z as f64) - belt;
            (gap, read(ram_id, "force").unwrap(), seen)
        };
        let change = |stage, mesh: &str, why: &str| (small_id, stage, mesh.to_owned(), why.to_owned());
        let near = |a: f64, b: f64, by: f64| assert!((a - b).abs() < by, "{a}, not {b}");

        let (gap, force, seen) = press(&mut sim, 800.0, -0.7);
        near(gap, 0.4, 0.01);
        near(force, 800.0, 25.0);
        assert_eq!(seen, []);
        let (gap, force, seen) = press(&mut sim, 3000.0, -0.7);
        near(gap, 0.3, 0.012);
        near(force, 3000.0, 90.0);
        assert_eq!(seen, [change(1, "crate_400_p300", "yield")]);
        assert_eq!(read(small_id, "shape"), Some(1.0));
        // The solver's contacts give: 8 kN pushes the ram 2 cm further than the shape's height.
        let (gap, force, seen) = press(&mut sim, 8000.0, -0.7);
        near(gap, 0.2, 0.025);
        near(force, 8000.0, 240.0);
        assert_eq!(seen, [change(2, "crate_400_p200", "yield")]);
        let (gap, force, seen) = press(&mut sim, 8000.0, 0.0);
        near(gap, (rest(ram).z as f64) - belt, 0.002);
        assert_eq!((force, seen), (0.0, vec![]));
        let r = sim.running.as_ref().unwrap();
        let body = r.body_of[&small];
        assert!((r.world.mass(body) / mass - 1.0).abs() < 1e-4);
        near(read(small_id, "z").unwrap(), belt, 0.005);
        // It still rides the belt.
        let x = read(small_id, "x").unwrap();
        write("belt/speed", 0.5);
        run(&mut sim, 2.0);
        near(read(small_id, "x").unwrap() - x, 1.0, 0.05);
        write("belt/speed", 0.0);

        // A reset gives the shape back, and so does a new document.
        let reset = Command::Reset(Reset {
            part_ids: Some(vec![small_id]),
        });
        assert_eq!(sim.command(reset), Ok(()));
        let (_, _, seen) = press(&mut sim, 8000.0, 0.0);
        assert_eq!(seen, [change(0, "crate_400", "reset")]);
        assert_eq!(read(small_id, "shape"), Some(0.0));
        near(read(small_id, "x").unwrap(), rest(small).x as f64, 0.01);
        write("belt/speed", 0.5);
        under(&mut sim);
        let (gap, _, _) = press(&mut sim, 3000.0, -0.7);
        near(gap, 0.3, 0.012);
        let doc = hub.subscribe_document().borrow().clone();
        hub.set_document(doc).unwrap();
        run(&mut sim, 0.2);
        assert_eq!(read(small_id, "shape"), Some(0.0));
    }

    #[test]
    fn toggles_in_one_batch_build_on_each_other() {
        let hub = Hub::new(Document::default());
        let set = |value| Action::Set {
            signal: "a".into(),
            value,
        };
        let toggle = || Action::Toggle("a".into());
        let last = |actions: &[Action]| {
            let mut writes = Vec::new();
            run_actions(actions, None, &hub, &mut writes, |_| true);
            writes.last().unwrap().value
        };
        assert_eq!(last(&[toggle()]), 1.0);
        assert_eq!(last(&[toggle(), toggle()]), 0.0);
        assert_eq!(last(&[set(1.0), toggle()]), 0.0);
        hub.write(&[sample("a".into(), 1.0)]);
        assert_eq!(last(&[toggle()]), 0.0);
        assert_eq!(last(&[set(0.0), toggle()]), 1.0);
    }

    #[test]
    fn a_hard_landing_goes_over_the_force_limit_once_and_clears() {
        let (mut sim, hub) = setup();
        run(&mut sim, 4.0);
        let (_, id, mass) = top_crate(&sim);
        let mut rx = hub.subscribe_events();
        let push = Impulse {
            part_id: id,
            impulse: [0.0, -2.0 * mass as f32, 0.0],
            point: None,
        };
        assert_eq!(hub.value(&format!("safety/crate/{id}/overload")), None);
        assert_eq!(sim.command(Command::Impulse(push)), Ok(()));
        run(&mut sim, 5.0);
        let all = events(&mut rx);
        let of = |kind: &str| all.iter().filter(|e| e.kind == kind).collect::<Vec<_>>();
        let (over, clear) = (of("dt.force.over"), of("dt.force.clear"));
        assert!(!over.is_empty() && over.len() == clear.len(), "{over:?} {clear:?}");
        for e in &over {
            assert_eq!(e.data["body"]["part_id"], id);
            assert_eq!(e.data["limit"], 2000.0);
            assert!(e.data["force"].as_f64().unwrap() > 2000.0, "{}", e.data);
        }
        assert_eq!(hub.value(&format!("safety/crate/{id}/overload")), Some(1.0));
        let reads = hub.value(&format!("physics/{id}/force")).unwrap();
        assert!((reads / (mass * 9.81) - 1.0).abs() < 0.02, "at rest it reads {reads} N");
    }

    #[test]
    fn a_hoisted_crate_hangs_in_the_wind_and_a_spring_too_stiff_is_refused() {
        let (mut sim, hub) = setup();
        let (top, id, mass) = top_crate(&sim);
        let rest = sim.model.rest()[top].translation;
        let with = |stiffness: f64| {
            let mut d = serde_json::to_value(hub.subscribe_document().borrow().clone()).unwrap();
            let forces = serde_json::json!([
                {"id": "hoist", "select": {"parts": [id]}, "spring": {
                    "to": {"point": [rest.x, rest.y, {"signal": "hook/z"}]},
                    "length": 1.0, "stiffness": stiffness, "damping": 100.0}},
                {"id": "wind", "select": {"parts": [id]}, "drag": {
                    "flow": [{"signal": "wind/x"}, 0, 0], "area": 0.25}},
            ]);
            d["physics"]["forces"] = forces;
            hub.set_document(serde_json::from_value(d).unwrap()).unwrap();
        };
        with(800.0);
        run(&mut sim, 2.0);
        // Without a hook height the spring is off and the crate rests.
        assert!(hub.value(&format!("physics/{id}/force")).unwrap() > 100.0);
        let hook = rest.z as f64 + 1.0 + mass * 9.81 / 800.0 + 0.3;
        hub.write(&[sample("hook/z".into(), hook), sample("wind/x".into(), 20.0)]);
        run(&mut sim, 40.0);
        assert_eq!(hub.value(&format!("physics/{id}/force")), Some(0.0), "it hangs free");
        // The spring lines up with weight and wind; its stretch carries both.
        let (w, d) = (mass * 9.81, 0.5 * 1.2 * 1.05 * 0.25 * 400.0);
        let pull = f64::hypot(w, d);
        let long = 1.0 + pull / 800.0;
        let at = |f: &str| hub.value(&format!("physics/{id}/{f}")).unwrap();
        // The pull acts at the center of mass, which is off the part's origin.
        let r = sim.running.as_ref().unwrap();
        let com = r.world.center_of_mass(r.body_of[&top]);
        assert!(
            (com.x as f64 - (rest.x as f64 + long * d / pull)).abs() < 0.01,
            "x {com}, {}",
            at("x")
        );
        assert!(
            (com.z as f64 - (hook - long * w / pull)).abs() < 0.01,
            "z {com}, {}",
            at("z")
        );

        // A new world without gravity carries nothing: the readings of the old one go to 0.
        let mut d = hub.subscribe_document().borrow().clone();
        let (_, other) = (0..sim.parts.len())
            .filter(|&i| sim.parts[i].family == "crate" && i != top)
            .map(|i| (i, sim.parts[i].part_id))
            .next()
            .unwrap();
        assert!(hub.value(&format!("physics/{other}/force")).unwrap() > 100.0);
        let p = d.physics.as_mut().unwrap();
        p.gravity = [0.0; 3];
        p.forces.clear();
        hub.set_document(d).unwrap();
        run(&mut sim, 1.0);
        assert_eq!(hub.value(&format!("physics/{other}/force")), Some(0.0));

        with(1e6);
        assert_eq!(sim.tick(0.0), Some(true));
        assert!(sim.running.is_none());
        assert!(
            sim.off[0].contains("hoist") && sim.off[0].contains("too stiff"),
            "{:?}",
            sim.off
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

    /// (seconds, "in" or "out", part, count, stay) of the crates that went through the hoods.
    type Trips = Vec<(f64, String, u64, u64, Option<f64>)>;

    /// Runs `seconds` and collects the flow events. The rollers' contact events would overrun a
    /// reader that waits longer.
    fn trips(sim: &mut Sim, rx: &mut tokio::sync::broadcast::Receiver<Event>, seconds: usize) -> Trips {
        let mut out = Trips::new();
        for _ in 0..seconds * 4 {
            run(sim, 0.25);
            for e in events(rx) {
                let Some(way) = e.kind.strip_prefix("dt.flow.") else {
                    continue;
                };
                let d = &e.data;
                assert_eq!(d["at"]["family"], format!("{way}feed"));
                out.push((
                    d["sim_time"].as_f64().unwrap(),
                    way.to_owned(),
                    d["body"]["part_id"].as_u64().unwrap(),
                    d["count"].as_u64().unwrap(),
                    d["stay"].as_f64(),
                ));
            }
        }
        out
    }

    #[test]
    fn crates_enter_the_line_at_their_interval_leave_at_its_end_and_enter_again() {
        let line = || {
            // Without its stations nothing stops a crate on its way.
            let (sim, hub) = load_with(
                "line.json",
                |p| p.stock = 6,
                |s| {
                    s.stations.clear();
                    for b in &mut s.bodies {
                        if let Some(v) = &mut b.surface {
                            v[0] = serde_json::from_value(serde_json::json!({"signal": "belt/speed"})).unwrap();
                        }
                    }
                },
            );
            hub.write(&[sample("belt/speed".into(), 0.4), sample("infeed/every".into(), 10.0)]);
            let rx = hub.subscribe_events();
            (sim, hub, rx)
        };
        let (mut sim, hub, mut rx) = line();
        let model = hub.model().unwrap();
        let of = |sim: &Sim, family: &str| -> Vec<usize> {
            (0..sim.parts.len())
                .filter(|&i| sim.parts[i].family == family && sim.parts[i].name.starts_with("Line 0 "))
                .collect()
        };
        let stock: Vec<usize> = (of(&sim, "crate").into_iter())
            .filter(|&i| sim.parts[i].name.contains("stock"))
            .collect();
        let (infeed, outfeed) = (of(&sim, "infeed")[0], of(&sim, "outfeed")[0]);
        let count = |part: usize| hub.value(&format!("physics/{}/count", model.part_id(part)));
        assert_eq!(sim.running.as_ref().unwrap().problems, [""; 0]);
        assert_eq!(hub.value("infeed/on"), Some(1.0), "a default nobody had set");
        assert_eq!(hub.value("belt/speed"), Some(0.4), "a value that was set stays");

        // One every 10 s until the stock is empty.
        let mut seen = trips(&mut sim, &mut rx, 70);
        let times: Vec<f64> = seen.iter().map(|t| t.0).collect();
        assert_eq!(times.len(), 6, "{seen:?}");
        for (k, t) in times.iter().enumerate() {
            assert!((t - 10.0 * k as f64).abs() < 0.03, "{times:?}");
        }
        assert_eq!((count(infeed), count(outfeed)), (Some(6.0), Some(0.0)));
        let x = |i: usize| hub.value(&format!("physics/{}/x", model.part_id(i))).unwrap();
        for w in stock.windows(2) {
            assert!((x(w[0]) - x(w[1]) - 4.0).abs() < 0.05, "{} and {}", x(w[0]), x(w[1]));
        }

        // Each leaves in the outfeed after its way there, and goes in again.
        seen.extend(trips(&mut sim, &mut rx, 90));
        let out: Vec<_> = seen.iter().filter(|t| t.1 == "out").collect();
        let way = (model.rest()[outfeed].translation - model.rest()[infeed].translation).x as f64;
        assert!(out.len() >= 6, "{seen:?}");
        for t in &out {
            let stay = t.4.unwrap();
            assert!((stay * 0.4 / way - 1.0).abs() < 0.01, "{stay} s for {way} m at 0.4 m/s");
        }
        for way in ["in", "out"] {
            let counts: Vec<u64> = seen.iter().filter(|t| t.1 == way).map(|t| t.3).collect();
            assert_eq!(counts, (1..=counts.len() as u64).collect::<Vec<_>>());
        }
        let first = model.part_id(stock[0]);
        assert_eq!(seen.iter().filter(|t| t.1 == "in" && t.2 == first).count(), 2);
        let inside = sim.running.as_ref().unwrap().line.inside.len() as f64;
        assert_eq!(count(infeed).unwrap() - count(outfeed).unwrap(), inside);

        // The same document and signals give the same run.
        let (mut sim2, _hub2, mut rx2) = line();
        assert_eq!(trips(&mut sim2, &mut rx2, 160), seen);

        // A closed gate lets nothing in; a reset empties the line and its counts.
        hub.write(&[sample("infeed/on".into(), 0.0)]);
        sim.command(Command::Reset(Reset { part_ids: None })).unwrap();
        assert_eq!(trips(&mut sim, &mut rx, 7), []);
        assert_eq!((count(infeed), count(outfeed)), (Some(0.0), Some(0.0)));
        for &i in &stock {
            assert!((x(i) - model.rest()[i].translation.x as f64).abs() < 1e-3);
        }
        let push = Command::Impulse(Impulse {
            part_id: first,
            impulse: [0.0, 10.0, 0.0],
            point: None,
        });
        assert_eq!(sim.command(push), Err(CommandError::Out(first)));
        hub.write(&[sample("infeed/on".into(), 1.0)]);
        assert_eq!(trips(&mut sim, &mut rx, 1).len(), 1);
    }

    #[test]
    fn stations_run_the_line_break_down_and_repeat() {
        const SECONDS: usize = 150;
        let line = || {
            let alarm = serde_json::json!({ "on": "dt.station.down", "select": "none",
                "do": [{ "set": { "signal": "alarm", "value": 1 } }] });
            let (sim, hub) = load_with(
                "line.json",
                |p| p.stock = 10,
                |s| s.rules.push(serde_json::from_value(alarm).unwrap()),
            );
            hub.write(&[
                sample("robot/2/on".into(), 1.0),
                sample("press/0/mtbf".into(), 30.0),
                sample("press/0/repair".into(), 5.0),
            ]);
            let rx = hub.subscribe_events();
            (sim, hub, rx)
        };
        let watch = |sim: &mut Sim, rx: &mut tokio::sync::broadcast::Receiver<Event>| {
            let mut out = Vec::new();
            for _ in 0..SECONDS * 4 {
                run(sim, 0.25);
                // Belts hand crates over one by one, so none pushes another.
                let r = sim.running.as_ref().unwrap();
                let crates = |b: &BodyId| r.line.inside.contains_key(b);
                let pushed = r.world.touching().any(|(c, _)| crates(&c.a) && crates(&c.b));
                assert!(!pushed, "two crates touch at {} s", r.world.time());
                out.extend(events(rx).into_iter().filter(|e| {
                    ["dt.flow.", "dt.station.", "dt.shape."]
                        .iter()
                        .any(|k| e.kind.starts_with(k))
                }));
            }
            out.into_iter().map(|e| (e.kind, e.data)).collect::<Vec<_>>()
        };
        let (mut sim, hub, mut rx) = line();
        let seen = watch(&mut sim, &mut rx);
        let r = sim.running.as_ref().unwrap();
        assert_eq!(r.problems, [""; 0]);
        let total = |id: &str| {
            let k = (0..r.stations.len()).find(|&k| r.stations.id(k) == id).unwrap();
            r.stations.totals(k)
        };
        for k in 0..r.stations.len() {
            let t = r.stations.totals(k);
            assert!((t.seconds.iter().sum::<f64>() - SECONDS as f64).abs() < 0.1, "{t:?}");
        }

        // Every crate that left was pressed once, and a robot put it in its bin.
        let of = |kind: &str| -> Vec<&serde_json::Value> {
            seen.iter().filter(|(k, _)| k == kind).map(|(_, d)| d).collect()
        };
        let (out, pressed) = (of("dt.flow.out"), of("dt.shape.change"));
        let robots = ["robot-1", "robot-2"].map(|id| total(id).cycles);
        assert!(
            out.len() >= 8 && robots.iter().all(|&n| n >= 3),
            "{} out, {robots:?} moved",
            out.len()
        );
        assert!(out.iter().all(|d| d["at"]["family"] == "pallet"));
        assert!(pressed.len() as u64 >= total("press").cycles && pressed.len() >= out.len());
        // None slipped through the press while it was down.
        let mut flat = HashSet::new();
        for (kind, d) in &seen {
            let id = d["body"]["part_id"].as_u64();
            match kind.as_str() {
                "dt.shape.change" if d["reason"] == "yield" => _ = flat.insert(id),
                "dt.flow.out" => assert!(flat.remove(&id), "a crate left unpressed: {d}"),
                _ => {}
            }
        }
        assert!(out.len() as u64 <= robots.iter().sum());

        // The press breaks down, stands for its repair and goes on.
        let press = total("press");
        let failures: Vec<_> = (seen.iter())
            .filter(|(k, d)| k.starts_with("dt.station.") && d["station"] == "press")
            .collect();
        assert!(press.failures >= 1 && press.seconds[3] > 1.0, "{press:?}");
        for w in failures.as_chunks::<2>().0 {
            assert_eq!((w[0].0.as_str(), w[1].0.as_str()), ("dt.station.down", "dt.station.up"));
            let [down, up, repair] =
                [&w[0].1["sim_time"], &w[1].1["sim_time"], &w[0].1["repair"]].map(|v| v.as_f64().unwrap());
            assert!((up - down - repair).abs() < 0.04, "{failures:?}");
        }
        assert_eq!(hub.value("alarm"), Some(1.0), "rules run on breakdowns");

        // The same document and signals give the same run.
        let (mut sim2, _hub2, mut rx2) = line();
        assert_eq!(watch(&mut sim2, &mut rx2), seen);

        // The conveyor's button acts on belts that run, and a reset starts every station over.
        hub.write(&[sample("belt/speed".into(), 0.0)]);
        run(&mut sim, 0.1);
        for belt in ["feed", "buffer", "press", "store-1", "robot-1", "store-2", "robot-2"] {
            assert_eq!(hub.value(&format!("belt/{belt}")), Some(0.0), "{belt}");
        }
        sim.command(Command::Reset(Reset { part_ids: None })).unwrap();
        run(&mut sim, 0.1);
        assert_eq!(hub.value("station/press/cycles"), Some(0.0));
        let home = sim.running.as_ref().unwrap().spec.defaults["robot/1/j1"];
        assert_eq!(hub.value("robot/1/j1"), Some(home));
        assert_eq!(hub.value("robot/1/away"), Some(0.0));

        // A document without physics puts the line back too.
        run(&mut sim, 60.0);
        let r = sim.running.as_ref().unwrap();
        let counts: Vec<String> = (0..r.sensors.len())
            .map(|k| r.sensors.signal(k).to_owned())
            .chain(r.line.flow.counts().map(|p| p.to_string()))
            .chain(["station/press/cycles".to_owned()])
            .collect();
        assert!(
            counts.iter().any(|p| hub.value(p).is_some_and(|v| v > 0.0)),
            "{counts:?}"
        );
        let without = Document {
            physics: None,
            ..sim.document.borrow().clone()
        };
        hub.set_document(without).unwrap();
        run(&mut sim, 0.1);
        for p in &counts {
            assert_eq!(hub.value(p), Some(0.0), "{p}");
        }
        assert_eq!(hub.value("robot/1/j1"), Some(home));
    }
}
