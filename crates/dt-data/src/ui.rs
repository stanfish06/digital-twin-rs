//! The document a runtime sends viewers: bindings, panels, scene overlays, rules and a theme.
//!
//! Panels and scene overlays read signals the same way bindings do: external streams and values
//! that components write (a button's `set` or `toggle`) live in one `Store`, so a widget, a
//! count, an overlay or a binding can show either. This module holds the document schema and the
//! store lookups; the viewer turns specs into drawable `dt_ui` nodes and renderer paths.

use crate::binding::{Binding, Mapping, Selector};
use crate::event::Event;
use crate::map::MapSpec;
use crate::signal::{Catalog, History, Quality, Sample, SignalId, Store};
use crate::view::{BackTo, CameraSpec, SceneLink, TransitionSpec, ViewLink, ViewSpec};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;

/// The control-plane document: what drives the scene, which panels and overlays exist, what
/// events do, and the default panel style.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Document {
    #[serde(default)]
    pub bindings: Vec<Binding>,
    #[serde(default)]
    pub panels: Vec<PanelSpec>,
    #[serde(default)]
    pub rules: Vec<Rule>,
    /// Paths, trails and markers drawn in the scene (record D27).
    #[serde(default)]
    pub scene: Vec<SceneSpec>,
    /// Part motions (record D31).
    #[serde(default)]
    pub motions: Vec<crate::MotionSpec>,
    /// Simulation entries (record D17).
    #[serde(default)]
    pub sim: Vec<crate::SimSpec>,
    /// Scanned point clouds in the scene (record D45).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub scans: Vec<crate::ScanSpec>,
    /// Trained Gaussian splats in the scene (record D9).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub splats: Vec<crate::SplatSpec>,
    /// Parts to look through, such as walls (record D56).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub see_through: Vec<crate::SeeThroughSpec>,
    /// Where the camera starts (record D55). A new document moves the camera only when this changed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub camera: Option<CameraSpec>,
    /// Named views next to those of the scene file; one of the same name goes first.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub views: Vec<ViewSpec>,
    /// How this scene gives way to another one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub transition: Option<TransitionSpec>,
    /// Style every panel starts from; a panel's `style` overrides it field by field.
    #[serde(default)]
    pub theme: PanelStyle,
    /// Groups over the model's parts and groups (record D33). A runtime with a model checks them
    /// when the document loads; viewers ignore them.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub groups: Vec<crate::model::GroupSpec>,
    /// Rigid bodies the runtime simulates, and its rules on their contacts (record D35).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub physics: Option<crate::PhysicsSpec>,
}

impl Document {
    /// The document's motions, then those that place dynamic bodies at the poses the runtime
    /// writes: what viewers evaluate.
    pub fn all_motions(&self) -> Vec<crate::MotionSpec> {
        let mut m = self.motions.clone();
        if let Some(p) = &self.physics {
            m.extend(p.pose_motions());
        }
        m
    }
}

/// A panel template. Titles, labels, texts and signal paths are templates: `{part}` is the
/// subject's PartId, `{family}` its mesh family and `{n}` its position among its family's parts
/// (the same `{n}` a family binding uses).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PanelSpec {
    pub id: String,
    #[serde(default)]
    pub place: Place,
    #[serde(default)]
    pub title: String,
    /// Where the subject part comes from.
    #[serde(default)]
    pub subject: SubjectFrom,
    /// Open when the document loads. Defaults to true for HUD panels and for world panels with
    /// `at`.
    #[serde(default)]
    pub open: Option<bool>,
    /// A world panel's anchor when it is not opened by an event; coordinates may be signals,
    /// so the panel follows a moving point.
    #[serde(default)]
    pub at: Option<[Coord; 3]>,
    /// Shorthand for a `body` that is one column of these nodes.
    #[serde(default)]
    pub rows: Vec<Node>,
    /// The panel's node tree, laid out under the title (record D26).
    #[serde(default)]
    pub body: Option<Node>,
    #[serde(default)]
    pub style: PanelStyle,
    /// Optional 3D curved or perspective surface projection for the panel.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub surface: Option<SurfaceSpec>,
}

impl PanelSpec {
    pub fn opens_at_load(&self) -> bool {
        self.open
            .unwrap_or(matches!(self.place, Place::Hud(_)) || self.at.is_some())
    }

    /// The nodes under the title: `body` and then `rows`.
    pub fn nodes(&self) -> impl Iterator<Item = &Node> {
        self.body.iter().chain(&self.rows)
    }

    /// The node at `path` (child indices from `nodes()`), for buttons.
    pub fn node_at(&self, path: &[usize]) -> Option<&Node> {
        let (first, rest) = path.split_first()?;
        let mut node = self.nodes().nth(*first)?;
        for &i in rest {
            node = node.children()?.get(i)?;
        }
        Some(node)
    }

    /// Label and actions of what a click at `path` presses: a button, or an option of a choice
    /// (the choice's path followed by the option's index).
    pub fn pressed(&self, path: &[usize]) -> Option<(String, Vec<Action>)> {
        if let Some(Node::Button { button, actions, .. }) = self.node_at(path) {
            return Some((button.clone(), actions.clone()));
        }
        let (&i, parent) = path.split_last()?;
        let Node::Choice { choice, options, .. } = self.node_at(parent)? else {
            return None;
        };
        let (value, label) = options.get(i)?;
        Some((
            label.clone(),
            vec![Action::Set {
                signal: choice.clone(),
                value: *value,
            }],
        ))
    }
}

/// A world panel floats next to a point in the scene; a HUD panel is docked to the screen.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Place {
    #[default]
    World,
    Hud(Dock),
}

/// Where a HUD panel sits: a corner, the middle of an edge, or the centre.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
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

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SubjectFrom {
    /// The part of the event that opened the panel.
    #[default]
    Event,
    /// The selected part, following the selection.
    Selection,
}

/// A number or the latest value of a signal (a template).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum Coord {
    Number(f64),
    Signal(String),
}

/// A color, or a vertical gradient from the first color at the top to the last at the bottom.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum Paint {
    Solid(String),
    Gradient(Vec<String>),
}

/// A named look: defaults for the fields a style leaves unset (record D36).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Preset {
    /// Material Design 3: opaque tonal surface, colors derived from `seed`, Material widgets.
    Material,
    /// Two-tone ordered dither on near-black.
    Dither,
    /// Fills that run through `ramp` with the value, on a dark green gradient.
    Gradient,
    /// A physical instrument: brushed metal plate, dials with needles, screens, lamps and keys.
    Device,
}

/// A panel that looks like a physical instrument. A solid `background` colors its plate.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct DeviceSpec {
    /// Surface of the plate, brushed by default.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub finish: Option<Finish>,
    /// Screws in the corners, on by default; they need a `padding` of 18 or more.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub screws: Option<bool>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Finish {
    /// Metal with horizontal brush marks.
    Brushed,
    /// Matte powder coat.
    Painted,
}

/// Light or dark Material colors.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Mode {
    #[default]
    Dark,
    Light,
}

