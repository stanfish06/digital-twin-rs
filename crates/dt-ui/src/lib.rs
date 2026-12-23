//! Retained UI panels drawn over the 3D view (records D10, D24 and D26 in `docs/design.md`).
//!
//! A panel is a title and a tree of nodes: rows, columns and grids of widgets (fields, readouts,
//! gauges, tapes, bars, charts, timelines, status lines, buttons, text). `Ui::show` sets a
//! panel's content; `Ui::tick` advances value springs and fade-ins; `Ui::paint` lays the tree
//! out with taffy, shapes text with parley and paints changed panels with vello into their own
//! textures; `Ui::place` positions them for the frame: world panels next to a point in the
//! scene, at constant pixel size up to `FULL_SIZE_DISTANCE` and smaller beyond, HUD panels
//! docked to the screen. The app draws the textures with `dt_renderer::Renderer::encode_overlays`.
//! This crate does not depend on the renderer or the data layer.

pub mod device;
pub mod dither;
pub mod material;
pub mod shape;
pub mod surface;
mod widgets;

pub use device::{Device, Finish};
pub use dither::{Dither, Tones};
pub use material::Material;
pub use shape::{ArchEdge, Shape};
pub use surface::{Surface, SurfaceMode, SurfacePlacement};
pub use widgets::MAP_SIZE;

use glam::{Mat4, Vec3, Vec4};
use parley::fontique::{Blob, Collection, CollectionOptions, SourceCache};
use parley::{FontContext, FontFamily, FontWeight, Layout, LayoutContext, PositionedLayoutItem, StyleProperty};
use serde::Serialize;
use std::collections::HashMap;
use vello::kurbo::Affine;
use vello::peniko::{Color, Fill};

const REGULAR: &[u8] = include_bytes!("../fonts/Geist-Regular.ttf");
const SEMIBOLD: &[u8] = include_bytes!("../fonts/Geist-SemiBold.ttf");
const MONO: &[u8] = include_bytes!("../fonts/GeistMono-Medium.ttf");
const SANS: &str = "Geist";
const MONO_FAMILY: &str = "Geist Mono";

type Text = Layout<[u8; 4]>;

/// World panels keep their pixel size up to this camera distance, in meters, and shrink beyond.
pub const FULL_SIZE_DISTANCE: f32 = 12.0;
/// Smallest world panel scale.
pub const MIN_SCALE: f32 = 0.5;
/// Opacity of the part of a world panel that scene geometry hides.
pub const OCCLUDED_ALPHA: f32 = 0.25;
/// Gap between a world panel and its anchor, and between a HUD panel and the screen edge.
pub const OFFSET: f32 = 16.0;

/// A panel's background.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Background {
    None,
    Solid([u8; 4]),
    /// Top to bottom.
    Gradient(Vec<[u8; 4]>),
}

/// A panel's resolved look and effects, in logical pixels and sRGB colors.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Look {
    pub background: Background,
    pub border: Option<[u8; 4]>,
    pub accent: [u8; 4],
    pub text: [u8; 4],
    pub label: [u8; 4],
    pub radius: f32,
    pub padding: f32,
    pub gap: f32,
    pub min_width: f32,
    /// Backdrop blur radius; 0 for none.
    pub blur: f32,
    /// Halo radius around bright content; 0 for none.
    pub glow: f32,
    pub glow_strength: f32,
    /// Seconds values take to settle (critically damped spring); 0 jumps.
    pub spring: f32,
    /// Fade-in seconds.
    pub fade: f32,
    /// Monospaced digits for values.
    pub mono: bool,
    /// Liquid glass under the content instead of `background`, `border` and `blur`.
    pub glass: Option<Glass>,
    /// Outer panel silhouette; `Shape::Rect` draws a rounded rectangle with `radius`.
    pub shape: Shape,
    /// Ordered dither of fills, background, backdrop and opening.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub dither: Option<Dither>,
    /// Material Design 3 widgets in these color roles instead of the instrument widgets.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub material: Option<Material>,
    /// A physical instrument: plate, dials, screens, lamps and keys. Its plate has the color of a
    /// solid `background`; Material takes precedence, and dithered fills and `ramp` do not show.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub device: Option<Device>,
    /// Colors that fills without a color of their own run through over the widget's scale, so the
    /// color at a value tells its level. Material, device and dithered fills do not use it.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub ramp: Vec<[u8; 4]>,
}

impl Look {
    /// Whether buttons look different under the pointer; instrument buttons do not.
    fn has_hover(&self) -> bool {
        self.material.is_some()
            || self.device.is_some()
            || self.dither.is_some_and(|d| d.fills)
            || !self.ramp.is_empty()
    }

    /// The tones of a dithered backdrop: none under glass, or where the background hides it.
    fn scene_tones(&self) -> Option<Tones> {
        let hidden = match &self.background {
            Background::None => false,
            Background::Solid(c) => c[3] == 255,
            Background::Gradient(cs) => !cs.is_empty() && cs.iter().all(|c| c[3] == 255),
        };
        self.dither
            .and_then(|d| d.scene)
            .filter(|_| self.glass.is_none() && !hidden)
    }

    /// Whether the renderer needs the panel's silhouette for what it draws under the content.
    fn has_backdrop(&self) -> bool {
        self.glass.is_some() || self.scene_tones().is_some() || (self.blur > 0.0 && self.background != Background::None)
    }
}

/// Liquid glass of a panel (the renderer draws it). Lengths are logical pixels; colours sRGB.
#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
pub struct Glass {
    /// Lens bend and light; false: card bend.
    pub lens: bool,
    pub tint: [u8; 4],
    pub frost: f32,
    pub saturation: f32,
    pub refraction: f32,
    /// Card: share of half the shorter side. Lens: bevel width.
    pub depth: f32,
    pub curve: f32,
    pub dispersion: f32,
    pub line: [u8; 4],
    pub line_width: f32,
    pub outline: [u8; 4],
    pub outline_width: f32,
    pub light: f32,
    pub shadow: f32,
    pub shadow_blur: f32,
    pub shadow_offset: f32,
}

impl Glass {
    /// Lengths times `k` (logical to target pixels); the card depth is a share and stays.
    fn scaled(&self, k: f32) -> Glass {
        Glass {
            frost: self.frost * k,
            refraction: self.refraction * k,
            depth: if self.lens { self.depth * k } else { self.depth },
            line_width: self.line_width * k,
            outline_width: self.outline_width * k,
            shadow_blur: self.shadow_blur * k,
            shadow_offset: self.shadow_offset * k,
            ..*self
        }
    }
}

impl Default for Look {
    fn default() -> Self {
        Self {
            background: Background::Solid([18, 20, 24, 225]),
            border: None,
            accent: [0x4D, 0xBE, 0xEE, 255],
            text: [235, 238, 242, 255],
            label: [160, 166, 175, 255],
            radius: 8.0,
            padding: 12.0,
            gap: 6.0,
            min_width: 180.0,
            blur: 0.0,
            glow: 0.0,
            glow_strength: 0.0,
            spring: 0.0,
            fade: 0.0,
            mono: false,
            glass: None,
            shape: Shape::Rect,
            dither: None,
            material: None,
            device: None,
            ramp: Vec::new(),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Align {
    Start,
    Center,
    End,
    Stretch,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Justify {
    Start,
    Center,
    End,
    Between,
}

/// Layout properties of a node, in logical pixels.
#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct Boxed {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub gap: Option<f32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub padding: Option<f32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub width: Option<f32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub height: Option<f32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub grow: Option<f32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub align: Option<Align>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub justify: Option<Justify>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub offset: Option<[f32; 2]>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Size {
    Small,
    #[default]
    Medium,
    Large,
    Huge,
}

/// How a number is written.
#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct Format {
    #[serde(skip_serializing_if = "String::is_empty")]
    pub unit: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub digits: Option<u8>,
    /// Seconds as `T-hh:mm:ss` / `T+hh:mm:ss`.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub clock: bool,
    /// Seconds since midnight as `HH:MM:SS`.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub time_of_day: bool,
}

/// A value to show: fixed text, or a number that springs animate.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(untagged)]
pub enum Value {
    Text(String),
    Number { value: Option<f64>, format: Format },
}

/// One chart line: (seconds ago, value) points, oldest first.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Series {
    #[serde(rename = "points", serialize_with = "count")]
    pub points: Vec<(f32, f32)>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last: Option<f32>,
    pub color: Option<[u8; 4]>,
    pub label: String,
}

fn count<S: serde::Serializer>(p: &[(f32, f32)], s: S) -> Result<S::Ok, S::Error> {
    s.serialize_u64(p.len() as u64)
}

/// A node: a container or a widget.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Node {
    #[serde(flatten)]
    pub kind: Kind,
    #[serde(skip_serializing_if = "is_default")]
    pub boxed: Boxed,
}

