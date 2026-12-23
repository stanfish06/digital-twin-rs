//! Turns a shape of a live layer (record D41) into splats. A surface becomes a sheet of flat splats,
//! one per small cell of it, wide enough to close the gaps between them. Splats carry no light, so
//! the shading is part of their color.

use dt_data::{Form, Shape, parse_color, ramp_stops};
use dt_io::splat::{PackedSplat, SH_COEFFS, Splat, pack};
use glam::{Mat3, Quat, Vec3};
use std::f32::consts::{PI, TAU};

/// Most splats on the surface of one shape, about.
const PER_SHAPE: f32 = 20_000.0;
/// Smallest side of a cell of a form with edges, in meters.
const FINEST: f32 = 0.006;
/// Standard deviation of a splat over the side of its cell. Smaller ones leave gaps between splats,
/// larger ones blur the edges and take longer to draw.
const SPREAD: f32 = 0.7;
/// The same for the triangles of a mesh, over the distances from the center to the corners. Equal
/// areas then get splats of equal size.
const TRIANGLE_SPREAD: f32 = 0.65;
/// Fewest cells around a tube or a cylinder.
const AROUND: usize = 10;
/// Length and radius of an arrowhead, in tube radii.
const HEAD: (f32, f32) = (6.0, 2.6);
/// Most splats in a cloud, and their size over that of the cloud.
const PUFFS: usize = 400;
const PUFF: f32 = 0.22;
/// Equal splats on top of each other in a dot, which gives it a sharper rim than one has.
const STACK: usize = 5;
const GRAY: [u8; 4] = [200, 200, 200, 255];

fn triangle_area(vertices: &[[f32; 3]], t: &[u32; 3]) -> f32 {
    let [a, b, c] = t.map(|i| Vec3::from(vertices[i as usize]));
    (b - a).cross(c - a).length() * 0.5
}

/// Area of the surface in square meters, about.
fn area(form: &Form) -> f32 {
    match form {
        Form::Sphere { radius } => 4.0 * PI * radius * radius,
        Form::Box { size: [x, y, z] } => 2.0 * (x * y + y * z + z * x),
        Form::Cylinder {
            radius,
            height,
            top_radius,
        } => {
            let top = top_radius.unwrap_or(*radius);
            PI * (radius * radius + top * top + (radius + top) * height.hypot(radius - top))
        }
        Form::Tube {
            points, radius, arrow, ..
        } => {
            let length: f32 = points.windows(2).map(|w| Vec3::from(w[0]).distance(w[1].into())).sum();
            let (long, wide) = HEAD;
            let head = if *arrow {
                PI * wide * (wide + long.hypot(wide))
            } else {
                0.0
            };
            TAU * radius * (length + 2.0 * radius) + head * radius * radius
        }
        Form::Sheet { size, heights } => {
            let (rows, columns) = (heights.len(), heights[0].len());
            let (dx, dy) = (size[0] / (columns - 1) as f32, size[1] / (rows - 1) as f32);
            let quads = (1..rows).flat_map(|j| (1..columns).map(move |i| (i, j)));
            let one = |(i, j): (usize, usize)| {
                let h = heights[j][i];
                let (a, b) = (h - heights[j][i - 1], h - heights[j - 1][i]);
                ((a * dy).powi(2) + (b * dx).powi(2) + (dx * dy).powi(2)).sqrt()
            };
            quads.map(one).sum()
        }
        Form::Mesh { vertices, triangles } => triangles.iter().map(|t| triangle_area(vertices, t)).sum(),
        Form::Cloud { .. } | Form::Points { .. } => 0.0,
    }
}

/// Splats that a form gets with cells of this side. Follows the loops of `Painter`, which make a few
/// cells at least in each direction.
fn cells(form: &Form, side: f32) -> f32 {
    let along = |l: f32, least: usize| (l / side).ceil().max(least as f32);
    let cone = |low: f32, high: f32, height: f32| {
        along(height.hypot(low - high), 2) * along(PI * (low + high), AROUND)
            + PI * (low * low + high * high) / (side * side)
    };
    match form {
        Form::Sphere { .. } => area(form) / (side * side),
        Form::Box { size: [x, y, z] } => {
            let [x, y, z] = [*x, *y, *z].map(|l| along(l, 2));
            2.0 * (x * y + y * z + z * x)
        }
        Form::Cylinder {
            radius,
            height,
            top_radius,
        } => cone(*radius, top_radius.unwrap_or(*radius), *height),
        Form::Tube {
            points, radius, arrow, ..
        } => {
            let long = |w: &[[f32; 3]]| along(Vec3::from(w[0]).distance(w[1].into()), 1);
            let head = if *arrow {
                cone(radius * HEAD.1, 0.0, radius * HEAD.0)
            } else {
                0.0
            };
            let ends = 4.0 * PI * radius * radius / (side * side);
            along(TAU * radius, AROUND) * points.windows(2).map(long).sum::<f32>() + ends + head
        }
        Form::Sheet { size, heights } => {
            let (rows, columns) = (heights.len() - 1, heights[0].len() - 1);
            (rows * columns) as f32 * along(size[0] / columns as f32, 1) * along(size[1] / rows as f32, 1)
        }
        Form::Mesh { vertices, triangles } => {
            let one = |t: &[u32; 3]| along(triangle_area(vertices, t).sqrt(), 1).powi(2);
            triangles.iter().map(one).sum()
        }
        Form::Cloud { .. } => PUFFS as f32,
        Form::Points { points, .. } => (points.len() * STACK) as f32,
    }
}

