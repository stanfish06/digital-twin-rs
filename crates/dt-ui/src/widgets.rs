//! Layout (taffy) and painting (vello) of a panel's node tree.

use crate::{Align, Background, Boxed, Fonts, Format, Justify, Kind, Look, Node, Size, Text, Value, color, draw_text};
use std::collections::HashMap;
use taffy::prelude::*;
use vello::kurbo::{Affine, Arc, BezPath, Cap, Circle, Line, Point, Rect, RoundedRect, Stroke};
use vello::peniko::{Fill, Gradient};

const ROW_H: f32 = 22.0;
const LABEL_PX: f32 = 11.0;

pub(crate) struct Out {
    /// Logical size of the panel box.
    pub size: (f32, f32),
    /// Button paths and rects as x0, y0, x1, y1.
    pub buttons: Vec<(Vec<usize>, [f32; 4])>,
}

fn text_px(s: Size) -> f32 {
    match s {
        Size::Small => 11.0,
        Size::Medium => 13.0,
        Size::Large => 18.0,
        Size::Huge => 30.0,
    }
}

fn value_px(s: Size) -> f32 {
    match s {
        Size::Small => 16.0,
        Size::Medium => 22.0,
        Size::Large => 30.0,
        Size::Huge => 44.0,
    }
}

fn alpha(c: [u8; 4], a: f32) -> [u8; 4] {
    [c[0], c[1], c[2], (c[3] as f32 * a).round() as u8]
}