fn is_default(b: &Boxed) -> bool {
    *b == Boxed::default()
}

impl Node {
    pub fn new(kind: Kind) -> Self {
        Self {
            kind,
            boxed: Boxed::default(),
        }
    }
}

/// What lies over the picture of a map. Places on it go from (0, 0) at its top left to (1, 1) at its
/// bottom right.
#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct MapFace {
    /// Comes back in `Hit::map`.
    pub path: Vec<usize>,
    pub labels: Vec<MapLabel>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub camera: Option<MapCamera>,
    /// Shown in the middle while there is no picture.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub note: String,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct MapLabel {
    /// Comes back in `MapHit::label`.
    pub id: usize,
    pub text: String,
    pub at: [f32; 2],
    /// The pointer is on what it names.
    pub hot: bool,
}

/// Where the main view's camera is, and the far corners of what it sees.
#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
pub struct MapCamera {
    pub at: [f32; 2],
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sees: Option<[[f32; 2]; 2]>,
}

/// One styled SVG path layer inside `Kind::Vector`.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct VectorLayer {
    pub d: String,
    pub fill: Option<[u8; 4]>,
    pub stroke: Option<[u8; 4]>,
    pub stroke_width: f32,
}

/// Emphasis of a Material button.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ButtonVariant {
    Filled,
    Tonal,
    Outlined,
    Text,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Kind {
    Row {
        children: Vec<Node>,
    },
    Column {
        children: Vec<Node>,
    },
    Grid {
        columns: u16,
        children: Vec<Node>,
    },
    Stack {
        children: Vec<Node>,
    },
    Arc {
        children: Vec<Node>,
        curve: f32,
    },
    Text {
        text: String,
        size: Size,
        color: Option<[u8; 4]>,
    },
    /// A label left, a value right.
    Field {
        label: String,
        value: Value,
        color: Option<[u8; 4]>,
    },
    /// A small label over a large value.
    Readout {
        label: String,
        value: Value,
        color: Option<[u8; 4]>,
        size: Size,
    },
    Gauge {
        label: String,
        value: Option<f64>,
        min: f64,
        max: f64,
        format: Format,
        color: Option<[u8; 4]>,
    },
    Tape {
        label: String,
        value: Option<f64>,
        span: f64,
        step: f64,
        format: Format,
    },
    Bar {
        label: String,
        value: Option<f64>,
        min: f64,
        max: f64,
        format: Format,
        color: Option<[u8; 4]>,
    },
    Chart {
        label: String,
        unit: String,
        series: Vec<Series>,
        /// Seconds shown.
        window: f32,
        min: Option<f32>,
        max: Option<f32>,
        fill: bool,
    },
    Timeline {
        /// Current time in seconds.
        now: Option<f64>,
        events: Vec<(f64, String)>,
        /// Visible (before, after) seconds around `now`; `None` shows every event.
        window: Option<(f64, f64)>,
        /// Parabolic arch height in logical px; 0 for a flat line.
        curve: f32,
    },
    Vector {
        layers: Vec<VectorLayer>,
        view_box: [f32; 4],
    },
    /// A picture that the app draws itself and hands over with `Ui::set_map`.
    Map(MapFace),
    Status {
        label: String,
        state: String,
        color: Option<[u8; 4]>,
    },
    /// `path` comes back in `Hit::button`.
    Button {
        label: String,
        #[serde(skip_serializing_if = "std::ops::Not::not")]
        active: bool,
        /// Material looks only; `None` is filled when active and tonal otherwise.
        #[serde(skip_serializing_if = "Option::is_none")]
        variant: Option<ButtonVariant>,
        path: Vec<usize>,
    },
    /// Joined buttons of equal width, one selected. Option `i` comes back in `Hit::button` as
    /// `path` followed by `i`.
    Choice {
        options: Vec<String>,
        selected: Option<usize>,
        path: Vec<usize>,
    },
    Divider,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct Content {
    pub look: Look,
    pub title: String,
    /// Stacked under the title.
    pub body: Vec<Node>,
    /// Optional 3D curved or perspective surface projection.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub surface: Option<Surface>,
}

/// Where a HUD panel sits.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum Dock {
    TopLeft,
    Top,
    TopRight,
    Left,
    Center,
    Right,
    BottomLeft,
    Bottom,
    BottomRight,
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Anchor {
    /// Next to a world point (meters).
    World([f32; 3]),
    Screen(Dock),
}

/// Where a panel lands this frame, in target pixels.
#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
pub struct Placed {
    /// The panel box: x, y, width, height.
    pub rect: [f32; 4],
    /// The texture, which adds a margin for the glow around the box.
    pub texture: [f32; 4],
    /// Reverse-Z clip depth for world panels.
    pub depth: Option<f32>,
    /// Optional 3D curved or perspective surface projection.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub surface: Option<SurfacePlacement>,
}

/// Frosted-glass backdrop: the panel's background shape in texture pixels and the blur radius
/// in target pixels.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Backdrop {
    pub shape: [f32; 4],
    pub radius: f32,
    pub blur: f32,
    /// Liquid glass in the shape, lengths in target pixels (`blur` is its frost).
    pub glass: Option<Glass>,
}

/// One panel to draw.
pub struct Drawn<'a> {
    pub view: &'a wgpu::TextureView,
    pub placed: Placed,
    pub opacity: f32,
    pub backdrop: Option<Backdrop>,
    /// Optional custom silhouette SDF texture (`R16Float`, distance in texture pixels) and its
    /// domain `[x0, y0, x1, y1]` in texture pixels.
    pub sdf: Option<(&'a wgpu::TextureView, [f32; 4])>,
    /// Halo radius in target pixels and strength.
    pub glow: f32,
    pub glow_strength: f32,
    pub dither: Option<DrawnDither>,
}

/// What the renderer dithers of a panel, in the cells its content uses.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DrawnDither {
    /// Cell side, and the box origin the cells are counted from, in texture pixels.
    pub cell: f32,
    pub origin: f32,
    /// Tones of the scene in the backdrop's shape.
    pub scene: Option<Tones>,
    /// Share of the cells shown while the panel opens; 1 when open.
    pub reveal: f32,
}

/// What a pointer position hits.
#[derive(Clone, Debug, PartialEq)]
pub struct Hit {
    pub key: String,
    /// Path of the button under the pointer (`Kind::Button::path`).
    pub button: Option<Vec<usize>>,
    pub map: Option<MapHit>,
}

/// The map under the pointer.
#[derive(Clone, Debug, PartialEq)]
pub struct MapHit {
    /// `MapFace::path`.
    pub path: Vec<usize>,
    /// Place on the map from its top left (0, 0) to its bottom right (1, 1).
    pub at: [f32; 2],
    /// The name under the pointer.
    pub label: Option<usize>,
}

struct Texture {
    view: wgpu::TextureView,
    size: (u32, u32),
}

/// A texture that vello draws as an image.
struct Picture {
    texture: wgpu::Texture,
    image: vello::peniko::ImageData,
}

struct SdfTexture {
    view: wgpu::TextureView,
    bounds: [f32; 4],
    key: SdfKey,
}

#[derive(Clone, Debug, PartialEq)]
struct SdfKey {
    shape: Shape,
    radius: f32,
    size: (f32, f32),
    margin: f32,
    scale: f32,
    pad: f32,
}