/// Side of a cell. Forms with edges get the smallest cells, as an edge is as soft as its splats are
/// wide. Balls and tubes end where their splats are seen from the side, which is sharp with any
/// size, so theirs only have to look round.
fn cell(form: &Form) -> f32 {
    let least = match form {
        Form::Sphere { radius } => radius / 9.0,
        Form::Tube { radius, .. } => radius / 6.0,
        _ => FINEST,
    };
    let mut side = (area(form) / PER_SHAPE).sqrt().max(least);
    // A long, thin form has more cells than its area says. Larger ones only get longer, up to the
    // length of its pieces.
    let end = cells(form, f32::MAX).max(2.0 * PER_SHAPE);
    while cells(form, side) > end {
        side *= 1.5;
    }
    side
}

/// Splats that `splats` makes of a form without `coarse`, about.
pub fn estimate(form: &Form) -> usize {
    cells(form, cell(form)) as usize
}

/// Opacity of the single splats that together give a surface the opacity `whole`.
fn single_opacity(whole: f32) -> f32 {
    if whole >= 0.995 {
        return 1.0;
    }
    let middle = |k: i32| (k as f32 + 0.5) / 4.0;
    // Mean over a cell of a square grid, with the splats of the cells around it.
    let mean = |alpha: f32| {
        let at = |x: f32, y: f32| {
            let through = |i: i32, j: i32| {
                let d2 = (x - i as f32).powi(2) + (y - j as f32).powi(2);
                1.0 - alpha * (-0.5 * d2 / (SPREAD * SPREAD)).exp()
            };
            1.0 - (-2..=3)
                .flat_map(|i| (-2..=3).map(move |j| through(i, j)))
                .product::<f32>()
        };
        (0..16).map(|k| at(middle(k % 4), middle(k / 4))).sum::<f32>() / 16.0
    };
    let (mut lo, mut hi) = (0.0, 1.0);
    for _ in 0..16 {
        let mid = (lo + hi) * 0.5;
        if mean(mid) < whole { lo = mid } else { hi = mid }
    }
    (lo + hi) * 0.5
}

/// Collects the splats of one shape, given in the shape's own axes.
struct Painter<'a> {
    out: Vec<PackedSplat>,
    turn: Quat,
    at: Vec3,
    sun: Vec3,
    shade: f32,
    opacity: f32,
    plain: Vec3,
    /// Position on the ramp of each value, 0 to 1.
    levels: &'a [f32],
    stops: [Vec3; 8],
}

