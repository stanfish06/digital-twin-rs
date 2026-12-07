//! G1 prototype benchmark: renders the generated factory with the GPU-driven renderer
//! (`--draw clusters`, or the looped-indirect comparator with `--draw looped`), walks the
//! benchmark views and writes a JSON report.
//!
//! Natively it generates and prepares the scene itself. The browser build (wasm32) loads a scene
//! file written by `--export-scene`, takes its arguments from the page URL and sends the
//! report and screenshots to `g1-serve`.

mod prep;
mod render;
mod timer;

use anyhow::{Context, Result};
use clap::Parser;
use g1_common::{BenchArgs, Report, ViewRunner};
use prep::{GpuScene, SceneMeta};
use render::{DrawMode, Renderer, Settings};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use web_time::Instant;
use winit::application::ApplicationHandler;
use winit::dpi::PhysicalSize;
use winit::event::WindowEvent;
use winit::event_loop::{ActiveEventLoop, EventLoop, OwnedDisplayHandle};
use winit::window::{Window, WindowId};

#[derive(Parser, Clone)]
#[command(about = "G1 cluster-draw prototype benchmark")]
struct Args {
    #[command(flatten)]
    common: BenchArgs,
    /// LOD error tolerance in pixels.
    #[arg(long, default_value_t = 1.0)]
    lod_px: f32,
    /// Skip parts whose bounding sphere projects smaller than this many pixels.
    #[arg(long, default_value_t = 1.0)]
    min_px: f32,
    /// Request the adapter's limits instead of the WebGPU defaults.
    #[arg(long)]
    native_limits: bool,
    /// Draw scheme: cluster size-class draws, or one indexed draw per mesh LOD (choice 3 comparator).
    #[arg(long, value_enum, default_value_t = DrawMode::Clusters)]
    draw: DrawMode,
    /// Write the prepared scene for the browser build into this directory and exit.
    #[arg(long)]
    export_scene: Option<PathBuf>,
}

impl Args {
    /// Report name: "cluster" or "looped", with "-web" in the browser.
    fn bench(&self) -> String {
        let base = match self.draw {
            DrawMode::Clusters => "cluster",
            DrawMode::Looped => "looped",
        };
        if cfg!(target_arch = "wasm32") {
            format!("{base}-web")
        } else {
            base.to_string()
        }
    }
}

/// Writes a result file natively; in the browser, sends it to g1-serve.
fn store(path: &Path, bytes: Vec<u8>) -> Result<()> {
    #[cfg(not(target_arch = "wasm32"))]
    {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        std::fs::write(path, bytes)?;
    }
    #[cfg(target_arch = "wasm32")]
    g1_common::web::store(path, bytes);
    Ok(())
}

struct Gpu {
    surface: wgpu::Surface<'static>,
    config: wgpu::SurfaceConfiguration,
    view_format: wgpu::TextureFormat,
    device: wgpu::Device,
    queue: wgpu::Queue,
    renderer: Renderer,
    adapter: wgpu::AdapterInfo,
    can_capture: bool,
}

