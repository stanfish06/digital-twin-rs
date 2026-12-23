//! Turns the document's panel nodes into \`dt_ui\` nodes and its scene specs into renderer paths,
//! reading the signal store, the history and the bindings.

use dt_data::{
    Align, ArchEdge, Bindings, BoxSpec, ButtonVariant, Catalog, Coord, DitherSpec, Dock, Finish, GlassKind, History,
    Justify, LineSpec, Mode, Node, NumberFormat, Paint, PanelStyle, Preset, Resolver, SceneSpec, Selector, SeriesSpec,
    ShapeSpec, Store, Subject, SurfaceSpec, TextSize, VectorSpec, expand, format_value, map_color, parse_color,
};
use dt_ui::{
    Background, Boxed, Dither, Format, Kind, Look, MapFace, Material, Shape, Surface, Tones, Value, VectorLayer,
};
use glam::Vec3;

/// What resolution reads, borrowed from the twin's world.
pub struct Ctx<'a> {
    pub catalog: &'a mut Catalog,
    pub store: &'a Store,
    pub history: &'a mut History,
    pub resolver: &'a mut Resolver,
    pub bindings: Option<&'a Bindings>,
    /// What lies over the maps, and the panel whose nodes are turned.
    pub maps: &'a crate::map::Faces,
    pub panel: &'a str,
}

fn rgba(s: &Option<String>) -> Option<[u8; 4]> {
    s.as_deref().and_then(parse_color)
}

/// Seed of a Material theme without a valid one.
const DEFAULT_SEED: [u8; 4] = [0x4D, 0xBE, 0xEE, 255];

/// The option of a choice with value `v`; a press writes an option's own value.
fn selected(options: &[(f64, String)], v: f64) -> Option<usize> {
    options.iter().position(|(k, _)| (v - k).abs() < 1e-6)
}

/// A panel style (already layered over the theme) as a `dt_ui::Look`.
pub fn look(st: &PanelStyle, world: bool) -> Look {
    let mut d = Look::default();
    let material = (st.preset == Some(Preset::Material)).then(|| {
        let dark = st.mode.unwrap_or_default() == Mode::Dark;
        Material::from_seed(rgba(&st.seed).unwrap_or(DEFAULT_SEED), dark)
    });
    // The scheme's colors take the place of the defaults, so explicit colors still win.
    if let Some(m) = material {
        d.background = Background::Solid(m.surface_container);
        d.accent = m.primary;
        d.text = m.on_surface;
        d.label = m.on_surface_variant;
    }
    Look {
        background: match &st.background {
            None => d.background,
            Some(Paint::Solid(s)) if s == "none" => Background::None,
            Some(Paint::Solid(s)) => parse_color(s).map_or(d.background, Background::Solid),
            Some(Paint::Gradient(cs)) => Background::Gradient(cs.iter().filter_map(|c| parse_color(c)).collect()),
        },
        border: rgba(&st.border),
        accent: rgba(&st.accent).unwrap_or(d.accent),
        text: rgba(&st.text).unwrap_or(d.text),
        label: rgba(&st.label).unwrap_or(d.label),
        radius: st.radius.unwrap_or(d.radius),
        padding: st.padding.unwrap_or(d.padding),
        gap: st.gap.unwrap_or(d.gap),
        min_width: if world { d.min_width } else { 0.0 },
        blur: st.blur.unwrap_or(0.0),
        glow: st.glow.unwrap_or(0.0),
        glow_strength: st.glow_strength.unwrap_or(0.5),
        spring: st.spring.unwrap_or(0.0),
        fade: st.fade.unwrap_or(0.0),
        mono: st.mono.unwrap_or(false),
        glass: st.glass.as_ref().map(|g| {
            let g = g.resolved();
            dt_ui::Glass {
                lens: g.kind == GlassKind::Lens,
                tint: with_alpha(parse_color(&g.tint).unwrap_or([40, 40, 40, 255]), g.cover),
                frost: g.frost,
                saturation: g.saturation,
                refraction: g.refraction,
                depth: g.depth,
                curve: g.curve,
                dispersion: g.dispersion,
                line: parse_color(&g.line).unwrap_or([0; 4]),
                line_width: g.line_width,
                outline: parse_color(&g.outline).unwrap_or([0; 4]),
                outline_width: g.outline_width,
                light: g.light,
                shadow: g.shadow,
                shadow_blur: g.shadow_blur,
                shadow_offset: g.shadow_offset,
            }
        }),
        shape: st.shape.as_ref().map_or(Shape::Rect, shape),
        dither: st.dither.as_ref().map(dither),
        material,
        device: st.device.map(|d| dt_ui::Device {
            finish: match d.finish.unwrap_or(Finish::Brushed) {
                Finish::Brushed => dt_ui::Finish::Brushed,
                Finish::Painted => dt_ui::Finish::Painted,
            },
            screws: d.screws.unwrap_or(true),
        }),
        ramp: st.ramp.iter().flatten().filter_map(|c| parse_color(c)).collect(),
    }
}

