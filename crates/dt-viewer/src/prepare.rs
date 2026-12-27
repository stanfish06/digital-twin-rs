//! The generated factory prepared for the renderer: a material per surface and palette color,
//! the cluster build, and the scene facts the twin reads. Native only: the browser build loads a
//! scene file written by `dt-viewer --export-scene`.

use crate::Meta;
use crate::materials;
use dt_renderer::{InstanceInput, MeshInput, PrepOptions, RenderScene};
use std::collections::HashMap;

/// The render scene of `scene` and its `Meta`. The viewer and the runtime's renderer both call
/// this, so the same `--parts`, `--seed` and `--variety` give the same instances.
pub fn prepare(scene: &dt_scenegen::Scene) -> (RenderScene, Meta) {
    let mut index = HashMap::new();
    let mut mats = Vec::new();
    let mut names = Vec::new();
    let instances: Vec<InstanceInput> = scene
        .instances
        .iter()
        .map(|i| {
            let m = *index.entry((i.surface, i.color)).or_insert_with(|| {
                mats.push(materials::material(i.surface, i.color));
                names.push(materials::name(i.surface, i.color));
                mats.len() as u32 - 1
            });
            InstanceInput {
                transform: i.transform,
                mesh: i.mesh,
                material: m,
                part_id: i.part_id,
            }
        })
        .collect();
    let meshes: Vec<MeshInput> = scene
        .meshes
        .iter()
        .map(|m| MeshInput {
            positions: &m.positions,
            normals: &m.normals,
            indices: &m.indices,
        })
        .collect();
    let g = dt_renderer::build(&meshes, &instances, mats, &PrepOptions::default());
    let parents: Vec<Option<u32>> = scene.instances.iter().map(|i| i.parent).collect();
    let groups = (scene.groups.iter()).map(|g| (g.key.as_str(), g.groups.as_slice(), g.parts.as_slice()));
    let meta = Meta {
        groups: dt_data::GroupKeys::new(&parents, groups),
        views: scene.views.clone(),
        families: scene
            .meshes
            .iter()
            .map(|m| dt_scenegen::family(&m.name).to_owned())
            .collect(),
        meshes: scene.meshes.iter().map(|m| m.name.clone()).collect(),
        parents,
        materials: names,
    };
    (g, meta)
}