impl Painter<'_> {
    /// Ramp position at `t` from the first value (0) to the last (1).
    fn level(&self, t: f32) -> f32 {
        let Some(last) = self.levels.len().checked_sub(1) else {
            return 0.0;
        };
        let x = t.clamp(0.0, 1.0) * last as f32;
        let i = (x as usize).min(last.saturating_sub(1));
        let (a, b) = (self.levels[i], self.levels[(i + 1).min(last)]);
        a + (b - a) * (x - i as f32)
    }

    fn color(&self, level: f32) -> Vec3 {
        if self.levels.is_empty() {
            return self.plain;
        }
        let x = level.clamp(0.0, 1.0) * 7.0;
        let i = (x as usize).min(6);
        self.stops[i].lerp(self.stops[i + 1], x - i as f32)
    }

    fn push(&mut self, position: Vec3, rotation: Quat, scale: Vec3, opacity: f32, color: Vec3) {
        self.out.push(pack(&Splat {
            position: self.at + self.turn * position,
            rotation: self.turn * rotation,
            scale,
            opacity,
            color,
            sh: [Vec3::ZERO; SH_COEFFS],
        }));
    }

    /// One flat splat for the cell around `center` that `spans` describe: its sides for a
    /// parallelogram, the ways to its corners for a triangle.
    fn cell(&mut self, center: Vec3, normal: Vec3, spans: &[Vec3], spread: f32, level: f32) {
        let longest = spans.iter().fold(
            Vec3::ZERO,
            |a, b| if b.length_squared() > a.length_squared() { *b } else { a },
        );
        let Some(x) = longest.reject_from(normal).try_normalize() else {
            return;
        };
        let y = normal.cross(x);
        // The splat has the second moments of the cell; their axes are its axes.
        let (mut a, mut b, mut c) = (0.0, 0.0, 0.0);
        // a * c - b * b, which that way would lose the width of long, thin cells to rounding.
        let mut det = 0.0;
        for (i, s) in spans.iter().enumerate() {
            let (u, v) = (s.dot(x) * spread, s.dot(y) * spread);
            (a, b, c) = (a + u * u, b + u * v, c + v * v);
            for o in &spans[..i] {
                det += (o.dot(x) * spread * v - o.dot(y) * spread * u).powi(2);
            }
        }
        let (mean, far) = ((a + c) * 0.5, ((a - c) * 0.5).hypot(b));
        let (sin, cos) = (0.5 * (2.0 * b).atan2(a - c)).sin_cos();
        let long = x * cos + y * sin;
        let wide = (mean + far).sqrt();
        let narrow = det.sqrt() / wide;
        if narrow.is_nan() || narrow <= 1e-7 * wide {
            return;
        }
        let rotation = Quat::from_mat3(&Mat3::from_cols(long, normal.cross(long), normal));
        let facing = self.turn * normal;
        let light = 0.55 + 0.3 * facing.dot(self.sun).max(0.0) + 0.15 * (facing.z * 0.5 + 0.5);
        let color = self.color(level) * (1.0 - self.shade * (1.0 - light));
        self.push(
            center,
            rotation,
            Vec3::new(wide, narrow, narrow * 0.1),
            self.opacity,
            color,
        );
    }

    /// A ball, or the half of it toward `axis`. `level` gives the ramp position at a point.
    fn ball(
        &mut self,
        center: Vec3,
        radius: f32,
        axis: Vec3,
        half: bool,
        side: f32,
        level: impl Fn(&Self, Vec3) -> f32,
    ) {
        let (x, y) = axis.any_orthonormal_pair();
        let span = if half { PI / 2.0 } else { PI };
        let rings = ((span * radius / side).ceil() as usize).max(if half { 2 } else { 4 });
        for i in 0..rings {
            let (sin, cos) = ((i as f32 + 0.5) * span / rings as f32).sin_cos();
            let around = ((TAU * radius * sin / side).ceil() as usize).max(4);
            for k in 0..around {
                let (s, c) = (k as f32 * TAU / around as f32).sin_cos();
                let out = x * c + y * s;
                let normal = out * sin + axis * cos;
                let spans = [
                    (y * c - x * s) * (TAU * radius * sin / around as f32),
                    (out * cos - axis * sin) * (span * radius / rings as f32),
                ];
                let p = center + normal * radius;
                let l = level(self, p);
                self.cell(p, normal, &spans, SPREAD, l);
            }
        }
    }

    /// The side of a cone that narrows from `low` to `high` over `height` along `axis`. `level` holds
    /// the ramp ends as `t` for `Self::level`.
    fn cone(&mut self, base: Vec3, axis: Vec3, (low, high): (f32, f32), height: f32, side: f32, t: (f32, f32)) {
        let (x, y) = axis.any_orthonormal_pair();
        let rings = ((height.hypot(low - high) / side).ceil() as usize).max(2);
        for i in 0..rings {
            let f = (i as f32 + 0.5) / rings as f32;
            let radius = low + (high - low) * f;
            let around = ((TAU * radius / side).ceil() as usize).max(AROUND);
            let level = self.level(t.0 + (t.1 - t.0) * f);
            for k in 0..around {
                let (s, c) = (k as f32 * TAU / around as f32).sin_cos();
                let out = x * c + y * s;
                let spans = [
                    (y * c - x * s) * (TAU * radius / around as f32),
                    (axis * height + out * (high - low)) / rings as f32,
                ];
                let normal = spans[0].cross(spans[1]).normalize_or(out);
                self.cell(base + axis * (height * f) + out * radius, normal, &spans, SPREAD, level);
            }
        }
    }

    fn disc(&mut self, center: Vec3, normal: Vec3, radius: f32, side: f32, level: f32) {
        let (x, y) = normal.any_orthonormal_pair();
        let rings = ((radius / side).ceil() as usize).max(1);
        let width = radius / rings as f32;
        for i in 0..rings {
            let r = (i as f32 + 0.5) * width;
            let around = ((TAU * r / width).ceil() as usize).max(4);
            for k in 0..around {
                let (s, c) = (k as f32 * TAU / around as f32).sin_cos();
                let out = x * c + y * s;
                let spans = [(y * c - x * s) * (TAU * r / around as f32), out * width];
                self.cell(center + out * r, normal, &spans, SPREAD, level);
            }
        }
    }

    fn boxed(&mut self, size: Vec3, side: f32) {
        for k in 0..3 {
            let axes = [Vec3::AXES[(k + 1) % 3], Vec3::AXES[(k + 2) % 3]];
            let lengths = axes.map(|a| size.dot(a));
            let n = lengths.map(|l| ((l / side).ceil() as usize).max(2));
            let spans = [axes[0] * lengths[0] / n[0] as f32, axes[1] * lengths[1] / n[1] as f32];
            for normal in [Vec3::AXES[k], -Vec3::AXES[k]] {
                let corner = size * (normal * 0.5) - (axes[0] * lengths[0] + axes[1] * lengths[1]) * 0.5;
                for i in 0..n[0] * n[1] {
                    let (u, v) = ((i % n[0]) as f32 + 0.5, (i / n[0]) as f32 + 0.5);
                    let p = corner + spans[0] * u + spans[1] * v;
                    let level = self.level(p.z / size.z + 0.5);
                    self.cell(p, normal, &spans, SPREAD, level);
                }
            }
        }
    }

    /// A tube along `path`: points and their `t`. Pieces meet in the plane halfway between their
    /// directions, as the mitred corner of a pipe.
    fn tube(&mut self, path: &[(Vec3, f32)], radius: f32, arrow: bool, side: f32) {
        let mut path = path.to_vec();
        let mut head = None;
        if arrow {
            let total: f32 = path.windows(2).map(|w| w[0].0.distance(w[1].0)).sum();
            let (tip, end) = path[path.len() - 1];
            let mut left = (HEAD.0 * radius).min(total * 0.5);
            // Shortens the tube by the length of the head.
            while let [.., (a, ta), (b, tb)] = path[..] {
                let l = a.distance(b);
                path.pop();
                if l > left {
                    let f = left / l;
                    path.push((b.lerp(a, f), tb + (ta - tb) * f));
                    break;
                }
                left -= l;
            }
            let (base, t) = path[path.len() - 1];
            head = (tip - base)
                .try_normalize()
                .map(|axis| (base, axis, tip.distance(base), t, end));
        }
        let directions: Vec<Vec3> = path.windows(2).map(|w| (w[1].0 - w[0].0).normalize()).collect();
        let around = ((TAU * radius / side).ceil() as usize).max(AROUND);
        let joint = |i: usize| {
            // Pieces that turn back sharply end square, as their corner would be endless.
            let (a, b) = (directions[i - 1], directions[i]);
            if a.dot(b) > -0.5 {
                Some((a + b).normalize())
            } else {
                None
            }
        };
        for (i, d) in directions.iter().enumerate() {
            let ((p, t0), (q, t1)) = (path[i], path[i + 1]);
            let length = p.distance(q);
            let start = if i > 0 { joint(i) } else { None }.unwrap_or(*d);
            let end = if i + 1 < directions.len() { joint(i + 1) } else { None }.unwrap_or(*d);
            let (x, y) = d.any_orthonormal_pair();
            for k in 0..around {
                let (s, c) = (k as f32 * TAU / around as f32).sin_cos();
                let normal = x * c + y * s;
                let edge = |m: Vec3| -radius * normal.dot(m) / d.dot(m);
                let (from, to) = (edge(start), length + edge(end));
                if to <= from {
                    continue;
                }
                let n = ((to - from) / side).ceil().max(1.0);
                let spans = [(y * c - x * s) * (TAU * radius / around as f32), d * ((to - from) / n)];
                for j in 0..n as usize {
                    let along = from + (j as f32 + 0.5) * (to - from) / n;
                    let level = self.level(t0 + (t1 - t0) * (along / length).clamp(0.0, 1.0));
                    self.cell(p + d * along + normal * radius, normal, &spans, SPREAD, level);
                }
            }
        }
        if let (Some(d), Some((p, t))) = (directions.first(), path.first()) {
            let l = self.level(*t);
            self.ball(*p, radius, -*d, true, side, |_, _| l);
        }
        match (head, directions.last(), path.last()) {
            (Some((base, axis, length, t, end)), ..) => {
                let wide = HEAD.1 * radius;
                self.cone(base, axis, (wide, 0.0), length, side, (t, end));
                let l = self.level(t);
                self.disc(base, -axis, wide, side, l);
            }
            (None, Some(d), Some((p, t))) => {
                let l = self.level(*t);
                self.ball(*p, radius, *d, true, side, |_, _| l);
            }
            _ => {}
        }
    }

    fn sheet(&mut self, [w, d]: [f32; 2], heights: &[Vec<f32>], side: f32) {
        let (rows, columns) = (heights.len(), heights[0].len());
        let step = Vec3::new(w / (columns - 1) as f32, d / (rows - 1) as f32, 0.0);
        let n = [step.x, step.y].map(|l| ((l / side).ceil() as usize).max(1));
        let corner = |i: usize, j: usize| {
            let p = Vec3::new(i as f32 * step.x - w * 0.5, j as f32 * step.y - d * 0.5, heights[j][i]);
            let level = self.levels.get(j * columns + i).copied().unwrap_or(0.0);
            p.extend(level)
        };
        let corners: Vec<_> = (0..rows)
            .flat_map(|j| (0..columns).map(move |i| (i, j)))
            .map(|(i, j)| corner(i, j))
            .collect();
        for (j, i) in (1..rows).flat_map(|j| (1..columns).map(move |i| (j, i))) {
            let at = |i: usize, j: usize| corners[j * columns + i];
            let (a, b, c, d) = (at(i - 1, j - 1), at(i, j - 1), at(i - 1, j), at(i, j));
            for k in 0..n[0] * n[1] {
                let u = ((k % n[0]) as f32 + 0.5) / n[0] as f32;
                let v = ((k / n[0]) as f32 + 0.5) / n[1] as f32;
                let p = a.lerp(b, u).lerp(c.lerp(d, u), v);
                let spans = [
                    (b - a).lerp(d - c, v).truncate() / n[0] as f32,
                    (c - a).lerp(d - b, u).truncate() / n[1] as f32,
                ];
                let normal = spans[0].cross(spans[1]).normalize();
                self.cell(p.truncate(), normal, &spans, SPREAD, p.w);
            }
        }
    }

    fn mesh(&mut self, vertices: &[[f32; 3]], triangles: &[[u32; 3]], side: f32) {
        for t in triangles {
            let [a, b, c] = t.map(|i| {
                let level = self.levels.get(i as usize).copied().unwrap_or(0.0);
                Vec3::from(vertices[i as usize]).extend(level)
            });
            let (u, v) = (b - a, c - a);
            let Some(normal) = u.truncate().cross(v.truncate()).try_normalize() else {
                continue;
            };
            // The small triangles have the area of a cell and the proportions of the large one.
            let area = u.truncate().cross(v.truncate()).length() * 0.5;
            let n = ((area.sqrt() / side).ceil() as usize).clamp(1, 1000);
            let step = 1.0 / n as f32;
            // Ways from the center of a small triangle to its corners; the ones between the upright
            // ones are the same turned around.
            let middle = (u + v).truncate() / 3.0;
            let spans = [-middle, u.truncate() - middle, v.truncate() - middle].map(|s| s * step);
            for (i, j) in (0..n).flat_map(|i| (0..n - i).map(move |j| (i, j))) {
                let place = |x: f32, y: f32| a + u * ((i as f32 + x) * step) + v * ((j as f32 + y) * step);
                let p = place(1.0 / 3.0, 1.0 / 3.0);
                self.cell(p.truncate(), normal, &spans, TRIANGLE_SPREAD, p.w);
                if i + j + 1 < n {
                    let p = place(2.0 / 3.0, 2.0 / 3.0);
                    self.cell(p.truncate(), normal, &spans, TRIANGLE_SPREAD, p.w);
                }
            }
        }
    }

    fn cloud(&mut self, size: Vec3, whole: f32) {
        // How much one splat of opacity 1 adds, on average, to what the middle of the cloud blocks:
        // the length of the ball it is in times the area of the splat, over the volume of the ball.
        const REACH: f32 = 1.0 - PUFF;
        let each = 3.0 * PUFF * PUFF / (REACH * REACH);
        let blocked = -(1.0 - whole.min(0.98)).ln();
        // Faint clouds take fewer splats, as the ones below 1 of 255 are not drawn.
        let n = ((blocked / each / 0.02) as usize).clamp(24, PUFFS);
        let opacity = (blocked / each / n as f32).min(1.0);
        for i in 0..n {
            // A sequence that fills the cube evenly, bent into the ball.
            let [a, b, c] = [0.819_172_5, 0.671_043_6, 0.549_700_5].map(|k: f32| (0.5 + k * (i + 1) as f32).fract());
            let (s, co) = (TAU * a).sin_cos();
            let z = 2.0 * b - 1.0;
            let flat = (1.0 - z * z).sqrt();
            let p = Vec3::new(flat * co, flat * s, z) * c.cbrt() * REACH;
            let color = self.color(self.level(p.z * 0.5 + 0.5));
            self.push(p * size * 0.5, Quat::IDENTITY, size * 0.5 * PUFF, opacity, color);
        }
    }
}

