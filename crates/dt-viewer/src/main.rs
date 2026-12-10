//! Development viewer for dt-renderer on the generated factory scene.
//!
//! Interactive: left drag orbits, right drag pans, wheel zooms, 1-5 jump to the named views,
//! D cycles debug views (lit, albedo, normal, roughness, AO, shadow), L toggles shadows, [ and ]
//! change exposure. `--shots DIR` renders every named view offscreen to DIR/<view>.png and exits.
//!
//! `--connect ws://host:port/v1/stream` joins a `dt-runtime`: bindings and signals restyle
//! parts live, and hovering, clicking (selects the part) and moving the camera send
//! `dt.part.hover`, `dt.part.click` and `dt.camera.move` events. With `--shots`, `--pick X,Y`
//! clicks that pixel in the first view and also writes `<view>-picked.png`.
//!
//! Natively the viewer generates and prepares the scene itself. The browser build (wasm32) loads
//! a scene file written by `--export-scene` and takes its arguments from the page URL.

#[cfg(not(target_arch = "wasm32"))]
mod materials;
mod twin;

use twin::Twin;

use anyhow::{Context, Result};
use clap::Parser;
use dt_renderer::{Camera, EnvImage, Lighting, RenderScene, Renderer, Settings};
use dt_scenegen::View;
use glam::Vec3;
use std::sync::Arc;
use winit::application::ApplicationHandler;
use winit::dpi::PhysicalSize;
use winit::event::{ElementState, MouseButton, MouseScrollDelta, WindowEvent};
use winit::event_loop::{ActiveEventLoop, EventLoop, OwnedDisplayHandle};
use winit::keyboard::{Key, NamedKey};
use winit::window::{Window, WindowId};

#[derive(Parser, Clone, Debug)]
#[command(about = "dt-renderer viewer")]
struct Args {
    /// Parts in the generated factory.
    #[arg(long, default_value_t = 20_000)]
    parts: usize,
    #[arg(long, default_value_t = 1)]
    seed: u64,
    /// Unique mesh variants per part family.
    #[arg(long, default_value_t = 8)]
    variety: u32,
    /// Window or screenshot size.
    #[arg(long, default_value_t = 1920)]
    width: u32,
    #[arg(long, default_value_t = 1080)]
    height: u32,
    /// Named view to start at.
    #[arg(long, default_value = "closeup")]
    view: String,
    /// Render every named view (or only those in --views) to DIR/<view>.png and exit.
    #[arg(long)]
    shots: Option<String>,
    /// Comma-separated subset of views for --shots.
    #[arg(long)]
    views: Option<String>,
    /// Radiance .hdr environment (a path natively, a file under ../env/ in the browser).
    /// Without it a procedural clear sky is used.
    #[arg(long)]
    hdr: Option<String>,
    /// Environment rotation about Z in degrees.
    #[arg(long, default_value_t = 0.0)]
    env_yaw: f32,
    /// Scale of the environment's lighting and background.
    #[arg(long, default_value_t = 1.0)]
    env_intensity: f32,
    /// Sun elevation and azimuth in degrees (azimuth from +X towards +Y).
    #[arg(long, default_value_t = 55.0)]
    sun_elevation: f32,
    #[arg(long, default_value_t = -38.0)]
    sun_azimuth: f32,
    /// Scale of the sun's illuminance; 0 turns it off.
    #[arg(long, default_value_t = 1.0)]
    sun: f32,
    #[arg(long, default_value_t = 0.5)]
    exposure: f32,
    /// 0 lit, 1 albedo, 2 normal, 3 roughness, 4 AO, 5 sun shadow.
    #[arg(long, default_value_t = 0)]
    debug: u32,
    /// Runtime stream to join, e.g. ws://127.0.0.1:8320/v1/stream.
    #[arg(long)]
    connect: Option<String>,
    /// With --shots: click pixel X,Y in the first view, then also write <view>-picked.png and
    /// <view>-moved.png (the camera turned 25 degrees) with their UI trees.
    #[arg(long)]
    pick: Option<String>,
    /// With --shots and --connect: how long to wait for the document and signals before rendering.
    #[arg(long, default_value_t = 3000)]
    wait_ms: u64,
    /// Write the prepared scene for the browser build into this directory and exit.
    #[arg(long)]
    export_scene: Option<String>,
}