async fn init_gpu(window: Arc<Window>, display: OwnedDisplayHandle, args: Args, scene: GpuScene) -> Result<Gpu> {
    let a = &args.common;
    #[allow(unused_mut)]
    let mut desc = wgpu::InstanceDescriptor::new_with_display_handle(Box::new(display));
    // In the browser use WebGPU only; never fall back to WebGL.
    #[cfg(target_arch = "wasm32")]
    {
        desc.backends = wgpu::Backends::BROWSER_WEBGPU;
    }
    let instance = wgpu::Instance::new(desc);
    let surface = instance.create_surface(window.clone())?;
    let adapter = instance
        .request_adapter(&wgpu::RequestAdapterOptions {
            power_preference: wgpu::PowerPreference::HighPerformance,
            compatible_surface: Some(&surface),
            force_fallback_adapter: false,
            apply_limit_buckets: false,
        })
        .await
        .context("no GPU adapter")?;
    let info = adapter.get_info();
    log::info!("adapter: {} ({:?}, {})", info.name, info.backend, info.driver_info);
    let needed = args.draw.features();
    if !adapter.features().contains(needed) {
        anyhow::bail!("adapter lacks {:?}, required by --draw {:?}", needed, args.draw);
    }
    let features = (adapter.features() & wgpu::Features::TIMESTAMP_QUERY) | needed;
    let limits = if args.native_limits {
        adapter.limits()
    } else {
        wgpu::Limits::default()
    };
    let (device, queue) = adapter
        .request_device(&wgpu::DeviceDescriptor {
            label: None,
            required_features: features,
            required_limits: limits,
            experimental_features: wgpu::ExperimentalFeatures::disabled(),
            memory_hints: wgpu::MemoryHints::Performance,
            trace: wgpu::Trace::Off,
        })
        .await?;
    let size = window.inner_size();
    let (width, height) = if size.width > 0 && size.height > 0 {
        (size.width, size.height)
    } else {
        (a.width, a.height)
    };
    let caps = surface.get_capabilities(&adapter);
    // 8-bit unorm with an sRGB view: screenshots assume 4 bytes per pixel.
    let format = caps
        .formats
        .iter()
        .copied()
        .find(|f| matches!(f, wgpu::TextureFormat::Bgra8Unorm | wgpu::TextureFormat::Rgba8Unorm))
        .context("surface has no 8-bit unorm format")?;
    log::info!(
        "surface {width}x{height}, formats {:?}, using {format:?}; present modes {:?}",
        caps.formats,
        caps.present_modes
    );
    let view_format = format.add_srgb_suffix();
    // wgpu's WebGPU backend reports only RENDER_ATTACHMENT, but canvases accept COPY_SRC.
    let can_capture = cfg!(target_arch = "wasm32") || caps.usages.contains(wgpu::TextureUsages::COPY_SRC);
    let mut usage = wgpu::TextureUsages::RENDER_ATTACHMENT;
    if can_capture {
        usage |= wgpu::TextureUsages::COPY_SRC;
    }
    let config = wgpu::SurfaceConfiguration {
        usage,
        format,
        color_space: wgpu::SurfaceColorSpace::Auto,
        view_formats: vec![view_format],
        alpha_mode: wgpu::CompositeAlphaMode::Auto,
        width,
        height,
        desired_maximum_frame_latency: 2,
        present_mode: if a.vsync {
            wgpu::PresentMode::AutoVsync
        } else {
            wgpu::PresentMode::AutoNoVsync
        },
    };
    surface.configure(&device, &config);
    let t = Instant::now();
    let settings = Settings {
        lod_tolerance_px: args.lod_px,
        min_size_px: args.min_px,
    };
    let renderer = Renderer::new(
        &device,
        &queue,
        &scene,
        args.draw,
        view_format,
        (width, height),
        settings,
    );
    log::info!(
        "upload {:.0} ms; {}",
        t.elapsed().as_secs_f64() * 1e3,
        renderer.describe()
    );
    Ok(Gpu {
        surface,
        config,
        view_format,
        device,
        queue,
        renderer,
        adapter: info,
        can_capture,
    })
}

/// Measured frames of one view timed by GPU completion: from when the GPU finishes the work
/// submitted before the first measured frame until it finishes the last measured frame, divided
/// by the frame count. Both ends come from the GPU, so the value stays correct when the CPU runs
/// ahead (Bevy reports the same counter).
struct Synced {
    view: usize,
    frames: u32,
    start: Arc<Mutex<Option<Instant>>>,
    /// When the GPU finished the latest measured frame.
    last_done: Arc<Mutex<Option<Instant>>>,
}

/// Frames the browser build lets the CPU run ahead of the GPU. Browsers give no backpressure
/// when acquiring the canvas texture, so without a limit the CPU queues frames without bound.
const MAX_IN_FLIGHT: usize = 2;

/// GPU init result handed from the async task to the event loop (browser only).
#[cfg(target_arch = "wasm32")]
type PendingGpu = std::rc::Rc<std::cell::RefCell<Option<Result<Gpu>>>>;

struct App {
    args: Args,
    scene: Option<GpuScene>,
    meta: Report,
    runner: Option<ViewRunner>,
    window: Option<Arc<Window>>,
    gpu: Option<Gpu>,
    #[cfg(target_arch = "wasm32")]
    pending_gpu: PendingGpu,
    /// View whose counters are being read back.
    counters_view: Option<usize>,
    captures: Vec<Capture>,
    synced: Vec<Synced>,
    /// Submitted frames the GPU has not finished.
    in_flight: Arc<AtomicUsize>,
    /// All views rendered; waiting for readbacks before the report.
    rendered: bool,
    error: Option<anyhow::Error>,
}

