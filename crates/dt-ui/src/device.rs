//! The look of a physical instrument (record D36): a metal or painted faceplate with screws,
//! round dials, recessed screens and LED bars, lamps, seven-segment displays and lit keys.
//!
//! Light falls from the top left everywhere. Surfaces are gradients and one tiling grain image per
//! finish, made once and shared by all panels.

use serde::Serialize;
use std::f64::consts::{PI, TAU};
use std::sync::{Arc, OnceLock};
use vello::Scene;
use vello::kurbo::{Affine, BezPath, Cap, Circle, Line, Point, Rect, RoundedRect, Shape, Stroke, Vec2};
use vello::peniko::{
    Blob, Color, Extend, Fill, Gradient, ImageAlphaType, ImageBrush, ImageData, ImageFormat, ImageQuality,
};

/// A panel drawn as a physical instrument.
#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
pub struct Device {
    pub finish: Finish,
    /// Screws in the corners of a rectangular panel.
    pub screws: bool,
}

/// Surface of the faceplate.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Finish {
    /// Metal with horizontal brush marks.
    Brushed,
    /// Matte powder coat.
    Painted,
}

/// Inside of screens, slots and displays.
pub(crate) const SCREEN: [u8; 4] = [15, 21, 20, 255];
/// Printed face of a dial, and its marks.
const FACE: [u8; 4] = [242, 238, 226, 255];
pub(crate) const FACE_INK: [u8; 4] = [34, 35, 36, 255];
const NEEDLE: [u8; 4] = [200, 48, 28, 255];

/// Side of a grain tile, in logical pixels.
const TILE: usize = 256;
/// Distance of the screws from the panel's edges, and their radius.
const SCREW_INSET: f64 = 11.0;
const SCREW: f64 = 4.5;

fn rgba(c: [u8; 4], a: f32) -> Color {
    Color::from_rgba8(c[0], c[1], c[2], (c[3] as f32 * a).round() as u8)
}

fn white(a: f32) -> Color {
    rgba([255; 4], a)
}

fn black(a: f32) -> Color {
    rgba([0, 0, 0, 255], a)
}

/// `c` moved towards `to` by `k`.
fn mix(c: [u8; 4], to: [u8; 4], k: f32) -> [u8; 4] {
    std::array::from_fn(|i| (c[i] as f32 + (to[i] as f32 - c[i] as f32) * k).round() as u8)
}

fn rect([x, y, w, h]: [f32; 4]) -> Rect {
    Rect::new(x as f64, y as f64, (x + w) as f64, (y + h) as f64)
}

fn fill<'b>(scene: &mut Scene, at: Affine, brush: impl Into<vello::peniko::BrushRef<'b>>, shape: &impl Shape) {
    scene.fill(Fill::NonZero, at, brush, None, shape);
}

fn stroke<'b>(
    scene: &mut Scene,
    at: Affine,
    width: f64,
    brush: impl Into<vello::peniko::BrushRef<'b>>,
    shape: &impl Shape,
) {
    scene.stroke(&Stroke::new(width).with_caps(Cap::Round), at, brush, None, shape);
}

/// Top to bottom over `r`.
fn down(r: Rect, stops: &[(f32, Color)]) -> Gradient {
    Gradient::new_linear((0.0, r.y0), (0.0, r.y1)).with_stops(stops)
}

/// The light side of a round metal part at the top left, the dark side at the bottom right.
fn round_metal(c: Point, r: f64, light: [u8; 4], dark: [u8; 4]) -> Gradient {
    let d = Vec2::new(r, r) * 0.7;
    Gradient::new_linear(c - d, c + d).with_stops([(0.0, rgba(light, 1.0)), (1.0, rgba(dark, 1.0))].as_slice())
}

/// Pseudo-random numbers in [-1, 1], the same in every build.
fn noise(n: usize, mut seed: u32) -> Vec<f32> {
    (0..n)
        .map(|_| {
            seed ^= seed << 13;
            seed ^= seed >> 17;
            seed ^= seed << 5;
            seed as f32 / u32::MAX as f32 * 2.0 - 1.0
        })
        .collect()
}