/// Ordered dither of a panel; `{}` dithers everything it can. Lengths are logical pixels.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct DitherSpec {
    /// Side of a cell, 2 by default.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cell: Option<f32>,
    /// Chart areas, bars, gauge arcs and buttons; on by default.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fills: Option<bool>,
    /// A gradient `background` steps between its colors by cell; on by default.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub background: Option<bool>,
    /// The scene behind a translucent panel in `levels` tones between `tones`, instead of blur;
    /// on by default. Glass takes precedence.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub scene: Option<bool>,
    /// Darkest and lightest tone of the scene.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tones: Option<[String; 2]>,
    /// Number of tones, 3 by default, at least 2.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub levels: Option<u32>,
    /// The panel opens cell by cell over `fade` seconds instead of fading; on by default.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reveal: Option<bool>,
}

/// Panel look and effects. Every field is optional so a panel style can override the theme
/// field by field (`PanelStyle::layered`). Lengths are logical pixels.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct PanelStyle {
    /// Look whose defaults fill the fields left unset here. A panel's `preset` replaces the
    /// theme's fields too, except `seed` and `mode`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub preset: Option<Preset>,
    /// Color the Material scheme is derived from.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub seed: Option<String>,
    /// Material colors for a dark or a light panel; dark by default.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mode: Option<Mode>,
    /// Background color or gradient; `"none"` for no background.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub background: Option<Paint>,
    /// Hairline border color.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub border: Option<String>,
    /// Color of gauges, charts, tapes and bars without a color map.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub accent: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub radius: Option<f32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub padding: Option<f32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub gap: Option<f32>,
    /// Blur radius of the scene behind the panel (frosted glass); 0 for none.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub blur: Option<f32>,
    /// Halo radius around bright content; 0 for none.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub glow: Option<f32>,
    /// Halo strength, 0 to 1.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub glow_strength: Option<f32>,
    /// Seconds numbers and needles take to settle on a new value (a critically damped spring);
    /// 0 jumps.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub spring: Option<f32>,
    /// Seconds a panel takes to fade in when it opens.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fade: Option<f32>,
    /// Monospaced digits for values.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mono: Option<bool>,
    /// Liquid glass instead of `background`, `border` and `blur` (D29). A panel's `glass`
    /// replaces the theme's whole; `{}` is the dark card.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub glass: Option<GlassSpec>,
    /// Outer panel silhouette; absent uses a rounded rectangle with `radius`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub shape: Option<ShapeSpec>,
    /// Physical instrument look. A panel's `device` replaces the theme's whole.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub device: Option<DeviceSpec>,
    /// Colors, low to high, that gauges, bars, chart lines and the pressed button run through. The
    /// color at a value tells its level; widgets with `colors` keep them. Material, device and
    /// dithered fills do not use it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ramp: Option<Vec<String>>,
    /// Ordered dither of fills, background, backdrop and opening. A panel's `dither` replaces
    /// the theme's whole.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub dither: Option<DitherSpec>,
}

/// Which edge(s) of a panel an `Arch` bows along.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ArchEdge {
    #[default]
    Top,
    Bottom,
    Both,
    Left,
    Right,
}

fn default_chamfer() -> f32 {
    14.0
}

/// Outer silhouette of a panel. Coordinates of `Polygon` and `Path` map from `view_box`
/// (default `[0, 0, 1, 1]`) onto the laid-out panel box `(w, h)`.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ShapeSpec {
    #[default]
    Rect,
    /// Capsule / stadium (`radius = min(w, h) / 2`).
    Pill,
    /// 45-degree beveled corners: uniform `cut` or per-corner `[tl, tr, br, bl]` in logical px.
    Chamfer {
        #[serde(default = "default_chamfer")]
        cut: f32,
        #[serde(default)]
        corners: Option<[f32; 4]>,
    },
    /// Parabolic / arched silhouette. Positive `rise` bows outward; negative cuts inward.
    /// `shoulder` in `[0, 0.45]` keeps flat outer wings before the central dome rises.
    Arch {
        rise: f32,
        #[serde(default)]
        edge: ArchEdge,
        #[serde(default)]
        shoulder: f32,
    },
    /// Closed polygon in normalized `[0..1, 0..1]` panel coordinates with optional vertex fillet.
    Polygon {
        points: Vec<[f32; 2]>,
        #[serde(default)]
        radius: Option<f32>,
    },
    /// Arbitrary SVG path (`M/L/Q/C/A/Z`) mapped from `view_box` (default `[0, 0, 1, 1]`).
    Path {
        d: String,
        #[serde(default)]
        view_box: Option<[f32; 4]>,
    },
}

fn default_surface_fov() -> f32 {
    45.0
}

/// 3D curved or perspective projection of a panel.
///
/// On a `Hud` panel, the panel bends and tilts in perspective around its docked position. On a
/// `World` panel with `world_size`, it becomes a true 3D curved/planar surface in world space
/// (meters), depth-tested per pixel against scene geometry and ray-hit-tested.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct SurfaceSpec {
    /// Horizontal cylindrical wrap angle in degrees (positive curves concave around viewer).
    pub bend: f32,
    /// Vertical parabolic/cylindrical bend angle in degrees.
    pub curve_y: f32,
    /// Tilt about horizontal X axis in degrees (negative leans the top away from viewer).
    pub pitch: f32,
    /// Turn about vertical Y axis in degrees (positive turns right edge away).
    pub yaw: f32,
    /// Perspective vertical FOV in degrees for screen-docked 3D surfaces.
    pub fov: f32,
    /// Tessellation `[cols, rows]`; `None` picks `[32, 8]` when curved and `[1, 1]` when planar.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub segments: Option<[u32; 2]>,
    /// World-space `[width, height]` in meters for true 3D world surfaces (`Place::World`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub world_size: Option<[f32; 2]>,
    /// World-space orientation `[yaw, pitch, roll]` in degrees (Z-up); `None` faces the camera.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rotation: Option<[f32; 3]>,
}

impl Default for SurfaceSpec {
    fn default() -> Self {
        Self {
            bend: 0.0,
            curve_y: 0.0,
            pitch: 0.0,
            yaw: 0.0,
            fov: default_surface_fov(),
            segments: None,
            world_size: None,
            rotation: None,
        }
    }
}

/// How liquid glass bends what is behind it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GlassKind {
    /// Frosted card: the rim pulls the scene towards the centre under a tint.
    #[default]
    Card,
    /// Clear lens: a bevel bends the scene, splits its colours and catches a rim light.
    Lens,
}