impl App {
    fn new(args: Args, scene: GpuScene, meta: Report, views: Vec<dt_scenegen::View>) -> Self {
        let runner = ViewRunner::new(args.common.select_views(&views), &args.common);
        Self {
            args,
            scene: Some(scene),
            meta,
            runner: Some(runner),
            window: None,
            gpu: None,
            #[cfg(target_arch = "wasm32")]
            pending_gpu: Default::default(),
            counters_view: None,
            captures: Vec::new(),
            synced: Vec::new(),
            in_flight: Arc::new(AtomicUsize::new(0)),
            rendered: false,
            error: None,
        }
    }

    /// Runs one step: collects finished readbacks, then renders the next frame. Returns false
    /// when all views are rendered and every readback has arrived.
    fn frame(&mut self) -> Result<bool> {
        let gpu = self.gpu.as_mut().context("gpu not initialized")?;
        let runner = self.runner.as_mut().context("runner not initialized")?;
        let _ = gpu.device.poll(wgpu::PollType::Poll);
        if let Some(t) = &mut gpu.renderer.timer {
            for f in t.harvest(&gpu.device) {
                for (pass, ms) in f {
                    runner.record_gpu(pass, ms);
                }
            }
        }
        if let Some(view) = self.counters_view
            && let Some(c) = gpu.renderer.take_counters()
        {
            self.counters_view = None;
            let set = |runner: &mut ViewRunner, k: &str, v: f64| runner.set_counter(view, k, v);
            set(runner, "visible_instances", c.visible_instances as f64);
            set(runner, "lod_triangles", c.lod_triangles as f64);
            match self.args.draw {
                DrawMode::Clusters => {
                    let slots: u64 = c
                        .clusters
                        .iter()
                        .zip(prep::CLASS_TRIS)
                        .map(|(&n, t)| n as u64 * t as u64)
                        .sum();
                    set(runner, "work_items", c.work_items as f64);
                    for (k, n) in c.clusters.iter().enumerate() {
                        set(runner, &format!("clusters_class{}", prep::CLASS_TRIS[k]), *n as f64);
                    }
                    set(runner, "clusters_total", c.clusters.iter().sum::<u32>() as f64);
                    set(runner, "triangle_slots", slots as f64);
                    set(runner, "work_overflow", c.work_overflow as f64);
                    set(runner, "cluster_overflow", c.cluster_overflow as f64);
                }
                DrawMode::Looped => set(runner, "nonempty_draws", c.nonempty_draws as f64),
            }
        }
        let mut i = 0;
        while i < self.captures.len() {
            if self.captures[i].ready.load(Ordering::Acquire) {
                let cap = self.captures.swap_remove(i);
                let (view, path) = (cap.view, cap.path.clone());
                store(&path, cap.png(gpu.config.format)?)?;
                runner.set_screenshot(view, path.display().to_string());
            } else {
                i += 1;
            }
        }
        let in_flight = self.in_flight.load(Ordering::Acquire);
        if self.rendered {
            return Ok(!self.captures.is_empty() || self.counters_view.is_some() || in_flight > 0);
        }
        if cfg!(target_arch = "wasm32") && in_flight >= MAX_IN_FLIGHT {
            return Ok(true);
        }
        let Some(plan) = runner.begin_frame() else {
            self.rendered = true;
            return Ok(true);
        };
        gpu.renderer
            .set_camera(&gpu.queue, plan.eye, plan.target, plan.fov_y_deg);
        let frame = match gpu.surface.get_current_texture() {
            wgpu::CurrentSurfaceTexture::Success(t) | wgpu::CurrentSurfaceTexture::Suboptimal(t) => t,
            wgpu::CurrentSurfaceTexture::Outdated | wgpu::CurrentSurfaceTexture::Lost => {
                gpu.surface.configure(&gpu.device, &gpu.config);
                return Ok(true);
            }
            other => {
                log::warn!("surface texture unavailable: {other:?}");
                return Ok(true);
            }
        };
        let view = frame.texture.create_view(&wgpu::TextureViewDescriptor {
            format: Some(gpu.view_format),
            ..Default::default()
        });
        let mut encoder = gpu.device.create_command_encoder(&Default::default());
        gpu.renderer.encode(&mut encoder, &view);
        let counters = plan.last_warmup && gpu.renderer.copy_counters(&mut encoder);
        let capture = (plan.capture && gpu.can_capture).then(|| {
            let dir = self.args.common.report_path(&self.args.bench()).with_extension("");
            let path = dir.join(format!("{}.png", runner.view_name(plan.view)));
            Capture::record(&gpu.device, &mut encoder, &frame.texture, plan.view, path)
        });
        if plan.measure_start {
            let start: Arc<Mutex<Option<Instant>>> = Default::default();
            let at = start.clone();
            gpu.queue.on_submitted_work_done(move || {
                *at.lock().expect("synced lock") = Some(Instant::now());
            });
            self.synced.push(Synced {
                view: plan.view,
                frames: 0,
                start,
                last_done: Default::default(),
            });
        }
        let measured = runner.measuring();
        gpu.queue.submit([encoder.finish()]);
        self.in_flight.fetch_add(1, Ordering::AcqRel);
        let in_flight = self.in_flight.clone();
        let last_done = self
            .synced
            .last_mut()
            .filter(|s| measured && s.view == plan.view)
            .map(|s| {
                s.frames += 1;
                s.last_done.clone()
            });
        gpu.queue.on_submitted_work_done(move || {
            if let Some(d) = last_done {
                *d.lock().expect("synced lock") = Some(Instant::now());
            }
            in_flight.fetch_sub(1, Ordering::AcqRel);
        });
        if let Some(t) = &mut gpu.renderer.timer {
            t.after_submit();
        }
        if counters {
            gpu.renderer.request_counters();
            self.counters_view = Some(plan.view);
        }
        if let Some(cap) = capture {
            cap.map();
            self.captures.push(cap);
        }
        gpu.queue.present(frame);
        Ok(true)
    }

