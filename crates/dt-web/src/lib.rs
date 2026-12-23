//! Browser embedding of the viewer. `Viewer` draws a scene into a canvas the page owns; the page
//! drives frames (`frame` from requestAnimationFrame), forwards pointer, wheel and key input, feeds
//! the document and signal values, and takes the events the twin dispatched. Values cross the
//! boundary as JSON strings; the TypeScript package (`packages/web`) types and validates them.

#[cfg(target_arch = "wasm32")]
mod web;

use anyhow::{Context, Result};
use dt_data::{CameraSpec, PartRef, SceneLink, TransitionSpec};
use dt_renderer::RenderScene;
use dt_viewer::{Backend, Button, Show, Sky, Trail, Twin, parse_meta};
use serde::Deserialize;

/// Options of `Viewer::create`, from JSON. Every field is optional.
#[derive(Debug, Default, Deserialize)]
#[serde(default, rename_all = "camelCase", deny_unknown_fields)]
pub struct Options {
    /// Named view to start at (default: the document's `camera`, else the scene's first view).
    pub view: Option<String>,
    /// The page's name for the scene, as `scene` actions and stops give it.
    pub scene: String,
    /// `Viewer::trail` of the viewer that this one takes over from.
    pub trail: Option<Trail>,
    /// Fades in place of camera flights.
    pub reduced_motion: bool,
    /// Runtime stream to join, e.g. ws://127.0.0.1:8320/v1/stream. Without it the page feeds the
    /// document and signals.
    pub runtime: Option<String>,
    /// URL of the folder that the document's `scans`, `splats` and `map` files are in.
    pub assets: Option<String>,
    /// CloudEvents `source` of the events this viewer sends.
    pub source: Option<String>,
    pub sun_elevation: Option<f32>,
    pub sun_azimuth: Option<f32>,
    pub sun: Option<f32>,
    pub env_intensity: Option<f32>,
    pub env_yaw: Option<f32>,
    pub exposure: Option<f32>,
    pub cosmic_background: Option<bool>,
    /// `auto` (default), `webgpu` or `webgl`.
    pub backend: Backend,
}

impl Options {
    pub fn parse(json: &str) -> Result<Self> {
        if json.trim().is_empty() {
            return Ok(Self::default());
        }
        serde_json::from_str(json).context("viewer options")
    }

    pub fn sky(&self) -> Sky {
        let d = Sky::default();
        Sky {
            sun_elevation: self.sun_elevation.unwrap_or(d.sun_elevation),
            sun_azimuth: self.sun_azimuth.unwrap_or(d.sun_azimuth),
            sun: self.sun.unwrap_or(d.sun),
            env_intensity: self.env_intensity.unwrap_or(d.env_intensity),
            env_yaw: self.env_yaw.unwrap_or(d.env_yaw),
            exposure: self.exposure.unwrap_or(d.exposure),
            cosmic_background: self.cosmic_background.unwrap_or(d.cosmic_background),
        }
    }
}

/// The scene file (from `dt-viewer --export-scene`) split into the GPU scene, the views and the
/// twin with event collection on.
pub fn open_scene(bytes: &[u8], options: &Options) -> Result<(RenderScene, dt_viewer::Meta, Twin)> {
    let (meta, scene) = RenderScene::from_bytes(bytes).context("parsing the scene file")?;
    let meta = parse_meta(&meta)?;
    let source = options.source.as_deref().unwrap_or("dt-web");
    let mut twin = Twin::new(source, &scene, &meta, options.runtime.as_deref());
    twin.collect_events = true;
    Ok((scene, meta, twin))
}

/// Signal values by path from a JSON object, e.g. `{"line/motor/0/temp": 71.5}`.
pub fn parse_values(json: &str) -> Result<Vec<(String, f64)>> {
    let map: serde_json::Map<String, serde_json::Value> = serde_json::from_str(json).context("signal values")?;
    map.into_iter()
        .map(|(k, v)| {
            let x = match &v {
                serde_json::Value::Number(n) => n.as_f64(),
                serde_json::Value::Bool(b) => Some(f64::from(u8::from(*b))),
                _ => None,
            };
            x.map(|x| (k.clone(), x))
                .with_context(|| format!("signal {k}: {v} is not a number or boolean"))
        })
        .collect()
}

