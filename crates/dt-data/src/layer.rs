//! Live layers (record D41): shapes that a program, such as an AI agent, sends while the twin runs.
//! A shape says what to draw in a few numbers; viewers turn it into splats.
//!
//! `layer.schema.json` describes [`Shape`] to the programs that write them. Change both together.

use crate::ParamValue;
use crate::binding::parse_color;
use crate::scan::shown;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

/// JSON Schema of a [`Shape`], with a description of every field.
pub const SHAPE_SCHEMA: &str = include_str!("layer.schema.json");

pub const MAX_LAYERS: usize = 64;
/// Most shapes over all layers.
pub const MAX_SHAPES: usize = 4000;
/// Most elements over all layers, which bounds the memory and the splats of viewers: vertices,
/// triangles, heights and values count 1, others the splats that they need at least.
pub const MAX_ELEMENTS: usize = 1_000_000;
/// Most points on one tube.
pub const MAX_PATH: usize = 2000;
/// Most entries of any other list in one shape.
pub const MAX_LIST: usize = 40_000;
/// Most signals that color one shape: viewers look each of them up whenever signals change.
pub const MAX_SIGNALS: usize = 256;
/// The same over all layers.
pub const MAX_ALL_SIGNALS: usize = 10_000;
/// Most colors of a ramp, and most bytes of a signal path.
const MAX_TEXT: usize = 256;
/// Farthest coordinate and largest size, in meters.
const FAR: f32 = 10_000.0;
const SMALLEST: f32 = 0.001;
const MAX_ID: usize = 64;

/// What a shape looks like. Lengths are in meters, Z is up.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum Form {
    Sphere {
        radius: f32,
    },
    Box {
        size: [f32; 3],
    },
    /// Stands along Z. A `top_radius` of 0 makes a cone.
    Cylinder {
        radius: f32,
        height: f32,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        top_radius: Option<f32>,
    },
    /// A round tube through `points`.
    Tube {
        points: Vec<[f32; 3]>,
        radius: f32,
        /// Curves through the points instead of straight pieces between them.
        #[serde(default)]
        smooth: bool,
        /// Ends in an arrowhead at the last point.
        #[serde(default)]
        arrow: bool,
    },
    /// A height field over a rectangle: rows along Y, each with its heights along X.
    Sheet {
        size: [f32; 2],
        heights: Vec<Vec<f32>>,
    },
    /// Triangles, counterclockwise seen from outside.
    Mesh {
        vertices: Vec<[f32; 3]>,
        triangles: Vec<[u32; 3]>,
    },
    /// A soft haze that fills an ellipsoid.
    Cloud {
        size: [f32; 3],
    },
    /// Round dots.
    Points {
        points: Vec<[f32; 3]>,
        size: f32,
    },
}

/// Numbers shown as colors along a ramp.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Values {
    /// Constants or signals. One per vertex, point or height for a mesh, points or a sheet; for the
    /// other forms any number, spread evenly along the tube or from bottom to top.
    pub of: Vec<ParamValue>,
    /// Values at the two ends of the ramp.
    pub range: [f32; 2],
    /// Colors along the ramp, evenly spaced; viridis by default.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub ramp: Vec<String>,
}

fn opaque() -> f32 {
    1.0
}
fn shaded() -> f32 {
    0.75
}

/// One thing to draw. `id` is unique in its layer: a shape sent under a known id replaces it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Shape {
    pub id: String,
    pub form: Form,
    /// World position of the form's origin.
    #[serde(default)]
    pub at: [f32; 3],
    /// Degrees about X, then Y, then Z.
    #[serde(default)]
    pub turn: [f32; 3],
    /// Used without `values`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub color: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub values: Option<Values>,
    /// Of each surface: a box at 0.5 hides three quarters of what is behind it.
    #[serde(default = "opaque")]
    pub opacity: f32,
    /// How strongly the surface direction shades the color, 0 to 1.
    #[serde(default = "shaded")]
    pub shade: f32,
    /// Hidden while below 0.5.
    #[serde(default = "shown")]
    pub visible: ParamValue,
}

fn length(what: &str, v: f32) -> Result<(), String> {
    if (SMALLEST..=FAR).contains(&v) {
        Ok(())
    } else {
        Err(format!("{what} is {v}, but must be from {SMALLEST} to {FAR} m"))
    }
}