/// A panel's box and texture rectangle moved to whole target pixels, so that each texel, and with
/// it each dither cell, lands on its own pixels. `m` is the margin around the box, in whole pixels.
fn on_pixels([x, y, w, h]: [f32; 4], m: f32) -> ([f32; 4], [f32; 4]) {
    let (tx, ty) = ((x - m).round(), (y - m).round());
    // The size `paint` gives the texture.
    let size = [(w + 2.0 * m).ceil(), (h + 2.0 * m).ceil()];
    ([tx + m, ty + m, w, h], [tx, ty, size[0], size[1]])
}

/// A critically damped spring towards `target`.
#[derive(Clone, Copy, Debug)]
struct Spring {
    x: f64,
    v: f64,
    target: f64,
}

impl Spring {
    /// Advances `dt` seconds with response time `response`; returns whether it still moves.
    fn step(&mut self, dt: f32, response: f32) -> bool {
        let w = std::f64::consts::TAU / response.max(1e-3) as f64;
        let mut left = dt as f64;
        while left > 0.0 {
            let h = left.min(1.0 / 240.0);
            let a = w * w * (self.target - self.x) - 2.0 * w * self.v;
            self.v += a * h;
            self.x += self.v * h;
            left -= h;
        }
        let eps = 1e-4 * self.target.abs().max(1.0);
        if (self.x - self.target).abs() < eps && self.v.abs() < eps * w {
            self.x = self.target;
            self.v = 0.0;
            return false;
        }
        true
    }
}

struct Panel {
    key: String,
    anchor: Anchor,
    content: Content,
    /// Logical box size from the last paint.
    size: (f32, f32),
    /// Logical margin around the box in the texture.
    margin: f32,
    /// Flattened closed silhouette loops in logical box coordinates, for hit testing.
    shape_loops: Vec<Vec<[f32; 2]>>,
    /// Button rects in logical box coordinates, and the same for maps.
    buttons: Vec<(Vec<usize>, [f32; 4])>,
    maps: Vec<widgets::MapRect>,
    /// Pictures of the maps, by path.
    pictures: HashMap<Vec<usize>, Picture>,
    texture: Option<Texture>,
    sdf: Option<SdfTexture>,
    dirty: bool,
    placed: Option<Placed>,
    /// Camera distance, for drawing far world panels first.
    distance: f32,
    /// Seconds since the panel opened.
    age: f32,
    /// Displayed numbers by node path.
    springs: HashMap<String, Spring>,
    /// The button under the pointer, and whether the pointer is down on it.
    hot: Option<(Vec<usize>, bool)>,
}

/// Shapes text with the embedded fonts.
pub(crate) struct Fonts {
    fonts: FontContext,
    layouts: LayoutContext<[u8; 4]>,
}

impl Fonts {
    /// The embedded fonts only; system fonts would make layout differ between machines.
    pub(crate) fn new() -> Self {
        let mut collection = Collection::new(CollectionOptions {
            shared: false,
            system_fonts: false,
        });
        for data in [REGULAR, SEMIBOLD, MONO] {
            collection.register_fonts(Blob::new(std::sync::Arc::new(data)), None);
        }
        Self {
            fonts: FontContext {
                collection,
                source_cache: SourceCache::default(),
            },
            layouts: LayoutContext::new(),
        }
    }

    pub(crate) fn register(&mut self, data: std::sync::Arc<Vec<u8>>) {
        self.fonts.collection.register_fonts(Blob::new(data), None);
    }

    pub(crate) fn text(&mut self, s: &str, size: f32, bold: bool, mono: bool) -> Text {
        let mut b = self.layouts.ranged_builder(&mut self.fonts, s, 1.0, true);
        b.push_default(StyleProperty::FontFamily(FontFamily::named(if mono {
            MONO_FAMILY
        } else {
            SANS
        })));
        b.push_default(StyleProperty::FontSize(size));
        b.push_default(StyleProperty::FontWeight(if bold && !mono {
            FontWeight::SEMI_BOLD
        } else {
            FontWeight::NORMAL
        }));
        let mut layout = b.build(s);
        layout.break_all_lines(None);
        layout
    }
}

pub struct Ui {
    fonts: Fonts,
    vello: vello::Renderer,
    panels: Vec<Panel>,
    scale: f32,
    viewport: (f32, f32),
}

pub(crate) fn color(c: [u8; 4]) -> Color {
    Color::from_rgba8(c[0], c[1], c[2], c[3])
}

/// Calls `f` with the path and target of every number a spring animates.
fn numbers(nodes: &[Node], prefix: &mut Vec<usize>, f: &mut impl FnMut(String, f64)) {
    for (i, n) in nodes.iter().enumerate() {
        prefix.push(i);
        let key = || prefix.iter().map(|k| k.to_string()).collect::<Vec<_>>().join(".");
        match &n.kind {
            Kind::Row { children }
            | Kind::Column { children }
            | Kind::Grid { children, .. }
            | Kind::Stack { children }
            | Kind::Arc { children, .. } => numbers(children, prefix, f),
            Kind::Field {
                value: Value::Number { value: Some(v), .. },
                ..
            }
            | Kind::Readout {
                value: Value::Number { value: Some(v), .. },
                ..
            }
            | Kind::Gauge { value: Some(v), .. }
            | Kind::Tape { value: Some(v), .. }
            | Kind::Bar { value: Some(v), .. }
                if v.is_finite() =>
            {
                f(key(), *v)
            }
            _ => {}
        }
        prefix.pop();
    }
}

impl Ui {
    pub fn new(device: &wgpu::Device) -> Result<Self, String> {
        let start = web_time::Instant::now();
        let fonts = Fonts::new();
        let vello = vello::Renderer::new(
            device,
            vello::RendererOptions {
                use_cpu: false,
                antialiasing_support: vello::AaSupport::area_only(),
                // One thread: wasm32 has no threads, and a few panels need few pipelines.
                num_init_threads: std::num::NonZeroUsize::new(1),
                pipeline_cache: None,
            },
        )
        .map_err(|e| format!("vello: {e}"))?;
        log::info!("ui ready in {} ms", start.elapsed().as_millis());
        Ok(Self {
            fonts,
            vello,
            panels: Vec::new(),
            scale: 1.0,
            viewport: (1.0, 1.0),
        })
    }

    /// Device pixels per logical pixel.
    pub fn set_scale(&mut self, scale: f32) {
        if scale != self.scale {
            self.scale = scale;
            self.panels.iter_mut().for_each(|p| p.dirty = true);
        }
    }

    /// Registers an additional fallback font (TTF/OTF bytes) for text shaping.
    pub fn register_font(&mut self, data: std::sync::Arc<Vec<u8>>) {
        self.fonts.register(data);
        self.panels.iter_mut().for_each(|p| p.dirty = true);
    }

    /// Adds panel `key` or updates it; it repaints only when the content changed.
    pub fn show(&mut self, key: &str, anchor: Anchor, content: Content) {
        let i = match self.panels.iter().position(|p| p.key == key) {
            Some(i) => {
                let p = &mut self.panels[i];
                p.anchor = anchor;
                if p.content == content {
                    return;
                }
                p.content = content;
                p.dirty = true;
                i
            }
            None => {
                self.panels.push(Panel {
                    key: key.to_owned(),
                    anchor,
                    content,
                    size: (0.0, 0.0),
                    margin: 0.0,
                    shape_loops: Vec::new(),
                    buttons: Vec::new(),
                    maps: Vec::new(),
                    pictures: HashMap::new(),
                    texture: None,
                    sdf: None,
                    dirty: true,
                    placed: None,
                    distance: 0.0,
                    age: 0.0,
                    springs: HashMap::new(),
                    hot: None,
                });
                self.panels.len() - 1
            }
        };
        // Retarget the springs; new numbers start at their value.
        let p = &mut self.panels[i];
        let mut seen = Vec::new();
        numbers(&p.content.body, &mut Vec::new(), &mut |k, v| {
            p.springs
                .entry(k.clone())
                .and_modify(|s| s.target = v)
                .or_insert(Spring {
                    x: v,
                    v: 0.0,
                    target: v,
                });
            seen.push(k);
        });
        p.springs.retain(|k, _| seen.contains(k));
    }

    pub fn hide(&mut self, key: &str) {
        self.retain(|k| k != key);
    }

