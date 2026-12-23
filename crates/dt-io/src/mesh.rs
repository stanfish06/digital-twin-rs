//! Textured triangle meshes in binary glTF files, for site maps (record D46). Everything the scene's
//! nodes place becomes one list of triangles with Z up, in meters from `Mesh::origin`.

use crate::gltf::{Gltf, Material as GltfMaterial, Primitive, Values};
use anyhow::{Context, Result, bail, ensure};
use bytemuck::{Pod, Zeroable};
use glam::{DMat3, DVec3, Mat3, Vec2, Vec3};
use std::collections::HashMap;
use std::collections::hash_map::Entry;
use std::sync::Arc;
use zune_jpeg::zune_core::bytestream::ZCursor;

/// Most vertices and triangles of a map with every instance counted: what fits a WebGPU buffer of
/// default size.
const MAX_VERTICES: usize = 4_000_000;
const MAX_TRIANGLES: usize = 8_000_000;
/// Longest side in pixels of an image in the file, and of one after decoding: the largest texture of
/// a WebGPU device with default limits.
const MAX_IMAGE_SIDE: usize = 16_384;
const MAX_TEXTURE_SIDE: u32 = 8192;
/// Most pixels of all images of a file together: 1 GB decoded.
const MAX_PIXELS: usize = MAX_IMAGE_SIDE * MAX_IMAGE_SIDE;
/// Triangles that share a box in the search for what a ray hits.
const RUN: usize = 256;
/// Extensions that a file may require. Quantized attributes are read like any others.
const SUPPORTED: [&str; 3] = ["KHR_materials_unlit", "KHR_mesh_quantization", TEXTURE_TRANSFORM];
const TEXTURE_TRANSFORM: &str = "KHR_texture_transform";

/// Layout of the renderer's map vertex buffer (`dt_renderer::MapVertex`).
#[repr(C)]
#[derive(Clone, Copy, Debug, Pod, Zeroable)]
pub struct Vertex {
    pub position: [f32; 3],
    /// Signed bytes; all zero where the file has no normal.
    pub normal: [i8; 4],
    pub uv: [f32; 2],
    /// Vertex color, sRGB.
    pub color: [u8; 4],
    /// Index into `Mesh::objects`.
    pub object: u32,
}

