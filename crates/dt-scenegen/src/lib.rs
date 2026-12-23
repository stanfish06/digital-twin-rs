//! Deterministic factory scenes: a shared mesh library plus placed instances, sized to a part
//! count. Renderer benchmarks and tests use the same scene from the same seed.

mod detail;
mod factory;
pub mod geom;

use glam::{Affine3A, Vec3};
use serde::{Deserialize, Serialize};

pub use factory::{FactoryParams, factory};
pub use geom::MeshData;

/// Named properties of a part or group (JSON object), for catalogs and semantic search.
pub type Properties = serde_json::Map<String, serde_json::Value>;

/// Linear RGB colors that instances index with `Instance::color`: the gem12 palette, then four greys.
pub const PALETTE_SRGB: [[u8; 3]; 16] = [
    [0x00, 0x72, 0xBD],
    [0xD9, 0x53, 0x19],
    [0xED, 0xB1, 0x20],
    [0x7E, 0x2F, 0x8E],
    [0x77, 0xAC, 0x30],
    [0x4D, 0xBE, 0xEE],
    [0xA2, 0x14, 0x2F],
    [0xFF, 0xD6, 0x0A],
    [0x65, 0x82, 0xFD],
    [0xFF, 0x45, 0x3A],
    [0x00, 0xA3, 0xA3],
    [0xCB, 0x84, 0x5D],
    [0xD8, 0xDA, 0xDC], // light steel
    [0x9A, 0x9E, 0xA3], // steel
    [0x4A, 0x4E, 0x54], // dark steel
    [0x6E, 0x6A, 0x63], // concrete
];

/// Palette color as `#RRGGBB` sRGB.
pub fn palette_hex(index: u8) -> String {
    let [r, g, b] = PALETTE_SRGB[index as usize % PALETTE_SRGB.len()];
    format!("#{r:02X}{g:02X}{b:02X}")
}

/// Palette color in linear RGB.
pub fn palette_linear(index: u8) -> [f32; 3] {
    let to_linear = |c: u8| {
        let c = c as f32 / 255.0;
        if c <= 0.04045 {
            c / 12.92
        } else {
            ((c + 0.055) / 1.055).powf(2.4)
        }
    };
    PALETTE_SRGB[index as usize % PALETTE_SRGB.len()].map(to_linear)
}

pub mod color {
    pub const BLUE: u8 = 0;
    pub const ORANGE: u8 = 1;
    pub const YELLOW: u8 = 2;
    pub const PURPLE: u8 = 3;
    pub const GREEN: u8 = 4;
    pub const CYAN: u8 = 5;
    pub const RED: u8 = 6;
    pub const GOLD: u8 = 7;
    pub const STEEL_LIGHT: u8 = 12;
    pub const STEEL: u8 = 13;
    pub const STEEL_DARK: u8 = 14;
    pub const CONCRETE: u8 = 15;
}

/// What a part's surface is made of; renderers map it to a material together with `color`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Surface {
    /// Sprayed or powder-coated paint in `color`.
    Paint,
    /// Paint over a cast housing (motors, gearboxes).
    CastPaint,
    /// Hot-dip galvanized steel.
    Galvanized,
    /// Brushed stainless steel, grain along the mesh Z axis.
    Stainless,
    /// Anodized or bare aluminum extrusion, grain along the mesh Z axis.
    Aluminum,
    /// Zinc-plated fasteners.
    ZincPlated,
    /// Black-oxide steel.
    BlackOxide,
    Concrete,
    Rubber,
    /// Wood, grain along the mesh X axis.
    Wood,
    /// Molded plastic in `color`.
    Plastic,
}

/// Family of a library mesh: its name up to the first `_` ("motor_3" -> "motor").
pub fn family(mesh_name: &str) -> &str {
    mesh_name.split('_').next().unwrap_or(mesh_name)
}

/// Readable part type of a library mesh: the words of its name without the size tokens
/// ("robot_link_800_140" -> "robot link", "bolt_m12x40" -> "bolt").
pub fn role(mesh_name: &str) -> String {
    let words: Vec<&str> = mesh_name
        .split('_')
        .filter(|w| !w.is_empty() && w.chars().all(|c| c.is_ascii_alphabetic()))
        .collect();
    match words.join(" ").as_str() {
        "robotbase" => "robot base".into(),
        "ibeam" => "I-beam".into(),
        "" => mesh_name.into(),
        w => w.into(),
    }
}