    /// Shows `texture` as the map at `path` in panel `key`. Call it again after drawing into the
    /// texture. It holds sRGB values with premultiplied alpha as `Rgba8Unorm` and can be copied from.
    pub fn set_map(&mut self, key: &str, path: &[usize], texture: &wgpu::Texture) {
        let Some(p) = self.panels.iter_mut().find(|p| p.key == key) else {
            return;
        };
        p.dirty = true;
        if let Some(old) = p.pictures.get(path) {
            if old.texture == *texture {
                self.vello.mark_override_image_dirty(&old.image);
                return;
            }
            self.vello.unregister_texture(old.image.clone());
        }
        // Vello takes the pixels from the texture; the empty blob only gives the image its identity.
        let image = vello::peniko::ImageData {
            data: Blob::new(std::sync::Arc::new(Vec::<u8>::new())),
            format: vello::peniko::ImageFormat::Rgba8,
            alpha_type: vello::peniko::ImageAlphaType::AlphaPremultiplied,
            width: texture.width(),
            height: texture.height(),
        };
        let texture = texture.clone();
        let pixels = wgpu::TexelCopyTextureInfoBase {
            texture: texture.clone(),
            mip_level: 0,
            origin: wgpu::Origin3d::ZERO,
            aspect: wgpu::TextureAspect::All,
        };
        self.vello.override_image(&image, Some(pixels));
        p.pictures.insert(path.to_vec(), Picture { texture, image });
    }

    /// Pixels that the map at `path` in panel `key` covers; none before its first paint.
    pub fn map_size(&self, key: &str, path: &[usize]) -> Option<(u32, u32)> {
        let p = self.panels.iter().find(|p| p.key == key)?;
        let r = p.maps.iter().find(|m| m.path == path)?.rect;
        let pixels = |v: f32| ((v * self.scale).round() as u32).max(1);
        Some((pixels(r[2] - r[0]), pixels(r[3] - r[1])))
    }

    /// Device pixels per logical pixel.
    pub fn scale(&self) -> f32 {
        self.scale
    }

    /// Keeps the panels for which `keep` returns true.
    pub fn retain(&mut self, mut keep: impl FnMut(&str) -> bool) {
        self.panels.retain(|p| {
            let kept = keep(&p.key);
            if !kept {
                for picture in p.pictures.values() {
                    self.vello.unregister_texture(picture.image.clone());
                }
            }
            kept
        });
    }

    pub fn contains(&self, key: &str) -> bool {
        self.panels.iter().any(|p| p.key == key)
    }

    /// Tells the panels what the pointer is over, so buttons of looks with hover states repaint.
    pub fn set_pointer(&mut self, hit: Option<&Hit>, down: bool) {
        for p in &mut self.panels {
            let hot = hit
                .filter(|h| h.key == p.key)
                .and_then(|h| h.button.clone())
                .map(|b| (b, down));
            if p.hot != hot {
                p.hot = hot;
                p.dirty |= p.content.look.has_hover();
            }
        }
    }

    /// Advances springs and fade-ins by `dt` seconds; returns whether anything still moves, so
    /// the app keeps drawing frames.
    pub fn tick(&mut self, dt: f32) -> bool {
        let mut moving = false;
        for p in &mut self.panels {
            p.age += dt;
            moving |= p.age < p.content.look.fade;
            let response = p.content.look.spring;
            if response <= 0.0 {
                for s in p.springs.values_mut() {
                    s.x = s.target;
                }
                continue;
            }
            let (mut any, mut changed) = (false, false);
            for s in p.springs.values_mut() {
                let before = s.x;
                any |= s.step(dt, response);
                changed |= s.x != before;
            }
            p.dirty |= changed;
            moving |= any;
        }
        moving
    }

    /// Lays out and paints every changed panel into its texture.
    pub fn paint(&mut self, device: &wgpu::Device, queue: &wgpu::Queue) {
        let start = web_time::Instant::now();
        let mut painted = 0;
        for i in 0..self.panels.len() {
            if !self.panels[i].dirty {
                continue;
            }
            self.panels[i].dirty = false;
            painted += 1;
            if let Err(e) = self.paint_panel(device, queue, i) {
                log::error!("panel {}: {e}", self.panels[i].key);
            }
        }
        if painted > 0 {
            log::debug!(
                "painted {painted} panels in {:.2} ms",
                start.elapsed().as_secs_f64() * 1e3
            );
        }
    }