/// Liquid glass of a panel; unset fields take the defaults of `kind` (see `GlassSpec::resolved`).
/// Lengths are logical pixels.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct GlassSpec {
    pub kind: GlassKind,
    /// Tint colour, and how much of the glass it covers (0 to 1).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tint: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cover: Option<f32>,
    /// Blur of the scene behind, like CSS `blur()`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub frost: Option<f32>,
    /// Colour intensity of what shows through; 1 keeps it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub saturation: Option<f32>,
    /// Push of the scene at the rim.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub refraction: Option<f32>,
    /// Card: share of half the shorter side the bend reaches in. Lens: bevel width.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub depth: Option<f32>,
    /// Bend falloff exponent: higher keeps the bend nearer the rim.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub curve: Option<f32>,
    /// Colour split along the bend.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub dispersion: Option<f32>,
    /// Line just inside the rim (colour with alpha) and its width.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub line: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub line_width: Option<f32>,
    /// Outline on the very edge and its width.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub outline: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub outline_width: Option<f32>,
    /// Lens rim light, inner shading, top reflection and caustic; 0 for none.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub light: Option<f32>,
    /// Drop shadow opacity (0 for none), softness and downward offset.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub shadow: Option<f32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub shadow_blur: Option<f32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub shadow_offset: Option<f32>,
}

/// A `GlassSpec` with every field set.
#[derive(Clone, Debug, PartialEq)]
pub struct GlassLook {
    pub kind: GlassKind,
    pub tint: String,
    pub cover: f32,
    pub frost: f32,
    pub saturation: f32,
    pub refraction: f32,
    pub depth: f32,
    pub curve: f32,
    pub dispersion: f32,
    pub line: String,
    pub line_width: f32,
    pub outline: String,
    pub outline_width: f32,
    pub light: f32,
    pub shadow: f32,
    pub shadow_blur: f32,
    pub shadow_offset: f32,
}

impl GlassSpec {
    /// Unset fields from the kind's defaults. Card: the dark GlassCard of the reference kit
    /// (a 62% #282828 tint, 3 px frost, 1.5 times the saturation, a white line at 45% and a
    /// black outline at 17%, the rim bend reaching 0.7 of the half size with a curve of 12).
    /// Lens: its clear slider lens (no tint, a light frost, colour split, rim light).
    pub fn resolved(&self) -> GlassLook {
        let card = self.kind == GlassKind::Card;
        let pick = |v: Option<f32>, c: f32, l: f32| v.unwrap_or(if card { c } else { l });
        let text =
            |v: &Option<String>, c: &str, l: &str| v.clone().unwrap_or_else(|| (if card { c } else { l }).to_owned());
        GlassLook {
            kind: self.kind,
            tint: text(&self.tint, "#282828", "#FFFFFF"),
            cover: pick(self.cover, 0.62, 0.0),
            frost: pick(self.frost, 3.0, 0.6),
            saturation: pick(self.saturation, 1.5, 1.1),
            refraction: pick(self.refraction, 40.0, 18.0),
            depth: pick(self.depth, 0.7, 20.0),
            curve: pick(self.curve, 12.0, 2.0),
            dispersion: pick(self.dispersion, 0.0, 0.12),
            line: text(&self.line, "#FFFFFF73", "#FFFFFF00"),
            line_width: pick(self.line_width, 0.95, 0.0),
            outline: text(&self.outline, "#0000002B", "#00000000"),
            outline_width: pick(self.outline_width, 0.1, 0.0),
            light: pick(self.light, 0.0, 0.55),
            shadow: pick(self.shadow, 0.16, 0.12),
            shadow_blur: pick(self.shadow_blur, 36.0, 24.0),
            shadow_offset: pick(self.shadow_offset, 16.0, 12.0),
        }
    }
}

impl Preset {
    /// The preset's fields. Material leaves its colors unset: they come from `seed` and `mode`.
    pub fn style(self) -> PanelStyle {
        match self {
            // A medium-corner card on the 4 px grid.
            Preset::Material => PanelStyle {
                radius: Some(12.0),
                padding: Some(16.0),
                gap: Some(8.0),
                spring: Some(0.3),
                fade: Some(0.2),
                ..Default::default()
            },
            Preset::Dither => PanelStyle {
                background: Some(Paint::Gradient(vec!["#0D0F0F".into(), "#0D0F0F30".into()])),
                border: Some("#E6E8E340".into()),
                accent: Some("#E6E8E3".into()),
                text: Some("#F2F3EF".into()),
                label: Some("#A9AFAA".into()),
                radius: Some(2.0),
                padding: Some(14.0),
                gap: Some(8.0),
                spring: Some(0.3),
                fade: Some(0.35),
                dither: Some(DitherSpec {
                    tones: Some(["#0D0F0F".into(), "#3A413E".into()]),
                    ..Default::default()
                }),
                ..Default::default()
            },
            // Aluminum with dark engraving; screens and lit keys in the pale green of vacuum
            // fluorescent displays, which no status color uses.
            Preset::Device => PanelStyle {
                device: Some(DeviceSpec::default()),
                background: Some(Paint::Solid("#B9BDBF".into())),
                accent: Some("#7DF2C6".into()),
                text: Some("#17191A".into()),
                label: Some("#23282A".into()),
                radius: Some(10.0),
                padding: Some(24.0),
                gap: Some(10.0),
                spring: Some(0.3),
                fade: Some(0.2),
                ..Default::default()
            },
            // The ramp gets lighter with the value, so it also reads without color vision.
            Preset::Gradient => PanelStyle {
                background: Some(Paint::Gradient(vec!["#14403B".into(), "#0C1A1C".into()])),
                ramp: Some(["#1FA39A", "#7FD069", "#F2E65A"].map(String::from).to_vec()),
                accent: Some("#7FD069".into()),
                text: Some("#F1F5F3".into()),
                label: Some("#A9BDB7".into()),
                radius: Some(16.0),
                padding: Some(16.0),
                gap: Some(8.0),
                spring: Some(0.3),
                fade: Some(0.2),
                ..Default::default()
            },
        }
    }
}

impl PanelStyle {
    /// A panel's style over the document's `theme` and the preset either names. A preset on the
    /// panel leaves the theme's look behind, so a Material panel does not inherit a glass theme.
    pub fn layered(&self, theme: &PanelStyle) -> PanelStyle {
        let own = match self.preset {
            Some(_) => PanelStyle {
                seed: self.seed.clone().or_else(|| theme.seed.clone()),
                mode: self.mode.or(theme.mode),
                ..self.clone()
            },
            None => self.over(theme),
        };
        match own.preset {
            Some(p) => own.over(&p.style()),
            None => own,
        }
    }

    /// `self` with unset fields taken from `base`.
    pub fn over(&self, base: &PanelStyle) -> PanelStyle {
        macro_rules! pick {
            ($($f:ident),*) => { PanelStyle { $($f: self.$f.clone().or_else(|| base.$f.clone()),)* } };
        }
        pick!(
            preset,
            seed,
            mode,
            background,
            border,
            accent,
            text,
            label,
            radius,
            padding,
            gap,
            blur,
            glow,
            glow_strength,
            spring,
            fade,
            mono,
            glass,
            shape,
            device,
            ramp,
            dither
        )
    }
}