fn position(what: &str, p: &[f32]) -> Result<(), String> {
    if p.iter().all(|v| v.abs() <= FAR) {
        Ok(())
    } else {
        Err(format!("{what} is {p:?}, but coordinates must be within {FAR} m"))
    }
}

fn count(what: &str, n: usize, least: usize, most: usize) -> Result<(), String> {
    if (least..=most).contains(&n) {
        Ok(())
    } else {
        Err(format!("{n} {what}, but there must be {least} to {most}"))
    }
}

fn share(what: &str, v: f32) -> Result<(), String> {
    if (0.0..=1.0).contains(&v) {
        Ok(())
    } else {
        Err(format!("{what} is {v}, but must be from 0 to 1"))
    }
}

impl Form {
    fn check(&self) -> Result<(), String> {
        match self {
            Form::Sphere { radius } => length("radius", *radius),
            Form::Box { size } | Form::Cloud { size } => size.iter().try_for_each(|v| length("size", *v)),
            Form::Cylinder {
                radius,
                height,
                top_radius,
            } => {
                length("radius", *radius)?;
                length("height", *height)?;
                match top_radius {
                    Some(r) if *r != 0.0 => length("top_radius", *r),
                    _ => Ok(()),
                }
            }
            Form::Tube { points, radius, .. } => {
                length("radius", *radius)?;
                count("points", points.len(), 2, MAX_PATH)?;
                points.iter().try_for_each(|p| position("a point", p))?;
                if points.iter().all(|p| p == &points[0]) {
                    return Err("all points of the tube are the same".into());
                }
                Ok(())
            }
            Form::Sheet { size, heights } => {
                size.iter().try_for_each(|v| length("size", *v))?;
                count("rows of heights", heights.len(), 2, MAX_LIST / 2)?;
                let columns = heights[0].len();
                count("heights in a row", columns, 2, MAX_LIST / heights.len())?;
                if let Some(r) = heights.iter().position(|r| r.len() != columns) {
                    return Err(format!("row {r} has {} heights, row 0 has {columns}", heights[r].len()));
                }
                heights.iter().try_for_each(|r| position("a height", r))
            }
            Form::Mesh { vertices, triangles } => {
                count("vertices", vertices.len(), 3, MAX_LIST)?;
                count("triangles", triangles.len(), 1, MAX_LIST)?;
                vertices.iter().try_for_each(|p| position("a vertex", p))?;
                match triangles.iter().flatten().find(|i| **i as usize >= vertices.len()) {
                    Some(i) => Err(format!("a triangle names vertex {i} of {}", vertices.len())),
                    None => Ok(()),
                }
            }
            Form::Points { points, size } => {
                length("size", *size)?;
                count("points", points.len(), 1, MAX_LIST)?;
                points.iter().try_for_each(|p| position("a point", p))
            }
        }
    }

    /// Values that a shape with this form needs, when the number is fixed.
    fn values(&self) -> Option<usize> {
        match self {
            Form::Sheet { heights, .. } => Some(heights.len() * heights[0].len()),
            Form::Mesh { vertices, .. } => Some(vertices.len()),
            Form::Points { points, .. } => Some(points.len()),
            _ => None,
        }
    }

    fn elements(&self) -> usize {
        match self {
            Form::Tube { points, .. } => 10 * points.len(),
            Form::Points { points, .. } => 5 * points.len(),
            Form::Cloud { .. } => 400,
            Form::Sheet { heights, .. } => heights.iter().map(Vec::len).sum(),
            Form::Mesh { vertices, triangles } => vertices.len() + triangles.len(),
            _ => 0,
        }
    }
}

impl Shape {
    /// Reads a shape. The error names the shape, so that its writer can find and fix it.
    pub fn from_value(v: serde_json::Value) -> Result<Self, String> {
        let id = v["id"].as_str().unwrap_or("without an id").to_owned();
        let s: Self = serde_json::from_value(v).map_err(|e| format!("shape {id:?}: {e}"))?;
        s.check()?;
        Ok(s)
    }

    /// Refuses what viewers could not draw.
    pub fn check(&self) -> Result<(), String> {
        self.problem().map_err(|e| format!("shape {:?}: {e}", self.id))
    }

