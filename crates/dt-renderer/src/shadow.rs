//! Cascaded shadow maps for the sun. Each cascade covers a slice of the view frustum with a
//! bounding sphere, so its size does not change when the camera rotates, and its origin snaps to
//! whole shadow-map texels, so shadow edges do not crawl when the camera moves.

use glam::{Mat4, Vec3, Vec4};

pub const CASCADES: usize = 4;

pub struct Cascade {
    pub view_proj: Mat4,
    /// View-space distance where the cascade ends.
    pub far: f32,
    /// World size of one shadow-map texel.
    pub texel: f32,
    /// Texels per meter, for LOD selection and small-part culling in the cascade.
    pub texels_per_m: f32,
}

/// Split distances between `near` and `far`: a blend of logarithmic and uniform splits.
pub fn splits(near: f32, far: f32, lambda: f32) -> [f32; CASCADES] {
    let mut out = [0.0; CASCADES];
    for (i, s) in out.iter_mut().enumerate() {
        let p = (i + 1) as f32 / CASCADES as f32;
        let log = near * (far / near).powf(p);
        let uni = near + (far - near) * p;
        *s = lambda * log + (1.0 - lambda) * uni;
    }
    out
}

/// Cascades for a perspective camera (`eye`, unit `forward`, `up`, vertical fov in radians)
/// lit by a sun in direction `to_sun`. `bounds` (min, max) extends each cascade's depth range
/// so every caster between the sun and the slice is drawn.
#[allow(clippy::too_many_arguments)]
pub fn cascades(
    eye: Vec3,
    forward: Vec3,
    up: Vec3,
    fov_y: f32,
    aspect: f32,
    near: f32,
    distance: f32,
    to_sun: Vec3,
    bounds: (Vec3, Vec3),
    resolution: u32,
) -> [Cascade; CASCADES] {
    let _ = up;
    let tan_y = (fov_y * 0.5).tan();
    let tan_x = tan_y * aspect;
    let far = splits(near, distance, 0.75);
    let light_dir = -to_sun.normalize();
    let light_up = if light_dir.z.abs() > 0.99 { Vec3::X } else { Vec3::Z };
    let light_view = glam::camera::rh::view::look_to_mat4(Vec3::ZERO, light_dir, light_up);
    // Scene bounds in light space give the depth range shared by all cascades.
    let (lo, hi) = bounds;
    let mut z_min = f32::MAX;
    let mut z_max = f32::MIN;
    for i in 0..8 {
        let c = Vec3::new(
            if i & 1 == 0 { lo.x } else { hi.x },
            if i & 2 == 0 { lo.y } else { hi.y },
            if i & 4 == 0 { lo.z } else { hi.z },
        );
        let z = light_view.transform_point3(c).z;
        z_min = z_min.min(z);
        z_max = z_max.max(z);
    }
    std::array::from_fn(|i| {
        let n = if i == 0 { near } else { far[i - 1] };
        let f = far[i];
        // Bounding sphere of the frustum slice: centre on the view axis, equidistant from the
        // near and far corner rings.
        let rn2 = (n * tan_x).powi(2) + (n * tan_y).powi(2);
        let rf2 = (f * tan_x).powi(2) + (f * tan_y).powi(2);
        let t = ((f * f + rf2) - (n * n + rn2)) / (2.0 * (f - n));
        let t = t.clamp(n, f);
        let radius = ((f - t).powi(2) + rf2).sqrt().max(((t - n).powi(2) + rn2).sqrt());
        // Quantize the radius so the projection, and with it the texel size, stays constant.
        let radius = (radius * 16.0).ceil() / 16.0;
        let center = eye + forward * t;
        let texel = 2.0 * radius / resolution as f32;
        let mut c = light_view.transform_point3(center);
        c.x = (c.x / texel).floor() * texel;
        c.y = (c.y / texel).floor() * texel;
        // Light-space z grows towards the viewer of an RH view; the ortho range covers the scene.
        let near_d = -(z_max + 1.0);
        let far_d = -(z_min - 1.0);
        // directx convention: clip depth in [0, 1].
        let proj = glam::camera::rh::proj::directx::orthographic(
            c.x - radius,
            c.x + radius,
            c.y - radius,
            c.y + radius,
            near_d,
            far_d,
        );
        Cascade {
            view_proj: proj * light_view,
            far: f,
            texel,
            texels_per_m: 1.0 / texel,
        }
    })
}

/// Frustum planes (left, right, bottom, top, near, far) of a view-projection with clip depth in
/// [0, 1]; a point is inside when dot(plane.xyz, p) + plane.w >= 0 for all six.
pub fn planes(vp: Mat4, reverse_infinite: bool) -> [Vec4; 6] {
    let row = |i: usize| Vec4::new(vp.x_axis[i], vp.y_axis[i], vp.z_axis[i], vp.w_axis[i]);
    let (r0, r1, r2, r3) = (row(0), row(1), row(2), row(3));
    let mut p = if reverse_infinite {
        // Reverse-Z: clip z <= w is the near side; the far plane is at infinity.
        [
            r3 + r0,
            r3 - r0,
            r3 + r1,
            r3 - r1,
            r3 - r2,
            Vec4::new(0.0, 0.0, 0.0, 1.0),
        ]
    } else {
        [r3 + r0, r3 - r0, r3 + r1, r3 - r1, r2, r3 - r2]
    };
    let n = if reverse_infinite { 5 } else { 6 };
    for q in &mut p[..n] {
        *q /= q.truncate().length();
    }
    p
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cascades_cover_their_slice_and_split_in_order() {
        let eye = Vec3::new(5.0, -20.0, 6.0);
        let fwd = Vec3::new(0.2, 1.0, -0.3).normalize();
        let sun = Vec3::new(0.4, -0.3, 0.85);
        let bounds = (Vec3::new(-50.0, -50.0, -1.0), Vec3::new(50.0, 50.0, 12.0));
        let cs = cascades(
            eye,
            fwd,
            Vec3::Z,
            50f32.to_radians(),
            16.0 / 9.0,
            0.05,
            80.0,
            sun,
            bounds,
            2048,
        );
        for w in cs.windows(2) {
            assert!(w[0].far < w[1].far && w[0].texel <= w[1].texel);
        }
        // Points on the view axis inside each slice project inside the cascade's clip volume.
        let mut prev = 0.05;
        for c in &cs {
            for k in 0..5 {
                let d = prev + (c.far - prev) * k as f32 / 4.0;
                let p = c.view_proj.project_point3(eye + fwd * d);
                assert!(
                    p.x.abs() <= 1.0 && p.y.abs() <= 1.0 && (0.0..=1.0).contains(&p.z),
                    "{p:?}"
                );
            }
            prev = c.far;
        }
    }
}