/// Layout properties every node takes, in logical pixels.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct BoxSpec {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub gap: Option<f32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub padding: Option<f32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub width: Option<f32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub height: Option<f32>,
    /// Share of the free space along the parent's main axis.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub grow: Option<f32>,
    /// Alignment of children across the main axis.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub align: Option<Align>,
    /// Distribution of children along the main axis.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub justify: Option<Justify>,
    /// Post-layout translation `[dx, dy]` in logical px (useful inside `stack` or curved layouts).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub offset: Option<[f32; 2]>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Align {
    Start,
    Center,
    End,
    Stretch,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Justify {
    Start,
    Center,
    End,
    Between,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TextSize {
    Small,
    #[default]
    Medium,
    Large,
    Huge,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NumberFormat {
    #[default]
    Number,
    /// Seconds as a mission clock: `T-00:01:05`, `T+00:02:30`.
    Clock,
    /// Seconds since midnight as `HH:MM:SS` (wrapped to 24 hours).
    TimeOfDay,
}

/// One chart series: a signal path, or a path with a color and a legend label.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum SeriesSpec {
    Path(String),
    Styled {
        signal: String,
        #[serde(default)]
        color: Option<String>,
        #[serde(default)]
        label: String,
    },
}

impl SeriesSpec {
    pub fn signal(&self) -> &str {
        match self {
            SeriesSpec::Path(p) | SeriesSpec::Styled { signal: p, .. } => p,
        }
    }
}

/// One vector path layer inside `Node::Vector`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct VectorLayer {
    pub d: String,
    #[serde(default)]
    pub fill: Option<String>,
    #[serde(default)]
    pub stroke: Option<String>,
    #[serde(default)]
    pub stroke_width: Option<f32>,
}

/// Single SVG path string or multiple styled vector layers.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum VectorSpec {
    Single(String),
    Layers(Vec<VectorLayer>),
}

/// A node of a panel: a container or a widget. Each variant is told apart by its one required
/// key (`row`, `gauge`, `signal`, ...); the shared `BoxSpec` keys sit next to it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum Node {
    /// Children side by side.
    Row {
        row: Vec<Node>,
        #[serde(flatten)]
        boxed: BoxSpec,
    },
    /// Children stacked.
    Column {
        column: Vec<Node>,
        #[serde(flatten)]
        boxed: BoxSpec,
    },
    /// Children in `columns` equal columns.
    Grid {
        grid: Vec<Node>,
        columns: u16,
        #[serde(flatten)]
        boxed: BoxSpec,
    },
    /// Children layered on top of each other (aligned inside the container, shifted by `offset`).
    Stack {
        stack: Vec<Node>,
        #[serde(flatten)]
        boxed: BoxSpec,
    },
    /// Children arranged horizontally along a parabolic arc (`curve` logical px rise at centre).
    Arc {
        arc: Vec<Node>,
        #[serde(default)]
        curve: f32,
        #[serde(flatten)]
        boxed: BoxSpec,
    },
    /// A large number with a label and unit.
    Readout {
        readout: String,
        #[serde(default)]
        label: String,
        #[serde(default)]
        unit: String,
        #[serde(default)]
        digits: Option<u8>,
        #[serde(default)]
        states: Vec<(f64, String)>,
        #[serde(default)]
        colors: Option<Mapping>,
        #[serde(default)]
        size: TextSize,
        #[serde(default)]
        format: NumberFormat,
        #[serde(flatten)]
        boxed: BoxSpec,
    },
    /// An arc gauge from `min` to `max` with the value in the middle.
    Gauge {
        gauge: String,
        #[serde(default)]
        label: String,
        #[serde(default)]
        unit: String,
        #[serde(default)]
        digits: Option<u8>,
        min: f64,
        max: f64,
        #[serde(default)]
        colors: Option<Mapping>,
        #[serde(flatten)]
        boxed: BoxSpec,
    },
    /// A vertical scale that moves under a fixed pointer; `span` is the visible range and
    /// `step` the tick spacing.
    Tape {
        tape: String,
        #[serde(default)]
        label: String,
        #[serde(default)]
        unit: String,
        #[serde(default)]
        digits: Option<u8>,
        span: f64,
        step: f64,
        #[serde(flatten)]
        boxed: BoxSpec,
    },
    /// A horizontal fill from `min` to `max`.
    Bar {
        bar: String,
        #[serde(default)]
        label: String,
        #[serde(default)]
        unit: String,
        #[serde(default)]
        digits: Option<u8>,
        min: f64,
        max: f64,
        #[serde(default)]
        colors: Option<Mapping>,
        #[serde(flatten)]
        boxed: BoxSpec,
    },
    /// Line chart of the last `window` seconds of each series, or of the last `window` units of
    /// signal `x` (a mission clock, a distance). Axis limits default to the data.
    Chart {
        chart: Vec<SeriesSpec>,
        #[serde(default = "default_window")]
        window: f64,
        #[serde(default)]
        x: Option<String>,
        #[serde(default)]
        min: Option<f64>,
        #[serde(default)]
        max: Option<f64>,
        #[serde(default)]
        label: String,
        #[serde(default)]
        unit: String,
        /// Fill under the first series with a fading gradient.
        #[serde(default)]
        fill: bool,
        #[serde(flatten)]
        boxed: BoxSpec,
    },
    /// Events on a time axis; signal `timeline` is the current time in seconds. `window` is the
    /// visible (before, after) seconds around it. Non-zero `curve` arches the axis parabolically.
    Timeline {
        timeline: String,
        events: Vec<(f64, String)>,
        #[serde(default)]
        window: Option<(f64, f64)>,
        #[serde(default)]
        curve: f32,
        #[serde(flatten)]
        boxed: BoxSpec,
    },
    /// Custom 2D SVG vector graphic drawn via vello, mapped from `view_box` (default `[0, 0, 1, 1]`).
    Vector {
        vector: VectorSpec,
        #[serde(default)]
        view_box: Option<[f32; 4]>,
        #[serde(default)]
        fill: Option<String>,
        #[serde(default)]
        stroke: Option<String>,
        #[serde(default)]
        stroke_width: Option<f32>,
        #[serde(flatten)]
        boxed: BoxSpec,
    },
    /// A status dot and a label, with the named state on the right.
    Status {
        status: String,
        label: String,
        #[serde(default)]
        states: Vec<(f64, String)>,
        #[serde(default)]
        colors: Option<Mapping>,
        #[serde(flatten)]
        boxed: BoxSpec,
    },
    /// A label and the latest value of a signal. `states` names values
    /// (`[[0, "Closed"], [1, "Open"]]`); `colors` colors the value like a color binding.
    Signal {
        label: String,
        signal: String,
        #[serde(default)]
        unit: String,
        #[serde(default)]
        digits: Option<u8>,
        #[serde(default)]
        states: Vec<(f64, String)>,
        #[serde(default)]
        colors: Option<Mapping>,
        #[serde(flatten)]
        boxed: BoxSpec,
    },
    /// How many signals matching `count` (`*` matches any text) are above `above`.
    Count {
        label: String,
        count: String,
        #[serde(default)]
        above: f64,
        #[serde(default)]
        colors: Option<Mapping>,
        #[serde(flatten)]
        boxed: BoxSpec,
    },
    /// A 3D map of a site from a `.glb` file. Drags turn and move it, the wheel zooms, and it marks
    /// where the main camera is.
    Map {
        /// File below the viewer's scan folder.
        map: String,
        #[serde(flatten)]
        spec: MapSpec,
        #[serde(flatten)]
        boxed: BoxSpec,
    },
    /// One field per binding that drives the subject part.
    Bound { bound: bool },
    /// Joined buttons that write one of the values of `options` to signal `choice` in the
    /// viewer's store. The one matching the signal is selected; an unset signal counts as 0.
    Choice {
        choice: String,
        options: Vec<(f64, String)>,
        #[serde(flatten)]
        boxed: BoxSpec,
    },
    /// A button that runs `do` with this panel's subject.
    Button {
        button: String,
        #[serde(default)]
        active: bool,
        /// Emphasis in the Material preset; filled when `active` and tonal otherwise by default.
        #[serde(default)]
        variant: Option<ButtonVariant>,
        #[serde(rename = "do")]
        actions: Vec<Action>,
        #[serde(flatten)]
        boxed: BoxSpec,
    },
    /// A label and a text.
    Field {
        label: String,
        text: String,
        #[serde(flatten)]
        boxed: BoxSpec,
    },
    /// A line of text.
    Text {
        text: String,
        #[serde(default)]
        size: TextSize,
        #[serde(default)]
        color: Option<String>,
        #[serde(flatten)]
        boxed: BoxSpec,
    },
    /// A hairline across the parent.
    Divider { divider: bool },
}

