//! Rigid bodies and contact reports (record D35) on rapier3d, on the CPU.
//!
//! Bodies are static, kinematic (posed each step by the caller, e.g. from document motions) or
//! dynamic (gravity, contacts, impulses). Each body has one convex shape. After each step every
//! pair the broad phase keeps around a moving body is tested on the poses the step ended with
//! (`parry` contact query, exact for deep overlaps); a pair of two bodies that did not move keeps
//! its state, and a step with nothing awake or moved skips rapier. A pair touches when its surfaces are at most `BEGIN_DIST`
//! apart or the solver pushed them apart in the step; it stops touching after `END_STEPS`
//! steps in a row with neither, measured with `END_DIST`. The impulse test catches impacts the
//! solver resolves before the bodies come within `BEGIN_DIST` (a fast body stopped short by a
//! speculative contact), and the step count keeps a body settling on a surface from flickering.
//! `step` reports the changes as `ContactEvent`s in body order, so the same inputs give the
//! same events.
//!
//! Static-static pairs never touch. Kinematic-static and kinematic-kinematic pairs report
//! contacts without pushing each other; pairs with a dynamic body are solved. Mounted pairs
//! (`ignore_pair`) and pairs that share an ignore rule (`BodyDesc::ignore`) never touch.
//!
//! `apply_forces` puts pushes, springs and drag (record D37) on dynamic bodies for the next step,
//! and each contact reports the normal force the solver gave it (`Contact::force`, summed per body
//! by `loads`).
//!
//! `set_surface` gives a static or kinematic body a moving surface: friction carries what touches
//! it, as on a belt. `hold` joins a dynamic body to another as they are, until `release`, and
//! `held` reports the force it carries (record D47).
//!
//! `slide` guides a dynamic body along one axis and `drive` moves it there with at most a given
//! force, as a press ram or a lift. `squeeze` reads how hard a body is pressed between others and
//! `set_shape` gives it another shape in place (record D39).
//!
//! `take_out` puts a dynamic body back at rest where it touches nothing and costs nothing, and
//! `put_in` brings it in at a pose; `room` says whether it fits there (record D40).

use glam::{Affine3A, Quat, Vec3};
use rapier3d::dynamics::SpringCoefficients;
use rapier3d::geometry::{
    ActiveCollisionTypes, BoundingVolume, ColliderBuilder, ContactData, ContactManifold, PackedFeatureId, SharedShape,
    SolverFlags, TrackedContact,
};
use rapier3d::math::{Pose, Rotation, Vector};
use rapier3d::pipeline::{ActiveHooks, ContactModificationContext, PairFilterContext, PhysicsHooks, PhysicsWorld};
use rapier3d::prelude::{
    FixedJointBuilder, ImpulseJointHandle, JointAxis, PrismaticJointBuilder, RigidBodyBuilder, RigidBodyHandle,
    RigidBodyPosition, RigidBodyType,
};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

/// A pair starts touching when a contact point is at most this far apart (meters; negative is
/// penetration).
pub const BEGIN_DIST: f32 = 0.001;
/// A touching pair counts as apart once its surfaces are farther than this.
pub const END_DIST: f32 = 0.004;
/// A pair apart for this many steps in a row stops touching (50 ms at 60 Hz).
pub const END_STEPS: u64 = 3;
/// Closest points farther apart than this are not computed: the pair is apart.
const QUERY_DIST: f32 = 0.5;
/// Kinematic poses closer than this (m, rad) to the current one are the same pose.
const SAME_POSE: f32 = 1e-6;
/// A body's applied force (N) and torque (N m) changed when they differ from the last by more
/// than this, or by more than `SAME_FORCE_REL` of their size.
const SAME_FORCE: f32 = 0.01;
const SAME_FORCE_REL: f32 = 1e-3;
/// A forced body that nothing carries stays awake while its forces and gravity leave more than
/// this acceleration, m/s^2 or rad/s^2: the solver would put a slow swing or turn to sleep off its
/// balance.
const BALANCED: f32 = 0.01;
/// Springs on one body whose `RigidWorld::spring_load` adds up to more than this are refused. The
/// forces are held constant over a step, and springs on two bodies diverge above 2.
pub const MAX_SPRING_LOAD: f32 = 1.0;

/// A hold gives like a gripper's pads or suction cups: a spring at this natural frequency, damped
/// critically. It sags about 7 mm under any weight. A rigid one would turn
/// 0.1 mm of a held body pressed on a surface into hundreds of newtons.
const HOLD_HZ: f32 = 10.0;

/// Damping of a slide's motor per unit of the mass it moves, 1/s: high enough that it runs at its
/// target speed until it needs more than its force.
const SLIDE_DAMPING: f32 = 1e4;
/// A slide farther than this (m) from where it is driven stays awake, so it moves on when what
/// blocks it goes away.
const SLIDE_REST: f32 = 1e-3;
/// A contact on a moving surface that leans at most this far (sine of the angle, 53 degrees)
/// along the way it moves pushes square to it. A steeper one is a hit on the end of the surface.
const MAX_LEAN: f32 = 0.8;
/// How much deeper than the closest points another point of the same contact may be: a millimeter,
/// and this per meter between them. parry keeps the points it found until the bodies turn by a
/// degree.
const DEEPER: f32 = 0.001;
const DEEPER_PER_M: f32 = 0.0175;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct BodyId(pub u32);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ShapeId(u32);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BodyKind {
    Static,
    Kinematic,
    Dynamic,
}

/// Surface and mass properties of a body.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Material {
    /// kg/m^3; sets the mass of dynamic bodies.
    pub density: f32,
    pub friction: f32,
    pub restitution: f32,
}

impl Default for Material {
    fn default() -> Self {
        Self {
            density: 500.0,
            friction: 0.6,
            restitution: 0.1,
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub struct BodyDesc {
    pub kind: BodyKind,
    pub shape: ShapeId,
    /// Rigid world transform; scale is ignored.
    pub pose: Affine3A,
    pub material: Material,
    /// Ignore rules as bit sets: bit k of `ignore.0` puts the body on side A of rule k, of
    /// `ignore.1` on side B. Two bodies on opposite sides of one rule never touch.
    pub ignore: (u64, u64),
}

#[derive(Clone, Copy, Debug)]
pub struct RigidConfig {
    /// m/s^2; scenes are Z-up.
    pub gravity: Vec3,
    /// Fixed step in seconds.
    pub dt: f32,
}

impl Default for RigidConfig {
    fn default() -> Self {
        Self {
            gravity: Vec3::new(0.0, 0.0, -9.81),
            dt: 1.0 / 60.0,
        }
    }
}

/// Two touching bodies, `a < b`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Contact {
    pub a: BodyId,
    pub b: BodyId,
    /// Deepest contact point in world space, on `a`'s surface.
    pub point: Vec3,
    /// Unit contact normal in world space, pointing from `a` toward `b`.
    pub normal: Vec3,
    /// Penetration in meters at the deepest point; negative is a gap.
    pub depth: f32,
    /// Speed at which the bodies approached along the normal at that point, m/s, in the step they
    /// met or, later, in the last step: dynamic bodies at their velocity at the start of the step,
    /// kinematic ones at the step's.
    pub speed: f32,
    /// Normal force in N the solver applied to keep the bodies apart, averaged over the step; an
    /// impact is spread over it. 0 for pairs without a dynamic body, which are not solved.
    pub force: f32,
}

/// A force on a dynamic body for one step, in N, m and s. An `at` is a point in the body's
/// frame; `None` is its center of mass.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Force {
    /// `force` in world axes, or in the body's when `local`.
    Push { force: Vec3, local: bool, at: Option<Vec3> },
    /// A spring and damper to `to`: pulls when longer than `length`, pushes when shorter, and
    /// `damping` (N s/m) resists the change of length. The other end feels the opposite force.
    Spring {
        to: Anchor,
        at: Option<Vec3>,
        length: f32,
        stiffness: f32,
        damping: f32,
    },
    /// Quadratic drag toward a `flow` in m/s: `factor * |v| * v` for the flow's velocity `v`
    /// relative to the body. `factor` is half of density times drag coefficient times area, kg/m.
    Drag { flow: Vec3, factor: f32 },
}

/// The far end of a spring.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Anchor {
    /// A world point.
    World(Vec3),
    /// A point in another body's frame, or its center of mass. Static and kinematic bodies hold
    /// the spring without moving.
    Body(BodyId, Option<Vec3>),
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum ContactEvent {
    Begin(Contact),
    /// `steps` is how many steps the pair touched, from its first to its last touching step.
    End {
        a: BodyId,
        b: BodyId,
        steps: u64,
    },
}

struct Body {
    handle: RigidBodyHandle,
    kind: BodyKind,
    rest: Pose,
    ignore: (u64, u64),
    /// Taken out: at its rest pose, seen by no other body.
    out: bool,
    /// Pose last returned by `moved`.
    reported: Pose,
}

/// A moving surface, in the body's own frame.
#[derive(Clone, Copy)]
struct Surface {
    /// m/s.
    velocity: Vec3,
    /// Unit vector it moves along, or last moved along when it stands.
    along: Vec3,
}

/// Pair filter: ignore rules and mounted pairs, contacts without impulses between non-dynamic
/// bodies.
#[derive(Default)]
struct Hooks {
    /// (lower, higher) body ids that never touch.
    pairs: HashSet<(u32, u32)>,
    /// Per body: ignore bit sets and whether it is dynamic.
    bodies: Vec<((u64, u64), bool)>,
    /// For bodies whose surface moves or did.
    surfaces: HashMap<u32, Surface>,
}

impl Hooks {
    fn ignored(&self, a: u32, b: u32) -> bool {
        let (ia, ib) = (self.bodies[a as usize].0, self.bodies[b as usize].0);
        (ia.0 & ib.1) | (ia.1 & ib.0) != 0 || self.pairs.contains(&(a.min(b), a.max(b)))
    }
}

/// Whether a contact's normal is wrong. When two hulls just touch, parry may return it upside down,
/// and then matches the far side of one body with the far side of the other: a box on a roller
/// overlaps it by the height of both and is thrown off. The closest points, which carry no feature,
/// still have the right depth, and along a right normal no point is deeper.
fn is_flipped(m: &ContactManifold) -> bool {
    let closest =
        |p: &&TrackedContact<ContactData>| p.fid1 == PackedFeatureId::UNKNOWN && p.fid2 == PackedFeatureId::UNKNOWN;
    let Some(c) = m.points.iter().find(closest) else {
        return false;
    };
    (m.points.iter()).any(|p| c.dist - p.dist > DEEPER + DEEPER_PER_M * p.local_p1.distance(c.local_p1))
}

impl PhysicsHooks for Hooks {
    fn filter_contact_pair(&self, c: &PairFilterContext) -> Option<SolverFlags> {
        let a = c.colliders.get(c.collider1)?.user_data as u32;
        let b = c.colliders.get(c.collider2)?.user_data as u32;
        let (da, db) = (self.bodies[a as usize].1, self.bodies[b as usize].1);
        if self.ignored(a, b) {
            return None;
        }
        // Without this hook rapier computes no contacts between two non-dynamic bodies.
        Some(if da || db {
            SolverFlags::COMPUTE_RIGID_IMPULSES
        } else {
            SolverFlags::empty()
        })
    }

    /// A contact with a wrong normal is left out: parry finds it anew once the body moves by a
    /// millimeter.
    ///
    /// Friction pulls a contact toward the speed of the surfaces in it, and such a surface pushes
    /// square to the way it moves: a box sinks a little between two rollers, and its front edge
    /// would otherwise meet the flank of the next one, which throws the box up and back.
    fn modify_solver_contacts(&self, c: &mut ContactModificationContext) {
        let surface = |h| {
            let c = c.colliders.get(h)?;
            let s = self.surfaces.get(&(c.user_data as u32))?;
            let turn = c.position().rotation;
            Some((turn * vector(s.velocity), turn * vector(s.along)))
        };
        let (a, b) = (surface(c.collider1), surface(c.collider2));
        // The solver aims for this velocity of body 2 relative to body 1.
        let v = a.map_or(Vector::ZERO, |s| s.0) - b.map_or(Vector::ZERO, |s| s.0);
        if let Some(m) = c.rigid_mut() {
            if is_flipped(m.manifold) {
                m.solver_contacts.clear();
                return;
            }
            for (_, along) in [a, b].into_iter().flatten() {
                let lean = m.normal.dot(along);
                if lean.abs() < MAX_LEAN {
                    *m.normal = (*m.normal - along * lean).normalize();
                }
            }
            let along = v - *m.normal * v.dot(*m.normal);
            for s in m.solver_contacts.iter_mut() {
                s.tangent_velocity = along;
            }
        }
    }
}

/// A dynamic body joined to the body that holds it.
struct Hold {
    by: BodyId,
    joint: ImpulseJointHandle,
    /// N, in the last step.
    load: f32,
}

/// What a hold carried in the last step.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Held {
    pub by: BodyId,
    pub body: BodyId,
    /// N.
    pub force: f32,
}

/// A dynamic body that only moves along one axis, driven by a motor.
struct Slide {
    joint: ImpulseJointHandle,
    /// Unit vector in the world and position of the body's origin at 0.
    axis: Vec3,
    origin: Vec3,
    /// m from the origin.
    range: [f32; 2],
    to: f32,
    /// m/s and N, both at least 0.
    speed: f32,
    force: f32,
}

/// Touching pair state kept between steps.
struct Touch {
    /// First and last step the pair touched.
    since: u64,
    last: u64,
    /// The contact at the last touching step.
    contact: Contact,
}

