//! 3D curved and perspective panel surfaces (screen-docked cockpit HUDs and world-space 3D
//! curved meshes): shared projection math for placement, GPU uniforms and screen-ray hit testing.

use glam::{EulerRot, Mat4, Quat, Vec2, Vec3, Vec4};
use serde::Serialize;

/// Declarative 3D surface parameters of a panel.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Surface {
    /// Horizontal cylindrical wrap angle in degrees (positive curves concave around viewer).
    pub bend: f32,
    /// Vertical cylindrical/parabolic wrap angle in degrees.
    pub curve_y: f32,
    /// Tilt about horizontal X axis in degrees (negative leans the top away from viewer).
    pub pitch: f32,
    /// Turn about vertical Y axis in degrees (positive turns right edge away).
    pub yaw: f32,
    /// Perspective vertical FOV in degrees for screen-docked 3D surfaces.
    pub fov: f32,
    /// Tessellation `[cols, rows]`; `None` chooses `[32, 8]` when curved and `[1, 1]` when planar.
    pub segments: Option<[u32; 2]>,
    /// World-space `[width, height]` in meters for true 3D world surfaces.
    pub world_size: Option<[f32; 2]>,
    /// World-space orientation `[yaw, pitch, roll]` in degrees (Z-up); `None` faces the camera.
    pub rotation: Option<[f32; 3]>,
}

impl Default for Surface {
    fn default() -> Self {
        Self {
            bend: 0.0,
            curve_y: 0.0,
            pitch: 0.0,
            yaw: 0.0,
            fov: 45.0,
            segments: None,
            world_size: None,
            rotation: None,
        }
    }
}

impl Surface {
    /// Whether this surface has any non-trivial 3D bend, tilt or world-space projection.
    pub fn is_active(&self) -> bool {
        self.world_size.is_some()
            || self.bend.abs() > 1e-3
            || self.curve_y.abs() > 1e-3
            || self.pitch.abs() > 1e-3
            || self.yaw.abs() > 1e-3
    }

