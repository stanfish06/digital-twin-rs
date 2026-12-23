//! The generated factory as the runtime's part model (record D33): the same scene `dt-viewer`
//! draws for the same `--parts`, `--seed`, `--variety` and `--cell`, so part ids, families and `{n}`
//! agree with what viewers show.

use dt_data::{ModelGroup, ModelInput, ModelMesh, ModelPart};
use dt_scenegen::{FactoryParams, Scene, factory, family};

/// The factory scene `dt-viewer` draws for the same arguments.
pub fn scene(parts: usize, seed: u64, variety: u32, cell: bool) -> Scene {
    factory(&FactoryParams {
        parts,
        seed,
        detail: 1.0,
        variety,
        cell,
    })
}

/// The scene as a part model. The scene's meshes move into the model.
pub fn model(s: Scene) -> ModelInput {
    let Scene {
        meshes,
        instances,
        names,
        part_properties,
        property_sets,
        groups,
        ..
    } = s;
    let parts = instances
        .iter()
        .zip(names)
        .zip(part_properties)
        .map(|((i, name), properties)| ModelPart {
            part_id: i.part_id,
            name,
            mesh: i.mesh,
            mount: i.parent,
            transform: i.transform,
            properties,
        })
        .collect();
    ModelInput {
        meshes: meshes
            .into_iter()
            .map(|m| ModelMesh {
                family: family(&m.name).to_owned(),
                name: m.name,
                positions: m.positions,
                normals: m.normals,
                indices: m.indices,
            })
            .collect(),
        parts,
        groups: groups
            .into_iter()
            .map(|g| ModelGroup {
                key: g.key,
                name: g.name,
                properties: g.properties,
                groups: g.groups,
                parts: g.parts,
            })
            .collect(),
        property_sets,
    }
}

#[cfg(test)]
mod tests {
    use dt_data::{Graph, Model};
    use std::sync::Arc;

    #[test]
    fn the_factory_model_is_a_graph_with_every_part_reachable_from_the_hall() {
        let model = Arc::new(Model::new(super::model(super::scene(5000, 1, 8, false))).unwrap());
        assert_eq!(model.parts(), 5000);
        let g = Graph::build(model, &[]).unwrap();
        let roots: Vec<String> = g.root_groups().map(|i| g.key(i).to_string()).collect();
        assert_eq!(roots, ["hall"]);
        assert_eq!(g.loose_parts(), 0);
        let all = g.subgraph(&[g.find("hall").unwrap()], None);
        assert_eq!(all.totals, g.totals());
        let line = g.subgraph(&[g.find("line/0").unwrap()], None);
        assert!(line.totals.parts > 100 && line.totals.parts < 5000, "{:?}", line.totals);
    }
}