pub struct RigidWorld {
    world: PhysicsWorld,
    hooks: Hooks,
    shapes: Vec<SharedShape>,
    bodies: Vec<Body>,
    touching: BTreeMap<(BodyId, BodyId), Touch>,
    /// Bodies moved from outside since the last step: added, a new kinematic pose, an impulse,
    /// a reset.
    stirred: Vec<u32>,
    /// Bodies stirred before the last step: rapier finds contacts at the start of a step, from
    /// the poses the step before left, so a body that moved counts as moving one step longer.
    settling: Vec<u32>,
    /// Dynamic bodies that moved since `moved` last reported them, or are still awake.
    dirty: BTreeSet<u32>,
    /// Force and torque about the center of mass on each body `apply_forces` acts on, as they
    /// were when the body was last awake.
    applied: BTreeMap<u32, (Vec3, Vec3)>,
    /// By held body.
    holds: BTreeMap<u32, Hold>,
    /// By sliding body.
    slides: BTreeMap<u32, Slide>,
    /// Contacts that ended because a body was taken out, for the next step's events.
    ended: Vec<ContactEvent>,
    steps: u64,
}

fn to_pose(a: &Affine3A) -> Pose {
    let (_, r, t) = a.to_scale_rotation_translation();
    Pose::from_parts(Vector::new(t.x, t.y, t.z), Rotation::from_xyzw(r.x, r.y, r.z, r.w))
}

fn from_pose(p: &Pose) -> Affine3A {
    let (r, t) = (p.rotation, p.translation);
    Affine3A::from_rotation_translation(
        Quat::from_xyzw(r.x, r.y, r.z, r.w).normalize(),
        Vec3::new(t.x, t.y, t.z),
    )
}

/// Angle between two rotations in radians, precise near zero, unlike acos of their dot product
/// in f32 (about 4e-4 rad for equal rotations).
fn turn(a: Rotation, b: Rotation) -> f32 {
    2.0 * (a - b).length().min((a + b).length())
}

/// Sum of the normal impulses (N s) the solver applied to a pair in the last step. Rapier's own
/// `total_impulse_magnitude` also counts manifold points the solver left out this step (it keeps
/// four of a larger face), which still hold the impulse of an earlier one.
fn solved_impulse(pair: &rapier3d::geometry::ContactPair) -> f32 {
    pair.solver_manifolds()
        .iter()
        .flat_map(|m| {
            m.data.solver_contacts.iter().filter_map(|c| {
                // Bit 31 marks a new contact; the rest is the point's index.
                let i = c.contact_id[0] & !(1 << 31);
                m.points.get(i as usize).map(|p| p.data.impulse)
            })
        })
        .sum()
}

/// A body's center of mass, then its (linear, angular) velocities in this step and in the one before.
type Before = (Vec3, [(Vec3, Vec3); 2]);

fn vec3(v: Vector) -> Vec3 {
    Vec3::new(v.x, v.y, v.z)
}

fn vector(v: Vec3) -> Vector {
    Vector::new(v.x, v.y, v.z)
}

impl RigidWorld {
    pub fn new(config: RigidConfig) -> Self {
        let mut world = PhysicsWorld::new();
        world.gravity = vector(config.gravity);
        world.integration_parameters.dt = config.dt;
        Self {
            world,
            hooks: Hooks::default(),
            shapes: Vec::new(),
            bodies: Vec::new(),
            touching: BTreeMap::new(),
            stirred: Vec::new(),
            settling: Vec::new(),
            dirty: BTreeSet::new(),
            applied: BTreeMap::new(),
            holds: BTreeMap::new(),
            slides: BTreeMap::new(),
            ended: Vec::new(),
            steps: 0,
        }
    }

    /// Fixed step in seconds.
    pub fn dt(&self) -> f32 {
        self.world.integration_parameters.dt
    }

    /// A convex hull of `points` (mesh space). Fewer than four points off one plane give the
    /// points' box, thickened to 1 mm on flat axes.
    pub fn add_hull(&mut self, points: &[Vec3]) -> ShapeId {
        let pts: Vec<Vector> = points.iter().map(|p| vector(*p)).collect();
        let shape = SharedShape::convex_hull(&pts).unwrap_or_else(|| {
            let (lo, hi) = points
                .iter()
                .fold((Vec3::MAX, Vec3::MIN), |(lo, hi), p| (lo.min(*p), hi.max(*p)));
            let (lo, hi) = if lo.x > hi.x {
                (Vec3::ZERO, Vec3::ZERO)
            } else {
                (lo, hi)
            };
            let half = ((hi - lo) * 0.5).max(Vec3::splat(0.0005));
            let center = (lo + hi) * 0.5;
            SharedShape::compound(vec![(
                Pose::from_translation(vector(center)),
                SharedShape::cuboid(half.x, half.y, half.z),
            )])
        });
        self.shapes.push(shape);
        ShapeId(self.shapes.len() as u32 - 1)
    }

    /// A box with half extents `half` centered on the body origin.
    pub fn add_box(&mut self, half: Vec3) -> ShapeId {
        self.shapes.push(SharedShape::cuboid(half.x, half.y, half.z));
        ShapeId(self.shapes.len() as u32 - 1)
    }

    pub fn add_body(&mut self, d: BodyDesc) -> BodyId {
        let id = BodyId(self.bodies.len() as u32);
        let pose = to_pose(&d.pose);
        let builder = match d.kind {
            BodyKind::Static => RigidBodyBuilder::fixed(),
            BodyKind::Kinematic => RigidBodyBuilder::kinematic_position_based(),
            // CCD keeps a falling or pushed body from passing through thin parts.
            BodyKind::Dynamic => RigidBodyBuilder::dynamic().ccd_enabled(true),
        };
        let body = builder.pose(pose).user_data(id.0 as u128).build();
        let collider = ColliderBuilder::new(self.shapes[d.shape.0 as usize].clone())
            .density(d.material.density)
            .friction(d.material.friction)
            .restitution(d.material.restitution)
            .user_data(id.0 as u128)
            .active_collision_types(ActiveCollisionTypes::all() - ActiveCollisionTypes::FIXED_FIXED);
        // A pair is solved only with a dynamic body in it, so `modify_solver_contacts` sees them all.
        let hooks = match d.kind {
            BodyKind::Dynamic => ActiveHooks::FILTER_CONTACT_PAIRS | ActiveHooks::MODIFY_SOLVER_CONTACTS,
            _ => ActiveHooks::FILTER_CONTACT_PAIRS,
        };
        let (handle, _) = self.world.insert(body, collider.active_hooks(hooks));
        self.hooks.bodies.push((d.ignore, d.kind == BodyKind::Dynamic));
        self.stirred.push(id.0);
        self.bodies.push(Body {
            handle,
            kind: d.kind,
            rest: pose,
            ignore: d.ignore,
            out: false,
            reported: pose,
        });
        id
    }

    /// `a` and `b` never touch (a part and the part it is mounted on). If they touch now, that
    /// ends within `END_STEPS` steps.
    pub fn ignore_pair(&mut self, a: BodyId, b: BodyId) {
        self.hooks.pairs.insert((a.0.min(b.0), a.0.max(b.0)));
    }

    pub fn len(&self) -> usize {
        self.bodies.len()
    }

    pub fn is_empty(&self) -> bool {
        self.bodies.is_empty()
    }

    pub fn kind(&self, id: BodyId) -> BodyKind {
        self.bodies[id.0 as usize].kind
    }

    /// Whether forces move it: dynamic and not taken out.
    fn moves(&self, id: BodyId) -> bool {
        self.kind(id) == BodyKind::Dynamic && !self.is_out(id)
    }

    /// Ignore bit sets the body was added with.
    pub fn ignore_bits(&self, id: BodyId) -> (u64, u64) {
        self.bodies[id.0 as usize].ignore
    }

    pub fn pose(&self, id: BodyId) -> Affine3A {
        from_pose(self.world.bodies[self.bodies[id.0 as usize].handle].position())
    }

    pub fn velocity(&self, id: BodyId) -> Vec3 {
        vec3(self.world.bodies[self.bodies[id.0 as usize].handle].linvel())
    }

    /// kg; 0 for static and kinematic bodies.
    pub fn mass(&self, id: BodyId) -> f32 {
        let b = &self.world.bodies[self.bodies[id.0 as usize].handle];
        if b.body_type() == RigidBodyType::Dynamic {
            b.mass()
        } else {
            0.0
        }
    }

    /// Whether nothing moves it now. One taken out always sleeps.
    pub fn is_sleeping(&self, id: BodyId) -> bool {
        self.is_out(id) || self.world.bodies[self.bodies[id.0 as usize].handle].is_sleeping()
    }

    /// Where a kinematic body is at the end of the next step. Ignored for other kinds.
    pub fn set_kinematic_pose(&mut self, id: BodyId, pose: &Affine3A) {
        let b = &self.bodies[id.0 as usize];
        if b.kind == BodyKind::Kinematic {
            let rb = &mut self.world.bodies[b.handle];
            let mut next = to_pose(pose);
            // q and -q are one rotation. Rapier takes the speed from their difference, so the other
            // sign would turn the body once around in this step.
            if next.rotation.dot(rb.position().rotation) < 0.0 {
                next.rotation = -next.rotation;
            }
            // An unchanged target is no move: rapier would otherwise update the body's colliders.
            // The target is the current pose unless one was set since the last step.
            let target = rb.next_position();
            if (next.translation - target.translation).length() <= SAME_POSE
                && turn(next.rotation, target.rotation) <= SAME_POSE
            {
                return;
            }
            rb.set_next_kinematic_position(next);
            self.stirred.push(id.0);
        }
    }

    /// Adds `impulse` (N s) to a dynamic body at world `point`, or at its center of mass.
    /// Returns false for other kinds and for one taken out.
    pub fn apply_impulse(&mut self, id: BodyId, impulse: Vec3, point: Option<Vec3>) -> bool {
        if !self.moves(id) {
            return false;
        }
        let rb = &mut self.world.bodies[self.bodies[id.0 as usize].handle];
        match point {
            Some(p) => rb.apply_impulse_at_point(vector(impulse), vector(p), true),
            None => rb.apply_impulse(vector(impulse), true),
        }
        self.stirred.push(id.0);
        true
    }

    /// Moves the surface of a static or kinematic body at `v` (m/s, the body's frame) without
    /// moving the body. Returns false for dynamic bodies.
    pub fn set_surface(&mut self, id: BodyId, v: Vec3) -> bool {
        let b = &self.bodies[id.0 as usize];
        if b.kind == BodyKind::Dynamic {
            return false;
        }
        let was = self.hooks.surfaces.get(&id.0).copied();
        if was.map_or(Vec3::ZERO, |s| s.velocity) == v {
            return true;
        }
        let along = v.normalize_or(was.map_or(Vec3::ZERO, |s| s.along));
        // A stopped surface stays listed, so its contacts are set back to 0.
        self.hooks.surfaces.insert(id.0, Surface { velocity: v, along });
        self.wake_touching(|_, b| b == id);
        true
    }

    /// Wakes a dynamic body, or restarts the time after which it may sleep.
    fn wake(&mut self, id: BodyId) {
        if !self.moves(id) {
            return;
        }
        let rb = &mut self.world.bodies[self.bodies[id.0 as usize].handle];
        // Rapier lists it as awake only after its next step, which `step` skips when nothing moves.
        if rb.is_sleeping() {
            self.stirred.push(id.0);
        }
        rb.wake_up(true);
    }

    /// Wakes the bodies that touch a surface `moves` picks.
    fn wake_touching(&mut self, moves: impl Fn(&Self, BodyId) -> bool) {
        let ids: Vec<BodyId> = (self.touching.values())
            .flat_map(|t| [(t.contact.a, t.contact.b), (t.contact.b, t.contact.a)])
            .filter(|&(on, _)| moves(self, on))
            .map(|(_, id)| id)
            .collect();
        for id in ids {
            self.wake(id);
        }
    }

    /// Distance between the surfaces of two bodies in meters, 0 when they overlap; None beyond
    /// `most` or when one is taken out.
    pub fn distance(&self, a: BodyId, b: BodyId, most: f32) -> Option<f32> {
        if self.is_out(a) || self.is_out(b) {
            return None;
        }
        let collider = |id| self.world.colliders.get(*self.body(id).colliders().first()?);
        let (a, b) = (collider(a)?, collider(b)?);
        if !a.compute_aabb().loosened(most).intersects(&b.compute_aabb()) {
            return None;
        }
        rapier3d::parry::query::contact(a.position(), a.shape(), b.position(), b.shape(), most)
            .ok()?
            .map(|c| c.dist.max(0.0))
    }

    /// Joins the dynamic body `id` to `by` as the two are now. They no longer collide with each
    /// other. Returns false when `id` is not dynamic, taken out, already held, or `by` itself.
    pub fn hold(&mut self, by: BodyId, id: BodyId) -> bool {
        if !self.moves(id) || by == id || self.holds.contains_key(&id.0) {
            return false;
        }
        // Anchored at the center of mass, so weight alone gives no torque there.
        let at = self.body(id).mass_properties().local_mprops.local_com;
        let on = Pose::from_translation(at);
        let to = self.body(by).position().inverse() * *self.body(id).position() * on;
        let joint = FixedJointBuilder::new()
            .local_frame1(to)
            .local_frame2(on)
            .softness(SpringCoefficients::new(HOLD_HZ, 1.0))
            .contacts_enabled(false);
        let (h1, h2) = (self.bodies[by.0 as usize].handle, self.bodies[id.0 as usize].handle);
        let joint = self.world.insert_impulse_joint(h1, h2, joint);
        self.world.bodies[h2].wake_up(true);
        self.stirred.push(id.0);
        self.holds.insert(id.0, Hold { by, joint, load: 0.0 });
        true
    }

    /// Lets a held body go; it keeps its velocity. Returns false when nothing holds it.
    pub fn release(&mut self, id: BodyId) -> bool {
        let Some(h) = self.holds.remove(&id.0) else {
            return false;
        };
        self.world.remove_impulse_joint(h.joint);
        self.world.bodies[self.bodies[id.0 as usize].handle].wake_up(true);
        self.stirred.push(id.0);
        true
    }

