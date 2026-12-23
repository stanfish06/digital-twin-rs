//! Layout (taffy) and painting (vello) of a panel's node tree.

use crate::device::{self, Device};
use crate::dither::{self, Dither};
use crate::shape::{self, Shape};
use crate::{
    Align, Background, Boxed, ButtonVariant, Fonts, Format, Justify, Kind, Look, MapFace, MapLabel, Material, Node,
    Size, Text, Value, VectorLayer, color, draw_text,
};
use std::collections::HashMap;
use taffy::prelude::*;
use vello::kurbo::{Affine, Arc, BezPath, Cap, Circle, Line, Point, Rect, RoundedRect, RoundedRectRadii, Stroke};
use vello::peniko::{Fill, Gradient, ImageData};

/// Text sizes and heights of a widget family, in logical pixels.
struct Metrics {
    title: f32,
    label: f32,
    body: f32,
    row: f32,
    button: f32,
    /// Horizontal padding of a button.
    button_pad: f32,
    /// Gap between the buttons of a choice.
    choice_gap: f32,
    /// A bar with its label.
    bar: f32,
    /// `Size` small to huge, for texts and for values.
    text: [f32; 4],
    value: [f32; 4],
    /// Large texts and values are semibold.
    strong: bool,
}

const INSTRUMENT: Metrics = Metrics {
    title: 14.0,
    label: 11.0,
    body: 13.0,
    row: 22.0,
    button: 28.0,
    button_pad: 12.0,
    choice_gap: 6.0,
    bar: 26.0,
    text: [11.0, 13.0, 18.0, 30.0],
    value: [16.0, 22.0, 30.0, 44.0],
    strong: true,
};

/// The Material 3 type scale (title medium, label medium, body medium; headline and display sizes
/// at regular weight) and the 40 px small button.
const MATERIAL: Metrics = Metrics {
    title: 16.0,
    label: 12.0,
    body: 14.0,
    row: 24.0,
    button: 40.0,
    button_pad: 16.0,
    choice_gap: 2.0,
    bar: 28.0,
    text: [12.0, 14.0, 22.0, 28.0],
    value: [16.0, 24.0, 32.0, 45.0],
    strong: false,
};

/// Room for displays, lamps and keys.
const DEVICE: Metrics = Metrics {
    row: 28.0,
    button: 34.0,
    button_pad: 14.0,
    choice_gap: 4.0,
    bar: 33.0,
    ..INSTRUMENT
};
/// Padding of a display around its digits, and the digits' height in a row.
const DISPLAY_PAD: f32 = 6.0;
const ROW_DIGITS: f32 = 13.0;
/// Size of a map that sets none.
pub const MAP_SIZE: (f32, f32) = (360.0, 240.0);
/// Inset of what a screen or a tape shows from its frame.
const SCREEN_PAD: f32 = 7.0;

/// The physical look, where Material does not take its place.
fn as_device(look: &Look) -> Option<Device> {
    look.device.filter(|_| look.material.is_none())
}

fn metrics(look: &Look) -> &'static Metrics {
    if as_device(look).is_some() {
        &DEVICE
    } else if look.material.is_some() {
        &MATERIAL
    } else {
        &INSTRUMENT
    }
}

/// Material 3 progress indicators: gap between indicator and track, and the stop dot's diameter.
const INDICATOR_GAP: f32 = 4.0;
const STOP_DOT: f32 = 4.0;
/// Material 3 state layers over a control's container.
const HOVER_LAYER: f32 = 0.08;
const PRESSED_LAYER: f32 = 0.10;

/// Coverage of a dithered gauge or bar at its start and at the value, and of the empty rest.
const RAMP: (f32, f32) = (0.35, 1.0);
const REST: f32 = 0.16;
/// Coverage of a dithered chart area under the line; it falls to 0 at the axis.
const AREA: f32 = 0.7;
/// Stroke width of a gauge and corner radius of a button in a look with a color ramp.
const RAMP_RING: f64 = 8.0;
const RAMP_BUTTON: f64 = 8.0;

/// Where a map lies, with the names that fit on it by `MapLabel::id`. Rects as x0, y0, x1, y1.
pub(crate) struct MapRect {
    pub path: Vec<usize>,
    pub rect: [f32; 4],
    pub labels: Vec<(usize, [f32; 4])>,
}

pub(crate) struct Out {
    /// Logical size of the panel box.
    pub size: (f32, f32),
    /// Button paths and rects as x0, y0, x1, y1.
    pub buttons: Vec<(Vec<usize>, [f32; 4])>,
    pub maps: Vec<MapRect>,
    /// Closed panel silhouette in logical box coordinates `[0..w, 0..h]`.
    pub path: BezPath,
}

/// Black or white, whichever reads better on `c`.
fn ink_on(c: [u8; 4]) -> [u8; 4] {
    let luma = 0.299 * c[0] as f32 + 0.587 * c[1] as f32 + 0.114 * c[2] as f32;
    if luma > 140.0 { [14, 16, 16, 255] } else { [255; 4] }
}

/// `cs` as evenly spaced gradient stops.
fn stops(cs: &[[u8; 4]]) -> Vec<(f32, vello::peniko::Color)> {
    let last = (cs.len() - 1).max(1) as f32;
    cs.iter()
        .enumerate()
        .map(|(i, c)| (i as f32 / last, color(*c)))
        .collect()
}

fn alpha(c: [u8; 4], a: f32) -> [u8; 4] {
    [c[0], c[1], c[2], (c[3] as f32 * a).round() as u8]
}

/// `v` written with `f`; `target` picks the default digits so an animated value keeps them.
pub(crate) fn format_number(v: f64, target: f64, f: &Format) -> String {
    if f.time_of_day {
        let s = v.rem_euclid(86_400.0).floor() as u64;
        return format!("{:02}:{:02}:{:02}", s / 3600, s / 60 % 60, s % 60);
    }
    if f.clock {
        let s = v.abs().floor() as u64;
        let sign = if v < 0.0 { '-' } else { '+' };
        return format!("T{sign}{:02}:{:02}:{:02}", s / 3600, s / 60 % 60, s % 60);
    }
    let d = f.digits.unwrap_or(if target.fract() == 0.0 { 0 } else { 1 }) as usize;
    if f.unit.is_empty() {
        format!("{v:.d$}")
    } else {
        format!("{v:.d$} {}", f.unit)
    }
}

const MISSING: &str = "\u{2013}";

/// Where `v` lies on a scale from `min` to `max`, 0 to 1; 0 on an empty scale.
fn share(v: f64, min: f64, max: f64) -> f64 {
    if max == min {
        return 0.0;
    }
    ((v - min) / (max - min)).clamp(0.0, 1.0)
}

/// A node's displayed number: the spring's value at `key`, else the target.
fn shown(values: &HashMap<String, f64>, key: &str, v: Option<f64>) -> Option<f64> {
    v.filter(|v| v.is_finite())
        .map(|t| values.get(key).copied().unwrap_or(t))
}

fn value_text(values: &HashMap<String, f64>, key: &str, v: &Value) -> String {
    match v {
        Value::Text(t) => t.clone(),
        Value::Number { value, format } => match shown(values, key, *value) {
            Some(x) => format_number(x, value.unwrap_or(x), format),
            None => MISSING.to_owned(),
        },
    }
}

struct Leaf<'a> {
    node: &'a Node,
    key: String,
    id: NodeId,
    title: bool,
}

struct Builder<'a, 'f> {
    fonts: &'f mut Fonts,
    look: &'a Look,
    values: &'a HashMap<String, f64>,
    tree: TaffyTree<()>,
    leaves: Vec<Leaf<'a>>,
    /// Per-node post-layout translation `[dx, dy]`.
    offsets: HashMap<NodeId, [f32; 2]>,
    /// Parabolic `curve` (logical px) for `Kind::Arc` containers.
    arcs: HashMap<NodeId, f32>,
}

fn align_items(a: Option<Align>) -> AlignItems {
    match a.unwrap_or(Align::Stretch) {
        Align::Start => AlignItems::START,
        Align::Center => AlignItems::CENTER,
        Align::End => AlignItems::END,
        Align::Stretch => AlignItems::STRETCH,
    }
}

fn justify_content(j: Option<Justify>) -> JustifyContent {
    match j.unwrap_or(Justify::Start) {
        Justify::Start => JustifyContent::START,
        Justify::Center => JustifyContent::CENTER,
        Justify::End => JustifyContent::END,
        Justify::Between => JustifyContent::SPACE_BETWEEN,
    }
}

fn container_style(b: &Boxed, dir: Option<FlexDirection>, columns: u16, look: &Look) -> Style {
    let gap = b.gap.unwrap_or(look.gap);
    let pad = b.padding.unwrap_or(0.0);
    let mut s = Style {
        display: if dir.is_some() { Display::Flex } else { Display::Grid },
        flex_direction: dir.unwrap_or(FlexDirection::Row),
        gap: taffy::Size {
            width: length(gap),
            height: length(gap),
        },
        padding: taffy::Rect {
            left: length(pad),
            right: length(pad),
            top: length(pad),
            bottom: length(pad),
        },
        flex_grow: b.grow.unwrap_or(0.0),
        flex_shrink: 0.0,
        ..Default::default()
    };
    if dir.is_none() {
        s.grid_template_columns = evenly_sized_tracks(columns.max(1));
    }
    s.align_items = align_items(b.align);
    s.justify_content = justify_content(b.justify);
    if let Some(w) = b.width {
        s.size.width = length(w);
    }
    if let Some(h) = b.height {
        s.size.height = length(h);
    }
    s
}

fn stack_style(b: &Boxed) -> Style {
    let pad = b.padding.unwrap_or(0.0);
    let mut s = Style {
        display: Display::Grid,
        grid_template_columns: vec![auto()],
        grid_template_rows: vec![auto()],
        padding: taffy::Rect {
            left: length(pad),
            right: length(pad),
            top: length(pad),
            bottom: length(pad),
        },
        flex_grow: b.grow.unwrap_or(0.0),
        flex_shrink: 0.0,
        align_items: align_items(b.align),
        justify_items: match b.justify.unwrap_or(Justify::Center) {
            Justify::Start => JustifyItems::START,
            Justify::Center => JustifyItems::CENTER,
            Justify::End => JustifyItems::END,
            Justify::Between => JustifyItems::STRETCH,
        },
        ..Default::default()
    };
    if let Some(w) = b.width {
        s.size.width = length(w);
    }
    if let Some(h) = b.height {
        s.size.height = length(h);
    }
    s
}