impl Args {
    fn scene_file(&self) -> String {
        format!("viewer-{}-s{}-v{}.bin", self.parts, self.seed, self.variety)
    }

    fn lighting(&self) -> Lighting {
        let (el, az) = (self.sun_elevation.to_radians(), self.sun_azimuth.to_radians());
        Lighting {
            sun_direction: Vec3::new(el.cos() * az.cos(), el.cos() * az.sin(), el.sin()),
            sun_illuminance: Vec3::new(6.0, 5.7, 5.2) * self.sun,
            env_intensity: self.env_intensity,
            background_intensity: self.env_intensity,
            exposure: self.exposure,
            debug_view: self.debug,
            ..Default::default()
        }
    }
}

/// Scene facts stored next to the GPU arrays in the scene file.
struct Meta {
    views: Vec<View>,
    /// Mesh family of each mesh ("motor", "bolt", ...), for binding selectors.
    families: Vec<String>,
}

#[cfg(not(target_arch = "wasm32"))]
fn meta_json(meta: &Meta, parts: usize) -> serde_json::Value {
    serde_json::json!({ "parts": parts, "views": meta.views, "families": meta.families })
}

#[cfg_attr(not(target_arch = "wasm32"), allow(dead_code))]
fn parse_meta(v: &serde_json::Value) -> Result<Meta> {
    Ok(Meta {
        views: serde_json::from_value(v["views"].clone()).context("scene file has no views")?,
        families: serde_json::from_value(v["families"].clone()).context("scene file has no mesh families")?,
    })
}