/// Lightness offsets in [-1, 1] of a `TILE` by `TILE` tile that repeats without a seam.
fn grain(finish: Finish) -> Vec<f32> {
    let raw = noise(TILE * TILE, 0x9E37_79B9);
    let at = |x: usize, y: usize| raw[(y % TILE) * TILE + x % TILE];
    let mut out = Vec::with_capacity(TILE * TILE);
    match finish {
        Finish::Brushed => {
            // Each row is one brush mark: its own lightness, and noise averaged along it.
            const REACH: usize = 48;
            let rows = noise(TILE, 0x1234_5677);
            for (y, row) in rows.iter().enumerate() {
                let mut sum: f32 = (0..REACH).map(|x| at(x, y)).sum();
                for x in 0..TILE {
                    out.push((0.5 * row + sum / (REACH as f32).sqrt() * 0.6).clamp(-1.0, 1.0));
                    sum += at(x + REACH, y) - at(x, y);
                }
            }
        }
        Finish::Painted => {
            // Small bumps lit from the top left: the slope of blurred noise.
            let soft = |x: usize, y: usize| {
                (0..3)
                    .flat_map(|i| (0..3).map(move |j| (i, j)))
                    .map(|(i, j)| at(x + i, y + j))
                    .sum::<f32>()
                    / 3.0
            };
            for y in 0..TILE {
                for x in 0..TILE {
                    out.push((soft(x + 1, y + 1) - soft(x, y)).clamp(-1.0, 1.0));
                }
            }
        }
    }
    out
}

/// Light (above 0) and shade (below 0) laid over the plate, by position along its gradient: bands
/// across brushed metal, top to bottom on paint.
fn sheen(finish: Finish) -> &'static [(f32, f32)] {
    match finish {
        Finish::Brushed => &[(0.0, 0.05), (0.22, 0.30), (0.45, 0.02), (0.72, 0.22), (1.0, -0.10)],
        Finish::Painted => &[(0.0, 0.10), (1.0, -0.18)],
    }
}

/// Opacity of the strongest grain.
fn grain_opacity(finish: Finish) -> f32 {
    match finish {
        Finish::Brushed => 0.094,
        Finish::Painted => 0.059,
    }
}

impl Finish {
    /// The darkest and the lightest color on a plate of color `c`, under sheen and grain. Text has
    /// to read on both.
    pub fn shades(self, c: [u8; 4]) -> [[u8; 4]; 2] {
        let (lo, hi) = sheen(self)
            .iter()
            .fold((0.0f32, 0.0f32), |(lo, hi), s| (lo.min(s.1), hi.max(s.1)));
        let (black, white) = ([0, 0, 0, 255], [255; 4]);
        let grain = grain_opacity(self);
        [
            mix(mix(c, black, -lo), black, grain),
            mix(mix(c, white, hi), white, grain),
        ]
    }
}

/// The grain of a finish as black and white of varying opacity, to lay over any plate color.
fn grain_brush(finish: Finish) -> ImageBrush {
    static BRUSHED: OnceLock<ImageData> = OnceLock::new();
    static PAINTED: OnceLock<ImageData> = OnceLock::new();
    let tile = match finish {
        Finish::Brushed => &BRUSHED,
        Finish::Painted => &PAINTED,
    };
    let strength = grain_opacity(finish) * 255.0;
    let image = tile.get_or_init(|| {
        let mut data = Vec::with_capacity(TILE * TILE * 4);
        for v in grain(finish) {
            let tone = if v > 0.0 { 255 } else { 0 };
            data.extend([tone, tone, tone, (v.abs() * strength) as u8]);
        }
        ImageData {
            data: Blob::new(Arc::new(data)),
            format: ImageFormat::Rgba8,
            alpha_type: ImageAlphaType::Alpha,
            width: TILE as u32,
            height: TILE as u32,
        }
    });
    ImageBrush::new(image.clone())
        .with_extend(Extend::Repeat)
        .with_quality(ImageQuality::Medium)
}

/// The faceplate filling `path`, of size (w, h), in color `c`. `screws` puts one in each corner.
pub(crate) fn plate(
    scene: &mut Scene,
    at: Affine,
    path: &BezPath,
    size: (f32, f32),
    c: [u8; 4],
    d: Device,
    screws: bool,
) {
    let (w, h) = (size.0 as f64, size.1 as f64);
    fill(scene, at, rgba(c, 1.0), path);
    let end = match d.finish {
        Finish::Brushed => (w, h * 0.5),
        Finish::Painted => (0.0, h),
    };
    let stops: Vec<(f32, Color)> = sheen(d.finish)
        .iter()
        .map(|&(at, v)| (at, if v > 0.0 { white(v) } else { black(-v) }))
        .collect();
    let sheen = Gradient::new_linear((0.0, 0.0), end).with_stops(stops.as_slice());
    fill(scene, at, &sheen, path);
    fill(scene, at, &grain_brush(d.finish), path);
    // Half of the stroke lies inside the panel.
    let edge = Rect::new(0.0, 0.0, w, h);
    let bevel = down(edge, &[(0.0, white(0.75)), (0.5, white(0.1)), (1.0, black(0.55))]);
    stroke(scene, at, 3.0, &bevel, path);
    if screws {
        let (x1, y1) = (w - SCREW_INSET, h - SCREW_INSET);
        for (x, y, turn) in [
            (SCREW_INSET, SCREW_INSET, 0.4),
            (x1, SCREW_INSET, 1.3),
            (SCREW_INSET, y1, 2.5),
            (x1, y1, 0.9),
        ] {
            screw(scene, at, Point::new(x, y), turn);
        }
    }
}

