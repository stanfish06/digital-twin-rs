//! G1 prototype benchmark: renders the generated factory with the GPU-driven renderer
//! (`--draw clusters`, or the looped-indirect comparator with `--draw looped`), walks the
//! benchmark views and writes a JSON report.

mod prep;
mod render;
mod timer;

use anyhow::{Context, Result};
use clap::Parser;
use dt_scenegen::factory;
use g1_common::{BenchArgs, Report, ViewRunner};
use render::{DrawMode, Renderer, Settings};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Instant;
use winit::application::ApplicationHandler;
use winit::dpi::PhysicalSize;
use winit::event::WindowEvent;
use winit::event_loop::{ActiveEventLoop, EventLoop};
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
}

impl Args {
    /// Report name: "cluster", or "looped" with `--draw looped`.
    fn bench(&self) -> &'static str {
        match self.draw {
            DrawMode::Clusters => "cluster",
            DrawMode::Looped => "looped",
        }
    }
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

struct App {
    args: Args,
    scene: Option<prep::GpuScene>,
    meta: Report,
    runner: Option<ViewRunner>,
    gpu: Option<Gpu>,
    error: Option<anyhow::Error>,
}

impl App {
    fn init_gpu(&mut self, event_loop: &ActiveEventLoop) -> Result<Gpu> {
        let a = &self.args.common;
        let window = Arc::new(
            event_loop.create_window(
                Window::default_attributes()
                    .with_title(format!("G1 {} prototype", self.args.bench()))
                    .with_inner_size(PhysicalSize::new(a.width, a.height))
                    .with_resizable(false),
            )?,
        );
        let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_with_display_handle(Box::new(
            event_loop.owned_display_handle(),
        )));
        let surface = instance.create_surface(window.clone())?;
        let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
            power_preference: wgpu::PowerPreference::HighPerformance,
            compatible_surface: Some(&surface),
            force_fallback_adapter: false,
            apply_limit_buckets: false,
        }))
        .context("no GPU adapter")?;
        let info = adapter.get_info();
        log::info!("adapter: {} ({:?}, {})", info.name, info.backend, info.driver_info);
        let needed = self.args.draw.features();
        if !adapter.features().contains(needed) {
            anyhow::bail!("adapter lacks {:?}, required by --draw {:?}", needed, self.args.draw);
        }
        let features = (adapter.features() & wgpu::Features::TIMESTAMP_QUERY) | needed;
        let limits = if self.args.native_limits {
            adapter.limits()
        } else {
            wgpu::Limits::default()
        };
        let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
            label: None,
            required_features: features,
            required_limits: limits,
            experimental_features: wgpu::ExperimentalFeatures::disabled(),
            memory_hints: wgpu::MemoryHints::Performance,
            trace: wgpu::Trace::Off,
        }))?;
        let size = window.inner_size();
        let caps = surface.get_capabilities(&adapter);
        // 8-bit unorm with an sRGB view: screenshots assume 4 bytes per pixel.
        let format = caps
            .formats
            .iter()
            .copied()
            .find(|f| matches!(f, wgpu::TextureFormat::Bgra8Unorm | wgpu::TextureFormat::Rgba8Unorm))
            .context("surface has no 8-bit unorm format")?;
        log::info!(
            "surface formats {:?}, using {format:?}; present modes {:?}",
            caps.formats,
            caps.present_modes
        );
        let view_format = format.add_srgb_suffix();
        let can_capture = caps.usages.contains(wgpu::TextureUsages::COPY_SRC);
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
            width: size.width.max(1),
            height: size.height.max(1),
            desired_maximum_frame_latency: 2,
            present_mode: if a.vsync {
                wgpu::PresentMode::AutoVsync
            } else {
                wgpu::PresentMode::AutoNoVsync
            },
        };
        surface.configure(&device, &config);
        let scene = self.scene.take().context("scene already uploaded")?;
        let t = Instant::now();
        let settings = Settings {
            lod_tolerance_px: self.args.lod_px,
            min_size_px: self.args.min_px,
        };
        let renderer = Renderer::new(
            &device,
            &queue,
            &scene,
            self.args.draw,
            view_format,
            (config.width, config.height),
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

    /// Renders one frame. Returns false when all views are done.
    fn frame(&mut self) -> Result<bool> {
        let gpu = self.gpu.as_mut().context("gpu not initialized")?;
        let runner = self.runner.as_mut().context("runner not initialized")?;
        let Some(plan) = runner.begin_frame() else {
            return Ok(false);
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
        let read_counters = plan.last_warmup;
        if read_counters {
            gpu.renderer.copy_counters(&mut encoder);
        }
        let capture =
            (plan.capture && gpu.can_capture).then(|| Capture::record(&gpu.device, &mut encoder, &frame.texture));
        gpu.queue.submit([encoder.finish()]);
        if let Some(t) = &mut gpu.renderer.timer {
            t.after_submit();
        }
        gpu.queue.present(frame);

        if let Some(t) = &mut gpu.renderer.timer {
            for f in t.harvest(&gpu.device) {
                for (pass, ms) in f {
                    runner.record_gpu(pass, ms);
                }
            }
        }
        if read_counters {
            let c = gpu.renderer.read_counters(&gpu.device);
            let set = |runner: &mut ViewRunner, k: &str, v: f64| runner.set_counter(plan.view, k, v);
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
        if let Some(cap) = capture {
            let dir = self.args.common.report_path(self.args.bench()).with_extension("");
            let path = dir.join(format!("{}.png", runner.view_name(plan.view)));
            cap.save(&gpu.device, gpu.config.format, &path)?;
            runner.set_screenshot(plan.view, path.display().to_string());
        }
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
        report.views = self.runner.take().context("runner missing")?.into_results();
        let path = self.args.common.report_path(self.args.bench());
        report.write(&path)?;
        Ok(path)
    }
}

impl ApplicationHandler for App {
    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        if self.gpu.is_some() {
            return;
        }
        match self.init_gpu(event_loop) {
            Ok(gpu) => {
                // Render from about_to_wait: on Wayland, RedrawRequested follows the compositor's
                // frame callbacks and would cap the loop at the display refresh rate.
                event_loop.set_control_flow(winit::event_loop::ControlFlow::Poll);
                self.gpu = Some(gpu);
            }
            Err(e) => {
                self.error = Some(e);
                event_loop.exit();
            }
        }
    }

    fn window_event(&mut self, event_loop: &ActiveEventLoop, _id: WindowId, event: WindowEvent) {
        match event {
            WindowEvent::CloseRequested => {
                self.error = Some(anyhow::anyhow!("window closed before the benchmark finished"));
                event_loop.exit();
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
        if self.gpu.is_none() || event_loop.exiting() {
            return;
        }
        match self.frame() {
            Ok(true) => {}
            Ok(false) => {
                match self.finish() {
                    Ok(path) => println!("report: {}", path.display()),
                    Err(e) => self.error = Some(e),
                }
                event_loop.exit();
            }
            Err(e) => {
                self.error = Some(e);
                event_loop.exit();
            }
        }
    }
}

/// Copies the presented surface texture into a mappable buffer for a PNG.
struct Capture {
    buffer: wgpu::Buffer,
    width: u32,
    height: u32,
    row_pitch: u32,
}

impl Capture {
    fn record(device: &wgpu::Device, encoder: &mut wgpu::CommandEncoder, texture: &wgpu::Texture) -> Self {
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
            width,
            height,
            row_pitch,
        }
    }

    fn save(self, device: &wgpu::Device, format: wgpu::TextureFormat, path: &Path) -> Result<()> {
        self.buffer.map_async(wgpu::MapMode::Read, .., |_| {});
        device.poll(wgpu::PollType::wait_indefinitely())?;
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
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let file = std::io::BufWriter::new(std::fs::File::create(path)?);
        let mut enc = png::Encoder::new(file, self.width, self.height);
        enc.set_color(png::ColorType::Rgba);
        enc.set_depth(png::BitDepth::Eight);
        enc.write_header()?.write_image_data(&rgba)?;
        Ok(())
    }
}

fn main() -> Result<()> {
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
    let settings: BTreeMap<String, String> = [
        ("lod_px", args.lod_px.to_string()),
        ("min_px", args.min_px.to_string()),
        ("native_limits", args.native_limits.to_string()),
        ("draw", format!("{:?}", args.draw).to_lowercase()),
        ("vsync", args.common.vsync.to_string()),
        ("seed", args.common.seed.to_string()),
        ("variety", args.common.variety.to_string()),
        ("clusters", gpu_scene.clusters.len().to_string()),
        ("lods", gpu_scene.lods.len().to_string()),
        ("prepare_ms", format!("{prep_ms:.0}")),
    ]
    .into_iter()
    .map(|(k, v)| (k.to_string(), v))
    .collect();
    let meta = Report {
        bench: args.bench().into(),
        parts: scene.instances.len(),
        unique_meshes: scene.meshes.len(),
        instanced_triangles: scene.instanced_triangles(),
        settings,
        ..Default::default()
    };
    let runner = ViewRunner::new(args.common.select_views(&scene.views), &args.common);
    drop(scene);
    let mut app = App {
        args,
        scene: Some(gpu_scene),
        meta,
        runner: Some(runner),
        gpu: None,
        error: None,
    };
    EventLoop::new()?.run_app(&mut app)?;
    match app.error {
        Some(e) => Err(e),
        None => Ok(()),
    }
}