impl<'a> Builder<'a, '_> {
    fn text(&mut self, s: &str, px: f32, bold: bool, mono: bool) -> Text {
        self.fonts.text(s, px, bold, mono)
    }

    /// Size of a device's display showing `s` in digits of height `h`, for a number in a device look.
    fn display(&self, v: &Value, s: &str, h: f32) -> Option<(f32, f32)> {
        display(self.look, v, s, h)
    }

    /// Intrinsic size of a widget, and whether it stretches across its parent.
    fn measure(&mut self, n: &Node, key: &str, title: bool) -> (f32, f32, bool) {
        let mono = self.look.mono;
        let m = metrics(self.look);
        match &n.kind {
            Kind::Text { text, size, .. } => {
                let (px, bold) = if title {
                    (m.title, true)
                } else {
                    (
                        m.text[*size as usize],
                        m.strong && matches!(size, Size::Large | Size::Huge),
                    )
                };
                let t = self.text(text, px, bold, false);
                (t.width(), t.height(), false)
            }
            Kind::Field { label, value, .. } if as_device(self.look).is_some() => {
                let l = self.text(label, m.body, false, false).width();
                let (s, unit) = split_unit(value, self.values, key);
                let v = match self.display(value, &s, ROW_DIGITS) {
                    Some(d) => d.0,
                    None => self.text(&s, m.body, false, mono).width() + 2.0 * DISPLAY_PAD,
                };
                let u = self.text(&unit, m.body, false, false).width();
                (l + 24.0 + v + if unit.is_empty() { 0.0 } else { u + 6.0 }, m.row, true)
            }
            Kind::Field { label, value, .. } => {
                let l = self.text(label, m.body, false, false).width();
                let v = self
                    .text(&value_text(self.values, key, value), m.body, false, mono)
                    .width();
                (l + 24.0 + v, m.row, true)
            }
            Kind::Readout { label, value, size, .. } => {
                let l = self.text(label, m.label, false, false);
                let (s, unit) = split_unit(value, self.values, key);
                let px = m.value[*size as usize];
                let (vw, vh) = match self.display(value, &s, px * DIGIT_SHARE) {
                    Some(d) => d,
                    None => {
                        let v = self.text(&s, px, m.strong, mono);
                        (v.width(), v.height())
                    }
                };
                let u = self.text(&unit, m.body, false, false).width();
                let lh = if label.is_empty() { 0.0 } else { l.height() + 2.0 };
                (
                    l.width().max(vw + if unit.is_empty() { 0.0 } else { u + 4.0 }),
                    lh + vh,
                    false,
                )
            }
            Kind::Gauge { .. } => {
                let w = n.boxed.width.unwrap_or(128.0);
                // A device has a full round dial with the label below.
                let h = if as_device(self.look).is_some() {
                    w + 18.0
                } else {
                    w * 0.75 + 18.0
                };
                (w, h, false)
            }
            Kind::Tape { .. } => {
                let pad = as_device(self.look).map_or(0.0, |_| 2.0 * SCREEN_PAD);
                (72.0 + pad, 184.0 + pad, false)
            }
            Kind::Bar { .. } => (150.0, m.bar, true),
            Kind::Chart { .. } => (160.0, 112.0, true),
            Kind::Timeline { curve, .. } => {
                let pad = as_device(self.look).map_or(0.0, |_| 2.0 * SCREEN_PAD);
                (240.0 + pad, 48.0 + curve.abs() + pad, true)
            }
            Kind::Vector { .. } => (n.boxed.width.unwrap_or(120.0), n.boxed.height.unwrap_or(40.0), false),
            Kind::Map(_) => (MAP_SIZE.0, MAP_SIZE.1, true),
            Kind::Status { label, state, .. } => {
                let l = self.text(label, m.body, false, false).width();
                let s = self.text(state, m.body, true, false).width();
                (14.0 + l + 24.0 + s, m.row, true)
            }
            Kind::Button { label, .. } => (
                self.text(label, m.body, true, false).width() + 2.0 * m.button_pad,
                m.button,
                true,
            ),
            Kind::Choice { options, .. } => {
                let widest = options
                    .iter()
                    .map(|o| self.text(o, m.body, true, false).width())
                    .fold(0.0, f32::max);
                let n = options.len() as f32;
                (
                    n * (widest + 2.0 * m.button_pad) + (n - 1.0).max(0.0) * m.choice_gap,
                    m.button,
                    true,
                )
            }
            Kind::Divider => (0.0, 1.0, true),
            Kind::Row { .. } | Kind::Column { .. } | Kind::Grid { .. } | Kind::Stack { .. } | Kind::Arc { .. } => {
                unreachable!("containers are not measured")
            }
        }
    }

    fn build(&mut self, n: &'a Node, key: String, title: bool, in_stack: bool) -> NodeId {
        let child_key = |i: usize| {
            if key.is_empty() {
                i.to_string()
            } else {
                format!("{key}.{i}")
            }
        };
        let id = match &n.kind {
            Kind::Row { children } => {
                let ids: Vec<NodeId> = children
                    .iter()
                    .enumerate()
                    .map(|(i, c)| self.build(c, child_key(i), false, false))
                    .collect();
                let mut s = container_style(&n.boxed, Some(FlexDirection::Row), 0, self.look);
                if in_stack {
                    pin_stack_cell(&mut s);
                }
                self.tree.new_with_children(s, &ids).expect("taffy node")
            }
            Kind::Column { children } => {
                let ids: Vec<NodeId> = children
                    .iter()
                    .enumerate()
                    .map(|(i, c)| self.build(c, child_key(i), false, false))
                    .collect();
                let mut s = container_style(&n.boxed, Some(FlexDirection::Column), 0, self.look);
                if in_stack {
                    pin_stack_cell(&mut s);
                }
                self.tree.new_with_children(s, &ids).expect("taffy node")
            }
            Kind::Grid { columns, children } => {
                let ids: Vec<NodeId> = children
                    .iter()
                    .enumerate()
                    .map(|(i, c)| self.build(c, child_key(i), false, false))
                    .collect();
                let mut s = container_style(&n.boxed, None, *columns, self.look);
                if in_stack {
                    pin_stack_cell(&mut s);
                }
                self.tree.new_with_children(s, &ids).expect("taffy node")
            }
            Kind::Stack { children } => {
                let ids: Vec<NodeId> = children
                    .iter()
                    .enumerate()
                    .map(|(i, c)| self.build(c, child_key(i), false, true))
                    .collect();
                let mut s = stack_style(&n.boxed);
                if in_stack {
                    pin_stack_cell(&mut s);
                }
                self.tree.new_with_children(s, &ids).expect("taffy node")
            }
            Kind::Arc { children, curve } => {
                let ids: Vec<NodeId> = children
                    .iter()
                    .enumerate()
                    .map(|(i, c)| self.build(c, child_key(i), false, false))
                    .collect();
                let mut s = container_style(&n.boxed, Some(FlexDirection::Row), 0, self.look);
                let pad = n.boxed.padding.unwrap_or(0.0);
                // Reserve vertical headroom for the parabolic arc lift.
                s.padding.top = length(pad + curve.max(0.0));
                s.padding.bottom = length(pad + (-curve).max(0.0));
                if in_stack {
                    pin_stack_cell(&mut s);
                }
                let id = self.tree.new_with_children(s, &ids).expect("taffy node");
                if curve.abs() > 1e-3 {
                    self.arcs.insert(id, *curve);
                }
                id
            }
            _ => {
                let (w, h, stretch) = self.measure(n, &key, title);
                let b = &n.boxed;
                let (w, h) = (b.width.unwrap_or(w), b.height.unwrap_or(h));
                let grow = b.grow.unwrap_or(0.0);
                let mut s = Style {
                    flex_grow: grow,
                    flex_shrink: 0.0,
                    min_size: taffy::Size {
                        width: length(w),
                        height: length(h),
                    },
                    ..Default::default()
                };
                s.size.width = if stretch || grow > 0.0 { auto() } else { length(w) };
                s.size.height = if grow > 0.0 { auto() } else { length(h) };
                if in_stack {
                    pin_stack_cell(&mut s);
                }
                let id = self.tree.new_leaf(s).expect("taffy leaf");
                self.leaves.push(Leaf {
                    node: n,
                    key,
                    id,
                    title,
                });
                id
            }
        };
        if let Some(off) = n.boxed.offset {
            self.offsets.insert(id, off);
        }
        id
    }
}

fn pin_stack_cell(s: &mut Style) {
    s.grid_row = taffy::Line {
        start: line(1),
        end: auto(),
    };
    s.grid_column = taffy::Line {
        start: line(1),
        end: auto(),
    };
}

/// Height of the digits of a display relative to the text size they stand for.
const DIGIT_SHARE: f32 = 0.85;

/// Size of the display for a value written `s` in digits of height `h`; none when the look is no
/// device or `s` is not made of digits.
fn display(look: &Look, v: &Value, s: &str, h: f32) -> Option<(f32, f32)> {
    as_device(look)?;
    let Value::Number { .. } = v else { return None };
    let w = device::digits_width(s, h)?;
    Some((w + 2.0 * DISPLAY_PAD + 0.1 * h, h + 2.0 * DISPLAY_PAD - 2.0))
}

/// A readout's number and unit apart, so the unit can be drawn smaller.
fn split_unit(v: &Value, values: &HashMap<String, f64>, key: &str) -> (String, String) {
    match v {
        Value::Number { value, format } => {
            let bare = Format {
                unit: String::new(),
                ..format.clone()
            };
            match shown(values, key, *value) {
                Some(x) => (format_number(x, value.unwrap_or(x), &bare), format.unit.clone()),
                None => (MISSING.to_owned(), format.unit.clone()),
            }
        }
        Value::Text(t) => (t.clone(), String::new()),
    }
}

