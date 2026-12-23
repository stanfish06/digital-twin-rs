//! The parts of binary glTF 2.0 that the splat and the mesh reader share: the file's chunks, its JSON
//! and accessors that are known to lie inside the file.

use anyhow::{Context, Result, bail, ensure};
use glam::{DMat4, DQuat, DVec3, Quat, Vec3};
use serde::Deserialize;
use serde_json::Value;
use std::collections::HashMap;

const JSON: u32 = 0x4e4f_534a;
const BIN: u32 = 0x004e_4942;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Gltf {
    #[serde(default)]
    pub scene: usize,
    #[serde(default)]
    pub scenes: Vec<Scene>,
    #[serde(default)]
    pub nodes: Vec<Node>,
    #[serde(default)]
    pub meshes: Vec<Mesh>,
    #[serde(default)]
    pub accessors: Vec<Accessor>,
    #[serde(default)]
    pub buffer_views: Vec<BufferView>,
    #[serde(default)]
    pub buffers: Vec<Buffer>,
    #[serde(default)]
    pub materials: Vec<Material>,
    #[serde(default)]
    pub textures: Vec<Texture>,
    #[serde(default)]
    pub samplers: Vec<Sampler>,
    #[serde(default)]
    pub images: Vec<Image>,
    #[serde(default)]
    pub extensions_required: Vec<String>,
}

#[derive(Deserialize)]
pub struct Scene {
    #[serde(default)]
    pub nodes: Vec<usize>,
}

#[derive(Deserialize)]
pub struct Node {
    #[serde(default)]
    pub children: Vec<usize>,
    pub mesh: Option<usize>,
    pub matrix: Option<[f64; 16]>,
    pub translation: Option<[f64; 3]>,
    pub rotation: Option<[f32; 4]>,
    pub scale: Option<[f32; 3]>,
    pub name: Option<String>,
}

#[derive(Deserialize)]
pub struct Mesh {
    pub primitives: Vec<Primitive>,
}