/// Emphasis of a Material button.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ButtonVariant {
    Filled,
    Tonal,
    Outlined,
    Text,
}

fn default_window() -> f64 {
    60.0
}

impl Node {
    pub fn children(&self) -> Option<&[Node]> {
        match self {
            Node::Row { row: c, .. }
            | Node::Column { column: c, .. }
            | Node::Grid { grid: c, .. }
            | Node::Stack { stack: c, .. }
            | Node::Arc { arc: c, .. } => Some(c),
            _ => None,
        }
    }
}

/// Something drawn in the scene. Coordinates are meters, Z up; signal coordinates move it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum SceneSpec {
    /// A polyline through fixed or signal-driven points.
    Path {
        path: Vec<[Coord; 3]>,
        #[serde(flatten)]
        line: LineSpec,
    },
    /// The track of a moving point over the last `seconds`, from its x and y signals.
    Trail {
        trail: [String; 2],
        #[serde(default = "default_trail")]
        seconds: f64,
        #[serde(flatten)]
        line: LineSpec,
    },
    /// A ring on the floor at `at`, or under every part `on` selects. With `on`, the line's
    /// signal templates (`when`, `value`) take that part as the subject.
    Marker {
        marker: MarkerShape,
        #[serde(default)]
        at: Option<[Coord; 3]>,
        #[serde(default)]
        on: Option<Selector>,
        #[serde(default = "default_radius")]
        radius: f32,
        #[serde(flatten)]
        line: LineSpec,
    },
}

fn default_trail() -> f64 {
    10.0
}

fn default_radius() -> f32 {
    1.0
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MarkerShape {
    Ring,
}

/// How a scene overlay line looks.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct LineSpec {
    pub color: String,
    /// Signal whose value picks the color through `colors`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub value: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub colors: Option<Mapping>,
    /// Shown only while this signal is non-zero.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub when: Option<String>,
    /// Core width in meters.
    pub width: f32,
    /// Halo, 0 for none; it reaches `width * (1 + 3 * glow)`.
    pub glow: f32,
    /// Dash period in meters, 0 for a solid line.
    pub dash: f32,
    /// Dash motion along the line in m/s.
    pub speed: Coord,
    /// Lie on the floor (true) or face the camera.
    pub flat: bool,
    /// Brightness multiplier.
    pub intensity: f32,
    /// Pulses per second of a marker's radius and brightness, 0 for none.
    pub pulse: f32,
    /// Height above the floor for floor coordinates that are not given.
    pub z: f32,
}

impl Default for LineSpec {
    fn default() -> Self {
        Self {
            color: "#4DBEEE".into(),
            value: None,
            colors: None,
            when: None,
            width: 0.08,
            glow: 0.6,
            dash: 0.0,
            speed: Coord::Number(0.0),
            flat: true,
            intensity: 1.5,
            pulse: 0.0,
            z: 0.02,
        }
    }
}

/// "When an event of type `on` about a part that `select` picks happens, run `do`."
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Rule {
    pub on: String,
    /// Absent: any event of the type. `"none"`: events without a part.
    #[serde(default)]
    pub select: Option<Selector>,
    #[serde(rename = "do")]
    pub actions: Vec<Action>,
}

impl Rule {
    pub fn matches(&self, event: &Event, part: Option<(u64, &str)>) -> bool {
        event.matches(&self.on)
            && match (&self.select, part) {
                (None, _) => true,
                (Some(Selector::None), p) => p.is_none(),
                (Some(_), None) => false,
                (Some(Selector::All), Some(_)) => true,
                (Some(Selector::Family(f)), Some((_, family))) => f == family,
                (Some(Selector::Parts(ids)), Some((id, _))) => ids.contains(&id),
            }
    }
}

/// What a rule or a button does. Paths are templates over the subject part.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Action {
    /// Open panel `id` about the event's part, at the event's position for a world panel.
    Open(String),
    /// Close panel `id`, or every world panel with `"*"`.
    Close(String),
    /// Write `value` to a signal in the viewer's store.
    Set { signal: String, value: f64 },
    /// Write 1 if the signal is 0 or unset, else 0.
    Toggle(String),
    /// Move the camera (record D55).
    View(ViewLink),
    /// Open another scene of the app.
    Scene(SceneLink),
    /// Return to where the camera was before the last `view` or `scene`.
    Back(BackTo),
}

/// The part a panel or an action is about.
#[derive(Clone, Copy, Debug)]
pub struct Subject<'a> {
    pub instance: usize,
    pub part_id: u64,
    pub family: &'a str,
    /// Position among the parts of the same family.
    pub n: usize,
}

/// Fills `{part}`, `{family}` and `{n}`; `None` when the template needs a subject and has none.
pub fn expand(template: &str, subject: Option<&Subject>) -> Option<String> {
    if !template.contains('{') {
        return Some(template.to_owned());
    }
    let s = subject?;
    Some(
        template
            .replace("{part}", &s.part_id.to_string())
            .replace("{family}", s.family)
            .replace("{n}", &s.n.to_string()),
    )
}

/// Shown for a value that is missing: no subject, or no sample yet.
pub const MISSING: &str = "\u{2013}";

/// Whether `path` matches `pattern`, where `*` matches any text.
pub fn glob(pattern: &str, path: &str) -> bool {
    let mut parts = pattern.split('*');
    let first = parts.next().unwrap_or("");
    let Some(mut rest) = path.strip_prefix(first) else {
        return false;
    };
    let pieces: Vec<&str> = parts.collect();
    let Some((last, middle)) = pieces.split_last() else {
        return rest.is_empty();
    };
    for piece in middle {
        match rest.find(piece) {
            Some(i) => rest = &rest[i + piece.len()..],
            None => return false,
        }
    }
    rest.ends_with(last)
}

