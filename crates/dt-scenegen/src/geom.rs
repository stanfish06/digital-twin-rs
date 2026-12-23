//! Triangle meshes for CAD-like parts: boxes, prisms, tubes, pipe bends.
//! Z is up, units are meters, triangles wind counter-clockwise seen from outside.

use glam::{Affine3A, Vec3};
use std::f32::consts::TAU;

#[derive(Clone, Debug, Default)]
pub struct MeshData {
    pub name: String,
    pub positions: Vec<[f32; 3]>,
    pub normals: Vec<[f32; 3]>,
    pub indices: Vec<u32>,
}

impl MeshData {
    pub fn named(name: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            ..Default::default()
        }
    }

    pub fn triangle_count(&self) -> usize {
        self.indices.len() / 3
    }

    fn vertex(&mut self, p: Vec3, n: Vec3) -> u32 {
        self.positions.push(p.to_array());
        self.normals.push(n.to_array());
        (self.positions.len() - 1) as u32
    }

    fn tri(&mut self, a: u32, b: u32, c: u32) {
        self.indices.extend_from_slice(&[a, b, c]);
    }

    /// Appends `other` transformed by `xf`, so one part can be built from several primitives.
    pub fn append(&mut self, other: &MeshData, xf: Affine3A) -> &mut Self {
        let base = self.positions.len() as u32;
        for (p, n) in other.positions.iter().zip(&other.normals) {
            self.positions.push(xf.transform_point3(Vec3::from(*p)).to_array());
            self.normals
                .push(xf.transform_vector3(Vec3::from(*n)).normalize_or_zero().to_array());
        }
        self.indices.extend(other.indices.iter().map(|i| i + base));
        self
    }

    pub fn with(mut self, other: &MeshData, xf: Affine3A) -> Self {
        self.append(other, xf);
        self
    }

    /// Axis-aligned bounds of the positions.
    pub fn bounds(&self) -> (Vec3, Vec3) {
        self.positions
            .iter()
            .fold((Vec3::splat(f32::MAX), Vec3::splat(f32::MIN)), |(lo, hi), p| {
                let p = Vec3::from(*p);
                (lo.min(p), hi.max(p))
            })
    }
}

/// Box centered at the origin.
pub fn cuboid(size: Vec3) -> MeshData {
    let h = size * 0.5;
    let mut m = MeshData::default();
    // (normal, u axis, v axis); u x v = normal keeps the winding outward.
    let faces = [
        (Vec3::X, Vec3::Y, Vec3::Z),
        (Vec3::NEG_X, Vec3::NEG_Y, Vec3::Z),
        (Vec3::Y, Vec3::NEG_X, Vec3::Z),
        (Vec3::NEG_Y, Vec3::X, Vec3::Z),
        (Vec3::Z, Vec3::X, Vec3::Y),
        (Vec3::NEG_Z, Vec3::NEG_X, Vec3::Y),
    ];
    for (n, u, v) in faces {
        let c = n * h;
        let (eu, ev) = (u * h, v * h);
        let a = m.vertex(c - eu - ev, n);
        let b = m.vertex(c + eu - ev, n);
        let cc = m.vertex(c + eu + ev, n);
        let d = m.vertex(c - eu + ev, n);
        m.tri(a, b, cc);
        m.tri(a, cc, d);
    }
    m
}

/// Box with its bottom face centered at the origin.
pub fn block(size: Vec3) -> MeshData {
    MeshData::default().with(&cuboid(size), Affine3A::from_translation(Vec3::Z * size.z * 0.5))
}

/// Closed body of rectangles stacked along +Z, each given as (half width in x, half width in y, z)
/// from the bottom up, with flat walls between them.
pub fn stack(rects: &[(f32, f32, f32)]) -> MeshData {
    let mut m = MeshData::default();
    let corners = |&(x, y, z): &(f32, f32, f32)| {
        [(-1.0, -1.0), (1.0, -1.0), (1.0, 1.0), (-1.0, 1.0)].map(|(u, v)| Vec3::new(u * x, v * y, z))
    };
    let mut quad = |p: [Vec3; 4]| {
        // Across the diagonals, so a wall with one short edge still has a normal.
        let n = (p[2] - p[0]).cross(p[3] - p[1]).normalize();
        let [a, b, c, d] = p.map(|p| m.vertex(p, n));
        m.tri(a, b, c);
        m.tri(a, c, d);
    };
    for w in rects.windows(2) {
        let (lo, hi) = (corners(&w[0]), corners(&w[1]));
        for i in 0..4 {
            let j = (i + 1) % 4;
            quad([lo[i], lo[j], hi[j], hi[i]]);
        }
    }
    if let (Some(first), Some(last)) = (rects.first(), rects.last()) {
        let [a, b, c, d] = corners(first);
        quad([d, c, b, a]);
        quad(corners(last));
    }
    m
}