/// Lays out `body` (the first `titles` nodes are the title) as a padded column and paints it
/// into `scene` under `base`. `hot` is the button under the pointer and whether it is pressed.
#[allow(clippy::too_many_arguments)]
pub(crate) fn paint(
    fonts: &mut Fonts,
    scene: &mut vello::Scene,
    base: Affine,
    look: &Look,
    body: &[Node],
    titles: usize,
    values: &HashMap<String, f64>,
    pictures: &HashMap<Vec<usize>, ImageData>,
    hot: Option<(Vec<usize>, bool)>,
) -> Out {
    let mut b = Builder {
        fonts,
        look,
        values,
        tree: TaffyTree::new(),
        leaves: Vec::new(),
        offsets: HashMap::new(),
        arcs: HashMap::new(),
    };
    let ids: Vec<NodeId> = body
        .iter()
        .enumerate()
        .map(|(i, n)| {
            let key = if i < titles {
                format!("t{i}")
            } else {
                (i - titles).to_string()
            };
            b.build(n, key, i < titles, false)
        })
        .collect();
    let mut root = container_style(
        &Boxed {
            padding: Some(look.padding),
            ..Default::default()
        },
        Some(FlexDirection::Column),
        0,
        look,
    );
    root.min_size.width = length(look.min_width);
    let root = b.tree.new_with_children(root, &ids).expect("taffy root");
    b.tree
        .compute_layout(
            root,
            taffy::Size {
                width: AvailableSpace::MaxContent,
                height: AvailableSpace::MaxContent,
            },
        )
        .expect("taffy layout");
    let mut at = HashMap::new();
    absolute(&b.tree, root, (0.0, 0.0), &b.offsets, &b.arcs, &mut at);
    let size = b.tree.layout(root).expect("root layout").size;
    let (w, h) = (size.width, size.height);

    // Outer silhouette path for background, clip, border, hit-testing and SDF.
    let path = shape::build_path(&look.shape, w, h, look.radius);
    let background = if look.glass.is_some() {
        &Background::None
    } else {
        &look.background
    };
    match background {
        Background::Solid(c) if as_device(look).is_some() => {
            let d = as_device(look).expect("checked");
            let screws = d.screws && matches!(look.shape, Shape::Rect) && look.padding >= 18.0;
            device::plate(scene, base, &path, (w, h), *c, d, screws);
        }
        Background::None => {}
        Background::Solid(c) => scene.fill(Fill::NonZero, base, color(*c), None, &path),
        Background::Gradient(cs) if !cs.is_empty() && look.dither.is_some_and(|d| d.background) => {
            let cell = look.dither.map_or(1.0, |d| d.cell);
            let (brush, at) = dither::brush([0.0, 0.0, w, h], cell, |_, y, t| dither::step(cs, y / h, t));
            scene.fill(Fill::NonZero, base, &brush, Some(at), &path);
        }
        Background::Gradient(cs) if !cs.is_empty() => {
            let g = Gradient::new_linear((0.0, 0.0), (0.0, h as f64)).with_stops(stops(cs).as_slice());
            scene.fill(Fill::NonZero, base, &g, None, &path);
        }
        Background::Gradient(_) => {}
    }

    // Clip content to non-rectangular silhouettes so widgets never spill past angled/arched edges.
    let clipped = !matches!(look.shape, Shape::Rect);
    if clipped {
        scene.push_clip_layer(Fill::NonZero, base, &path);
    }

    // Inks for what a device shows on its dark screens.
    let screen = Look {
        device: None,
        text: [226, 236, 232, 255],
        label: [146, 160, 155, 255],
        ..look.clone()
    };
    let mut p = Painter {
        fonts: b.fonts,
        scene,
        base,
        look,
        screen: &screen,
        values,
        pictures,
        buttons: Vec::new(),
        maps: Vec::new(),
        hot,
    };
    for leaf in &b.leaves {
        let (x, y) = at[&leaf.id];
        let s = b.tree.layout(leaf.id).expect("leaf layout").size;
        p.leaf(leaf, [x, y, s.width, s.height]);
    }
    let (buttons, maps) = (p.buttons, p.maps);

    if clipped {
        scene.pop_layer();
    }

    // Crisp border drawn on top of clipped content; inset for plain rects, along silhouette otherwise.
    if let Some(c) = look.border.filter(|_| look.glass.is_none()) {
        if matches!(look.shape, Shape::Rect) {
            let inset = RoundedRect::new(0.5, 0.5, w as f64 - 0.5, h as f64 - 0.5, look.radius as f64);
            scene.stroke(&Stroke::new(1.0), base, color(c), None, &inset);
        } else {
            scene.stroke(&Stroke::new(1.2), base, color(c), None, &path);
        }
    }

    Out {
        size: (w, h),
        buttons,
        maps,
        path,
    }
}

fn absolute(
    tree: &TaffyTree<()>,
    id: NodeId,
    origin: (f32, f32),
    offsets: &HashMap<NodeId, [f32; 2]>,
    arcs: &HashMap<NodeId, f32>,
    out: &mut HashMap<NodeId, (f32, f32)>,
) {
    let l = tree.layout(id).expect("layout");
    let off = offsets.get(&id).copied().unwrap_or([0.0, 0.0]);
    let pos = (origin.0 + l.location.x + off[0], origin.1 + l.location.y + off[1]);
    out.insert(id, pos);
    let curve = arcs.get(&id).copied().unwrap_or(0.0);
    let children = tree.children(id).expect("children");
    let (arc_min, arc_span) = if curve.abs() > 1e-3 && children.len() >= 2 {
        let mut lo = f32::INFINITY;
        let mut hi = f32::NEG_INFINITY;
        for &c in &children {
            let cl = tree.layout(c).expect("child layout");
            let cx = cl.location.x + cl.size.width * 0.5;
            lo = lo.min(cx);
            hi = hi.max(cx);
        }
        (lo, (hi - lo).max(1.0))
    } else {
        (0.0, 1.0)
    };
    for c in children {
        let child_origin = if curve.abs() > 1e-3 {
            let u = if tree.child_count(id) < 2 {
                0.5
            } else {
                let cl = tree.layout(c).expect("child layout");
                let cx = cl.location.x + cl.size.width * 0.5;
                ((cx - arc_min) / arc_span).clamp(0.0, 1.0)
            };
            let lift = curve * 4.0 * u * (1.0 - u);
            (pos.0, pos.1 - lift)
        } else {
            pos
        };
        absolute(tree, c, child_origin, offsets, arcs, out);
    }
}

/// Height of the polyline `pts` (x ascending) at `x`, held flat past its ends.
fn height_at(pts: &[Point], x: f32) -> f32 {
    let x = x as f64;
    let i = pts.partition_point(|p| p.x < x);
    let (Some(a), Some(b)) = (pts.get(i.saturating_sub(1)), pts.get(i).or(pts.last())) else {
        return 0.0;
    };
    let t = if b.x > a.x {
        ((x - a.x) / (b.x - a.x)).clamp(0.0, 1.0)
    } else {
        0.0
    };
    (a.y + (b.y - a.y) * t) as f32
}

struct Painter<'a, 'f> {
    fonts: &'f mut Fonts,
    scene: &'f mut vello::Scene,
    base: Affine,
    look: &'a Look,
    /// `look` for widgets on a device's screen.
    screen: &'a Look,
    values: &'a HashMap<String, f64>,
    pictures: &'a HashMap<Vec<usize>, ImageData>,
    buttons: Vec<(Vec<usize>, [f32; 4])>,
    maps: Vec<MapRect>,
    hot: Option<(Vec<usize>, bool)>,
}

