//! Writes a generated factory as a textured `.glb` site map: a node per production line with its parts
//! under it, the hall's structure, and the ground as an image. Test data for `map` panels.

use anyhow::{Context, Result, ensure};
use clap::Parser;
use dt_scenegen::{FactoryParams, Scene, factory, palette_linear};
use glam::{Mat4, Vec2, Vec3};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::path::PathBuf;

/// Ground around the hall in meters: asphalt next to it, then grass with a road along the south.
const YARD: f32 = 45.0;
const ASPHALT: f32 = 14.0;
const ROAD: (f32, f32) = (24.0, 32.0);
/// Width of the painted border around a line, and its distance from the machines.
const BORDER: f32 = 0.25;
const WALKWAY: f32 = 1.2;

#[derive(Parser)]
#[command(about = "Write a generated factory as a textured GLB site map")]
struct Args {
    /// File to write.
    out: PathBuf,
    #[arg(long, default_value_t = 20_000)]
    parts: usize,
    #[arg(long, default_value_t = 1)]
    seed: u64,
    #[arg(long, default_value_t = 8)]
    variety: u32,
    /// Parts with a shorter diagonal, in meters, are left out: a map does not show bolts.
    #[arg(long, default_value_t = 0.3)]
    smallest: f32,
    /// Side of the ground image in pixels.
    #[arg(long, default_value_t = 2048)]
    image: u32,
}

/// The JSON and the binary part of a GLB file while it is put together.
#[derive(Default)]
struct Glb {
    bin: Vec<u8>,
    views: Vec<Value>,
    accessors: Vec<Value>,
    meshes: Vec<Value>,
    materials: Vec<Value>,
    nodes: Vec<Value>,
}

fn add(list: &mut Vec<Value>, v: Value) -> usize {
    list.push(v);
    list.len() - 1
}

impl Glb {
    fn view(&mut self, bytes: &[u8]) -> usize {
        self.bin.resize(self.bin.len().next_multiple_of(4), 0);
        let v = json!({ "buffer": 0, "byteOffset": self.bin.len(), "byteLength": bytes.len() });
        self.bin.extend_from_slice(bytes);
        add(&mut self.views, v)
    }

    fn floats<const N: usize>(&mut self, data: &[[f32; N]]) -> usize {
        let bytes: Vec<u8> = data.iter().flatten().flat_map(|v| v.to_le_bytes()).collect();
        let view = self.view(&bytes);
        let end = |f: fn(f32, f32) -> f32, from: f32| -> Vec<f32> {
            (0..N).map(|k| data.iter().map(|v| v[k]).fold(from, f)).collect()
        };
        let accessor = json!({
            "bufferView": view, "componentType": 5126, "count": data.len(), "type": format!("VEC{N}"),
            "min": end(f32::min, f32::MAX), "max": end(f32::max, f32::MIN),
        });
        add(&mut self.accessors, accessor)
    }

    fn indices(&mut self, data: &[u32]) -> usize {
        let bytes: Vec<u8> = data.iter().flat_map(|v| v.to_le_bytes()).collect();
        let view = self.view(&bytes);
        add(
            &mut self.accessors,
            json!({ "bufferView": view, "componentType": 5125, "count": data.len(), "type": "SCALAR" }),
        )
    }

    /// A mesh of one level rectangle, with an image from corner to corner.
    fn floor(&mut self, (lo, hi): (Vec2, Vec2), z: f32, material: usize) -> usize {
        let positions = self.floats(&[[lo.x, lo.y, z], [hi.x, lo.y, z], [hi.x, hi.y, z], [lo.x, hi.y, z]]);
        let normals = self.floats(&[[0.0, 0.0, 1.0]; 4]);
        let uvs = self.floats(&[[0.0, 1.0], [1.0, 1.0], [1.0, 0.0], [0.0, 0.0f32]]);
        let indices = self.indices(&[0, 1, 2, 0, 2, 3]);
        let attributes = json!({ "POSITION": positions, "NORMAL": normals, "TEXCOORD_0": uvs });
        let primitive = json!({ "attributes": attributes, "indices": indices, "material": material });
        add(&mut self.meshes, json!({ "primitives": [primitive] }))
    }

    fn write(mut self, root: usize, image: usize) -> Result<Vec<u8>> {
        self.bin.resize(self.bin.len().next_multiple_of(4), 0);
        let mut json = serde_json::to_vec(&json!({
            "asset": { "version": "2.0", "generator": "dt-scenegen scene-map" },
            "scene": 0, "scenes": [{ "nodes": [root] }], "nodes": self.nodes, "meshes": self.meshes,
            "materials": self.materials, "accessors": self.accessors, "bufferViews": self.views,
            "textures": [{ "source": 0, "sampler": 0 }],
            "samplers": [{ "wrapS": 33071, "wrapT": 33071 }],
            "images": [{ "bufferView": image, "mimeType": "image/png" }],
            "buffers": [{ "byteLength": self.bin.len() }],
        }))?;
        json.resize(json.len().next_multiple_of(4), b' ');
        let mut out = b"glTF".to_vec();
        let size = |n: usize| u32::try_from(n).context("the file is larger than GLB allows");
        for v in [
            2,
            size(28 + json.len() + self.bin.len())?,
            size(json.len())?,
            0x4e4f_534a,
        ] {
            out.extend(v.to_le_bytes());
        }
        out.extend(json);
        out.extend(size(self.bin.len())?.to_le_bytes());
        out.extend(0x004e_4942u32.to_le_bytes());
        out.extend(self.bin);
        Ok(out)
    }
}