    fn finish(&mut self) -> Result<PathBuf> {
        let gpu = self.gpu.as_ref().context("gpu not initialized")?;
        let mut report = std::mem::take(&mut self.meta);
        report.adapter = gpu.adapter.name.clone();
        report.backend = format!("{:?}", gpu.adapter.backend);
        report.driver = format!("{} {}", gpu.adapter.driver, gpu.adapter.driver_info);
        report.width = gpu.config.width;
        report.height = gpu.config.height;
        let mut runner = self.runner.take().context("runner missing")?;
        for s in &self.synced {
            let start = *s.start.lock().expect("synced lock");
            let done = *s.last_done.lock().expect("synced lock");
            if let (Some(start), Some(done)) = (start, done) {
                let ms = (done - start).as_secs_f64() * 1e3 / s.frames.max(1) as f64;
                runner.set_counter(s.view, "synced_frame_ms", ms);
            }
        }
        report.views = runner.into_results();
        let path = self.args.common.report_path(&self.args.bench());
        store(&path, report.to_json().into_bytes())?;
        Ok(path)
    }

    /// Ends the run: prints the report path natively, tells g1-serve in the browser.
    fn end(&mut self, event_loop: &ActiveEventLoop, result: Result<PathBuf>) {
        match result {
            Ok(path) => {
                println!("report: {}", path.display());
                #[cfg(target_arch = "wasm32")]
                g1_common::web::done("ok");
            }
            Err(e) => {
                log::error!("{e:#}");
                #[cfg(target_arch = "wasm32")]
                g1_common::web::done(&format!("{e:#}"));
                self.error = Some(e);
            }
        }
        event_loop.exit();
    }

    fn step(&mut self, event_loop: &ActiveEventLoop) {
        if self.gpu.is_none() || event_loop.exiting() {
            return;
        }
        match self.frame() {
            Ok(true) => {}
            Ok(false) => {
                let r = self.finish();
                self.end(event_loop, r);
            }
            Err(e) => self.end(event_loop, Err(e)),
        }
    }
}

