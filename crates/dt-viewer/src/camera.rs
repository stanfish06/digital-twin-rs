//! The orbit camera, the places a document names for it, and its flights between them (record D55).

use crate::map::Goal;
use crate::twin::Twin;
use dt_data::{CameraSpec, PartRef};
use dt_renderer::Camera;
use dt_scenegen::View;
use glam::Vec3;
use serde::{Deserialize, Serialize};
use std::f32::consts::{PI, TAU};

/// Highest and lowest pitch, short of straight up and down where the yaw has no meaning.
const MAX_PITCH: f32 = 1.55;

/// Orbit camera around a target point.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct Orbit {
    pub target: Vec3,
    pub yaw: f32,
    pub pitch: f32,
    pub distance: f32,
    pub fov_y_deg: f32,
}

impl Orbit {
    pub fn from_view(v: &View) -> Self {
        let (eye, target) = v.pose(0.0);
        Self::looking(eye, target, v.fov_y_deg)
    }

    /// The camera at `eye`, looking at `target`.
    pub fn looking(eye: Vec3, target: Vec3, fov_y_deg: f32) -> Self {
        let d = eye - target;
        let distance = d.length().max(0.1);
        Self {
            target,
            yaw: d.y.atan2(d.x),
            pitch: (d.z / distance).asin(),
            distance,
            fov_y_deg,
        }
    }

    pub fn camera(&self) -> Camera {
        let d = Vec3::new(
            self.pitch.cos() * self.yaw.cos(),
            self.pitch.cos() * self.yaw.sin(),
            self.pitch.sin(),
        );
        Camera {
            eye: self.target + d * self.distance,
            target: self.target,
            fov_y_deg: self.fov_y_deg,
        }
    }

    fn half_tan(&self) -> f32 {
        (self.fov_y_deg.to_radians() * 0.5).tan()
    }

    /// The view of `goal` from the same side.
    pub fn at(&self, goal: &Goal) -> Self {
        Self {
            target: goal.to,
            pitch: self.pitch.max(GOAL_PITCH),
            distance: goal
                .radius
                .map_or(self.distance, |r| (1.2 * r / self.half_tan()).max(1.0)),
            ..*self
        }
    }

    /// The view of a ball from the same side, with room for 4 of them across the picture.
    pub fn around(&self, center: Vec3, radius: f32) -> Self {
        Self {
            target: center,
            distance: (4.0 * radius / self.half_tan()).max(1.0),
            ..*self
        }
    }

    /// The same view from `k` times the distance.
    pub fn scaled(&self, k: f32) -> Self {
        Self {
            distance: self.distance * k,
            ..*self
        }
    }

    /// Whether the two show the same picture, give or take a pixel.
    pub fn near(&self, o: &Self) -> bool {
        let turn = (self.yaw - o.yaw + PI).rem_euclid(TAU) - PI;
        self.target.distance(o.target) < 1e-3 * self.distance
            && (self.distance / o.distance - 1.0).abs() < 1e-3
            && turn.abs() < 1e-3
            && (self.pitch - o.pitch).abs() < 1e-3
            && (self.fov_y_deg - o.fov_y_deg).abs() < 0.05
    }

    /// The camera with every number in its range; None when one is not finite.
    fn checked(self) -> Option<Self> {
        let finite = self.target.is_finite()
            && [self.yaw, self.pitch, self.distance, self.fov_y_deg]
                .iter()
                .all(|x| x.is_finite());
        finite.then(|| Self {
            pitch: self.pitch.clamp(-MAX_PITCH, MAX_PITCH),
            distance: self.distance.max(0.05),
            fov_y_deg: self.fov_y_deg.clamp(1.0, 150.0),
            ..self
        })
    }
}

/// Lowest pitch of the view of a `Goal`, in radians, so that halls in front do not hide it.
const GOAL_PITCH: f32 = 0.45;

/// Where `spec` puts the camera that is at `now`: names are looked up in the document, then in
/// `views` of the scene file. None when there is no such view or part.
pub fn resolve(spec: &CameraSpec, now: &Orbit, twin: &Twin, views: &[View]) -> Option<Orbit> {
    let of_scene = |name: &str| views.iter().find(|v| v.name == name).map(Orbit::from_view);
    let CameraSpec::Named(name) = spec else {
        return place(spec, now, twin);
    };
    match twin.world.document.views.iter().find(|v| &v.name == name) {
        // A view that stands for one of the scene's; it cannot name another view of the document.
        Some(v) => match &v.camera {
            CameraSpec::Named(other) => of_scene(other),
            camera => place(camera, now, twin),
        },
        None => of_scene(name),
    }
}