/// Store lookups for panel and overlay templates. Keeps the signals each `count` pattern
/// matched, extended as the catalog grows.
#[derive(Default)]
pub struct Resolver {
    counts: HashMap<String, (usize, Vec<SignalId>)>,
}

impl Resolver {
    /// The id of template `path` for `subject`; `None` when it needs a subject and has none.
    pub fn id(path: &str, subject: Option<&Subject>, catalog: &mut Catalog) -> Option<SignalId> {
        expand(path, subject).map(|p| catalog.intern(&p))
    }

    /// The latest value of template `path`.
    pub fn value(path: &str, subject: Option<&Subject>, catalog: &mut Catalog, store: &Store) -> Option<f64> {
        store.get(Self::id(path, subject, catalog)?)
    }

    pub fn coord(c: &Coord, subject: Option<&Subject>, catalog: &mut Catalog, store: &Store) -> Option<f64> {
        match c {
            Coord::Number(v) => Some(*v),
            Coord::Signal(p) => Self::value(p, subject, catalog, store),
        }
    }

    /// How many signals matching `pattern` are above `above`.
    pub fn count(&mut self, pattern: &str, above: f64, catalog: &Catalog, store: &Store) -> usize {
        let (seen, ids) = self.counts.entry(pattern.to_owned()).or_default();
        ids.extend(
            catalog
                .entries_from(*seen)
                .filter(|(_, p)| glob(pattern, p))
                .map(|(id, _)| id),
        );
        *seen = catalog.len();
        ids.iter()
            .filter(|&&id| store.get(id).is_some_and(|v| v > above))
            .count()
    }

    /// The last `seconds` of template `path` as (seconds before `now_ns`, value), oldest
    /// first. Starts tracking the signal in `history` on first use.
    pub fn series(
        path: &str,
        subject: Option<&Subject>,
        seconds: f64,
        now_ns: i64,
        catalog: &mut Catalog,
        history: &mut History,
    ) -> Vec<(f32, f32)> {
        let Some(id) = Self::id(path, subject, catalog) else {
            return Vec::new();
        };
        history.track(id, History::DEFAULT_CAPACITY);
        let from = now_ns - (seconds * 1e9) as i64;
        history
            .since(id, from)
            .map(|(t, v)| (((now_ns - t) as f64 * 1e-9) as f32, v as f32))
            .collect()
    }

    /// Template `path` against signal `x` (written at the same times) over the last `span` of
    /// `x`, as (newest x minus x, value), oldest first. Starts tracking both signals.
    pub fn series_by(
        path: &str,
        x: &str,
        subject: Option<&Subject>,
        span: f64,
        catalog: &mut Catalog,
        history: &mut History,
    ) -> Vec<(f32, f32)> {
        let (Some(id), Some(xid)) = (Self::id(path, subject, catalog), Self::id(x, subject, catalog)) else {
            return Vec::new();
        };
        history.track(id, History::DEFAULT_CAPACITY);
        history.track(xid, History::DEFAULT_CAPACITY);
        let xs: Vec<(i64, f64)> = history.since(xid, i64::MIN).collect();
        let Some(&(_, newest)) = xs.last() else {
            return Vec::new();
        };
        let mut xi = xs.iter().peekable();
        let mut out = Vec::new();
        for (t, v) in history.since(id, i64::MIN) {
            while xi.peek().is_some_and(|&&(tx, _)| tx < t) {
                xi.next();
            }
            if let Some(&&(tx, xv)) = xi.peek()
                && tx == t
                && newest - xv <= span
            {
                out.push(((newest - xv) as f32, v as f32));
            }
        }
        out
    }
}

/// A named state when one is within 0.5 of `v`, else the number with `digits` decimals (1 by
/// default, 0 for whole numbers) and the unit.
pub fn format_value(v: Option<f64>, unit: &str, digits: Option<u8>, states: &[(f64, String)]) -> String {
    let Some(v) = v.filter(|v| v.is_finite()) else {
        return MISSING.to_owned();
    };
    if let Some((_, name)) = states.iter().find(|(s, _)| (v - s).abs() < 0.5) {
        return name.clone();
    }
    let d = digits.unwrap_or(if v.fract() == 0.0 { 0 } else { 1 }) as usize;
    if unit.is_empty() {
        format!("{v:.d$}")
    } else {
        format!("{v:.d$} {unit}")
    }
}

