//! Custom 2D panel silhouettes, point-in-shape hit testing and signed distance fields (SDF)
//! so backdrop blur, liquid glass, borders and drop shadows conform to any vector shape.

use serde::Serialize;
use vello::kurbo::{Affine, BezPath, PathEl, Point, RoundedRect, Shape as KurboShape, flatten};

/// Which edge(s) of a panel an `Arch` bows along.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ArchEdge {
    #[default]
    Top,
    Bottom,
    Both,
    Left,
    Right,
}

/// Outer silhouette of a panel in logical box coordinates `[0..w, 0..h]`.
#[derive(Clone, Debug, Default, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Shape {
    #[default]
    Rect,
    Pill,
    Chamfer {
        cut: f32,
        corners: Option<[f32; 4]>,
    },
    Arch {
        rise: f32,
        edge: ArchEdge,
        shoulder: f32,
    },
    Polygon {
        points: Vec<[f32; 2]>,
        radius: Option<f32>,
    },
    Path {
        d: String,
        view_box: Option<[f32; 4]>,
    },
}

impl Shape {
    /// True when the renderer's analytic `round_rect` SDF matches this shape exactly.
    pub fn is_rect(&self) -> bool {
        matches!(self, Shape::Rect | Shape::Pill)
    }

    /// Corner radius for the analytic `round_rect` fast path.
    pub fn effective_radius(&self, w: f32, h: f32, radius: f32) -> f32 {
        match self {
            Shape::Pill => w.min(h) * 0.5,
            _ => radius,
        }
    }
}

/// Builds the closed silhouette `BezPath` in logical panel coordinates `[0..w, 0..h]`.
pub fn build_path(shape: &Shape, w: f32, h: f32, radius: f32) -> BezPath {
    let (w64, h64) = (w.max(1.0) as f64, h.max(1.0) as f64);
    match shape {
        Shape::Rect => RoundedRect::new(0.0, 0.0, w64, h64, radius.max(0.0) as f64).to_path(0.1),
        Shape::Pill => RoundedRect::new(0.0, 0.0, w64, h64, (w64.min(h64)) * 0.5).to_path(0.1),
        Shape::Chamfer { cut, corners } => {
            let [tl, tr, br, bl] = corners.unwrap_or([*cut; 4]);
            let lim = (w.min(h) * 0.49).max(0.0);
            let (tl, tr, br, bl) = (
                tl.clamp(0.0, lim) as f64,
                tr.clamp(0.0, lim) as f64,
                br.clamp(0.0, lim) as f64,
                bl.clamp(0.0, lim) as f64,
            );
            let mut p = BezPath::new();
            p.move_to((tl, 0.0));
            p.line_to((w64 - tr, 0.0));
            if tr > 0.0 {
                p.line_to((w64, tr));
            }
            p.line_to((w64, h64 - br));
            if br > 0.0 {
                p.line_to((w64 - br, h64));
            }
            p.line_to((bl, h64));
            if bl > 0.0 {
                p.line_to((0.0, h64 - bl));
            }
            p.line_to((0.0, tl));
            p.close_path();
            p
        }
        Shape::Arch { rise, edge, shoulder } => build_arch(w, h, radius, *rise, *edge, *shoulder),
        Shape::Polygon { points, radius: r } => {
            if points.len() < 3 {
                return RoundedRect::new(0.0, 0.0, w64, h64, radius.max(0.0) as f64).to_path(0.1);
            }
            let pts: Vec<Point> = points
                .iter()
                .map(|&[u, v]| Point::new(u as f64 * w64, v as f64 * h64))
                .collect();
            rounded_polygon(&pts, r.unwrap_or(0.0).max(0.0) as f64)
        }
        Shape::Path { d, view_box } => match BezPath::from_svg(d) {
            Ok(mut p) if !p.elements().is_empty() => {
                let [vx, vy, vw, vh] = view_box.unwrap_or([0.0, 0.0, 1.0, 1.0]);
                let sx = w64 / vw.abs().max(1e-4) as f64;
                let sy = h64 / vh.abs().max(1e-4) as f64;
                p.apply_affine(Affine::scale_non_uniform(sx, sy) * Affine::translate((-vx as f64, -vy as f64)));
                p
            }
            Ok(_) => RoundedRect::new(0.0, 0.0, w64, h64, radius.max(0.0) as f64).to_path(0.1),
            Err(e) => {
                log::warn!("invalid panel svg path: {e}");
                RoundedRect::new(0.0, 0.0, w64, h64, radius.max(0.0) as f64).to_path(0.1)
            }
        },
    }
}

