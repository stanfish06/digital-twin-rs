//! Splats in binary glTF files, by the KHR_gaussian_splatting extension. Everything the scene's
//! nodes place becomes one list, with their transforms applied.

use crate::splat::{Builder, SH_C0, SH_COEFFS, ShRotation, Splat, sh_coeffs};
use anyhow::{Context, Result, bail, ensure};
use glam::{Mat3, Mat4, Quat, Vec3};
use serde::Deserialize;
use serde_json::Value;
use std::collections::HashMap;

const EXTENSION: &str = "KHR_gaussian_splatting";
const JSON: u32 = 0x4e4f_534a;
const BIN: u32 = 0x004e_4942;
/// Largest relative difference between the axis lengths of a node that still counts as uniform.
const UNIFORM: f32 = 1e-3;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Gltf {
    #[serde(default)]
    scene: usize,
    #[serde(default)]
    scenes: Vec<Scene>,
    #[serde(default)]
    nodes: Vec<Node>,
    #[serde(default)]
    meshes: Vec<Mesh>,
    #[serde(default)]
    accessors: Vec<Accessor>,
    #[serde(default)]
    buffer_views: Vec<BufferView>,
    #[serde(default)]
    buffers: Vec<Buffer>,
}

#[derive(Deserialize)]
struct Scene {
    #[serde(default)]
    nodes: Vec<usize>,
}

#[derive(Deserialize)]
struct Node {
    #[serde(default)]
    children: Vec<usize>,
    mesh: Option<usize>,
    matrix: Option<[f32; 16]>,
    translation: Option<[f32; 3]>,
    rotation: Option<[f32; 4]>,
    scale: Option<[f32; 3]>,
}

#[derive(Deserialize)]
struct Mesh {
    primitives: Vec<Primitive>,
}

#[derive(Deserialize)]
struct Primitive {
    attributes: HashMap<String, usize>,
    indices: Option<usize>,
    #[serde(default)]
    extensions: HashMap<String, Value>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct SplatExtension {
    kernel: String,
    color_space: String,
    #[serde(default)]
    extensions: HashMap<String, Value>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Accessor {
    buffer_view: Option<usize>,
    #[serde(default)]
    byte_offset: usize,
    component_type: u32,
    #[serde(default)]
    normalized: bool,
    count: usize,
    r#type: String,
    sparse: Option<Value>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct BufferView {
    buffer: usize,
    #[serde(default)]
    byte_offset: usize,
    byte_length: usize,
    byte_stride: Option<usize>,
}

#[derive(Deserialize)]
struct Buffer {
    uri: Option<String>,
}

/// An accessor whose every element lies inside the file.
struct Values<'a> {
    data: &'a [u8],
    stride: usize,
    kind: u32,
    normalized: bool,
    count: usize,
}

impl Values<'_> {
    fn width(kind: u32) -> Result<usize> {
        Ok(match kind {
            5120 | 5121 => 1,
            5122 | 5123 => 2,
            5125 | 5126 => 4,
            _ => bail!("glTF component type {kind}"),
        })
    }

    /// Component `k` of element `i`.
    fn get(&self, i: usize, k: usize) -> f32 {
        let at = |w: usize| &self.data[i * self.stride + k * w..][..w];
        let (v, top) = match self.kind {
            5120 => (at(1)[0] as i8 as f32, 127.0),
            5121 => (at(1)[0] as f32, 255.0),
            5122 => (i16::from_le_bytes([at(2)[0], at(2)[1]]) as f32, 32767.0),
            5123 => (u16::from_le_bytes([at(2)[0], at(2)[1]]) as f32, 65535.0),
            _ => {
                let b = at(4);
                let b = [b[0], b[1], b[2], b[3]];
                if self.kind == 5125 {
                    (u32::from_le_bytes(b) as f32, u32::MAX as f32)
                } else {
                    return f32::from_le_bytes(b);
                }
            }
        };
        if self.normalized { (v / top).max(-1.0) } else { v }
    }

    fn vec3(&self, i: usize) -> Vec3 {
        Vec3::new(self.get(i, 0), self.get(i, 1), self.get(i, 2))
    }
}

impl Gltf {
    fn values<'a>(&self, bin: &'a [u8], index: usize, kind: &str) -> Result<Values<'a>> {
        let a = self.accessors.get(index).context("missing accessor")?;
        ensure!(a.r#type == kind, "accessor of type {:?}, expected {kind:?}", a.r#type);
        ensure!(a.sparse.is_none(), "sparse accessors are not supported");
        let view = a.buffer_view.context("accessor without data")?;
        let view = self.buffer_views.get(view).context("missing buffer view")?;
        let uri = self.buffers.get(view.buffer).context("missing buffer")?.uri.as_ref();
        ensure!(
            view.buffer == 0 && uri.is_none(),
            "glTF data outside the file is not supported, pack it into one .glb"
        );
        let end = view
            .byte_offset
            .checked_add(view.byte_length)
            .context("buffer view size")?;
        let data = bin
            .get(view.byte_offset..end)
            .context("buffer view past the end of the file")?;
        let data = data.get(a.byte_offset..).context("accessor past its buffer view")?;
        let parts = match kind {
            "SCALAR" => 1,
            "VEC3" => 3,
            _ => 4,
        };
        let size = Values::width(a.component_type)? * parts;
        let stride = view.byte_stride.unwrap_or(size);
        ensure!(
            stride >= size,
            "buffer view stride {stride} is below the element size {size}"
        );
        if let Some(last) = a.count.checked_sub(1) {
            let need = last.checked_mul(stride).and_then(|n| n.checked_add(size));
            ensure!(need.is_some_and(|n| n <= data.len()), "accessor past its buffer view");
        }
        Ok(Values {
            data,
            stride,
            kind: a.component_type,
            normalized: a.normalized,
            count: a.count,
        })
    }
}