    fn problem(&self) -> Result<(), String> {
        if self.id.is_empty() || self.id.len() > MAX_ID || self.id.contains(char::is_control) {
            return Err(format!("an id has 1 to {MAX_ID} bytes and no control characters"));
        }
        self.form.check()?;
        position("at", &self.at)?;
        if !self.turn.iter().all(|v| v.is_finite()) {
            return Err("turn has a number that is not finite".into());
        }
        share("opacity", self.opacity)?;
        share("shade", self.shade)?;
        if let Some(p) = self.signals().find(|p| p.len() > MAX_TEXT) {
            return Err(format!(
                "a signal path has {} bytes, but at most {MAX_TEXT} fit",
                p.len()
            ));
        }
        let ramp = self.values.iter().flat_map(|v| &v.ramp);
        count("colors in the ramp", ramp.clone().count(), 0, MAX_TEXT)?;
        if let Some(c) = self.color.iter().chain(ramp).find(|c| parse_color(c).is_none()) {
            return Err(format!("{c:?} is not a color like \"#0072BD\""));
        }
        let Some(values) = &self.values else { return Ok(()) };
        match self.form.values() {
            Some(n) if n != values.of.len() => {
                return Err(format!("{} values, but this form needs {n}", values.of.len()));
            }
            _ => count("values", values.of.len(), 1, MAX_LIST)?,
        }
        count("signals", self.signals().count(), 0, MAX_SIGNALS)?;
        let [a, b] = values.range;
        if !(a.is_finite() && b.is_finite() && a != b) {
            return Err(format!("range is [{a}, {b}], but needs two different numbers"));
        }
        Ok(())
    }

    /// Paths of the signals that the shape follows.
    pub fn signals(&self) -> impl Iterator<Item = &str> {
        let values = self.values.iter().flat_map(|v| &v.of);
        values.chain([&self.visible]).filter_map(ParamValue::signal_path)
    }

    /// What the shape counts toward `MAX_ELEMENTS`.
    pub fn elements(&self) -> usize {
        self.form.elements() + self.values.as_ref().map_or(0, |v| v.of.len())
    }
}

/// A change to one layer: `remove` happens before `set`. Applied as a whole or not at all.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LayerChange {
    pub layer: String,
    /// Removes every shape that is not in `set`.
    #[serde(default)]
    pub replace: bool,
    /// Shapes to add, or to put in place of those with the same id.
    #[serde(default, deserialize_with = "named")]
    pub set: Vec<Shape>,
    /// Ids of shapes to remove. Unknown ones are ignored.
    #[serde(default)]
    pub remove: Vec<String>,
}

/// Reads shapes with errors that name the one they are about.
fn named<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Vec<Shape>, D::Error> {
    let shapes = Vec::<serde_json::Value>::deserialize(d)?;
    let read = shapes.into_iter().map(Shape::from_value).collect::<Result<_, _>>();
    read.map_err(serde::de::Error::custom)
}

/// A shape and the revision at which it last changed.
#[derive(Clone, Debug)]
struct Entry {
    shape: std::sync::Arc<Shape>,
    stamp: u64,
}

/// Every layer and its shapes, by id. A layer exists while it has shapes.
#[derive(Clone, Debug, Default)]
pub struct Layers {
    layers: BTreeMap<String, BTreeMap<String, Entry>>,
    revision: u64,
}

/// What a reader of [`Layers`] has: the stamps of the shapes it got.
#[derive(Clone, Debug, Default)]
pub struct LayersSeen {
    revision: u64,
    layers: BTreeMap<String, BTreeMap<String, u64>>,
}

impl Layers {
    /// Applies a change and returns how many shapes the layer has then. An error leaves everything
    /// as it was.
    pub fn apply(&mut self, change: LayerChange) -> Result<usize, String> {
        self.merge(change, true)
    }

    /// Applies a change that `changes` of other layers made. Their totals are not checked: one change
    /// at a time can pass a limit that all of them together keep.
    pub fn follow(&mut self, change: LayerChange) -> Result<usize, String> {
        self.merge(change, false)
    }