/// A slotted screw head; `turn` is the slot's angle.
fn screw(scene: &mut Scene, at: Affine, c: Point, turn: f64) {
    fill(
        scene,
        at,
        black(0.45),
        &Circle::new(c + Vec2::new(0.6, 1.0), SCREW + 0.8),
    );
    fill(
        scene,
        at,
        &round_metal(c, SCREW, [236, 238, 239, 255], [116, 121, 124, 255]),
        &Circle::new(c, SCREW),
    );
    let along = Vec2::from_angle(turn) * (SCREW - 0.9);
    let slot = Line::new(c - along, c + along);
    let lip = Vec2::new(0.5, 0.7);
    scene.stroke(
        &Stroke::new(1.5),
        at,
        white(0.7),
        None,
        &Line::new(slot.p0 + lip, slot.p1 + lip),
    );
    scene.stroke(&Stroke::new(1.5), at, rgba([44, 47, 49, 255], 1.0), None, &slot);
}

/// A hole of radius `radius` in the plate with the surface `c` below: shadow under the upper edge,
/// light on the lower lip.
pub(crate) fn recess(scene: &mut Scene, at: Affine, r: [f32; 4], radius: f64, c: [u8; 4]) {
    let r = rect(r);
    let hole = RoundedRect::from_rect(r, radius);
    fill(scene, at, rgba(c, 1.0), &hole);
    let shade = Rect::new(r.x0 + 1.0, r.y0 + 2.5, r.x1 - 1.0, r.y1 + 2.0);
    scene.draw_blurred_rounded_rect_in(&hole, at, shade, black(0.75), radius, 2.0, true);
    let lip = down(r, &[(0.0, black(0.55)), (0.6, black(0.15)), (1.0, white(0.75))]);
    stroke(
        scene,
        at,
        1.0,
        &lip,
        &RoundedRect::from_rect(r.inflate(0.5, 0.5), radius + 0.5),
    );
}

/// Reflection on a flat glass cover: a slanted band over the upper left.
pub(crate) fn glare(scene: &mut Scene, at: Affine, r: [f32; 4], radius: f64) {
    let r = rect(r);
    scene.push_clip_layer(Fill::NonZero, at, &RoundedRect::from_rect(r, radius));
    let mut band = BezPath::new();
    band.move_to((r.x0, r.y0));
    band.line_to((r.x0 + r.width() * 0.62, r.y0));
    band.line_to((r.x0 + r.width() * 0.36, r.y1));
    band.line_to((r.x0, r.y1));
    band.close_path();
    fill(scene, at, &down(r, &[(0.0, white(0.13)), (1.0, white(0.02))]), &band);
    scene.pop_layer();
}

/// A groove across the plate.
pub(crate) fn groove(scene: &mut Scene, at: Affine, x0: f64, x1: f64, y: f64) {
    fill(scene, at, black(0.45), &Rect::new(x0, y - 1.0, x1, y));
    fill(scene, at, white(0.55), &Rect::new(x0, y, x1, y + 1.0));
}

/// A round lamp lit in `c`, in a metal bezel.
pub(crate) fn lamp(scene: &mut Scene, at: Affine, c: Point, r: f64, tint: [u8; 4]) {
    let halo = Rect::from_center_size(c, (2.6 * r, 2.6 * r));
    scene.draw_blurred_rounded_rect(at, halo, rgba(tint, 0.7), 1.3 * r, r * 0.8);
    fill(
        scene,
        at,
        &round_metal(c, r + 1.5, [90, 94, 96, 255], [232, 234, 235, 255]),
        &Circle::new(c, r + 1.5),
    );
    let lens = Gradient::new_radial(c - Vec2::new(0.3, 0.35) * r, (1.35 * r) as f32).with_stops(
        [
            (0.0, rgba(mix(tint, [255; 4], 0.85), 1.0)),
            (0.35, rgba(mix(tint, [255; 4], 0.2), 1.0)),
            (1.0, rgba(mix(tint, [0, 0, 0, 255], 0.45), 1.0)),
        ]
        .as_slice(),
    );
    fill(scene, at, &lens, &Circle::new(c, r));
}