    fn paint_panel(&mut self, device: &wgpu::Device, queue: &wgpu::Queue, i: usize) -> Result<(), String> {
        let p = &self.panels[i];
        let mut look = p.content.look.clone();
        let hot = p.hot.clone();
        let mut body = Vec::with_capacity(p.content.body.len() + 1);
        if !p.content.title.is_empty() {
            body.push(Node::new(Kind::Text {
                text: p.content.title.clone(),
                size: Size::Medium,
                color: None,
            }));
        }
        let title = body.len();
        body.extend(p.content.body.iter().cloned());
        let values: HashMap<String, f64> = p.springs.iter().map(|(k, s)| (k.clone(), s.x)).collect();
        // A halo needs room around the box; one pixel keeps the anti-aliased edge.
        let mut margin = if look.glow > 0.0 { look.glow.ceil() + 2.0 } else { 1.0 };
        if let Some(d) = &mut look.dither {
            // Cells and the box origin fall on whole device pixels.
            d.cell = dither::snapped_cell(d.cell, self.scale);
            margin = (margin * self.scale).ceil() / self.scale;
        }
        let mut scene = vello::Scene::new();
        let base = Affine::scale(self.scale as f64) * Affine::translate((margin as f64, margin as f64));
        let pictures = p
            .pictures
            .iter()
            .map(|(path, p)| (path.clone(), p.image.clone()))
            .collect();
        let out = widgets::paint(
            &mut self.fonts,
            &mut scene,
            base,
            &look,
            &body,
            title,
            &values,
            &pictures,
            hot,
        );
        let (width, height) = out.size;
        let size = (
            ((width + 2.0 * margin) * self.scale).ceil().max(1.0) as u32,
            ((height + 2.0 * margin) * self.scale).ceil().max(1.0) as u32,
        );
        let p = &mut self.panels[i];
        if p.texture.as_ref().is_none_or(|t| t.size != size) {
            let tex = device.create_texture(&wgpu::TextureDescriptor {
                label: Some("ui panel"),
                size: wgpu::Extent3d {
                    width: size.0,
                    height: size.1,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                // vello writes straight-alpha sRGB values through a storage binding.
                format: wgpu::TextureFormat::Rgba8Unorm,
                usage: wgpu::TextureUsages::STORAGE_BINDING | wgpu::TextureUsages::TEXTURE_BINDING,
                view_formats: &[],
            });
            p.texture = Some(Texture {
                view: tex.create_view(&Default::default()),
                size,
            });
        }
        p.size = (width, height);
        p.margin = margin;
        p.shape_loops = shape::flatten_closed(&out.path, 0.5);
        p.buttons = out.buttons;
        p.maps = out.maps;

        // Bake a cached per-panel R16Float SDF when backdrop blur or liquid glass uses a custom
        // non-rectangular silhouette; 30 Hz value updates reuse it while size and shape stay fixed.
        let needs_sdf = !look.shape.is_rect() && look.has_backdrop();
        if needs_sdf {
            let shadow_pad = look.glass.map_or(0.0, |g| {
                if g.shadow > 0.0 {
                    (1.5 * g.shadow_blur + 1.6 * g.shadow_offset + 4.0) * self.scale
                } else {
                    0.0
                }
            });
            let pad = shadow_pad.max(8.0 * self.scale);
            let sdf_key = SdfKey {
                shape: look.shape.clone(),
                radius: look.radius,
                size: (width, height),
                margin,
                scale: self.scale,
                pad,
            };
            if p.sdf.as_ref().is_none_or(|s| s.key != sdf_key) {
                let grid = shape::compute_sdf(&out.path, margin, self.scale, size, pad);
                let tex = device.create_texture(&wgpu::TextureDescriptor {
                    label: Some("ui panel sdf"),
                    size: wgpu::Extent3d {
                        width: grid.width,
                        height: grid.height,
                        depth_or_array_layers: 1,
                    },
                    mip_level_count: 1,
                    sample_count: 1,
                    dimension: wgpu::TextureDimension::D2,
                    format: wgpu::TextureFormat::R16Float,
                    usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
                    view_formats: &[],
                });
                queue.write_texture(
                    wgpu::TexelCopyTextureInfo {
                        texture: &tex,
                        mip_level: 0,
                        origin: wgpu::Origin3d::ZERO,
                        aspect: wgpu::TextureAspect::All,
                    },
                    bytemuck::cast_slice(&grid.data),
                    wgpu::TexelCopyBufferLayout {
                        offset: 0,
                        bytes_per_row: Some(grid.width * 2),
                        rows_per_image: Some(grid.height),
                    },
                    wgpu::Extent3d {
                        width: grid.width,
                        height: grid.height,
                        depth_or_array_layers: 1,
                    },
                );
                p.sdf = Some(SdfTexture {
                    view: tex.create_view(&Default::default()),
                    bounds: grid.bounds,
                    key: sdf_key,
                });
            }
        } else {
            p.sdf = None;
        }

        let view = &p.texture.as_ref().expect("texture created above").view;
        self.vello
            .render_to_texture(
                device,
                queue,
                &scene,
                view,
                &vello::RenderParams {
                    base_color: Color::TRANSPARENT,
                    width: size.0,
                    height: size.1,
                    antialiasing_method: vello::AaConfig::Area,
                },
            )
            .map_err(|e| e.to_string())
    }

    /// Positions every panel for a camera with world-to-clip `view_proj` (reverse-Z) at `eye`,
    /// on a target of `viewport` pixels. World panels behind the camera or with offscreen anchors
    /// are not placed; 2D world callouts pick a quadrant that avoids screen-docked HUD panels.
    pub fn place(&mut self, view_proj: Mat4, eye: Vec3, viewport: (u32, u32)) {
        let (vw, vh) = (viewport.0 as f32, viewport.1 as f32);
        self.viewport = (vw.max(1.0), vh.max(1.0));
        let off = OFFSET * self.scale;
        let mut docked: Vec<[f32; 4]> = Vec::new();
        for p in &mut self.panels {
            let Anchor::Screen(d) = p.anchor else {
                continue;
            };
            let (w, h) = (p.size.0 * self.scale, p.size.1 * self.scale);
            let surf = p.content.surface.as_ref().filter(|s| s.is_active());
            use Dock::*;
            let x = match d {
                TopLeft | Left | BottomLeft => off,
                Top | Center | Bottom => (vw - w) / 2.0,
                _ => vw - off - w,
            };
            let y = match d {
                TopLeft | Top | TopRight => off,
                Left | Center | Right => (vh - h) / 2.0,
                _ => vh - off - h,
            };
            let m = p.margin * self.scale;
            let mut rect = [x, y, w, h];
            let mut texture = [x - m, y - m, w + 2.0 * m, h + 2.0 * m];
            if surf.is_none() && p.content.look.dither.is_some() {
                (rect, texture) = on_pixels(rect, m);
            }
            let surface = surf.map(|s| surface::screen_placement(s, (vw, vh)));
            let avoid = surface
                .as_ref()
                .and_then(|sp| surface::projected_bounds(sp, texture, (vw, vh)))
                .unwrap_or(rect);
            docked.push(avoid);
            p.placed = Some(Placed {
                rect,
                texture,
                depth: None,
                surface,
            });
        }
        // Place World3d surfaces before 2D callouts so callouts avoid both HUD panels and 3D boards.
        for p in &mut self.panels {
            let Anchor::World(a) = p.anchor else {
                continue;
            };
            let Some(s) = p
                .content
                .surface
                .as_ref()
                .filter(|s| s.is_active() && s.world_size.is_some())
            else {
                continue;
            };
            let anchor = Vec3::from(a);
            p.distance = (anchor - eye).length();
            p.placed =
                surface::world_placement(s, view_proj, eye, anchor, (vw, vh), p.size, p.margin).map(|(bounds, sp)| {
                    docked.push(bounds);
                    Placed {
                        rect: bounds,
                        texture: bounds,
                        depth: Some(1.0),
                        surface: Some(sp),
                    }
                });
        }
        for p in &mut self.panels {
            let Anchor::World(a) = p.anchor else {
                continue;
            };
            let surf = p.content.surface.as_ref().filter(|s| s.is_active());
            if surf.is_some_and(|s| s.world_size.is_some()) {
                continue;
            }
            let (w, h) = (p.size.0 * self.scale, p.size.1 * self.scale);
            let anchor = Vec3::from(a);
            p.distance = (anchor - eye).length();
            let placed = place_world_avoiding(view_proj, eye, anchor, (vw, vh), (w, h), off, &docked).map(|mut pl| {
                pl.surface = surf.map(|s| surface::screen_placement(s, (vw, vh)));
                pl
            });
            p.placed = placed.map(|mut pl| {
                let m = p.margin * self.scale * pl.rect[2] / w.max(1e-3);
                pl.texture = [
                    pl.rect[0] - m,
                    pl.rect[1] - m,
                    pl.rect[2] + 2.0 * m,
                    pl.rect[3] + 2.0 * m,
                ];
                // Panels shrunk by distance are resampled anyway.
                if surf.is_none() && p.content.look.dither.is_some() && (pl.rect[2] - w).abs() < 1e-3 {
                    (pl.rect, pl.texture) = on_pixels(pl.rect, m);
                }
                pl
            });
        }
    }

    /// Placed panels in draw order: world panels far to near, then HUD panels.
    fn order(&self) -> Vec<usize> {
        let mut idx: Vec<usize> = (0..self.panels.len())
            .filter(|&i| self.panels[i].placed.is_some() && self.panels[i].texture.is_some())
            .collect();
        idx.sort_by(|&a, &b| {
            let (pa, pb) = (&self.panels[a], &self.panels[b]);
            let hud = |p: &Panel| matches!(p.anchor, Anchor::Screen(_));
            hud(pa).cmp(&hud(pb)).then(pb.distance.total_cmp(&pa.distance))
        });
        idx
    }

    /// Panels to draw this frame, in order.
    pub fn drawn(&self) -> Vec<Drawn<'_>> {
        self.order()
            .into_iter()
            .map(|i| {
                let p = &self.panels[i];
                let placed = p.placed.expect("filtered in order");
                let look = &p.content.look;
                // Device pixels per logical pixel on screen, including the distance scale.
                let k = placed.rect[2] / p.size.0.max(1e-3);
                let px = self.scale * p.margin;
                let radius = look.shape.effective_radius(p.size.0, p.size.1, look.radius) * self.scale;
                let shown = if look.fade > 0.0 {
                    let t = (p.age / look.fade).clamp(0.0, 1.0);
                    t * t * (3.0 - 2.0 * t)
                } else {
                    1.0
                };
                let dissolves = look.dither.is_some_and(|d| d.reveal);
                let opacity = if dissolves { 1.0 } else { shown };
                Drawn {
                    view: &p.texture.as_ref().expect("filtered in order").view,
                    placed,
                    opacity,
                    backdrop: match look.glass {
                        Some(g) => Some(Backdrop {
                            shape: [px, px, px + p.size.0 * self.scale, px + p.size.1 * self.scale],
                            radius,
                            blur: g.frost * k,
                            glass: Some(g.scaled(k)),
                        }),
                        None => look.has_backdrop().then_some(Backdrop {
                            shape: [px, px, px + p.size.0 * self.scale, px + p.size.1 * self.scale],
                            radius,
                            blur: look.blur * k,
                            glass: None,
                        }),
                    },
                    sdf: p.sdf.as_ref().map(|s| (&s.view, s.bounds)),
                    glow: look.glow * k,
                    glow_strength: look.glow_strength,
                    dither: look.dither.map(|d| DrawnDither {
                        cell: dither::snapped_cell(d.cell, self.scale) * self.scale,
                        origin: px,
                        scene: look.scene_tones(),
                        reveal: if dissolves { shown } else { 1.0 },
                    }),
                }
            })
            .collect()
    }