impl Surface {
    /// Lower-case name for properties ("zinc plated").
    pub fn label(self) -> &'static str {
        match self {
            Surface::Paint => "paint",
            Surface::CastPaint => "cast paint",
            Surface::Galvanized => "galvanized",
            Surface::Stainless => "stainless",
            Surface::Aluminum => "aluminum",
            Surface::ZincPlated => "zinc plated",
            Surface::BlackOxide => "black oxide",
            Surface::Concrete => "concrete",
            Surface::Rubber => "rubber",
            Surface::Wood => "wood",
            Surface::Plastic => "plastic",
        }
    }

    /// Surface of a library mesh drawn in `color`: what the part is in a real plant.
    pub fn of(mesh_name: &str, color: u8) -> Self {
        let kind = family(mesh_name);
        match kind {
            "bolt" | "nut" => Surface::ZincPlated,
            "roller" | "handle" | "rod" => Surface::Stainless,
            "post" if color == color::STEEL => Surface::Aluminum,
            "motor" => Surface::CastPaint,
            "ram" => Surface::Paint,
            "button" | "crate" => Surface::Plastic,
            "pallet" => Surface::Wood,
            "tray" | "pipe" if color == color::STEEL || color == color::STEEL_LIGHT => Surface::Galvanized,
            _ => match color {
                color::STEEL_LIGHT => Surface::Stainless,
                color::STEEL => Surface::Galvanized,
                color::STEEL_DARK => Surface::BlackOxide,
                color::CONCRETE => Surface::Concrete,
                _ => Surface::Paint,
            },
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Instance {
    /// Rigid transform, no scale: CAD parts keep their modelled size.
    pub transform: Affine3A,
    pub mesh: u32,
    pub color: u8,
    pub surface: Surface,
    pub part_id: u64,
    /// Index of the instance this part is mounted on (a robot link on the previous link, a
    /// door on its cabinet); parents come before their children. Motion moves children with
    /// their parent.
    pub parent: Option<u32>,
}

/// A named camera view. One key is a static view; several keys form a path sampled by
/// `View::pose` over the measurement frames.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct View {
    pub name: String,
    pub keys: Vec<([f32; 3], [f32; 3])>,
    pub fov_y_deg: f32,
}

impl View {
    /// Eye and target at `t` in [0, 1], linear between keys.
    pub fn pose(&self, t: f32) -> (Vec3, Vec3) {
        if self.keys.len() == 1 {
            return (self.keys[0].0.into(), self.keys[0].1.into());
        }
        let span = (self.keys.len() - 1) as f32;
        let x = t.clamp(0.0, 1.0) * span;
        let i = (x.floor() as usize).min(self.keys.len() - 2);
        let f = x - i as f32;
        let (a, b) = (self.keys[i], self.keys[i + 1]);
        (Vec3::from(a.0).lerp(b.0.into(), f), Vec3::from(a.1).lerp(b.1.into(), f))
    }
}

/// A named group of parts and groups: the hall, a line, a station on a line, a zone. A group
/// can be a member of several groups (a station is in its line and in the zone it stands in),
/// so groups form a directed acyclic graph rather than a tree.
#[derive(Clone, Debug, PartialEq)]
pub struct Group {
    /// Unique path-like key, e.g. "line/3/robot/1".
    pub key: String,
    pub name: String,
    pub properties: Properties,
    /// Member groups, as indices into `Scene::groups`.
    pub groups: Vec<u32>,
    /// Member parts as instance indices: the parts with no parent. A mounted part belongs
    /// through the part it hangs on.
    pub parts: Vec<u32>,
}

pub struct Scene {
    pub meshes: Vec<MeshData>,
    pub instances: Vec<Instance>,
    /// Name of each instance, e.g. "Line 3 robot 1 robot link 2".
    pub names: Vec<String>,
    /// Property set of each instance, as an index into `property_sets`.
    pub part_properties: Vec<u32>,
    pub property_sets: Vec<Properties>,
    /// Groups; the first is the hall, which holds every other group directly or through others.
    pub groups: Vec<Group>,
    pub bounds: (Vec3, Vec3),
    pub views: Vec<View>,
}

impl Scene {
    /// Triangles drawn if every instance is drawn at full detail.
    pub fn instanced_triangles(&self) -> u64 {
        self.instances
            .iter()
            .map(|i| self.meshes[i.mesh as usize].triangle_count() as u64)
            .sum()
    }

    pub fn unique_triangles(&self) -> u64 {
        self.meshes.iter().map(|m| m.triangle_count() as u64).sum()
    }

    pub fn view(&self, name: &str) -> Option<&View> {
        self.views.iter().find(|v| v.name == name)
    }
}