/// Builds an arched/parabolic panel silhouette strictly within `[0..w, 0..h]`.
fn build_arch(w: f32, h: f32, radius: f32, rise: f32, edge: ArchEdge, shoulder: f32) -> BezPath {
    match edge {
        ArchEdge::Left | ArchEdge::Right => {
            let mut p = build_arch(
                h,
                w,
                radius,
                rise,
                if edge == ArchEdge::Left {
                    ArchEdge::Top
                } else {
                    ArchEdge::Bottom
                },
                shoulder,
            );
            // Transpose (x, y) -> (y, x) so top/bottom becomes left/right.
            p.apply_affine(Affine::new([0.0, 1.0, 1.0, 0.0, 0.0, 0.0]));
            return p;
        }
        _ => {}
    }
    let (w64, h64) = (w.max(1.0) as f64, h.max(1.0) as f64);
    let max_rise = if edge == ArchEdge::Both { h * 0.42 } else { h * 0.85 };
    let rise = rise.clamp(-h * 0.45, max_rise) as f64;
    let sh = shoulder.clamp(0.0, 0.45) as f64;

    let top_arch = matches!(edge, ArchEdge::Top | ArchEdge::Both);
    let bot_arch = matches!(edge, ArchEdge::Bottom | ArchEdge::Both);

    let y_top_wing = if top_arch && rise > 0.0 { rise } else { 0.0 };
    let y_top_peak = if top_arch && rise < 0.0 { -rise } else { 0.0 };
    let y_bot_wing = if bot_arch && rise > 0.0 { h64 - rise } else { h64 };
    let y_bot_peak = if bot_arch && rise < 0.0 { h64 + rise } else { h64 };

    let side_h = (y_bot_wing - y_top_wing).max(0.0);
    let cr = (radius.max(0.0) as f64).min(w64 * 0.25).min(side_h * 0.5);
    let x0 = (sh * w64).max(cr).min(w64 * 0.48);
    let x1 = w64 - x0;

    let mut p = BezPath::new();
    // Start after the top-left corner fillet.
    p.move_to((cr, y_top_wing));
    if top_arch && rise.abs() > 1e-3 {
        if x0 > cr {
            p.line_to((x0, y_top_wing));
        }
        append_arch_span(&mut p, x0, y_top_wing, x1, y_top_peak, sh > 1e-4);
        if w64 - cr > x1 {
            p.line_to((w64 - cr, y_top_wing));
        }
    } else {
        p.line_to((w64 - cr, y_top_wing));
    }
    if cr > 0.0 {
        p.quad_to((w64, y_top_wing), (w64, y_top_wing + cr));
    }
    p.line_to((w64, y_bot_wing - cr));
    if cr > 0.0 {
        p.quad_to((w64, y_bot_wing), (w64 - cr, y_bot_wing));
    }
    if bot_arch && rise.abs() > 1e-3 {
        if w64 - cr > x1 {
            p.line_to((x1, y_bot_wing));
        }
        append_arch_span(&mut p, x1, y_bot_wing, x0, y_bot_peak, sh > 1e-4);
        if x0 > cr {
            p.line_to((cr, y_bot_wing));
        }
    } else {
        p.line_to((cr, y_bot_wing));
    }
    if cr > 0.0 {
        p.quad_to((0.0, y_bot_wing), (0.0, y_bot_wing - cr));
    }
    p.line_to((0.0, y_top_wing + cr));
    if cr > 0.0 {
        p.quad_to((0.0, y_top_wing), (cr, y_top_wing));
    }
    p.close_path();
    p
}