/// Segments of a LED bar in slot `r`, lit in `c` up to share `f`.
pub(crate) fn led_bar(scene: &mut Scene, at: Affine, r: [f32; 4], f: f32, c: [u8; 4]) {
    recess(scene, at, r, 3.0, SCREEN);
    let [x, y, w, h] = r;
    let (x, w) = (x + 4.0, w - 8.0);
    let n = (w / 8.0).floor().max(1.0);
    let pitch = w / n;
    let lit = (f * n).round();
    for i in 0..n as usize {
        let x0 = (x + i as f32 * pitch) as f64;
        let led = Rect::new(x0, (y + 3.5) as f64, x0 + pitch as f64 - 2.0, (y + h - 3.5) as f64);
        if (i as f32) < lit {
            fill(scene, at, rgba(c, 0.28), &led.inflate(1.0, 1.5));
            let hot = rgba(mix(c, [255; 4], 0.45), 1.0);
            fill(
                scene,
                at,
                &down(led, &[(0.0, rgba(c, 1.0)), (0.4, hot), (1.0, rgba(c, 0.85))]),
                &led,
            );
        } else {
            fill(scene, at, rgba(c, 0.13), &led);
        }
    }
}

/// Bezel and printed face of a round dial of outer radius `r`. Returns the face's radius.
pub(crate) fn dial(scene: &mut Scene, at: Affine, c: Point, r: f64) -> f64 {
    fill(scene, at, black(0.3), &Circle::new(c + Vec2::new(0.8, 1.6), r - 0.8));
    let r = r - 1.0;
    let ring = (r * 0.11).clamp(3.0, 8.0);
    fill(
        scene,
        at,
        &round_metal(c, r, [250, 251, 251, 255], [98, 103, 106, 255]),
        &Circle::new(c, r),
    );
    // The inner slope of the bezel faces the other way.
    let inner = r - ring * 0.55;
    fill(
        scene,
        at,
        &round_metal(c, inner, [92, 97, 100, 255], [236, 238, 239, 255]),
        &Circle::new(c, inner),
    );
    let face = r - ring;
    let paper = Gradient::new_radial(c - Vec2::new(0.2, 0.3) * face, (1.5 * face) as f32).with_stops(
        [
            (0.0, rgba(FACE, 1.0)),
            (1.0, rgba(mix(FACE, [92, 84, 60, 255], 0.35), 1.0)),
        ]
        .as_slice(),
    );
    let disc = Circle::new(c, face);
    fill(scene, at, &paper, &disc);
    // Shadow of the bezel on the face.
    let hole = Rect::from_center_size(c + Vec2::new(1.0, 2.5), (2.0 * face - 1.0, 2.0 * face - 1.0));
    scene.draw_blurred_rounded_rect_in(&disc, at, hole, black(0.55), face, 2.5, true);
    face
}

/// The needle at angle `a` with its shadow and hub, on a face of radius `face`, and the glass over it.
pub(crate) fn needle(scene: &mut Scene, at: Affine, c: Point, face: f64, a: Option<f64>) {
    let hub = (face * 0.12).max(3.0);
    if let Some(a) = a {
        let (dir, side) = (Vec2::from_angle(a), Vec2::from_angle(a + PI / 2.0));
        let mut blade = BezPath::new();
        blade.move_to(c - dir * face * 0.24 + side * hub * 0.42);
        blade.line_to(c + dir * face * 0.88 + side * 0.5);
        blade.line_to(c + dir * face * 0.88 - side * 0.5);
        blade.line_to(c - dir * face * 0.24 - side * hub * 0.42);
        blade.close_path();
        fill(scene, at * Affine::translate((1.5, 3.0)), black(0.28), &blade);
        fill(scene, at, rgba(NEEDLE, 1.0), &blade);
    }
    fill(scene, at, black(0.3), &Circle::new(c + Vec2::new(1.0, 2.0), hub));
    fill(
        scene,
        at,
        &round_metal(c, hub, [104, 108, 111, 255], [20, 21, 22, 255]),
        &Circle::new(c, hub),
    );
    // The glass reflects light along its upper left rim.
    let shine = Gradient::new_linear((c.x - face, c.y - face), (c.x + face * 0.2, c.y + face * 0.2))
        .with_stops([(0.0, white(0.55)), (0.55, white(0.10)), (1.0, white(0.0))].as_slice());
    let mut crescent = BezPath::new();
    crescent.extend(Circle::new(c, face * 0.97).path_elements(0.1));
    fill(scene, at, &shine, &crescent);
}