/// The points of a tube with their `t`, without repeated ones, rounded off when `smooth`.
fn path(points: &[[f32; 3]], radius: f32, smooth: bool, values: usize) -> Vec<(Vec3, f32)> {
    let last = (points.len() - 1) as f32;
    let mut kept: Vec<(Vec3, f32)> = Vec::with_capacity(points.len());
    for (i, p) in points.iter().enumerate() {
        let p = Vec3::from(*p);
        if kept.last().is_none_or(|(q, _)| q.distance(p) > 1e-4) {
            kept.push((p, i as f32 / last));
        }
    }
    let mut out = if smooth && kept.len() > 2 {
        let most = (dt_data::MAX_PATH / kept.len()).max(1);
        let at = |i: isize| kept[i.clamp(0, kept.len() as isize - 1) as usize];
        let mut out = vec![kept[0]];
        for i in 0..kept.len() as isize - 1 {
            let [(a, _), (b, tb), (c, tc), (d, _)] = [at(i - 1), at(i), at(i + 1), at(i + 2)];
            let n = ((b.distance(c) / radius).ceil() as usize).clamp(1, most.min(32));
            for k in 1..=n {
                // A Catmull-Rom curve passes through every point.
                let f = k as f32 / n as f32;
                let p = b
                    + (c - a) * (0.5 * f)
                    + (a * 2.0 - b * 5.0 + c * 4.0 - d) * (0.5 * f * f)
                    + (b * 3.0 - a - c * 3.0 + d) * (0.5 * f * f * f);
                if out[out.len() - 1].0.distance(p) > 1e-4 {
                    out.push((p, tb + (tc - tb) * f));
                }
            }
        }
        out
    } else {
        kept
    };
    // One value per point sits at its point. Any other number is spread over the length.
    if values != points.len() {
        let total: f32 = out.windows(2).map(|w| w[0].0.distance(w[1].0)).sum();
        let mut run = 0.0;
        for i in 0..out.len() {
            run += if i > 0 { out[i].0.distance(out[i - 1].0) } else { 0.0 };
            out[i].1 = run / total.max(1e-6);
        }
    }
    out
}