fn dither(s: &DitherSpec) -> Dither {
    let [dark, light] = match &s.tones {
        Some([a, b]) => [a, b].map(|c| parse_color(c)),
        None => [None, None],
    };
    Dither {
        cell: s.cell.unwrap_or(2.0).max(0.5),
        fills: s.fills.unwrap_or(true),
        background: s.background.unwrap_or(true),
        scene: s.scene.unwrap_or(true).then(|| Tones {
            dark: dark.unwrap_or([0, 0, 0, 255]),
            light: light.unwrap_or([90, 90, 90, 255]),
            levels: s.levels.unwrap_or(3).max(2),
        }),
        reveal: s.reveal.unwrap_or(true),
    }
}

pub fn shape(s: &ShapeSpec) -> Shape {
    match s {
        ShapeSpec::Rect => Shape::Rect,
        ShapeSpec::Pill => Shape::Pill,
        ShapeSpec::Chamfer { cut, corners } => Shape::Chamfer {
            cut: *cut,
            corners: *corners,
        },
        ShapeSpec::Arch { rise, edge, shoulder } => Shape::Arch {
            rise: *rise,
            edge: match edge {
                ArchEdge::Top => dt_ui::ArchEdge::Top,
                ArchEdge::Bottom => dt_ui::ArchEdge::Bottom,
                ArchEdge::Both => dt_ui::ArchEdge::Both,
                ArchEdge::Left => dt_ui::ArchEdge::Left,
                ArchEdge::Right => dt_ui::ArchEdge::Right,
            },
            shoulder: *shoulder,
        },
        ShapeSpec::Polygon { points, radius } => Shape::Polygon {
            points: points.clone(),
            radius: *radius,
        },
        ShapeSpec::Path { d, view_box } => Shape::Path {
            d: d.clone(),
            view_box: *view_box,
        },
    }
}

pub fn surface(s: &SurfaceSpec) -> Surface {
    Surface {
        bend: s.bend,
        curve_y: s.curve_y,
        pitch: s.pitch,
        yaw: s.yaw,
        fov: s.fov,
        segments: s.segments,
        world_size: s.world_size,
        rotation: s.rotation,
    }
}

/// `c` with its alpha replaced by `a` in [0, 1].
fn with_alpha(c: [u8; 4], a: f32) -> [u8; 4] {
    [c[0], c[1], c[2], (a.clamp(0.0, 1.0) * 255.0).round() as u8]
}

pub fn dock(d: Dock) -> dt_ui::Dock {
    match d {
        Dock::TopLeft => dt_ui::Dock::TopLeft,
        Dock::Top => dt_ui::Dock::Top,
        Dock::TopRight => dt_ui::Dock::TopRight,
        Dock::Left => dt_ui::Dock::Left,
        Dock::Center => dt_ui::Dock::Center,
        Dock::Right => dt_ui::Dock::Right,
        Dock::BottomLeft => dt_ui::Dock::BottomLeft,
        Dock::Bottom => dt_ui::Dock::Bottom,
        Dock::BottomRight => dt_ui::Dock::BottomRight,
    }
}