#[derive(Deserialize)]
pub struct Primitive {
    pub attributes: HashMap<String, usize>,
    pub indices: Option<usize>,
    pub material: Option<usize>,
    /// Topology: 4 is a triangle list.
    #[serde(default = "triangles")]
    pub mode: u32,
    #[serde(default)]
    pub extensions: HashMap<String, Value>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Accessor {
    pub buffer_view: Option<usize>,
    #[serde(default)]
    pub byte_offset: usize,
    pub component_type: u32,
    #[serde(default)]
    pub normalized: bool,
    pub count: usize,
    pub r#type: String,
    pub sparse: Option<Value>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BufferView {
    pub buffer: usize,
    #[serde(default)]
    pub byte_offset: usize,
    pub byte_length: usize,
    pub byte_stride: Option<usize>,
}

#[derive(Deserialize)]
pub struct Buffer {
    pub uri: Option<String>,
}

fn triangles() -> u32 {
    4
}

fn white() -> [f32; 4] {
    [1.0; 4]
}

fn half() -> f32 {
    0.5
}

fn repeat() -> u32 {
    10497
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Material {
    #[serde(default)]
    pub pbr_metallic_roughness: Option<Pbr>,
    #[serde(default)]
    pub alpha_mode: Option<String>,
    #[serde(default = "half")]
    pub alpha_cutoff: f32,
    #[serde(default)]
    pub extensions: HashMap<String, Value>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Pbr {
    #[serde(default = "white")]
    pub base_color_factor: [f32; 4],
    pub base_color_texture: Option<TextureInfo>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TextureInfo {
    pub index: usize,
    #[serde(default)]
    pub tex_coord: u32,
    #[serde(default)]
    pub extensions: HashMap<String, Value>,
}

#[derive(Deserialize)]
pub struct Texture {
    pub sampler: Option<usize>,
    pub source: Option<usize>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Sampler {
    #[serde(default = "repeat")]
    pub wrap_s: u32,
    #[serde(default = "repeat")]
    pub wrap_t: u32,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Image {
    pub buffer_view: Option<usize>,
}

/// An accessor whose every element lies inside the file.
pub struct Values<'a> {
    pub data: &'a [u8],
    pub stride: usize,
    pub kind: u32,
    pub normalized: bool,
    pub count: usize,
}

impl Values<'_> {
    pub fn width(kind: u32) -> Result<usize> {
        Ok(match kind {
            5120 | 5121 => 1,
            5122 | 5123 => 2,
            5125 | 5126 => 4,
            _ => bail!("glTF component type {kind}"),
        })
    }

    /// Component `k` of element `i`.
    pub fn get(&self, i: usize, k: usize) -> f32 {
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

    /// Element `i` of a list of whole numbers. Floats round exactly only up to 2^24.
    pub fn index(&self, i: usize) -> Result<u32> {
        let at = &self.data[i * self.stride..];
        Ok(match self.kind {
            5121 => at[0] as u32,
            5123 => u16::from_le_bytes([at[0], at[1]]) as u32,
            5125 => u32::from_le_bytes([at[0], at[1], at[2], at[3]]),
            k => bail!("glTF indices of component type {k}"),
        })
    }

    pub fn vec3(&self, i: usize) -> Vec3 {
        Vec3::new(self.get(i, 0), self.get(i, 1), self.get(i, 2))
    }
}

impl Gltf {
    /// The bytes of a buffer view, which have to lie in the file itself.
    pub fn view<'a>(&self, bin: &'a [u8], view: &BufferView) -> Result<&'a [u8]> {
        let uri = self.buffers.get(view.buffer).context("missing buffer")?.uri.as_ref();
        ensure!(
            view.buffer == 0 && uri.is_none(),
            "glTF data outside the file is not supported, pack it into one .glb"
        );
        let end = view
            .byte_offset
            .checked_add(view.byte_length)
            .context("buffer view size")?;
        bin.get(view.byte_offset..end)
            .context("buffer view past the end of the file")
    }

    /// The accessor `index`, which has to hold elements of `kind` ("VEC3", ...).
    pub fn values<'a>(&self, bin: &'a [u8], index: usize, kind: &str) -> Result<Values<'a>> {
        let a = self.accessors.get(index).context("missing accessor")?;
        ensure!(a.r#type == kind, "accessor of type {:?}, expected {kind:?}", a.r#type);
        ensure!(a.sparse.is_none(), "sparse accessors are not supported");
        let view = a.buffer_view.context("accessor without data")?;
        let view = self.buffer_views.get(view).context("missing buffer view")?;
        let data = self.view(bin, view)?;
        let data = data.get(a.byte_offset..).context("accessor past its buffer view")?;
        let parts = match kind {
            "SCALAR" => 1,
            "VEC2" => 2,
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
pub fn chunks(bytes: &[u8]) -> Result<(&[u8], &[u8])> {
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

/// A node of the scene that has a mesh, with the node's transform to the scene and the nodes it hangs
/// under, itself first.
pub struct Placed {
    pub mesh: usize,
    pub world: DMat4,
    pub chain: Vec<usize>,
}

/// Most entries in all `Placed::chain`s together: a deep chain of nodes in a small file would
/// otherwise fill the memory.
const MAX_LINKS: usize = 2_000_000;

impl Gltf {
    pub fn parse(bytes: &[u8]) -> Result<(Self, &[u8])> {
        let (json, bin) = chunks(bytes)?;
        Ok((serde_json::from_slice(json).context("glTF JSON")?, bin))
    }

    /// Every node of the scene that has a mesh.
    pub fn placed(&self) -> Result<Vec<Placed>> {
        let roots = self.scenes.get(self.scene).context("glTF file without a scene")?;
        let mut out = Vec::new();
        let mut queue: Vec<(usize, DMat4, Option<usize>, usize)> =
            roots.nodes.iter().map(|n| (*n, DMat4::IDENTITY, None, 1)).collect();
        let mut links = 0;
        let mut parents = vec![None; self.nodes.len()];
        let mut seen = vec![false; self.nodes.len()];
        while let Some((n, above, parent, depth)) = queue.pop() {
            let node = self.nodes.get(n).context("missing node")?;
            // Nodes form a tree, so a second visit means a loop.
            ensure!(!std::mem::replace(&mut seen[n], true), "node {n} has two parents");
            parents[n] = parent;
            let world = above * node.local();
            queue.extend(node.children.iter().map(|c| (*c, world, Some(n), depth + 1)));
            if let Some(mesh) = node.mesh {
                links += depth;
                ensure!(links <= MAX_LINKS, "the nodes are nested too deep");
                let chain = std::iter::successors(Some(n), |n| parents[*n]).collect();
                out.push(Placed { mesh, world, chain });
            }
        }
        Ok(out)
    }
}

impl Node {
    fn local(&self) -> DMat4 {
        match &self.matrix {
            Some(m) => DMat4::from_cols_array(m),
            None => DMat4::from_scale_rotation_translation(
                self.scale.map_or(DVec3::ONE, |s| Vec3::from_array(s).as_dvec3()),
                self.rotation
                    .map_or(DQuat::IDENTITY, |r| Quat::from_array(r).normalize().as_dquat()),
                self.translation.map_or(DVec3::ZERO, DVec3::from_array),
            ),
        }
    }
}