/// The splats of a shape. `levels` are the ramp positions of its values, 0 to 1. `coarse` above 1
/// makes fewer, larger splats. `sun` points to the sun.
pub fn splats(shape: &Shape, levels: &[f32], coarse: f32, sun: Vec3) -> Vec<PackedSplat> {
    let rgb = |c: &[u8]| Vec3::new(c[0] as f32, c[1] as f32, c[2] as f32) / 255.0;
    let plain = shape.color.as_deref().and_then(parse_color).unwrap_or(GRAY);
    let ramp = shape.values.as_ref().map_or(&[][..], |v| &v.ramp);
    let [x, y, z] = shape.turn.map(f32::to_radians);
    let mut p = Painter {
        out: Vec::new(),
        turn: Quat::from_rotation_z(z) * Quat::from_rotation_y(y) * Quat::from_rotation_x(x),
        at: shape.at.into(),
        sun,
        shade: shape.shade,
        opacity: single_opacity(shape.opacity),
        plain: rgb(&plain),
        levels,
        stops: ramp_stops(ramp).map(|c| rgb(&c)),
    };
    if shape.opacity <= 0.0 {
        return p.out;
    }
    let side = cell(&shape.form) * coarse;
    match &shape.form {
        Form::Sphere { radius } => p.ball(Vec3::ZERO, *radius, Vec3::Z, false, side, |s, at| {
            s.level(at.z / radius * 0.5 + 0.5)
        }),
        Form::Box { size } => p.boxed((*size).into(), side),
        Form::Cylinder {
            radius,
            height,
            top_radius,
        } => {
            let (top, base) = (top_radius.unwrap_or(*radius), Vec3::Z * (height * -0.5));
            p.cone(base, Vec3::Z, (*radius, top), *height, side, (0.0, 1.0));
            let (low, high) = (p.level(0.0), p.level(1.0));
            p.disc(base, -Vec3::Z, *radius, side, low);
            if top > 0.0 {
                p.disc(-base, Vec3::Z, top, side, high);
            }
        }
        Form::Tube {
            points,
            radius,
            smooth,
            arrow,
        } => p.tube(&path(points, *radius, *smooth, levels.len()), *radius, *arrow, side),
        Form::Sheet { size, heights } => p.sheet(*size, heights, side),
        Form::Mesh { vertices, triangles } => p.mesh(vertices, triangles, side),
        Form::Cloud { size } => p.cloud((*size).into(), shape.opacity),
        Form::Points { points, size } => {
            let part = 1.0 / STACK as f32;
            // Half of what is behind shows through at the rim.
            let rim = (-2.0 * (1.0 - 0.5f32.powf(part)).ln()).sqrt();
            let (scale, opacity) = (Vec3::splat(size * 0.5 / rim), 1.0 - (1.0 - shape.opacity).powf(part));
            for (i, at) in points.iter().enumerate() {
                let color = p.color(levels.get(i).copied().unwrap_or(0.0));
                for _ in 0..STACK {
                    p.push((*at).into(), Quat::IDENTITY, scale, opacity, color);
                }
            }
        }
    }
    p.out
}