fn boxed(b: &BoxSpec) -> Boxed {
    Boxed {
        gap: b.gap,
        padding: b.padding,
        width: b.width,
        height: b.height,
        grow: b.grow,
        align: b.align.map(|a| match a {
            Align::Start => dt_ui::Align::Start,
            Align::Center => dt_ui::Align::Center,
            Align::End => dt_ui::Align::End,
            Align::Stretch => dt_ui::Align::Stretch,
        }),
        justify: b.justify.map(|j| match j {
            Justify::Start => dt_ui::Justify::Start,
            Justify::Center => dt_ui::Justify::Center,
            Justify::End => dt_ui::Justify::End,
            Justify::Between => dt_ui::Justify::Between,
        }),
        offset: b.offset,
    }
}

fn size(s: TextSize) -> dt_ui::Size {
    match s {
        TextSize::Small => dt_ui::Size::Small,
        TextSize::Medium => dt_ui::Size::Medium,
        TextSize::Large => dt_ui::Size::Large,
        TextSize::Huge => dt_ui::Size::Huge,
    }
}

fn format(unit: &str, digits: Option<u8>, kind: NumberFormat) -> Format {
    Format {
        unit: unit.to_owned(),
        digits,
        clock: kind == NumberFormat::Clock,
        time_of_day: kind == NumberFormat::TimeOfDay,
    }
}

