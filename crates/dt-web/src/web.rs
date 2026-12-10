//! The wasm-bindgen `Viewer` class.

use crate::{Options, button, open_scene, parse_values, write_values};
use dt_viewer::{Stage, environment, request_device};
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
    surface: wgpu::Surface<'static>,
    config: wgpu::SurfaceConfiguration,
    stage: Stage,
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
        let mut desc = wgpu::InstanceDescriptor::new_without_display_handle();
        desc.backends = wgpu::Backends::BROWSER_WEBGPU;
        let instance = wgpu::Instance::new(desc);
        let surface = instance
            .create_surface(wgpu::SurfaceTarget::Canvas(canvas))
            .map_err(|e| JsError::new(&format!("WebGPU canvas: {e}")))?;
        let (device, queue) = request_device(&instance, Some(&surface)).await.map_err(js_err)?;
        let adapter = instance
            .request_adapter(&wgpu::RequestAdapterOptions {
                compatible_surface: Some(&surface),
                ..Default::default()
            })
            .await
            .map_err(|e| JsError::new(&format!("WebGPU adapter: {e}")))?;
        let caps = surface.get_capabilities(&adapter);
        let format = caps
            .formats
            .iter()
            .copied()
            .find(|f| matches!(f, wgpu::TextureFormat::Bgra8Unorm | wgpu::TextureFormat::Rgba8Unorm))
            .ok_or_else(|| JsError::new("canvas has no 8-bit unorm format"))?;
        let view_format = format.add_srgb_suffix();
        let config = wgpu::SurfaceConfiguration {
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
            format,
            color_space: wgpu::SurfaceColorSpace::Auto,
            view_formats: vec![view_format],
            alpha_mode: wgpu::CompositeAlphaMode::Auto,
            width: size.0,
            height: size.1,
            desired_maximum_frame_latency: 2,
            present_mode: wgpu::PresentMode::AutoVsync,
        };
        surface.configure(&device, &config);
        let start = options.view.unwrap_or_default();
        let stage = Stage::new(
            device,
            queue,
            &scene,
            &env,
            lighting,
            meta.views,
            &start,
            twin,
            view_format,
            size,
        )
        .map_err(js_err)?;
        Ok(Viewer { surface, config, stage })
    }

    /// Renders a frame when anything changed or moves; returns whether it rendered. Call once per
    /// animation frame.
    pub fn frame(&mut self) -> bool {
        if !self.stage.wants_frame() {
            return false;
        }
        let frame = match self.surface.get_current_texture() {
            wgpu::CurrentSurfaceTexture::Success(f) | wgpu::CurrentSurfaceTexture::Suboptimal(f) => f,
            _ => {
                self.surface.configure(&self.stage.device, &self.config);
                return false;
            }
        };
        let view = frame.texture.create_view(&wgpu::TextureViewDescriptor {
            format: Some(self.config.view_formats[0]),
            ..Default::default()
        });
        self.stage.render(&view);
        self.stage.queue.present(frame);
        self.stage.finish();
        true
    }

    /// New canvas size in device pixels and device pixels per CSS pixel.
    pub fn resize(&mut self, width: u32, height: u32, scale: f32) {
        self.stage.set_scale(scale);
        if width == 0 || height == 0 || (width, height) == (self.config.width, self.config.height) {
            self.stage.touch();
            return;
        }
        self.config.width = width;
        self.config.height = height;
        self.surface.configure(&self.stage.device, &self.config);
        self.stage.resize((width, height));
    }

    /// Pointer position in canvas device pixels.
    pub fn pointer_move(&mut self, x: f64, y: f64) {
        self.stage.pointer_move(x, y);
    }

    /// `MouseEvent.button`: 0 left, 1 middle, 2 right.
    pub fn pointer_down(&mut self, b: i16) {
        self.stage.pointer_down(button(b));
    }

    pub fn pointer_up(&mut self, b: i16) {
        self.stage.pointer_up(button(b));
    }

    pub fn pointer_leave(&mut self) {
        self.stage.pointer_leave();
    }

    /// Wheel steps; positive zooms in.
    pub fn wheel(&mut self, steps: f32) {
        self.stage.wheel(steps);
    }

    /// `KeyboardEvent.key` ("Escape", "1", ...).
    pub fn key(&mut self, key: &str) {
        self.stage.key(key);
    }

    /// Replaces the document (JSON, as `docs/architecture.md` (Document) describes).
    pub fn load(&mut self, document: &str) -> Result<(), JsError> {
        let doc = serde_json::from_str(document).map_err(|e| JsError::new(&format!("document: {e}")))?;
        self.stage.twin.load_document(doc);
        self.stage.touch();
        Ok(())
    }

    /// Writes signal values (a JSON object of path to number or boolean) at `time_ms` (Unix ms).
    pub fn write(&mut self, values: &str, time_ms: f64) -> Result<(), JsError> {
        let values = parse_values(values).map_err(js_err)?;
        write_values(&mut self.stage, &values, time_ms);
        Ok(())
    }

    /// Queues an app event of type `kind` with JSON `data`; document rules see it.
    pub fn emit(&mut self, kind: &str, data: &str) -> Result<(), JsError> {
        let data = serde_json::from_str(data).map_err(|e| JsError::new(&format!("event data: {e}")))?;
        self.stage.twin.emit(kind, data);
        self.stage.touch();
        Ok(())
    }

    /// Selects the part with `part_id` as a click would (none clears). False when no part has it.
    pub fn select(&mut self, part_id: Option<f64>) -> bool {
        self.stage.touch();
        self.stage.twin.select_part(part_id.map(|p| p as u64))
    }

    /// Events dispatched since the last call, as a JSON array of CloudEvents; none when empty.
    pub fn take_events(&mut self) -> Option<String> {
        let events = self.stage.twin.take_events();
        if events.is_empty() {
            return None;
        }
        serde_json::to_string(&events).ok()
    }

    /// Turns the camera to the part with `part_id`; false when no part has it.
    pub fn focus(&mut self, part_id: f64) -> bool {
        self.stage.focus(part_id as u64)
    }

    /// Moves the camera to a named view; false when the scene has none.
    pub fn go_to(&mut self, name: &str) -> bool {
        self.stage.go_to(name)
    }

    /// Names of the scene's views, as a JSON array.
    pub fn views(&self) -> String {
        serde_json::to_string(&self.stage.views.iter().map(|v| v.name.as_str()).collect::<Vec<_>>()).unwrap_or_default()
    }

    /// The part id of the `n`th part of `family` (the `{n}` of signal paths); none when absent.
    pub fn part_id(&self, family: &str, n: usize) -> Option<f64> {
        self.stage.twin.part_id(family, n).map(|p| p as f64)
    }

    /// Bounding sphere of the part with `part_id` where it is now (after motion), as JSON
    /// `[x, y, z, radius]`; `null` when no part has the id.
    pub fn part_sphere(&self, part_id: f64) -> String {
        serde_json::to_string(&self.stage.twin.part_sphere(part_id as u64)).unwrap_or_default()
    }

    /// Part count per mesh family, as a JSON object.
    pub fn parts(&self) -> String {
        serde_json::to_string(&self.stage.twin.family_counts()).unwrap_or_default()
    }

    /// The camera as JSON: eye, target, fov_y_deg.
    pub fn camera(&self) -> String {
        let c = self.stage.orbit.camera();
        serde_json::json!({ "eye": c.eye.to_array(), "target": c.target.to_array(), "fov_y_deg": c.fov_y_deg })
            .to_string()
    }

    /// The panels on screen with their resolved text and values, as JSON (`dt_ui::Ui::tree`).
    pub fn panels(&self) -> String {
        self.stage.ui.tree().to_string()
    }

    /// Registers an additional fallback font (TTF/OTF bytes) for HUD text shaping.
    pub fn register_font(&mut self, bytes: Vec<u8>) {
        self.stage.register_font(std::sync::Arc::new(bytes));
    }

    /// Whether the runtime connection is open (false without a runtime).
    pub fn connected(&self) -> bool {
        self.stage.twin.connected()
    }
}
