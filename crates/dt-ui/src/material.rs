//! Material Design 3 color roles for panels (record D36), derived from one seed color with
//! Google's HCT color space and the tonal spot scheme.

use material_colors::color::Rgb;
use material_colors::dynamic_color::DynamicScheme;
use material_colors::dynamic_color::Variant;
use material_colors::hct::Hct;
use material_colors::palette::TonalPalette;
use serde::Serialize;
use std::sync::Mutex;

/// The color roles the widgets use, named as in the Material 3 spec.
#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
pub struct Material {
    pub dark: bool,
    pub primary: [u8; 4],
    pub on_primary: [u8; 4],
    pub secondary_container: [u8; 4],
    pub on_secondary_container: [u8; 4],
    /// The panel.
    pub surface_container: [u8; 4],
    /// Controls that sit on the panel.
    pub surface_container_highest: [u8; 4],
    pub on_surface: [u8; 4],
    pub on_surface_variant: [u8; 4],
    pub outline_variant: [u8; 4],
}

fn rgb(c: [u8; 4]) -> Rgb {
    Rgb::new(c[0], c[1], c[2])
}

fn rgba(c: Rgb) -> [u8; 4] {
    [c.red, c.green, c.blue, 255]
}

/// Values by source color and mode.
type Cache<T> = Mutex<Vec<([u8; 4], bool, T)>>;

/// Schemes already derived: panels resolve their look every frame.
static SCHEMES: Cache<Material> = Mutex::new(Vec::new());
/// Colors already re-toned, for the same reason.
static TONES: Cache<[u8; 4]> = Mutex::new(Vec::new());
/// Entries kept per cache; documents use a handful of seeds and value colors.
const CACHED: usize = 256;

fn cached<T: Copy>(cache: &Cache<T>, c: [u8; 4], dark: bool, make: impl FnOnce() -> T) -> T {
    let mut cache = cache.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(e) = cache.iter().find(|e| e.0 == c && e.1 == dark) {
        return e.2;
    }
    let v = make();
    if cache.len() >= CACHED {
        cache.clear();
    }
    cache.push((c, dark, v));
    v
}

impl Material {
    /// The scheme of `seed` in light or dark mode.
    pub fn from_seed(seed: [u8; 4], dark: bool) -> Self {
        cached(&SCHEMES, seed, dark, || {
            let s = DynamicScheme::by_variant(rgb(seed), &Variant::TonalSpot, dark, None);
            Self {
                dark,
                primary: rgba(s.primary()),
                on_primary: rgba(s.on_primary()),
                secondary_container: rgba(s.secondary_container()),
                on_secondary_container: rgba(s.on_secondary_container()),
                surface_container: rgba(s.surface_container()),
                surface_container_highest: rgba(s.surface_container_highest()),
                on_surface: rgba(s.on_surface()),
                on_surface_variant: rgba(s.on_surface_variant()),
                outline_variant: rgba(s.outline_variant()),
            }
        })
    }

    /// `c` (a threshold or series color of the document) with its hue and chroma at the tone of
    /// the primary role: 80 in dark mode, 40 in light mode. The document's colors then keep their
    /// meaning and stay readable on the panel in both modes.
    pub fn tone(&self, c: [u8; 4]) -> [u8; 4] {
        let [r, g, b, _] = cached(&TONES, [c[0], c[1], c[2], 255], self.dark, || {
            let h = Hct::new(rgb(c));
            let palette = TonalPalette::of(h.get_hue(), h.get_chroma());
            rgba(palette.tone(if self.dark { 80 } else { 40 }))
        });
        [r, g, b, c[3]]
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// WCAG contrast ratio.
    pub(crate) fn contrast(a: [u8; 4], b: [u8; 4]) -> f32 {
        let lum = |c: [u8; 4]| {
            let f = |v: u8| {
                let v = v as f32 / 255.0;
                if v <= 0.04045 {
                    v / 12.92
                } else {
                    ((v + 0.055) / 1.055).powf(2.4)
                }
            };
            0.2126 * f(c[0]) + 0.7152 * f(c[1]) + 0.0722 * f(c[2])
        };
        let (a, b) = (lum(a), lum(b));
        (a.max(b) + 0.05) / (a.min(b) + 0.05)
    }

    #[test]
    fn the_baseline_seed_gives_the_published_scheme() {
        // Seed #6750A4 of the Material 3 baseline; roles from Google's tonal spot scheme.
        let light = Material::from_seed([0x67, 0x50, 0xA4, 255], false);
        assert_eq!(light.on_primary, [255; 4]);
        assert_eq!(light.primary, [0x65, 0x55, 0x8F, 255]);
        let dark = Material::from_seed([0x67, 0x50, 0xA4, 255], true);
        assert_eq!(dark.primary, [0xCF, 0xBD, 0xFE, 255]);
    }

    #[test]
    fn text_roles_and_document_colors_are_readable_in_both_modes() {
        for seed in [
            [0x4D, 0xBE, 0xEE, 255],
            [0xD9, 0x53, 0x19, 255],
            [0x80, 0x80, 0x80, 255],
        ] {
            for dark in [false, true] {
                let m = Material::from_seed(seed, dark);
                assert!(contrast(m.on_surface, m.surface_container) >= 7.0);
                assert!(contrast(m.on_surface_variant, m.surface_container) >= 4.5);
                assert!(contrast(m.on_primary, m.primary) >= 4.5);
                // The gem12 threshold colors; #EDB120 alone is below 2:1 on a light surface.
                for c in [
                    [0x77, 0xAC, 0x30, 255],
                    [0xED, 0xB1, 0x20, 255],
                    [0xFF, 0x45, 0x3A, 255],
                ] {
                    assert!(contrast(m.tone(c), m.surface_container) >= 4.5, "{c:?} dark {dark}");
                }
            }
        }
    }

    #[test]
    fn toning_keeps_alpha() {
        let m = Material::from_seed([0x4D, 0xBE, 0xEE, 255], true);
        assert_eq!(m.tone([1, 200, 3, 77])[3], 77);
    }
}