    /// The topmost panel under target pixel (x, y), and the button there.
    pub fn hit(&self, x: f32, y: f32) -> Option<Hit> {
        self.order().into_iter().rev().find_map(|i| {
            let p = &self.panels[i];
            let pl = p.placed?;
            let (lx, ly) = match pl.surface {
                Some(sp) => {
                    let (u, v) = surface::unproject_uv(&sp, pl.texture, self.viewport, x, y)?;
                    let tw = p.size.0 + 2.0 * p.margin;
                    let th = p.size.1 + 2.0 * p.margin;
                    (u * tw - p.margin, v * th - p.margin)
                }
                None => {
                    let r = pl.rect;
                    if x < r[0] || y < r[1] || x > r[0] + r[2] || y > r[1] + r[3] {
                        return None;
                    }
                    let k = p.size.0 / r[2];
                    ((x - r[0]) * k, (y - r[1]) * k)
                }
            };
            if lx < 0.0 || ly < 0.0 || lx > p.size.0 || ly > p.size.1 {
                return None;
            }
            if !p.shape_loops.is_empty() && !shape::contains(&p.shape_loops, lx, ly) {
                return None;
            }
            let on = |r: &[f32; 4]| lx >= r[0] && lx <= r[2] && ly >= r[1] && ly <= r[3];
            let button = p.buttons.iter().find(|(_, r)| on(r)).map(|(path, _)| path.clone());
            let map = p.maps.iter().find(|m| on(&m.rect)).map(|m| MapHit {
                path: m.path.clone(),
                at: [
                    (lx - m.rect[0]) / (m.rect[2] - m.rect[0]),
                    (ly - m.rect[1]) / (m.rect[3] - m.rect[1]),
                ],
                label: m.labels.iter().find(|(_, r)| on(r)).map(|(id, _)| *id),
            });
            Some(Hit {
                key: p.key.clone(),
                button,
                map,
            })
        })
    }

    /// The panels as JSON for headless checks: key, anchor, placement and content.
    pub fn tree(&self) -> serde_json::Value {
        serde_json::Value::Array(
            self.order()
                .into_iter()
                .map(|i| {
                    let p = &self.panels[i];
                    let on_target = |b: &[f32; 4]| {
                        let pl = p.placed?;
                        let k = pl.rect[2] / p.size.0.max(1e-3);
                        let [x, y] = [pl.rect[0], pl.rect[1]];
                        Some([x + b[0] * k, y + b[1] * k, x + b[2] * k, y + b[3] * k])
                    };
                    let buttons = p.buttons.iter().filter_map(|(path, r)| {
                        let rect = on_target(r)?;
                        Some(serde_json::json!({ "path": path, "rect": rect }))
                    });
                    let maps = p.maps.iter().filter_map(|m| {
                        let labels = m.labels.iter().filter_map(|(id, r)| {
                            let rect = on_target(r)?;
                            Some(serde_json::json!({ "id": id, "rect": rect }))
                        });
                        Some(serde_json::json!({
                            "path": m.path,
                            "rect": on_target(&m.rect)?,
                            "labels": labels.collect::<Vec<_>>(),
                        }))
                    });
                    serde_json::json!({
                        "key": p.key,
                        "anchor": p.anchor,
                        "rect": p.placed.map(|pl| pl.rect),
                        "occlusion_tested": p.placed.is_some_and(|pl| pl.depth.is_some()),
                        "shape": p.content.look.shape,
                        "surface": p.content.surface,
                        "title": p.content.title,
                        "body": p.content.body,
                        "buttons": p.buttons.iter().map(|(path, _)| path).collect::<Vec<_>>(),
                        "button_rects": buttons.collect::<Vec<_>>(),
                        "map_rects": maps.collect::<Vec<_>>(),
                    })
                })
                .collect(),
        )
    }
}

fn overlap_area(a: [f32; 4], b: [f32; 4]) -> f32 {
    let x0 = a[0].max(b[0]);
    let y0 = a[1].max(b[1]);
    let x1 = (a[0] + a[2]).min(b[0] + b[2]);
    let y1 = (a[1] + a[3]).min(b[1] + b[3]);
    (x1 - x0).max(0.0) * (y1 - y0).max(0.0)
}

/// Places a `size` panel next to world point `anchor`: right of and above it, flipped to stay
/// on screen; scaled down past `FULL_SIZE_DISTANCE`. The depth is taken a little in front of the
/// anchor so the anchor's own surface does not hide the panel.
pub fn place_world(
    view_proj: Mat4,
    eye: Vec3,
    anchor: Vec3,
    viewport: (f32, f32),
    size: (f32, f32),
    offset: f32,
) -> Option<Placed> {
    place_world_avoiding(view_proj, eye, anchor, viewport, size, offset, &[])
}

/// Like `place_world`, preferring a quadrant around the projected anchor that stays on screen and
/// avoids overlapping any rect in `docked`. Returns `None` when the anchor is behind the camera
/// or projects outside the viewport.
pub fn place_world_avoiding(
    view_proj: Mat4,
    eye: Vec3,
    anchor: Vec3,
    viewport: (f32, f32),
    size: (f32, f32),
    offset: f32,
    docked: &[[f32; 4]],
) -> Option<Placed> {
    let clip = view_proj * Vec4::from((anchor, 1.0));
    if clip.w <= 1e-3 {
        return None;
    }
    let (vw, vh) = viewport;
    let ax = (clip.x / clip.w + 1.0) * 0.5 * vw;
    let ay = (1.0 - clip.y / clip.w) * 0.5 * vh;
    if ax < 0.0 || ax > vw || ay < 0.0 || ay > vh {
        return None;
    }
    let to_eye = eye - anchor;
    let dist = to_eye.length();
    let s = (FULL_SIZE_DISTANCE / dist.max(1e-3)).clamp(MIN_SCALE, 1.0);
    let (w, h, off) = (size.0 * s, size.1 * s, offset * s);
    let candidates = [
        (ax + off, ay - off - h),
        (ax - off - w, ay - off - h),
        (ax + off, ay + off),
        (ax - off - w, ay + off),
    ];
    let max_x = (vw - w).max(0.0);
    let max_y = (vh - h).max(0.0);
    let mut best = (0.0f32, 0.0f32);
    let mut best_score = (true, true, f32::INFINITY, f32::INFINITY);
    for (cx, cy) in candidates {
        let rx = cx.clamp(0.0, max_x);
        let ry = cy.clamp(0.0, max_y);
        let shift = (rx - cx).abs() + (ry - cy).abs();
        let rect = [rx, ry, w, h];
        let overlap: f32 = docked.iter().map(|&d| overlap_area(rect, d)).sum();
        let score = (overlap > 0.0, shift > 0.0, overlap, shift);
        if score < best_score {
            best_score = score;
            best = (rx, ry);
        }
    }
    let (x, y) = best;
    let front = anchor + to_eye.normalize_or_zero() * (0.25 * dist).min(0.5);
    let fc = view_proj * Vec4::from((front, 1.0));
    Some(Placed {
        rect: [x, y, w, h],
        texture: [x, y, w, h],
        depth: Some(if fc.w > 1e-3 { fc.z / fc.w } else { 1.0 }),
        surface: None,
    })
}