    fn merge(&mut self, change: LayerChange, limited: bool) -> Result<usize, String> {
        let name = &change.layer;
        let plain = |c: char| c.is_ascii_alphanumeric() || "-_.".contains(c);
        if name.is_empty() || name.len() > MAX_ID || !name.chars().all(plain) {
            return Err(format!(
                "layer {name:?}: an id has 1 to {MAX_ID} letters, digits, \"-\", \"_\" or \".\""
            ));
        }
        let mut ids = BTreeSet::new();
        for s in &change.set {
            s.check()?;
            if !ids.insert(&s.id) {
                return Err(format!("shape {:?} is in the change twice", s.id));
            }
        }
        let mut layer = self.layers.get(name).cloned().unwrap_or_default();
        if change.replace {
            layer.retain(|id, _| ids.contains(id));
        }
        for id in &change.remove {
            layer.remove(id);
        }
        let stamp = self.revision + 1;
        for s in &change.set {
            // An equal shape keeps its stamp, so that no reader draws it again.
            if layer.get(&s.id).is_none_or(|e| *e.shape != *s) {
                let shape = std::sync::Arc::new(s.clone());
                layer.insert(s.id.clone(), Entry { shape, stamp });
            }
        }
        if limited {
            let others = || self.layers.iter().filter(|(k, _)| *k != name).map(|(_, l)| l);
            let all = || others().chain([&layer]);
            count("layers", all().filter(|l| !l.is_empty()).count(), 0, MAX_LAYERS)?;
            count("shapes in all layers", all().map(BTreeMap::len).sum(), 0, MAX_SHAPES)?;
            let elements = all().flat_map(|l| l.values()).map(|e| e.shape.elements()).sum();
            count(
                "elements in all layers (a point of a tube counts 10, a dot 5, a cloud 400, the rest 1)",
                elements,
                0,
                MAX_ELEMENTS,
            )?;
            let signals = all().flat_map(|l| l.values()).map(|e| e.shape.signals().count()).sum();
            count("signals in all layers", signals, 0, MAX_ALL_SIGNALS)?;
        }
        let shapes = layer.len();
        if layer.is_empty() {
            self.layers.remove(name);
        } else {
            self.layers.insert(name.clone(), layer);
        }
        self.revision = stamp;
        Ok(shapes)
    }

    /// (id, number of shapes) of each layer.
    pub fn list(&self) -> impl Iterator<Item = (&str, usize)> {
        self.layers.iter().map(|(id, l)| (id.as_str(), l.len()))
    }

    /// The shapes of a layer to keep, without a copy of each.
    pub fn shared(&self, layer: &str) -> Option<Vec<std::sync::Arc<Shape>>> {
        Some(self.layers.get(layer)?.values().map(|e| e.shape.clone()).collect())
    }

    /// The shapes of a layer, by id.
    pub fn shapes(&self, layer: &str) -> Option<impl Iterator<Item = &Shape>> {
        Some(self.layers.get(layer)?.values().map(|e| &*e.shape))
    }

    /// What takes a reader from `seen` to now, one change per layer, and updates `seen`. Shapes that
    /// changed several times in between come once.
    pub fn changes(&self, seen: &mut LayersSeen) -> Vec<LayerChange> {
        if seen.revision == self.revision {
            return Vec::new();
        }
        let empty = BTreeMap::new();
        let names: BTreeSet<&String> = self.layers.keys().chain(seen.layers.keys()).collect();
        let mut out = Vec::new();
        for name in names {
            let now = self.layers.get(name).unwrap_or(&empty);
            let none = BTreeMap::new();
            let had = seen.layers.get(name).unwrap_or(&none);
            let set = now.iter().filter(|(id, e)| had.get(*id) != Some(&e.stamp));
            let set: Vec<Shape> = set.map(|(_, e)| (*e.shape).clone()).collect();
            let remove: Vec<String> = had.keys().filter(|id| !now.contains_key(*id)).cloned().collect();
            if !(set.is_empty() && remove.is_empty()) {
                out.push(LayerChange {
                    layer: name.clone(),
                    replace: false,
                    set,
                    remove,
                });
            }
        }
        seen.layers = self
            .layers
            .iter()
            .map(|(name, l)| (name.clone(), l.iter().map(|(id, e)| (id.clone(), e.stamp)).collect()))
            .collect();
        seen.revision = self.revision;
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};

    fn shape(v: Value) -> Shape {
        Shape::from_value(v).unwrap()
    }

    fn ball(id: &str, radius: f32) -> Shape {
        shape(json!({ "id": id, "form": { "sphere": { "radius": radius } } }))
    }

    fn change(layer: &str, set: Vec<Shape>) -> LayerChange {
        LayerChange {
            layer: layer.into(),
            set,
            ..Default::default()
        }
    }