impl<'a> Painter<'a, '_> {
    fn text(&mut self, s: &str, px: f32, bold: bool, mono: bool) -> Text {
        self.fonts.text(s, px, bold, mono)
    }

    fn draw(&mut self, t: &Text, x: f32, y: f32, c: [u8; 4]) {
        // Letters are engraved in a device's plate: the lower edge of the cut catches light.
        if as_device(self.look).is_some() && (c == self.look.text || c == self.look.label) {
            let dark = c[1] < 128;
            let (dy, edge) = if dark {
                (1.0, [255, 255, 255, 120])
            } else {
                (-1.0, [0, 0, 0, 150])
            };
            draw_text(self.scene, self.base, t, x, y + dy, edge);
        }
        draw_text(self.scene, self.base, t, x, y, c);
    }

    fn fill(&mut self, shape: &impl vello::kurbo::Shape, c: [u8; 4]) {
        self.scene.fill(Fill::NonZero, self.base, color(c), None, shape);
    }

    fn stroke(&mut self, shape: &impl vello::kurbo::Shape, width: f64, c: [u8; 4]) {
        self.scene.stroke(
            &Stroke::new(width).with_caps(Cap::Round),
            self.base,
            color(c),
            None,
            shape,
        );
    }

    /// The dither of fills, when the look has one. A device keeps its own.
    fn fill_dither(&self) -> Option<Dither> {
        let device = as_device(self.look).is_some();
        self.look.dither.filter(|d| d.fills && !device)
    }

    /// The look's color ramp, where Material, device or dithered fills do not take its place.
    fn ramp(&self) -> Option<&'a [[u8; 4]]> {
        let look = self.look;
        let own = look.material.is_some() || look.device.is_some() || self.fill_dither().is_some();
        (!look.ramp.is_empty() && !own).then_some(&look.ramp[..])
    }

    /// Colors of a value's fill in a ramp look, and the share of the scale they span: the ramp over
    /// the whole scale, or the document's own color deepening up to the value at `f`.
    fn ramp_fill(&self, ramp: &[[u8; 4]], c: Option<[u8; 4]>, f: f32) -> (Vec<[u8; 4]>, f32) {
        match c {
            Some(c) => (vec![alpha(c, RAMP.0), c], f.max(1e-3)),
            None => (ramp.to_vec(), 1.0),
        }
    }

    /// A color from the document (threshold, series, text) for this look, or `default`.
    fn ink(&self, c: Option<[u8; 4]>, default: [u8; 4]) -> [u8; 4] {
        match (c, self.look.material) {
            (Some(c), Some(m)) => m.tone(c),
            (Some(c), None) => c,
            (None, _) => default,
        }
    }

    /// A device's display of width `w` and height `h` with `s` in digits of height `dh`.
    fn show_digits(&mut self, s: &str, [x, y, w, h]: [f32; 4], dh: f32, c: [u8; 4]) {
        device::recess(self.scene, self.base, [x, y, w, h], 3.0, device::SCREEN);
        device::digits(self.scene, self.base, s, x + DISPLAY_PAD, y + (h - dh) / 2.0, dh, c);
        device::glare(self.scene, self.base, [x, y, w, h], 3.0);
    }

    /// Text `t` in color `c` with its top left at (x, y), on a dark strip where the look is a device.
    fn draw_lit(&mut self, t: &Text, x: f32, y: f32, c: [u8; 4]) {
        if as_device(self.look).is_some() {
            let strip = [x - 4.0, y - 1.0, t.width() + 8.0, t.height() + 2.0];
            device::recess(self.scene, self.base, strip, 2.0, device::SCREEN);
            draw_text(self.scene, self.base, t, x, y, c);
        } else {
            self.draw(t, x, y, c);
        }
    }

    /// Paints with the inks for a device's screen, on a screen filling `r`.
    fn on_screen(&mut self, r: [f32; 4], paint: impl FnOnce(&mut Self, [f32; 4])) {
        if as_device(self.look).is_none() {
            return paint(self, r);
        }
        device::recess(self.scene, self.base, r, 5.0, device::SCREEN);
        let plate = std::mem::replace(&mut self.look, self.screen);
        let [x, y, w, h] = r;
        let p = SCREEN_PAD;
        paint(self, [x + p, y + p, w - 2.0 * p, h - 2.0 * p]);
        self.look = plate;
        device::glare(self.scene, self.base, r, 5.0);
    }

    /// Inside of outlined marks on the panel.
    fn hollow(&self) -> [u8; 4] {
        self.look.material.map_or([10, 12, 15, 255], |m| m.surface_container)
    }

    fn clip(&mut self, r: [f32; 4]) {
        let rect = Rect::new(r[0] as f64, r[1] as f64, (r[0] + r[2]) as f64, (r[1] + r[3]) as f64);
        self.scene.push_clip_layer(Fill::NonZero, self.base, &rect);
    }

    fn leaf(&mut self, leaf: &Leaf, r: [f32; 4]) {
        let [x, y, w, h] = r;
        let look = self.look;
        let m = metrics(look);
        let mono = look.mono;
        let key = leaf.key.as_str();
        match &leaf.node.kind {
            Kind::Text { text, size, color: c } => {
                let (px, bold) = if leaf.title {
                    (m.title, true)
                } else {
                    (
                        m.text[*size as usize],
                        m.strong && matches!(size, Size::Large | Size::Huge),
                    )
                };
                let t = self.text(text, px, bold, false);
                let default = if leaf.title && look.material.is_none() && look.device.is_none() {
                    look.accent
                } else if *size == Size::Small {
                    look.label
                } else {
                    look.text
                };
                let c = self.ink(*c, default);
                self.draw(&t, x, y + (h - t.height()) / 2.0, c);
            }
            Kind::Field { label, value, color: c } if as_device(look).is_some() => {
                let l = self.text(label, m.body, false, false);
                self.draw(&l, x, y + (h - l.height()) / 2.0, look.label);
                let (s, unit) = split_unit(value, self.values, key);
                let mut right = x + w;
                if !unit.is_empty() {
                    let u = self.text(&unit, m.body, false, false);
                    right -= u.width();
                    self.draw(&u, right, y + (h - u.height()) / 2.0, look.label);
                    right -= 6.0;
                }
                if let Some((dw, dh)) = display(look, value, &s, ROW_DIGITS) {
                    let at = [right - dw, y + (h - dh) / 2.0, dw, dh];
                    self.show_digits(&s, at, ROW_DIGITS, c.unwrap_or(look.accent));
                } else {
                    let v = self.text(&s, m.body, false, mono);
                    let ty = y + (h - v.height()) / 2.0;
                    match c {
                        Some(c) => self.draw_lit(&v, right - v.width() - 4.0, ty, *c),
                        None => self.draw(&v, right - v.width(), ty, look.text),
                    }
                }
            }
            Kind::Field { label, value, color: c } => {
                let l = self.text(label, m.body, false, false);
                let v = self.text(&value_text(self.values, key, value), m.body, false, mono);
                let ty = y + (h - l.height()) / 2.0;
                self.draw(&l, x, ty, look.label);
                self.draw(
                    &v,
                    x + w - v.width(),
                    y + (h - v.height()) / 2.0,
                    self.ink(*c, look.text),
                );
            }
            Kind::Readout {
                label,
                value,
                color: c,
                size,
            } => {
                let mut ty = y;
                if !label.is_empty() {
                    let l = self.text(label, m.label, false, false);
                    self.draw(&l, x, y, look.label);
                    ty += l.height() + 2.0;
                }
                let (s, unit) = split_unit(value, self.values, key);
                let px = m.value[*size as usize];
                if let Some((dw, dh)) = display(look, value, &s, px * DIGIT_SHARE) {
                    self.show_digits(&s, [x, ty, dw, dh], px * DIGIT_SHARE, c.unwrap_or(look.accent));
                    let u = self.text(&unit, m.body, false, false);
                    self.draw(&u, x + dw + 5.0, ty + dh - u.height() - 2.0, look.label);
                    return;
                }
                let v = self.text(&s, px, m.strong, mono);
                self.draw(&v, x, ty, self.ink(*c, look.text));
                if !unit.is_empty() {
                    let u = self.text(&unit, m.body, false, false);
                    // Bottom-align the unit with the number's baseline area.
                    self.draw(
                        &u,
                        x + v.width() + 4.0,
                        ty + v.height() - u.height() - v.height() * 0.08,
                        look.label,
                    );
                }
            }
            Kind::Gauge {
                label,
                value,
                min,
                max,
                format,
                color: c,
            } => self.gauge(r, key, label, *value, *min, *max, format, *c),
            Kind::Tape {
                label,
                value,
                span,
                step,
                format,
            } => self.on_screen(r, |p, r| p.tape(r, key, label, *value, *span, *step, format)),
            Kind::Bar {
                label,
                value,
                min,
                max,
                format,
                color: c,
            } => {
                let l = self.text(label, m.label, false, false);
                self.draw(&l, x, y, look.label);
                let shown = shown(self.values, key, *value);
                let s = shown.map_or(MISSING.to_owned(), |v| format_number(v, value.unwrap_or(v), format));
                let t = self.text(&s, m.label, false, mono);
                self.draw(&t, x + w - t.width(), y, look.text);
                let f = shown.map(|v| share(v, *min, *max) as f32);
                self.bar(r, f, *c);
            }
            Kind::Chart {
                label,
                unit,
                series,
                window,
                min,
                max,
                fill,
            } => self.chart(r, label, unit, series, *window, *min, *max, *fill),
            Kind::Timeline {
                now,
                events,
                window,
                curve,
            } => self.on_screen(r, |p, r| p.timeline(r, *now, events, *window, *curve)),
            Kind::Vector { layers, view_box } => self.vector(r, layers, *view_box),
            Kind::Map(face) => self.on_screen(r, |p, r| p.map(r, face)),
            Kind::Status { label, state, color: c } => {
                let c = self.ink(*c, look.label);
                // On a device only the lamp has the state's color.
                let mut word = c;
                let at = Point::new((x + 4.0) as f64, (y + h / 2.0) as f64);
                if as_device(look).is_some() {
                    device::lamp(self.scene, self.base, at + (1.0, 0.0), 4.5, c);
                    word = look.text;
                } else {
                    self.fill(&Circle::new(at, 3.5), c);
                }
                let l = self.text(label, m.body, false, false);
                let lead = if as_device(look).is_some() { 18.0 } else { 14.0 };
                self.draw(&l, x + lead, y + (h - l.height()) / 2.0, look.text);
                let s = self.text(state, m.body, true, false);
                self.draw(&s, x + w - s.width(), y + (h - s.height()) / 2.0, word);
            }
            Kind::Button {
                label,
                active,
                variant,
                path,
            } => {
                let variant = variant.unwrap_or(if *active {
                    ButtonVariant::Filled
                } else {
                    ButtonVariant::Tonal
                });
                self.button(r, label, *active, variant, path.clone(), [h / 2.0; 4]);
            }
            Kind::Choice {
                options,
                selected,
                path,
            } => self.choice(r, options, *selected, path),
            Kind::Divider if as_device(look).is_some() => {
                device::groove(self.scene, self.base, x as f64, (x + w) as f64, y as f64 + 0.5);
            }
            Kind::Divider => {
                let line = Line::new((x as f64, y as f64 + 0.5), ((x + w) as f64, y as f64 + 0.5));
                let c = look.material.map_or(alpha(look.label, 0.3), |m| m.outline_variant);
                self.scene.stroke(&Stroke::new(1.0), self.base, color(c), None, &line);
            }
            Kind::Row { .. } | Kind::Column { .. } | Kind::Grid { .. } | Kind::Stack { .. } | Kind::Arc { .. } => {}
        }
    }

    /// Fills `shape` in `c`, with cells on where `coverage(x, y)` at the cell centre exceeds the
    /// cell's threshold.
    fn fill_cells(
        &mut self,
        shape: &impl vello::kurbo::Shape,
        bounds: [f32; 4],
        d: Dither,
        c: [u8; 4],
        coverage: impl Fn(f32, f32) -> f32,
    ) {
        let (brush, at) = dither::brush(bounds, d.cell, |x, y, t| if coverage(x, y) > t { c } else { [0; 4] });
        self.scene.fill(Fill::NonZero, self.base, &brush, Some(at), shape);
    }

    /// A button in `r`: its face, label and hit rectangle. `corners` are the Material radii (top
    /// left, top right, bottom right, bottom left).
    fn button(
        &mut self,
        r: [f32; 4],
        label: &str,
        active: bool,
        variant: ButtonVariant,
        path: Vec<usize>,
        corners: [f32; 4],
    ) {
        let [x, y, w, h] = r;
        let look = self.look;
        let hot = self.hot.as_ref().filter(|(p, _)| *p == path).map(|(_, down)| *down);
        let mut drop = 0.0;
        let ink = if let Some(m) = look.material {
            self.material_face(r, &m, variant, hot, corners)
        } else if as_device(look).is_some() {
            let (ink, down) = device::key(self.scene, self.base, r, active.then_some(look.accent), hot);
            drop = down;
            ink
        } else if let Some(d) = self.fill_dither() {
            let face = Rect::new(x as f64, y as f64, (x + w) as f64, (y + h) as f64);
            if active {
                self.fill(&face, look.accent);
            }
            // Under the pointer the face fills with cells, denser while pressed.
            if let Some(down) = hot {
                // Fewer on a filled face, where they are close to the label.
                let (share, c) = match (active, down) {
                    (true, down) => (if down { 0.2 } else { 0.1 }, alpha(ink_on(look.accent), 0.5)),
                    (false, down) => (if down { 0.4 } else { 0.2 }, look.label),
                };
                self.fill_cells(&face, r, d, c, |_, _| share);
            }
            if !active {
                self.scene.stroke(
                    &Stroke::new(1.0),
                    self.base,
                    color(alpha(look.label, 0.55)),
                    None,
                    &face.inset(-0.5),
                );
            }
            if active { ink_on(look.accent) } else { look.text }
        } else if let Some(ramp) = self.ramp() {
            let face = RoundedRect::new(x as f64, y as f64, (x + w) as f64, (y + h) as f64, RAMP_BUTTON);
            if active {
                let g = Gradient::new_linear((x as f64, 0.0), ((x + w) as f64, 0.0)).with_stops(stops(ramp).as_slice());
                self.scene.fill(Fill::NonZero, self.base, &g, None, &face);
                let ink = ink_on(ramp[ramp.len() / 2]);
                if let Some(down) = hot {
                    self.fill(&face, alpha(ink, if down { 0.2 } else { 0.1 }));
                }
                ink
            } else {
                let share = hot.map_or(0.14, |down| if down { 0.3 } else { 0.22 });
                self.fill(&face, alpha(look.label, share));
                look.text
            }
        } else {
            self.instrument_face(r, active);
            if active { look.text } else { alpha(look.text, 0.88) }
        };
        let t = self.text(label, metrics(look).body, true, false);
        self.draw(&t, x + (w - t.width()) / 2.0, y + (h - t.height()) / 2.0 + drop, ink);
        self.buttons.push((path, [x, y, x + w, y + h]));
    }

    /// The beveled face with a rail along its bottom edge.
    fn instrument_face(&mut self, r: [f32; 4], active: bool) {
        let [x, y, w, h] = r;
        let look = self.look;
        let mut bevel = shape::build_path(
            &Shape::Chamfer {
                cut: 4.0,
                corners: Some([4.0, 0.0, 4.0, 0.0]),
            },
            w,
            h,
            0.0,
        );
        bevel.apply_affine(Affine::translate((x as f64, y as f64)));
        let ink = if active { look.accent } else { look.label };
        self.fill(&bevel, alpha(ink, if active { 0.18 } else { 0.08 }));
        self.scene.stroke(
            &Stroke::new(0.8),
            self.base,
            color(alpha(ink, if active { 0.65 } else { 0.28 })),
            None,
            &bevel,
        );
        let rail = Line::new(
            ((x + 4.0) as f64, (y + h - 1.0) as f64),
            ((x + w - 4.0) as f64, (y + h - 1.0) as f64),
        );
        self.scene.stroke(
            &Stroke::new(if active { 2.0 } else { 0.75 }),
            self.base,
            color(if active { look.accent } else { alpha(look.label, 0.35) }),
            None,
            &rail,
        );
    }

    /// A Material container with its state layer; returns the label color.
    fn material_face(
        &mut self,
        r: [f32; 4],
        m: &Material,
        variant: ButtonVariant,
        hot: Option<bool>,
        corners: [f32; 4],
    ) -> [u8; 4] {
        let [x, y, w, h] = r;
        let rect = Rect::new(x as f64, y as f64, (x + w) as f64, (y + h) as f64);
        let [tl, tr, br, bl] = corners.map(|c| c as f64);
        let face = RoundedRect::from_rect(rect, RoundedRectRadii::new(tl, tr, br, bl));
        let (container, ink) = match variant {
            ButtonVariant::Filled => (Some(self.look.accent), m.on_primary),
            ButtonVariant::Tonal => (Some(m.secondary_container), m.on_secondary_container),
            ButtonVariant::Outlined => (None, m.on_surface_variant),
            ButtonVariant::Text => (None, self.look.accent),
        };
        if let Some(c) = container {
            self.fill(&face, c);
        }
        if variant == ButtonVariant::Outlined {
            let edge = RoundedRect::from_rect(rect.inset(-0.5), RoundedRectRadii::new(tl, tr, br, bl));
            self.stroke(&edge, 1.0, m.outline_variant);
        }
        if let Some(down) = hot {
            self.fill(&face, alpha(ink, if down { PRESSED_LAYER } else { HOVER_LAYER }));
        }
        ink
    }

    /// Joined buttons of equal width. In Material the outer ends and the selected button are fully
    /// round and the inner corners are 8 px, as in its connected button group.
    fn choice(&mut self, r: [f32; 4], options: &[String], selected: Option<usize>, path: &[usize]) {
        let [x, y, w, h] = r;
        let n = options.len();
        let gap = metrics(self.look).choice_gap;
        let each = (w - gap * n.saturating_sub(1) as f32) / n.max(1) as f32;
        for (i, label) in options.iter().enumerate() {
            let on = selected == Some(i);
            let (full, inner) = (h / 2.0, 8.0);
            let left = if on || i == 0 { full } else { inner };
            let right = if on || i + 1 == n { full } else { inner };
            let variant = if on {
                ButtonVariant::Filled
            } else {
                ButtonVariant::Tonal
            };
            let option = path.iter().copied().chain([i]).collect();
            let at = [x + i as f32 * (each + gap), y, each, h];
            self.button(at, label, on, variant, option, [left, right, right, left]);
        }
    }

    /// The bar along the bottom of `r`, filled to share `f`.
    fn bar(&mut self, r: [f32; 4], f: Option<f32>, own: Option<[u8; 4]>) {
        let [x, y, w, h] = r;
        let look = self.look;
        let c = self.ink(own, look.accent);
        let dither = self.fill_dither();
        if let Some(m) = look.material {
            // Indicator, gap, track and stop dot of the Material 3 linear progress indicator.
            let t = 4.0;
            let by = y + h - t;
            let pill =
                |x0: f32, x1: f32| RoundedRect::new(x0 as f64, by as f64, x1 as f64, (by + t) as f64, t as f64 / 2.0);
            let end = f.map_or(x - INDICATOR_GAP, |f| x + (w * f).max(t));
            if end + INDICATOR_GAP + t <= x + w {
                self.fill(&pill(end + INDICATOR_GAP, x + w), m.secondary_container);
                self.fill(&pill(x + w - STOP_DOT, x + w), c);
            }
            if f.is_some() {
                self.fill(&pill(x, end), c);
            }
        } else if as_device(look).is_some() {
            device::led_bar(self.scene, self.base, [x, y + h - 16.0, w, 16.0], f.unwrap_or(0.0), c);
        } else if let Some(d) = dither {
            // Whole cells: four high, square ends.
            let bh = 4.0 * d.cell;
            let by = ((y + h - bh) / d.cell).floor() * d.cell;
            let area = [x, by, w, bh];
            let rect = Rect::new(x as f64, by as f64, (x + w) as f64, (by + bh) as f64);
            let end = x + w * f.unwrap_or(0.0);
            self.fill_cells(&rect, area, d, look.label, |cx, _| if cx > end { REST } else { 0.0 });
            if end > x {
                self.fill_cells(&rect, area, d, c, |cx, _| {
                    if cx > end {
                        0.0
                    } else {
                        RAMP.0 + (RAMP.1 - RAMP.0) * (cx - x) / (end - x)
                    }
                });
            }
        } else if let Some(ramp) = self.ramp() {
            let by = (y + h - 7.0) as f64;
            let pill = |end: f32| RoundedRect::new(x as f64, by, end as f64, by + 6.0, 3.0);
            self.fill(&pill(x + w), alpha(look.label, REST));
            if let Some(f) = f {
                let (cs, span) = self.ramp_fill(ramp, own, f);
                let g = Gradient::new_linear((x as f64, 0.0), ((x + w * span) as f64, 0.0))
                    .with_stops(stops(&cs).as_slice());
                self.scene
                    .fill(Fill::NonZero, self.base, &g, None, &pill(x + (w * f).max(6.0)));
            }
        } else {
            let by = (y + h - 6.0) as f64;
            let track = RoundedRect::new(x as f64, by, (x + w) as f64, by + 5.0, 2.5);
            self.fill(&track, alpha(look.label, 0.2));
            if let Some(f) = f {
                let fill = RoundedRect::new(x as f64, by, (x + w * f) as f64, by + 5.0, 2.5);
                self.fill(&fill, c);
            }
        }
    }

    /// The Material 3 circular progress indicator over `sweep`, filled to share `f`.
    #[allow(clippy::too_many_arguments)]
    fn material_ring(
        &mut self,
        center: Point,
        radius: f64,
        width: f64,
        start: f64,
        sweep: f64,
        f: Option<f64>,
        c: [u8; 4],
    ) {
        let track = self.look.material.map_or(self.look.label, |m| m.secondary_container);
        // The gap is measured between the round caps.
        let gap = (INDICATOR_GAP as f64 + width) / radius;
        let from = f.map_or(0.0, |f| sweep * f + gap);
        if from < sweep {
            let rest = Arc::new(center, (radius, radius), start + from, sweep - from, 0.0);
            self.stroke(&rest, width, track);
        }
        if let Some(f) = f {
            // A round-capped arc of no length is a dot.
            let value = Arc::new(center, (radius, radius), start, (sweep * f).max(1e-3), 0.0);
            self.stroke(&value, width, c);
        }
    }

    /// A ring in cells: sparse up to `sweep`, denser towards the value at share `f`.
    #[allow(clippy::too_many_arguments)]
    fn dither_ring(
        &mut self,
        center: Point,
        radius: f64,
        start: f64,
        sweep: f64,
        f: Option<f64>,
        c: [u8; 4],
        d: Dither,
    ) {
        let width = 4.0 * d.cell as f64;
        let outer = radius + width / 2.0;
        let bounds = [
            (center.x - outer) as f32,
            (center.y - outer) as f32,
            2.0 * outer as f32,
            2.0 * outer as f32,
        ];
        let label = self.look.label;
        let (brush, at) = dither::brush(bounds, d.cell, |x, y, t| {
            let a = (y as f64 - center.y).atan2(x as f64 - center.x) - start;
            let u = a.rem_euclid(std::f64::consts::TAU) / sweep;
            match f.filter(|f| u <= *f) {
                Some(f) => {
                    let share = RAMP.0 + (RAMP.1 - RAMP.0) * (u / f.max(1e-6)) as f32;
                    if share > t { c } else { [0; 4] }
                }
                None if REST > t => label,
                None => [0; 4],
            }
        });
        let ring = Arc::new(center, (radius, radius), start, sweep, 0.0);
        self.scene.stroke(
            &Stroke::new(width).with_caps(Cap::Butt),
            self.base,
            &brush,
            Some(at),
            &ring,
        );
    }

    /// A round-capped arc whose color runs along it (`ramp_fill`), over a faint track.
    #[allow(clippy::too_many_arguments)]
    fn ramp_ring(
        &mut self,
        center: Point,
        radius: f64,
        start: f64,
        sweep: f64,
        f: Option<f64>,
        ramp: &[[u8; 4]],
        own: Option<[u8; 4]>,
    ) {
        let track = Arc::new(center, (radius, radius), start, sweep, 0.0);
        self.stroke(&track, RAMP_RING, alpha(self.look.label, REST));
        let Some(f) = f else { return };
        let (cs, span) = self.ramp_fill(ramp, own, f as f32);
        // The gradient's zero angle lies before the start cap, so the cap keeps the first color
        // instead of wrapping around to the last.
        let lead = RAMP_RING / radius;
        let g = Gradient::new_sweep(center, lead as f32, (lead + sweep * span as f64) as f32)
            .with_stops(stops(&cs).as_slice());
        let turn = Affine::rotate_about(start - lead, center);
        // A round-capped arc of no length is a dot.
        let value = Arc::new(center, (radius, radius), start, (sweep * f).max(1e-3), 0.0);
        self.scene.stroke(
            &Stroke::new(RAMP_RING).with_caps(Cap::Round),
            self.base,
            &g,
            Some(turn),
            &value,
        );
    }

    fn vector(&mut self, r: [f32; 4], layers: &[VectorLayer], view_box: [f32; 4]) {
        let [x, y, w, h] = r;
        let [vx, vy, vw, vh] = view_box;
        let sx = w as f64 / vw.abs().max(1e-4) as f64;
        let sy = h as f64 / vh.abs().max(1e-4) as f64;
        let geom_xf = Affine::translate((x as f64, y as f64))
            * Affine::scale_non_uniform(sx, sy)
            * Affine::translate((-vx as f64, -vy as f64));
        for layer in layers {
            let Ok(mut path) = BezPath::from_svg(&layer.d) else {
                continue;
            };
            // Apply coordinate transform to geometry so stroke_width stays in logical pixels.
            path.apply_affine(geom_xf);
            if let Some(fill) = layer.fill {
                self.scene.fill(Fill::NonZero, self.base, color(fill), None, &path);
            }
            if let Some(stroke) = layer.stroke {
                let sw = layer.stroke_width.max(0.5) as f64;
                self.scene.stroke(
                    &Stroke::new(sw).with_caps(Cap::Round),
                    self.base,
                    color(stroke),
                    None,
                    &path,
                );
            }
        }
    }

    fn map(&mut self, r: [f32; 4], face: &MapFace) {
        let [x, y, w, h] = r;
        self.maps.push(MapRect {
            path: face.path.clone(),
            rect: [x, y, x + w, y + h],
            labels: Vec::new(),
        });
        let m = metrics(self.look);
        let rect = Rect::new(x as f64, y as f64, (x + w) as f64, (y + h) as f64);
        let Some(picture) = self.pictures.get(&face.path) else {
            let t = self.text(&face.note, m.body, false, false);
            return self.draw(
                &t,
                x + (w - t.width()) / 2.0,
                y + (h - t.height()) / 2.0,
                self.look.label,
            );
        };
        self.scene.push_clip_layer(Fill::NonZero, self.base, &rect);
        let fit = Affine::translate((x as f64, y as f64))
            * Affine::scale_non_uniform(w as f64 / picture.width as f64, h as f64 / picture.height as f64);
        self.scene.draw_image(picture, self.base * fit);

        let paper = self.hollow();
        let at = |p: [f32; 2]| Point::new((x + p[0] * w) as f64, (y + p[1] * h) as f64);
        if let Some(c) = face.camera {
            let accent = self.look.accent;
            if let Some([left, right]) = c.sees {
                let mut cone = BezPath::new();
                cone.move_to(at(c.at));
                cone.line_to(at(left));
                cone.line_to(at(right));
                cone.close_path();
                self.fill(&cone, alpha(accent, 0.45));
            }
            self.fill(&Circle::new(at(c.at), 7.0), paper);
            self.fill(&Circle::new(at(c.at), 5.0), accent);
        }

        // A name that would cover one before it is left out; the one under the pointer goes first.
        let mut taken: Vec<(usize, [f32; 4])> = Vec::new();
        let (hot, others): (Vec<&MapLabel>, Vec<&MapLabel>) = face.labels.iter().partition(|l| l.hot);
        for label in hot.into_iter().chain(others) {
            let t = self.text(&label.text, m.body, label.hot, false);
            let (tw, th) = (t.width() + 12.0, t.height() + 4.0);
            let p = at(label.at);
            let (lx, ly) = (p.x as f32 - tw / 2.0, p.y as f32 - th - 4.0);
            let chip = [lx, ly, lx + tw, ly + th];
            let inside = lx >= x && chip[2] <= x + w && ly >= y && chip[3] <= y + h;
            let meets = |o: &[f32; 4]| {
                chip[0] < o[2] + 2.0 && chip[2] > o[0] - 2.0 && chip[1] < o[3] + 2.0 && chip[3] > o[1] - 2.0
            };
            if !inside || taken.iter().any(|(_, o)| meets(o)) {
                continue;
            }
            taken.push((label.id, chip));
            let chip = Rect::new(lx as f64, ly as f64, (lx + tw) as f64, (ly + th) as f64);
            self.fill(
                &chip.to_rounded_rect(4.0),
                alpha(paper, if label.hot { 1.0 } else { 0.8 }),
            );
            draw_text(self.scene, self.base, &t, lx + 6.0, ly + 2.0, ink_on(paper));
        }
        self.scene.pop_layer();
        if let Some(map) = self.maps.last_mut() {
            map.labels = taken;
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn gauge(
        &mut self,
        r: [f32; 4],
        key: &str,
        label: &str,
        value: Option<f64>,
        min: f64,
        max: f64,
        format: &Format,
        own: Option<[u8; 4]>,
    ) {
        let [x, y, w, h] = r;
        let look = self.look;
        let c = self.ink(own, look.accent);
        if as_device(look).is_some() {
            return self.dial(r, key, label, value, (min, max), format, c);
        }
        let rr = (w / 2.0 - 6.0) as f64;
        let center = Point::new((x + w / 2.0) as f64, (y + 6.0) as f64 + rr);
        // 240 degrees from lower left, clockwise over the top (y points down).
        let (start, sweep) = (150f64.to_radians(), 240f64.to_radians());
        let shown = shown(self.values, key, value);
        let f = shown.map(|v| share(v, min, max));
        let dither = self.fill_dither();
        let m = metrics(look);
        if look.material.is_some() {
            let width = (rr * 0.13).clamp(4.0, 8.0);
            self.material_ring(center, rr - width / 2.0, width, start, sweep, f, c);
        } else if let Some(ramp) = self.ramp() {
            self.ramp_ring(center, rr - RAMP_RING / 2.0, start, sweep, f, ramp, own);
        } else {
            if let Some(d) = dither {
                self.dither_ring(center, rr - 2.0 * d.cell as f64, start, sweep, f, c, d);
            } else {
                let track = Arc::new(center, (rr, rr), start, sweep, 0.0);
                self.scene.stroke(
                    &Stroke::new(2.0).with_caps(Cap::Butt),
                    self.base,
                    color(alpha(look.label, 0.25)),
                    None,
                    &track,
                );
                if rr > 8.0 {
                    let inner = Arc::new(center, (rr - 4.0, rr - 4.0), start, sweep, 0.0);
                    self.scene.stroke(
                        &Stroke::new(0.75).with_caps(Cap::Butt),
                        self.base,
                        color(alpha(c, 0.24)),
                        None,
                        &inner,
                    );
                }
            }
            let ticks = if w < 72.0 { 12 } else { 32 };
            let major_step = if ticks == 32 { 8 } else { 4 };
            for k in 0..=ticks {
                let a = start + sweep * k as f64 / ticks as f64;
                let (s, co) = a.sin_cos();
                let major = k % major_step == 0;
                let (r0, r1) = if major {
                    (rr + 3.0, rr + 8.0)
                } else {
                    (rr + 4.5, rr + 6.8)
                };
                let tick = Line::new(
                    (center.x + co * r0, center.y + s * r0),
                    (center.x + co * r1, center.y + s * r1),
                );
                self.scene.stroke(
                    &Stroke::new(if major { 1.1 } else { 0.75 }),
                    self.base,
                    color(alpha(look.label, if major { 0.68 } else { 0.30 })),
                    None,
                    &tick,
                );
            }
            if let Some(f) = f {
                if f > 0.0 && dither.is_none() {
                    let arc = Arc::new(center, (rr, rr), start, sweep * f, 0.0);
                    let g = Gradient::new_linear((x as f64, 0.0), ((x + w) as f64, 0.0))
                        .with_stops([(0.0, color(alpha(c, 0.45))), (1.0, color(c))].as_slice());
                    self.scene
                        .stroke(&Stroke::new(3.5).with_caps(Cap::Butt), self.base, &g, None, &arc);
                }
                let a = start + sweep * f;
                let (s, co) = a.sin_cos();
                let needle = Line::new(
                    (center.x + co * (rr - 5.0), center.y + s * (rr - 5.0)),
                    (center.x + co * (rr + 4.0), center.y + s * (rr + 4.0)),
                );
                self.scene.stroke(
                    &Stroke::new(1.8).with_caps(Cap::Butt),
                    self.base,
                    color(look.text),
                    None,
                    &needle,
                );
            }
        }
        let (s, unit) = match shown {
            Some(v) => {
                let bare = Format {
                    unit: String::new(),
                    ..format.clone()
                };
                (format_number(v, value.unwrap_or(v), &bare), format.unit.clone())
            }
            None => (MISSING.to_owned(), format.unit.clone()),
        };
        let px = (w * if m.strong { 0.17 } else { 0.2 }).clamp(14.0, 36.0);
        let px = if m.strong { px.min(30.0) } else { px };
        let t = self.text(&s, px, m.strong, look.mono);
        self.draw(
            &t,
            x + (w - t.width()) / 2.0,
            center.y as f32 - t.height() / 2.0 - 2.0,
            look.text,
        );
        if !unit.is_empty() {
            let u = self.text(&unit, m.label, false, false);
            self.draw(
                &u,
                x + (w - u.width()) / 2.0,
                center.y as f32 + t.height() / 2.0 - 2.0,
                look.label,
            );
        }
        let l = self.text(label, m.label, false, false);
        self.draw(&l, x + (w - l.width()) / 2.0, y + h - l.height(), look.label);
    }

    #[allow(clippy::too_many_arguments)]
    fn tape(&mut self, r: [f32; 4], key: &str, label: &str, value: Option<f64>, span: f64, step: f64, format: &Format) {
        let [x, y, w, h] = r;
        let look = self.look;
        let head = if format.unit.is_empty() {
            label.to_owned()
        } else {
            format!("{label} {}", format.unit)
        };
        let m = metrics(look);
        let l = self.text(&head, m.label, false, false);
        self.draw(&l, x + (w - l.width()) / 2.0, y, look.label);
        let top = y + l.height() + 4.0;
        let th = h - (top - y);
        let area = [x, top, w, th];
        let (bed, corner) = look
            .material
            .map_or(([0, 0, 0, 60], 0.0), |m| (m.surface_container_highest, 8.0));
        self.fill(
            &RoundedRect::new(x as f64, top as f64, (x + w) as f64, (top + th) as f64, corner),
            bed,
        );
        let cy = top + th / 2.0;
        let v = shown(self.values, key, value);
        if let (Some(v), true) = (v, step > 0.0 && span > 0.0) {
            self.clip(area);
            let per_px = span / th as f64;
            let first = ((v - span / 2.0) / step).floor() as i64 - 1;
            let last = ((v + span / 2.0) / step).ceil() as i64 + 1;
            for k in first..=last {
                let tv = k as f64 * step;
                let ty = cy - ((tv - v) / per_px) as f32;
                let tick = Line::new(((x + w - 10.0) as f64, ty as f64), ((x + w) as f64, ty as f64));
                self.stroke(&tick, 1.0, alpha(look.label, 0.7));
                for m in 1..5 {
                    let my = ty - (step * m as f64 / 5.0 / per_px) as f32;
                    let minor = Line::new(((x + w - 5.0) as f64, my as f64), ((x + w) as f64, my as f64));
                    self.stroke(&minor, 1.0, alpha(look.label, 0.35));
                }
                let bare = Format {
                    digits: Some(0),
                    ..Default::default()
                };
                let t = self.text(&format_number(tv, tv, &bare), m.label, false, look.mono);
                // Labels under the value box would show through its edges.
                if (ty - cy).abs() > t.height() {
                    self.draw(
                        &t,
                        x + w - 14.0 - t.width(),
                        ty - t.height() / 2.0,
                        alpha(look.text, 0.75),
                    );
                }
            }
            self.scene.pop_layer();
        }
        // The pointer: a box with the current value.
        let s = v.map_or(MISSING.to_owned(), |x| {
            let bare = Format {
                unit: String::new(),
                ..format.clone()
            };
            format_number(x, value.unwrap_or(x), &bare)
        });
        let t = self.text(&s, m.body, true, look.mono);
        let bh = t.height() + 6.0;
        let pointer = RoundedRect::new(
            x as f64,
            (cy - bh / 2.0) as f64,
            (x + w - 12.0) as f64,
            (cy + bh / 2.0) as f64,
            3.0,
        );
        let ink = if let Some(m) = look.material {
            self.fill(&pointer, look.accent);
            m.on_primary
        } else {
            self.fill(&pointer, [10, 12, 15, 235]);
            self.stroke(&pointer, 1.0, look.accent);
            look.text
        };
        self.draw(&t, x + (w - 12.0 - t.width()) / 2.0, cy - t.height() / 2.0, ink);
        let mut tri = BezPath::new();
        tri.move_to(((x + w - 12.0) as f64, (cy - 5.0) as f64));
        tri.line_to(((x + w - 6.0) as f64, cy as f64));
        tri.line_to(((x + w - 12.0) as f64, (cy + 5.0) as f64));
        tri.close_path();
        self.fill(&tri, look.accent);
    }

    /// A round dial with printed numbers, a needle and a display of the exact value in `c`.
    #[allow(clippy::too_many_arguments)]
    fn dial(
        &mut self,
        r: [f32; 4],
        key: &str,
        label: &str,
        value: Option<f64>,
        (min, max): (f64, f64),
        format: &Format,
        c: [u8; 4],
    ) {
        let [x, y, w, h] = r;
        let look = self.look;
        let center = Point::new((x + w / 2.0) as f64, (y + w / 2.0) as f64);
        let face = device::dial(self.scene, self.base, center, w as f64 / 2.0);
        let shown = shown(self.values, key, value);
        // Small dials have no numbers and no display.
        let large = w >= 96.0;
        let ticks = if large { 40 } else { 20 };
        let ink = device::FACE_INK;
        for k in 0..=ticks {
            let f = k as f64 / ticks as f64;
            let dir = vello::kurbo::Vec2::from_angle(device::dial_angle(f));
            let major = k % (ticks / 4) == 0;
            let outer = face - 4.0;
            let inner = outer - face * if major { 0.15 } else { 0.07 };
            let tick = Line::new(center + dir * inner, center + dir * outer);
            self.scene.stroke(
                &Stroke::new(if major { 1.8 } else { 0.9 }).with_caps(Cap::Butt),
                self.base,
                color(ink),
                None,
                &tick,
            );
            if major && large {
                let v = min + (max - min) * f;
                let whole = ((max - min) / 4.0).fract() == 0.0 && min.fract() == 0.0;
                let bare = Format {
                    digits: Some(if whole { 0 } else { 1 }),
                    ..Default::default()
                };
                let px = (face as f32 * 0.17).clamp(9.0, 14.0);
                let t = self.text(&format_number(v, v, &bare), px, true, false);
                let p = center + dir * face * 0.63;
                self.draw(&t, p.x as f32 - t.width() / 2.0, p.y as f32 - t.height() / 2.0, ink);
            }
        }
        let m = metrics(look);
        if large {
            let u = self.text(&format.unit, m.label, false, false);
            let uy = center.y as f32 - face as f32 * 0.38;
            self.draw(&u, center.x as f32 - u.width() / 2.0, uy - u.height() / 2.0, ink);
        }
        let f = shown.map(|v| share(v, min, max));
        device::needle(self.scene, self.base, center, face, f.map(device::dial_angle));
        if large {
            let bare = Format {
                unit: String::new(),
                ..format.clone()
            };
            let s = shown.map_or(MISSING.to_owned(), |v| format_number(v, value.unwrap_or(v), &bare));
            let dh = face as f32 * 0.2;
            if let Some(dw) = device::digits_width(&s, dh) {
                let (bw, bh) = (dw + 2.0 * DISPLAY_PAD, dh + 7.0);
                let at = [center.x as f32 - bw / 2.0, center.y as f32 + face as f32 * 0.42, bw, bh];
                self.show_digits(&s, at, dh, c);
            }
        }
        let l = self.text(label, m.label, false, false);
        self.draw(&l, x + (w - l.width()) / 2.0, y + h - l.height(), look.label);
    }

    #[allow(clippy::too_many_arguments)]
    fn chart(
        &mut self,
        r: [f32; 4],
        label: &str,
        unit: &str,
        series: &[crate::Series],
        window: f32,
        min: Option<f32>,
        max: Option<f32>,
        fill: bool,
    ) {
        let [x, y, w, h] = r;
        let look = self.look;
        let m = metrics(look);
        let l = self.text(label, m.label, false, false);
        self.draw(&l, x, y, look.label);
        // Latest value of each series on the right, in its color.
        let mut rx = x + w;
        for s in series.iter().rev() {
            let c = self.ink(s.color, look.accent);
            let v = s.last.map_or(MISSING.to_owned(), |v| {
                let f = Format {
                    unit: unit.to_owned(),
                    ..Default::default()
                };
                format_number(v as f64, v as f64, &f)
            });
            let t = self.text(&v, m.label, true, look.mono);
            let pad = as_device(look).map_or(0.0, |_| 4.0);
            rx -= t.width() + pad;
            self.draw_lit(&t, rx, y, c);
            rx -= 10.0 + pad;
        }
        let mut top = y + l.height().max(m.label) + 6.0;
        let mut ph = h - (top - y);
        let (mut x, mut w) = (x, w);
        let screen = as_device(look).map(|_| [x, top, w, ph]);
        if let Some(r) = screen {
            device::recess(self.scene, self.base, r, 5.0, device::SCREEN);
            (x, w) = (x + SCREEN_PAD, w - 2.0 * SCREEN_PAD);
            (top, ph) = (top + SCREEN_PAD, ph - 2.0 * SCREEN_PAD);
        }
        let (lo, hi) = {
            let mut lo = f32::INFINITY;
            let mut hi = f32::NEG_INFINITY;
            for s in series {
                for &(_, v) in &s.points {
                    lo = lo.min(v);
                    hi = hi.max(v);
                }
            }
            if !lo.is_finite() {
                (lo, hi) = (0.0, 1.0);
            }
            let pad = ((hi - lo) * 0.08).max(1e-3);
            (min.unwrap_or(lo - pad), max.unwrap_or(hi + pad))
        };
        for k in 0..=3 {
            let gy = (top + ph * k as f32 / 3.0) as f64;
            let line = Line::new((x as f64, gy), ((x + w) as f64, gy));
            self.scene.stroke(
                &Stroke::new(1.0),
                self.base,
                color(match look.material {
                    _ if screen.is_some() => alpha(look.accent, if k == 3 { 0.3 } else { 0.14 }),
                    Some(m) => alpha(m.outline_variant, if k == 3 { 1.0 } else { 0.5 }),
                    None => alpha(look.label, if k == 3 { 0.35 } else { 0.1 }),
                }),
                None,
                &line,
            );
        }
        // A screen has a full grid, and Material charts have horizontal lines only.
        for k in (0..=4).filter(|_| screen.is_some()) {
            let gx = (x + w * k as f32 / 4.0) as f64;
            let line = Line::new((gx, top as f64), (gx, (top + ph) as f64));
            self.stroke(&line, 1.0, alpha(look.accent, 0.14));
        }
        for k in (0..=4).filter(|_| look.material.is_none() && screen.is_none()) {
            let tx = (x + w * k as f32 / 4.0) as f64;
            let tick = Line::new((tx, (top + ph - 3.5) as f64), (tx, (top + ph) as f64));
            self.scene.stroke(
                &Stroke::new(1.0),
                self.base,
                color(alpha(look.label, 0.65)),
                None,
                &tick,
            );
        }
        // The axis grows with the data until it spans `window`, so a chart fills from its first sample.
        let oldest = series
            .iter()
            .filter_map(|s| s.points.first())
            .map(|p| p.0)
            .fold(0.0f32, f32::max);
        let span = oldest.min(window).max(1e-3);
        let to_px = |t: f32, v: f32| -> Point {
            Point::new(
                (x + w * (1.0 - t / span)) as f64,
                (top + ph * (1.0 - ((v - lo) / (hi - lo).max(1e-6)).clamp(0.0, 1.0))) as f64,
            )
        };
        self.clip([x, top, w, ph]);
        for (si, s) in series.iter().enumerate() {
            if s.points.len() < 2 {
                continue;
            }
            // One point per pixel column at most: the last sample in it.
            let mut pts: Vec<Point> = Vec::with_capacity(s.points.len().min(w as usize + 2));
            for &(t, v) in &s.points {
                let p = to_px(t, v);
                match pts.last_mut() {
                    Some(q) if q.x.floor() == p.x.floor() => *q = p,
                    _ => pts.push(p),
                }
            }
            let mut path = BezPath::new();
            path.move_to(pts[0]);
            for p in &pts[1..] {
                path.line_to(*p);
            }
            let c = self.ink(s.color, look.accent);
            // Over the ramp a line takes the color of its height.
            let ramp = self.ramp().filter(|_| s.color.is_none());
            let rise = |k: f32, foot: f32| {
                let cs = ramp.map_or(vec![c, c], <[_]>::to_vec);
                let last = (cs.len() - 1).max(1) as f32;
                let cs: Vec<[u8; 4]> = cs
                    .iter()
                    .enumerate()
                    .map(|(i, c)| alpha(*c, foot + (k - foot) * i as f32 / last))
                    .collect();
                Gradient::new_linear((0.0, (top + ph) as f64), (0.0, top as f64)).with_stops(stops(&cs).as_slice())
            };
            if fill && si == 0 {
                let mut area = path.clone();
                area.line_to((pts[pts.len() - 1].x, (top + ph) as f64));
                area.line_to((pts[0].x, (top + ph) as f64));
                area.close_path();
                if let Some(d) = self.fill_dither() {
                    // Dense at the line and empty at the axis, column by column.
                    let floor = top + ph;
                    let line = |cx: f32| height_at(&pts, cx);
                    self.fill_cells(&area, [x, top, w, ph], d, c, |cx, cy| {
                        AREA * (floor - cy) / (floor - line(cx)).max(d.cell)
                    });
                } else if ramp.is_some() {
                    self.scene.fill(Fill::NonZero, self.base, &rise(0.5, 0.04), None, &area);
                } else {
                    let g = Gradient::new_linear((0.0, top as f64), (0.0, (top + ph) as f64))
                        .with_stops([(0.0, color(alpha(c, 0.35))), (1.0, color(alpha(c, 0.0)))].as_slice());
                    self.scene.fill(Fill::NonZero, self.base, &g, None, &area);
                }
            }
            let end = pts[pts.len() - 1];
            if ramp.is_some() {
                let g = rise(1.0, 1.0);
                self.scene.stroke(&Stroke::new(2.0), self.base, &g, None, &path);
                self.scene
                    .fill(Fill::NonZero, self.base, &g, None, &Circle::new(end, 3.0));
            } else {
                // The beam of a screen lights what is around it.
                if screen.is_some() {
                    self.stroke(&path, 5.0, alpha(c, 0.2));
                }
                let width = if look.material.is_some() { 2.0 } else { 1.5 };
                self.scene.stroke(&Stroke::new(width), self.base, color(c), None, &path);
                self.fill(&Circle::new(end, 2.5), c);
            }
        }
        self.scene.pop_layer();
        if let Some(r) = screen {
            device::glare(self.scene, self.base, r, 5.0);
        }
    }

    fn timeline(
        &mut self,
        r: [f32; 4],
        now: Option<f64>,
        events: &[(f64, String)],
        window: Option<(f64, f64)>,
        curve: f32,
    ) {
        let [x, y, w, h] = r;
        let look = self.look;
        let (t0, t1) = match (window, now) {
            (Some((b, a)), Some(n)) => (n + b, n + a),
            _ => {
                let lo = events.iter().map(|e| e.0).chain(now).fold(f64::INFINITY, f64::min);
                let hi = events.iter().map(|e| e.0).chain(now).fold(f64::NEG_INFINITY, f64::max);
                if !lo.is_finite() {
                    (0.0, 1.0)
                } else {
                    let pad = ((hi - lo) * 0.06).max(1.0);
                    (lo - pad, hi + pad)
                }
            }
        };
        let to_u = |t: f64| ((t - t0) / (t1 - t0).max(1e-9)) as f32;
        if curve.abs() <= 1e-3 {
            let ly = y + 14.0;
            let to_x = |t: f64| x + w * to_u(t);
            let nx = now.map(|n| to_x(n).clamp(x, x + w));
            self.clip(r);
            let base = Line::new((x as f64, ly as f64), ((x + w) as f64, ly as f64));
            self.stroke(&base, 1.0, alpha(look.label, 0.4));
            if let Some(nx) = nx {
                let past = Line::new((x as f64, ly as f64), (nx as f64, ly as f64));
                self.stroke(&past, 2.0, look.accent);
            }
            let mut right_edge = f32::NEG_INFINITY;
            for (t, name) in events {
                let ex = to_x(*t);
                if ex < x - 40.0 || ex > x + w + 40.0 {
                    continue;
                }
                let passed = now.is_some_and(|n| n >= *t);
                let dot = Circle::new((ex as f64, ly as f64), 4.0);
                if passed {
                    self.fill(&dot, look.accent);
                } else {
                    self.fill(&dot, self.hollow());
                    self.stroke(&dot, 1.5, alpha(look.text, 0.8));
                }
                let lbl = self.text(name, metrics(look).label, passed, false);
                let lx = (ex - lbl.width() / 2.0).clamp(x, x + w - lbl.width());
                if lx > right_edge + 6.0 {
                    self.draw(&lbl, lx, ly + 9.0, if passed { look.text } else { look.label });
                    right_edge = lx + lbl.width();
                }
            }
            if let Some(nx) = nx {
                let mut tri = BezPath::new();
                tri.move_to(((nx - 5.0) as f64, (ly - 11.0) as f64));
                tri.line_to(((nx + 5.0) as f64, (ly - 11.0) as f64));
                tri.line_to((nx as f64, (ly - 4.0) as f64));
                tri.close_path();
                self.fill(&tri, look.text);
            }
            self.scene.pop_layer();
            let _ = h;
            return;
        }

        // Parabolic trajectory timeline: quadratic Bezier P0=(x, yb), P1=(x+w/2, yb-2*curve), P2=(x+w, yb).
        let yb = y + 16.0 + curve.max(0.0);
        let p0 = Point::new(x as f64, yb as f64);
        let p1 = Point::new((x + w * 0.5) as f64, (yb - 2.0 * curve) as f64);
        let p2 = Point::new((x + w) as f64, yb as f64);
        let eval = |u: f32| -> (f32, f32) {
            let ex = x + w * u;
            let ey = yb - curve * 4.0 * u * (1.0 - u);
            (ex, ey)
        };
        let nu = now.map(|n| to_u(n).clamp(0.0, 1.0));
        self.clip([x - 4.0, y, w + 8.0, h]);

        let mut track = BezPath::new();
        track.move_to(p0);
        track.quad_to(p1, p2);
        self.stroke(&track, 1.25, alpha(look.label, 0.42));

        if let Some(u) = nu
            && u > 1e-4
        {
            // De Casteljau split of the quadratic parabola at `u`.
            let u64 = u as f64;
            let q1 = p0.lerp(p1, u64);
            let (nx, ny) = eval(u);
            let mut past = BezPath::new();
            past.move_to(p0);
            past.quad_to(q1, Point::new(nx as f64, ny as f64));
            self.stroke(&past, 5.0, alpha(look.accent, 0.22));
            self.stroke(&past, 2.2, look.accent);
        }

        let mut right_edge = f32::NEG_INFINITY;
        for (t, name) in events {
            let u = to_u(*t);
            if !(-0.08..=1.08).contains(&u) {
                continue;
            }
            let (ex, ey) = eval(u);
            let passed = now.is_some_and(|n| n >= *t);
            let dot = Circle::new((ex as f64, ey as f64), 4.0);
            if passed {
                self.fill(&Circle::new((ex as f64, ey as f64), 6.0), alpha(look.accent, 0.24));
                self.fill(&dot, look.accent);
            } else {
                self.fill(&dot, self.hollow());
                self.stroke(&dot, 1.5, alpha(look.text, 0.85));
            }
            let lbl = self.text(name, metrics(look).label, passed, false);
            let lx = (ex - lbl.width() / 2.0).clamp(x, x + w - lbl.width());
            if lx > right_edge + 6.0 {
                let ly = (ey + 9.0).min(y + h - lbl.height());
                self.draw(&lbl, lx, ly, if passed { look.text } else { look.label });
                right_edge = lx + lbl.width();
            }
        }

        if let Some(u) = nu {
            let (nx, ny) = eval(u);
            // Tangent vector along the parabola at `u`: (w, -4*curve*(1 - 2u)).
            let tx = w;
            let ty = -4.0 * curve * (1.0 - 2.0 * u);
            let tlen = tx.hypot(ty).max(1e-4);
            let (ux, uy) = (tx / tlen, ty / tlen);
            // Upward normal in screen space (y down): (uy, -ux).
            let (ox, oy) = (uy, -ux);
            let tip = (nx + ox * 4.5 + ux * 4.5, ny + oy * 4.5 + uy * 4.5);
            let back1 = (nx + ox * 10.5 - ux * 4.5, ny + oy * 10.5 - uy * 4.5);
            let back2 = (nx + ox * 1.5 - ux * 4.5, ny + oy * 1.5 - uy * 4.5);
            let mut chevron = BezPath::new();
            chevron.move_to((tip.0 as f64, tip.1 as f64));
            chevron.line_to((back1.0 as f64, back1.1 as f64));
            chevron.line_to((back2.0 as f64, back2.1 as f64));
            chevron.close_path();
            self.fill(&chevron, look.text);
        }
        self.scene.pop_layer();
    }
}