/// Appends a symmetric parabolic (no shoulder) or C1-smooth bell-dome (with shoulder) span
/// from `(x_start, y_wing)` peaking at `((x_start + x_end)/2, y_peak)` to `(x_end, y_wing)`.
fn append_arch_span(p: &mut BezPath, x_start: f64, y_wing: f64, x_end: f64, y_peak: f64, smooth_shoulder: bool) {
    let xm = 0.5 * (x_start + x_end);
    if smooth_shoulder {
        // Horizontal tangents at both wing joins and the central crown.
        let c1 = 0.5 * (x_start + xm);
        let c2 = 0.5 * (xm + x_end);
        p.curve_to((c1, y_wing), (c1, y_peak), (xm, y_peak));
        p.curve_to((c2, y_peak), (c2, y_wing), (x_end, y_wing));
    } else {
        // Quadratic Bezier with midpoint at y_peak: ctrl_y = 2*y_peak - y_wing (exact parabola).
        p.quad_to((xm, 2.0 * y_peak - y_wing), (x_end, y_wing));
    }
}

/// Polygon with optional quadratic corner fillets of radius `r`.
fn rounded_polygon(pts: &[Point], r: f64) -> BezPath {
    let n = pts.len();
    let mut p = BezPath::new();
    if r <= 1e-3 {
        p.move_to(pts[0]);
        for &pt in &pts[1..] {
            p.line_to(pt);
        }
        p.close_path();
        return p;
    }
    for i in 0..n {
        let prev = pts[(i + n - 1) % n];
        let curr = pts[i];
        let next = pts[(i + 1) % n];
        let v0 = prev - curr;
        let v1 = next - curr;
        let l0 = v0.hypot();
        let l1 = v1.hypot();
        let d = r.min(l0 * 0.45).min(l1 * 0.45);
        let a = if l0 > 1e-6 { curr + v0 * (d / l0) } else { curr };
        let b = if l1 > 1e-6 { curr + v1 * (d / l1) } else { curr };
        if i == 0 {
            p.move_to(a);
        } else {
            p.line_to(a);
        }
        p.quad_to(curr, b);
    }
    p.close_path();
    p
}

/// Flattens `path` into closed polylines (tolerance `tol` in path units).
pub fn flatten_closed(path: &BezPath, tol: f64) -> Vec<Vec<[f32; 2]>> {
    let mut loops: Vec<Vec<[f32; 2]>> = Vec::new();
    let mut cur: Vec<[f32; 2]> = Vec::new();
    flatten(path.elements().iter().copied(), tol.max(0.05), |el| match el {
        PathEl::MoveTo(pt) => {
            if cur.len() >= 3 {
                loops.push(std::mem::take(&mut cur));
            } else {
                cur.clear();
            }
            cur.push([pt.x as f32, pt.y as f32]);
        }
        PathEl::LineTo(pt) => {
            let p = [pt.x as f32, pt.y as f32];
            if cur.last().is_none_or(|&q| (q[0] - p[0]).hypot(q[1] - p[1]) > 1e-4) {
                cur.push(p);
            }
        }
        PathEl::ClosePath => {
            if cur.len() >= 3 {
                loops.push(std::mem::take(&mut cur));
            } else {
                cur.clear();
            }
        }
        _ => {}
    });
    if cur.len() >= 3 {
        loops.push(cur);
    }
    loops
}

/// Non-zero winding point-in-polygon test against flattened closed loops.
pub fn contains(loops: &[Vec<[f32; 2]>], x: f32, y: f32) -> bool {
    let mut winding = 0i32;
    for poly in loops {
        let n = poly.len();
        if n < 3 {
            continue;
        }
        let mut a = poly[n - 1];
        for &b in poly {
            if a[1] <= y {
                if b[1] > y && is_left(a, b, x, y) > 0.0 {
                    winding += 1;
                }
            } else if b[1] <= y && is_left(a, b, x, y) < 0.0 {
                winding -= 1;
            }
            a = b;
        }
    }
    winding != 0
}

#[inline]
fn is_left(a: [f32; 2], b: [f32; 2], x: f32, y: f32) -> f32 {
    (b[0] - a[0]) * (y - a[1]) - (x - a[0]) * (b[1] - a[1])
}

/// Signed distance field grid in `R16Float` bits (`u16`), encoding signed distance in texture
/// pixels (negative inside, positive outside) over `bounds = [x0, y0, x1, y1]` in texture pixels.
pub struct SdfGrid {
    pub width: u32,
    pub height: u32,
    pub bounds: [f32; 4],
    pub data: Vec<u16>,
}