/// The sample an action writes to the viewer's store; `None` when the path needs a subject.
pub fn action_sample(
    action: &Action,
    subject: Option<&Subject>,
    catalog: &mut Catalog,
    store: &Store,
    time_ns: i64,
) -> Option<Sample> {
    let (path, value) = match action {
        Action::Set { signal, value } => (expand(signal, subject)?, *value),
        Action::Toggle(signal) => {
            let path = expand(signal, subject)?;
            let on = store.get(catalog.intern(&path)).is_some_and(|v| v != 0.0);
            (path, if on { 0.0 } else { 1.0 })
        }
        Action::Open(_) | Action::Close(_) | Action::View(_) | Action::Scene(_) | Action::Back(_) => return None,
    };
    Some(Sample {
        id: catalog.intern(&path),
        time_ns,
        quality: Quality::Good,
        value,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::signal::Quality;

    const DOC: &str = r##"{
      "theme": {"background": ["#0B0D10E0", "#0B0D1080"], "glow": 6, "spring": 0.25},
      "panels": [
        {"id": "cabinet", "title": "Cabinet {n}", "rows": [
          {"label": "Door", "signal": "cab/{n}/door", "states": [[0, "Closed"], [1, "Open"]],
           "colors": {"thresholds": [[0.5, "#77AC30"]], "else": "#EDB120"}},
          {"button": "Acknowledge", "do": [{"toggle": "local/cab/{n}/ack"}]},
          {"label": "Part", "text": "{part}"}
        ]},
        {"id": "hud", "place": {"hud": "bottom"}, "style": {"glow": 0, "blur": 12},
         "body": {"row": [
           {"gauge": "s1/speed", "label": "Speed", "unit": "km/h", "min": 0, "max": 30000, "width": 140},
           {"column": [
             {"readout": "t", "format": "clock", "size": "huge"},
             {"timeline": "t", "events": [[0, "Liftoff"], [62, "Max-Q"]]}
           ], "grow": 1, "align": "center"},
           {"chart": ["s1/alt", {"signal": "s2/alt", "color": "#D95319"}], "window": 120, "fill": true},
           {"text": "Stage 1", "size": "large"},
           {"divider": true},
           {"label": "Open doors", "count": "cab/*/door"}
         ], "gap": 16}}
      ],
      "scene": [
        {"path": [[0, 0, 0.02], [10, 0, 0.02], ["agv/0/x", "agv/0/y", 0.02]], "dash": 1, "speed": "belt/speed"},
        {"trail": ["agv/0/x", "agv/0/y"], "seconds": 20, "color": "#77AC30"},
        {"marker": "ring", "on": {"family": "cabinet"}, "when": "cab/{n}/alarm", "radius": 1.2, "pulse": 1}
      ],
      "rules": [
        {"on": "dt.part.click", "select": {"family": "cabinet"}, "do": [{"open": "cabinet"}]},
        {"on": "dt.part.click", "select": "none", "do": [{"close": "*"}]}
      ]
    }"##;

    fn write(cat: &mut Catalog, store: &mut Store, path: &str, value: f64, t: i64) {
        let id = cat.intern(path);
        store.write(&[Sample {
            id,
            time_ns: t,
            quality: Quality::Good,
            value,
        }]);
    }

    #[test]
    fn documents_parse_every_node_kind_scene_overlays_and_style_layers() {
        let doc: Document = serde_json::from_str(DOC).unwrap();
        let hud = &doc.panels[1];
        assert!(!doc.panels[0].opens_at_load() && hud.opens_at_load());
        assert_eq!(hud.place, Place::Hud(Dock::Bottom));
        let Some(Node::Row { row, boxed }) = &hud.body else {
            panic!("{:?}", hud.body)
        };
        assert_eq!(boxed.gap, Some(16.0));
        let kinds: Vec<&str> = row
            .iter()
            .map(|n| match n {
                Node::Gauge { .. } => "gauge",
                Node::Column { .. } => "column",
                Node::Chart { .. } => "chart",
                Node::Text { .. } => "text",
                Node::Divider { .. } => "divider",
                Node::Count { .. } => "count",
                _ => "other",
            })
            .collect();
        assert_eq!(kinds, ["gauge", "column", "chart", "text", "divider", "count"]);
        let Node::Column { column, .. } = &row[1] else { panic!() };
        assert!(matches!(
            column[0],
            Node::Readout {
                format: NumberFormat::Clock,
                size: TextSize::Huge,
                ..
            }
        ));
        assert!(matches!(column[1], Node::Timeline { .. }));
        // Rows parse as nodes: a labeled signal, a button and a text field.
        let rows = &doc.panels[0].rows;
        assert!(matches!(rows[0], Node::Signal { .. }));
        assert!(matches!(rows[1], Node::Button { .. }));
        assert!(matches!(rows[2], Node::Field { .. }));
        assert!(matches!(doc.panels[0].node_at(&[1]), Some(Node::Button { .. })));
        assert!(matches!(hud.node_at(&[0, 1, 0]), Some(Node::Readout { .. })));
        // The panel style overrides the theme field by field.
        let st = hud.style.over(&doc.theme);
        assert_eq!((st.glow, st.blur, st.spring), (Some(0.0), Some(12.0), Some(0.25)));
        assert!(matches!(st.background, Some(Paint::Gradient(ref g)) if g.len() == 2));
        assert_eq!(doc.scene.len(), 3);
        assert!(
            matches!(&doc.scene[0], SceneSpec::Path { line, .. } if line.speed == Coord::Signal("belt/speed".into()))
        );
        assert!(matches!(
            &doc.scene[2],
            SceneSpec::Marker {
                on: Some(Selector::Family(_)),
                ..
            }
        ));
    }

    #[test]
    fn lookups_read_component_written_values_counts_and_history() {
        let doc: Document = serde_json::from_str(DOC).unwrap();
        let (mut cat, mut store, mut r, mut hist) = (
            Catalog::default(),
            Store::default(),
            Resolver::default(),
            History::default(),
        );
        write(&mut cat, &mut store, "cab/2/door", 1.0, 1);
        write(&mut cat, &mut store, "cab/3/door", 0.0, 1);
        let s = Subject {
            instance: 9,
            part_id: 77,
            family: "cabinet",
            n: 2,
        };
        assert_eq!(Resolver::value("cab/{n}/door", Some(&s), &mut cat, &store), Some(1.0));
        assert_eq!(Resolver::value("cab/{n}/door", None, &mut cat, &store), None);
        assert_eq!(r.count("cab/*/door", 0.0, &cat, &store), 1);

        // The button writes a local signal; a count reads it like any other signal.
        let Node::Button { actions, .. } = &doc.panels[0].rows[1] else {
            panic!()
        };
        let sample = action_sample(&actions[0], Some(&s), &mut cat, &store, 2).unwrap();
        store.write(&[sample]);
        assert_eq!(r.count("local/cab/*/ack", 0.0, &cat, &store), 1);
        let sample = action_sample(&actions[0], Some(&s), &mut cat, &store, 3).unwrap();
        assert_eq!(sample.value, 0.0, "toggling again clears it");

        // Series: tracked on first use, then recorded.
        assert!(Resolver::series("s1/alt", None, 10.0, 0, &mut cat, &mut hist).is_empty());
        let id = cat.get("s1/alt").unwrap();
        let samples: Vec<Sample> = (0..5)
            .map(|k| Sample {
                id,
                time_ns: k * 1_000_000_000,
                quality: Quality::Good,
                value: k as f64,
            })
            .collect();
        hist.record(&samples);
        let pts = Resolver::series("s1/alt", None, 2.0, 4_000_000_000, &mut cat, &mut hist);
        assert_eq!(pts, [(2.0, 2.0), (1.0, 3.0), (0.0, 4.0)]);
        // Against a clock written at the same times: x is the clock's distance from its newest value.
        let mut hist = History::default();
        Resolver::series_by("s1/alt", "met", None, 25.0, &mut cat, &mut hist);
        let met = cat.get("met").unwrap();
        let clock: Vec<Sample> = samples
            .iter()
            .map(|s| Sample {
                id: met,
                value: 100.0 + 10.0 * s.value,
                ..*s
            })
            .collect();
        hist.record(&samples);
        hist.record(&clock);
        let by = Resolver::series_by("s1/alt", "met", None, 25.0, &mut cat, &mut hist);
        assert_eq!(by, [(20.0, 2.0), (10.0, 3.0), (0.0, 4.0)]);
    }

    #[test]
    fn values_format_with_states_units_and_clock_free_digits() {
        assert_eq!(format_value(Some(1.0), "", None, &[(1.0, "Open".into())]), "Open");
        assert_eq!(format_value(Some(41.25), "degC", None, &[]), "41.2 degC");
        assert_eq!(format_value(Some(3.0), "", None, &[]), "3");
        assert_eq!(format_value(None, "", None, &[]), MISSING);
    }

    #[test]
    fn rules_match_by_type_family_and_empty_space() {
        let doc: Document = serde_json::from_str(DOC).unwrap();
        let click = Event::now("t", 1, "dt.part.click", serde_json::Value::Null);
        assert!(doc.rules[0].matches(&click, Some((5, "cabinet"))));
        assert!(!doc.rules[0].matches(&click, Some((5, "motor"))));
        assert!(!doc.rules[0].matches(&click, None));
        assert!(doc.rules[1].matches(&click, None));
        assert!(!doc.rules[1].matches(&click, Some((5, "motor"))));
    }

    #[test]
    fn glob_matches_wildcards() {
        assert!(glob("a/*/b", "a/12/b") && glob("*", "x") && glob("a/*", "a/") && glob("a/b", "a/b"));
        assert!(!glob("a/*/b", "a/12/c") && !glob("a/b", "a/bc") && !glob("x*y*z", "xzy"));
    }

    #[test]
    fn glass_takes_its_kind_defaults_and_a_panel_glass_replaces_the_theme_glass() {
        let theme: PanelStyle = serde_json::from_str(r##"{"glass": {}}"##).unwrap();
        let card = theme.glass.as_ref().unwrap().resolved();
        assert_eq!(
            (card.kind, card.cover, card.frost, card.curve),
            (GlassKind::Card, 0.62, 3.0, 12.0)
        );
        let panel: PanelStyle = serde_json::from_str(r##"{"glass": {"kind": "lens", "cover": 0.3}}"##).unwrap();
        let lens = panel.over(&theme).glass.unwrap().resolved();
        assert_eq!((lens.kind, lens.cover, lens.light), (GlassKind::Lens, 0.3, 0.55));
        assert_eq!(PanelStyle::default().over(&theme).glass, theme.glass);
    }

    #[test]
    fn complex_hud_shapes_surfaces_and_curved_nodes_parse() {
        let json = r##"{
          "panels": [
            {
              "id": "webcast",
              "place": {"hud": "bottom"},
              "style": {
                "shape": {"arch": {"rise": 48, "edge": "top", "shoulder": 0.14}}
              },
              "surface": {"bend": 18, "pitch": -8, "segments": [24, 6]},
              "body": {
                "stack": [
                  {"vector": "M 0,1 Q 0.5,0 1,1", "stroke": "#FFFFFF40", "width": 560, "height": 40},
                  {"arc": [
                    {"text": "LEFT", "offset": [0, 4]},
                    {"timeline": "met", "events": [[0, "Liftoff"]], "curve": 36, "width": 500},
                    {"text": "RIGHT"}
                  ], "curve": 28}
                ]
              }
            },
            {
              "id": "custom",
              "place": "world",
              "at": [1, 2, 3],
              "style": {"shape": {"path": {"d": "M 0,0 L 1,0 L 0.9,1 L 0.1,1 Z"}}},
              "surface": {"world_size": [3.0, 1.5], "bend": 30, "rotation": [90, 0, 0]},
              "body": {"vector": [{"d": "M 0,0 L 1,1", "stroke": "#4DBEEE", "stroke_width": 2}], "width": 100, "height": 50}
            }
          ]
        }"##;
        let doc: Document = serde_json::from_str(json).unwrap();
        assert_eq!(doc.panels.len(), 2);
        assert_eq!(
            doc.panels[0].style.shape,
            Some(ShapeSpec::Arch {
                rise: 48.0,
                edge: ArchEdge::Top,
                shoulder: 0.14,
            })
        );
        let surf = doc.panels[0].surface.as_ref().unwrap();
        assert_eq!((surf.bend, surf.pitch, surf.segments), (18.0, -8.0, Some([24, 6])));
        assert!(matches!(doc.panels[0].node_at(&[0, 1, 1]), Some(Node::Timeline { curve, .. }) if *curve == 36.0));
        assert!(matches!(
            doc.panels[1].style.shape,
            Some(ShapeSpec::Path { ref d, view_box: None }) if d.starts_with("M 0,0")
        ));
        assert_eq!(doc.panels[1].surface.as_ref().unwrap().world_size, Some([3.0, 1.5]));
        // Chamfer, pill and polygon presets also parse.
        let s1: ShapeSpec = serde_json::from_str(r#""pill""#).unwrap();
        assert_eq!(s1, ShapeSpec::Pill);
        let s2: ShapeSpec = serde_json::from_str(r#"{"chamfer":{"corners":[16,16,0,0]}}"#).unwrap();
        assert!(matches!(
            s2,
            ShapeSpec::Chamfer {
                corners: Some([16.0, 16.0, 0.0, 0.0]),
                ..
            }
        ));
        let s3: ShapeSpec = serde_json::from_str(r#"{"polygon":{"points":[[0,0],[1,0],[1,1]],"radius":4}}"#).unwrap();
        assert!(matches!(s3, ShapeSpec::Polygon { radius: Some(4.0), .. }));
    }

    #[test]
    fn a_preset_fills_unset_fields_and_a_panel_preset_replaces_the_theme() {
        let style = |j: &str| serde_json::from_str::<PanelStyle>(j).unwrap();
        // The theme names a preset: explicit fields win, on the panel first.
        let theme = style(r##"{"preset": "material", "seed": "#D95319", "mode": "light", "padding": 20}"##);
        let st = style(r#"{"radius": 4}"#).layered(&theme);
        assert_eq!((st.radius, st.padding, st.gap), (Some(4.0), Some(20.0), Some(8.0)));
        assert_eq!((st.preset, st.mode), (Some(Preset::Material), Some(Mode::Light)));
        // The panel names its own: nothing of the theme's look stays but seed and mode.
        let glass = style(r##"{"glass": {}, "glow": 6, "seed": "#D95319", "mode": "light"}"##);
        let st = style(r#"{"preset": "material"}"#).layered(&glass);
        assert_eq!((st.glass, st.glow), (None, None));
        assert_eq!((st.seed.as_deref(), st.mode), (Some("#D95319"), Some(Mode::Light)));
        // Without a preset, layering is `over`.
        let plain = style(r#"{"gap": 3}"#);
        assert_eq!(plain.layered(&glass), plain.over(&glass));
        // The dither preset brings tones; `{}` adds dither to any other look.
        let st = style(r#"{"preset": "dither"}"#).layered(&PanelStyle::default());
        assert!(st.dither.unwrap().tones.is_some());
        let st = style(r#"{"dither": {}}"#).layered(&theme);
        assert_eq!(
            (st.preset, st.dither),
            (Some(Preset::Material), Some(DitherSpec::default()))
        );
        assert!(serde_json::from_str::<PanelStyle>(r#"{"dither": {"sell": 2}}"#).is_err());
    }

    #[test]
    fn a_choice_presses_like_buttons_that_set_its_signal() {
        let p: PanelSpec = serde_json::from_str(
            r#"{"id": "p", "body": {"column": [
                {"choice": "local/mode", "options": [[0, "Auto"], [2, "Hold"]]},
                {"button": "Reset", "variant": "outlined", "do": [{"set": {"signal": "local/mode", "value": 0}}]}
            ]}}"#,
        )
        .unwrap();
        let set = |value: f64| {
            vec![Action::Set {
                signal: "local/mode".into(),
                value,
            }]
        };
        assert_eq!(p.pressed(&[0, 0, 1]), Some(("Hold".into(), set(2.0))));
        assert_eq!(p.pressed(&[0, 1]), Some(("Reset".into(), set(0.0))));
        assert_eq!(p.pressed(&[0, 0, 2]), None);
        assert_eq!(p.pressed(&[0, 0]), None);
    }
}