fn place(spec: &CameraSpec, now: &Orbit, twin: &Twin) -> Option<Orbit> {
    let turned = |o: Orbit, yaw: Option<f32>, pitch: Option<f32>, distance: Option<f32>| Orbit {
        yaw: yaw.map_or(o.yaw, f32::to_radians),
        pitch: pitch.map_or(o.pitch, f32::to_radians),
        distance: distance.unwrap_or(o.distance),
        ..o
    };
    match spec {
        CameraSpec::Named(_) => None,
        CameraSpec::Eye(e) => Orbit::looking(e.eye.into(), e.target.into(), e.fov.unwrap_or(now.fov_y_deg)).checked(),
        CameraSpec::Orbit(s) => {
            let o = Orbit {
                target: s.target.into(),
                fov_y_deg: s.fov.unwrap_or(now.fov_y_deg),
                ..*now
            };
            turned(o, s.yaw, s.pitch, s.distance).checked()
        }
        CameraSpec::Part(s) => {
            let id = match &s.part {
                PartRef::Id(id) => *id,
                PartRef::Nth { family, n } => twin.part_id(family, *n)?,
                PartRef::Template(_) => return None,
            };
            let [x, y, z, r] = twin.part_sphere(id)?;
            let o = Orbit {
                fov_y_deg: s.fov.unwrap_or(now.fov_y_deg),
                ..*now
            };
            turned(o.around(Vec3::new(x, y, z), r), s.yaw, s.pitch, s.distance).checked()
        }
    }
}

/// How a flight spends its time.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Ease {
    /// Starts and ends at rest.
    InOut,
    /// Starts at full speed: the camera was already on its way in the picture before.
    Out,
    /// Starts at rest and comes closer and closer to its end, for a wait of unknown length.
    Settle,
}

/// Zooming out per distance: the `rho` of van Wijk and Nuij, "Smooth and efficient zooming and
/// panning" (2003). Higher flights are shorter and show more of the way.
const RHO: f64 = 1.2;
/// Pitch at the top of a high flight, in radians: a camera that backs off from eye level would go
/// through the machines behind it.
const TOP_PITCH: f32 = 0.9;

/// The camera on its way between two views. The target moves in a straight line while the camera
/// backs off and comes closer again, on the path that shows the way with the least movement in the
/// picture (van Wijk and Nuij). It turns the short way round.
#[derive(Clone, Copy, Debug)]
pub struct Flight {
    from: Orbit,
    pub to: Orbit,
    /// Turn from `from` to `to`, the short way.
    turn: f32,
    /// Length of the path in the units of the paper.
    length: f64,
    seconds: f32,
    ease: Ease,
    /// Share of the time that has passed.
    t: f32,
}

impl Flight {
    /// Without `seconds` the time follows from the length of the path.
    pub fn new(from: Orbit, to: Orbit, seconds: Option<f32>, ease: Ease) -> Self {
        let turn = (to.yaw - from.yaw + PI).rem_euclid(TAU) - PI;
        let mut f = Self {
            from,
            to,
            turn,
            length: 0.0,
            seconds: 0.0,
            ease,
            t: 0.0,
        };
        f.length = f.path().1;
        let around = (turn.abs() + (to.pitch - from.pitch).abs()) / PI;
        f.seconds = seconds.unwrap_or((0.45 + 0.28 * f.length as f32 + 0.5 * around).clamp(0.5, 2.0));
        f
    }

    /// Widths of the picture at both ends, the distance between the targets, the path's length and
    /// its start parameter.
    fn path(&self) -> ([f64; 3], f64, f64) {
        let width = |o: &Orbit| f64::from(2.0 * o.distance * o.half_tan()).max(1e-6);
        let (w0, w1) = (width(&self.from), width(&self.to));
        let d = f64::from(self.from.target.distance(self.to.target));
        if d < 1e-6 * w0.max(w1) {
            return ([w0, w1, 0.0], (w1 / w0).ln().abs() / RHO, 0.0);
        }
        let b = |w: f64, sign: f64| (w1 * w1 - w0 * w0 + sign * RHO.powi(4) * d * d) / (2.0 * w * RHO * RHO * d);
        let r = |b: f64| -b.asinh();
        let (r0, r1) = (r(b(w0, 1.0)), r(b(w1, -1.0)));
        ([w0, w1, d], (r1 - r0) / RHO, r0)
    }

    pub fn done(&self) -> bool {
        self.t >= if self.ease == Ease::Settle { 2.0 } else { 1.0 }
    }

    /// The camera `dt` seconds later.
    pub fn step(&mut self, dt: f32) -> Orbit {
        self.t += dt / self.seconds.max(1e-3);
        if self.done() {
            return self.to;
        }
        let t = self.t;
        self.pose(match self.ease {
            Ease::InOut => t * t * t * (t * (t * 6.0 - 15.0) + 10.0),
            Ease::Out => 1.0 - (1.0 - t).powi(3),
            // A critically damped spring.
            Ease::Settle => 1.0 - (1.0 + 6.0 * t) * (-6.0 * t).exp(),
        })
    }