#[cfg(not(target_arch = "wasm32"))]
fn build_scene(args: &Args) -> (RenderScene, Meta) {
    use dt_renderer::{InstanceInput, MeshInput, PrepOptions};
    use std::collections::HashMap;
    let t = web_time::Instant::now();
    let scene = dt_scenegen::factory(&dt_scenegen::FactoryParams {
        parts: args.parts,
        seed: args.seed,
        variety: args.variety,
        ..Default::default()
    });
    let mut index = HashMap::new();
    let mut mats = Vec::new();
    let instances: Vec<InstanceInput> = scene
        .instances
        .iter()
        .map(|i| {
            let m = *index.entry((i.surface, i.color)).or_insert_with(|| {
                mats.push(materials::material(i.surface, i.color));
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
    log::info!(
        "scene: {} parts, {} meshes, {} clusters, {} materials ({:.0} ms)",
        scene.instances.len(),
        scene.meshes.len(),
        g.clusters.len(),
        g.materials.len(),
        t.elapsed().as_secs_f64() * 1e3
    );
    let families = scene
        .meshes
        .iter()
        .map(|m| dt_scenegen::family(&m.name).to_owned())
        .collect();
    (
        g,
        Meta {
            views: scene.views,
            families,
        },
    )
}

/// The environment and the lighting that goes with it. A captured .hdr gives up its sun, which
/// replaces the --sun-elevation/--sun-azimuth sun; without a sun in the image the sun is off.
fn environment(args: &Args, hdr: Option<Vec<u8>>) -> Result<(EnvImage, Lighting)> {
    let mut light = args.lighting();
    let env = match hdr {
        Some(bytes) => {
            let mut env = EnvImage::from_hdr(&bytes)?;
            env.yaw = args.env_yaw.to_radians();
            match env.extract_sun(200.0) {
                Some((dir, e)) => {
                    log::info!("hdr sun: direction {dir:.2}, illuminance {e:.1}");
                    light.sun_direction = dir;
                    light.sun_illuminance = e * args.sun;
                }
                None => light.sun_illuminance = glam::Vec3::ZERO,
            }
            env
        }
        None => EnvImage::sky(light.sun_direction, 1024),
    };
    Ok((env, light))
}

/// Orbit camera around a target point.
#[derive(Clone, Copy)]
struct Orbit {
    target: Vec3,
    yaw: f32,
    pitch: f32,
    distance: f32,
    fov_y_deg: f32,
}

impl Orbit {
    fn from_view(v: &View) -> Self {
        let (eye, target) = v.pose(0.0);
        let d = eye - target;
        let distance = d.length().max(0.1);
        Self {
            target,
            yaw: d.y.atan2(d.x),
            pitch: (d.z / distance).asin(),
            distance,
            fov_y_deg: v.fov_y_deg,
        }
    }

    fn camera(&self) -> Camera {
        let d = Vec3::new(
            self.pitch.cos() * self.yaw.cos(),
            self.pitch.cos() * self.yaw.sin(),
            self.pitch.sin(),
        );
        Camera {
            eye: self.target + d * self.distance,
            target: self.target,
            fov_y_deg: self.fov_y_deg,
        }
    }
}

async fn request_device(
    instance: &wgpu::Instance,
    surface: Option<&wgpu::Surface<'_>>,
) -> Result<(wgpu::Device, wgpu::Queue)> {
    let adapter = instance
        .request_adapter(&wgpu::RequestAdapterOptions {
            power_preference: wgpu::PowerPreference::HighPerformance,
            compatible_surface: surface,
            force_fallback_adapter: false,
            apply_limit_buckets: false,
        })
        .await
        .context("no GPU adapter")?;
    let info = adapter.get_info();
    log::info!("adapter: {} ({:?}, {})", info.name, info.backend, info.driver_info);
    Ok(adapter
        .request_device(&wgpu::DeviceDescriptor {
            label: None,
            required_features: wgpu::Features::empty(),
            required_limits: wgpu::Limits::default(),
            experimental_features: wgpu::ExperimentalFeatures::disabled(),
            memory_hints: wgpu::MemoryHints::Performance,
            trace: wgpu::Trace::Off,
        })
        .await?)
}

fn new_instance(display: Option<OwnedDisplayHandle>) -> wgpu::Instance {
    #[allow(unused_mut)]
    let mut desc = match display {
        Some(d) => wgpu::InstanceDescriptor::new_with_display_handle(Box::new(d)),
        None => wgpu::InstanceDescriptor::new_without_display_handle(),
    };
    // In the browser use WebGPU only; never fall back to WebGL.
    #[cfg(target_arch = "wasm32")]
    {
        desc.backends = wgpu::Backends::BROWSER_WEBGPU;
    }
    wgpu::Instance::new(desc)
}

async fn sleep_ms(ms: u32) {
    #[cfg(not(target_arch = "wasm32"))]
    std::thread::sleep(std::time::Duration::from_millis(ms as u64));
    #[cfg(target_arch = "wasm32")]
    {
        let promise = js_sys::Promise::new(&mut |resolve, _| {
            if let Some(w) = web_sys::window() {
                let _ = w.set_timeout_with_callback_and_timeout_and_arguments_0(&resolve, ms as i32);
            }
        });
        let _ = wasm_bindgen_futures::JsFuture::from(promise).await;
    }
}

/// Waits for a buffer map: blocking natively, through a promise in the browser.
async fn map_read(device: &wgpu::Device, buffer: &wgpu::Buffer) -> Result<()> {
    #[cfg(not(target_arch = "wasm32"))]
    {
        let (tx, rx) = std::sync::mpsc::channel();
        buffer.map_async(wgpu::MapMode::Read, .., move |r| {
            let _ = tx.send(r);
        });
        device.poll(wgpu::PollType::wait_indefinitely())?;
        rx.recv()??;
        Ok(())
    }
    #[cfg(target_arch = "wasm32")]
    {
        let _ = device;
        let mut resolve_slot = None;
        let promise = js_sys::Promise::new(&mut |resolve, _| resolve_slot = Some(resolve));
        let resolve = resolve_slot.expect("promise executor runs synchronously");
        buffer.map_async(wgpu::MapMode::Read, .., move |_| {
            let _ = resolve.call0(&wasm_bindgen::JsValue::NULL);
        });
        wasm_bindgen_futures::JsFuture::from(promise)
            .await
            .map_err(|e| anyhow::anyhow!("{e:?}"))?;
        Ok(())
    }
}

/// Renders each view offscreen and returns (view name, PNG bytes).
#[allow(clippy::too_many_arguments)]
async fn render_shots(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    scene: &RenderScene,
    meta: &Meta,
    env: &EnvImage,
    light: &Lighting,
    args: &Args,
    twin: &mut Twin,
) -> Result<Vec<(String, Vec<u8>)>> {
    // Wait until the runtime has sent the document and signals, so the shots show live state.
    if twin.connected() {
        let start = web_time::Instant::now();
        while !(twin.got_document && twin.got_samples)
            && twin.closed.is_none()
            && (start.elapsed().as_millis() as u64) < args.wait_ms
        {
            twin.update();
            sleep_ms(20).await;
        }
        if let Some(why) = &twin.closed {
            anyhow::bail!("runtime connection: {why}");
        }
        log::info!("live: document {}, samples {}", twin.got_document, twin.got_samples);
    }
    let pick_at: Option<(u32, u32)> = match &args.pick {
        Some(p) => {
            let (x, y) = p.split_once(',').context("--pick takes X,Y")?;
            Some((x.trim().parse()?, y.trim().parse()?))
        }
        None => None,
    };
    let (w, h) = (args.width, args.height);
    let format = wgpu::TextureFormat::Rgba8UnormSrgb;
    // A validation error (e.g. a shader the browser's compiler rejects) fails the run instead of
    // writing blank images.
    let scope = device.push_error_scope(wgpu::ErrorFilter::Validation);
    let mut renderer = Renderer::new(device, queue, scene, env, format, (w, h), Settings::default());
    let mut ui = dt_ui::Ui::new(device).map_err(anyhow::Error::msg)?;
    let tex = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("shot"),
        size: wgpu::Extent3d {
            width: w,
            height: h,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
        view_formats: &[],
    });
    let view = tex.create_view(&Default::default());
    let row_pitch = (w * 4).next_multiple_of(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT);
    let wanted: Option<Vec<&str>> = args.views.as_deref().map(|v| v.split(',').collect());
    let mut out = Vec::new();
    // (file name, view, yaw in degrees, pick first)
    let mut jobs: Vec<(String, &View, f32, bool)> = Vec::new();
    for v in &meta.views {
        if wanted.as_ref().is_none_or(|w| w.contains(&v.name.as_str())) {
            jobs.push((v.name.clone(), v, 0.0, false));
        }
    }
    // The pick renders the first view twice more: picked (selection and opened panels), and moved
    // (the camera turned, to show world panels follow their anchor).
    if pick_at.is_some()
        && let Some((name, v)) = jobs.first().map(|(n, v, ..)| (n.clone(), *v))
    {
        jobs.insert(1, (format!("{name}-picked"), v, 0.0, true));
        jobs.insert(2, (format!("{name}-moved"), v, 25.0, false));
    }
    for (name, v, yaw, picked) in jobs {
        let (eye, target) = v.pose(0.0);
        let eye = target + glam::Quat::from_rotation_z(yaw.to_radians()) * (eye - target);
        let cam = Camera {
            eye,
            target,
            fov_y_deg: v.fov_y_deg,
        };
        if picked && let Some((x, y)) = pick_at {
            renderer.prepare(queue, &cam, light);
            renderer.request_pick(queue, x, y);
            let mut enc = device.create_command_encoder(&Default::default());
            renderer.encode(&mut enc, &view);
            queue.submit([enc.finish()]);
            renderer.after_submit();
            let pick = loop {
                #[cfg(not(target_arch = "wasm32"))]
                device.poll(wgpu::PollType::wait_indefinitely())?;
                if let Some(p) = renderer.take_pick() {
                    break p;
                }
                sleep_ms(5).await;
            };
            log::info!("pick at ({x}, {y}): {:?}", pick.hit);
            twin.on_pick(pick, true);
        }
        twin.update();
        twin.upload(&mut renderer, queue);
        twin.sync_panels(&mut ui);
        ui.paint(device, queue);
        renderer.prepare(queue, &cam, light);
        ui.place(renderer.view_proj(), cam.eye, (w, h));
        let buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("shot readback"),
            size: row_pitch as u64 * h as u64,
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        let mut enc = device.create_command_encoder(&Default::default());
        renderer.encode(&mut enc, &view);
        renderer.encode_overlays(device, queue, &mut enc, &view, &overlays(&ui));
        enc.copy_texture_to_buffer(
            tex.as_image_copy(),
            wgpu::TexelCopyBufferInfo {
                buffer: &buffer,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(row_pitch),
                    rows_per_image: None,
                },
            },
            tex.size(),
        );
        queue.submit([enc.finish()]);
        map_read(device, &buffer).await?;
        let mut rgba = Vec::with_capacity((w * h * 4) as usize);
        {
            let data = buffer.get_mapped_range(..)?;
            for row in data.chunks(row_pitch as usize).take(h as usize) {
                rgba.extend_from_slice(&row[..(w * 4) as usize]);
            }
        }
        let mut png_bytes = Vec::new();
        {
            let mut e = png::Encoder::new(&mut png_bytes, w, h);
            e.set_color(png::ColorType::Rgba);
            e.set_depth(png::BitDepth::Eight);
            e.write_header()?.write_image_data(&rgba)?;
        }
        log::info!("shot {name}");
        let tree = ui.tree();
        if tree.as_array().is_some_and(|t| !t.is_empty()) {
            out.push((format!("{name}-ui.json"), serde_json::to_vec_pretty(&tree)?));
        }
        out.push((format!("{name}.png"), png_bytes));
    }
    // Let the socket send the events before the caller exits.
    if twin.connected() {
        sleep_ms(300).await;
    }
    if let Some(e) = scope.pop().await {
        anyhow::bail!("GPU validation error: {e}");
    }
    Ok(out)
}

/// The UI panels as renderer overlays.
fn overlays(ui: &dt_ui::Ui) -> Vec<dt_renderer::Overlay<'_>> {
    ui.drawn()
        .into_iter()
        .map(|d| dt_renderer::Overlay {
            view: d.view,
            rect: d.placed.rect,
            depth: d.placed.depth,
            occluded_alpha: dt_ui::OCCLUDED_ALPHA,
        })
        .collect()
}

struct Gpu {
    surface: wgpu::Surface<'static>,
    config: wgpu::SurfaceConfiguration,
    device: wgpu::Device,
    queue: wgpu::Queue,
    renderer: Renderer,
    ui: dt_ui::Ui,
}

async fn init_gpu(
    window: Arc<Window>,
    display: OwnedDisplayHandle,
    scene: RenderScene,
    env: EnvImage,
    size: (u32, u32),
) -> Result<Gpu> {
    let instance = new_instance(Some(display));
    let surface = instance.create_surface(window)?;
    let (device, queue) = request_device(&instance, Some(&surface)).await?;
    let caps = surface.get_capabilities(
        &instance
            .request_adapter(&wgpu::RequestAdapterOptions {
                compatible_surface: Some(&surface),
                ..Default::default()
            })
            .await?,
    );
    let format = caps
        .formats
        .iter()
        .copied()
        .find(|f| matches!(f, wgpu::TextureFormat::Bgra8Unorm | wgpu::TextureFormat::Rgba8Unorm))
        .context("surface has no 8-bit unorm format")?;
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
    let renderer = Renderer::new(&device, &queue, &scene, &env, view_format, size, Settings::default());
    let ui = dt_ui::Ui::new(&device).map_err(anyhow::Error::msg)?;
    Ok(Gpu {
        surface,
        config,
        device,
        queue,
        renderer,
        ui,
    })
}

#[cfg(target_arch = "wasm32")]
type PendingGpu = std::rc::Rc<std::cell::RefCell<Option<Result<Gpu>>>>;

struct App {
    args: Args,
    lighting: Lighting,
    scene: Option<(RenderScene, EnvImage)>,
    meta: Meta,
    orbit: Orbit,
    window: Option<Arc<Window>>,
    gpu: Option<Gpu>,
    #[cfg(target_arch = "wasm32")]
    pending: PendingGpu,
    drag: Option<MouseButton>,
    cursor: Option<(f64, f64)>,
    error: Option<anyhow::Error>,
    twin: Twin,
    /// Left-button press position, to tell a click from an orbit drag.
    press_at: Option<(f64, f64)>,
    click_at: Option<(u32, u32)>,
    hover_moved: bool,
    /// The pick in flight is a click (else a hover).
    picking_click: bool,
    /// A pick was requested and its result has not been taken yet.
    awaiting_pick: bool,
}

impl App {
    fn new(args: Args, scene: RenderScene, env: EnvImage, lighting: Lighting, meta: Meta, twin: Twin) -> Self {
        let start = meta
            .views
            .iter()
            .find(|v| v.name == args.view)
            .or(meta.views.first())
            .map(Orbit::from_view)
            .unwrap_or(Orbit {
                target: Vec3::ZERO,
                yaw: 0.5,
                pitch: 0.4,
                distance: 20.0,
                fov_y_deg: 50.0,
            });
        Self {
            lighting,
            args,
            scene: Some((scene, env)),
            meta,
            orbit: start,
            window: None,
            gpu: None,
            #[cfg(target_arch = "wasm32")]
            pending: Default::default(),
            drag: None,
            cursor: None,
            error: None,
            twin,
            press_at: None,
            click_at: None,
            hover_moved: false,
            picking_click: false,
            awaiting_pick: false,
        }
    }

    fn redraw(&mut self) {
        let Some(gpu) = &mut self.gpu else { return };
        let frame = match gpu.surface.get_current_texture() {
            wgpu::CurrentSurfaceTexture::Success(f) | wgpu::CurrentSurfaceTexture::Suboptimal(f) => f,
            _ => {
                gpu.surface.configure(&gpu.device, &gpu.config);
                return;
            }
        };
        let view = frame.texture.create_view(&wgpu::TextureViewDescriptor {
            format: Some(gpu.config.view_formats[0]),
            ..Default::default()
        });
        let cam = self.orbit.camera();
        let twin = &mut self.twin;
        twin.camera(&cam);
        twin.update();
        twin.upload(&mut gpu.renderer, &gpu.queue);
        // A click takes the pick slot before a hover; a busy slot keeps the click for later.
        // The pointer over a panel hovers no part.
        let over_panel = self
            .cursor
            .is_some_and(|(x, y)| gpu.ui.hit(x as f32, y as f32).is_some());
        if let Some((x, y)) = self.click_at {
            if gpu.renderer.request_pick(&gpu.queue, x, y) {
                self.click_at = None;
                self.picking_click = true;
                self.awaiting_pick = true;
            }
        } else if self.hover_moved
            && self.drag.is_none()
            && !over_panel
            && let Some((x, y)) = self.cursor
            && gpu.renderer.request_pick(&gpu.queue, x as u32, y as u32)
        {
            self.hover_moved = false;
            self.picking_click = false;
            self.awaiting_pick = true;
        }
        if let Some(w) = &self.window {
            gpu.ui.set_scale(w.scale_factor() as f32);
        }
        twin.sync_panels(&mut gpu.ui);
        gpu.ui.paint(&gpu.device, &gpu.queue);
        gpu.renderer.prepare(&gpu.queue, &cam, &self.lighting);
        gpu.ui.place(gpu.renderer.view_proj(), cam.eye, gpu.renderer.size());
        let mut enc = gpu.device.create_command_encoder(&Default::default());
        gpu.renderer.encode(&mut enc, &view);
        gpu.renderer
            .encode_overlays(&gpu.device, &gpu.queue, &mut enc, &view, &overlays(&gpu.ui));
        gpu.queue.submit([enc.finish()]);
        gpu.queue.present(frame);
        gpu.renderer.after_submit();
        #[cfg(not(target_arch = "wasm32"))]
        let _ = gpu.device.poll(wgpu::PollType::Poll);
        if let Some(p) = gpu.renderer.take_pick() {
            self.awaiting_pick = false;
            twin.on_pick(p, self.picking_click);
        }
    }

    fn key(&mut self, key: &Key) {
        match key {
            Key::Character(c) => match c.as_str() {
                d @ ("1" | "2" | "3" | "4" | "5") => {
                    let i: usize = d.parse().unwrap_or(1);
                    if let Some(v) = self.meta.views.get(i - 1) {
                        self.orbit = Orbit::from_view(v);
                    }
                }
                "d" => self.lighting.debug_view = (self.lighting.debug_view + 1) % 6,
                "l" => self.lighting.shadows = !self.lighting.shadows,
                "[" => self.lighting.exposure /= 1.25,
                "]" => self.lighting.exposure *= 1.25,
                _ => {}
            },
            Key::Named(NamedKey::Escape) => {
                self.lighting.debug_view = 0;
                self.twin.key("Escape");
            }
            _ => {}
        }
    }
}

impl ApplicationHandler for App {
    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        if self.window.is_some() {
            return;
        }
        #[allow(unused_mut)]
        let mut attrs = Window::default_attributes()
            .with_title("dt-viewer")
            .with_inner_size(PhysicalSize::new(self.args.width, self.args.height));
        #[cfg(target_arch = "wasm32")]
        {
            use winit::platform::web::WindowAttributesExtWebSys;
            attrs = attrs.with_append(true);
        }
        let window = match event_loop.create_window(attrs) {
            Ok(w) => Arc::new(w),
            Err(e) => {
                self.error = Some(e.into());
                return event_loop.exit();
            }
        };
        self.window = Some(window.clone());
        let Some((scene, env)) = self.scene.take() else { return };
        let s = window.inner_size();
        let size = if s.width > 0 && s.height > 0 {
            (s.width, s.height)
        } else {
            (self.args.width, self.args.height)
        };
        let init = init_gpu(window.clone(), event_loop.owned_display_handle(), scene, env, size);
        #[cfg(not(target_arch = "wasm32"))]
        match pollster::block_on(init) {
            Ok(gpu) => {
                self.gpu = Some(gpu);
                window.request_redraw();
            }
            Err(e) => {
                self.error = Some(e);
                event_loop.exit();
            }
        }
        #[cfg(target_arch = "wasm32")]
        {
            let pending = self.pending.clone();
            wasm_bindgen_futures::spawn_local(async move {
                *pending.borrow_mut() = Some(init.await);
                window.request_redraw();
            });
        }
    }

    fn window_event(&mut self, event_loop: &ActiveEventLoop, _id: WindowId, event: WindowEvent) {
        #[cfg(target_arch = "wasm32")]
        if self.gpu.is_none() {
            match self.pending.borrow_mut().take() {
                Some(Ok(gpu)) => self.gpu = Some(gpu),
                Some(Err(e)) => {
                    g1_common::web::done(&format!("{e:#}"));
                    return event_loop.exit();
                }
                None => {}
            }
        }
        let mut redraw = false;
        match event {
            WindowEvent::CloseRequested => event_loop.exit(),
            WindowEvent::Resized(size) => {
                if let Some(gpu) = &mut self.gpu
                    && size.width > 0
                    && size.height > 0
                {
                    gpu.config.width = size.width;
                    gpu.config.height = size.height;
                    gpu.surface.configure(&gpu.device, &gpu.config);
                    gpu.renderer.resize(&gpu.device, (size.width, size.height));
                    redraw = true;
                }
            }
            WindowEvent::RedrawRequested => self.redraw(),
            WindowEvent::MouseInput { state, button, .. } => {
                self.drag = (state == ElementState::Pressed).then_some(button);
                if button == MouseButton::Left {
                    match state {
                        ElementState::Pressed => self.press_at = self.cursor,
                        ElementState::Released => {
                            // Under 4 px of movement is a click, not an orbit.
                            if let (Some((x0, y0)), Some((x, y))) = (self.press_at.take(), self.cursor)
                                && (x - x0).hypot(y - y0) < 4.0
                            {
                                // Panels take clicks before the scene.
                                match self.gpu.as_ref().and_then(|g| g.ui.hit(x as f32, y as f32)) {
                                    Some(hit) => {
                                        if let Some(row) = hit.button {
                                            self.twin.press(&hit.key, row);
                                        }
                                    }
                                    None => self.click_at = Some((x as u32, y as u32)),
                                }
                                redraw = true;
                            }
                        }
                    }
                }
            }
            WindowEvent::CursorMoved { position, .. } => {
                if let (Some(b), Some((x0, y0))) = (self.drag, self.cursor) {
                    let (dx, dy) = ((position.x - x0) as f32, (position.y - y0) as f32);
                    let o = &mut self.orbit;
                    match b {
                        MouseButton::Left => {
                            o.yaw -= dx * 0.005;
                            o.pitch = (o.pitch + dy * 0.005).clamp(-1.5, 1.5);
                        }
                        _ => {
                            let cam = o.camera();
                            let fwd = (cam.target - cam.eye).normalize();
                            let right = fwd.cross(Vec3::Z).normalize();
                            let up = right.cross(fwd);
                            let k = o.distance * 0.0015;
                            o.target += (-right * dx + up * dy) * k;
                        }
                    }
                    redraw = true;
                }
                self.cursor = Some((position.x, position.y));
                self.hover_moved = true;
            }
            WindowEvent::MouseWheel { delta, .. } => {
                let s = match delta {
                    MouseScrollDelta::LineDelta(_, y) => y,
                    MouseScrollDelta::PixelDelta(p) => p.y as f32 / 60.0,
                };
                self.orbit.distance = (self.orbit.distance * 0.88f32.powf(s)).max(0.05);
                redraw = true;
            }
            WindowEvent::KeyboardInput { event, .. } if event.state == ElementState::Pressed => {
                self.key(&event.logical_key);
                redraw = true;
            }
            _ => {}
        }
        if redraw && let Some(w) = &self.window {
            w.request_redraw();
        }
    }

    /// Live data needs a frame loop even without input; so does a pick waiting for its result.
    fn about_to_wait(&mut self, _event_loop: &ActiveEventLoop) {
        if (self.twin.connected() || self.awaiting_pick || self.click_at.is_some())
            && let Some(w) = &self.window
        {
            w.request_redraw();
        }
    }
}