/// \`v\` written with \`f\`; \`target\` picks the default digits so an animated value keeps them.
pub(crate) fn format_number(v: f64, target: f64, f: &Format) -> String {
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

/// A node's displayed number: the spring's value at \`key\`, else the target.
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
    s.align_items = match b.align.unwrap_or(Align::Stretch) {
        Align::Start => AlignItems::START,
        Align::Center => AlignItems::CENTER,
        Align::End => AlignItems::END,
        Align::Stretch => AlignItems::STRETCH,
    };
    s.justify_content = match b.justify.unwrap_or(Justify::Start) {
        Justify::Start => JustifyContent::START,
        Justify::Center => JustifyContent::CENTER,
        Justify::End => JustifyContent::END,
        Justify::Between => JustifyContent::SPACE_BETWEEN,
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

    /// Intrinsic size of a widget, and whether it stretches across its parent.
    fn measure(&mut self, n: &Node, key: &str, title: bool) -> (f32, f32, bool) {
        let mono = self.look.mono;
        match &n.kind {
            Kind::Text { text, size, .. } => {
                let (px, bold) = if title {
                    (14.0, true)
                } else {
                    (text_px(*size), matches!(size, Size::Large | Size::Huge))
                };
                let t = self.text(text, px, bold, false);
                (t.width(), t.height(), false)
            }
            Kind::Field { label, value, .. } => {
                let l = self.text(label, 13.0, false, false).width();
                let v = self
                    .text(&value_text(self.values, key, value), 13.0, false, mono)
                    .width();
                (l + 24.0 + v, ROW_H, true)
            }
            Kind::Readout { label, value, size, .. } => {
                let l = self.text(label, LABEL_PX, false, false);
                let (s, unit) = split_unit(value, self.values, key);
                let v = self.text(&s, value_px(*size), true, mono);
                let u = self.text(&unit, 13.0, false, false).width();
                let lh = if label.is_empty() { 0.0 } else { l.height() + 2.0 };
                (
                    l.width().max(v.width() + if unit.is_empty() { 0.0 } else { u + 4.0 }),
                    lh + v.height(),
                    false,
                )
            }
            Kind::Gauge { .. } => {
                let w = n.boxed.width.unwrap_or(128.0);
                (w, w * 0.75 + 18.0, false)
            }
            Kind::Tape { .. } => (72.0, 184.0, false),
            Kind::Bar { .. } => (150.0, 26.0, true),
            Kind::Chart { .. } => (160.0, 112.0, true),
            Kind::Timeline { .. } => (240.0, 48.0, true),
            Kind::Status { label, state, .. } => {
                let l = self.text(label, 13.0, false, false).width();
                let s = self.text(state, 13.0, true, false).width();
                (14.0 + l + 24.0 + s, ROW_H, true)
            }
            Kind::Button { label, .. } => (self.text(label, 13.0, true, false).width() + 24.0, 28.0, true),
            Kind::Divider => (0.0, 1.0, true),
            Kind::Row { .. } | Kind::Column { .. } | Kind::Grid { .. } => unreachable!("containers are not measured"),
        }
    }

    fn build(&mut self, n: &'a Node, key: String, title: bool) -> NodeId {
        let child_key = |i: usize| {
            if key.is_empty() {
                i.to_string()
            } else {
                format!("{key}.{i}")
            }
        };
        let (children, dir, columns) = match &n.kind {
            Kind::Row { children } => (children, Some(FlexDirection::Row), 0),
            Kind::Column { children } => (children, Some(FlexDirection::Column), 0),
            Kind::Grid { columns, children } => (children, None, *columns),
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
                let id = self.tree.new_leaf(s).expect("taffy leaf");
                self.leaves.push(Leaf {
                    node: n,
                    key,
                    id,
                    title,
                });
                return id;
            }
        };
        let ids: Vec<NodeId> = children
            .iter()
            .enumerate()
            .map(|(i, c)| self.build(c, child_key(i), false))
            .collect();
        let s = container_style(&n.boxed, dir, columns, self.look);
        self.tree.new_with_children(s, &ids).expect("taffy node")
    }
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

/// Lays out \`body\` (the first \`titles\` nodes are the title) as a padded column and paints it
/// into \`scene\` under \`base\`.
pub(crate) fn paint(
    fonts: &mut Fonts,
    scene: &mut vello::Scene,
    base: Affine,
    look: &Look,
    body: &[Node],
    titles: usize,
    values: &HashMap<String, f64>,
) -> Out {
    let mut b = Builder {
        fonts,
        look,
        values,
        tree: TaffyTree::new(),
        leaves: Vec::new(),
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
            b.build(n, key, i < titles)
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
    absolute(&b.tree, root, (0.0, 0.0), &mut at);
    let size = b.tree.layout(root).expect("root layout").size;
    let (w, h) = (size.width, size.height);

    // Background and border; glass draws both in the renderer.
    let shape = RoundedRect::new(0.0, 0.0, w as f64, h as f64, look.radius as f64);
    let background = if look.glass.is_some() {
        &Background::None
    } else {
        &look.background
    };
    match background {
        Background::None => {}
        Background::Solid(c) => scene.fill(Fill::NonZero, base, color(*c), None, &shape),
        Background::Gradient(cs) if !cs.is_empty() => {
            let stops: Vec<(f32, vello::peniko::Color)> = cs
                .iter()
                .enumerate()
                .map(|(i, c)| (i as f32 / (cs.len() - 1).max(1) as f32, color(*c)))
                .collect();
            let g = Gradient::new_linear((0.0, 0.0), (0.0, h as f64)).with_stops(stops.as_slice());
            scene.fill(Fill::NonZero, base, &g, None, &shape);
        }
        Background::Gradient(_) => {}
    }
    if let Some(c) = look.border.filter(|_| look.glass.is_none()) {
        let inset = RoundedRect::new(0.5, 0.5, w as f64 - 0.5, h as f64 - 0.5, look.radius as f64);
        scene.stroke(&Stroke::new(1.0), base, color(c), None, &inset);
    }

    let mut p = Painter {
        fonts: b.fonts,
        scene,
        base,
        look,
        values,
        buttons: Vec::new(),
    };
    for leaf in &b.leaves {
        let (x, y) = at[&leaf.id];
        let s = b.tree.layout(leaf.id).expect("leaf layout").size;
        p.leaf(leaf, [x, y, s.width, s.height]);
    }
    Out {
        size: (w, h),
        buttons: p.buttons,
    }
}

fn absolute(tree: &TaffyTree<()>, id: NodeId, origin: (f32, f32), out: &mut HashMap<NodeId, (f32, f32)>) {
    let l = tree.layout(id).expect("layout");
    let pos = (origin.0 + l.location.x, origin.1 + l.location.y);
    out.insert(id, pos);
    for c in tree.children(id).expect("children") {
        absolute(tree, c, pos, out);
    }
}

struct Painter<'a, 'f> {
    fonts: &'f mut Fonts,
    scene: &'f mut vello::Scene,
    base: Affine,
    look: &'a Look,
    values: &'a HashMap<String, f64>,
    buttons: Vec<(Vec<usize>, [f32; 4])>,
}

impl Painter<'_, '_> {
    fn text(&mut self, s: &str, px: f32, bold: bool, mono: bool) -> Text {
        self.fonts.text(s, px, bold, mono)
    }

    fn draw(&mut self, t: &Text, x: f32, y: f32, c: [u8; 4]) {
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

    fn clip(&mut self, r: [f32; 4]) {
        let rect = Rect::new(r[0] as f64, r[1] as f64, (r[0] + r[2]) as f64, (r[1] + r[3]) as f64);
        self.scene.push_clip_layer(Fill::NonZero, self.base, &rect);
    }

    fn leaf(&mut self, leaf: &Leaf, r: [f32; 4]) {
        let [x, y, w, h] = r;
        let look = self.look;
        let mono = look.mono;
        let key = leaf.key.as_str();
        match &leaf.node.kind {
            Kind::Text { text, size, color: c } => {
                let (px, bold) = if leaf.title {
                    (14.0, true)
                } else {
                    (text_px(*size), matches!(size, Size::Large | Size::Huge))
                };
                let t = self.text(text, px, bold, false);
                let c = c.unwrap_or(if *size == Size::Small { look.label } else { look.text });
                self.draw(&t, x, y + (h - t.height()) / 2.0, c);
            }
            Kind::Field { label, value, color: c } => {
                let l = self.text(label, 13.0, false, false);
                let v = self.text(&value_text(self.values, key, value), 13.0, false, mono);
                let ty = y + (h - l.height()) / 2.0;
                self.draw(&l, x, ty, look.label);
                self.draw(
                    &v,
                    x + w - v.width(),
                    y + (h - v.height()) / 2.0,
                    c.unwrap_or(look.text),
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
                    let l = self.text(label, LABEL_PX, false, false);
                    self.draw(&l, x, y, look.label);
                    ty += l.height() + 2.0;
                }
                let (s, unit) = split_unit(value, self.values, key);
                let v = self.text(&s, value_px(*size), true, mono);
                self.draw(&v, x, ty, c.unwrap_or(look.text));
                if !unit.is_empty() {
                    let u = self.text(&unit, 13.0, false, false);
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
            } => self.gauge(r, key, label, *value, *min, *max, format, c.unwrap_or(look.accent)),
            Kind::Tape {
                label,
                value,
                span,
                step,
                format,
            } => self.tape(r, key, label, *value, *span, *step, format),
            Kind::Bar {
                label,
                value,
                min,
                max,
                format,
                color: c,
            } => {
                let l = self.text(label, LABEL_PX, false, false);
                self.draw(&l, x, y, look.label);
                let shown = shown(self.values, key, *value);
                let s = shown.map_or(MISSING.to_owned(), |v| format_number(v, value.unwrap_or(v), format));
                let t = self.text(&s, LABEL_PX, false, mono);
                self.draw(&t, x + w - t.width(), y, look.text);
                let by = (y + h - 6.0) as f64;
                let track = RoundedRect::new(x as f64, by, (x + w) as f64, by + 5.0, 2.5);
                self.fill(&track, alpha(look.label, 0.2));
                if let Some(v) = shown {
                    let f = ((v - min) / (max - min)).clamp(0.0, 1.0) as f32;
                    let fill = RoundedRect::new(x as f64, by, (x + w * f) as f64, by + 5.0, 2.5);
                    self.fill(&fill, c.unwrap_or(look.accent));
                }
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
            Kind::Timeline { now, events, window } => self.timeline(r, *now, events, *window),
            Kind::Status { label, state, color: c } => {
                let c = c.unwrap_or(look.label);
                self.fill(&Circle::new(((x + 4.0) as f64, (y + h / 2.0) as f64), 3.5), c);
                let l = self.text(label, 13.0, false, false);
                self.draw(&l, x + 14.0, y + (h - l.height()) / 2.0, look.text);
                let s = self.text(state, 13.0, true, false);
                self.draw(&s, x + w - s.width(), y + (h - s.height()) / 2.0, c);
            }
            Kind::Button { label, path } => {
                let shape = RoundedRect::new(x as f64, y as f64, (x + w) as f64, (y + h) as f64, 6.0);
                self.fill(&shape, alpha(look.accent, 0.9));
                let t = self.text(label, 13.0, true, false);
                self.draw(
                    &t,
                    x + (w - t.width()) / 2.0,
                    y + (h - t.height()) / 2.0,
                    [255, 255, 255, 255],
                );
                self.buttons.push((path.clone(), [x, y, x + w, y + h]));
            }
            Kind::Divider => {
                let line = Line::new((x as f64, y as f64 + 0.5), ((x + w) as f64, y as f64 + 0.5));
                self.scene
                    .stroke(&Stroke::new(1.0), self.base, color(alpha(look.label, 0.3)), None, &line);
            }
            Kind::Row { .. } | Kind::Column { .. } | Kind::Grid { .. } => {}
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
        c: [u8; 4],
    ) {
        let [x, y, w, h] = r;
        let look = self.look;
        let rr = (w / 2.0 - 6.0) as f64;
        let center = Point::new((x + w / 2.0) as f64, (y + 6.0) as f64 + rr);
        // 240 degrees from lower left, clockwise over the top (y points down).
        let (start, sweep) = (150f64.to_radians(), 240f64.to_radians());
        let track = Arc::new(center, (rr, rr), start, sweep, 0.0);
        self.stroke(&track, 3.0, alpha(look.label, 0.25));
        for k in 0..=8 {
            let a = start + sweep * k as f64 / 8.0;
            let (s, co) = a.sin_cos();
            let (r0, r1) = (rr + 5.0, rr + if k % 4 == 0 { 9.0 } else { 7.0 });
            let tick = Line::new(
                (center.x + co * r0, center.y + s * r0),
                (center.x + co * r1, center.y + s * r1),
            );
            self.stroke(&tick, 1.0, alpha(look.label, 0.6));
        }
        let shown = shown(self.values, key, value);
        if let Some(v) = shown {
            let f = ((v - min) / (max - min)).clamp(0.0, 1.0);
            if f > 0.0 {
                let arc = Arc::new(center, (rr, rr), start, sweep * f, 0.0);
                let g = Gradient::new_linear((x as f64, 0.0), ((x + w) as f64, 0.0))
                    .with_stops([(0.0, color(alpha(c, 0.45))), (1.0, color(c))].as_slice());
                self.scene
                    .stroke(&Stroke::new(5.0).with_caps(Cap::Round), self.base, &g, None, &arc);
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
        let px = (w * 0.17).clamp(14.0, 30.0);
        let t = self.text(&s, px, true, look.mono);
        self.draw(
            &t,
            x + (w - t.width()) / 2.0,
            center.y as f32 - t.height() / 2.0 - 2.0,
            look.text,
        );
        if !unit.is_empty() {
            let u = self.text(&unit, LABEL_PX, false, false);
            self.draw(
                &u,
                x + (w - u.width()) / 2.0,
                center.y as f32 + t.height() / 2.0 - 2.0,
                look.label,
            );
        }
        let l = self.text(label, LABEL_PX, false, false);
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
        let l = self.text(&head, LABEL_PX, false, false);
        self.draw(&l, x + (w - l.width()) / 2.0, y, look.label);
        let top = y + l.height() + 4.0;
        let th = h - (top - y);
        let area = [x, top, w, th];
        self.fill(
            &Rect::new(x as f64, top as f64, (x + w) as f64, (top + th) as f64),
            [0, 0, 0, 60],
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
                    unit: String::new(),
                    digits: Some(0),
                    clock: false,
                };
                let t = self.text(&format_number(tv, tv, &bare), LABEL_PX, false, look.mono);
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
        let t = self.text(&s, 13.0, true, look.mono);
        let bh = t.height() + 6.0;
        let pointer = RoundedRect::new(
            x as f64,
            (cy - bh / 2.0) as f64,
            (x + w - 12.0) as f64,
            (cy + bh / 2.0) as f64,
            3.0,
        );
        self.fill(&pointer, [10, 12, 15, 235]);
        self.stroke(&pointer, 1.0, look.accent);
        self.draw(&t, x + (w - 12.0 - t.width()) / 2.0, cy - t.height() / 2.0, look.text);
        let mut tri = BezPath::new();
        tri.move_to(((x + w - 12.0) as f64, (cy - 5.0) as f64));
        tri.line_to(((x + w - 6.0) as f64, cy as f64));
        tri.line_to(((x + w - 12.0) as f64, (cy + 5.0) as f64));
        tri.close_path();
        self.fill(&tri, look.accent);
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
        let l = self.text(label, LABEL_PX, false, false);
        self.draw(&l, x, y, look.label);
        // Latest value of each series on the right, in its color.
        let mut rx = x + w;
        for s in series.iter().rev() {
            let c = s.color.unwrap_or(look.accent);
            let v = s.last.map_or(MISSING.to_owned(), |v| {
                let f = Format {
                    unit: unit.to_owned(),
                    digits: None,
                    clock: false,
                };
                format_number(v as f64, v as f64, &f)
            });
            let t = self.text(&v, LABEL_PX, true, look.mono);
            rx -= t.width();
            self.draw(&t, rx, y, c);
            rx -= 10.0;
        }
        let top = y + l.height().max(LABEL_PX) + 6.0;
        let ph = h - (top - y);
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
                color(alpha(look.label, if k == 3 { 0.35 } else { 0.1 })),
                None,
                &line,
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
            let c = s.color.unwrap_or(look.accent);
            if fill && si == 0 {
                let mut area = path.clone();
                area.line_to((pts[pts.len() - 1].x, (top + ph) as f64));
                area.line_to((pts[0].x, (top + ph) as f64));
                area.close_path();
                let g = Gradient::new_linear((0.0, top as f64), (0.0, (top + ph) as f64))
                    .with_stops([(0.0, color(alpha(c, 0.35))), (1.0, color(alpha(c, 0.0)))].as_slice());
                self.scene.fill(Fill::NonZero, self.base, &g, None, &area);
            }
            self.scene.stroke(&Stroke::new(1.5), self.base, color(c), None, &path);
            let end = pts[pts.len() - 1];
            self.fill(&Circle::new(end, 2.5), c);
        }
        self.scene.pop_layer();
    }

    fn timeline(&mut self, r: [f32; 4], now: Option<f64>, events: &[(f64, String)], window: Option<(f64, f64)>) {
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
        let ly = y + 14.0;
        let to_x = |t: f64| x + w * ((t - t0) / (t1 - t0).max(1e-9)) as f32;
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
                self.fill(&dot, [10, 12, 15, 255]);
                self.stroke(&dot, 1.5, alpha(look.text, 0.8));
            }
            let lbl = self.text(name, LABEL_PX, passed, false);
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
    }
}