#[cfg(test)]
mod tests {
    use super::*;
    use dt_io::splat::unpack_rotation;

    fn shape(form: serde_json::Value) -> Shape {
        Shape::from_value(serde_json::json!({ "id": "a", "form": form, "shade": 0.0 })).unwrap()
    }

    /// What the splats near `p`, a point on the surface, hide of what is behind it.
    fn cover(splats: &[PackedSplat], p: Vec3) -> f32 {
        let through = |s: &PackedSplat| {
            let q = unpack_rotation(s.rotation).inverse() * (p - Vec3::from(s.position));
            let d = q / s.scale();
            // A splat of another side of the shape hides nothing here.
            let beside = q.z.abs() > 0.5 * s.scale().x;
            let part = if beside {
                0.0
            } else {
                (-0.5 * (d.x * d.x + d.y * d.y)).exp()
            };
            1.0 - s.opacity as f32 / 65535.0 * part
        };
        1.0 - splats.iter().map(through).product::<f32>()
    }

    /// (form, area, points on the surface)
    fn forms() -> Vec<(serde_json::Value, f32, Vec<Vec3>)> {
        let around = |n: usize| (0..n).map(move |i| (i as f32 * 2.4).sin_cos());
        let bend = 0.1f32 * (0.25 * PI).tan();
        vec![
            (
                serde_json::json!({ "sphere": { "radius": 0.5 } }),
                PI,
                (0..50)
                    .map(|i| {
                        Vec3::new((i as f32).sin(), (i as f32 * 1.7).cos(), (i as f32 * 0.9).sin()).normalize() * 0.5
                    })
                    .collect(),
            ),
            (
                serde_json::json!({ "box": { "size": [1.0, 2.0, 0.02] } }),
                4.0 + 0.12,
                // Up to the edges, where two sides meet.
                (0..21)
                    .flat_map(|i| {
                        [
                            Vec3::new(0.5, i as f32 * 0.1 - 1.0, 0.0),
                            Vec3::new(0.0, i as f32 * 0.1 - 1.0, 0.01),
                        ]
                    })
                    .collect(),
            ),
            (
                serde_json::json!({ "cylinder": { "radius": 0.4, "height": 1.0, "top_radius": 0.1 } }),
                PI * (0.16 + 0.01 + 0.5 * 1.0f32.hypot(0.3)),
                around(30)
                    .map(|(s, c)| Vec3::new(0.25 * c, 0.25 * s, 0.0))
                    .chain([Vec3::Z * -0.5, Vec3::Z * 0.5])
                    .collect(),
            ),
            (
                // The outer side of a corner is longer by what the inner side is shorter.
                serde_json::json!({ "tube": { "points": [[0, 0, 0], [1, 0, 0], [1, 1, 0], [1, 1, 0]], "radius": 0.1 } }),
                TAU * 0.1 * 2.0 + 4.0 * PI * 0.01,
                around(20)
                    .map(|(s, c)| Vec3::new(0.5, 0.1 * c, 0.1 * s))
                    .chain([Vec3::new(1.0 + bend, -bend, 0.0), Vec3::new(-0.1, 0.0, 0.0)])
                    .collect(),
            ),
            (
                serde_json::json!({ "sheet": { "size": [2.0, 1.0], "heights": [[0, 1, 2], [0, 1, 2]] } }),
                2.0 * 2f32.sqrt(),
                (0..19)
                    .map(|i| Vec3::new(i as f32 * 0.1 - 0.9, 0.2, i as f32 * 0.1 + 0.1))
                    .collect(),
            ),
            (
                serde_json::json!({ "mesh": { "vertices": [[0, 0, 0], [3, 0, 0], [0, 1, 0], [3, 1, 0]], "triangles": [[0, 1, 2], [1, 3, 2]] } }),
                3.0,
                (0..29).map(|i| Vec3::new(i as f32 * 0.1 + 0.1, 0.5, 0.0)).collect(),
            ),
        ]
    }