#[cfg(not(target_arch = "wasm32"))]
fn main() -> Result<()> {
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("info,wgpu_core=warn,wgpu_hal=warn"))
        .init();
    let args = Args::parse();
    let (scene, meta) = build_scene(&args);
    if let Some(dir) = &args.export_scene {
        let path = std::path::Path::new(dir).join(args.scene_file());
        std::fs::create_dir_all(dir)?;
        std::fs::write(&path, scene.to_bytes(&meta_json(&meta, args.parts)))?;
        println!("scene: {}", path.display());
        return Ok(());
    }
    let hdr = match &args.hdr {
        Some(p) => Some(std::fs::read(p).with_context(|| format!("reading {p}"))?),
        None => None,
    };
    let (env, light) = environment(&args, hdr)?;
    let mut twin = Twin::new("viewer-native", &scene, &meta.families, args.connect.as_deref());
    if let Some(dir) = &args.shots {
        let instance = new_instance(None);
        let (device, queue) = pollster::block_on(request_device(&instance, None))?;
        let shots = pollster::block_on(render_shots(
            &device, &queue, &scene, &meta, &env, &light, &args, &mut twin,
        ))?;
        std::fs::create_dir_all(dir)?;
        for (name, bytes) in shots {
            let path = std::path::Path::new(dir).join(name);
            std::fs::write(&path, bytes)?;
            println!("{}", path.display());
        }
        return Ok(());
    }
    let mut app = App::new(args, scene, env, light, meta, twin);
    EventLoop::new()?.run_app(&mut app)?;
    app.error.map_or(Ok(()), Err)
}