    pub fn grid(&self) -> (u32, u32) {
        if let Some([c, r]) = self.segments {
            return (c.clamp(1, 64), r.clamp(1, 32));
        }
        let curved_x = self.bend.abs() > 1e-3;
        let curved_y = self.curve_y.abs() > 1e-3;
        match (curved_x, curved_y) {
            (true, true) => (32, 16),
            (true, false) => (32, 4),
            (false, true) => (4, 16),
            (false, false) => (1, 1),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum SurfaceMode {
    /// Perspective-projected 3D curved/tilted surface centered on `Placed.texture`.
    Screen3d,
    /// True 3D curved/planar surface anchored in world space (meters) with per-pixel scene depth.
    World3d,
}

/// Resolved per-frame 3D surface placement passed to the renderer and used for hit testing.
#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
pub struct SurfacePlacement {
    pub mode: SurfaceMode,
    pub bend_rad: f32,
    pub curve_y_rad: f32,
    pub pitch_rad: f32,
    pub yaw_rad: f32,
    /// `Screen3d`: perspective focal distance in target pixels. `World3d`: texture width in meters.
    pub metric_x: f32,
    /// `World3d`: texture height in meters (0 for `Screen3d`).
    pub metric_y: f32,
    pub cols: u32,
    pub rows: u32,
    /// Column-major `view_proj * panel_model` for `World3d`; identity for `Screen3d`.
    pub world_mvp: [[f32; 4]; 4],
}

/// Local curved surface displacement for UV `(u, v)` on a surface of size `(w, h)`.
/// Positive `bend_rad` curves concave towards `-z` (closer to the viewer).
#[inline]
pub fn curved_local(u: f32, v: f32, w: f32, h: f32, bend_rad: f32, curve_y_rad: f32) -> Vec3 {
    let lx = (u - 0.5) * w;
    let ly = (v - 0.5) * h;
    let (x1, z1) = if bend_rad.abs() > 1e-4 {
        let rx = w / bend_rad;
        let ax = (u - 0.5) * bend_rad;
        (rx * ax.sin(), -rx * (1.0 - ax.cos()))
    } else {
        (lx, 0.0)
    };
    let (y1, z2) = if curve_y_rad.abs() > 1e-4 {
        let ry = h / curve_y_rad;
        let ay = (v - 0.5) * curve_y_rad;
        (ry * ay.sin(), z1 - ry * (1.0 - ay.cos()))
    } else {
        (ly, z1)
    };
    Vec3::new(x1, y1, z2)
}

/// Builds a `Screen3d` placement around a target-pixel viewport.
pub fn screen_placement(s: &Surface, viewport: (f32, f32)) -> SurfacePlacement {
    let fov_rad = s.fov.clamp(10.0, 120.0).to_radians();
    let d = viewport.1 / (2.0 * (fov_rad * 0.5).tan());
    let (cols, rows) = s.grid();
    SurfacePlacement {
        mode: SurfaceMode::Screen3d,
        bend_rad: s.bend.clamp(-160.0, 160.0).to_radians(),
        curve_y_rad: s.curve_y.clamp(-160.0, 160.0).to_radians(),
        pitch_rad: s.pitch.clamp(-80.0, 80.0).to_radians(),
        yaw_rad: s.yaw.clamp(-80.0, 80.0).to_radians(),
        metric_x: d,
        metric_y: 0.0,
        cols,
        rows,
        world_mvp: Mat4::IDENTITY.to_cols_array_2d(),
    }
}

/// Builds a `World3d` placement at world `anchor` (meters, Z-up) and returns its projected screen
/// bounding box `[x, y, w, h]` plus the `SurfacePlacement`, or `None` if behind the camera.
pub fn world_placement(
    s: &Surface,
    view_proj: Mat4,
    eye: Vec3,
    anchor: Vec3,
    viewport: (f32, f32),
    box_size_logical: (f32, f32),
    margin_logical: f32,
) -> Option<([f32; 4], SurfacePlacement)> {
    let [bw, bh] = s.world_size?;
    let tex_w = bw * (box_size_logical.0 + 2.0 * margin_logical) / box_size_logical.0.max(1e-3);
    let tex_h = bh * (box_size_logical.1 + 2.0 * margin_logical) / box_size_logical.1.max(1e-3);

    let (right, down, normal) = match s.rotation {
        Some([yaw, pitch, roll]) => {
            let q = Quat::from_euler(EulerRot::ZXY, yaw.to_radians(), pitch.to_radians(), roll.to_radians());
            (q * Vec3::X, q * (-Vec3::Z), q * (-Vec3::Y))
        }
        None => {
            let n = (eye - anchor).normalize_or_zero();
            let n = if n.length_squared() < 1e-6 { -Vec3::Y } else { n };
            let r = Vec3::Z.cross(n).normalize_or_zero();
            let r = if r.length_squared() < 1e-6 { Vec3::X } else { r };
            let d = -n.cross(r).normalize_or_zero();
            (r, d, n)
        }
    };
    let model = Mat4::from_cols(
        right.extend(0.0),
        down.extend(0.0),
        (-normal).extend(0.0),
        anchor.extend(1.0),
    );
    let mvp = view_proj * model;
    let (cols, rows) = s.grid();
    let sp = SurfacePlacement {
        mode: SurfaceMode::World3d,
        bend_rad: s.bend.clamp(-160.0, 160.0).to_radians(),
        curve_y_rad: s.curve_y.clamp(-160.0, 160.0).to_radians(),
        pitch_rad: 0.0,
        yaw_rad: 0.0,
        metric_x: tex_w,
        metric_y: tex_h,
        cols,
        rows,
        world_mvp: mvp.to_cols_array_2d(),
    };
    let bounds = projected_bounds(&sp, [0.0; 4], viewport)?;
    Some((bounds, sp))
}

/// Projects panel texture UV `(u, v)` to target pixel coordinates `(x, y)` (matches `overlay.wgsl`).
pub fn project_uv(sp: &SurfacePlacement, tex_rect: [f32; 4], viewport: (f32, f32), u: f32, v: f32) -> Option<Vec2> {
    match sp.mode {
        SurfaceMode::Screen3d => {
            let p = curved_local(u, v, tex_rect[2], tex_rect[3], sp.bend_rad, sp.curve_y_rad);
            let (sp_sin, sp_cos) = sp.pitch_rad.sin_cos();
            let yr = p.y * sp_cos - p.z * sp_sin;
            let zr = p.y * sp_sin + p.z * sp_cos;
            let (sy_sin, sy_cos) = sp.yaw_rad.sin_cos();
            let xf = p.x * sy_cos - zr * sy_sin;
            let zf = p.x * sy_sin + zr * sy_cos;
            let d = sp.metric_x.max(1.0);
            let w_clip = ((d + zf) / d).max(0.05);
            let cx = tex_rect[0] + tex_rect[2] * 0.5;
            let cy = tex_rect[1] + tex_rect[3] * 0.5;
            Some(Vec2::new(cx + xf / w_clip, cy + yr / w_clip))
        }
        SurfaceMode::World3d => {
            let p = curved_local(u, v, sp.metric_x, sp.metric_y, sp.bend_rad, sp.curve_y_rad);
            let mvp = Mat4::from_cols_array_2d(&sp.world_mvp);
            let clip = mvp * Vec4::new(p.x, p.y, p.z, 1.0);
            if clip.w <= 1e-3 {
                return None;
            }
            let sx = (clip.x / clip.w + 1.0) * 0.5 * viewport.0;
            let sy = (1.0 - clip.y / clip.w) * 0.5 * viewport.1;
            Some(Vec2::new(sx, sy))
        }
    }
}

/// Computes the screen-space bounding rect `[x, y, w, h]` of a 3D surface in target pixels.
pub fn projected_bounds(sp: &SurfacePlacement, tex_rect: [f32; 4], viewport: (f32, f32)) -> Option<[f32; 4]> {
    let nx = sp.cols.clamp(2, 16);
    let ny = sp.rows.clamp(2, 8);
    let (mut min_x, mut min_y) = (f32::INFINITY, f32::INFINITY);
    let (mut max_x, mut max_y) = (f32::NEG_INFINITY, f32::NEG_INFINITY);
    let mut any = false;
    for iy in 0..=ny {
        let v = iy as f32 / ny as f32;
        for ix in 0..=nx {
            let u = ix as f32 / nx as f32;
            if let Some(pt) = project_uv(sp, tex_rect, viewport, u, v) {
                min_x = min_x.min(pt.x);
                min_y = min_y.min(pt.y);
                max_x = max_x.max(pt.x);
                max_y = max_y.max(pt.y);
                any = true;
            }
        }
    }
    if !any || max_x < 0.0 || max_y < 0.0 || min_x > viewport.0 || min_y > viewport.1 {
        return None;
    }
    Some([min_x, min_y, (max_x - min_x).max(1.0), (max_y - min_y).max(1.0)])
}

/// Inverse-maps target pixel `(x, y)` onto texture UV `(u, v) ∈ [0, 1]²` by testing the projected
/// tessellation grid triangles.
pub fn unproject_uv(
    sp: &SurfacePlacement,
    tex_rect: [f32; 4],
    viewport: (f32, f32),
    x: f32,
    y: f32,
) -> Option<(f32, f32)> {
    let nx = sp.cols.clamp(1, 16);
    let ny = sp.rows.clamp(1, 8);
    let p = Vec2::new(x, y);
    let stride = (nx + 1) as usize;
    let mut pts: Vec<Option<Vec2>> = Vec::with_capacity(stride * (ny + 1) as usize);
    for iy in 0..=ny {
        let v = iy as f32 / ny as f32;
        for ix in 0..=nx {
            let u = ix as f32 / nx as f32;
            pts.push(project_uv(sp, tex_rect, viewport, u, v));
        }
    }
    for iy in 0..ny {
        let v0 = iy as f32 / ny as f32;
        let v1 = (iy + 1) as f32 / ny as f32;
        for ix in 0..nx {
            let u0 = ix as f32 / nx as f32;
            let u1 = (ix + 1) as f32 / nx as f32;
            let i00 = iy as usize * stride + ix as usize;
            let (Some(p00), Some(p10), Some(p01), Some(p11)) =
                (pts[i00], pts[i00 + 1], pts[i00 + stride], pts[i00 + stride + 1])
            else {
                continue;
            };
            if let Some((a, b, c)) = barycentric(p, p00, p10, p01) {
                return Some((a * u0 + b * u1 + c * u0, a * v0 + b * v0 + c * v1));
            }
            if let Some((a, b, c)) = barycentric(p, p10, p11, p01) {
                return Some((a * u1 + b * u1 + c * u0, a * v0 + b * v1 + c * v1));
            }
        }
    }
    None
}

#[inline]
fn barycentric(p: Vec2, a: Vec2, b: Vec2, c: Vec2) -> Option<(f32, f32, f32)> {
    let v0 = b - a;
    let v1 = c - a;
    let v2 = p - a;
    let det = v0.x * v1.y - v1.x * v0.y;
    if det.abs() < 1e-6 {
        return None;
    }
    let inv = 1.0 / det;
    let u = (v2.x * v1.y - v1.x * v2.y) * inv;
    let v = (v0.x * v2.y - v2.x * v0.y) * inv;
    let w = 1.0 - u - v;
    const EPS: f32 = -1e-4;
    (u >= EPS && v >= EPS && w >= EPS).then_some((w.clamp(0.0, 1.0), u.clamp(0.0, 1.0), v.clamp(0.0, 1.0)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn screen_3d_curved_surface_projects_and_unprojects_roundtrip() {
        let surf = Surface {
            bend: 24.0,
            pitch: -12.0,
            yaw: 10.0,
            ..Default::default()
        };
        let vp = (1600.0, 900.0);
        let tex_rect = [300.0, 620.0, 1000.0, 220.0];
        let sp = screen_placement(&surf, vp);
        for &(u, v) in &[(0.15, 0.25), (0.5, 0.5), (0.82, 0.74)] {
            let pt = project_uv(&sp, tex_rect, vp, u, v).unwrap();
            let (u2, v2) = unproject_uv(&sp, tex_rect, vp, pt.x, pt.y).unwrap();
            assert!(
                (u - u2).abs() < 0.01 && (v - v2).abs() < 0.01,
                "({u},{v}) -> ({u2},{v2})"
            );
        }
        // Outside the panel returns None.
        assert!(unproject_uv(&sp, tex_rect, vp, 5.0, 5.0).is_none());
    }

    #[test]
    fn world_3d_curved_surface_projects_and_hit_tests_in_scene() {
        let eye = Vec3::new(0.0, -8.0, 2.0);
        let view = glam::camera::rh::view::look_at_mat4(eye, Vec3::new(0.0, 0.0, 2.0), Vec3::Z);
        let proj = glam::camera::rh::proj::directx::perspective_infinite_reverse(50f32.to_radians(), 16.0 / 9.0, 0.1);
        let vp_mat = proj * view;
        let vp = (1600.0, 900.0);
        let surf = Surface {
            world_size: Some([4.0, 1.8]),
            bend: 35.0,
            ..Default::default()
        };
        let (bounds, sp) = world_placement(&surf, vp_mat, eye, Vec3::new(0.0, 0.0, 2.0), vp, (400.0, 180.0), 4.0)
            .expect("visible in front of camera");
        // Centered horizontally around x=800.
        let cx = bounds[0] + bounds[2] * 0.5;
        assert!((cx - 800.0).abs() < 4.0, "bounds={bounds:?}");
        // Center pixel maps back to UV (0.5, 0.5).
        let (u, v) = unproject_uv(&sp, bounds, vp, 800.0, 450.0).unwrap();
        assert!((u - 0.5).abs() < 0.02 && (v - 0.5).abs() < 0.02, "uv=({u},{v})");
    }
}
