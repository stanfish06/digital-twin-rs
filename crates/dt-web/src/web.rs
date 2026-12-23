//! The wasm-bindgen `Viewer` class.

use crate::{Leave, Options, button, open_scene, parse_move, parse_values, write_values};
use dt_data::BackTo;
use dt_renderer::{EnvImage, Tier};
use dt_viewer::{Arrival, AssetFolder, Gpu, Screen, Show, Stage, environment};
use wasm_bindgen::prelude::*;
use web_sys::HtmlCanvasElement;

fn js_err(e: anyhow::Error) -> JsError {
    JsError::new(&format!("{e:#}"))
}

/// Installs the panic hook and the console logger once per page.
#[wasm_bindgen(start)]
fn start() {
    std::panic::set_hook(Box::new(|info| {
        web_sys::console::error_1(&format!("dt-web panic: {info}").into());
    }));
    g1_common::web::init_logger(&[]);
}

#[wasm_bindgen]
pub struct Viewer {
    screen: Screen,
    show: Show,
    /// For the scenes opened later.
    env: EnvImage,
    options: Options,
}

fn camera_json(c: &dt_renderer::Camera) -> serde_json::Value {
    serde_json::json!({ "eye": c.eye.to_array(), "target": c.target.to_array(), "fov_y_deg": c.fov_y_deg })
}

fn folder(options: &Options) -> Option<AssetFolder> {
    let url = options.assets.as_ref()?;
    Some(AssetFolder::Url(url.trim_end_matches('/').into()))
}

#[wasm_bindgen]
impl Viewer {
    /// Opens the scene file `scene` in `canvas`. The canvas `width` and `height` (device pixels)
    /// set the first frame size. `options` is a JSON `Options` object; `hdr` an optional Radiance
    /// .hdr environment.
    pub async fn create(
        canvas: HtmlCanvasElement,
        scene: Vec<u8>,
        options: String,
        hdr: Option<Vec<u8>>,
    ) -> Result<Viewer, JsError> {
        let options = Options::parse(&options).map_err(js_err)?;
        let (scene, meta, twin) = open_scene(&scene, &options).map_err(js_err)?;
        let (env, lighting) = environment(&options.sky(), hdr.as_deref()).map_err(js_err)?;
        let size = (canvas.width().max(1), canvas.height().max(1));
        let mut gpu = Gpu::open(
            options.backend,
            wgpu::InstanceDescriptor::new_without_display_handle,
            |instance| {
                Ok(Some(
                    instance.create_surface(wgpu::SurfaceTarget::Canvas(canvas.clone()))?,
                ))
            },
        )
        .await
        .map_err(js_err)?;
        let surface = gpu
            .surface
            .take()
            .ok_or_else(|| JsError::new("the canvas has no surface"))?;
        let screen = Screen::new(surface, &gpu.adapter, &gpu.device, size).map_err(js_err)?;
        let format = screen.format;
        let start = options.view.clone().unwrap_or_default();
        let mut stage = Stage::new(
            gpu.device, gpu.queue, &scene, &env, lighting, meta.views, &start, twin, format, size,
        )
        .map_err(js_err)?;
        if let Some(folder) = folder(&options) {
            stage.set_asset_folder(folder);
        }
        let mut show = Show::new(
            stage,
            format,
            &options.scene,
            options.view.as_deref(),
            options.trail.clone(),
        );
        show.reduced_motion = options.reduced_motion;
        Ok(Viewer {
            screen,
            show,
            env,
            options,
        })
    }

    /// Leaves for another scene: `link` is a JSON `Leave`. The scene to load is in `take_request`.
    pub fn depart(&mut self, link: &str) -> Result<(), JsError> {
        let (link, at) = Leave::parse(link).map_err(js_err)?.split(&self.show.stage.twin);
        self.show.depart(link, at);
        self.show.stage.touch();
        Ok(())
    }

    /// The scene that the page has to load now, once per jump: `{"id": number, "scene": name, "back":
    /// bool}`. The page answers with `open` or `fail`.
    pub fn take_request(&mut self) -> Option<String> {
        serde_json::to_string(&self.show.take_request()?).ok()
    }

