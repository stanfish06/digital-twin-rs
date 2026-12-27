//! Maps the generator's surface kinds to renderer materials.

use dt_renderer::Material;
use dt_scenegen::{PALETTE_SRGB, Surface, color, palette_hex};

/// Name of that material in the scene file, as `see_through` entries select it: the surface, then the
/// palette color ("galvanized #9A9EA3").
pub fn name(s: Surface, c: u8) -> String {
    let surface = match s {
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
    };
    format!("{surface} {}", palette_hex(c))
}

/// Material of a part with surface `s` drawn in palette color `c`.
pub fn material(s: Surface, c: u8) -> Material {
    let rgb = PALETTE_SRGB[c as usize % PALETTE_SRGB.len()];
    match s {
        Surface::Paint => match c {
            // Structural steel and machine greys are painted, not bare.
            color::STEEL_LIGHT | color::STEEL | color::STEEL_DARK => Material::paint(rgb),
            // Industrial robots: the palette gold reads as the usual robot orange-yellow.
            color::GOLD => Material::paint([0xf2, 0xa9, 0x00]),
            // Safety yellow (RAL 1003).
            color::YELLOW => Material::paint([0xf9, 0xa8, 0x00]),
            _ => Material::paint(rgb),
        },
        Surface::CastPaint => Material::cast_paint(rgb),
        Surface::Galvanized => Material::galvanized(),
        Surface::Stainless => Material::stainless([0.0, 0.0, 1.0]),
        Surface::Aluminum => Material::aluminum([0.0, 0.0, 1.0]),
        Surface::ZincPlated => Material::zinc_plated(),
        Surface::BlackOxide => Material::black_oxide(),
        Surface::Concrete => Material::concrete(),
        Surface::Rubber => Material::rubber([0x22, 0x22, 0x22]),
        Surface::Wood => Material::wood([1.0, 0.0, 0.0]),
        Surface::Plastic => Material::plastic(rgb),
    }
}