/// The group under the hall that each part stands in, zones left out: they overlap the lines.
fn group_of_parts(scene: &Scene) -> Vec<Option<usize>> {
    let mut of = vec![None; scene.instances.len()];
    for &top in &scene.groups[0].groups {
        let top = top as usize;
        if scene.groups[top].key.starts_with("zone/") {
            continue;
        }
        let mut queue = vec![top];
        while let Some(g) = queue.pop() {
            let g = &scene.groups[g];
            queue.extend(g.groups.iter().map(|g| *g as usize));
            g.parts.iter().for_each(|p| of[*p as usize] = Some(top));
        }
    }
    // Parents come first, so a mounted part finds its parent's group.
    for i in 0..of.len() {
        if let (None, Some(p)) = (of[i], scene.instances[i].parent) {
            of[i] = of[p as usize];
        }
    }
    of
}

/// Distance from `p` to the edge of the rectangle, negative inside.
fn edge(p: Vec2, (lo, hi): (Vec2, Vec2)) -> f32 {
    (lo - p).max(p - hi).max_element()
}

/// The painted ground, rows from north to south.
fn ground(side: u32, (lo, hi): (Vec2, Vec2), hall: (Vec2, Vec2), lines: &[(Vec2, Vec2)], seed: u64) -> Vec<u8> {
    let mut rng = fastrand::Rng::with_seed(seed);
    // Patches of lighter and darker grass, blended between the points of a coarse grid.
    const PATCHES: usize = 48;
    let patches: Vec<f32> = (0..(PATCHES + 1) * (PATCHES + 1)).map(|_| rng.f32()).collect();
    let patch = |u: f32, v: f32| {
        let (x, y) = (u * PATCHES as f32, v * PATCHES as f32);
        let (i, j) = ((x as usize).min(PATCHES - 1), (y as usize).min(PATCHES - 1));
        let (fx, fy) = (x - i as f32, y - j as f32);
        let at = |i: usize, j: usize| patches[j * (PATCHES + 1) + i];
        let row = |j: usize| at(i, j) * (1.0 - fx) + at(i + 1, j) * fx;
        row(j) * (1.0 - fy) + row(j + 1) * fy
    };
    let near = |v: f32, step: f32, width: f32| (v / step - (v / step).round()).abs() * step < width / 2.0;
    let mut out = Vec::with_capacity((side * side * 3) as usize);
    for y in 0..side {
        for x in 0..side {
            let (u, v) = ((x as f32 + 0.5) / side as f32, (y as f32 + 0.5) / side as f32);
            let p = Vec2::new(lo.x + u * (hi.x - lo.x), hi.y - v * (hi.y - lo.y));
            let out_of_hall = edge(p, hall);
            let line = lines.iter().map(|l| edge(p, *l)).fold(f32::MAX, f32::min);
            let south = hall.0.y - p.y;
            let c = if out_of_hall < 0.0 {
                if (WALKWAY..WALKWAY + BORDER).contains(&line) {
                    [226, 178, 32]
                } else if near(p.x, 6.0, 0.12) || near(p.y, 6.0, 0.12) {
                    [172, 170, 164]
                } else {
                    [190, 188, 182]
                }
            } else if (ROAD.0..ROAD.1).contains(&south) {
                let middle = near(south - (ROAD.0 + ROAD.1) / 2.0, 100.0, 0.3) && p.x.rem_euclid(6.0) < 3.0;
                if middle { [224, 224, 216] } else { [78, 80, 84] }
            } else if out_of_hall < ASPHALT {
                // Parking places along the south wall.
                let bay = (6.0..11.0).contains(&south) && near(p.x, 2.8, 0.16);
                if bay { [214, 214, 208] } else { [98, 100, 104] }
            } else {
                let g = patch(u, v);
                [
                    (84.0 + 26.0 * g) as u8,
                    (112.0 + 24.0 * g) as u8,
                    (62.0 + 14.0 * g) as u8,
                ]
            };
            let grain = rng.i32(-4..=4);
            out.extend(c.map(|v: u8| (v as i32 + grain).clamp(0, 255) as u8));
        }
    }
    out
}