    /// Shows the scene file `scene` for request `id`, with a `document` unless a runtime sends one.
    /// False when the viewer no longer waits for it. After an error the page calls `fail`.
    pub fn open(&mut self, id: u32, scene: Vec<u8>, document: Option<String>) -> Result<bool, JsError> {
        if !self.show.awaits(id) {
            return Ok(false);
        }
        let parsed = document
            .map(|d| serde_json::from_str(&d).map_err(|e| anyhow::anyhow!("document: {e}")))
            .transpose()
            .and_then(|d| Ok((d, open_scene(&scene, &self.options)?)));
        drop(scene);
        let (document, (scene, meta, twin)) = parsed.map_err(js_err)?;
        let arrival = Arrival {
            scene: &scene,
            meta,
            env: &self.env,
            twin,
            assets: folder(&self.options),
            document,
        };
        self.show.open(id, arrival).map_err(js_err)
    }

    /// The scene of request `id` did not load: the camera goes back to where it left. False when the
    /// viewer no longer waits for it.
    pub fn fail(&mut self, id: u32) -> bool {
        let waits = self.show.awaits(id);
        if waits {
            self.show.fail();
        }
        waits
    }

    /// Whether the viewer waits for a scene.
    pub fn leaving(&self) -> bool {
        self.show.leaving()
    }

    /// Goes back to the last stop, or with `scene` to where the last scene was left; false when there
    /// is none.
    pub fn back(&mut self, scene: bool) -> bool {
        self.show.stage.touch();
        self.show.back(if scene { BackTo::Scene } else { BackTo::Stop })
    }

    /// Gives scene `from` the name `to`.
    pub fn rename(&mut self, from: &str, to: &str) {
        self.show.rename(from, to);
    }

    /// The name of the open scene.
    pub fn scene(&self) -> String {
        self.show.scene().into()
    }

    /// The places `back` returns to, oldest first: `[{"scene": name, "camera": {...}}]`.
    pub fn stops(&self) -> String {
        let stops: Vec<serde_json::Value> = self
            .show
            .stops()
            .iter()
            .map(|s| serde_json::json!({ "scene": s.scene, "camera": camera_json(&s.camera.camera()) }))
            .collect();
        serde_json::Value::from(stops).to_string()
    }

    /// Place and stops, for the `trail` option of the next viewer.
    pub fn trail(&self) -> String {
        serde_json::to_string(&self.show.trail()).unwrap_or_default()
    }

    /// Whether a transition runs, the camera flies or a scene is on its way.
    pub fn moving(&self) -> bool {
        self.show.moving() || self.show.stage.flying()
    }

    /// Whether there is nothing on screen yet, or the next scene is still loading.
    pub fn loading(&self) -> bool {
        self.show.loading()
    }

    pub fn set_reduced_motion(&mut self, on: bool) {
        self.show.reduced_motion = on;
    }

    /// Renders a frame when anything changed or moves; returns whether it rendered. Call once per
    /// animation frame.
    pub fn frame(&mut self) -> bool {
        if !self.show.wants_frame() {
            return false;
        }
        let Some((frame, view)) = self.screen.frame(&self.show.stage.device) else {
            return false;
        };
        self.show.render(&view);
        self.show.stage.queue.present(frame);
        self.show.finish();
        true
    }

    /// New canvas size in device pixels and device pixels per CSS pixel.
    pub fn resize(&mut self, width: u32, height: u32, scale: f32) {
        self.show.set_scale(scale);
        if width == 0 || height == 0 || (width, height) == self.screen.size() {
            self.show.stage.touch();
            return;
        }
        self.screen.resize(&self.show.stage.device, (width, height));
        self.show.resize((width, height));
    }

    /// Pointer position in canvas device pixels.
    pub fn pointer_move(&mut self, x: f64, y: f64) {
        self.show.stage.pointer_move(x, y);
    }

    /// `MouseEvent.button`: 0 left, 1 middle, 2 right.
    pub fn pointer_down(&mut self, b: i16) {
        self.show.stage.pointer_down(button(b));
    }

    pub fn pointer_up(&mut self, b: i16) {
        self.show.stage.pointer_up(button(b));
    }

    pub fn pointer_leave(&mut self) {
        self.show.stage.pointer_leave();
    }

    /// Wheel steps; positive zooms in.
    pub fn wheel(&mut self, steps: f32) {
        self.show.stage.wheel(steps);
    }

    /// `KeyboardEvent.key` ("Escape", "1", ...).
    pub fn key(&mut self, key: &str) {
        self.show.stage.key(key);
    }

    /// Replaces the document (JSON, as `docs/architecture.md` (Document) describes).
    pub fn load(&mut self, document: &str) -> Result<(), JsError> {
        let doc = serde_json::from_str(document).map_err(|e| JsError::new(&format!("document: {e}")))?;
        self.show.stage.twin.load_document(doc);
        self.show.stage.touch();
        Ok(())
    }