const MAX_SDF_DIM: f32 = 128.0;

struct Segment {
    ax: f32,
    ay: f32,
    by: f32,
    abx: f32,
    aby: f32,
    inv_len2: f32,
    min_x: f32,
    max_x: f32,
    min_y: f32,
    max_y: f32,
}

/// Computes an exact Euclidean SDF of `path` (in logical panel px) transformed into texture pixels,
/// padded by `pad_tex_px` around `[0..tex_w, 0..tex_h]` so drop shadows and bevels sample cleanly.
pub fn compute_sdf(path: &BezPath, margin: f32, scale: f32, tex_size: (u32, u32), pad_tex_px: f32) -> SdfGrid {
    let mut tex_path = path.clone();
    tex_path.apply_affine(Affine::scale(scale as f64) * Affine::translate((margin as f64, margin as f64)));
    let loops = flatten_closed(&tex_path, 1.0);

    let mut segs = Vec::new();
    for poly in &loops {
        let n = poly.len();
        if n < 3 {
            continue;
        }
        let mut a = poly[n - 1];
        for &b in poly {
            let abx = b[0] - a[0];
            let aby = b[1] - a[1];
            let len2 = abx * abx + aby * aby;
            if len2 > 1e-8 {
                segs.push(Segment {
                    ax: a[0],
                    ay: a[1],
                    by: b[1],
                    abx,
                    aby,
                    inv_len2: 1.0 / len2,
                    min_x: a[0].min(b[0]),
                    max_x: a[0].max(b[0]),
                    min_y: a[1].min(b[1]),
                    max_y: a[1].max(b[1]),
                });
            }
            a = b;
        }
    }

    let pad = pad_tex_px.max(4.0);
    let bounds = [-pad, -pad, tex_size.0 as f32 + pad, tex_size.1 as f32 + pad];
    let dw = (bounds[2] - bounds[0]).max(1.0);
    let dh = (bounds[3] - bounds[1]).max(1.0);
    let k = (MAX_SDF_DIM / dw.max(dh)).min(1.0);
    let width = (dw * k).ceil().clamp(16.0, MAX_SDF_DIM) as u32;
    let height = (dh * k).ceil().clamp(16.0, MAX_SDF_DIM) as u32;

    let mut data = vec![0u16; (width * height) as usize];
    for iy in 0..height {
        let py = bounds[1] + ((iy as f32 + 0.5) / height as f32) * dh;
        for ix in 0..width {
            let px = bounds[0] + ((ix as f32 + 0.5) / width as f32) * dw;
            let mut min_d2 = f32::INFINITY;
            let mut winding = 0i32;
            for s in &segs {
                if s.ay <= py {
                    if s.by > py && s.abx * (py - s.ay) - (px - s.ax) * s.aby > 0.0 {
                        winding += 1;
                    }
                } else if s.by <= py && s.abx * (py - s.ay) - (px - s.ax) * s.aby < 0.0 {
                    winding -= 1;
                }
                let bx = (s.min_x - px).max(0.0).max(px - s.max_x);
                let by = (s.min_y - py).max(0.0).max(py - s.max_y);
                if bx * bx + by * by >= min_d2 {
                    continue;
                }
                let apx = px - s.ax;
                let apy = py - s.ay;
                let t = ((apx * s.abx + apy * s.aby) * s.inv_len2).clamp(0.0, 1.0);
                let dx = apx - s.abx * t;
                let dy = apy - s.aby * t;
                let d2 = dx * dx + dy * dy;
                if d2 < min_d2 {
                    min_d2 = d2;
                }
            }
            let d = if min_d2.is_finite() {
                let r = min_d2.sqrt();
                if winding != 0 { -r } else { r }
            } else {
                1e4
            };
            data[(iy * width + ix) as usize] = f32_to_f16(d);
        }
    }

    SdfGrid {
        width,
        height,
        bounds,
        data,
    }
}