impl Ctx<'_> {
    fn value(&mut self, path: &str, s: Option<&Subject>) -> Option<f64> {
        Resolver::value(path, s, self.catalog, self.store).filter(|v| v.is_finite())
    }

    fn text(&self, t: &str, s: Option<&Subject>) -> String {
        expand(t, s).unwrap_or_else(|| dt_data::MISSING.to_owned())
    }

    /// A signal's value as a named state, or a number that springs animate.
    fn shown(
        &mut self,
        path: &str,
        s: Option<&Subject>,
        unit: &str,
        digits: Option<u8>,
        states: &[(f64, String)],
        kind: NumberFormat,
    ) -> Value {
        let v = self.value(path, s);
        match v {
            Some(x) if states.iter().any(|(k, _)| (x - k).abs() < 0.5) => {
                Value::Text(format_value(v, unit, digits, states))
            }
            _ => Value::Number {
                value: v,
                format: format(unit, digits, kind),
            },
        }
    }

    /// The panel nodes \`nodes\` (at \`prefix\` in the spec) for \`subject\`.
    pub fn nodes(&mut self, nodes: &[Node], prefix: &[usize], s: Option<&Subject>) -> Vec<dt_ui::Node> {
        let mut out = Vec::new();
        for (i, n) in nodes.iter().enumerate() {
            let mut path = prefix.to_vec();
            path.push(i);
            self.node(n, &path, s, &mut out);
        }
        out
    }

    fn node(&mut self, n: &Node, path: &[usize], s: Option<&Subject>, out: &mut Vec<dt_ui::Node>) {
        let mut push = |kind: Kind, b: &BoxSpec| out.push(dt_ui::Node { kind, boxed: boxed(b) });
        match n {
            Node::Row { row, boxed: b } => {
                let children = self.nodes(row, path, s);
                push(Kind::Row { children }, b)
            }
            Node::Column { column, boxed: b } => {
                let children = self.nodes(column, path, s);
                push(Kind::Column { children }, b)
            }
            Node::Grid {
                grid,
                columns,
                boxed: b,
            } => {
                let children = self.nodes(grid, path, s);
                push(
                    Kind::Grid {
                        columns: *columns,
                        children,
                    },
                    b,
                )
            }
            Node::Stack { stack, boxed: b } => {
                let children = self.nodes(stack, path, s);
                push(Kind::Stack { children }, b)
            }
            Node::Arc { arc, curve, boxed: b } => {
                let children = self.nodes(arc, path, s);
                push(
                    Kind::Arc {
                        children,
                        curve: *curve,
                    },
                    b,
                )
            }
            Node::Readout {
                readout,
                label,
                unit,
                digits,
                states,
                colors,
                size: sz,
                format: f,
                boxed: b,
            } => {
                let value = self.shown(readout, s, unit, *digits, states, *f);
                let color = self.value(readout, s).and_then(|v| map_color(colors, v));
                push(
                    Kind::Readout {
                        label: self.text(label, s),
                        value,
                        color,
                        size: size(*sz),
                    },
                    b,
                )
            }
            Node::Gauge {
                gauge,
                label,
                unit,
                digits,
                min,
                max,
                colors,
                boxed: b,
            } => {
                let value = self.value(gauge, s);
                push(
                    Kind::Gauge {
                        label: self.text(label, s),
                        value,
                        min: *min,
                        max: *max,
                        format: format(unit, *digits, NumberFormat::Number),
                        color: value.and_then(|v| map_color(colors, v)),
                    },
                    b,
                )
            }
            Node::Tape {
                tape,
                label,
                unit,
                digits,
                span,
                step,
                boxed: b,
            } => {
                let value = self.value(tape, s);
                push(
                    Kind::Tape {
                        label: self.text(label, s),
                        value,
                        span: *span,
                        step: *step,
                        format: format(unit, *digits, NumberFormat::Number),
                    },
                    b,
                )
            }
            Node::Bar {
                bar,
                label,
                unit,
                digits,
                min,
                max,
                colors,
                boxed: b,
            } => {
                let value = self.value(bar, s);
                push(
                    Kind::Bar {
                        label: self.text(label, s),
                        value,
                        min: *min,
                        max: *max,
                        format: format(unit, *digits, NumberFormat::Number),
                        color: value.and_then(|v| map_color(colors, v)),
                    },
                    b,
                )
            }
            Node::Chart {
                chart,
                window,
                x,
                min,
                max,
                label,
                unit,
                fill,
                boxed: b,
            } => {
                // The right edge is the newest sample of any series, so the producer's clock is used.
                let ids: Vec<_> = chart
                    .iter()
                    .filter_map(|c| Resolver::id(c.signal(), s, self.catalog))
                    .collect();
                let now = ids.iter().filter_map(|&id| self.history.latest(id)).max().unwrap_or(0);
                let series = chart
                    .iter()
                    .map(|c| {
                        let points = match x {
                            Some(x) => Resolver::series_by(c.signal(), x, s, *window, self.catalog, self.history),
                            None => Resolver::series(c.signal(), s, *window, now, self.catalog, self.history),
                        };
                        let (color, label) = match c {
                            SeriesSpec::Path(_) => (None, String::new()),
                            SeriesSpec::Styled { color, label, .. } => (rgba(color), self.text(label, s)),
                        };
                        dt_ui::Series {
                            last: points.last().map(|p| p.1),
                            points,
                            color,
                            label,
                        }
                    })
                    .collect();
                push(
                    Kind::Chart {
                        label: self.text(label, s),
                        unit: unit.clone(),
                        series,
                        window: *window as f32,
                        min: min.map(|v| v as f32),
                        max: max.map(|v| v as f32),
                        fill: *fill,
                    },
                    b,
                )
            }
            Node::Timeline {
                timeline,
                events,
                window,
                curve,
                boxed: b,
            } => {
                let now = self.value(timeline, s);
                push(
                    Kind::Timeline {
                        now,
                        events: events.iter().map(|(t, e)| (*t, self.text(e, s))).collect(),
                        window: *window,
                        curve: *curve,
                    },
                    b,
                )
            }
            Node::Vector {
                vector,
                view_box,
                fill,
                stroke,
                stroke_width,
                boxed: b,
            } => {
                let layers = match vector {
                    VectorSpec::Single(d) => vec![VectorLayer {
                        d: d.clone(),
                        fill: rgba(fill),
                        stroke: rgba(stroke),
                        stroke_width: stroke_width.unwrap_or(1.5),
                    }],
                    VectorSpec::Layers(ls) => ls
                        .iter()
                        .map(|l| VectorLayer {
                            d: l.d.clone(),
                            fill: rgba(&l.fill).or_else(|| rgba(fill)),
                            stroke: rgba(&l.stroke).or_else(|| rgba(stroke)),
                            stroke_width: l.stroke_width.or(*stroke_width).unwrap_or(1.5),
                        })
                        .collect(),
                };
                push(
                    Kind::Vector {
                        layers,
                        view_box: view_box.unwrap_or([0.0, 0.0, 1.0, 1.0]),
                    },
                    b,
                )
            }
            Node::Map { boxed: b, .. } => {
                let face = self.maps.get(&(self.panel.to_owned(), path.to_vec())).cloned();
                let missing = || MapFace {
                    path: path.to_vec(),
                    note: "No map in this view".into(),
                    ..Default::default()
                };
                push(Kind::Map(face.unwrap_or_else(missing)), b)
            }
            Node::Status {
                status,
                label,
                states,
                colors,
                boxed: b,
            } => {
                let v = self.value(status, s);
                push(
                    Kind::Status {
                        label: self.text(label, s),
                        state: format_value(v, "", None, states),
                        color: v.and_then(|v| map_color(colors, v)),
                    },
                    b,
                )
            }
            Node::Signal {
                label,
                signal,
                unit,
                digits,
                states,
                colors,
                boxed: b,
            } => {
                let value = self.shown(signal, s, unit, *digits, states, NumberFormat::Number);
                let color = self.value(signal, s).and_then(|v| map_color(colors, v));
                push(
                    Kind::Field {
                        label: self.text(label, s),
                        value,
                        color,
                    },
                    b,
                )
            }
            Node::Count {
                label,
                count,
                above,
                colors,
                boxed: b,
            } => {
                let n = self.resolver.count(count, *above, self.catalog, self.store) as f64;
                push(
                    Kind::Field {
                        label: self.text(label, s),
                        value: Value::Number {
                            value: Some(n),
                            format: format("", Some(0), NumberFormat::Number),
                        },
                        color: map_color(colors, n),
                    },
                    b,
                )
            }
            Node::Bound { bound } => {
                if let (true, Some(subj), Some(bs)) = (*bound, s, self.bindings) {
                    let rows: Vec<(String, Option<f64>)> = bs
                        .signals_for(subj.instance)
                        .map(|(id, sid)| (id.to_owned(), self.store.get(sid)))
                        .collect();
                    for (label, v) in rows {
                        push(
                            Kind::Field {
                                label,
                                value: Value::Number {
                                    value: v,
                                    format: Format::default(),
                                },
                                color: None,
                            },
                            &BoxSpec::default(),
                        );
                    }
                }
            }
            Node::Button {
                button,
                active,
                variant,
                boxed: b,
                ..
            } => push(
                Kind::Button {
                    label: self.text(button, s),
                    active: *active,
                    variant: variant.map(|v| match v {
                        ButtonVariant::Filled => dt_ui::ButtonVariant::Filled,
                        ButtonVariant::Tonal => dt_ui::ButtonVariant::Tonal,
                        ButtonVariant::Outlined => dt_ui::ButtonVariant::Outlined,
                        ButtonVariant::Text => dt_ui::ButtonVariant::Text,
                    }),
                    path: path.to_vec(),
                },
                b,
            ),
            Node::Choice {
                choice,
                options,
                boxed: b,
            } => {
                // Unset counts as 0, as for `toggle`.
                let v = self.value(choice, s).unwrap_or(0.0);
                push(
                    Kind::Choice {
                        options: options.iter().map(|(_, label)| self.text(label, s)).collect(),
                        selected: selected(options, v),
                        path: path.to_vec(),
                    },
                    b,
                )
            }
            Node::Field { label, text, boxed: b } => push(
                Kind::Field {
                    label: self.text(label, s),
                    value: Value::Text(self.text(text, s)),
                    color: None,
                },
                b,
            ),
            Node::Text {
                text,
                size: sz,
                color,
                boxed: b,
            } => push(
                Kind::Text {
                    text: self.text(text, s),
                    size: size(*sz),
                    color: rgba(color),
                },
                b,
            ),
            Node::Divider { .. } => push(Kind::Divider, &BoxSpec::default()),
        }
    }

    /// A point from three coordinates; \`None\` while a signal has no value.
    pub fn point(&mut self, c: &[Coord; 3], s: Option<&Subject>) -> Option<Vec3> {
        let mut v = [0.0f32; 3];
        for (k, c) in c.iter().enumerate() {
            v[k] = Resolver::coord(c, s, self.catalog, self.store)? as f32;
        }
        Some(Vec3::from(v))
    }
}

