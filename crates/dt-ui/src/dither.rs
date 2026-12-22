//! Ordered dither for panel fills, backgrounds, backdrops and openings (record D36).
//!
//! A panel has one grid of square cells anchored at its box, so patterns in neighbouring widgets
//! line up and the backdrop the renderer draws continues them. Each cell compares a coverage in
//! [0, 1] with an 8x8 Bayer threshold. `overlay.wgsl` holds the same matrix (`bayer`).

use serde::Serialize;
use std::sync::Arc;
use vello::kurbo::Affine;
use vello::peniko::{Blob, ImageAlphaType, ImageBrush, ImageData, ImageFormat, ImageQuality};

/// Where a panel dithers, in logical pixels and sRGB colors.
#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
pub struct Dither {
    /// Side of a cell.
    pub cell: f32,
    /// Chart areas, bars, gauge arcs and buttons.
    pub fills: bool,
    /// The background gradient steps between its colors by cell.
    pub background: bool,
    /// The scene behind the panel in a few tones, instead of blur.
    pub scene: Option<Tones>,
    /// The panel opens cell by cell over its `fade` time.
    pub reveal: bool,
}

/// The tones a dithered backdrop is drawn in.
#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
pub struct Tones {
    pub dark: [u8; 4],
    pub light: [u8; 4],
    /// Number of tones from `dark` to `light`, at least 2.
    pub levels: u32,
}

/// The 8x8 Bayer threshold of cell (x, y), in (0, 1).
pub fn threshold(x: u32, y: u32) -> f32 {
    let q = x ^ y;
    let mut v = 0;
    for b in 0..3 {
        v |= ((q >> b) & 1) << (5 - 2 * b);
        v |= ((y >> b) & 1) << (4 - 2 * b);
    }
    (v as f32 + 0.5) / 64.0
}

/// The cell side for a target of `scale` device pixels per logical pixel: a whole number of
/// device pixels, so cells stay square and equal.
pub fn snapped_cell(cell: f32, scale: f32) -> f32 {
    (cell * scale).round().max(1.0) / scale
}

/// An image brush covering `bounds` (x, y, width, height) with one texel per cell of side
/// `cell`, and its transform. `f` gets the cell centre and the cell's threshold, and returns the
/// cell's color.
pub(crate) fn brush(bounds: [f32; 4], cell: f32, f: impl Fn(f32, f32, f32) -> [u8; 4]) -> (ImageBrush, Affine) {
    let [x, y, w, h] = bounds;
    // Cells are counted from the box origin, so the first one may start before `bounds`.
    let (i0, j0) = ((x / cell).floor() as i32, (y / cell).floor() as i32);
    let nx = (((x + w) / cell).ceil() as i32 - i0).max(1);
    let ny = (((y + h) / cell).ceil() as i32 - j0).max(1);
    let mut data = Vec::with_capacity((nx * ny * 4) as usize);
    for j in j0..j0 + ny {
        for i in i0..i0 + nx {
            let t = threshold(i.rem_euclid(8) as u32, j.rem_euclid(8) as u32);
            data.extend(f((i as f32 + 0.5) * cell, (j as f32 + 0.5) * cell, t));
        }
    }
    let image = ImageData {
        data: Blob::new(Arc::new(data)),
        format: ImageFormat::Rgba8,
        alpha_type: ImageAlphaType::Alpha,
        width: nx as u32,
        height: ny as u32,
    };
    (
        ImageBrush::new(image).with_quality(ImageQuality::Low),
        Affine::translate((i0 as f64 * cell as f64, j0 as f64 * cell as f64)) * Affine::scale(cell as f64),
    )
}

/// The color of a gradient `stops` (evenly spaced) at `t` for a cell with `threshold`: one of the
/// two nearest stops, never a mix.
pub(crate) fn step(stops: &[[u8; 4]], t: f32, threshold: f32) -> [u8; 4] {
    let at = t.clamp(0.0, 1.0) * (stops.len() - 1) as f32;
    let i = (at.floor() as usize).min(stops.len() - 1);
    let next = (i + 1).min(stops.len() - 1);
    if at - i as f32 > threshold {
        stops[next]
    } else {
        stops[i]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn thresholds_are_a_permutation_with_the_bayer_corner() {
        let mut seen: Vec<u32> = (0..64).map(|k| (threshold(k % 8, k / 8) * 64.0) as u32).collect();
        assert_eq!(&seen[..4], &[0, 32, 8, 40]);
        assert_eq!(&seen[8..12], &[48, 16, 56, 24]);
        seen.sort_unstable();
        assert_eq!(seen, (0..64).collect::<Vec<_>>());
    }

    #[test]
    fn a_fill_turns_on_its_share_of_the_cells() {
        for share in [0.0f32, 0.25, 0.5, 1.0] {
            let (b, _) = brush(
                [0.0, 0.0, 32.0, 32.0],
                2.0,
                |_, _, t| {
                    if share > t { [255; 4] } else { [0; 4] }
                },
            );
            assert_eq!((b.image.width, b.image.height), (16, 16));
            let on = b.image.data.data().chunks(4).filter(|c| c[3] > 0).count();
            assert_eq!(on as f32 / 256.0, share);
        }
    }

    #[test]
    fn neighbouring_fills_share_one_grid() {
        // Cell (4, 2) is in both brushes and gets the same threshold.
        let at = |bounds: [f32; 4], i: usize, j: usize| {
            let (b, _) = brush(bounds, 2.0, |_, _, t| [(t * 64.0) as u8, 0, 0, 255]);
            b.image.data.data()[(j * b.image.width as usize + i) * 4]
        };
        assert_eq!(at([0.0, 0.0, 20.0, 20.0], 4, 2), at([7.0, 3.0, 20.0, 20.0], 1, 1));
    }

    #[test]
    fn gradient_steps_use_only_the_stop_colors() {
        let stops = [[0, 0, 0, 255], [9, 9, 9, 255], [20, 20, 20, 255]];
        assert_eq!(step(&stops, 0.0, 0.01), stops[0]);
        assert_eq!(step(&stops, 0.25, 0.4), stops[1]);
        assert_eq!(step(&stops, 0.25, 0.6), stops[0]);
        assert_eq!(step(&stops, 1.0, 0.99), stops[2]);
        assert_eq!(step(&stops[..1], 0.7, 0.1), stops[0]);
    }

    #[test]
    fn cells_are_whole_device_pixels() {
        assert_eq!(snapped_cell(2.0, 1.0), 2.0);
        assert_eq!(snapped_cell(2.0, 1.25) * 1.25, 3.0);
        assert_eq!(snapped_cell(0.2, 1.0), 1.0);
    }
}