/// Converts an `f32` to IEEE-754 binary16 bits (`u16`) for `wgpu::TextureFormat::R16Float`.
pub fn f32_to_f16(x: f32) -> u16 {
    let bits = x.to_bits();
    let sign = ((bits >> 16) & 0x8000) as u16;
    let exp = ((bits >> 23) & 0xff) as i32;
    let mant = bits & 0x007f_ffff;
    if exp == 0xff {
        return sign | 0x7c00 | if mant != 0 { 0x0200 } else { 0 };
    }
    let e = exp - 127 + 15;
    if e >= 31 {
        return sign | 0x7bff; // clamp to max finite f16 (65504)
    }
    if e <= 0 {
        if e < -10 {
            return sign;
        }
        let m = (mant | 0x0080_0000) >> (1 - e);
        return sign | ((m + 0x1000) >> 13) as u16;
    }
    let rounded = mant + 0x1000;
    if rounded & 0x0080_0000 != 0 {
        let e = e + 1;
        if e >= 31 {
            return sign | 0x7bff;
        }
        return sign | ((e as u16) << 10);
    }
    sign | ((e as u16) << 10) | ((rounded >> 13) as u16)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn f16_to_f32(h: u16) -> f32 {
        let sign = ((h & 0x8000) as u32) << 16;
        let exp = ((h >> 10) & 0x1f) as i32;
        let mant = (h & 0x03ff) as u32;
        if exp == 0 {
            if mant == 0 {
                return f32::from_bits(sign);
            }
            let mut m = mant;
            let mut e = -14;
            while m & 0x0400 == 0 {
                m <<= 1;
                e -= 1;
            }
            m &= 0x03ff;
            return f32::from_bits(sign | (((e + 127) as u32) << 23) | (m << 13));
        }
        if exp == 31 {
            return f32::from_bits(sign | 0x7f80_0000 | (mant << 13));
        }
        f32::from_bits(sign | (((exp - 15 + 127) as u32) << 23) | (mant << 13))
    }

    #[test]
    fn f16_roundtrips_signed_distances() {
        for v in [0.0f32, -0.5, 0.5, -12.25, 48.5, -320.0, 1024.0] {
            let back = f16_to_f32(f32_to_f16(v));
            assert!((back - v).abs() <= v.abs() * 1e-3 + 1e-3, "{v} -> {back}");
        }
    }

    #[test]
    fn arch_shape_contains_centre_crown_and_excludes_top_corners() {
        let shape = Shape::Arch {
            rise: 50.0,
            edge: ArchEdge::Top,
            shoulder: 0.1,
        };
        let path = build_path(&shape, 400.0, 140.0, 6.0);
        let loops = flatten_closed(&path, 0.5);
        // Crown at top-centre is inside; top-left/right empty corners above the wings are outside.
        assert!(contains(&loops, 200.0, 10.0));
        assert!(contains(&loops, 200.0, 100.0));
        assert!(contains(&loops, 20.0, 100.0));
        assert!(!contains(&loops, 10.0, 10.0));
        assert!(!contains(&loops, 390.0, 10.0));
    }

    #[test]
    fn chamfer_polygon_and_svg_path_hit_test_and_sdf_signs_match() {
        let chamfer = Shape::Chamfer {
            cut: 30.0,
            corners: None,
        };
        let path = build_path(&chamfer, 120.0, 100.0, 0.0);
        let loops = flatten_closed(&path, 0.5);
        assert!(contains(&loops, 60.0, 50.0));
        assert!(!contains(&loops, 4.0, 4.0));

        let sdf = compute_sdf(&path, 2.0, 1.0, (124, 104), 8.0);
        // Sample centre of the SDF grid: deep inside => negative distance near -50.
        let cx = sdf.width / 2;
        let cy = sdf.height / 2;
        let d_center = f16_to_f32(sdf.data[(cy * sdf.width + cx) as usize]);
        assert!(d_center < -35.0, "center sdf: {d_center}");
        // Corner pixel at (0, 0) is outside => positive distance.
        let d_corner = f16_to_f32(sdf.data[0]);
        assert!(d_corner > 15.0, "corner sdf: {d_corner}");

        let svg = Shape::Path {
            d: "M 0,0.5 L 0.5,0 L 1,0.5 L 0.5,1 Z".into(),
            view_box: None,
        };
        let sp = build_path(&svg, 100.0, 100.0, 0.0);
        let sl = flatten_closed(&sp, 0.5);
        assert!(contains(&sl, 50.0, 50.0));
        assert!(!contains(&sl, 10.0, 10.0));
    }
}