/// A scene overlay line ready for the renderer.
pub struct Mark {
    pub points: Vec<Vec3>,
    pub width: f32,
    pub color: [u8; 4],
    pub glow: f32,
    pub dash: f32,
    pub speed: f32,
    pub closed: bool,
    pub flat: bool,
    pub intensity: f32,
}

impl Mark {
    pub fn path(&self) -> dt_renderer::Path<'_> {
        dt_renderer::Path {
            points: &self.points,
            width: self.width,
            color: self.color,
            glow: self.glow,
            dash: self.dash,
            speed: self.speed,
            closed: self.closed,
            flat: self.flat,
            intensity: self.intensity,
        }
    }
}

/// What scene overlays need to know about the parts.
pub struct Parts<'a> {
    pub part_ids: &'a [u64],
    pub families: &'a [String],
    pub ordinals: &'a [usize],
    /// World center xyz and radius of each instance.
    pub centers: &'a [[f32; 4]],
}

impl Parts<'_> {
    fn subject(&self, i: usize) -> Subject<'_> {
        Subject {
            instance: i,
            part_id: self.part_ids[i],
            family: &self.families[i],
            n: self.ordinals[i],
        }
    }

    fn selects(&self, sel: &Selector, i: usize) -> bool {
        match sel {
            Selector::All => true,
            Selector::None => false,
            Selector::Family(f) => &self.families[i] == f,
            Selector::Parts(ids) => ids.contains(&self.part_ids[i]),
        }
    }
}