    #[test]
    fn schema_and_types_name_the_same_fields() {
        let schema: Value = serde_json::from_str(SHAPE_SCHEMA).unwrap();
        let keys = |v: &Value| -> BTreeSet<String> { v.as_object().unwrap().keys().cloned().collect() };
        let forms = schema["properties"]["form"]["oneOf"].as_array().unwrap();
        let mut seen = BTreeSet::new();
        for form in forms {
            let (name, fields) = form["properties"].as_object().unwrap().iter().next().unwrap();
            // Every example is a full form: all fields the schema has, and all the type writes back.
            let example = &form["examples"][0];
            let s = shape(json!({ "id": "a", "form": example }));
            let back = serde_json::to_value(&s.form).unwrap();
            assert_eq!(keys(&back[name]), keys(&fields["properties"]), "{name}");
            assert_eq!(keys(&example[name]), keys(&fields["properties"]), "{name}");
            // Fields that the schema does not require can be left out, the others cannot.
            let required: BTreeSet<&str> = fields["required"]
                .as_array()
                .unwrap()
                .iter()
                .filter_map(Value::as_str)
                .collect();
            for field in keys(&fields["properties"]) {
                let mut less = example.clone();
                less[name].as_object_mut().unwrap().remove(&field);
                let read = Shape::from_value(json!({ "id": "a", "form": less }));
                assert_eq!(read.is_err(), required.contains(field.as_str()), "{name}.{field}");
            }
            seen.insert(name.clone());
        }
        // serde lists every variant when it meets an unknown one.
        let e = Shape::from_value(json!({ "id": "a", "form": { "cube": {} } })).unwrap_err();
        let known = e.split("expected one of").nth(1).unwrap().matches('`').count() / 2;
        assert_eq!(seen.len(), known, "{e}");

        let full = shape(schema["examples"][0].clone());
        let back = serde_json::to_value(&full).unwrap();
        let mut fields = keys(&back);
        fields.insert("color".into());
        assert_eq!(fields, keys(&schema["properties"]));
        assert_eq!(
            keys(&back["values"]),
            keys(&schema["properties"]["values"]["properties"])
        );
    }

    #[test]
    fn errors_name_the_shape_and_what_is_wrong() {
        let refuse = |v: Value, part: &str| {
            let e = Shape::from_value(v).unwrap_err();
            assert!(e.contains(part), "{e:?} does not say {part:?}");
        };
        let sphere = json!({ "sphere": { "radius": 1.0 } });
        refuse(
            json!({ "id": "a", "form": { "sphere": { "radius": -1.0 } } }),
            "shape \"a\": radius is -1",
        );
        refuse(json!({ "id": "a", "form": { "sphere": {} } }), "radius");
        refuse(json!({ "id": "a", "form": sphere, "colour": "#fff" }), "colour");
        refuse(json!({ "id": "a", "form": sphere, "color": "warm" }), "warm");
        refuse(json!({ "id": "a", "form": sphere, "opacity": 2.0 }), "opacity");
        refuse(
            json!({ "id": "a", "form": sphere, "at": [0.0, 0.0, 1e9] }),
            "coordinates",
        );
        refuse(json!({ "id": "", "form": sphere }), "id");
        let ramp = vec!["#000000"; 300];
        refuse(
            json!({ "id": "a", "form": sphere, "values": { "of": [1], "range": [0, 1], "ramp": ramp } }),
            "300 colors",
        );
        refuse(
            json!({ "id": "a", "form": sphere, "visible": { "signal": "s".repeat(300) } }),
            "300 bytes",
        );
        let sent = serde_json::from_value::<LayerChange>(json!({ "layer": "l", "set": [{ "id": "b", "form": {} }] }));
        assert!(sent.unwrap_err().to_string().contains("shape \"b\""));
        refuse(
            json!({ "id": "a", "form": { "tube": { "points": [[0, 0, 0], [0, 0, 0]], "radius": 0.1 } } }),
            "same",
        );
        refuse(
            json!({ "id": "a", "form": { "sheet": { "size": [1, 1], "heights": [[0, 0], [0]] } } }),
            "row 1",
        );
        refuse(
            json!({ "id": "a", "form": { "sheet": { "size": [1, 1], "heights": [[], []] } } }),
            "heights",
        );
        let mesh = json!({ "mesh": { "vertices": [[0, 0, 0], [1, 0, 0], [0, 1, 0]], "triangles": [[0, 1, 3]] } });
        refuse(json!({ "id": "a", "form": mesh }), "vertex 3");
        let dots = json!({ "points": { "points": [[0, 0, 0]], "size": 0.1 } });
        refuse(
            json!({ "id": "a", "form": dots, "values": { "of": [1, 2], "range": [0, 1] } }),
            "needs 1",
        );
        refuse(
            json!({ "id": "a", "form": sphere, "values": { "of": [1], "range": [2, 2] } }),
            "range",
        );
        let many: Vec<Value> = (0..300).map(|i| json!({ "signal": format!("t/{i}") })).collect();
        refuse(
            json!({ "id": "a", "form": sphere, "values": { "of": many, "range": [0, 1] } }),
            "signals",
        );
    }