pub(crate) fn draw_text(scene: &mut vello::Scene, base: Affine, layout: &Layout<[u8; 4]>, x: f32, y: f32, c: [u8; 4]) {
    let at = base * Affine::translate((x as f64, y as f64));
    for line in layout.lines() {
        for item in line.items() {
            let PositionedLayoutItem::GlyphRun(run) = item else {
                continue;
            };
            let r = run.run();
            scene
                .draw_glyphs(r.font())
                .font_size(r.font_size())
                .transform(at)
                // parley and vello use the same 2.14 fixed-point coordinates.
                .normalized_coords(bytemuck::cast_slice::<_, i16>(r.normalized_coords()))
                .brush(color(c))
                .draw(
                    Fill::NonZero,
                    run.positioned_glyphs().map(|g| vello::Glyph {
                        id: g.id,
                        x: g.x,
                        y: g.y,
                    }),
                );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn camera() -> (Mat4, Vec3) {
        let eye = Vec3::new(0.0, -10.0, 2.0);
        let view = glam::camera::rh::view::look_at_mat4(eye, Vec3::new(0.0, 0.0, 2.0), Vec3::Z);
        let proj = glam::camera::rh::proj::directx::perspective_infinite_reverse(50f32.to_radians(), 16.0 / 9.0, 0.1);
        (proj * view, eye)
    }

    #[test]
    fn world_panels_sit_above_right_of_the_anchor_and_flip_at_the_edges() {
        let (vp, eye) = camera();
        let vpx = (1600.0, 900.0);
        let p = place_world(vp, eye, Vec3::new(0.0, 0.0, 2.0), vpx, (200.0, 100.0), 16.0).unwrap();
        // The anchor projects to the centre; 10 m away keeps full size.
        assert_eq!(p.rect, [816.0, 334.0, 200.0, 100.0]);
        let d = p.depth.unwrap();
        assert!(d > 0.0 && d < 1.0);
        // Near the right edge the panel goes to the left of the anchor.
        let right = place_world(vp, eye, Vec3::new(6.5, 0.0, 2.0), vpx, (200.0, 100.0), 16.0).unwrap();
        assert!(right.rect[0] + right.rect[2] <= 1600.0);
        // Behind the camera: not placed.
        assert!(place_world(vp, eye, Vec3::new(0.0, -20.0, 2.0), vpx, (200.0, 100.0), 16.0).is_none());
        // Offscreen to the right: not placed.
        assert!(place_world(vp, eye, Vec3::new(50.0, 0.0, 2.0), vpx, (200.0, 100.0), 16.0).is_none());
        // Avoids a docked HUD panel occupying the default right-above quadrant.
        let docked = [[800.0, 300.0, 260.0, 160.0]];
        let avoided =
            place_world_avoiding(vp, eye, Vec3::new(0.0, 0.0, 2.0), vpx, (200.0, 100.0), 16.0, &docked).unwrap();
        assert_eq!(overlap_area(avoided.rect, docked[0]), 0.0);
    }

    #[test]
    fn far_world_panels_shrink_to_the_minimum_scale() {
        let (vp, eye) = camera();
        let far = place_world(
            vp,
            eye,
            Vec3::new(0.0, 14.0, 2.0),
            (1600.0, 900.0),
            (200.0, 100.0),
            16.0,
        )
        .unwrap();
        assert!((far.rect[2] - 200.0 * FULL_SIZE_DISTANCE / 24.0).abs() < 1e-3);
        let very_far = place_world(
            vp,
            eye,
            Vec3::new(0.0, 200.0, 2.0),
            (1600.0, 900.0),
            (200.0, 100.0),
            16.0,
        )
        .unwrap();
        assert_eq!(very_far.rect[2], 200.0 * MIN_SCALE);
    }

    #[test]
    fn springs_settle_on_the_target_without_overshoot() {
        let mut s = Spring {
            x: 0.0,
            v: 0.0,
            target: 100.0,
        };
        // Critically damped: monotone, close after one response time, at rest after three.
        let mut last = 0.0;
        for _ in 0..18 {
            s.step(1.0 / 60.0, 0.3);
            assert!(s.x >= last && s.x <= 100.0);
            last = s.x;
        }
        assert!(s.x > 95.0, "after 0.3 s: {}", s.x);
        while s.step(1.0 / 60.0, 0.3) {}
        assert_eq!((s.x, s.v), (100.0, 0.0));
    }

    fn field(label: &str, v: f64) -> Node {
        Node::new(Kind::Field {
            label: label.into(),
            value: Value::Number {
                value: Some(v),
                format: Format::default(),
            },
            color: None,
        })
    }

    #[test]
    fn layout_stacks_columns_spreads_rows_and_reports_buttons() {
        let mut fonts = Fonts::new();
        let look = Look::default();
        let values = HashMap::new();
        let mut paint = |body: &[Node]| {
            let mut scene = vello::Scene::new();
            widgets::paint(
                &mut fonts,
                &mut scene,
                Affine::IDENTITY,
                &look,
                body,
                0,
                &values,
                &HashMap::new(),
                None,
            )
        };
        let one = paint(&[field("A", 1.0)]);
        let three = paint(&[field("A", 1.0), field("B", 2.0), field("C", 3.0)]);
        // A column grows by one row and one gap per field; width keeps the minimum.
        assert_eq!(one.size.0, look.min_width);
        assert!(
            (three.size.1 - one.size.1 - 2.0 * (22.0 + look.gap)).abs() < 0.5,
            "{:?} {:?}",
            one.size,
            three.size
        );
        // A row of two gauges is about twice as wide as one gauge.
        let gauge = || {
            Node::new(Kind::Gauge {
                label: "G".into(),
                value: Some(1.0),
                min: 0.0,
                max: 2.0,
                format: Format::default(),
                color: None,
            })
        };
        let single = paint(&[gauge()]);
        let row = paint(&[Node::new(Kind::Row {
            children: vec![gauge(), gauge()],
        })]);
        assert!(row.size.0 > single.size.0.max(2.0 * 128.0) && row.size.1 == single.size.1);
        // A button inside a grid comes back with its path and a rect inside the panel.
        let out = paint(&[Node::new(Kind::Grid {
            columns: 2,
            children: vec![
                field("A", 1.0),
                Node::new(Kind::Button {
                    label: "Ack".into(),
                    active: true,
                    variant: None,
                    path: vec![0, 1],
                }),
            ],
        })]);
        let [(path, [x0, _, x1, y1])] = out.buttons.as_slice() else {
            panic!("{:?}", out.buttons)
        };
        assert_eq!(path, &[0, 1]);
        assert!(*x0 > out.size.0 / 2.0 - 1.0 && *x1 <= out.size.0 && *y1 <= out.size.1);
    }

    #[test]
    fn numbers_take_digits_from_the_target_and_clocks_count_mission_time() {
        let f = |unit: &str, digits: Option<u8>, clock: bool, time_of_day: bool| Format {
            unit: unit.into(),
            digits,
            clock,
            time_of_day,
        };
        assert_eq!(widgets::format_number(12.34, 12.0, &f("", None, false, false)), "12");
        assert_eq!(
            widgets::format_number(12.34, 12.5, &f("km", None, false, false)),
            "12.3 km"
        );
        assert_eq!(
            widgets::format_number(1.0, 1.0, &f("g", Some(2), false, false)),
            "1.00 g"
        );
        assert_eq!(
            widgets::format_number(-12.7, 0.0, &f("", None, true, false)),
            "T-00:00:12"
        );
        assert_eq!(
            widgets::format_number(3725.0, 0.0, &f("", None, true, false)),
            "T+01:02:05"
        );
        assert_eq!(
            widgets::format_number(86_400.0 + 3725.0, 0.0, &f("", None, false, true)),
            "01:02:05"
        );
        assert_eq!(
            widgets::format_number(-60.0, 0.0, &f("", None, false, true)),
            "23:59:00"
        );
    }

    #[test]
    fn curved_timeline_arc_stack_and_vector_layout_cleanly() {
        let mut fonts = Fonts::new();
        let look = Look {
            shape: Shape::Arch {
                rise: 40.0,
                edge: ArchEdge::Top,
                shoulder: 0.12,
            },
            ..Look::default()
        };
        let values = HashMap::new();
        let mut paint = |body: &[Node]| {
            let mut scene = vello::Scene::new();
            widgets::paint(
                &mut fonts,
                &mut scene,
                Affine::IDENTITY,
                &look,
                body,
                0,
                &values,
                &HashMap::new(),
                None,
            )
        };
        let flat = paint(&[Node::new(Kind::Timeline {
            now: Some(60.0),
            events: vec![(0.0, "Liftoff".into()), (150.0, "MECO".into())],
            window: None,
            curve: 0.0,
        })]);
        let curved = paint(&[Node::new(Kind::Timeline {
            now: Some(60.0),
            events: vec![(0.0, "Liftoff".into()), (150.0, "MECO".into())],
            window: None,
            curve: 36.0,
        })]);
        assert!((curved.size.1 - flat.size.1 - 36.0).abs() < 1.0);

        // Arc lifts the centre button higher than the outer buttons.
        let btn = |label: &str, path: Vec<usize>| {
            Node::new(Kind::Button {
                label: label.into(),
                active: false,
                variant: None,
                path,
            })
        };
        let arc_out = paint(&[Node::new(Kind::Arc {
            curve: 30.0,
            children: vec![btn("L", vec![0]), btn("C", vec![1]), btn("R", vec![2])],
        })]);
        assert_eq!(arc_out.buttons.len(), 3);
        let y_left = arc_out.buttons[0].1[1];
        let y_mid = arc_out.buttons[1].1[1];
        let y_right = arc_out.buttons[2].1[1];
        assert!(y_mid < y_left - 10.0 && (y_left - y_right).abs() < 1.0);

        // Stack overlays vector and text inside one shared footprint.
        let stacked = paint(&[Node::new(Kind::Stack {
            children: vec![
                Node {
                    kind: Kind::Vector {
                        layers: vec![VectorLayer {
                            d: "M 0,1 Q 0.5,0 1,1".into(),
                            fill: None,
                            stroke: Some([255, 255, 255, 200]),
                            stroke_width: 1.5,
                        }],
                        view_box: [0.0, 0.0, 1.0, 1.0],
                    },
                    boxed: Boxed {
                        width: Some(200.0),
                        height: Some(50.0),
                        ..Default::default()
                    },
                },
                Node::new(Kind::Text {
                    text: "T+00:01:00".into(),
                    size: Size::Large,
                    color: None,
                }),
            ],
        })]);
        assert!(stacked.size.0 >= 200.0 && stacked.size.1 < 90.0);
    }

    #[test]
    fn every_look_lays_out_a_choice_as_equal_joined_buttons() {
        let mut fonts = Fonts::new();
        let values = HashMap::new();
        let body = [Node::new(Kind::Choice {
            options: vec!["Auto".into(), "Hold".into(), "Maintenance".into()],
            selected: Some(1),
            path: vec![4],
        })];
        let dither = Dither {
            cell: 2.0,
            fills: true,
            background: true,
            scene: None,
            reveal: true,
        };
        let dithered = Look {
            dither: Some(dither),
            ..Look::default()
        };
        let material = Look {
            material: Some(Material::from_seed([77, 190, 238, 255], true)),
            ..Look::default()
        };
        let ramp = Look {
            ramp: vec![[31, 163, 154, 255], [242, 230, 90, 255]],
            ..Look::default()
        };
        let device = Look {
            device: Some(Device {
                finish: Finish::Brushed,
                screws: true,
            }),
            ..Look::default()
        };
        for (look, gap, height) in [
            (Look::default(), 6.0, 28.0),
            (dithered, 6.0, 28.0),
            (ramp, 6.0, 28.0),
            (device, 4.0, 34.0),
            (material, 2.0, 40.0),
        ] {
            let mut scene = vello::Scene::new();
            let hot = Some((vec![4, 2], true));
            let out = widgets::paint(
                &mut fonts,
                &mut scene,
                Affine::IDENTITY,
                &look,
                &body,
                0,
                &values,
                &HashMap::new(),
                hot,
            );
            let paths: Vec<_> = out.buttons.iter().map(|b| b.0.clone()).collect();
            assert_eq!(paths, [vec![4, 0], vec![4, 1], vec![4, 2]]);
            let r: Vec<[f32; 4]> = out.buttons.iter().map(|b| b.1).collect();
            assert!((r[0][2] - r[0][0] - (r[2][2] - r[2][0])).abs() < 0.01);
            assert!((r[1][0] - r[0][2] - gap).abs() < 0.01);
            assert_eq!(r[0][3] - r[0][1], height);
            assert!(r[2][2] <= out.size.0 - look.padding + 0.01);
            // `has_hover` decides on repaints, so it has to agree with what the painters draw, for a
            // selected and another option.
            for option in [1, 2] {
                let mut drawn = |hot| {
                    let mut scene = vello::Scene::new();
                    widgets::paint(
                        &mut fonts,
                        &mut scene,
                        Affine::IDENTITY,
                        &look,
                        &body,
                        0,
                        &values,
                        &HashMap::new(),
                        hot,
                    );
                    let e = scene.encoding();
                    (
                        e.draw_tags.len(),
                        e.draw_data.clone(),
                        e.path_data.clone(),
                        format!("{:?}", e.resources.color_stops),
                    )
                };
                let [idle, over, down] =
                    [None, Some((vec![4, option], false)), Some((vec![4, option], true))].map(&mut drawn);
                assert_eq!(idle != over, look.has_hover(), "option {option} of {look:?}");
                assert_eq!(idle != down, look.has_hover(), "option {option} of {look:?}");
            }
        }
    }

    #[test]
    fn a_map_takes_its_size_and_leaves_out_names_that_would_cover_others() {
        let label = |id, at, hot| MapLabel {
            id,
            text: format!("Hall {id}"),
            at,
            hot,
        };
        let shown = |hot: usize| {
            let labels = [(3, [0.5, 0.5]), (4, [0.52, 0.52]), (5, [0.2, 0.8]), (6, [0.5, 0.01])];
            let body = [Node {
                boxed: Boxed {
                    width: Some(300.0),
                    height: Some(200.0),
                    ..Default::default()
                },
                ..Node::new(Kind::Map(MapFace {
                    path: vec![2],
                    labels: labels.map(|(id, at)| label(id, at, id == hot)).to_vec(),
                    ..Default::default()
                }))
            }];
            let pixels = vello::peniko::ImageData {
                data: vec![0; 600 * 400 * 4].into(),
                format: vello::peniko::ImageFormat::Rgba8,
                alpha_type: vello::peniko::ImageAlphaType::AlphaPremultiplied,
                width: 600,
                height: 400,
            };
            let pictures = HashMap::from([(vec![2], pixels)]);
            let (mut fonts, mut scene) = (Fonts::new(), vello::Scene::new());
            let look = Look::default();
            let none = HashMap::new();
            let out = widgets::paint(
                &mut fonts,
                &mut scene,
                Affine::IDENTITY,
                &look,
                &body,
                0,
                &none,
                &pictures,
                None,
            );
            let map = out.maps.into_iter().next().unwrap();
            assert_eq!(map.path, [2]);
            let [x0, y0, x1, y1] = map.rect;
            assert_eq!([x1 - x0, y1 - y0], [300.0, 200.0]);
            // Names stand above their place.
            assert!(
                map.labels
                    .iter()
                    .all(|(_, r)| r[0] >= x0 && r[1] >= y0 && r[2] <= x1 && r[3] <= y1)
            );
            map.labels.iter().map(|(id, _)| *id).collect::<Vec<_>>()
        };
        // Hall 4 would cover hall 3, and hall 6 would leave the map.
        assert_eq!(shown(0), [3, 5]);
        assert_eq!(shown(4), [4, 5]);
    }

    #[test]
    fn dithered_panels_are_drawn_texel_on_pixel() {
        // Centered in an odd width, and at a scale that leaves a fractional size.
        for (rect, m) in [([612.5, 16.0, 376.0, 297.0], 1.0), ([100.3, 7.75, 470.6, 371.25], 2.0)] {
            let (moved, texture) = on_pixels(rect, m);
            assert!(texture.iter().all(|v| v.fract() == 0.0), "{texture:?}");
            assert!((moved[0] - rect[0]).abs() <= 0.5 && (moved[1] - rect[1]).abs() <= 0.5);
            assert_eq!([moved[0] - texture[0], moved[1] - texture[1]], [m, m]);
            assert_eq!([moved[2], moved[3]], [rect[2], rect[3]]);
        }
    }

    #[test]
    fn a_dithered_backdrop_needs_a_translucent_panel_without_glass() {
        let tones = Tones {
            dark: [0, 0, 0, 255],
            light: [90, 90, 90, 255],
            levels: 3,
        };
        let mut look = Look {
            background: Background::Gradient(vec![[0, 0, 0, 255], [0, 0, 0, 100]]),
            dither: Some(Dither {
                cell: 2.0,
                fills: true,
                background: true,
                scene: Some(tones),
                reveal: true,
            }),
            ..Look::default()
        };
        assert_eq!(look.scene_tones(), Some(tones));
        look.background = Background::Solid([0, 0, 0, 255]);
        assert!(look.scene_tones().is_none() && !look.has_backdrop());
        look.background = Background::None;
        assert!(look.has_backdrop());
    }
}