/// Writes `values` to the open scene at `time_ms` (Unix milliseconds).
pub fn write_values(show: &mut Show, values: &[(String, f64)], time_ms: f64) {
    show.write(values, (time_ms * 1e6) as i64);
}

/// What `Viewer::go_to` takes: a camera, and how to get there.
pub fn parse_move(camera: &str, transition: Option<&str>) -> Result<(CameraSpec, Option<TransitionSpec>)> {
    let transition = transition
        .map(|t| serde_json::from_str(t).context("transition"))
        .transpose()?;
    Ok((serde_json::from_str(camera).context("camera")?, transition))
}

/// What `Viewer::depart` takes: a scene as in a `scene` action, and the `part` that leads there.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Leave {
    pub to: String,
    pub view: Option<CameraSpec>,
    pub transition: Option<TransitionSpec>,
    pub part: Option<PartRef>,
}

impl Leave {
    pub fn parse(json: &str) -> Result<Self> {
        serde_json::from_str(json).context("scene")
    }

    pub fn split(self, twin: &Twin) -> (SceneLink, Option<[f32; 4]>) {
        let id = match self.part {
            Some(PartRef::Id(id)) => Some(id),
            Some(PartRef::Nth { family, n }) => twin.part_id(&family, n),
            Some(PartRef::Template(_)) | None => None,
        };
        let link = SceneLink {
            to: self.to,
            view: self.view,
            transition: self.transition,
        };
        (link, id.and_then(|id| twin.part_sphere(id)))
    }
}

/// The pointer button of a DOM `MouseEvent.button`: 0 left, 1 middle, 2 right.
pub fn button(b: i16) -> Button {
    match b {
        0 => Button::Left,
        1 => Button::Middle,
        _ => Button::Right,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn options_take_defaults_and_reject_unknown_fields() {
        let o = Options::parse("").unwrap();
        assert_eq!(o.sky().exposure, Sky::default().exposure);
        let o = Options::parse(r#"{"view":"aisle","exposure":0.8}"#).unwrap();
        assert_eq!(o.view.as_deref(), Some("aisle"));
        assert_eq!(o.sky().exposure, 0.8);
        assert_eq!(o.backend, Backend::Auto);
        assert_eq!(
            Options::parse(r#"{"backend":"webgl"}"#).unwrap().backend,
            Backend::WebGl
        );
        assert!(Options::parse(r#"{"exposre":1}"#).is_err());
    }

    #[test]
    fn moves_and_scenes_parse() {
        let (c, t) = parse_move(r#"{"target":[1,2,3],"yaw":90}"#, Some(r#""dither""#)).unwrap();
        assert!(matches!(c, CameraSpec::Orbit(_)));
        assert_eq!(t.unwrap().style, dt_data::TransitionStyle::Dither);
        assert!(parse_move("aisle", None).is_err(), "a name is a JSON string");
        assert!(parse_move(r#""aisle""#, Some(r#""slide""#)).is_err());
        let l = Leave::parse(r#"{"to":"cell","part":{"family":"motor","n":2}}"#).unwrap();
        assert_eq!((l.to.as_str(), l.view), ("cell", None));
        assert!(Leave::parse(r#"{"to":"cell","url":"x"}"#).is_err());
    }

    #[test]
    fn example_document_parses() {
        let doc: dt_data::Document =
            serde_json::from_str(include_str!("../../../examples/embed/src/document.json")).unwrap();
        assert_eq!(doc.panels.len(), 2);
    }

    #[test]
    fn values_take_numbers_and_booleans() {
        let mut v = parse_values(r#"{"a/b": 1.5, "c": true}"#).unwrap();
        v.sort_by(|a, b| a.0.cmp(&b.0));
        assert_eq!(v, vec![("a/b".into(), 1.5), ("c".into(), 1.0)]);
        assert!(parse_values(r#"{"a": "x"}"#).is_err());
        assert!(parse_values("[1]").is_err());
    }
}