/// A key in `r`. A lit key glows in `lit`; `hot` is the pointer over it, true while pressed.
/// Returns the color of its label and how far the cap has moved down.
pub(crate) fn key(
    scene: &mut Scene,
    at: Affine,
    r: [f32; 4],
    lit: Option<[u8; 4]>,
    hot: Option<bool>,
) -> ([u8; 4], f32) {
    recess(scene, at, r, 5.0, [22, 24, 25, 255]);
    let travel = if hot == Some(true) {
        2.0
    } else if lit.is_some() {
        1.0
    } else {
        0.0
    };
    let well = rect(r).inset(-2.0);
    let cap = Rect::new(well.x0, well.y0 + travel, well.x1, well.y1 - 2.0 + travel);
    let face = RoundedRect::from_rect(cap, 3.5);
    let body = lit.unwrap_or([70, 74, 77, 255]);
    let body = if hot == Some(false) {
        mix(body, [255; 4], 0.12)
    } else {
        body
    };
    // The side of the cap below its face.
    fill(
        scene,
        at,
        rgba(mix(body, [0, 0, 0, 255], 0.55), 1.0),
        &RoundedRect::from_rect(cap + Vec2::new(0.0, 2.0 - travel), 3.5),
    );
    let (top, bottom) = match lit {
        Some(_) => (mix(body, [255; 4], 0.45), mix(body, [0, 0, 0, 255], 0.12)),
        None => (mix(body, [255; 4], 0.16), mix(body, [0, 0, 0, 255], 0.32)),
    };
    fill(
        scene,
        at,
        &down(cap, &[(0.0, rgba(top, 1.0)), (1.0, rgba(bottom, 1.0))]),
        &face,
    );
    let rim = down(cap, &[(0.0, white(0.6)), (0.3, white(0.08)), (1.0, black(0.3))]);
    stroke(scene, at, 1.0, &rim, &RoundedRect::from_rect(cap.inset(-0.5), 3.0));
    let ink = if lit.is_some() {
        [16, 26, 22, 255]
    } else {
        [238, 240, 240, 255]
    };
    (ink, travel as f32 - 1.0)
}

/// Lit segments of a character, bits a to g from the top clockwise, then the middle.
fn segments(ch: char) -> Option<u8> {
    Some(match ch {
        '0' => 0b011_1111,
        '1' => 0b000_0110,
        '2' => 0b101_1011,
        '3' => 0b100_1111,
        '4' => 0b110_0110,
        '5' => 0b110_1101,
        '6' => 0b111_1101,
        '7' => 0b000_0111,
        '8' => 0b111_1111,
        '9' => 0b110_1111,
        '-' | '\u{2013}' => 0b100_0000,
        ' ' => 0,
        _ => return None,
    })
}

/// Width of a digit and of a point or colon, and the space after a digit, for height 1.
const DIGIT: f32 = 0.56;
const POINT: f32 = 0.2;
const COLON: f32 = 0.34;
const SPACE: f32 = 0.18;

/// Width of `s` in seven-segment digits of height `h`; none when a character has no such form.
pub(crate) fn digits_width(s: &str, h: f32) -> Option<f32> {
    let mut w = 0.0;
    for ch in s.chars() {
        w += match ch {
            '.' => POINT,
            ':' => COLON,
            _ => segments(ch).map(|_| DIGIT + SPACE)?,
        };
    }
    Some((w - SPACE).max(0.0) * h)
}