    #[test]
    fn surfaces_have_the_right_area_and_no_gaps() {
        for (form, area, points) in forms() {
            let s = shape(form.clone());
            for coarse in [1.0, 2.0] {
                let splats = splats(&s, &[], coarse, Vec3::Z);
                // The product of the deviations of one splat, over the area of its cell.
                let share = match s.form {
                    Form::Mesh { .. } => TRIANGLE_SPREAD * TRIANGLE_SPREAD * 2.0 / 3f32.sqrt(),
                    _ => SPREAD * SPREAD,
                };
                let sum = splats.iter().map(|s| s.scale().x * s.scale().y).sum::<f32>() / share;
                assert!(
                    (sum / area - 1.0).abs() < 0.04,
                    "{form} at {coarse}: area {sum}, not {area}"
                );
                assert!(
                    splats.len() < 2 * estimate(&s.form) + 200,
                    "{form}: {} splats",
                    splats.len()
                );
                for p in &points {
                    let c = cover(&splats, *p);
                    assert!(c > 0.93, "{form} at {coarse}: hides {c} at {p}");
                }
            }
        }
    }

    #[test]
    fn opacity_is_that_of_the_surface() {
        let mut s = shape(serde_json::json!({ "box": { "size": [1.0, 1.0, 1.0] } }));
        for whole in [0.1, 0.5, 0.9] {
            s.opacity = whole;
            let splats = splats(&s, &[], 4.0, Vec3::Z);
            let points = (0..40).map(|i| Vec3::new(i as f32 * 0.011 - 0.2, i as f32 * 0.007, 0.5));
            let mean = points.map(|p| cover(&splats, p)).sum::<f32>() / 40.0;
            assert!((mean - whole).abs() < 0.03, "{mean}, not {whole}");
        }
    }