/// The JSON and binary chunks.
fn chunks(bytes: &[u8]) -> Result<(&[u8], &[u8])> {
    let word = |at: usize| -> Result<u32> {
        let v = bytes
            .get(at..)
            .and_then(|b| b.first_chunk())
            .context("GLB file truncated")?;
        Ok(u32::from_le_bytes(*v))
    };
    ensure!(word(4)? == 2, "GLB version {}", word(4)?);
    let (mut json, mut bin) = (None, None);
    let mut at = 12;
    while at < bytes.len() {
        let (size, kind) = (word(at)? as usize, word(at + 4)?);
        let end = (at + 8).checked_add(size).context("GLB chunk size")?;
        let data = bytes.get(at + 8..end).context("GLB file truncated")?;
        match kind {
            JSON if json.is_none() => json = Some(data),
            BIN if bin.is_none() => bin = Some(data),
            _ => {}
        }
        at = end;
    }
    Ok((json.context("GLB file without JSON")?, bin.unwrap_or_default()))
}

/// Most placed splat primitives in a file.
const MAX_PRIMITIVES: usize = 65_536;

pub fn read(bytes: &[u8]) -> Result<Builder> {
    let (json, bin) = chunks(bytes)?;
    let gltf: Gltf = serde_json::from_slice(json).context("glTF JSON")?;
    // (primitive, its extension, where its node stands)
    let mut found: Vec<(&Primitive, SplatExtension, Mat4)> = Vec::new();
    let roots = gltf.scenes.get(gltf.scene).context("glTF file without a scene")?;
    let mut queue: Vec<(usize, Mat4)> = roots.nodes.iter().map(|n| (*n, Mat4::IDENTITY)).collect();
    let mut seen = vec![false; gltf.nodes.len()];
    while let Some((n, parent)) = queue.pop() {
        let node = gltf.nodes.get(n).context("missing node")?;
        // Nodes form a tree, so a second visit means a loop.
        ensure!(!std::mem::replace(&mut seen[n], true), "node {n} has two parents");
        let local = match &node.matrix {
            Some(m) => Mat4::from_cols_array(m),
            None => Mat4::from_scale_rotation_translation(
                node.scale.map_or(Vec3::ONE, Vec3::from_array),
                node.rotation.map_or(Quat::IDENTITY, Quat::from_array),
                node.translation.map_or(Vec3::ZERO, Vec3::from_array),
            ),
        };
        let world = parent * local;
        queue.extend(node.children.iter().map(|c| (*c, world)));
        let Some(mesh) = node.mesh else { continue };
        for p in &gltf.meshes.get(mesh).context("missing mesh")?.primitives {
            if let Some(e) = p.extensions.get(EXTENSION) {
                // Many nodes can name one mesh, so a small file can ask for any number of them.
                ensure!(
                    found.len() < MAX_PRIMITIVES,
                    "more than {MAX_PRIMITIVES} splat primitives"
                );
                found.push((p, SplatExtension::deserialize(e).context(EXTENSION)?, world));
            }
        }
    }
    ensure!(!found.is_empty(), "the GLB file has no {EXTENSION} primitives");
    let degree_of = |p: &Primitive| {
        (1..=3)
            .take_while(|d| p.attributes.contains_key(&format!("{EXTENSION}:SH_DEGREE_{d}_COEF_0")))
            .count() as u32
    };
    let degree = found.iter().map(|(p, ..)| degree_of(p)).max().unwrap_or(0);
    let space = found[0].1.color_space.clone();
    let linear = match space.as_str() {
        "srgb_rec709_display" => false,
        "lin_rec709_display" => true,
        s => bail!("splat color space {s:?} is not supported"),
    };
    let mut out = Builder::new(degree, false, linear);
    for (p, e, world) in &found {
        if let Some(name) = e.extensions.keys().next() {
            bail!("splats compressed with {name} are not supported");
        }
        ensure!(p.indices.is_none(), "splats picked by an index list are not supported");
        ensure!(e.kernel == "ellipse", "splat kernel {:?} is not supported", e.kernel);
        ensure!(e.color_space == space, "splats in two color spaces");
        let values = |name: &str, kind: &str| {
            let index = p
                .attributes
                .get(name)
                .with_context(|| format!("splats without {name}"))?;
            gltf.values(bin, *index, kind).with_context(|| name.to_string())
        };
        let own = |name: &str, kind: &str| values(&format!("{EXTENSION}:{name}"), kind);
        let positions = values("POSITION", "VEC3")?;
        let rotations = own("ROTATION", "VEC4")?;
        let scales = own("SCALE", "VEC3")?;
        let opacities = own("OPACITY", "SCALAR")?;
        let base = own("SH_DEGREE_0_COEF_0", "VEC3")?;
        let mut sh = Vec::with_capacity(SH_COEFFS);
        for d in 1..=degree_of(p) {
            for c in 0..2 * d + 1 {
                sh.push(own(&format!("SH_DEGREE_{d}_COEF_{c}"), "VEC3")?);
            }
        }
        debug_assert_eq!(sh.len(), sh_coeffs(degree_of(p)));
        let lists = [&positions, &rotations, &scales, &opacities, &base];
        ensure!(
            lists.into_iter().chain(&sh).all(|v| v.count == positions.count),
            "splat attributes of different lengths"
        );

        let m = Mat3::from_mat4(*world);
        let size = Vec3::from_array([0, 1, 2].map(|k| m.col(k).length()));
        ensure!(
            m.determinant() > 0.0 && size.max_element() - size.min_element() <= UNIFORM * size.max_element(),
            "splats under a node that stretches or mirrors them are not supported"
        );
        let turn = Quat::from_mat3(&Mat3::from_cols(
            m.col(0) / size.x,
            m.col(1) / size.y,
            m.col(2) / size.z,
        ));
        let turned = turn.angle_between(Quat::IDENTITY) > 1e-6;
        let sh_turn = ShRotation::new(turn);
        for i in 0..positions.count {
            let mut coeffs = [Vec3::ZERO; SH_COEFFS];
            for (c, v) in coeffs.iter_mut().zip(&sh) {
                *c = v.vec3(i);
            }
            if turned && !sh.is_empty() {
                coeffs = sh_turn.apply(&coeffs);
            }
            let q = [0, 1, 2, 3].map(|k| rotations.get(i, k));
            out.push(&Splat {
                position: world.transform_point3(positions.vec3(i)),
                rotation: turn * Quat::from_array(q),
                scale: scales.vec3(i) * size.x,
                opacity: opacities.get(i, 0),
                color: base.vec3(i) * SH_C0 + 0.5,
                sh: coeffs,
            })?;
        }
    }
    Ok(out)
}