    /// Writes signal values (a JSON object of path to number or boolean) at `time_ms` (Unix ms).
    pub fn write(&mut self, values: &str, time_ms: f64) -> Result<(), JsError> {
        let values = parse_values(values).map_err(js_err)?;
        write_values(&mut self.show, &values, time_ms);
        Ok(())
    }

    /// Queues an app event of type `kind` with JSON `data`; document rules see it.
    pub fn emit(&mut self, kind: &str, data: &str) -> Result<(), JsError> {
        let data = serde_json::from_str(data).map_err(|e| JsError::new(&format!("event data: {e}")))?;
        self.show.stage.twin.emit(kind, data);
        self.show.stage.touch();
        Ok(())
    }

    /// Selects the part with `part_id` as a click would (none clears). False when no part has it.
    pub fn select(&mut self, part_id: Option<f64>) -> bool {
        self.show.stage.touch();
        self.show.stage.twin.select_part(part_id.map(|p| p as u64))
    }

    /// Events dispatched since the last call, as a JSON array of CloudEvents; none when empty.
    pub fn take_events(&mut self) -> Option<String> {
        let events = self.show.take_events();
        if events.is_empty() {
            return None;
        }
        serde_json::to_string(&events).ok()
    }

    /// Turns the camera to the part with `part_id`; false when no part has it.
    pub fn focus(&mut self, part_id: f64) -> bool {
        self.show.focus(part_id as u64)
    }

    /// Moves the camera to `camera`, a JSON `CameraSpec` (a name is a JSON string), by `transition`, a
    /// JSON `TransitionSpec`; false when there is no such view or part.
    pub fn go_to(&mut self, camera: &str, transition: Option<String>) -> Result<bool, JsError> {
        let (camera, transition) = parse_move(camera, transition.as_deref()).map_err(js_err)?;
        Ok(self.show.view(&camera, transition))
    }

    /// Names of the views of the document and the scene, as a JSON array.
    pub fn views(&self) -> String {
        let stage = &self.show.stage;
        let document = stage.twin.world.document.views.iter().map(|v| v.name.as_str());
        let mut names: Vec<&str> = document.collect();
        for v in &stage.views {
            if !names.contains(&v.name.as_str()) {
                names.push(&v.name);
            }
        }
        serde_json::to_string(&names).unwrap_or_default()
    }

    /// The part id of the `n`th part of `family` (the `{n}` of signal paths); none when absent.
    pub fn part_id(&self, family: &str, n: usize) -> Option<f64> {
        self.show.stage.twin.part_id(family, n).map(|p| p as f64)
    }

    /// Bounding sphere of the part with `part_id` where it is now (after motion), as JSON
    /// `[x, y, z, radius]`; `null` when no part has the id.
    pub fn part_sphere(&self, part_id: f64) -> String {
        serde_json::to_string(&self.show.stage.twin.part_sphere(part_id as u64)).unwrap_or_default()
    }

    /// Part count per mesh family, as a JSON object.
    pub fn parts(&self) -> String {
        serde_json::to_string(&self.show.stage.twin.family_counts()).unwrap_or_default()
    }

    /// The camera as JSON: eye, target, fov_y_deg.
    pub fn camera(&self) -> String {
        camera_json(&self.show.stage.orbit.camera()).to_string()
    }

    /// The panels on screen with their resolved text and values, as JSON (`dt_ui::Ui::tree`);
    /// empty on WebGL2, which draws no panels.
    pub fn panels(&self) -> String {
        self.show
            .stage
            .ui
            .as_ref()
            .map_or_else(|| "[]".into(), |ui| ui.tree().to_string())
    }

    /// The graphics API in use: "webgpu" or "webgl".
    pub fn backend(&self) -> String {
        match self.show.stage.renderer.tier() {
            Tier::Core => "webgpu",
            Tier::WebGl2 => "webgl",
        }
        .into()
    }

    /// Registers an additional fallback font (TTF/OTF bytes) for HUD text shaping.
    pub fn register_font(&mut self, bytes: Vec<u8>) {
        self.show.stage.register_font(std::sync::Arc::new(bytes));
    }

    /// Whether the runtime connection is open (false without a runtime).
    pub fn connected(&self) -> bool {
        self.show.stage.twin.connected()
    }
}