/// A node with a mesh.
#[derive(Clone, Debug, PartialEq)]
pub struct Object {
    /// Names of the node and the nodes it hangs under, its own first. Nodes without one are left out.
    pub names: Vec<Arc<str>>,
    pub min: Vec3,
    pub max: Vec3,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Alpha {
    Opaque,
    /// Pixels below this alpha are holes.
    Mask(f32),
    Blend,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Wrap {
    Clamp,
    Mirror,
    Repeat,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Material {
    /// Linear color, multiplied with the image.
    pub color: [f32; 4],
    /// Index into `Mesh::images`; None too when nothing in the scene has this material.
    pub image: Option<usize>,
    pub wrap: [Wrap; 2],
    pub alpha: Alpha,
    /// The colors already hold the light, as in models made from photos.
    pub unlit: bool,
}

/// The triangles of one material: a range of `Mesh::indices`.
#[derive(Clone, Debug, PartialEq)]
pub struct Draw {
    pub indices: std::ops::Range<u32>,
    pub material: usize,
}

/// A PNG or JPEG file.
pub struct Encoded(Vec<u8>);

/// sRGB pixels, row by row from the top.
pub struct Image {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

pub struct Mesh {
    pub vertices: Vec<Vertex>,
    pub indices: Vec<u32>,
    pub draws: Vec<Draw>,
    pub materials: Vec<Material>,
    pub objects: Vec<Object>,
    pub images: Vec<Encoded>,
    /// What was subtracted from the positions: the middle of the ground area, which may be far from
    /// the file's own origin.
    pub origin: DVec3,
    pub min: Vec3,
    pub max: Vec3,
    /// Box of every `RUN` triangles.
    runs: Vec<(Vec3, Vec3)>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Hit {
    pub distance: f32,
    pub object: u32,
}

/// glTF has Y up and Z to the viewer.
const Z_UP: DMat3 = DMat3::from_cols(DVec3::X, DVec3::Z, DVec3::NEG_Y);

/// Where a texture's coordinates are read from and how they are moved.
struct UvMap {
    set: u32,
    offset: Vec2,
    turn: f32,
    scale: Vec2,
}

fn uv_map(m: &GltfMaterial) -> UvMap {
    let mut out = UvMap {
        set: 0,
        offset: Vec2::ZERO,
        turn: 0.0,
        scale: Vec2::ONE,
    };
    let Some(t) = m
        .pbr_metallic_roughness
        .as_ref()
        .and_then(|p| p.base_color_texture.as_ref())
    else {
        return out;
    };
    out.set = t.tex_coord;
    if let Some(e) = t.extensions.get(TEXTURE_TRANSFORM) {
        let pair = |name: &str, or: Vec2| {
            let v = |i: usize| e[name][i].as_f64().map(|v| v as f32);
            Vec2::new(v(0).unwrap_or(or.x), v(1).unwrap_or(or.y))
        };
        out.offset = pair("offset", Vec2::ZERO);
        out.scale = pair("scale", Vec2::ONE);
        out.turn = e["rotation"].as_f64().unwrap_or(0.0) as f32;
        out.set = e["texCoord"].as_u64().map_or(out.set, |s| s as u32);
    }
    out
}

impl UvMap {
    fn apply(&self, uv: Vec2) -> Vec2 {
        let (s, c) = self.turn.sin_cos();
        let p = uv * self.scale;
        self.offset + Vec2::new(c * p.x + s * p.y, c * p.y - s * p.x)
    }
}

fn wrap(mode: u32) -> Wrap {
    match mode {
        33071 => Wrap::Clamp,
        33648 => Wrap::Mirror,
        _ => Wrap::Repeat,
    }
}

fn srgb(v: f32) -> u8 {
    let v = v.clamp(0.0, 1.0);
    let v = if v <= 0.003_130_8 {
        v * 12.92
    } else {
        1.055 * v.powf(1.0 / 2.4) - 0.055
    };
    (v * 255.0).round() as u8
}

/// Corner numbers of a primitive as a triangle list of at most `room` triangles; none for points and
/// lines.
fn triangles(p: &Primitive, gltf: &Gltf, bin: &[u8], vertices: usize, room: usize) -> Result<Vec<u32>> {
    let given = p
        .indices
        .map(|i| gltf.values(bin, i, "SCALAR").context("indices"))
        .transpose()?;
    let count = given.as_ref().map_or(vertices, |v| v.count);
    let triangles = match p.mode {
        4 => count / 3,
        5 | 6 => count.saturating_sub(2),
        _ => return Ok(Vec::new()),
    };
    ensure!(triangles <= room, "more than {MAX_TRIANGLES} triangles");
    let list = match given {
        Some(v) => (0..v.count).map(|i| v.index(i)).collect::<Result<Vec<_>>>()?,
        None => (0..vertices as u32).collect(),
    };
    ensure!(
        list.iter().all(|i| (*i as usize) < vertices),
        "an index is past the last vertex"
    );
    Ok(match p.mode {
        4 => {
            ensure!(list.len().is_multiple_of(3), "{} indices of triangles", list.len());
            list
        }
        5 => list.windows(3).flatten().copied().collect(),
        _ => {
            let first = list.first().copied().unwrap_or(0);
            let rest = list.get(1..).unwrap_or_default();
            rest.windows(2).flat_map(|w| [first, w[0], w[1]]).collect()
        }
    })
}

/// A node's mesh part that the map shows.
struct Part<'a> {
    primitive: &'a Primitive,
    positions: Values<'a>,
    corners: Vec<u32>,
}

impl Mesh {
    /// Reads a `.glb` file. Images stay encoded, see [`decode`].
    pub fn from_bytes(bytes: &[u8]) -> Result<Self> {
        ensure!(bytes.starts_with(b"glTF"), "not a binary glTF file (.glb)");
        let (gltf, bin) = Gltf::parse(bytes)?;
        if let Some(e) = gltf
            .extensions_required
            .iter()
            .find(|e| !SUPPORTED.contains(&e.as_str()))
        {
            bail!("the file needs {e}, which is not supported; export it without compression");
        }
        let placed = gltf.placed()?;

        // Parts are shared by the nodes that place them.
        let mut parts: HashMap<usize, Vec<Part>> = HashMap::new();
        let (mut vertex_count, mut triangle_count) = (0, 0);
        // Triangles in `parts`, where many primitives can share one index list of the file.
        let mut held = 0;
        for node in &placed {
            if let Entry::Vacant(e) = parts.entry(node.mesh) {
                let mesh = gltf.meshes.get(node.mesh).context("missing mesh")?;
                let mut list = Vec::new();
                for p in &mesh.primitives {
                    let Some(at) = p.attributes.get("POSITION") else {
                        continue;
                    };
                    let positions = gltf.values(bin, *at, "VEC3").context("POSITION")?;
                    ensure!(positions.count <= MAX_VERTICES, "more than {MAX_VERTICES} vertices");
                    let corners = triangles(p, &gltf, bin, positions.count, MAX_TRIANGLES - held)?;
                    held += corners.len() / 3;
                    if !corners.is_empty() {
                        list.push(Part {
                            primitive: p,
                            positions,
                            corners,
                        });
                    }
                }
                e.insert(list);
            }
            for p in &parts[&node.mesh] {
                vertex_count += p.positions.count;
                triangle_count += p.corners.len() / 3;
            }
            // Many nodes can name one mesh, so a small file can ask for any number of triangles.
            ensure!(
                vertex_count <= MAX_VERTICES && triangle_count <= MAX_TRIANGLES,
                "a map can have {MAX_VERTICES} vertices and {MAX_TRIANGLES} triangles, with every instance counted"
            );
        }
        ensure!(triangle_count > 0, "the file has no triangles");

        // The boxes of the nodes, in f64: a georeferenced file is far from its origin.
        let to_site = |node: &crate::gltf::Placed, p: Vec3| Z_UP * node.world.transform_point3(p.as_dvec3());
        let (mut lo, mut hi) = (DVec3::INFINITY, DVec3::NEG_INFINITY);
        for node in &placed {
            for p in &parts[&node.mesh] {
                for i in 0..p.positions.count {
                    let v = to_site(node, p.positions.vec3(i));
                    ensure!(v.is_finite(), "a vertex position is not a number");
                    (lo, hi) = (lo.min(v), hi.max(v));
                }
            }
        }
        let origin = DVec3::new((lo.x + hi.x) / 2.0, (lo.y + hi.y) / 2.0, lo.z);

        let mut materials: Vec<Material> = gltf.materials.iter().map(|m| material(m, &gltf)).collect();
        let uv_maps: Vec<UvMap> = gltf.materials.iter().map(uv_map).collect();
        // Primitives without a material are white.
        let plain = materials.len();
        materials.push(Material {
            color: [1.0; 4],
            image: None,
            wrap: [Wrap::Repeat; 2],
            alpha: Alpha::Opaque,
            unlit: false,
        });

        let names: Vec<Option<Arc<str>>> = gltf.nodes.iter().map(|n| n.name.as_deref().map(Arc::from)).collect();
        let mut vertices = Vec::with_capacity(vertex_count);
        let mut objects = Vec::new();
        let mut by_material: Vec<Vec<u32>> = vec![Vec::new(); materials.len()];
        for node in &placed {
            let (mut min, mut max) = (Vec3::INFINITY, Vec3::NEG_INFINITY);
            let normal_turn: Mat3 = (Z_UP * DMat3::from_mat4(node.world)).inverse().transpose().as_mat3();
            for part in &parts[&node.mesh] {
                let p = part.primitive;
                let own = p.material.unwrap_or(plain);
                ensure!(own < materials.len(), "missing material");
                let attribute = |name: &str, kind: &str| -> Result<Option<Values>> {
                    let Some(i) = p.attributes.get(name) else {
                        return Ok(None);
                    };
                    let v = gltf.values(bin, *i, kind).with_context(|| name.to_string())?;
                    ensure!(
                        v.count == part.positions.count,
                        "{name} has another length than POSITION"
                    );
                    Ok(Some(v))
                };
                let normals = attribute("NORMAL", "VEC3")?;
                let map = uv_maps.get(own);
                let uvs = attribute(&format!("TEXCOORD_{}", map.map_or(0, |m| m.set)), "VEC2")?;
                let with_alpha = p
                    .attributes
                    .get("COLOR_0")
                    .and_then(|i| gltf.accessors.get(*i))
                    .is_some_and(|a| a.r#type == "VEC4");
                let colors = attribute("COLOR_0", if with_alpha { "VEC4" } else { "VEC3" })?;
                let first = vertices.len() as u32;
                for i in 0..part.positions.count {
                    let position = (to_site(node, part.positions.vec3(i)) - origin).as_vec3();
                    (min, max) = (min.min(position), max.max(position));
                    let normal = normals
                        .as_ref()
                        .map_or(Vec3::ZERO, |n| (normal_turn * n.vec3(i)).normalize_or_zero());
                    let uv = uvs.as_ref().map_or(Vec2::ZERO, |v| Vec2::new(v.get(i, 0), v.get(i, 1)));
                    let uv = map.map_or(uv, |m| m.apply(uv));
                    let color = colors.as_ref().map_or([255; 4], |c| {
                        let a = if with_alpha { c.get(i, 3).clamp(0.0, 1.0) } else { 1.0 };
                        [
                            srgb(c.get(i, 0)),
                            srgb(c.get(i, 1)),
                            srgb(c.get(i, 2)),
                            (a * 255.0).round() as u8,
                        ]
                    });
                    let n = (normal * 127.0).round();
                    vertices.push(Vertex {
                        position: position.into(),
                        normal: [n.x as i8, n.y as i8, n.z as i8, 0],
                        uv: uv.into(),
                        color,
                        object: objects.len() as u32,
                    });
                }
                by_material[own].extend(part.corners.iter().map(|c| first + c));
            }
            // Kept for nodes without triangles too, as vertices count on the numbers.
            objects.push(Object {
                names: node.chain.iter().filter_map(|n| names[*n].clone()).collect(),
                min,
                max,
            });
        }

        let mut indices = Vec::with_capacity(triangle_count * 3);
        let mut draws = Vec::new();
        for (material, list) in by_material.into_iter().enumerate() {
            if !list.is_empty() {
                let first = indices.len() as u32;
                indices.extend(list);
                draws.push(Draw {
                    indices: first..indices.len() as u32,
                    material,
                });
            }
        }
        // See-through triangles go over the others.
        draws.sort_by_key(|d| materials[d.material].alpha == Alpha::Blend);

        // Only the images that something shows, and one copy of those that share their bytes.
        let mut images = Vec::new();
        let mut by_view = HashMap::new();
        let mut size = 0;
        for (i, m) in materials.iter_mut().enumerate() {
            let shown = draws.iter().any(|d| d.material == i);
            let Some(image) = m.image.take().filter(|_| shown) else {
                continue;
            };
            let view = gltf
                .images
                .get(image)
                .context("missing image")?
                .buffer_view
                .context("images outside the file are not supported, pack them into the .glb")?;
            m.image = Some(match by_view.entry(view) {
                Entry::Occupied(e) => *e.get(),
                Entry::Vacant(e) => {
                    let view = gltf.buffer_views.get(view).context("missing buffer view")?;
                    let data = gltf.view(bin, view)?;
                    // Views can overlap, but honest files do not store more images than bytes.
                    size += data.len();
                    ensure!(size <= bin.len(), "images overlap in the file");
                    images.push(Encoded(data.to_vec()));
                    *e.insert(images.len() - 1)
                }
            });
        }

        let runs = indices
            .chunks(3 * RUN)
            .map(|run| {
                run.iter().fold((Vec3::INFINITY, Vec3::NEG_INFINITY), |(lo, hi), i| {
                    let p = Vec3::from(vertices[*i as usize].position);
                    (lo.min(p), hi.max(p))
                })
            })
            .collect();
        Ok(Self {
            vertices,
            indices,
            draws,
            materials,
            objects,
            images,
            origin,
            min: (lo - origin).as_vec3(),
            max: (hi - origin).as_vec3(),
            runs,
        })
    }

    /// The nearest triangle that a ray hits, from either side. `distance` counts lengths of `dir`.
    pub fn ray(&self, from: Vec3, dir: Vec3) -> Option<Hit> {
        let inv = dir.recip();
        let mut best: Option<Hit> = None;
        for ((lo, hi), run) in self.runs.iter().zip(self.indices.chunks(3 * RUN)) {
            let (a, b) = ((*lo - from) * inv, (*hi - from) * inv);
            let enter = a.min(b).max_element().max(0.0);
            let leave = a.max(b).min_element();
            // Rays in the plane of a box's side give NaN, which has to count as a hit.
            if enter > leave * (1.0 + 1e-5) || best.is_some_and(|h| enter > h.distance) {
                continue;
            }
            for t in run.as_chunks::<3>().0 {
                let v = t.map(|i| Vec3::from(self.vertices[i as usize].position));
                if let Some(distance) = ray_triangle(from, dir, v)
                    && best.is_none_or(|h| distance < h.distance)
                {
                    best = Some(Hit {
                        distance,
                        object: self.vertices[t[0] as usize].object,
                    });
                }
            }
        }
        best
    }
}

/// Moller-Trumbore.
fn ray_triangle(from: Vec3, dir: Vec3, [a, b, c]: [Vec3; 3]) -> Option<f32> {
    let (ab, ac) = (b - a, c - a);
    let p = dir.cross(ac);
    let det = ab.dot(p);
    if det == 0.0 {
        return None;
    }
    let s = from - a;
    let u = s.dot(p) / det;
    let q = s.cross(ab);
    let v = dir.dot(q) / det;
    let t = ac.dot(q) / det;
    (u >= 0.0 && v >= 0.0 && u + v <= 1.0 && t > 0.0).then_some(t)
}

fn material(m: &GltfMaterial, gltf: &Gltf) -> Material {
    let pbr = m.pbr_metallic_roughness.as_ref();
    let texture = pbr
        .and_then(|p| p.base_color_texture.as_ref())
        .and_then(|t| gltf.textures.get(t.index));
    let sampler = texture.and_then(|t| t.sampler).and_then(|s| gltf.samplers.get(s));
    Material {
        color: pbr.map_or([1.0; 4], |p| p.base_color_factor),
        image: texture.and_then(|t| t.source),
        wrap: sampler.map_or([Wrap::Repeat; 2], |s| [wrap(s.wrap_s), wrap(s.wrap_t)]),
        alpha: match m.alpha_mode.as_deref() {
            Some("MASK") => Alpha::Mask(m.alpha_cutoff),
            Some("BLEND") => Alpha::Blend,
            _ => Alpha::Opaque,
        },
        unlit: m.extensions.contains_key("KHR_materials_unlit"),
    }
}

/// Decodes the images of a file. Their sizes are added up first: a small file can hold huge images.
pub fn decode(images: &[Encoded]) -> Result<Vec<Image>> {
    let mut pixels = 0usize;
    for image in images {
        let (w, h) = image.size()?;
        pixels = pixels.saturating_add(w.saturating_mul(h));
    }
    ensure!(
        pixels <= MAX_PIXELS,
        "the images have {pixels} pixels, at most {MAX_PIXELS} are supported"
    );
    images.iter().map(Encoded::decode).collect()
}

impl Encoded {
    /// Width and height from the header.
    fn size(&self) -> Result<(usize, usize)> {
        let bytes = &self.0[..];
        if bytes.starts_with(&[0xff, 0xd8]) {
            let mut d = jpeg_decoder(bytes);
            d.decode_headers()
                .map_err(|e| anyhow::anyhow!("{e:?}"))
                .context("JPEG image")?;
            d.dimensions().context("JPEG image without a size")
        } else if bytes.starts_with(b"\x89PNG") {
            let r = png_decoder(bytes).read_info().context("PNG image")?;
            Ok((r.info().width as usize, r.info().height as usize))
        } else {
            bail!("the file has an image that is neither PNG nor JPEG");
        }
    }

    /// Decodes the PNG or JPEG, halving it until it fits a texture. Takes tens of milliseconds for a
    /// 4096 x 4096 image.
    fn decode(&self) -> Result<Image> {
        let bytes = &self.0[..];
        let mut image = if bytes.starts_with(&[0xff, 0xd8]) {
            jpeg(bytes).context("JPEG image")?
        } else if bytes.starts_with(b"\x89PNG") {
            png(bytes).context("PNG image")?
        } else {
            bail!("the file has an image that is neither PNG nor JPEG");
        };
        let size = image.width as usize * image.height as usize * 4;
        ensure!(
            size > 0 && image.rgba.len() == size,
            "image of {} bytes",
            image.rgba.len()
        );
        while image.width.max(image.height) > MAX_TEXTURE_SIDE {
            image = image.halved();
        }
        Ok(image)
    }
}

impl Image {
    /// Half as wide and high, each pixel the mean of up to four.
    fn halved(&self) -> Self {
        let (w, h) = (self.width as usize, self.height as usize);
        let (width, height) = (w.div_ceil(2), h.div_ceil(2));
        let mut rgba = Vec::with_capacity(width * height * 4);
        for y in 0..height {
            for x in 0..width {
                let xs = [2 * x, (2 * x + 1).min(w - 1)];
                let ys = [2 * y, (2 * y + 1).min(h - 1)];
                for c in 0..4 {
                    let at = |x: usize, y: usize| self.rgba[(y * w + x) * 4 + c] as u32;
                    let sum = at(xs[0], ys[0]) + at(xs[1], ys[0]) + at(xs[0], ys[1]) + at(xs[1], ys[1]);
                    rgba.push(((sum + 2) / 4) as u8);
                }
            }
        }
        Self {
            width: width as u32,
            height: height as u32,
            rgba,
        }
    }
}

fn jpeg_decoder(bytes: &[u8]) -> zune_jpeg::JpegDecoder<ZCursor<&[u8]>> {
    use zune_jpeg::zune_core::{colorspace::ColorSpace, options::DecoderOptions};
    let options = DecoderOptions::default()
        .jpeg_set_out_colorspace(ColorSpace::RGBA)
        .set_max_width(MAX_IMAGE_SIDE)
        .set_max_height(MAX_IMAGE_SIDE);
    zune_jpeg::JpegDecoder::new_with_options(ZCursor::new(bytes), options)
}

fn jpeg(bytes: &[u8]) -> Result<Image> {
    let mut d = jpeg_decoder(bytes);
    let rgba = d.decode().map_err(|e| anyhow::anyhow!("{e:?}"))?;
    let (width, height) = d.dimensions().context("no size")?;
    Ok(Image {
        width: width as u32,
        height: height as u32,
        rgba,
    })
}

fn png_decoder(bytes: &[u8]) -> png::Decoder<std::io::Cursor<&[u8]>> {
    let mut d = png::Decoder::new_with_limits(
        std::io::Cursor::new(bytes),
        png::Limits {
            bytes: 4 * MAX_IMAGE_SIDE * MAX_IMAGE_SIDE,
        },
    );
    d.set_transformations(png::Transformations::EXPAND | png::Transformations::STRIP_16);
    d
}

fn png(bytes: &[u8]) -> Result<Image> {
    let mut r = png_decoder(bytes).read_info()?;
    let (width, height) = (r.info().width, r.info().height);
    ensure!(
        width.max(height) as usize <= MAX_IMAGE_SIDE,
        "{width} x {height} pixels, at most {MAX_IMAGE_SIDE} a side"
    );
    let mut data = vec![0; r.output_buffer_size().context("size")?];
    let info = r.next_frame(&mut data)?;
    let data = &data[..info.buffer_size()];
    let rgba = match info.color_type {
        png::ColorType::Rgba => data.to_vec(),
        png::ColorType::Rgb => data
            .as_chunks::<3>()
            .0
            .iter()
            .flat_map(|c| [c[0], c[1], c[2], 255])
            .collect(),
        png::ColorType::Grayscale => data.iter().flat_map(|v| [*v, *v, *v, 255]).collect(),
        png::ColorType::GrayscaleAlpha => data
            .as_chunks::<2>()
            .0
            .iter()
            .flat_map(|c| [c[0], c[0], c[0], c[1]])
            .collect(),
        // `EXPAND` turns palettes into colors.
        png::ColorType::Indexed => bail!("palette image"),
    };
    Ok(Image { width, height, rgba })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// A GLB file from its JSON and binary part.
    fn glb(json: serde_json::Value, bin: &[u8]) -> Vec<u8> {
        let mut j = json.to_string().into_bytes();
        j.resize(j.len().next_multiple_of(4), b' ');
        let mut b = bin.to_vec();
        b.resize(b.len().next_multiple_of(4), 0);
        let mut out = b"glTF".to_vec();
        for v in [2, (28 + j.len() + b.len()) as u32, j.len() as u32, 0x4e4f_534a] {
            out.extend(v.to_le_bytes());
        }
        out.extend(&j);
        out.extend((b.len() as u32).to_le_bytes());
        out.extend(0x004e_4942u32.to_le_bytes());
        out.extend(&b);
        out
    }

    /// One triangle in glTF axes, placed twice: once on its own, once under a group that is far away.
    fn two_triangles(edit: impl FnOnce(&mut serde_json::Value)) -> Vec<u8> {
        let mut bin: Vec<u8> = Vec::new();
        for v in [[0.0f32, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 2.0, 0.0]].concat() {
            bin.extend(v.to_le_bytes());
        }
        for i in [0u16, 1, 2] {
            bin.extend(i.to_le_bytes());
        }
        let mut json = json!({
            "asset": { "version": "2.0" },
            "scene": 0,
            "scenes": [{ "nodes": [0, 1] }],
            "nodes": [
                { "name": "Hall", "mesh": 0, "translation": [500_000.0, 0.0, 0.0] },
                { "name": "Yard", "children": [2], "translation": [500_010.0, 0.0, -20.0] },
                { "name": "Shed", "mesh": 0, "scale": [2.0, 2.0, 2.0] }
            ],
            "meshes": [{ "primitives": [{ "attributes": { "POSITION": 0 }, "indices": 1, "material": 0 }] }],
            "materials": [{ "pbrMetallicRoughness": { "baseColorFactor": [0.5, 0.25, 0.1, 1.0] } }],
            "accessors": [
                { "bufferView": 0, "componentType": 5126, "count": 3, "type": "VEC3" },
                { "bufferView": 1, "componentType": 5123, "count": 3, "type": "SCALAR" }
            ],
            "bufferViews": [
                { "buffer": 0, "byteLength": 36 },
                { "buffer": 0, "byteOffset": 36, "byteLength": 6 }
            ],
            "buffers": [{ "byteLength": 42 }]
        });
        edit(&mut json);
        glb(json, &bin)
    }

    #[test]
    fn nodes_place_their_mesh_with_z_up() {
        let m = Mesh::from_bytes(&two_triangles(|_| {})).unwrap();
        assert_eq!((m.vertices.len(), m.indices.len(), m.draws.len()), (6, 6, 1));
        // glTF's -Z is north: the shed is 20 m further along +Y and its top is 4 m up.
        assert_eq!(m.origin, DVec3::new(500_006.0, 10.0, 0.0));
        assert_eq!((m.min, m.max), (Vec3::new(-6.0, -10.0, 0.0), Vec3::new(6.0, 10.0, 4.0)));
        let shed = m.objects.iter().find(|o| &*o.names[0] == "Shed").unwrap();
        assert_eq!(shed.names, ["Shed", "Yard"].map(Arc::from));
        assert_eq!(
            (shed.min, shed.max),
            (Vec3::new(4.0, 10.0, 0.0), Vec3::new(6.0, 10.0, 4.0))
        );
        assert_eq!(m.materials[0].color, [0.5, 0.25, 0.1, 1.0]);
    }

    #[test]
    fn a_ray_finds_the_nearest_object() {
        let m = Mesh::from_bytes(&two_triangles(|_| {})).unwrap();
        let name = |x: f32, z: f32| {
            m.ray(Vec3::new(x, -30.0, z), Vec3::Y)
                .map(|h| (&*m.objects[h.object as usize].names[0], h.distance))
        };
        assert_eq!(name(-5.8, 0.5), Some(("Hall", 20.0)));
        assert_eq!(name(4.2, 1.0), Some(("Shed", 40.0)));
        assert_eq!(name(0.0, 0.5), None);
        // Above the hall's slope, and behind the ray's start.
        assert_eq!(name(-5.2, 1.9), None);
        assert_eq!(m.ray(Vec3::new(-5.8, 0.0, 0.5), Vec3::Y).map(|h| h.object), None);
    }

    #[test]
    fn runs_do_not_hide_triangles() {
        // More triangles than one run holds, each found by its own ray.
        let n = 3 * RUN;
        let mut m = Mesh::from_bytes(&two_triangles(|_| {})).unwrap();
        let one = m.vertices[..3].to_vec();
        m.vertices.clear();
        for i in 0..n {
            m.vertices.extend(one.iter().map(|v| {
                let p = Vec3::from(v.position) - Vec3::from(one[0].position) + Vec3::X * 3.0 * i as f32;
                Vertex {
                    position: p.into(),
                    object: i as u32,
                    ..*v
                }
            }));
        }
        m.indices = (0..3 * n as u32).collect();
        m.runs = m
            .indices
            .chunks(3 * RUN)
            .map(|r| {
                let p = |i: u32| Vec3::from(m.vertices[i as usize].position);
                r.iter().fold((Vec3::INFINITY, Vec3::NEG_INFINITY), |(lo, hi), i| {
                    (lo.min(p(*i)), hi.max(p(*i)))
                })
            })
            .collect();
        for i in (0..n).step_by(97) {
            let hit = m.ray(Vec3::new(3.0 * i as f32 + 0.2, -5.0, 0.2), Vec3::Y);
            assert_eq!(hit.map(|h| h.object), Some(i as u32));
        }
    }

    #[test]
    fn images_decode_to_rgba() {
        let mut file = Vec::new();
        let mut e = png::Encoder::new(&mut file, 2, 1);
        e.set_color(png::ColorType::Rgb);
        e.write_header()
            .unwrap()
            .write_image_data(&[255, 0, 0, 0, 0, 255])
            .unwrap();
        let image = Encoded(file).decode().unwrap();
        assert_eq!((image.width, image.height), (2, 1));
        assert_eq!(image.rgba, [255, 0, 0, 255, 0, 0, 255, 255]);
        let half = image.halved();
        assert_eq!((half.width, half.height, half.rgba), (1, 1, vec![128, 0, 128, 255]));
        assert!(Encoded(b"RIFFxxxxWEBP".to_vec()).decode().is_err());
        assert!(Encoded(vec![0xff, 0xd8, 0xff]).decode().is_err());
    }

    #[test]
    fn broken_files_are_errors() {
        let fails = |edit: &dyn Fn(&mut serde_json::Value), why: &str| {
            let e = Mesh::from_bytes(&two_triangles(|j| edit(j)))
                .err()
                .map(|e| format!("{e:#}"));
            assert!(
                e.as_ref().is_some_and(|e| e.contains(why)),
                "{e:?} is not about {why:?}"
            );
        };
        fails(
            &|j| j["extensionsRequired"] = json!(["KHR_draco_mesh_compression"]),
            "KHR_draco",
        );
        fails(&|j| j["accessors"][0]["count"] = json!(2), "past the last vertex");
        fails(&|j| j["accessors"][0]["count"] = json!(4), "past its buffer view");
        fails(&|j| j["nodes"][2]["children"] = json!([1]), "two parents");
        fails(
            &|j| j["meshes"][0]["primitives"][0]["material"] = json!(7),
            "missing material",
        );
        fails(&|j| j["meshes"][0]["primitives"][0]["mode"] = json!(1), "no triangles");
        let textured = |j: &mut serde_json::Value, images: serde_json::Value| {
            j["images"] = images;
            j["textures"] = json!([{ "source": 0 }]);
            j["materials"][0]["pbrMetallicRoughness"]["baseColorTexture"] = json!({ "index": 0 });
        };
        fails(&|j| textured(j, json!([{ "uri": "a.png" }])), "outside the file");
        fails(&|j| textured(j, json!([])), "missing image");
        // An image that nothing shows is not read.
        let unused = two_triangles(|j| j["images"] = json!([{ "uri": "a.png" }]));
        assert!(Mesh::from_bytes(&unused).unwrap().images.is_empty());
        assert!(Mesh::from_bytes(b"solid ascii stl").is_err());
        let whole = two_triangles(|_| {});
        for n in 0..whole.len() {
            assert!(Mesh::from_bytes(&whole[..n]).is_err());
        }
    }

    #[test]
    fn small_files_that_ask_for_too_much_are_errors() {
        let fails = |file: Vec<u8>, why: &str| {
            let e = Mesh::from_bytes(&file).err().map(|e| format!("{e:#}"));
            assert!(
                e.as_ref().is_some_and(|e| e.contains(why)),
                "{e:?} is not about {why:?}"
            );
        };
        // Each node hangs under the one before and has a mesh.
        let deep = two_triangles(|j| {
            let node = |i: usize| json!({ "name": "n", "mesh": 0, "children": [i + 1] });
            let mut nodes: Vec<_> = (0..4000).map(node).collect();
            nodes.push(json!({ "mesh": 0 }));
            j["nodes"] = json!(nodes);
            j["scenes"] = json!([{ "nodes": [0] }]);
        });
        fails(deep, "nested too deep");
        // One index list of three million triangles, named by many primitives.
        let count = 9_000_000;
        let mut bin = vec![0u8; 36 + count];
        bin[36..].fill(1);
        let part = json!({ "attributes": { "POSITION": 0 }, "indices": 1 });
        let file = glb(
            json!({
                "asset": { "version": "2.0" }, "scenes": [{ "nodes": [0] }], "nodes": [{ "mesh": 0 }],
                "meshes": [{ "primitives": vec![part; 1000] }],
                "accessors": [
                    { "bufferView": 0, "componentType": 5126, "count": 3, "type": "VEC3" },
                    { "bufferView": 1, "componentType": 5121, "count": count, "type": "SCALAR" }
                ],
                "bufferViews": [
                    { "buffer": 0, "byteLength": 36 },
                    { "buffer": 0, "byteOffset": 36, "byteLength": count }
                ],
                "buffers": [{ "byteLength": bin.len() }]
            }),
            &bin,
        );
        fails(file, "more than 8000000 triangles");
    }

    #[test]
    fn images_share_a_budget_and_their_bytes() {
        let png = |w: u32, h: u32| {
            let mut file = Vec::new();
            let mut e = png::Encoder::new(&mut file, w, h);
            e.set_color(png::ColorType::Grayscale);
            e.set_depth(png::BitDepth::One);
            let row = (w as usize).div_ceil(8);
            e.write_header()
                .unwrap()
                .write_image_data(&vec![0; row * h as usize])
                .unwrap();
            file
        };
        let huge = || Encoded(png(16_384, 8193));
        let e = decode(&[huge(), huge()]).err().unwrap().to_string();
        assert!(e.contains("pixels"), "{e}");
        assert_eq!(decode(&[Encoded(png(9, 2))]).unwrap()[0].width, 9);

        // Two materials with two images that name the same bytes, and a third one that nothing shows.
        let image = png(4, 4);
        let mut bin: Vec<u8> = [[0.0f32, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 2.0, 0.0]]
            .concat()
            .iter()
            .flat_map(|v| v.to_le_bytes())
            .collect();
        bin.extend(&image);
        let material = |i: usize| json!({ "pbrMetallicRoughness": { "baseColorTexture": { "index": i } } });
        let part = |i: usize| json!({ "attributes": { "POSITION": 0 }, "material": i });
        let file = glb(
            json!({
                "asset": { "version": "2.0" }, "scenes": [{ "nodes": [0] }], "nodes": [{ "mesh": 0 }],
                "meshes": [{ "primitives": [part(0), part(1)] }],
                "materials": [material(0), material(1), material(2)],
                "textures": [{ "source": 0 }, { "source": 1 }, { "source": 2 }],
                "images": [{ "bufferView": 1 }, { "bufferView": 1 }, { "bufferView": 0 }],
                "accessors": [{ "bufferView": 0, "componentType": 5126, "count": 3, "type": "VEC3" }],
                "bufferViews": [
                    { "buffer": 0, "byteLength": 36 },
                    { "buffer": 0, "byteOffset": 36, "byteLength": image.len() }
                ],
                "buffers": [{ "byteLength": bin.len() }]
            }),
            &bin,
        );
        let m = Mesh::from_bytes(&file).unwrap();
        assert_eq!(m.images.len(), 1);
        let images: Vec<_> = m.materials.iter().map(|m| m.image).collect();
        assert_eq!(images, [Some(0), Some(0), None, None]);
    }

    #[test]
    fn texture_coordinates_move_with_the_texture() {
        // The example of KHR_texture_transform: a quarter turn, half the size, moved up. It has to show
        // the lower left quarter of the image. The extension's GLSL turns the other way and would show
        // the upper right one.
        let m: GltfMaterial = serde_json::from_value(json!({
            "pbrMetallicRoughness": { "baseColorTexture": { "index": 0, "extensions": { "KHR_texture_transform": {
                "offset": [0.0, 1.0], "rotation": std::f32::consts::FRAC_PI_2, "scale": [0.5, 0.5]
            } } } }
        }))
        .unwrap();
        let at = uv_map(&m).apply(Vec2::new(1.0, 0.0));
        assert!((at - Vec2::new(0.0, 0.5)).length() < 1e-6, "{at}");
        let at = uv_map(&m).apply(Vec2::new(0.0, 1.0));
        assert!((at - Vec2::new(0.5, 1.0)).length() < 1e-6, "{at}");
    }
}