const RING_SEGMENTS: usize = 48;

impl Ctx<'_> {
    /// The line style for subject \`s\`; \`None\` while \`when\` is off.
    fn line(&mut self, l: &LineSpec, s: Option<&Subject>) -> Option<(Mark, f32)> {
        if let Some(w) = &l.when
            && self.value(w, s).is_none_or(|v| v == 0.0)
        {
            return None;
        }
        let base = parse_color(&l.color).unwrap_or([0x4D, 0xBE, 0xEE, 255]);
        let color = match &l.value {
            Some(p) => self.value(p, s).and_then(|v| map_color(&l.colors, v)).unwrap_or(base),
            None => base,
        };
        let speed = Resolver::coord(&l.speed, s, self.catalog, self.store).unwrap_or(0.0) as f32;
        Some((
            Mark {
                points: Vec::new(),
                width: l.width,
                color,
                glow: l.glow,
                dash: l.dash,
                speed,
                closed: false,
                flat: l.flat,
                intensity: l.intensity,
            },
            l.z,
        ))
    }

    /// Every scene overlay for this frame; \`time\` (seconds) drives marker pulses.
    pub fn marks(&mut self, specs: &[SceneSpec], parts: &Parts, time: f32) -> Vec<Mark> {
        let mut out = Vec::new();
        for spec in specs {
            match spec {
                SceneSpec::Path { path, line } => {
                    let Some((mut m, _)) = self.line(line, None) else {
                        continue;
                    };
                    m.points = path.iter().filter_map(|c| self.point(c, None)).collect();
                    if m.points.len() >= 2 {
                        out.push(m);
                    }
                }
                SceneSpec::Trail { trail, seconds, line } => {
                    let Some((mut m, z)) = self.line(line, None) else {
                        continue;
                    };
                    let (Some(xs), Some(ys)) = (
                        Resolver::id(&trail[0], None, self.catalog),
                        Resolver::id(&trail[1], None, self.catalog),
                    ) else {
                        continue;
                    };
                    for id in [xs, ys] {
                        self.history.track(id, History::DEFAULT_CAPACITY);
                    }
                    let now = self.history.latest(xs).unwrap_or(0);
                    let from = now - (*seconds * 1e9) as i64;
                    // Pair x and y samples written at the same time.
                    let mut ys_it = self.history.since(ys, from).peekable();
                    for (t, x) in self.history.since(xs, from) {
                        while ys_it.peek().is_some_and(|&(ty, _)| ty < t) {
                            ys_it.next();
                        }
                        if let Some(&(ty, y)) = ys_it.peek()
                            && ty == t
                        {
                            let p = Vec3::new(x as f32, y as f32, z);
                            if m.points.last().is_none_or(|q| q.distance(p) > 0.05) {
                                m.points.push(p);
                            }
                        }
                    }
                    if m.points.len() >= 2 {
                        out.push(m);
                    }
                }
                SceneSpec::Marker {
                    at, on, radius, line, ..
                } => {
                    let pulse = if line.pulse > 0.0 {
                        0.5 + 0.5 * (time * line.pulse * std::f32::consts::TAU).sin()
                    } else {
                        0.0
                    };
                    let mut centers: Vec<(Vec3, Option<usize>)> = Vec::new();
                    if let Some(sel) = on {
                        for i in 0..parts.part_ids.len() {
                            if parts.selects(sel, i) {
                                let c = parts.centers[i];
                                centers.push((Vec3::new(c[0], c[1], line.z), Some(i)));
                            }
                        }
                    } else if let Some(at) = at
                        && let Some(p) = self.point(at, None)
                    {
                        centers.push((p, None));
                    }
                    for (c, i) in centers {
                        let subject = i.map(|i| parts.subject(i));
                        let Some((mut m, _)) = self.line(line, subject.as_ref()) else {
                            continue;
                        };
                        let r = radius * (1.0 + 0.12 * pulse);
                        m.intensity *= 1.0 + 0.6 * pulse;
                        m.closed = true;
                        m.points = (0..RING_SEGMENTS)
                            .map(|k| {
                                let a = k as f32 / RING_SEGMENTS as f32 * std::f32::consts::TAU;
                                c + Vec3::new(a.cos() * r, a.sin() * r, 0.0)
                            })
                            .collect();
                        out.push(m);
                    }
                }
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// WCAG contrast of two opaque sRGB colors.
    fn contrast(a: [u8; 4], b: [u8; 4]) -> f32 {
        let l = |c: [u8; 4]| {
            let v = [c[0], c[1], c[2]].map(|v| {
                let v = v as f32 / 255.0;
                if v <= 0.04045 {
                    v / 12.92
                } else {
                    ((v + 0.055) / 1.055).powf(2.4)
                }
            });
            0.2126 * v[0] + 0.7152 * v[1] + 0.0722 * v[2]
        };
        let (a, b) = (l(a), l(b));
        (a.max(b) + 0.05) / (a.min(b) + 0.05)
    }

    #[test]
    fn a_choice_selects_the_option_whose_value_was_written() {
        let options = [0.25, 0.5, 1.0].map(|v| (v, v.to_string()));
        for (i, (v, _)) in options.iter().enumerate() {
            assert_eq!(selected(&options, *v), Some(i));
        }
        assert_eq!(selected(&options, 0.0), None);
    }

    #[test]
    fn preset_text_reads_on_every_color_its_panel_can_show() {
        for (preset, mode) in [
            (Preset::Material, Mode::Light),
            (Preset::Material, Mode::Dark),
            (Preset::Dither, Mode::Dark),
            (Preset::Gradient, Mode::Dark),
            (Preset::Device, Mode::Dark),
        ] {
            let st = PanelStyle {
                preset: Some(preset),
                mode: Some(mode),
                ..Default::default()
            };
            let look = look(&st.layered(&PanelStyle::default()), false);
            let mut under = match &look.background {
                Background::None => vec![],
                Background::Solid(c) => vec![*c],
                Background::Gradient(cs) => cs.clone(),
            };
            // A plate is darkest and lightest under its sheen and grain.
            if look.device.is_some() {
                let plate = under.clone();
                for finish in [dt_ui::Finish::Brushed, dt_ui::Finish::Painted] {
                    under.extend(plate.iter().flat_map(|c| finish.shades(*c)));
                }
            }
            // A translucent background is at worst the lightest tone of the scene.
            if let Some(t) = look.dither.and_then(|d| d.scene) {
                under.push(t.light);
            }
            for bg in under {
                for ink in [look.text, look.label] {
                    let k = contrast(ink, bg);
                    assert!(k >= 4.5, "{preset:?} {mode:?}: {ink:?} on {bg:?} is {k:.2}");
                }
            }
        }
    }

    #[test]
    fn a_style_reaches_the_look() {
        let st: PanelStyle = serde_json::from_str(
            r##"{"preset": "material", "accent": "#FF0000", "ramp": ["#000000", "#FFFFFF"], "dither": {"scene": false}}"##,
        )
        .unwrap();
        let look = look(&st.layered(&PanelStyle::default()), false);
        let m = look.material.unwrap();
        // Explicit colors win over the scheme's.
        assert_eq!((look.accent, look.text), ([255, 0, 0, 255], m.on_surface));
        assert_eq!(look.ramp, [[0, 0, 0, 255], [255; 4]]);
        let d = look.dither.unwrap();
        assert!(d.fills && d.background && d.reveal && d.scene.is_none());
    }
}