    /// The camera at share `s` of the path.
    fn pose(&self, s: f32) -> Orbit {
        let (a, b) = (&self.from, &self.to);
        let ([w0, w1, d], length, r0) = self.path();
        let k = f64::from(s);
        let straight = w0 * (w1 / w0).powf(k);
        let (along, width) = if d == 0.0 {
            (k, straight)
        } else {
            let r = RHO * length * k + r0;
            let along = w0 / (RHO * RHO * d) * (r0.cosh() * r.tanh() - r0.sinh());
            (along, w0 * r0.cosh() / r.cosh())
        };
        // How far above the direct zoom the flight is, 0 to 1.
        let lift = (1.0 - straight / width).clamp(0.0, 1.0) as f32;
        let pitch = a.pitch + (b.pitch - a.pitch) * s;
        let fov_y_deg = a.fov_y_deg + (b.fov_y_deg - a.fov_y_deg) * s;
        let o = Orbit {
            target: a.target.lerp(b.target, along.clamp(0.0, 1.0) as f32),
            yaw: a.yaw + self.turn * s,
            pitch: pitch + (TOP_PITCH - pitch).max(0.0) * lift,
            distance: 1.0,
            fov_y_deg,
        };
        Orbit {
            distance: width as f32 / (2.0 * o.half_tan()),
            ..o
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn orbit(target: Vec3, yaw: f32, pitch: f32, distance: f32) -> Orbit {
        Orbit {
            target,
            yaw,
            pitch,
            distance,
            fov_y_deg: 50.0,
        }
    }

    fn fly(mut f: Flight) -> Vec<Orbit> {
        let mut out = Vec::new();
        while !f.done() {
            out.push(f.step(1.0 / 120.0));
        }
        out
    }

    #[test]
    fn a_flight_ends_with_the_whole_goal_in_view() {
        let from = orbit(Vec3::new(5.0, 0.0, 1.0), 0.3, 0.1, 4.0);
        let goal = Goal {
            to: Vec3::new(80.0, 40.0, 3.0),
            radius: Some(12.0),
        };
        let way = fly(Flight::new(from, from.at(&goal), None, Ease::InOut));
        let mut last = from.target.distance(goal.to);
        for o in &way {
            let left = o.target.distance(goal.to);
            assert!(left <= last + 1e-3 && (o.yaw - from.yaw).abs() < 1e-6);
            last = left;
        }
        let end = way.last().unwrap();
        assert_eq!(end.target, goal.to);
        // A ball of that radius fits between the edges of the picture.
        let reach = 25f32.to_radians().sin() * end.distance;
        assert!(reach > 12.0 && reach < 16.0, "{reach}");
        // Without a size the camera keeps its distance.
        let near = Goal { radius: None, ..goal };
        assert_eq!(from.at(&near).distance, from.distance);
    }

    #[test]
    fn a_long_flight_rises_and_no_flight_jumps() {
        let a = orbit(Vec3::ZERO, 0.0, 0.1, 5.0);
        let b = orbit(Vec3::new(90.0, 0.0, 0.0), 0.2, 0.1, 5.0);
        let way = fly(Flight::new(a, b, Some(1.5), Ease::InOut));
        let top = way.iter().max_by(|x, y| x.distance.total_cmp(&y.distance)).unwrap();
        assert!(top.distance > 30.0 && top.pitch > 0.6, "{top:?}");
        assert_eq!(way.last(), Some(&b));
        for ease in [Ease::InOut, Ease::Settle] {
            for (from, to) in [
                (a, b),
                (a, a.scaled(8.0)),
                (a, orbit(Vec3::ZERO, 3.0, 1.0, 5.0)),
                (a, a),
            ] {
                let mut last = from;
                for o in fly(Flight::new(from, to, None, ease)) {
                    let moved = o.camera().eye.distance(last.camera().eye);
                    let view = o.distance.max(last.distance);
                    assert!(
                        moved < 0.12 * view,
                        "{ease:?} {from:?} to {to:?}: {moved} m at {view} m"
                    );
                    last = o;
                }
                assert!(last.near(&to));
            }
        }
    }

    #[test]
    fn a_flight_turns_the_short_way() {
        let a = orbit(Vec3::ZERO, 3.0, 0.3, 5.0);
        let b = orbit(Vec3::ZERO, -3.0, 0.3, 5.0);
        let way = fly(Flight::new(a, b, None, Ease::InOut));
        assert!(way[..way.len() - 1].iter().all(|o| o.yaw >= 3.0 && o.yaw < 3.3));
        assert!(a.near(&orbit(Vec3::ZERO, 3.0 - TAU, 0.3, 5.0)));
        assert!(!a.near(&b));
    }
}