/// `s` in seven-segment digits of height `h` with the top left at (x, y), over their unlit segments.
pub(crate) fn digits(scene: &mut Scene, at: Affine, s: &str, x: f32, y: f32, h: f32, c: [u8; 4]) {
    // Digits lean by 6 degrees.
    let at = at
        * Affine::translate((x as f64, y as f64))
        * Affine::skew(-0.1, 0.0)
        * Affine::translate((0.1 * h as f64, 0.0));
    let h = h as f64;
    let (w, t) = (DIGIT as f64 * h, 0.12 * h);
    let (mut lit, mut off) = (BezPath::new(), BezPath::new());
    let mut pen = 0.0;
    // A bar between two points with pointed ends, shortened so that neighbours do not touch.
    let bar = |a: Point, b: Point, out: &mut BezPath| {
        let d = (b - a).normalize();
        let n = Vec2::new(-d.y, d.x) * t / 2.0;
        let (a, b) = (a + d * t * 0.12, b - d * t * 0.12);
        out.move_to(a);
        for p in [
            a + d * t / 2.0 + n,
            b - d * t / 2.0 + n,
            b,
            b - d * t / 2.0 - n,
            a + d * t / 2.0 - n,
        ] {
            out.line_to(p);
        }
        out.close_path();
    };
    for ch in s.chars() {
        match ch {
            '.' => {
                let dot = Circle::new((pen - 0.02 * h, h - t / 2.0), t * 0.62);
                lit.extend(dot.path_elements(0.05));
                pen += POINT as f64 * h;
            }
            ':' => {
                for k in [0.3, 0.7] {
                    lit.extend(Circle::new((pen + 0.08 * h, k * h), t * 0.62).path_elements(0.05));
                }
                pen += COLON as f64 * h;
            }
            _ => {
                let on = segments(ch).unwrap_or(0);
                let (x0, x1) = (pen + t / 2.0, pen + w - t / 2.0);
                let (y0, y1, y2) = (t / 2.0, h / 2.0, h - t / 2.0);
                let p = |x: f64, y: f64| Point::new(x, y);
                for (i, (a, b)) in [
                    (p(x0, y0), p(x1, y0)),
                    (p(x1, y0), p(x1, y1)),
                    (p(x1, y1), p(x1, y2)),
                    (p(x0, y2), p(x1, y2)),
                    (p(x0, y1), p(x0, y2)),
                    (p(x0, y0), p(x0, y1)),
                    (p(x0, y1), p(x1, y1)),
                ]
                .into_iter()
                .enumerate()
                {
                    bar(a, b, if on >> i & 1 == 1 { &mut lit } else { &mut off });
                }
                pen += w + SPACE as f64 * h;
            }
        }
    }
    fill(scene, at, rgba(c, 0.09), &off);
    stroke(scene, at, t * 0.9, rgba(c, 0.16), &lit);
    fill(scene, at, rgba(c, 1.0), &lit);
}

/// Angle of share `f` on a dial: 240 degrees from the lower left over the top.
pub(crate) fn dial_angle(f: f64) -> f64 {
    TAU * (5.0 + 8.0 * f) / 12.0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn grain_tiles_without_a_seam_and_keeps_the_plate_color() {
        for finish in [Finish::Brushed, Finish::Painted] {
            let g = grain(finish);
            assert_eq!(g.len(), TILE * TILE);
            let mean = g.iter().sum::<f32>() / g.len() as f32;
            assert!(mean.abs() < 0.05, "{finish:?} shifts the color by {mean}");
            // Steps across the seam are no larger than steps inside the tile.
            let step = |x: usize| {
                (0..TILE)
                    .map(|y| (g[y * TILE + (x + 1) % TILE] - g[y * TILE + x]).abs())
                    .sum::<f32>()
            };
            assert!(step(TILE - 1) < 1.3 * step(TILE / 2), "{finish:?}");
        }
    }

    #[test]
    fn displays_take_numbers_and_clocks_only() {
        assert_eq!(digits_width("8", 10.0), Some(5.6));
        let w = |s| digits_width(s, 10.0).unwrap();
        assert!(w("-12.5") > w("12.5") && w("12:30") > w("1230"));
        assert_eq!(w("\u{2013}"), w("0"));
        assert_eq!(digits_width("T+00:01", 10.0), None);
        // 8 lights everything, and every digit differs.
        let mut all: Vec<u8> = ('0'..='9').map(|c| segments(c).unwrap()).collect();
        assert_eq!(all[8], 0x7F);
        all.sort_unstable();
        all.dedup();
        assert_eq!(all.len(), 10);
    }

    #[test]
    fn a_dial_runs_from_the_lower_left_to_the_lower_right() {
        let at = |f| Vec2::from_angle(dial_angle(f));
        assert!(at(0.0).x < 0.0 && at(0.0).y > 0.0);
        assert!(at(0.5).x.abs() < 1e-9 && at(0.5).y < 0.0);
        assert!(at(1.0).x > 0.0 && at(1.0).y > 0.0);
    }
}