/// Prism around +Z from z = 0 to z = `height`. `smooth` shares normals around the side
/// (cylinder); otherwise each side face is flat (hex head, square post).
pub fn prism(radius: f32, height: f32, segments: u32, smooth: bool, caps: bool) -> MeshData {
    let seg = segments.max(3);
    let mut m = MeshData::default();
    let ring = |i: u32| {
        let a = i as f32 / seg as f32 * TAU;
        Vec3::new(a.cos(), a.sin(), 0.0)
    };
    let top = Vec3::Z * height;
    if smooth {
        let first = m.positions.len() as u32;
        for i in 0..=seg {
            let d = ring(i);
            m.vertex(d * radius, d);
            m.vertex(d * radius + top, d);
        }
        for i in 0..seg {
            let (b0, t0, b1, t1) = (first + 2 * i, first + 2 * i + 1, first + 2 * i + 2, first + 2 * i + 3);
            m.tri(b0, b1, t1);
            m.tri(b0, t1, t0);
        }
    } else {
        for i in 0..seg {
            let (d0, d1) = (ring(i), ring(i + 1));
            let n = (d0 + d1).normalize();
            let b0 = m.vertex(d0 * radius, n);
            let b1 = m.vertex(d1 * radius, n);
            let t1 = m.vertex(d1 * radius + top, n);
            let t0 = m.vertex(d0 * radius + top, n);
            m.tri(b0, b1, t1);
            m.tri(b0, t1, t0);
        }
    }
    if caps {
        for (z, n) in [(0.0, Vec3::NEG_Z), (height, Vec3::Z)] {
            let c = m.vertex(Vec3::Z * z, n);
            let first = m.positions.len() as u32;
            for i in 0..seg {
                m.vertex(ring(i) * radius + Vec3::Z * z, n);
            }
            for i in 0..seg {
                let (a, b) = (first + i, first + (i + 1) % seg);
                if n.z > 0.0 { m.tri(c, a, b) } else { m.tri(c, b, a) }
            }
        }
    }
    m
}

/// Hollow cylinder around +Z from z = 0 to z = `height`, with annular end faces.
pub fn tube(outer: f32, inner: f32, height: f32, segments: u32) -> MeshData {
    let seg = segments.max(3);
    let mut m = prism(outer, height, seg, true, false);
    let first = m.positions.len() as u32;
    for i in 0..=seg {
        let a = i as f32 / seg as f32 * TAU;
        let d = Vec3::new(a.cos(), a.sin(), 0.0);
        m.vertex(d * inner, -d);
        m.vertex(d * inner + Vec3::Z * height, -d);
    }
    for i in 0..seg {
        let (b0, t0, b1, t1) = (first + 2 * i, first + 2 * i + 1, first + 2 * i + 2, first + 2 * i + 3);
        m.tri(b0, t1, b1);
        m.tri(b0, t0, t1);
    }
    for (z, n) in [(0.0, Vec3::NEG_Z), (height, Vec3::Z)] {
        let first = m.positions.len() as u32;
        for i in 0..seg {
            let a = i as f32 / seg as f32 * TAU;
            let d = Vec3::new(a.cos(), a.sin(), 0.0);
            m.vertex(d * outer + Vec3::Z * z, n);
            m.vertex(d * inner + Vec3::Z * z, n);
        }
        for i in 0..seg {
            let j = (i + 1) % seg;
            let (o0, i0, o1, i1) = (first + 2 * i, first + 2 * i + 1, first + 2 * j, first + 2 * j + 1);
            if n.z > 0.0 {
                m.tri(i0, o0, o1);
                m.tri(i0, o1, i1);
            } else {
                m.tri(o0, i0, o1);
                m.tri(o1, i0, i1);
            }
        }
    }
    m
}

/// Pipe bend: a torus section of `angle` radians around +Z, bend radius `bend`, pipe radius
/// `radius`. Starts on the +X axis with its axis along +Y. Ends are open.
pub fn bend(bend: f32, radius: f32, angle: f32, seg_bend: u32, seg_pipe: u32) -> MeshData {
    let (sb, sp) = (seg_bend.max(2), seg_pipe.max(3));
    let mut m = MeshData::default();
    for i in 0..=sb {
        let t = i as f32 / sb as f32 * angle;
        let (ct, st) = (t.cos(), t.sin());
        for j in 0..=sp {
            let f = j as f32 / sp as f32 * TAU;
            let n = Vec3::new(f.cos() * ct, f.cos() * st, f.sin());
            let p = Vec3::new(ct * bend, st * bend, 0.0) + n * radius;
            m.vertex(p, n);
        }
    }
    let row = sp + 1;
    for i in 0..sb {
        for j in 0..sp {
            let (a, b, c, d) = (i * row + j, (i + 1) * row + j, (i + 1) * row + j + 1, i * row + j + 1);
            m.tri(a, b, c);
            m.tri(a, c, d);
        }
    }
    m
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Signed volume by the divergence theorem; positive means outward winding.
    fn volume(m: &MeshData) -> f32 {
        m.indices
            .chunks(3)
            .map(|t| {
                let [a, b, c] = [0, 1, 2].map(|k| Vec3::from(m.positions[t[k] as usize]));
                a.dot(b.cross(c)) / 6.0
            })
            .sum()
    }

    #[test]
    fn closed_shapes_have_outward_winding_and_expected_volume() {
        assert!((volume(&cuboid(Vec3::new(1.0, 2.0, 3.0))) - 6.0).abs() < 1e-4);
        let cyl = prism(1.0, 2.0, 256, true, true);
        assert!((volume(&cyl) - std::f32::consts::PI * 2.0).abs() < 0.01);
        let hex = prism(1.0, 1.0, 6, false, true);
        assert!(volume(&hex) > 2.5 && volume(&hex) < 2.7);
        let t = tube(1.0, 0.5, 1.0, 256);
        assert!((volume(&t) - std::f32::consts::PI * 0.75).abs() < 0.01);
    }
}