    /// Every hold and its load in the last step, by held body.
    pub fn held(&self) -> impl Iterator<Item = Held> + '_ {
        self.holds.iter().map(|(&i, h)| Held {
            by: h.by,
            body: BodyId(i),
            force: h.load,
        })
    }

    /// Sets what each hold carried in the step just taken, from the balance of its body: the change
    /// of momentum less weight, applied forces and the normal forces of its contacts. Friction on
    /// what the body still touches counts as carried. The joint itself keeps only the impulse of the
    /// solver's last substep. `before` has the velocities at the start of the step.
    fn load_holds(&mut self, before: &HashMap<u32, Before>) {
        for (&i, h) in &mut self.holds {
            // Held bodies are dynamic, so the last velocity is the one the step started from.
            let Some((_, [_, (v, _)])) = before.get(&i) else {
                continue;
            };
            let rb = &self.world.bodies[self.bodies[i as usize].handle];
            let gain = (vec3(rb.linvel()) - *v) * (rb.mass() / self.world.integration_parameters.dt);
            let mut other = vec3(self.world.gravity) * (rb.mass() * rb.gravity_scale())
                + self.applied.get(&i).map_or(Vec3::ZERO, |f| f.0);
            for t in self.touching.values().filter(|t| t.last == self.steps) {
                // The normal points from a toward b and pushes b.
                if t.contact.b.0 == i {
                    other += t.contact.normal * t.contact.force;
                } else if t.contact.a.0 == i {
                    other -= t.contact.normal * t.contact.force;
                }
            }
            h.load = (gain - other).length();
        }
    }

    /// Lets the dynamic body `id` move only along `axis` (its own frame), from `range[0]` to
    /// `range[1]` meters from where it is now, without turning. Its own weight is balanced, as on a
    /// guided ram, so `drive`'s force is what it can push with. Returns false when `id` is not
    /// dynamic or slides already, or `axis` has no length.
    pub fn slide(&mut self, id: BodyId, axis: Vec3, range: [f32; 2]) -> bool {
        let Some(axis) = axis.try_normalize() else {
            return false;
        };
        if self.kind(id) != BodyKind::Dynamic || self.slides.contains_key(&id.0) {
            return false;
        }
        let pose = *self.body(id).position();
        // A body without a collider, for the joint to hang on.
        let anchor = self.world.insert_body(RigidBodyBuilder::fixed().pose(pose));
        let mut joint = PrismaticJointBuilder::new(vector(axis)).limits(range).build();
        joint.set_motor_velocity(0.0, SLIDE_DAMPING).set_motor_max_force(0.0);
        let handle = self.bodies[id.0 as usize].handle;
        let joint = self.world.insert_impulse_joint(anchor, handle, joint);
        self.world.bodies[handle].set_gravity_scale(0.0, true);
        self.stirred.push(id.0);
        self.slides.insert(
            id.0,
            Slide {
                joint,
                axis: vec3(pose.rotation * vector(axis)),
                origin: vec3(pose.translation),
                range,
                to: 0.0,
                speed: 0.0,
                force: 0.0,
            },
        );
        true
    }

    /// Drives a sliding body to `to` (m, kept in its range) at `speed` (m/s) with at most `force`
    /// (N), until the next call. Blocked, it pushes with `force`. Returns false when `id` does not
    /// slide.
    pub fn drive(&mut self, id: BodyId, to: f32, speed: f32, force: f32) -> bool {
        let Some(s) = self.slides.get_mut(&id.0) else {
            return false;
        };
        let next = (to.clamp(s.range[0], s.range[1]), speed.max(0.0), force.max(0.0));
        if next != (s.to, s.speed, s.force) {
            (s.to, s.speed, s.force) = next;
            self.wake(id);
        }
        true
    }

    /// Where a sliding body is on its axis, m.
    pub fn slid(&self, id: BodyId) -> Option<f32> {
        let s = self.slides.get(&id.0)?;
        Some((vec3(self.body(id).translation()) - s.origin).dot(s.axis))
    }

    /// Sets the slides' motors for the next step.
    fn run_slides(&mut self) {
        let ids: Vec<u32> = self.slides.keys().copied().collect();
        for i in ids {
            let id = BodyId(i);
            let away = self.slides[&i].to - self.slid(id).unwrap_or(0.0);
            if away.abs() > SLIDE_REST {
                self.wake(id);
            }
            if self.is_sleeping(id) {
                continue;
            }
            let s = &self.slides[&i];
            // The last stretch is one step long, so it stops at `to` without passing it.
            let v = (away / self.dt()).clamp(-s.speed, s.speed);
            if let Some(j) = self.world.impulse_joints.get_mut(s.joint, false) {
                j.data
                    .set_motor_velocity(JointAxis::LinX, v, SLIDE_DAMPING)
                    .set_motor_max_force(JointAxis::LinX, s.force);
            }
        }
    }

    /// Gives a body another shape at its pose. It keeps its mass, spread over the new shape.
    pub fn set_shape(&mut self, id: BodyId, shape: ShapeId) {
        let Body { handle, kind, .. } = self.bodies[id.0 as usize];
        let mass = self.world.bodies[handle].mass();
        // A new collider: changing the shape of the old one keeps its contact points while the
        // bodies stay where they are (parry reuses a manifold whose relative pose did not change).
        for old in self.world.bodies[handle].colliders().to_vec() {
            if let Some(mut c) = self.world.remove_collider(old) {
                c.set_shape(self.shapes[shape.0 as usize].clone());
                if kind == BodyKind::Dynamic {
                    c.set_mass(mass);
                }
                self.world.insert_collider(c, Some(handle));
            }
        }
        // What leaned on the old shape moves.
        self.stirred.push(id.0);
        self.wake(id);
        self.wake_touching(|_, b| b == id);
    }

    /// How hard each body is pressed along its axis (its own frame), N: what the contacts at one
    /// end push against those at the other in the last step. A body that rests on something is not
    /// pressed, and neither is one that something only knocks away.
    pub fn squeeze(&self, axes: &BTreeMap<BodyId, Vec3>) -> BTreeMap<BodyId, f32> {
        let mut ends: BTreeMap<BodyId, (f32, f32)> = BTreeMap::new();
        for t in self.touching.values().filter(|t| t.contact.force > 0.0) {
            // The normal points from a toward b and pushes b.
            for (id, push) in [(t.contact.b, t.contact.normal), (t.contact.a, -t.contact.normal)] {
                let Some(axis) = axes.get(&id) else { continue };
                let along = push.dot(self.pose(id).transform_vector3(*axis)) * t.contact.force;
                let e = ends.entry(id).or_default();
                e.0 += along.max(0.0);
                e.1 += (-along).max(0.0);
            }
        }
        ends.into_iter().map(|(id, (up, down))| (id, up.min(down))).collect()
    }

    fn body(&self, id: BodyId) -> &rapier3d::dynamics::RigidBody {
        &self.world.bodies[self.bodies[id.0 as usize].handle]
    }

    /// World position of the body's center of mass.
    pub fn center_of_mass(&self, id: BodyId) -> Vec3 {
        vec3(self.body(id).center_of_mass())
    }

    /// World position of `at` in the body's frame, or of its center of mass.
    fn point(&self, id: BodyId, at: Option<Vec3>) -> Vec3 {
        at.map_or_else(|| self.center_of_mass(id), |p| self.pose(id).transform_point3(p))
    }

    /// Replaces the forces on dynamic bodies for the next step and returns the world force each
    /// entry puts on its body, in order (zero on bodies of other kinds). A sleeping body wakes
    /// only when its total changes, so one held still by friction under a steady push sleeps; one
    /// that hangs free sleeps once its forces balance.
    pub fn apply_forces(&mut self, forces: &[(BodyId, Force)]) -> Vec<Vec3> {
        // Bodies forced before start from zero, which releases those no entry names now.
        let mut total: BTreeMap<u32, (Vec3, Vec3)> =
            self.applied.keys().map(|&i| (i, (Vec3::ZERO, Vec3::ZERO))).collect();
        // Drag grows by 2 * factor * |v| per m/s. Held constant over a step it overshoots its
        // balance once these slopes add up to more than mass / dt on a body; its drags are then
        // scaled down to that, which is a Newton step toward the balance.
        let mut drag: BTreeMap<u32, f32> = BTreeMap::new();
        for &(id, force) in forces {
            if let Force::Drag { flow, factor } = force {
                *drag.entry(id.0).or_default() += 2.0 * factor * (flow - self.velocity(id)).length();
            }
        }
        let mut out = Vec::with_capacity(forces.len());
        for &(id, force) in forces {
            // A spring to a body that is out is unhooked.
            let loose = matches!(force, Force::Spring { to: Anchor::Body(o, _), .. } if self.is_out(o));
            if !self.moves(id) || loose {
                out.push(Vec3::ZERO);
                continue;
            }
            let com = vec3(self.body(id).center_of_mass());
            let mut add = |id: BodyId, f: Vec3, arm: Vec3| {
                let t = total.entry(id.0).or_default();
                t.0 += f;
                t.1 += arm.cross(f);
            };
            let f = match force {
                Force::Push { force, local, at } => {
                    let f = if local {
                        self.pose(id).transform_vector3(force)
                    } else {
                        force
                    };
                    add(id, f, self.point(id, at) - com);
                    f
                }
                Force::Spring {
                    to,
                    at,
                    length,
                    stiffness,
                    damping,
                } => {
                    let a = self.point(id, at);
                    let (b, vb) = match to {
                        Anchor::World(p) => (p, Vec3::ZERO),
                        Anchor::Body(other, q) => {
                            let b = self.point(other, q);
                            (b, vec3(self.body(other).velocity_at_point(vector(b))))
                        }
                    };
                    let va = vec3(self.body(id).velocity_at_point(vector(a)));
                    let d = b - a;
                    // Coinciding ends give no direction to push in.
                    let n = d.try_normalize().unwrap_or(Vec3::ZERO);
                    let f = n * (stiffness * (d.length() - length) + damping * (vb - va).dot(n));
                    add(id, f, a - com);
                    if let Anchor::Body(other, _) = to
                        && self.kind(other) == BodyKind::Dynamic
                    {
                        add(other, -f, b - vec3(self.body(other).center_of_mass()));
                    }
                    f
                }
                Force::Drag { flow, factor } => {
                    let v = flow - self.velocity(id);
                    let most = self.body(id).mass() / self.dt();
                    let f = v * factor * v.length() * (most / drag[&id.0].max(most));
                    add(id, f, Vec3::ZERO);
                    f
                }
            };
            out.push(f);
        }
        // Bodies in a contact that carries something, which may balance the rest of their forces.
        let held: BTreeSet<u32> = self
            .touching
            .values()
            .filter(|t| t.contact.force > 0.0)
            .flat_map(|t| [t.contact.a.0, t.contact.b.0])
            .collect();
        let same = |a: Vec3, b: Vec3| (a - b).length() <= SAME_FORCE.max(SAME_FORCE_REL * b.length());
        for (i, (f, t)) in total {
            let was = self.applied.get(&i).copied().unwrap_or_default();
            let changed = !(same(f, was.0) && same(t, was.1));
            let rb = &mut self.world.bodies[self.bodies[i as usize].handle];
            // Kept as it was while asleep, so a slow ramp adds up until it wakes the body.
            if rb.is_sleeping() && !changed {
                continue;
            }
            rb.reset_forces(false);
            rb.reset_torques(false);
            rb.add_force(vector(f), false);
            rb.add_torque(vector(t), false);
            let hangs = (f != Vec3::ZERO || t != Vec3::ZERO) && !held.contains(&i) && !self.holds.contains_key(&i);
            let m = &rb.mass_properties().local_mprops;
            let pull = f * m.inv_mass + vec3(self.world.gravity) * rb.gravity_scale();
            // At most the angular acceleration, by the axis that turns most easily.
            let spin = t.length() * vec3(m.inv_principal_inertia).max_element();
            if changed || (hangs && pull.length().max(spin) > BALANCED) {
                rb.wake_up(true);
                self.stirred.push(i);
            }
            if f == Vec3::ZERO && t == Vec3::ZERO {
                self.applied.remove(&i);
            } else {
                self.applied.insert(i, (f, t));
            }
        }
        out
    }

    /// How much of the stable range a spring attached to the body at `at` uses at this step
    /// length: `(k dt^2 + 2 c dt)` over the least mass it can feel there, turning included. The
    /// sum over a body's springs must stay at or below `MAX_SPRING_LOAD`. 0 for bodies that are
    /// not dynamic.
    pub fn spring_load(&self, id: BodyId, at: Option<Vec3>, stiffness: f32, damping: f32) -> f32 {
        if self.kind(id) != BodyKind::Dynamic {
            return 0.0;
        }
        let m = &self.body(id).mass_properties().local_mprops;
        let arm = at.map_or(Vec3::ZERO, |p| p - vec3(m.local_com));
        let turn = vec3(m.inv_principal_inertia).max_element();
        let dt = self.dt();
        (stiffness * dt * dt + 2.0 * damping * dt) * (m.inv_mass + arm.length_squared() * turn)
    }

    /// Mean area in m^2 the body shows a flow, over all directions: a quarter of its surface,
    /// which is exact for convex shapes (Cauchy).
    pub fn mean_area(&self, id: BodyId) -> f32 {
        let Some(&c) = self.body(id).colliders().first() else {
            return 0.0;
        };
        let shape = self.world.colliders[c].shape();
        let (p, tris) = if let Some(h) = shape.as_convex_polyhedron() {
            h.to_trimesh()
        } else if let Some(b) = shape.as_cuboid().or_else(|| {
            // `add_hull` wraps the box of a flat mesh in a compound.
            shape.as_compound().and_then(|c| c.shapes().first()?.1.as_cuboid())
        }) {
            b.to_trimesh()
        } else {
            return 0.0;
        };
        let at = |i: u32| vec3(p[i as usize]);
        let surface: f32 = tris
            .iter()
            .map(|t| (at(t[1]) - at(t[0])).cross(at(t[2]) - at(t[0])).length() * 0.5)
            .sum();
        surface * 0.25
    }

    /// Sum of the normal forces (N) of the contacts a body is in after the last step: its
    /// weight when it rests on something, and what a pressed or loaded part carries.
    pub fn loads(&self) -> BTreeMap<BodyId, f32> {
        let mut out = BTreeMap::new();
        for t in self.touching.values() {
            for b in [t.contact.a, t.contact.b] {
                *out.entry(b).or_default() += t.contact.force;
            }
        }
        out
    }

    /// Puts a dynamic body back at the pose it was added with, at rest and held by nothing. One taken
    /// out is there already and stays out.
    pub fn reset(&mut self, id: BodyId) -> bool {
        self.release(id);
        let b = &self.bodies[id.0 as usize];
        if b.kind != BodyKind::Dynamic || b.out {
            return false;
        }
        let rb = &mut self.world.bodies[b.handle];
        rb.set_position(b.rest, true);
        rb.set_linvel(Vector::ZERO, true);
        rb.set_angvel(Vector::ZERO, true);
        self.stirred.push(id.0);
        true
    }

    /// Takes a dynamic body out: back at rest at the pose it was added with, held by nothing and
    /// seen by no other body until `put_in`. Its contacts end with the next step. Returns false
    /// when it is not dynamic, already out, or slides.
    pub fn take_out(&mut self, id: BodyId) -> bool {
        if !self.moves(id) || self.slides.contains_key(&id.0) {
            return false;
        }
        // What lay on it falls.
        self.wake_touching(|_, b| b == id);
        self.reset(id);
        let rb = &mut self.world.bodies[self.bodies[id.0 as usize].handle];
        rb.reset_forces(false);
        rb.reset_torques(false);
        rb.set_enabled(false);
        self.applied.remove(&id.0);
        self.bodies[id.0 as usize].out = true;
        self.dirty.insert(id.0);
        let ended = &mut self.ended;
        self.touching.retain(|&(a, b), t| {
            let stays = a != id && b != id;
            if !stays {
                let steps = t.last - t.since + 1;
                ended.push(ContactEvent::End { a, b, steps });
            }
            stays
        });
        true
    }

    /// Brings a body that is out in at `pose`, at rest. Returns false when it is not out.
    pub fn put_in(&mut self, id: BodyId, pose: &Affine3A) -> bool {
        if !self.is_out(id) {
            return false;
        }
        let rb = &mut self.world.bodies[self.bodies[id.0 as usize].handle];
        rb.set_enabled(true);
        rb.set_position(to_pose(pose), true);
        self.bodies[id.0 as usize].out = false;
        self.stirred.push(id.0);
        true
    }

    pub fn is_out(&self, id: BodyId) -> bool {
        self.bodies[id.0 as usize].out
    }

    /// Whether `id` at `pose` keeps more than `gap` meters from every other kinematic and dynamic
    /// body that is not out.
    pub fn room(&self, id: BodyId, pose: &Affine3A, gap: f32) -> bool {
        use rapier3d::parry::query;
        // With its pose from the body: the collider's own follows only in the next step, and a body may
        // have come in since the last.
        let collider = |id| {
            let c = self.world.colliders.get(*self.body(id).colliders().first()?)?;
            let on = c.position_wrt_parent().copied().unwrap_or_default();
            Some((c.shape(), *self.body(id).position() * on))
        };
        let Some((shape, _)) = collider(id) else { return true };
        let pose = to_pose(pose);
        let aabb = shape.compute_aabb(&pose).loosened(gap);
        (0..self.bodies.len() as u32)
            .map(BodyId)
            .filter(|&o| o != id && self.kind(o) != BodyKind::Static && !self.is_out(o))
            .filter_map(collider)
            .filter(|(o, at)| aabb.intersects(&o.compute_aabb(at)))
            .all(|(o, at)| {
                let near = query::contact(&pose, shape, &at, o, gap);
                matches!(near, Ok(None))
            })
    }

    /// Steps taken.
    pub fn steps(&self) -> u64 {
        self.steps
    }

    /// Simulation time in seconds after the steps taken: the time of the poses the last
    /// `step`'s events were found on.
    pub fn time(&self) -> f64 {
        self.steps as f64 * self.dt() as f64
    }

    /// Advances one fixed step and returns the pairs that started and stopped touching, ends
    /// first, each in body order.
    pub fn step(&mut self) -> Vec<ContactEvent> {
        use rapier3d::parry::query;
        // A body on a moving surface stays awake: the solver would put a slow one to sleep.
        // So does a held one: asleep it loses the speed with which the solver keeps up its sag.
        let held: Vec<BodyId> = self.holds.keys().map(|&i| BodyId(i)).collect();
        for id in held {
            self.wake(id);
        }
        self.run_slides();
        if !self.hooks.surfaces.is_empty() {
            self.wake_touching(|w, b| w.hooks.surfaces.get(&b.0).is_some_and(|s| s.velocity != Vec3::ZERO));
        }
        // Only moving bodies are visited, so a step costs in proportion to what moves: bodies
        // stirred from outside and dynamic bodies awake before or after the step. Kinematic
        // bodies never sleep in rapier, so they count only when given a new pose.
        let awake = |w: &PhysicsWorld| -> Vec<u32> {
            w.islands
                .active_bodies()
                .filter_map(|h| {
                    w.bodies
                        .get(h)
                        .filter(|rb| rb.is_dynamic())
                        .map(|rb| rb.user_data as u32)
                })
                .collect()
        };
        let stirred = std::mem::take(&mut self.stirred);
        let mut moving: BTreeSet<u32> = stirred.iter().chain(&self.settling).copied().collect();
        self.settling = stirred;
        moving.extend(awake(&self.world));
        // Velocities for approach speeds: center of mass, then (linear, angular) in this step and
        // in the one before. A dynamic body's are both the one before the step, which the solver
        // changes; a kinematic body's takes it to the pose set for this step, which rapier works
        // out only while stepping. Bodies not moving are at rest.
        let dt = self.dt();
        let before: HashMap<u32, Before> = moving
            .iter()
            .map(|&i| {
                let b = &self.bodies[i as usize];
                let rb = &self.world.bodies[b.handle];
                let last = (vec3(rb.linvel()), vec3(rb.angvel()));
                let now = if b.kind == BodyKind::Kinematic {
                    let path = RigidBodyPosition {
                        position: *rb.position(),
                        next_position: *rb.next_position(),
                    };
                    let vel = path.interpolate_velocity(1.0 / dt, rb.local_center_of_mass());
                    (vec3(vel.linvel), vec3(vel.angvel))
                } else {
                    last
                };
                (i, (vec3(rb.center_of_mass()), [now, last]))
            })
            .collect();
        // With nothing awake and nothing stirred rapier's step changes nothing; skip it.
        if !moving.is_empty() {
            self.world.step_with_events(&self.hooks, &());
            moving.extend(awake(&self.world));
        }
        self.steps += 1;
        let steps = self.steps;
        let mut now: BTreeMap<(BodyId, BodyId), Contact> = BTreeMap::new();
        for &i in &moving {
            let b = &self.bodies[i as usize];
            if b.kind == BodyKind::Dynamic {
                self.dirty.insert(i);
            }
            for &ch in self.world.bodies[b.handle].colliders() {
                for pair in self.world.narrow_phase.contact_pairs_with(ch) {
                    let (Some(c1), Some(c2)) = (
                        self.world.colliders.get(pair.collider1),
                        self.world.colliders.get(pair.collider2),
                    ) else {
                        continue;
                    };
                    let (i1, i2) = (c1.user_data as u32, c2.user_data as u32);
                    let other = if i1 == i { i2 } else { i1 };
                    // A pair of two moving bodies is visited from its lower body only.
                    if (moving.contains(&other) && other < i) || self.hooks.ignored(i1, i2) {
                        continue;
                    }
                    let key = (BodyId(i1.min(i2)), BodyId(i1.max(i2)));
                    let limit = if self.touching.contains_key(&key) {
                        END_DIST
                    } else {
                        BEGIN_DIST
                    };
                    // Convex-convex queries are always supported; anything else counts as apart.
                    let Ok(Some(c)) = query::contact(c1.position(), c1.shape(), c2.position(), c2.shape(), QUERY_DIST)
                    else {
                        continue;
                    };
                    let impulse = solved_impulse(pair);
                    if c.dist > limit && impulse <= 0.0 {
                        continue;
                    }
                    // Point on collider 1 and normal from collider 1 toward collider 2; swap so
                    // they belong to a and point from a toward b.
                    let (point, normal) = if i1 == key.0.0 {
                        (vec3(c.point1), vec3(c.normal1))
                    } else {
                        (vec3(c.point2), vec3(c.normal2))
                    };
                    let at = |b: BodyId, k: usize| {
                        before
                            .get(&b.0)
                            .map_or(Vec3::ZERO, |(com, v)| v[k].0 + v[k].1.cross(point - com))
                    };
                    let approach = |k| (at(key.0, k) - at(key.1, k)).dot(normal);
                    // Rapier finds a pair that came close in one long move only a step later. A new
                    // pair that touched before this step met in the last one, at its speed.
                    let mut speed = approach(0);
                    if !self.touching.contains_key(&key) && c.dist + speed * dt <= BEGIN_DIST {
                        speed = approach(1);
                    }
                    now.insert(
                        key,
                        Contact {
                            a: key.0,
                            b: key.1,
                            point,
                            normal,
                            depth: -c.dist,
                            speed,
                            force: impulse / self.world.integration_parameters.dt,
                        },
                    );
                }
            }
        }
        // A pair of two bodies that did not move keeps its state: touching in the last step
        // means touching now, apart stays apart. A pair ignored since then runs out and ends.
        for (&(a, b), t) in &mut self.touching {
            if t.last + 1 == steps && !moving.contains(&a.0) && !moving.contains(&b.0) && !self.hooks.ignored(a.0, b.0)
            {
                t.last = steps;
            }
        }
        let mut events = std::mem::take(&mut self.ended);
        self.touching.retain(|&(a, b), t| {
            if now.contains_key(&(a, b)) || steps - t.last < END_STEPS {
                return true;
            }
            events.push(ContactEvent::End {
                a,
                b,
                steps: t.last - t.since + 1,
            });
            false
        });
        for (key, c) in now {
            match self.touching.get_mut(&key) {
                Some(t) => {
                    t.last = steps;
                    t.contact = c;
                }
                None => {
                    events.push(ContactEvent::Begin(c));
                    self.touching.insert(
                        key,
                        Touch {
                            since: steps,
                            last: steps,
                            contact: c,
                        },
                    );
                }
            }
        }
        self.load_holds(&before);
        // A pair waiting out `END_STEPS` is apart: it carries nothing.
        for t in self.touching.values_mut().filter(|t| t.last != steps) {
            t.contact.force = 0.0;
        }
        events
    }

    /// Pairs touching after the last step, in body order: the contact at their last touching
    /// step and the step they began.
    pub fn touching(&self) -> impl Iterator<Item = (Contact, u64)> + '_ {
        self.touching.values().map(|t| (t.contact, t.since))
    }

    /// Dynamic bodies that moved more than `eps` meters (or about `eps` radians) since the
    /// last call, with their poses now.
    pub fn moved(&mut self, eps: f32) -> Vec<(BodyId, Affine3A)> {
        let mut out = Vec::new();
        let (bodies, world) = (&mut self.bodies, &self.world);
        // Awake bodies stay listed; asleep ones are dropped once checked.
        self.dirty.retain(|&i| {
            let b = &mut bodies[i as usize];
            let rb = &world.bodies[b.handle];
            let p = *rb.position();
            let dt = (p.translation - b.reported.translation).length();
            let dr = turn(p.rotation, b.reported.rotation);
            if dt > eps || dr > eps {
                b.reported = p;
                out.push((BodyId(i), from_pose(&p)));
            }
            !(b.out || rb.is_sleeping())
        });
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use glam::Vec3A;

    const G: f32 = 9.81;

    fn cube(w: &mut RigidWorld, half: f32) -> ShapeId {
        let mut pts = Vec::new();
        for x in [-half, half] {
            for y in [-half, half] {
                for z in [-half, half] {
                    pts.push(Vec3::new(x, y, z));
                }
            }
        }
        w.add_hull(&pts)
    }

    fn body(kind: BodyKind, shape: ShapeId, at: Vec3) -> BodyDesc {
        BodyDesc {
            kind,
            shape,
            pose: Affine3A::from_translation(at),
            material: Material::default(),
            ignore: (0, 0),
        }
    }

    /// A 20 m floor slab with its top at z = 0.
    fn floor(w: &mut RigidWorld) -> BodyId {
        let s = w.add_box(Vec3::new(10.0, 10.0, 0.1));
        w.add_body(body(BodyKind::Static, s, Vec3::new(0.0, 0.0, -0.1)))
    }

    fn begins(e: &[ContactEvent]) -> Vec<(u32, u32)> {
        e.iter()
            .filter_map(|e| match e {
                ContactEvent::Begin(c) => Some((c.a.0, c.b.0)),
                _ => None,
            })
            .collect()
    }

    fn ends(e: &[ContactEvent]) -> Vec<(u32, u32)> {
        e.iter()
            .filter_map(|e| match e {
                ContactEvent::End { a, b, .. } => Some((a.0, b.0)),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn a_dropped_cube_falls_freely_lands_and_sleeps_on_the_floor() {
        let mut w = RigidWorld::new(RigidConfig::default());
        let f = floor(&mut w);
        let s = cube(&mut w, 0.25);
        let mut d = body(BodyKind::Dynamic, s, Vec3::new(0.0, 0.0, 2.25));
        d.material.restitution = 0.0;
        let c = w.add_body(d);
        // 1.25 m of mass: 0.5^3 m^3 at 500 kg/m^3.
        assert!((w.mass(c) - 62.5).abs() < 0.1, "{}", w.mass(c));
        let dt = w.dt();
        let mut events = Vec::new();
        // Free fall over the first 0.3 s matches z0 - g t^2 / 2 to within one step of
        // semi-implicit Euler drift.
        for n in 1..=18 {
            events.extend(w.step());
            let t = n as f32 * dt;
            let z = w.pose(c).translation.z;
            let exact = 2.25 - 0.5 * G * t * t;
            assert!((z - exact).abs() < G * dt * t + 1e-3, "step {n}: z {z}, exact {exact}");
        }
        assert!(events.is_empty());
        let mut landed = None;
        for n in 19..600 {
            let e = w.step();
            if !begins(&e).is_empty() {
                assert_eq!(begins(&e), [(f.0, c.0)]);
                assert!(n < 60, "no contact changes once it settled, step {n}");
                landed.get_or_insert(n);
            }
            events.extend(e);
        }
        // From 2 m the cube lands after sqrt(2 * 2 / g) = 0.639 s, during step 39 at 60 Hz.
        let landed = landed.expect("the cube lands");
        assert!((38..=40).contains(&landed), "landed at step {landed}");
        // The cube tips off its first contact and hangs 6 to 8 mm up for three steps, so that
        // touch ends and a slow one begins, which stays.
        let speeds: Vec<f32> = events
            .iter()
            .filter_map(|e| match e {
                ContactEvent::Begin(c) => Some(c.speed),
                _ => None,
            })
            .collect();
        assert_eq!(ends(&events).len() + 1, speeds.len(), "it rests touching: {events:?}");
        assert!(
            speeds.len() <= 2 && speeds[1..].iter().all(|v| *v < 0.1 * speeds[0]),
            "{events:?}"
        );
        let z = w.pose(c).translation.z;
        assert!((z - 0.25).abs() < 0.01, "rests with its bottom on the floor: z {z}");
        assert!(w.is_sleeping(c), "the cube sleeps after settling");
        let ev = events.iter().find_map(|e| match e {
            ContactEvent::Begin(c) => Some(*c),
            _ => None,
        });
        let ev = ev.unwrap();
        // Floor is a, cube is b: the normal points up into the cube, which hits at about g t.
        assert!(ev.normal.dot(Vec3::Z) > 0.99, "{ev:?}");
        // The floor is still: the approach speed is the cube's, about g t at impact, as a
        // negative dot of the cube's velocity with the normal from the floor into it.
        assert!((ev.speed - G * 0.639).abs() < 0.3, "{ev:?}");
        assert!(w.moved(0.0).len() == 1 && w.moved(1e-6).is_empty());
    }

    #[test]
    fn a_kinematic_box_sweeping_past_a_static_post_touches_it_exactly_while_they_overlap() {
        let mut w = RigidWorld::new(RigidConfig::default());
        let post_shape = w.add_box(Vec3::new(0.05, 0.05, 1.0));
        let post = w.add_body(body(BodyKind::Static, post_shape, Vec3::new(0.0, 0.0, 1.0)));
        let s = cube(&mut w, 0.2);
        let arm = w.add_body(body(BodyKind::Kinematic, s, Vec3::new(-1.0, 0.0, 1.0)));
        // 1.2 m/s along x: 2 cm a step. Faces overlap for x in [-0.25, 0.25].
        let mut first = None;
        let mut last = None;
        let mut events = Vec::new();
        for n in 1..=120 {
            let x = -1.0 + 0.02 * n as f32;
            w.set_kinematic_pose(arm, &Affine3A::from_translation(Vec3::new(x, 0.0, 1.0)));
            let e = w.step();
            assert!((w.time() - n as f64 * w.dt() as f64).abs() < 1e-6);
            if !begins(&e).is_empty() {
                first = Some(x);
            }
            if !ends(&e).is_empty() {
                last = Some(x);
            }
            events.extend(e);
        }
        assert_eq!(begins(&events), [(post.0, arm.0)], "{events:?}");
        assert_eq!(ends(&events), [(post.0, arm.0)], "{events:?}");
        let (first, last) = (first.unwrap(), last.unwrap());
        // The first overlapping pose, and END_STEPS poses after the last overlapping one.
        assert!((first + 0.24).abs() < 1e-4, "began at x {first}");
        assert!(
            (last - (0.24 + 0.02 * END_STEPS as f32)).abs() < 1e-4,
            "ended at x {last}"
        );
        let ContactEvent::End { steps, .. } = events[1] else {
            panic!()
        };
        assert_eq!(steps, 25, "x from -0.24 to 0.24");
        // The static post does not move and the kinematic box goes where it is told.
        assert_eq!(w.pose(post).translation, glam::Vec3A::new(0.0, 0.0, 1.0));
        let c = events.iter().find_map(|e| match e {
            ContactEvent::Begin(c) => Some(*c),
            _ => None,
        });
        // From the post toward the arm, which approaches from -x; 1 cm into the post.
        let c = c.unwrap();
        assert!(c.normal.dot(-Vec3::X) > 0.99, "{c:?}");
        assert!((c.depth - 0.01).abs() < 1e-4, "{c:?}");
        // The arm moves at 1.2 m/s.
        assert!((c.speed - 1.2).abs() < 0.05, "{c:?}");
        // Deep overlap is measured exactly: half way through, the arm is 0.25 m deep.
        let mut w2 = RigidWorld::new(RigidConfig::default());
        let p = w2.add_box(Vec3::new(0.05, 0.05, 1.0));
        w2.add_body(body(BodyKind::Static, p, Vec3::new(0.0, 0.0, 1.0)));
        let s = cube(&mut w2, 0.2);
        w2.add_body(body(BodyKind::Kinematic, s, Vec3::new(0.0, 0.0, 1.0)));
        let ContactEvent::Begin(deep) = w2.step()[0] else {
            panic!()
        };
        assert!((deep.depth - 0.25).abs() < 1e-3, "{deep:?}");
    }

    #[test]
    fn ignored_mounted_and_static_pairs_never_touch() {
        let mut w = RigidWorld::new(RigidConfig::default());
        let s = cube(&mut w, 0.5);
        let at = Vec3::new(0.0, 0.0, 5.0);
        // Two static cubes overlapping.
        w.add_body(body(BodyKind::Static, s, at));
        w.add_body(body(BodyKind::Static, s, at + Vec3::X * 0.5));
        // A kinematic cube mounted on a static one.
        let base = w.add_body(body(BodyKind::Static, s, at + Vec3::Y * 10.0));
        let link = w.add_body(body(BodyKind::Kinematic, s, at + Vec3::Y * 10.3));
        w.ignore_pair(base, link);
        // A kinematic cube in rule 3 side A against a static one on side B.
        let mut a = body(BodyKind::Kinematic, s, at + Vec3::Y * 20.0);
        a.ignore = (1 << 3, 0);
        let mut b = body(BodyKind::Static, s, at + Vec3::Y * 20.3);
        b.ignore = (0, 1 << 3);
        w.add_body(a);
        w.add_body(b);
        // Same side of a rule does not ignore.
        let mut c = body(BodyKind::Kinematic, s, at + Vec3::Y * 30.0);
        c.ignore = (1 << 2, 0);
        let mut d = body(BodyKind::Static, s, at + Vec3::Y * 30.3);
        d.ignore = (1 << 2, 0);
        let (c, d) = (w.add_body(c), w.add_body(d));
        let mut all = Vec::new();
        for _ in 0..10 {
            all.extend(w.step());
        }
        assert_eq!(begins(&all), [(c.0, d.0)], "{all:?}");
    }

    #[test]
    fn a_kinematic_pusher_moves_a_resting_dynamic_box_and_impulses_follow_mass() {
        let mut w = RigidWorld::new(RigidConfig::default());
        floor(&mut w);
        let s = cube(&mut w, 0.25);
        let crate_ = w.add_body(body(BodyKind::Dynamic, s, Vec3::new(0.0, 0.0, 0.25)));
        let p = w.add_box(Vec3::new(0.05, 0.5, 0.2));
        let pusher = w.add_body(body(BodyKind::Kinematic, p, Vec3::new(-1.0, 0.0, 0.25)));
        for _ in 0..30 {
            w.step();
        }
        let x0 = w.pose(crate_).translation.x;
        for n in 1..=90 {
            let x = -1.0 + 0.01 * n as f32;
            w.set_kinematic_pose(pusher, &Affine3A::from_translation(Vec3::new(x, 0.0, 0.25)));
            w.step();
        }
        // The pusher face ends at x = -0.15, so the crate's -x face is pushed past -0.15.
        let x1 = w.pose(crate_).translation.x;
        assert!(x1 - 0.25 > -0.16 && x1 > x0 + 0.05, "crate x {x0} -> {x1}");
        assert!(w.pose(pusher).translation.x > -0.11);
        // An impulse J on mass m sets the velocity change J / m.
        let mut w = RigidWorld::new(RigidConfig {
            gravity: Vec3::ZERO,
            ..RigidConfig::default()
        });
        let s = cube(&mut w, 0.25);
        let c = w.add_body(body(BodyKind::Dynamic, s, Vec3::ZERO));
        assert!(w.apply_impulse(c, Vec3::new(62.5, 0.0, 0.0), None));
        w.step();
        assert!((w.velocity(c).x - 1.0).abs() < 1e-3, "{}", w.velocity(c));
        assert!(w.reset(c));
        w.step();
        assert!(w.pose(c).translation.length() < 1e-6 && w.velocity(c).length() < 1e-6);
        let f = w.add_box(Vec3::ONE);
        let st = w.add_body(body(BodyKind::Static, f, Vec3::X * 5.0));
        assert!(!w.apply_impulse(st, Vec3::X, None) && !w.reset(st));
    }

    #[test]
    fn a_bouncing_cube_touches_once_per_bounce() {
        let mut w = RigidWorld::new(RigidConfig::default());
        floor(&mut w);
        let s = cube(&mut w, 0.25);
        let mut d = body(BodyKind::Dynamic, s, Vec3::new(0.0, 0.0, 1.25));
        d.material.restitution = 0.6;
        let c = w.add_body(d);
        let mut events = Vec::new();
        for _ in 0..600 {
            events.extend(w.step());
        }
        let (b, e) = (begins(&events).len(), ends(&events).len());
        // Restitution combines by average: 0.35 against the floor's default 0.1. Each bounce
        // begins and ends one touch; the last begin stays open.
        assert!(b >= 2 && e == b - 1, "{b} begins, {e} ends: {events:?}");
        assert!((w.pose(c).translation.z - 0.25).abs() < 0.01 && w.is_sleeping(c));
    }

    #[test]
    fn the_same_inputs_give_the_same_events_and_poses() {
        let run = || {
            let mut w = RigidWorld::new(RigidConfig::default());
            floor(&mut w);
            let s = cube(&mut w, 0.2);
            let mut ids = Vec::new();
            for k in 0..6 {
                let at = Vec3::new(k as f32 * 0.15, 0.0, 0.5 + k as f32 * 0.45);
                let mut d = body(BodyKind::Dynamic, s, at);
                d.pose = Affine3A::from_rotation_translation(Quat::from_rotation_z(0.3 * k as f32), at);
                ids.push(w.add_body(d));
            }
            let mut events = Vec::new();
            for _ in 0..240 {
                events.extend(w.step());
            }
            let poses: Vec<_> = ids.iter().map(|&i| w.pose(i)).collect();
            (events, poses)
        };
        let (a, b) = (run(), run());
        assert!(!a.0.is_empty());
        assert_eq!(a, b);
    }

    #[test]
    fn a_flat_point_set_gets_a_thin_box() {
        let mut w = RigidWorld::new(RigidConfig::default());
        let s = w.add_hull(&[Vec3::ZERO, Vec3::X, Vec3::Y, Vec3::new(1.0, 1.0, 0.0)]);
        let plate = w.add_body(body(BodyKind::Static, s, Vec3::ZERO));
        let c = cube(&mut w, 0.1);
        let k = w.add_body(body(BodyKind::Kinematic, c, Vec3::new(0.5, 0.5, 0.09)));
        assert_eq!(begins(&w.step()), [(plate.0, k.0)]);
    }

    #[test]
    fn a_pair_ignored_while_it_touches_ends_and_stays_apart() {
        let mut w = RigidWorld::new(RigidConfig::default());
        let s = cube(&mut w, 0.25);
        let wall = w.add_body(body(BodyKind::Static, s, Vec3::new(0.0, 0.0, 1.0)));
        let arm = w.add_body(body(BodyKind::Kinematic, s, Vec3::new(0.4, 0.0, 1.0)));
        assert_eq!(begins(&w.step()), [(wall.0, arm.0)]);
        // Neither body moves any more.
        for _ in 0..5 {
            assert!(w.step().is_empty());
        }
        w.ignore_pair(arm, wall);
        let events: Vec<_> = (0..10).flat_map(|_| w.step()).collect();
        assert_eq!(ends(&events), [(wall.0, arm.0)], "{events:?}");
        assert_eq!((events.len(), w.touching().count()), (1, 0));
    }

    #[test]
    fn the_last_pose_set_before_a_step_wins_even_when_it_is_the_current_one() {
        let mut w = RigidWorld::new(RigidConfig::default());
        let s = cube(&mut w, 0.25);
        let arm = w.add_body(body(BodyKind::Kinematic, s, Vec3::ZERO));
        w.step();
        w.set_kinematic_pose(arm, &Affine3A::from_translation(Vec3::X));
        w.set_kinematic_pose(arm, &Affine3A::IDENTITY);
        w.step();
        assert!(w.pose(arm).translation.length() < 1e-6, "{:?}", w.pose(arm));
    }

    #[test]
    fn a_kinematic_contact_reports_the_speed_of_the_step_it_began_in() {
        // From `x` by `first`, then by `second`, into a cube at the origin (contact at -0.5).
        let speed = |x: f32, first: f32, second: f32| {
            let mut w = RigidWorld::new(RigidConfig::default());
            let s = cube(&mut w, 0.25);
            w.add_body(body(BodyKind::Static, s, Vec3::ZERO));
            let arm = w.add_body(body(BodyKind::Kinematic, s, Vec3::X * x));
            w.step();
            // Held after the second move: rapier may find the pair only in the step after.
            for x in [x + first, x + first + second, x + first + second] {
                w.set_kinematic_pose(arm, &Affine3A::from_translation(Vec3::X * x));
                if let [ContactEvent::Begin(c)] = w.step()[..] {
                    return c.speed * w.dt();
                }
            }
            panic!("no contact");
        };
        for (x, first, second, moved) in [
            // Near the cube, on its first move and after a slower one.
            (-0.51, 0.05, 0.0, 0.05),
            (-0.53, 0.02, 0.05, 0.05),
            // From too far away for rapier to find the pair in the step they meet.
            (-0.6, 0.12, 0.0, 0.12),
            (-0.6, 0.02, 0.1, 0.1),
        ] {
            let got = speed(x, first, second);
            assert!((got - moved).abs() < 1e-3, "from {x} by {first}, {second}: {got}");
        }
        // A turning arm: 0.1 rad in one step at 1 m from its axis, with q and -q as its pose.
        for sign in [1.0, -1.0] {
            let mut w = RigidWorld::new(RigidConfig::default());
            let s = w.add_hull(&[
                Vec3::new(0.0, -0.05, -0.05),
                Vec3::new(0.0, 0.05, -0.05),
                Vec3::new(0.0, 0.0, 0.05),
                Vec3::new(1.0, -0.05, -0.05),
                Vec3::new(1.0, 0.05, -0.05),
                Vec3::new(1.0, 0.0, 0.05),
            ]);
            let post = cube(&mut w, 0.05);
            let arm = w.add_body(body(BodyKind::Kinematic, s, Vec3::ZERO));
            w.add_body(body(BodyKind::Static, post, Vec3::new(0.95, 0.15, 0.0)));
            w.step();
            let q = Quat::from_rotation_z(0.1) * sign;
            w.set_kinematic_pose(arm, &Affine3A::from_quat(q));
            // Too far for rapier to find the pair before the step after.
            let events = [w.step(), w.step()].concat();
            let [ContactEvent::Begin(c)] = events[..] else {
                panic!("sign {sign}: {events:?}")
            };
            let moved = c.speed * w.dt();
            assert!((0.08..0.11).contains(&moved), "sign {sign}: {moved} m in the step");
        }
    }

    #[test]
    fn a_kinematic_body_moved_into_a_static_one_and_held_there_keeps_touching() {
        let mut w = RigidWorld::new(RigidConfig::default());
        let cube = w.add_box(Vec3::splat(0.25));
        let at = |x: f32| Affine3A::from_translation(Vec3::new(x, 0.0, 1.0));
        let wall = w.add_body(body(BodyKind::Static, cube, Vec3::new(0.0, 0.0, 1.0)));
        let arm = w.add_body(body(BodyKind::Kinematic, cube, Vec3::new(-2.0, 0.0, 1.0)));
        assert!(w.step().is_empty());
        // One jump into the wall, then the same pose every step.
        let mut events = Vec::new();
        for _ in 0..30 {
            w.set_kinematic_pose(arm, &at(-0.4));
            events.extend(w.step());
        }
        assert!(
            matches!(events.as_slice(), [ContactEvent::Begin(c)] if (c.a, c.b) == (wall, arm)),
            "{events:?}"
        );
        assert_eq!(w.touching().count(), 1);
        // Out again: the contact ends.
        let mut events = Vec::new();
        for _ in 0..10 {
            w.set_kinematic_pose(arm, &at(-2.0));
            events.extend(w.step());
        }
        assert!(matches!(events.as_slice(), [ContactEvent::End { .. }]), "{events:?}");
    }

    fn free() -> RigidWorld {
        RigidWorld::new(RigidConfig {
            gravity: Vec3::ZERO,
            ..RigidConfig::default()
        })
    }

    fn push(force: Vec3) -> Force {
        Force::Push {
            force,
            local: false,
            at: None,
        }
    }

    #[test]
    fn a_push_accelerates_by_force_over_mass_and_an_off_center_one_turns_the_body() {
        let mut w = free();
        let s = cube(&mut w, 0.25);
        let c = w.add_body(body(BodyKind::Dynamic, s, Vec3::ZERO));
        // 62.5 kg: 125 N give 2 m/s^2.
        for _ in 0..60 {
            assert_eq!(w.apply_forces(&[(c, push(Vec3::X * 125.0))]), [Vec3::X * 125.0]);
            w.step();
        }
        assert!((w.velocity(c) - Vec3::X * 2.0).length() < 0.01, "{}", w.velocity(c));
        // Without an entry the force is gone and the body coasts.
        for _ in 0..60 {
            w.apply_forces(&[]);
            w.step();
        }
        assert!((w.velocity(c) - Vec3::X * 2.0).length() < 0.01, "{}", w.velocity(c));
        // The same force at the top face also turns it: torque r x F is along +y. A push in the
        // body's own axes follows its turn.
        let d = w.add_body(body(BodyKind::Dynamic, s, Vec3::Y * 5.0));
        let q = Quat::from_rotation_z(std::f32::consts::FRAC_PI_2);
        let mut turned = body(BodyKind::Dynamic, s, Vec3::Y * 10.0);
        turned.pose = Affine3A::from_rotation_translation(q, Vec3::Y * 10.0);
        let e = w.add_body(turned);
        let top = Force::Push {
            force: Vec3::X * 125.0,
            local: false,
            at: Some(Vec3::Z * 0.25),
        };
        let own = Force::Push {
            force: Vec3::X * 125.0,
            local: true,
            at: None,
        };
        let f = w.apply_forces(&[(d, top), (e, own)]);
        assert!((f[1] - Vec3::Y * 125.0).length() < 1e-3, "{f:?}");
        w.step();
        let spin = vec3(w.body(d).angvel());
        // I = m s^2 / 6 for a cube of side s: alpha = 31.25 / 2.604 = 12 rad/s^2.
        assert!((spin - Vec3::Y * 12.0 * w.dt()).length() < 0.01, "{spin}");
        assert!(w.velocity(e).normalize().dot(Vec3::Y) > 0.999);
        // Static bodies feel nothing.
        let wall = w.add_body(body(BodyKind::Static, s, Vec3::X * 50.0));
        assert_eq!(w.apply_forces(&[(wall, push(Vec3::X))]), [Vec3::ZERO]);
    }

    #[test]
    fn a_resting_box_reads_its_weight_and_slides_only_past_the_friction_limit() {
        let mut w = RigidWorld::new(RigidConfig::default());
        let f = floor(&mut w);
        let s = cube(&mut w, 0.25);
        let c = w.add_body(body(BodyKind::Dynamic, s, Vec3::new(0.0, 0.0, 0.25)));
        for _ in 0..120 {
            w.step();
        }
        let weight = 62.5 * G;
        assert!(w.is_sleeping(c));
        let loads = w.loads();
        assert!((loads[&c] / weight - 1.0).abs() < 0.02, "{loads:?}, weight {weight}");
        assert_eq!(loads[&f], loads[&c]);
        // Friction 0.6 holds 0.6 of the weight. Low, so the box slides instead of tipping.
        let limit = 0.6 * weight;
        let low = |k: f32| Force::Push {
            force: Vec3::X * limit * k,
            local: false,
            at: Some(Vec3::Z * -0.2),
        };
        let x0 = w.pose(c).translation.x;
        for _ in 0..240 {
            w.apply_forces(&[(c, low(0.9))]);
            w.step();
        }
        let x1 = w.pose(c).translation.x;
        assert!((x1 - x0).abs() < 0.005, "held by friction, moved {}", x1 - x0);
        assert!(w.is_sleeping(c), "a steady push it withstands lets it sleep");
        for _ in 0..60 {
            w.apply_forces(&[(c, low(1.2))]);
            w.step();
        }
        // The rest of the force accelerates it: 0.2 * 0.6 g for 1 s.
        let v = w.velocity(c).x;
        assert!((v - 0.2 * 0.6 * G).abs() < 0.1, "slides at {v} m/s");
        // Pressed down with twice its weight on top, floor and box carry three.
        w.reset(c);
        for _ in 0..120 {
            w.apply_forces(&[(c, push(Vec3::Z * -2.0 * weight))]);
            w.step();
        }
        assert!((w.loads()[&c] / (3.0 * weight) - 1.0).abs() < 0.02, "{:?}", w.loads());
        // Lifted off, nothing carries it.
        for _ in 0..30 {
            w.apply_forces(&[(c, push(Vec3::Z * 2.0 * weight))]);
            w.step();
        }
        assert!(w.loads().is_empty(), "{:?}", w.loads());
    }

    #[test]
    fn a_spring_hangs_a_box_at_its_stretch_and_pulls_both_ends() {
        let mut w = RigidWorld::new(RigidConfig::default());
        let s = cube(&mut w, 0.25);
        let c = w.add_body(body(BodyKind::Dynamic, s, Vec3::ZERO));
        let hang = Force::Spring {
            to: Anchor::World(Vec3::Z * 3.0),
            at: Some(Vec3::Z * 0.25),
            length: 1.0,
            stiffness: 5000.0,
            damping: 500.0,
        };
        let mut f = Vec::new();
        for _ in 0..600 {
            f = w.apply_forces(&[(c, hang)]);
            w.step();
        }
        // Stretched by m g / k, the spring carries the weight.
        let stretch = 62.5 * G / 5000.0;
        let z = w.pose(c).translation.z;
        assert!((z - (3.0 - 1.0 - stretch - 0.25)).abs() < 1e-3, "hangs at {z}");
        assert!((f[0] - Vec3::Z * 62.5 * G).length() < 1.0, "{f:?}");
        // Two free boxes 2 m apart on a 1 m spring meet at 1 m with their center where it was.
        let mut w = free();
        let s = cube(&mut w, 0.25);
        let a = w.add_body(body(BodyKind::Dynamic, s, Vec3::X * -1.0));
        let b = w.add_body(body(BodyKind::Dynamic, s, Vec3::X * 1.0));
        let pull = Force::Spring {
            to: Anchor::Body(b, None),
            at: None,
            length: 1.0,
            stiffness: 2000.0,
            damping: 400.0,
        };
        for _ in 0..600 {
            w.apply_forces(&[(a, pull)]);
            w.step();
        }
        let (xa, xb) = (w.pose(a).translation.x, w.pose(b).translation.x);
        assert!((xb - xa - 1.0).abs() < 1e-3 && (xa + xb).abs() < 1e-3, "{xa} {xb}");
    }

    #[test]
    fn a_contact_that_carries_nothing_does_not_let_a_swinging_box_sleep() {
        // Hung 3 mm over a floor, close enough to count as touching, and let go 1 cm off its
        // balance: it swings slower than the solver's sleep threshold.
        let mut w = RigidWorld::new(RigidConfig::default());
        floor(&mut w);
        let s = cube(&mut w, 0.25);
        let c = w.add_body(body(BodyKind::Dynamic, s, Vec3::Z * 0.253));
        let stiffness = 5000.0;
        let length = 1.0 + 62.5 * G / stiffness;
        let hang = Force::Spring {
            to: Anchor::World(Vec3::new(0.01, 0.0, 0.253 + length)),
            at: None,
            length: 1.0,
            stiffness,
            damping: 0.0,
        };
        let mut touched = 0;
        for n in 0..1200 {
            w.apply_forces(&[(c, hang)]);
            w.step();
            touched += w.touching().count();
            assert!(!w.is_sleeping(c), "asleep at step {n}, x {}", w.pose(c).translation.x);
        }
        assert!(touched > 100, "touching in {touched} of 1200 steps");
    }

    #[test]
    fn a_body_that_two_opposite_pushes_turn_slowly_stays_awake() {
        let mut w = free();
        let s = cube(&mut w, 0.25);
        let c = w.add_body(body(BodyKind::Dynamic, s, Vec3::ZERO));
        let side = |sign: f32| Force::Push {
            force: Vec3::X * 0.26 * sign,
            local: true,
            at: Some(Vec3::Y * -0.25 * sign),
        };
        // 0.13 N m on 2.604 kg m^2: 0.05 rad/s^2, still under the solver's sleep threshold when
        // it would put a body at rest to sleep.
        for n in 0..300 {
            w.apply_forces(&[(c, side(1.0)), (c, side(-1.0))]);
            w.step();
            assert!(!w.is_sleeping(c), "asleep at step {n}");
        }
        let spin = vec3(w.body(c).angvel()).z;
        assert!((spin - 0.25).abs() < 0.01, "{spin} rad/s after 5 s");
    }

    #[test]
    fn a_spring_at_the_load_limit_settles_and_one_far_above_it_does_not() {
        // The spring pulls sideways on a corner, where turning makes the box lightest.
        let run = |load: f32| {
            let mut w = free();
            let s = cube(&mut w, 0.25);
            let c = w.add_body(body(BodyKind::Dynamic, s, Vec3::ZERO));
            let at = Some(Vec3::splat(0.25));
            let k = load / w.spring_load(c, at, 1.0, 0.0) * 0.5;
            let damping = load / w.spring_load(c, at, 0.0, 1.0) * 0.5;
            let spring = Force::Spring {
                to: Anchor::World(Vec3::new(2.0, 0.0, 0.3)),
                at,
                length: 1.5,
                stiffness: k,
                damping,
            };
            assert!((w.spring_load(c, at, k, damping) / load - 1.0).abs() < 1e-3);
            for _ in 0..1200 {
                w.apply_forces(&[(c, spring)]);
                w.step();
            }
            let tip = w.point(c, at);
            ((tip - Vec3::new(2.0, 0.0, 0.3)).length() - 1.5).abs()
        };
        let off = run(MAX_SPRING_LOAD);
        assert!(off < 0.01, "off its length by {off}");
        let off = run(30.0 * MAX_SPRING_LOAD);
        assert!(off.is_nan() || off >= 0.01, "expected to diverge, off by {off}");
    }

    #[test]
    fn drag_carries_a_box_to_the_flow_and_its_area_is_the_mean_shadow() {
        let mut w = free();
        let s = cube(&mut w, 0.25);
        let c = w.add_body(body(BodyKind::Dynamic, s, Vec3::ZERO));
        // Six faces of 0.25 m^2, a quarter of them.
        assert!((w.mean_area(c) - 0.375).abs() < 1e-4, "{}", w.mean_area(c));
        let factor = 0.5 * 1.2 * 1.05 * 0.375;
        let wind = Force::Drag {
            flow: Vec3::X * 20.0,
            factor,
        };
        let f = w.apply_forces(&[(c, wind)]);
        assert!((f[0] - Vec3::X * factor * 400.0).length() < 1e-2, "{f:?}");
        // dv/dt = f (20 - v)^2 / m gives v = 20 - 20 / (1 + 20 f t / m).
        for _ in 0..600 {
            w.apply_forces(&[(c, wind)]);
            w.step();
        }
        let exact = 20.0 - 20.0 / (1.0 + 20.0 * factor * 10.0 / 62.5);
        assert!((w.velocity(c).x - exact).abs() < 0.05, "{} vs {exact}", w.velocity(c).x);
        // A drag far too strong for the step stops at the flow's speed instead of passing it.
        let storm = Force::Drag {
            flow: Vec3::X * 20.0,
            factor: 1e6,
        };
        for _ in 0..30 {
            w.apply_forces(&[(c, storm)]);
            w.step();
            assert!(w.velocity(c).x < 20.01, "{}", w.velocity(c).x);
        }
        assert!((w.velocity(c).x - 20.0).abs() < 0.01);
        // Two of them on one body share that limit; opposite flows of equal strength cancel.
        let d = w.add_body(body(BodyKind::Dynamic, s, Vec3::Y * 5.0));
        for _ in 0..30 {
            w.apply_forces(&[(d, storm), (d, storm)]);
            w.step();
            assert!(w.velocity(d).x < 20.01, "{}", w.velocity(d).x);
        }
        let against = Force::Drag {
            flow: Vec3::X * -20.0,
            factor: 1e6,
        };
        for _ in 0..200 {
            w.apply_forces(&[(d, storm), (d, against)]);
            w.step();
        }
        assert!(w.velocity(d).length() < 0.01, "{}", w.velocity(d));
    }

    /// A 10 m belt along the x axis of a frame turned by `yaw`, its top at z = 0.
    fn belt(w: &mut RigidWorld, yaw: f32) -> BodyId {
        let s = w.add_box(Vec3::new(5.0, 0.4, 0.05));
        let mut d = body(BodyKind::Static, s, Vec3::ZERO);
        d.pose = Affine3A::from_rotation_z(yaw) * Affine3A::from_translation(Vec3::new(4.0, 0.0, -0.05));
        w.add_body(d)
    }

    #[test]
    fn a_belt_carries_a_box_at_its_speed_and_stops_it() {
        for (yaw, belt_first) in [(0.0, true), (0.0, false), (2.0, true), (2.0, false)] {
            let mut w = RigidWorld::new(RigidConfig::default());
            let along = Affine3A::from_rotation_z(yaw).transform_vector3(Vec3::X);
            let s = cube(&mut w, 0.2);
            let mut d = body(BodyKind::Dynamic, s, Vec3::Z * 0.2);
            d.pose = Affine3A::from_rotation_z(yaw) * d.pose;
            let (b, c) = if belt_first {
                let b = belt(&mut w, yaw);
                (b, w.add_body(d))
            } else {
                let c = w.add_body(d);
                (belt(&mut w, yaw), c)
            };
            for _ in 0..180 {
                w.step();
            }
            assert!(w.is_sleeping(c));
            assert!(w.set_surface(b, Vec3::X * 0.5));
            assert!(!w.set_surface(c, Vec3::X));
            // Friction 0.6 brings it to 0.5 m/s in 0.085 s, over 0.021 m.
            for _ in 0..240 {
                w.step();
            }
            assert!((w.velocity(c) - along * 0.5).length() < 0.005, "{}", w.velocity(c));
            let went = w.pose(c).translation - Vec3A::Z * 0.2;
            let want = 0.5 * 4.0 - 0.5 * 0.5 / (2.0 * 0.6 * G);
            assert!((went.dot(along.into()) - want).abs() < 0.02, "{went} {want}");
            assert!((went.length() - want).abs() < 0.02, "it goes straight: {went}");
            assert!((w.loads()[&c] / (w.mass(c) * G) - 1.0).abs() < 0.02);
            w.set_surface(b, Vec3::ZERO);
            for _ in 0..180 {
                w.step();
            }
            assert!(w.is_sleeping(c));
            assert!((w.pose(c).translation - Vec3A::Z * 0.2).length() - want < 0.05);
        }
    }

    #[test]
    fn a_slow_belt_keeps_its_box_awake_and_a_stop_holds_it_until_it_lifts() {
        let mut w = RigidWorld::new(RigidConfig::default());
        let b = belt(&mut w, 0.0);
        let s = cube(&mut w, 0.2);
        let c = w.add_body(body(BodyKind::Dynamic, s, Vec3::Z * 0.2));
        w.set_surface(b, Vec3::X * 0.02);
        for _ in 0..1200 {
            w.step();
        }
        let x = w.pose(c).translation.x;
        assert!((x - 0.4).abs() < 0.01, "{x} after 20 s at 0.02 m/s");
        // The stop's near side is 0.2 m ahead of the box.
        let gate = w.add_box(Vec3::new(0.05, 0.4, 0.3));
        let at = |z: f32| Vec3::new(x + 0.2 + 0.2 + 0.05, 0.0, z);
        let g = w.add_body(body(BodyKind::Kinematic, gate, at(0.3)));
        w.set_surface(b, Vec3::X * 0.5);
        for _ in 0..600 {
            w.step();
        }
        assert!((w.pose(c).translation.x - x - 0.2).abs() < 0.01);
        // The belt slips under it and presses it on the stop with the friction force. The stop's own
        // friction takes some of the weight off the belt.
        let force = |x, y| w.touching().find(|(t, _)| (t.a, t.b) == (x, y)).unwrap().0.force;
        let (press, on_belt) = (force(c, g), force(b, c));
        assert!(
            (press / (0.6 * on_belt) - 1.0).abs() < 0.02,
            "{press} N, {on_belt} N on the belt"
        );
        assert!(on_belt <= w.mass(c) * G * 1.01 && on_belt + 0.6 * press >= w.mass(c) * G * 0.99);
        w.set_kinematic_pose(g, &Affine3A::from_translation(at(2.0)));
        for _ in 0..120 {
            w.step();
        }
        assert!(w.pose(c).translation.x > x + 0.2 + 0.9);
    }

    #[test]
    fn rollers_carry_a_box_from_one_to_the_next() {
        let mut w = RigidWorld::new(RigidConfig::default());
        let r = 0.03;
        let ring: Vec<Vec3> = (0..24)
            .flat_map(|i| {
                let a = i as f32 / 24.0 * std::f32::consts::TAU;
                [-0.4, 0.4].map(|y| Vec3::new(r * a.cos(), y, r * a.sin()))
            })
            .collect();
        let s = w.add_hull(&ring);
        for i in 0..40 {
            let b = w.add_body(body(BodyKind::Static, s, Vec3::new(i as f32 * 0.1, 0.0, -r)));
            w.set_surface(b, Vec3::X * 0.5);
        }
        let c = cube(&mut w, 0.2);
        let c = w.add_body(body(BodyKind::Dynamic, c, Vec3::new(0.25, 0.0, 0.2)));
        for _ in 0..300 {
            w.step();
        }
        let p = w.pose(c).translation;
        assert!((p.x - 0.25 - 2.5).abs() < 0.05, "{p}");
        assert!(p.y.abs() < 0.01 && (p.z - 0.2).abs() < 0.005, "{p}");
    }

    #[test]
    fn a_box_meets_no_roller_with_its_front_edge() {
        let mut w = RigidWorld::new(RigidConfig::default());
        let r = 0.03;
        let ring: Vec<Vec3> = (0..24)
            .flat_map(|i| {
                let a = i as f32 / 24.0 * std::f32::consts::TAU;
                [-0.4, 0.4].map(|y| Vec3::new(r * a.cos(), y, r * a.sin()))
            })
            .collect();
        let s = w.add_hull(&ring);
        let rollers: Vec<BodyId> = (0..120)
            .map(|i| w.add_body(body(BodyKind::Static, s, Vec3::new(i as f32 * 0.1, 0.0, -r))))
            .collect();
        let c = cube(&mut w, 0.2);
        let c = w.add_body(body(BodyKind::Dynamic, c, Vec3::new(0.25, 0.0, 0.2)));
        let run = |w: &mut RigidWorld, speed: f32, steps: usize| {
            for &b in &rollers {
                w.set_surface(b, Vec3::X * speed);
            }
            let from = w.pose(c).translation.x;
            for _ in 0..steps {
                w.step();
                let (up, z) = (w.velocity(c).z, w.pose(c).translation.z);
                assert!(up.abs() < 0.1 && (z - 0.2).abs() < 0.005, "{up} m/s, {z} m");
            }
            w.pose(c).translation.x - from
        };
        run(&mut w, 1.0, 60);
        let way = run(&mut w, 1.0, 300);
        assert!((way - 5.0).abs() < 0.05, "{way}");
        // It slides over standing rollers the same way.
        run(&mut w, 2.0, 60);
        let way = run(&mut w, 0.0, 60);
        assert!(way > 0.2, "{way}");
    }

    #[test]
    fn a_box_that_just_touches_a_roller_is_not_thrown() {
        let r = 0.035;
        let ring: Vec<Vec3> = (0..24)
            .flat_map(|i| {
                let a = i as f32 / 24.0 * std::f32::consts::TAU;
                [-0.3, 0.3].map(|y| Vec3::new(r * a.cos(), y, r * a.sin()))
            })
            .collect();
        let mut thrown = Vec::new();
        for i in 0..4000 {
            // Heights around touching, with an edge over a roller's axis, where parry may return
            // the normal upside down.
            let (dx, dz) = ((i % 40) as f32 * 1e-6 - 2e-5, (i / 40) as f32 * 1e-6 - 5e-5);
            let mut w = RigidWorld::new(RigidConfig::default());
            let s = w.add_hull(&ring);
            for k in 0..5 {
                w.add_body(body(BodyKind::Static, s, Vec3::new(10.85 + k as f32 * 0.1, 8.0, 0.9)));
            }
            let c = cube(&mut w, 0.2);
            let c = w.add_body(body(BodyKind::Dynamic, c, Vec3::new(11.05 + dx, 8.0, 1.135 + dz)));
            for _ in 0..3 {
                w.step();
            }
            if w.velocity(c).length() > 0.2 {
                thrown.push((dx, dz, w.velocity(c)));
            }
        }
        assert!(
            thrown.is_empty(),
            "{} of 4000 thrown, such as {:?}",
            thrown.len(),
            thrown[0]
        );
    }

    #[test]
    fn a_hold_carries_weight_and_acceleration_and_lets_go() {
        let mut w = RigidWorld::new(RigidConfig::default());
        let f = floor(&mut w);
        let s = cube(&mut w, 0.2);
        let grip = w.add_box(Vec3::splat(0.05));
        // The gripper is 0.01 m above the box and off its middle.
        let c = w.add_body(body(BodyKind::Dynamic, s, Vec3::Z * 0.2));
        let at = |z: f32| Affine3A::from_translation(Vec3::new(0.1, 0.0, 0.46 + z));
        let g = w.add_body(body(BodyKind::Kinematic, grip, Vec3::from(at(0.0).translation)));
        for _ in 0..180 {
            w.step();
        }
        assert!((w.distance(g, c, 0.05).unwrap() - 0.01).abs() < 1e-3);
        assert_eq!(w.distance(g, c, 0.005), None);
        assert!(w.hold(g, c) && !w.hold(g, c) && !w.hold(c, g) && !w.hold(f, g));
        let weight = w.mass(c) * G;
        // Up at 2 m/s^2 for 0.5 s, on at 1 m/s for 0.5 s, then still.
        let height = |t: f32| match t {
            t if t < 0.5 => t * t,
            t if t < 1.0 => 0.25 + (t - 0.5),
            _ => 0.75,
        };
        for i in 1..=180 {
            let t = i as f32 / 60.0;
            w.set_kinematic_pose(g, &at(height(t)));
            w.step();
            let h = w.held().next().unwrap();
            assert_eq!((h.by, h.body), (g, c));
            let up = w.pose(c).translation - Vec3A::new(0.0, 0.0, 0.2 + height(t));
            assert!(up.length() < 0.01, "step {i}: off by {up}");
            let want = match i {
                12..=28 => w.mass(c) * (G + 2.0),
                42..=58 | 90.. => weight,
                _ => continue,
            };
            assert!(
                (h.force / want - 1.0).abs() < 0.03,
                "step {i}: {} N, want {want} N",
                h.force
            );
        }
        assert_eq!(w.loads().get(&c), None);
        // Held still it may sleep; the gripper wakes it.
        for _ in 0..600 {
            w.step();
        }
        for i in 1..=60 {
            w.set_kinematic_pose(g, &at(0.75 - 0.2 * i as f32 / 60.0));
            w.step();
        }
        assert!((w.pose(c).translation.z - 0.75).abs() < 0.01);
        assert!(w.release(c) && !w.release(c));
        assert_eq!(w.held().count(), 0);
        for _ in 0..180 {
            w.step();
        }
        assert!((w.pose(c).translation.z - 0.2).abs() < 0.005 && w.is_sleeping(c));
        assert!(w.touching().any(|(t, _)| (t.a, t.b) == (f, c)));
        assert!(w.hold(g, c) && w.reset(c));
        assert_eq!(w.held().count(), 0);
    }
    #[test]
    fn a_held_box_pressed_a_little_on_the_floor_loads_its_hold_a_little() {
        let mut w = RigidWorld::new(RigidConfig::default());
        floor(&mut w);
        let s = cube(&mut w, 0.2);
        let grip = w.add_box(Vec3::splat(0.05));
        let c = w.add_body(body(BodyKind::Dynamic, s, Vec3::Z * 0.2));
        let at = |z: f32| Vec3::new(0.3, 0.0, 0.2 + z);
        let g = w.add_body(body(BodyKind::Kinematic, grip, at(0.0)));
        for _ in 0..180 {
            w.step();
        }
        w.hold(g, c);
        w.step();
        assert!(
            w.held().next().unwrap().force < 0.01 * w.mass(c) * G,
            "taking it adds no load"
        );
        // Down 0.2 mm over 20 steps: the spring of the hold is mass * (2 pi HOLD_HZ)^2.
        let press = 0.0002;
        for i in 1..=60 {
            let z = -press * (i as f32 / 20.0).min(1.0);
            w.set_kinematic_pose(g, &Affine3A::from_translation(at(z)));
            w.step();
            let most = w.mass(c) * (std::f32::consts::TAU * HOLD_HZ).powi(2) * press;
            let force = w.held().next().unwrap().force;
            assert!(
                force < 1.5 * most && force < 0.15 * w.mass(c) * G,
                "step {i}: {force} N, {most} N"
            );
        }
    }

    #[test]
    fn a_turning_holder_keeps_its_box_where_its_rotation_changes_sign() {
        // Half a turn about z, as a robot arm makes, on top of a level gripper: the quaternion
        // taken from the matrix changes sign on the way.
        let turned = |a: f32| {
            let level = Affine3A::from_rotation_y(std::f32::consts::FRAC_PI_2);
            Affine3A::from_rotation_z(a) * Affine3A::from_translation(Vec3::new(2.0, 0.0, 1.0)) * level
        };
        for from in [0.0, 1.5, 3.0, 4.5] {
            let mut w = RigidWorld::new(RigidConfig::default());
            let s = cube(&mut w, 0.2);
            let grip = w.add_box(Vec3::splat(0.05));
            let mut d = body(BodyKind::Kinematic, grip, Vec3::ZERO);
            d.pose = turned(from);
            let g = w.add_body(d);
            let mut d = body(BodyKind::Dynamic, s, Vec3::ZERO);
            d.pose = turned(from) * Affine3A::from_translation(Vec3::Z * 0.3);
            let c = w.add_body(d);
            w.hold(g, c);
            for i in 0..=180 {
                // 1 rad/s after a second of speeding up.
                let t = i as f32 / 60.0;
                let a = from + if t < 1.0 { t * t / 2.0 } else { t - 0.5 };
                w.set_kinematic_pose(g, &turned(a));
                w.step();
                let off = turned(a).inverse().transform_point3(w.pose(c).translation.into()) - Vec3::Z * 0.3;
                assert!(off.length() < 0.03, "from {from}, step {i}: {off}");
                let most = w.mass(c) * (G + 2.3 * 1.5);
                let load = w.held().next().unwrap().force;
                assert!(load < most, "from {from}, step {i}: {load} N");
            }
        }
    }
    /// A 0.8 m steel plate, its bottom 0.6 m above the floor, that slides 0.55 m down.
    fn ram(w: &mut RigidWorld) -> BodyId {
        let s = w.add_box(Vec3::new(0.4, 0.4, 0.05));
        let mut d = body(BodyKind::Dynamic, s, Vec3::new(0.0, 0.0, 0.65));
        d.material.density = 3000.0;
        let id = w.add_body(d);
        assert!(w.slide(id, Vec3::Z, [-0.55, 0.0]));
        id
    }

    #[test]
    fn a_ram_presses_with_its_force_and_returns() {
        let mut w = RigidWorld::new(RigidConfig::default());
        floor(&mut w);
        let s = cube(&mut w, 0.2);
        let c = w.add_body(body(BodyKind::Dynamic, s, Vec3::new(0.1, 0.05, 0.2)));
        let r = ram(&mut w);
        let weight = w.mass(c) * G;
        for _ in 0..60 {
            w.step();
        }
        // Nothing drives it: it hangs where it is although nothing carries it.
        assert!(w.slid(r).unwrap().abs() < 1e-3, "{:?}", w.slid(r));
        let axes = BTreeMap::from([(c, Vec3::Z)]);
        assert_eq!(
            w.squeeze(&axes).get(&c).copied().unwrap_or(0.0),
            0.0,
            "resting is no squeeze"
        );
        // 0.2 m to the cube at 0.25 m/s.
        assert!(w.drive(r, -0.5, 0.25, 3000.0));
        for _ in 0..30 {
            w.step();
        }
        let x = w.slid(r).unwrap();
        assert!((x + 0.125).abs() < 0.005, "moves at its speed: {x}");
        for _ in 0..120 {
            w.step();
        }
        let force = |w: &RigidWorld, a: BodyId, b: BodyId| {
            let t = w.touching().find(|(t, _)| (t.a, t.b) == (a, b));
            t.map_or(0.0, |(t, _)| t.force)
        };
        let (top, bottom) = (force(&w, c, r), force(&w, BodyId(0), c));
        assert!((top / 3000.0 - 1.0).abs() < 0.03, "pressed with {top} N");
        assert!(
            (bottom / (3000.0 + weight) - 1.0).abs() < 0.03,
            "carried with {bottom} N"
        );
        assert!(
            (w.squeeze(&axes)[&c] / 3000.0 - 1.0).abs() < 0.03,
            "{:?}",
            w.squeeze(&axes)
        );
        // The off-center cube does not tilt or move the ram.
        let p = w.pose(r);
        assert!(p.translation.truncate().length() < 1e-3, "{p:?}");
        assert!(p.transform_vector3(Vec3::Z).z > 0.9999, "{p:?}");
        let sunk = -0.2 - w.slid(r).unwrap();
        assert!(sunk < 0.01, "the ram sinks {sunk} m into the cube");
        w.drive(r, 0.0, 0.25, 3000.0);
        for _ in 0..180 {
            w.step();
        }
        assert!(w.slid(r).unwrap().abs() < 1e-3 && w.is_sleeping(r), "{:?}", w.slid(r));
        assert!(!w.slide(r, Vec3::Z, [0.0, 1.0]) && !w.slide(BodyId(0), Vec3::Z, [0.0, 1.0]));
        assert!(!w.drive(c, 0.0, 1.0, 1.0));
    }

    #[test]
    fn a_lift_raises_what_its_force_can_carry() {
        let mut w = RigidWorld::new(RigidConfig::default());
        floor(&mut w);
        let r = {
            let s = w.add_box(Vec3::new(0.4, 0.4, 0.05));
            let id = w.add_body(body(BodyKind::Dynamic, s, Vec3::new(0.0, 0.0, 0.1)));
            assert!(w.slide(id, Vec3::Z, [0.0, 1.0]));
            id
        };
        let s = cube(&mut w, 0.2);
        let c = w.add_body(body(BodyKind::Dynamic, s, Vec3::new(0.0, 0.0, 0.35)));
        let weight = w.mass(c) * G;
        w.drive(r, 0.5, 0.25, weight * 0.9);
        for _ in 0..180 {
            w.step();
        }
        assert!(w.slid(r).unwrap() < 0.01, "too weak: {:?}", w.slid(r));
        w.drive(r, 0.5, 0.25, weight * 1.5);
        for _ in 0..300 {
            w.step();
        }
        assert!((w.slid(r).unwrap() - 0.5).abs() < 0.002, "{:?}", w.slid(r));
        assert!((w.pose(c).translation.z - 0.85).abs() < 0.005, "{:?}", w.pose(c));
        // A lift that loses its force while it rests comes down.
        for _ in 0..120 {
            w.step();
        }
        w.drive(r, 0.5, 0.25, weight * 0.5);
        for _ in 0..180 {
            w.step();
        }
        assert!(w.slid(r).unwrap() < 0.01, "{:?}", w.slid(r));
    }

    #[test]
    fn a_pressed_box_given_a_flatter_shape_keeps_its_mass_and_the_ram_follows() {
        let mut w = RigidWorld::new(RigidConfig::default());
        floor(&mut w);
        // Origin at the bottom, so the flatter shape stays on the floor.
        let slab = |w: &mut RigidWorld, side: f32, h: f32| {
            let pts: Vec<Vec3> = (0..8)
                .map(|k| {
                    let s = |b: i32| if k >> b & 1 == 0 { -0.5 } else { 0.5 };
                    Vec3::new(s(0) * side, s(1) * side, (s(2) + 0.5) * h)
                })
                .collect();
            w.add_hull(&pts)
        };
        let (tall, flat) = (slab(&mut w, 0.4, 0.4), slab(&mut w, 0.45, 0.25));
        let c = w.add_body(body(BodyKind::Dynamic, tall, Vec3::ZERO));
        let r = ram(&mut w);
        let mass = w.mass(c);
        w.drive(r, -0.55, 0.25, 3000.0);
        for _ in 0..180 {
            w.step();
        }
        assert!((w.slid(r).unwrap() + 0.2).abs() < 0.01, "{:?}", w.slid(r));
        w.set_shape(c, flat);
        let mut events = Vec::new();
        for _ in 0..180 {
            events.extend(w.step());
        }
        assert!((w.slid(r).unwrap() + 0.35).abs() < 0.01, "{:?}", w.slid(r));
        assert!((w.mass(c) - mass).abs() < 1e-3 * mass, "{} -> {}", mass, w.mass(c));
        assert!(
            w.pose(c).translation.length() < 0.01,
            "it stays in place: {:?}",
            w.pose(c)
        );
        // The ram leaves the old top and meets the new one; the floor contact goes on.
        assert_eq!((begins(&events), ends(&events)), (vec![(c.0, r.0)], vec![(c.0, r.0)]));
        let axes = BTreeMap::from([(c, Vec3::Z)]);
        assert!(
            (w.squeeze(&axes)[&c] / 3000.0 - 1.0).abs() < 0.03,
            "{:?}",
            w.squeeze(&axes)
        );
    }

    #[test]
    fn a_body_taken_out_leaves_no_trace_and_comes_back_at_rest() {
        let mut w = RigidWorld::new(RigidConfig::default());
        let f = floor(&mut w);
        let s = cube(&mut w, 0.2);
        let below = w.add_body(body(BodyKind::Dynamic, s, Vec3::new(0.0, 0.0, 0.2)));
        let above = w.add_body(body(BodyKind::Dynamic, s, Vec3::new(0.0, 0.0, 0.6)));
        let gate = Affine3A::from_translation(Vec3::new(3.0, 0.0, 0.2));
        let run = |w: &mut RigidWorld, n: usize| -> Vec<ContactEvent> { (0..n).flat_map(|_| w.step()).collect() };
        run(&mut w, 120);
        assert_eq!(w.touching().count(), 2);

        assert!(w.take_out(below) && w.is_out(below) && !w.take_out(below));
        let events = run(&mut w, 120);
        // Both of its contacts end, and the box on it falls to the floor.
        let of_below: Vec<_> = ends(&events)
            .into_iter()
            .filter(|p| p.1 == below.0 || p.0 == below.0)
            .collect();
        assert_eq!(of_below, [(f.0, below.0), (below.0, above.0)]);
        assert_eq!(begins(&events), [(f.0, above.0)]);
        assert!(
            (w.pose(above).translation.z - 0.2).abs() < 0.005,
            "{}",
            w.pose(above).translation.z
        );
        // Out, it takes no force, is not held and is in nobody's way, though it is where the other
        // box now lies.
        assert!(!w.apply_impulse(below, Vec3::X * 100.0, None) && !w.hold(f, below));
        assert_eq!(w.distance(above, below, 1.0), None);
        assert!(w.room(below, &gate, 0.05));
        let push = Force::Push {
            force: Vec3::X * 500.0,
            local: false,
            at: None,
        };
        let to = |to| Force::Spring {
            to: Anchor::Body(to, None),
            at: None,
            length: 0.0,
            stiffness: 100.0,
            damping: 0.0,
        };
        let forces = [(below, push), (below, to(above)), (above, to(below))];
        assert_eq!(w.apply_forces(&forces), [Vec3::ZERO; 3]);
        let events = run(&mut w, 60);
        assert!(events.is_empty(), "{events:?}");
        assert!(w.is_sleeping(below));
        assert_eq!(w.pose(below).translation, Vec3A::new(0.0, 0.0, 0.2));

        // Back in: no room where the other box lies, some 5 cm beside it.
        let beside = |x: f32| Affine3A::from_translation(Vec3::new(x, 0.0, 0.2));
        assert!(!w.room(below, &beside(0.0), 0.05) && !w.room(below, &beside(0.44), 0.05));
        assert!(w.room(below, &beside(0.46), 0.05));
        assert!(w.put_in(below, &gate) && !w.put_in(below, &gate));
        // It takes its room at once, before the next step.
        assert!(!w.room(above, &gate, 0.05) && w.room(above, &beside(0.0), 0.05));
        assert_eq!(w.velocity(below), Vec3::ZERO);
        assert_eq!(begins(&run(&mut w, 60)), [(f.0, below.0)]);
        let at = w.pose(below).translation;
        assert!((at - gate.translation).length() < 0.005, "{at}");
        assert!((w.loads()[&below] / (w.mass(below) * G) - 1.0).abs() < 0.02);
    }

    #[test]
    fn a_belt_carries_a_box_the_same_way_each_time_it_comes_in() {
        let mut w = RigidWorld::new(RigidConfig::default());
        let b = belt(&mut w, 0.0);
        w.set_surface(b, Vec3::X * 0.5);
        let s = cube(&mut w, 0.2);
        let c = w.add_body(body(BodyKind::Dynamic, s, Vec3::new(0.0, 3.0, 0.2)));
        w.take_out(c);
        let gate = Affine3A::from_translation(Vec3::new(0.0, 0.0, 0.2));
        let mut trip = || {
            assert!(w.put_in(c, &gate));
            for _ in 0..240 {
                w.step();
            }
            let at = w.pose(c).translation;
            assert!(w.take_out(c));
            for _ in 0..30 {
                w.step();
            }
            at
        };
        let first = trip();
        assert!((first.x - 2.0).abs() < 0.1, "{first}");
        for _ in 0..5 {
            let again = trip();
            assert!((again - first).length() < 1e-3, "{again} after {first}");
        }
    }
}