    #[test]
    fn a_change_applies_as_a_whole_or_not_at_all() {
        let mut l = Layers::default();
        assert_eq!(l.apply(change("plan", vec![ball("a", 1.0), ball("b", 1.0)])), Ok(2));
        let mut bad = ball("d", 1.0);
        bad.opacity = 7.0;
        assert!(l.apply(change("plan", vec![ball("c", 1.0), bad])).is_err());
        assert!(l.apply(change("plan", vec![ball("c", 1.0), ball("c", 2.0)])).is_err());
        assert!(l.apply(change("a/b", vec![ball("c", 1.0)])).is_err());
        assert_eq!(l.list().collect::<Vec<_>>(), [("plan", 2)]);
        let swap = LayerChange {
            remove: vec!["a".into(), "unknown".into()],
            ..change("plan", vec![ball("c", 1.0)])
        };
        assert_eq!(l.apply(swap), Ok(2));
        let ids: Vec<&str> = l.shapes("plan").unwrap().map(|s| s.id.as_str()).collect();
        assert_eq!(ids, ["b", "c"]);
        let clear = LayerChange {
            replace: true,
            ..change("plan", vec![])
        };
        assert_eq!(l.apply(clear), Ok(0));
        assert!(l.shapes("plan").is_none());
    }

    #[test]
    fn limits_hold_over_all_layers() {
        let mut l = Layers::default();
        let many = |n: usize| (0..n).map(|i| ball(&i.to_string(), 1.0)).collect::<Vec<_>>();
        l.apply(change("a", many(MAX_SHAPES - 1))).unwrap();
        assert!(l.apply(change("b", many(2))).unwrap_err().contains("shapes"));
        l.apply(change("b", many(1))).unwrap();
        // Replacing a layer frees its shapes first.
        l.apply(LayerChange {
            replace: true,
            ..change("a", many(1))
        })
        .unwrap();
        for i in 0..MAX_LAYERS - 2 {
            l.apply(change(&format!("l{i}"), many(1))).unwrap();
        }
        assert!(l.apply(change("one-more", many(1))).unwrap_err().contains("layers"));
    }

    #[test]
    fn a_reader_that_applies_changes_ends_with_the_same_layers() {
        let (mut from, mut to) = (Layers::default(), Layers::default());
        let mut seen = LayersSeen::default();
        let same = |a: &Layers, b: &Layers| {
            assert!(a.list().eq(b.list()));
            for (id, _) in a.list() {
                assert!(a.shapes(id).unwrap().eq(b.shapes(id).unwrap()));
            }
        };
        let mut rng = 7u32;
        for round in 0..200 {
            for _ in 0..3 {
                rng = rng.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                let (layer, id, r) = (rng >> 30, rng >> 27 & 7, rng >> 20 & 3);
                let mut c = change(["a", "b", "c", "d"][layer as usize], vec![]);
                if r == 0 {
                    c.remove.push(id.to_string());
                } else {
                    c.set.push(ball(&id.to_string(), r as f32));
                }
                c.replace = round % 50 == 49;
                from.apply(c).unwrap();
            }
            for c in from.changes(&mut seen) {
                to.follow(c).unwrap();
            }
            same(&from, &to);
        }
        assert!(from.changes(&mut seen).is_empty());
        // A reader that comes to one layer before the other has more than the limit for a moment.
        let many = |n| (0..n).map(|i| ball(&format!("{i}"), 1.0)).collect::<Vec<_>>();
        let all = |layer: &str, n| LayerChange {
            replace: true,
            ..change(layer, many(n))
        };
        for (a, b) in [(0, MAX_SHAPES - 100), (MAX_SHAPES - 100, 0)] {
            from.apply(all("b", b.min(a))).unwrap();
            from.apply(all("a", a)).unwrap();
            from.apply(all("b", b)).unwrap();
            for c in from.changes(&mut seen) {
                to.follow(c).unwrap();
            }
            same(&from, &to);
        }
        // The same shape again is no change.
        let kept = from.shapes("a").map(|mut s| s.next().unwrap().clone());
        if let Some(s) = kept {
            from.apply(change("a", vec![s])).unwrap();
            assert!(from.changes(&mut seen).is_empty());
        }
    }
}