impl ApplicationHandler for App {
    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        if self.window.is_some() {
            return;
        }
        let a = &self.args.common;
        #[allow(unused_mut)]
        let mut attrs = Window::default_attributes()
            .with_title(format!("G1 {} benchmark", self.args.bench()))
            .with_inner_size(PhysicalSize::new(a.width, a.height))
            .with_resizable(false);
        #[cfg(target_arch = "wasm32")]
        {
            use winit::platform::web::WindowAttributesExtWebSys;
            attrs = attrs.with_append(true);
        }
        let window = match event_loop.create_window(attrs) {
            Ok(w) => Arc::new(w),
            Err(e) => return self.end(event_loop, Err(e.into())),
        };
        self.window = Some(window.clone());
        let Some(scene) = self.scene.take() else { return };
        let init = init_gpu(
            window.clone(),
            event_loop.owned_display_handle(),
            self.args.clone(),
            scene,
        );
        #[cfg(not(target_arch = "wasm32"))]
        match pollster::block_on(init) {
            Ok(gpu) => {
                // Render from about_to_wait: on Wayland, RedrawRequested follows the compositor's
                // frame callbacks and would cap the loop at the display refresh rate.
                event_loop.set_control_flow(winit::event_loop::ControlFlow::Poll);
                self.gpu = Some(gpu);
            }
            Err(e) => self.end(event_loop, Err(e)),
        }
        // In the browser, device creation is async. Frames run from about_to_wait as natively:
        // requestAnimationFrame (RedrawRequested) would cap them at the display refresh rate.
        // MAX_IN_FLIGHT keeps the CPU from running ahead of the GPU.
        #[cfg(target_arch = "wasm32")]
        {
            let pending = self.pending_gpu.clone();
            wasm_bindgen_futures::spawn_local(async move {
                *pending.borrow_mut() = Some(init.await);
            });
            drop(window);
            event_loop.set_control_flow(winit::event_loop::ControlFlow::Poll);
        }
    }

    fn window_event(&mut self, event_loop: &ActiveEventLoop, _id: WindowId, event: WindowEvent) {
        match event {
            WindowEvent::CloseRequested => {
                self.end(
                    event_loop,
                    Err(anyhow::anyhow!("window closed before the benchmark finished")),
                );
            }
            WindowEvent::Resized(size) => {
                if let Some(gpu) = &mut self.gpu
                    && size.width > 0
                    && size.height > 0
                {
                    gpu.config.width = size.width;
                    gpu.config.height = size.height;
                    gpu.surface.configure(&gpu.device, &gpu.config);
                    gpu.renderer.resize(&gpu.device, (size.width, size.height));
                }
            }
            _ => {}
        }
    }

    fn about_to_wait(&mut self, event_loop: &ActiveEventLoop) {
        #[cfg(target_arch = "wasm32")]
        if self.gpu.is_none() {
            let ready = self.pending_gpu.borrow_mut().take();
            match ready {
                Some(Ok(gpu)) => self.gpu = Some(gpu),
                Some(Err(e)) => return self.end(event_loop, Err(e)),
                None => return,
            }
        }
        self.step(event_loop);
    }
}

/// Copies the presented surface texture into a mappable buffer for a PNG.
struct Capture {
    buffer: wgpu::Buffer,
    ready: Arc<AtomicBool>,
    width: u32,
    height: u32,
    row_pitch: u32,
    view: usize,
    path: PathBuf,
}

impl Capture {
    fn record(
        device: &wgpu::Device,
        encoder: &mut wgpu::CommandEncoder,
        texture: &wgpu::Texture,
        view: usize,
        path: PathBuf,
    ) -> Self {
        let (width, height) = (texture.width(), texture.height());
        let row_pitch = (width * 4).next_multiple_of(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT);
        let buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("screenshot"),
            size: row_pitch as u64 * height as u64,
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        encoder.copy_texture_to_buffer(
            texture.as_image_copy(),
            wgpu::TexelCopyBufferInfo {
                buffer: &buffer,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(row_pitch),
                    rows_per_image: None,
                },
            },
            texture.size(),
        );
        Self {
            buffer,
            ready: Arc::new(AtomicBool::new(false)),
            width,
            height,
            row_pitch,
            view,
            path,
        }
    }

    /// Starts mapping the copy. Call after submit; `ready` flips when it completes.
    fn map(&self) {
        let ready = self.ready.clone();
        self.buffer.map_async(wgpu::MapMode::Read, .., move |r| {
            if r.is_ok() {
                ready.store(true, Ordering::Release);
            }
        });
    }

    /// Encodes the mapped copy as an RGBA PNG.
    fn png(self, format: wgpu::TextureFormat) -> Result<Vec<u8>> {
        let bgra = matches!(
            format,
            wgpu::TextureFormat::Bgra8Unorm | wgpu::TextureFormat::Bgra8UnormSrgb
        );
        let mut rgba = Vec::with_capacity((self.width * self.height * 4) as usize);
        {
            let data = self.buffer.get_mapped_range(..)?;
            for row in data.chunks(self.row_pitch as usize).take(self.height as usize) {
                for px in row[..(self.width * 4) as usize].chunks(4) {
                    let (r, b) = if bgra { (px[2], px[0]) } else { (px[0], px[2]) };
                    rgba.extend_from_slice(&[r, px[1], b, 255]);
                }
            }
        }
        let mut out = Vec::new();
        {
            let mut enc = png::Encoder::new(&mut out, self.width, self.height);
            enc.set_color(png::ColorType::Rgba);
            enc.set_depth(png::BitDepth::Eight);
            enc.write_header()?.write_image_data(&rgba)?;
        }
        Ok(out)
    }
}

