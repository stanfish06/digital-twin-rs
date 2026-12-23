//! Splats in binary glTF files, by the KHR_gaussian_splatting extension. Everything the scene's
//! nodes place becomes one list, with their transforms applied.

use crate::gltf::{Gltf, Primitive};
use crate::splat::{Builder, SH_C0, SH_COEFFS, ShRotation, Splat, sh_coeffs};
use anyhow::{Context, Result, bail, ensure};
use glam::{Mat3, Mat4, Quat, Vec3};
use serde::Deserialize;
use serde_json::Value;
use std::collections::HashMap;

const EXTENSION: &str = "KHR_gaussian_splatting";
/// Largest relative difference between the axis lengths of a node that still counts as uniform.
const UNIFORM: f32 = 1e-3;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct SplatExtension {
    kernel: String,
    color_space: String,
    #[serde(default)]
    extensions: HashMap<String, Value>,
}

/// Most placed splat primitives in a file.
const MAX_PRIMITIVES: usize = 65_536;

pub fn read(bytes: &[u8]) -> Result<Builder> {
    let (gltf, bin) = Gltf::parse(bytes)?;
    // (primitive, its extension, where its node stands)
    let mut found: Vec<(&Primitive, SplatExtension, Mat4)> = Vec::new();
    for node in gltf.placed()? {
        for p in &gltf.meshes.get(node.mesh).context("missing mesh")?.primitives {
            if let Some(e) = p.extensions.get(EXTENSION) {
                // Many nodes can name one mesh, so a small file can ask for any number of them.
                ensure!(
                    found.len() < MAX_PRIMITIVES,
                    "more than {MAX_PRIMITIVES} splat primitives"
                );
                found.push((
                    p,
                    SplatExtension::deserialize(e).context(EXTENSION)?,
                    node.world.as_mat4(),
                ));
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
