//! Deterministic factory scenes: a shared mesh library plus placed instances, sized to a part
//! count. Renderer benchmarks and tests use the same scene from the same seed.

mod factory;
pub mod geom;

use glam::{Affine3A, Vec3};
use serde::{Deserialize, Serialize};

pub use factory::{FactoryParams, factory};
pub use geom::MeshData;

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

impl Surface {
    /// Surface of a library mesh drawn in `color`: what the part is in a real plant.
    pub fn of(mesh_name: &str, color: u8) -> Self {
        let kind = family(mesh_name);
        match kind {
            "bolt" | "nut" => Surface::ZincPlated,
            "roller" | "handle" => Surface::Stainless,
            "post" if color == color::STEEL => Surface::Aluminum,
            "motor" => Surface::CastPaint,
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

pub struct Scene {
    pub meshes: Vec<MeshData>,
    pub instances: Vec<Instance>,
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