/// Report header shared by both targets; the views come from the runner at the end.
fn report_meta(args: &Args, meta: &SceneMeta, scene: &GpuScene) -> Report {
    let settings: BTreeMap<String, String> = [
        ("lod_px", args.lod_px.to_string()),
        ("min_px", args.min_px.to_string()),
        ("native_limits", args.native_limits.to_string()),
        ("draw", format!("{:?}", args.draw).to_lowercase()),
        ("vsync", args.common.vsync.to_string()),
        ("seed", args.common.seed.to_string()),
        ("variety", args.common.variety.to_string()),
        ("clusters", scene.clusters.len().to_string()),
        ("lods", scene.lods.len().to_string()),
        ("prepare_ms", format!("{:.0}", meta.prepare_ms)),
    ]
    .into_iter()
    .map(|(k, v)| (k.to_string(), v))
    .collect();
    Report {
        bench: args.bench(),
        parts: meta.parts,
        unique_meshes: meta.unique_meshes,
        instanced_triangles: meta.instanced_triangles,
        settings,
        ..Default::default()
    }
}

#[cfg(not(target_arch = "wasm32"))]
fn main() -> Result<()> {
    use dt_scenegen::factory;

    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("info,wgpu_core=warn,wgpu_hal=warn"))
        .init();
    let args = Args::parse();
    let t = Instant::now();
    let scene = factory(&args.common.factory());
    let gen_ms = t.elapsed().as_secs_f64() * 1e3;
    let t = Instant::now();
    let gpu_scene = prep::build(&scene, &prep::PrepOptions::default());
    let prep_ms = t.elapsed().as_secs_f64() * 1e3;
    log::info!(
        "scene: {} parts, {} meshes, {} clusters, {} instanced triangles (generate {gen_ms:.0} ms, prepare {prep_ms:.0} ms)",
        scene.instances.len(),
        scene.meshes.len(),
        gpu_scene.clusters.len(),
        scene.instanced_triangles()
    );
    let meta = SceneMeta {
        parts: scene.instances.len(),
        unique_meshes: scene.meshes.len(),
        instanced_triangles: scene.instanced_triangles(),
        views: scene.views.clone(),
        prepare_ms: prep_ms,
    };
    drop(scene);
    if let Some(dir) = &args.export_scene {
        let path = dir.join(prep::scene_file_name(&args.common));
        store(&path, gpu_scene.to_bytes(&meta))?;
        println!("scene: {}", path.display());
        return Ok(());
    }
    let report = report_meta(&args, &meta, &gpu_scene);
    let mut app = App::new(args, gpu_scene, report, meta.views);
    EventLoop::new()?.run_app(&mut app)?;
    match app.error {
        Some(e) => Err(e),
        None => Ok(()),
    }
}

#[cfg(target_arch = "wasm32")]
fn main() {
    use winit::platform::web::EventLoopExtWebSys;

    g1_common::web::install_panic_hook();
    g1_common::web::init_logger(&["bench_cluster"]);
    let args = match Args::try_parse_from(g1_common::web::url_args("bench-cluster")) {
        Ok(a) => a,
        Err(e) => return g1_common::web::done(&e.to_string()),
    };
    wasm_bindgen_futures::spawn_local(async move {
        let run = async {
            // Scene files live next to the bench directories under the server root.
            let url = format!("../scenes/{}", prep::scene_file_name(&args.common));
            let bytes = g1_common::web::fetch_bytes(&url).await.map_err(anyhow::Error::msg)?;
            let (meta, scene) = GpuScene::from_bytes(&bytes).with_context(|| format!("parsing {url}"))?;
            log::info!(
                "scene: {} parts, {} meshes, {} clusters ({} MB file)",
                meta.parts,
                meta.unique_meshes,
                scene.clusters.len(),
                bytes.len() >> 20
            );
            let report = report_meta(&args, &meta, &scene);
            let app = App::new(args, scene, report, meta.views);
            EventLoop::new()?.spawn_app(app);
            anyhow::Ok(())
        };
        if let Err(e) = run.await {
            g1_common::web::done(&format!("{e:#}"));
        }
    });
}