    #[test]
    fn values_color_from_first_to_last_and_the_shape_turns() {
        let mut s = shape(serde_json::json!({ "tube": { "points": [[0, 0, 0], [2, 0, 0]], "radius": 0.05 } }));
        s.turn = [0.0, 0.0, 90.0];
        s.at = [5.0, 0.0, 1.0];
        s.values = serde_json::from_value(
            serde_json::json!({ "of": [0, 1], "range": [0, 1], "ramp": ["#000000", "#FFFFFF"] }),
        )
        .unwrap();
        for p in splats(&s, &[0.0, 1.0], 1.0, Vec3::Z) {
            let [x, y, z] = p.position;
            assert!(
                (x - 5.0).abs() < 0.06 && (z - 1.0).abs() < 0.06 && (-0.06..2.06).contains(&y),
                "{p:?}"
            );
            let red = p.color().x;
            assert!((red - (y / 2.0).clamp(0.0, 1.0)).abs() < 0.03, "{red} at {y}");
        }
    }

    #[test]
    fn hard_paths_and_the_other_forms_stay_finite() {
        let zigzag: Vec<_> = (0..2000)
            .map(|i| [if i % 2 == 0 { -9000 } else { 9000 }, i, 0])
            .collect();
        let forms = [
            // Turns back on itself, ends in an arrow longer than its last piece.
            serde_json::json!({ "tube": { "points": [[0, 0, 0], [1, 0, 0], [0, 0.001, 0], [0, 0.01, 0]], "radius": 0.05, "arrow": true } }),
            serde_json::json!({ "tube": { "points": [[0, 0, 0], [1, 1, 0], [2, 0, 1], [2, 0, 1]], "radius": 0.05, "smooth": true, "arrow": true } }),
            serde_json::json!({ "tube": { "points": [[0, 0, 0], [0.01, 0, 0]], "radius": 5, "arrow": true } }),
            serde_json::json!({ "cylinder": { "radius": 1, "height": 1, "top_radius": 0 } }),
            serde_json::json!({ "mesh": { "vertices": [[0, 0, 0], [1, 0, 0], [2, 0, 0], [0, 1, 0]], "triangles": [[0, 1, 2], [0, 1, 3], [1, 1, 1]] } }),
            serde_json::json!({ "cloud": { "size": [1, 2, 3] } }),
            serde_json::json!({ "points": { "points": [[0, 0, 0], [1, 1, 1]], "size": 0.1 } }),
            serde_json::json!({ "sphere": { "radius": 10000 } }),
            // Long, thin forms must not make millions of splats.
            serde_json::json!({ "tube": { "points": [[-9999, 0, 0], [9999, 0, 0]], "radius": 0.01 } }),
            serde_json::json!({ "tube": { "points": zigzag, "radius": 1, "arrow": true } }),
            serde_json::json!({ "tube": { "points": zigzag, "radius": 1, "smooth": true } }),
            serde_json::json!({ "box": { "size": [9999, 0.01, 0.01] } }),
            serde_json::json!({ "cylinder": { "radius": 0.01, "height": 9999 } }),
            serde_json::json!({ "cylinder": { "radius": 9999, "height": 0.001 } }),
            serde_json::json!({ "sheet": { "size": [9999, 9], "heights": vec![vec![0.0; 200]; 200] } }),
            serde_json::json!({ "mesh": { "vertices": [[0, 0, 0], [9999, 0, 0], [0, 0.01, 0]], "triangles": vec![[0, 1, 2]; 9000] } }),
        ];
        for form in forms {
            let splats = splats(&shape(form.clone()), &[], 1.0, Vec3::Z);
            assert!(
                !splats.is_empty() && splats.len() < 100_000,
                "{}: {}",
                &form.to_string()[..30],
                splats.len()
            );
            for s in &splats {
                assert!(
                    Vec3::from(s.position).is_finite() && s.scale().is_finite(),
                    "{form}: {s:?}"
                );
                assert!(s.scale().x > 0.0, "{form}: {s:?}");
            }
        }
    }

    #[test]
    fn a_cloud_blocks_what_its_opacity_says() {
        for whole in [0.3, 0.8] {
            let mut s = shape(serde_json::json!({ "cloud": { "size": [2, 2, 2] } }));
            s.opacity = whole;
            let through = |p: &PackedSplat| {
                let r2 = p.position[0].powi(2) + p.position[1].powi(2);
                1.0 - p.opacity as f32 / 65535.0 * (-0.5 * r2 / p.scale().x.powi(2)).exp()
            };
            let hides = 1.0 - splats(&s, &[], 1.0, Vec3::Z).iter().map(through).product::<f32>();
            assert!((hides - whole).abs() < 0.12, "{hides}, not {whole}");
        }
    }
}