fn main() -> Result<()> {
    let a = Args::parse();
    ensure!((16..=8192).contains(&a.image), "--image takes 16 to 8192 pixels");
    ensure!(a.parts > 0, "--parts takes at least 1");
    let scene = factory(&FactoryParams {
        parts: a.parts,
        seed: a.seed,
        variety: a.variety,
        ..Default::default()
    });
    let mut glb = Glb::default();

    let mut geometry: HashMap<u32, [usize; 3]> = HashMap::new();
    let mut colors: HashMap<u8, usize> = HashMap::new();
    let mut meshes: HashMap<(u32, u8), usize> = HashMap::new();
    let mut children: Vec<Vec<usize>> = vec![Vec::new(); scene.groups.len()];
    let mut boxes = vec![(Vec3::INFINITY, Vec3::NEG_INFINITY); scene.groups.len()];
    let mut triangles = 0;
    for ((part, name), group) in scene.instances.iter().zip(&scene.names).zip(group_of_parts(&scene)) {
        let mesh = &scene.meshes[part.mesh as usize];
        let (lo, hi) = mesh.bounds();
        let Some(group) = group.filter(|_| (hi - lo).length() >= a.smallest) else {
            continue;
        };
        let [positions, normals, indices] = *geometry.entry(part.mesh).or_insert_with(|| {
            [
                glb.floats(&mesh.positions),
                glb.floats(&mesh.normals),
                glb.indices(&mesh.indices),
            ]
        });
        let material = *colors.entry(part.color).or_insert_with(|| {
            let [r, g, b] = palette_linear(part.color);
            let pbr = json!({ "baseColorFactor": [r, g, b, 1.0], "metallicFactor": 0.0 });
            add(&mut glb.materials, json!({ "pbrMetallicRoughness": pbr }))
        });
        let mesh_index = *meshes.entry((part.mesh, part.color)).or_insert_with(|| {
            let attributes = json!({ "POSITION": positions, "NORMAL": normals });
            let primitive = json!({ "attributes": attributes, "indices": indices, "material": material });
            add(&mut glb.meshes, json!({ "primitives": [primitive] }))
        });
        let matrix = Mat4::from(part.transform).to_cols_array();
        let node = json!({ "name": name, "mesh": mesh_index, "matrix": matrix });
        children[group].push(add(&mut glb.nodes, node));
        triangles += mesh.triangle_count();
        for i in 0..8 {
            let pick = |k: usize| if i >> k & 1 == 0 { lo[k] } else { hi[k] };
            let p = part.transform.transform_point3(Vec3::new(pick(0), pick(1), pick(2)));
            let b = &mut boxes[group];
            *b = (b.0.min(p), b.1.max(p));
        }
    }
    // The painted floor of a line belongs to it, so that a color for the line shows between machines.
    let floor = add(
        &mut glb.materials,
        json!({ "pbrMetallicRoughness": { "baseColorFactor": [0.3, 0.33, 0.36, 1.0], "metallicFactor": 0.0 } }),
    );
    let mut top = Vec::new();
    for (g, mut nodes) in children.into_iter().enumerate() {
        if !nodes.is_empty() {
            if scene.groups[g].key.starts_with("line/") {
                let (lo, hi) = (boxes[g].0.truncate() - WALKWAY, boxes[g].1.truncate() + WALKWAY);
                let mesh = glb.floor((lo, hi), 0.04, floor);
                nodes.push(add(&mut glb.nodes, json!({ "name": "Floor", "mesh": mesh })));
            }
            top.push(add(
                &mut glb.nodes,
                json!({ "name": scene.groups[g].name, "children": nodes }),
            ));
        }
    }

    // The floor slab of the hall is part of the image, which lies just above it.
    let hall = (scene.bounds.0.truncate(), scene.bounds.1.truncate());
    let lines: Vec<(Vec2, Vec2)> = scene
        .groups
        .iter()
        .zip(&boxes)
        .filter(|(g, b)| g.key.starts_with("line/") && b.0.x <= b.1.x)
        .map(|(_, b)| (b.0.truncate(), b.1.truncate()))
        .collect();
    let (lo, hi) = (hall.0 - YARD, hall.1 + YARD);
    let mut png = Vec::new();
    let mut encoder = png::Encoder::new(&mut png, a.image, a.image);
    encoder.set_color(png::ColorType::Rgb);
    encoder
        .write_header()?
        .write_image_data(&ground(a.image, (lo, hi), hall, &lines, a.seed))?;
    let image = glb.view(&png);
    let pbr = json!({ "baseColorTexture": { "index": 0 }, "metallicFactor": 0.0 });
    let material = add(&mut glb.materials, json!({ "pbrMetallicRoughness": pbr }));
    let mesh = glb.floor((lo, hi), 0.02, material);
    top.push(add(&mut glb.nodes, json!({ "name": "Ground", "mesh": mesh })));

    // glTF has Y up: a quarter turn about X.
    let half = std::f32::consts::FRAC_1_SQRT_2;
    let root = json!({ "name": scene.groups[0].name, "rotation": [-half, 0.0, 0.0, half], "children": top });
    let root = add(&mut glb.nodes, root);
    let parts = glb.nodes.len();
    let bytes = glb.write(root, image)?;
    std::fs::write(&a.out, &bytes).with_context(|| format!("writing {}", a.out.display()))?;
    println!(
        "{}: {parts} nodes, {triangles} triangles, {} lines, {:.1} MB",
        a.out.display(),
        lines.len(),
        bytes.len() as f64 / 1e6
    );
    Ok(())
}
