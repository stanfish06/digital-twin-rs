//! What a `map` node of a panel shows besides its file (record D46): where the file stands in the
//! twin's world, how the map is first seen, and its named places.

use crate::binding::Mapping;
use crate::scan::{UpAxis, one, placement};
use crate::ui::{Action, glob};
use glam::{DMat3, DVec2, DVec3};
use serde::{Deserialize, Serialize};

/// A site map. A file point p, in the file's units with Z up, stands at
/// `at + turn(yaw) * scale * (p - pivot)` in the world; with none of them given, the file uses world
/// coordinates.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct MapSpec {
    /// World position of `pivot`, in meters.
    #[serde(default)]
    pub at: [f64; 3],
    /// File point that lands on `at`; for georeferenced files a point near the site.
    #[serde(default)]
    pub pivot: [f64; 3],
    /// Turn about the world's up axis, in degrees.
    #[serde(default)]
    pub yaw: f64,
    /// Meters per unit of the file.
    #[serde(default = "one")]
    pub scale: f64,
    /// How the map is seen when its panel opens; all of it from the south by default.
    #[serde(default)]
    pub from: MapFrom,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub places: Vec<MapPlace>,
    /// A click flies the main camera to what it hit.
    #[serde(default = "yes")]
    pub fly: bool,
}

fn yes() -> bool {
    true
}

/// A view of the map: from `yaw` degrees (from +X towards +Y) and `pitch` degrees above the horizon,
/// at `distance` meters from `target`.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct MapFrom {
    pub yaw: f32,
    pub pitch: f32,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub distance: Option<f32>,
    /// World point in the middle of the view.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub target: Option<[f64; 3]>,
}

impl Default for MapFrom {
    fn default() -> Self {
        Self {
            yaw: -90.0,
            pitch: 50.0,
            distance: None,
            target: None,
        }
    }
}

/// A named part of the site: nodes of the file, or an area where the file has no node for it, as in
/// a model made from photos.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MapPlace {
    /// Written on the map; an empty one is not.
    pub name: String,
    /// Names of nodes, with `*` for any text. What hangs under a named node belongs to it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub nodes: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub area: Option<MapArea>,
    /// Signal whose value picks the color through `colors`; the map's own colors without one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub signal: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub colors: Option<Mapping>,
    /// What a click on the place runs, besides flying there.
    #[serde(rename = "do", default, skip_serializing_if = "Vec::is_empty")]
    pub actions: Vec<Action>,
}

/// A rectangle on the ground in world meters, turned by `yaw` degrees about its middle `at`.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MapArea {
    pub at: [f64; 2],
    pub size: [f64; 2],
    #[serde(default)]
    pub yaw: f64,
}

impl MapSpec {
    /// (rotation, translation) that take a file point given relative to `origin`, times `scale`, to
    /// the world.
    pub fn placement(&self, origin: [f64; 3]) -> (DMat3, DVec3) {
        placement(self.at, self.pivot, self.yaw, UpAxis::Z, self.scale, origin)
    }
}

impl MapPlace {
    /// Whether an object with these names, its own and those of the nodes above it, belongs here.
    pub fn has_node(&self, names: &[impl AsRef<str>]) -> bool {
        self.nodes
            .as_ref()
            .is_some_and(|pattern| names.iter().any(|n| glob(pattern, n.as_ref())))
    }
}

impl MapArea {
    /// The point at (u, v) of the area, each from 0 at one side to 1 at the other.
    pub fn point(&self, u: f64, v: f64) -> [f64; 2] {
        let (s, c) = self.yaw.to_radians().sin_cos();
        let own = DVec2::new((u - 0.5) * self.size[0], (v - 0.5) * self.size[1]);
        (DVec2::from(self.at) + DVec2::new(c * own.x - s * own.y, s * own.x + c * own.y)).into()
    }

    pub fn contains(&self, x: f64, y: f64) -> bool {
        let (s, c) = self.yaw.to_radians().sin_cos();
        let d = DVec2::new(x, y) - DVec2::from(self.at);
        let own = DVec2::new(c * d.x + s * d.y, c * d.y - s * d.x);
        own.x.abs() * 2.0 <= self.size[0] && own.y.abs() * 2.0 <= self.size[1]
    }
}

#[cfg(test)]
mod tests {
    use crate::{MapArea, Node};
    use serde_json::json;

    fn map(json: serde_json::Value) -> (super::MapSpec, crate::BoxSpec) {
        match serde_json::from_value(json).unwrap() {
            Node::Map { spec, boxed, .. } => (spec, boxed),
            n => panic!("{n:?} is not a map"),
        }
    }

    #[test]
    fn a_map_needs_only_its_file() {
        let (spec, _) = map(json!({ "map": "site/plant.glb" }));
        assert_eq!((spec.scale, spec.fly, spec.from.pitch), (1.0, true, 50.0));
        let (r, t) = spec.placement([5.0, 6.0, 7.0]);
        assert_eq!((r, t.to_array()), (glam::DMat3::IDENTITY, [5.0, 6.0, 7.0]));
    }

    #[test]
    fn a_map_reads_back_what_was_written() {
        let given = json!({
            "map": "site/plant.glb", "width": 420.0, "height": 280.0, "at": [10.0, 0.0, 0.0], "yaw": 90.0,
            "from": { "yaw": -60.0, "pitch": 35.0, "distance": 200.0 },
            "places": [
                { "name": "Line 3", "nodes": "line/3", "signal": "line/3/state",
                  "colors": { "thresholds": [[1.0, "#77AC30"]], "else": "#A2142F" }, "do": [{ "open": "line" }] },
                { "name": "Gate", "area": { "at": [3.0, 4.0], "size": [10.0, 2.0], "yaw": 90.0 } }
            ]
        });
        let node: Node = serde_json::from_value(given.clone()).unwrap();
        let back: Node = serde_json::from_value(serde_json::to_value(&node).unwrap()).unwrap();
        assert_eq!(node, back);
        let (spec, boxed) = map(given);
        assert_eq!((boxed.width, boxed.height), (Some(420.0), Some(280.0)));
        let names = |n: &[&str]| n.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert!(spec.places[0].has_node(&names(&["Line 3 robot 1", "line/3", "hall"])));
        assert!(!spec.places[0].has_node(&names(&["line/33"])));
        assert!(!spec.places[1].has_node(&names(&["Gate"])));
    }

    #[test]
    fn areas_turn_about_their_middle() {
        let a = MapArea {
            at: [100.0, 50.0],
            size: [20.0, 4.0],
            yaw: 90.0,
        };
        assert!(a.contains(101.0, 59.0) && a.contains(100.0, 41.0));
        assert!(!a.contains(109.0, 50.0) && !a.contains(100.0, 61.0));
    }
}