#[cfg(target_arch = "wasm32")]
fn main() {
    use winit::platform::web::EventLoopExtWebSys;
    g1_common::web::install_panic_hook();
    g1_common::web::init_logger(&["dt_viewer", "dt_renderer"]);
    let args = match Args::try_parse_from(g1_common::web::url_args("dt-viewer")) {
        Ok(a) => a,
        Err(e) => return g1_common::web::done(&e.to_string()),
    };
    wasm_bindgen_futures::spawn_local(async move {
        let run = async {
            let url = format!("../scenes/{}", args.scene_file());
            let bytes = g1_common::web::fetch_bytes(&url).await.map_err(anyhow::Error::msg)?;
            let (meta, scene) = RenderScene::from_bytes(&bytes).with_context(|| format!("parsing {url}"))?;
            let meta = parse_meta(&meta)?;
            let hdr = match &args.hdr {
                Some(name) => Some(
                    g1_common::web::fetch_bytes(&format!("../env/{name}"))
                        .await
                        .map_err(anyhow::Error::msg)?,
                ),
                None => None,
            };
            let (env, light) = environment(&args, hdr)?;
            let mut twin = Twin::new("viewer-web", &scene, &meta.families, args.connect.as_deref());
            if let Some(dir) = &args.shots {
                let instance = new_instance(None);
                let (device, queue) = request_device(&instance, None).await?;
                for (name, bytes) in
                    render_shots(&device, &queue, &scene, &meta, &env, &light, &args, &mut twin).await?
                {
                    g1_common::web::send(format!("/results/{dir}/{name}"), bytes);
                }
                g1_common::web::done("ok");
                return anyhow::Ok(());
            }
            let app = App::new(args, scene, env, light, meta, twin);
            EventLoop::new()?.spawn_app(app);
            anyhow::Ok(())
        };
        if let Err(e) = run.await {
            g1_common::web::done(&format!("{e:#}"));
        }
    });
}
