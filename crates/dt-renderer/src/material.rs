//! PBR metal-roughness materials with procedural surface detail. CAD sources carry no UVs, so
//! detail is computed in the part's object space from the shaded position (`shaders/pattern.wgsl`).

use bytemuck::{Pod, Zeroable};
use serde::{Deserialize, Serialize};

/// Procedural surface detail. Values match `PATTERN_*` in `shaders/pattern.wgsl`.
#[repr(u32)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Pattern {
    /// No detail beyond per-part variation.
    Smooth = 0,
    /// Streaks along `Material::axis` with anisotropic highlights (brushed steel, aluminum).
    Brushed = 1,
    /// Zinc crystal cells with their own roughness and tilt (hot-dip galvanized steel).
    Spangle = 2,
    /// Fine sand-cast roughness (cast iron housings, also under paint).
    Cast = 3,
    /// Low-frequency orange-peel waviness of sprayed or powder-coated paint.
    OrangePeel = 4,
    /// Large stains and fine aggregate (floors).
    Concrete = 5,
    /// Fine matte grain (belts, seals, cable sheaths).
    Rubber = 6,
    /// Growth rings along `Material::axis` (pallets, crates).
    Wood = 7,
}

/// One material record; the GPU reads it as `Material` in `shaders/common.wgsl` (64 bytes).
#[repr(C)]
#[derive(Clone, Copy, Debug, Pod, Zeroable, Serialize, Deserialize)]
pub struct Material {
    /// Linear RGB: albedo for dielectrics, specular color (F0) for metals.
    pub base_color: [f32; 3],
    pub metallic: f32,
    /// Perceptual roughness in [0.045, 1].
    pub roughness: f32,
    pub pattern: u32,
    /// Feature frequency of the pattern in cycles per meter.
    pub pattern_scale: f32,
    /// Pattern amplitude in [0, 1].
    pub pattern_strength: f32,
    /// Per-part and in-surface albedo variation in [0, 1].
    pub color_variation: f32,
    /// Roughness variation in [0, 1].
    pub roughness_variation: f32,
    /// GGX anisotropy in [-1, 1] along `axis`; 0 is isotropic.
    pub anisotropy: f32,
    /// Strength of a clear coat layer (roughness 0.1) over the base, in [0, 1].
    pub clearcoat: f32,
    /// Object-space direction of brushing or wood grain.
    pub axis: [f32; 3],
    pub _pad: f32,
}

/// sRGB 8-bit to linear.
pub fn srgb(c: [u8; 3]) -> [f32; 3] {
    c.map(|c| {
        let c = c as f32 / 255.0;
        if c <= 0.04045 {
            c / 12.92
        } else {
            ((c + 0.055) / 1.055).powf(2.4)
        }
    })
}

impl Material {
    pub const fn new(base_color: [f32; 3], metallic: f32, roughness: f32, pattern: Pattern) -> Self {
        Self {
            base_color,
            metallic,
            roughness,
            pattern: pattern as u32,
            pattern_scale: 1.0,
            pattern_strength: 0.0,
            color_variation: 0.0,
            roughness_variation: 0.0,
            anisotropy: 0.0,
            clearcoat: 0.0,
            axis: [1.0, 0.0, 0.0],
            _pad: 0.0,
        }
    }

    pub fn with_pattern(mut self, scale: f32, strength: f32) -> Self {
        self.pattern_scale = scale;
        self.pattern_strength = strength;
        self
    }

    pub fn with_variation(mut self, color: f32, roughness: f32) -> Self {
        self.color_variation = color;
        self.roughness_variation = roughness;
        self
    }

    pub fn with_axis(mut self, axis: [f32; 3]) -> Self {
        self.axis = axis;
        self
    }

    /// Powder-coated or sprayed paint of an sRGB color: semi-gloss with orange peel.
    pub fn paint(color: [u8; 3]) -> Self {
        let mut m = Self::new(srgb(color), 0.0, 0.38, Pattern::OrangePeel)
            .with_pattern(90.0, 0.35)
            .with_variation(0.06, 0.15);
        m.clearcoat = 0.25;
        m
    }

    /// Paint over a sand-cast surface (motor and gearbox housings).
    pub fn cast_paint(color: [u8; 3]) -> Self {
        Self::new(srgb(color), 0.0, 0.5, Pattern::Cast)
            .with_pattern(260.0, 0.6)
            .with_variation(0.05, 0.2)
    }

    /// Hot-dip galvanized steel: zinc spangle cells about 1.5 cm across.
    pub fn galvanized() -> Self {
        Self::new([0.66, 0.68, 0.70], 1.0, 0.32, Pattern::Spangle)
            .with_pattern(65.0, 0.8)
            .with_variation(0.08, 0.35)
    }

    /// Brushed stainless steel (grain along `axis`).
    pub fn stainless(axis: [f32; 3]) -> Self {
        let mut m = Self::new([0.67, 0.64, 0.60], 1.0, 0.28, Pattern::Brushed)
            .with_pattern(2200.0, 0.6)
            .with_variation(0.02, 0.25)
            .with_axis(axis);
        m.anisotropy = 0.65;
        m
    }

    /// Brushed aluminum extrusion.
    pub fn aluminum(axis: [f32; 3]) -> Self {
        let mut m = Self::new([0.91, 0.92, 0.92], 1.0, 0.33, Pattern::Brushed)
            .with_pattern(1800.0, 0.5)
            .with_variation(0.02, 0.2)
            .with_axis(axis);
        m.anisotropy = 0.5;
        m
    }

    /// Bright zinc-plated fasteners.
    pub fn zinc_plated() -> Self {
        Self::new([0.75, 0.76, 0.78], 1.0, 0.3, Pattern::Smooth).with_variation(0.05, 0.25)
    }

    /// Black-oxide steel (socket screws, tools): dark, partly metallic.
    pub fn black_oxide() -> Self {
        Self::new([0.09, 0.09, 0.095], 0.7, 0.42, Pattern::Cast)
            .with_pattern(400.0, 0.3)
            .with_variation(0.05, 0.2)
    }

    /// Bare cast iron.
    pub fn cast_iron() -> Self {
        Self::new([0.42, 0.42, 0.42], 1.0, 0.62, Pattern::Cast)
            .with_pattern(300.0, 0.7)
            .with_variation(0.08, 0.2)
    }

    /// Sealed concrete floor.
    pub fn concrete() -> Self {
        Self::new(srgb([0x8a, 0x86, 0x7e]), 0.0, 0.72, Pattern::Concrete)
            .with_pattern(1.0, 0.8)
            .with_variation(0.18, 0.3)
    }

    pub fn rubber(color: [u8; 3]) -> Self {
        Self::new(srgb(color), 0.0, 0.82, Pattern::Rubber)
            .with_pattern(500.0, 0.4)
            .with_variation(0.04, 0.1)
    }

    /// Pine wood (pallets, crates), grain along `axis`.
    pub fn wood(axis: [f32; 3]) -> Self {
        Self::new(srgb([0xc4, 0x9a, 0x6c]), 0.0, 0.7, Pattern::Wood)
            .with_pattern(14.0, 0.7)
            .with_variation(0.15, 0.15)
            .with_axis(axis)
    }

    /// Glossy plastic (buttons, cable sheaths).
    pub fn plastic(color: [u8; 3]) -> Self {
        Self::new(srgb(color), 0.0, 0.3, Pattern::Smooth).with_variation(0.03, 0.1)
    }
}
