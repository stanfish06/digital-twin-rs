//! G1 baseline benchmark: renders the generated factory with stock Bevy (PBR materials,
//! GPU preprocessing and indirect draws), walks the same views as bench-cluster and writes the
//! same JSON report.
//!
//! The browser build (wasm32, WebGPU) takes its arguments from the page URL, runs frames from
//! `ControlFlow::Poll` instead of requestAnimationFrame, and sends the report and screenshots to
//! `g1-serve`.

use bevy::asset::RenderAssetUsages;
use bevy::camera::visibility::ViewVisibility;
use bevy::core_pipeline::prepass::DepthPrepass;
use bevy::diagnostic::DiagnosticsStore;
use bevy::light::GlobalAmbientLight;
use bevy::mesh::{Indices, PrimitiveTopology};
use bevy::prelude::*;
use bevy::render::diagnostic::RenderDiagnosticsPlugin;
use bevy::render::occlusion_culling::OcclusionCulling;
use bevy::render::renderer::{RenderAdapterInfo, RenderQueue};
use bevy::render::view::screenshot::{Screenshot, ScreenshotCaptured};
use bevy::render::view::{DebandDither, Msaa, Tonemapping};
use bevy::window::{PresentMode, WindowResolution};
use bevy::winit::{UpdateMode, WinitSettings};
use clap::Parser;
use dt_scenegen::{Scene, factory, palette_linear};
use g1_common::{BenchArgs, Report, ViewRunner};
use std::collections::{BTreeMap, HashMap};
use std::f32::consts::FRAC_PI_2;
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use web_time::Instant;

/// Report name: "bevy", or "bevy-occl" with `--occlusion`; "-web" appended in the browser.
fn bench_name(args: &Args) -> String {
    let base = if args.occlusion { "bevy-occl" } else { "bevy" };
    if cfg!(target_arch = "wasm32") {
        format!("{base}-web")
    } else {
        base.to_string()
    }
}

/// Progress line: stderr natively, g1-serve's log in the browser.
fn note(msg: &str) {
    #[cfg(not(target_arch = "wasm32"))]
    eprintln!("{msg}");
    #[cfg(target_arch = "wasm32")]
    g1_common::web::send("/log", msg.as_bytes().to_vec());
}

/// Writes a result file natively; in the browser, sends it to g1-serve.
fn store(path: &std::path::Path, bytes: Vec<u8>) -> std::io::Result<()> {
    #[cfg(not(target_arch = "wasm32"))]
    {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        std::fs::write(path, bytes)
    }
    #[cfg(target_arch = "wasm32")]
    {
        g1_common::web::store(path, bytes);
        Ok(())
    }
}

/// Measured frames of one view timed by GPU completion, as in bench-cluster: from when the GPU
/// finishes the work submitted before the first measured frame until it finishes the work
/// submitted when measurement ends, divided by the frame count. Both ends come from the GPU, so
/// a backlog left by the previous view does not count. Natively, pipelined rendering can shift
/// both ends by one frame.
struct Synced {
    view: usize,
    frames: u32,
    start: Arc<Mutex<Option<Instant>>>,
    done: Arc<Mutex<Option<Instant>>>,
}

/// Records when the GPU has finished all work submitted so far into `at`.
fn on_gpu_done(queue: &RenderQueue, at: Arc<Mutex<Option<Instant>>>, pending: Arc<AtomicUsize>) {
    pending.fetch_add(1, Ordering::AcqRel);
    queue.on_submitted_work_done(move || {
        *at.lock().expect("synced lock") = Some(Instant::now());
        pending.fetch_sub(1, Ordering::AcqRel);
    });
}

#[derive(Parser, Clone)]
#[command(about = "G1 Bevy baseline benchmark")]
struct Args {
    #[command(flatten)]
    common: BenchArgs,
    /// Enable Bevy's two-phase GPU occlusion culling (adds a depth prepass).
    #[arg(long)]
    occlusion: bool,
    /// Frames rendered before the first view starts, so pipelines finish compiling.
    #[arg(long, default_value_t = 60)]
    settle: u32,
}

/// Bevy is Y-up; the scene is Z-up. Rotating -90 degrees about X maps +Z to +Y.
fn to_y_up() -> Quat {
    Quat::from_rotation_x(-FRAC_PI_2)
}

#[derive(Resource)]
struct Bench {
    args: Args,
    runner: ViewRunner,
    report: Report,
    camera: Entity,
    settle_left: u32,
    finished: bool,
    /// Screenshots and GPU-completion callbacks not yet finished.
    pending: Arc<AtomicUsize>,
    synced: Vec<Synced>,
    /// View measured in the previous frame.
    measured_view: Option<usize>,
    /// Last harvested measurement time per diagnostic path, to record each GPU sample once.
    seen: HashMap<String, Instant>,
}

/// Scene data handed from `main` to the startup system.
#[derive(Resource)]
struct SceneInput(Option<Scene>);

fn build_app(args: Args) -> App {
    let t = Instant::now();
    let scene = factory(&args.common.factory());
    let gen_ms = t.elapsed().as_secs_f64() * 1e3;
    note(&format!(
        "scene: {} parts, {} meshes, {} instanced triangles (generate {gen_ms:.0} ms)",
        scene.instances.len(),
        scene.meshes.len(),
        scene.instanced_triangles()
    ));
    let a = &args.common;
    let mut app = App::new();
    let plugins = DefaultPlugins.set(WindowPlugin {
        primary_window: Some(Window {
            title: "G1 Bevy baseline".into(),
            present_mode: if a.vsync {
                PresentMode::AutoVsync
            } else {
                PresentMode::AutoNoVsync
            },
            resolution: WindowResolution::new(a.width, a.height).with_scale_factor_override(1.0),
            resizable: false,
            ..default()
        }),
        ..default()
    });
    // g1_common::web installs a panic hook that ends the run on g1-serve.
    #[cfg(target_arch = "wasm32")]
    let plugins = plugins.disable::<bevy::app::PanicHandlerPlugin>();
    // In the browser, Continuous updates follow requestAnimationFrame (capped at the display
    // rate); Reactive with no wait runs them from ControlFlow::Poll.
    let winit = if cfg!(target_arch = "wasm32") {
        WinitSettings {
            focused_mode: UpdateMode::reactive(Duration::ZERO),
            unfocused_mode: UpdateMode::reactive(Duration::ZERO),
        }
    } else {
        WinitSettings::continuous()
    };
    app.add_plugins((plugins, RenderDiagnosticsPlugin))
        .insert_resource(winit)
        .insert_resource(SceneInput(Some(scene)))
        .insert_resource(PendingArgs(args))
        .add_systems(Startup, setup)
        .add_systems(Update, (record_gpu, drive).chain());
    app
}

#[cfg(not(target_arch = "wasm32"))]
fn main() -> AppExit {
    build_app(Args::parse()).run()
}

#[cfg(target_arch = "wasm32")]
fn main() {
    g1_common::web::install_panic_hook();
    match Args::try_parse_from(g1_common::web::url_args("bench-bevy")) {
        Ok(args) => {
            build_app(args).run();
        }
        Err(e) => g1_common::web::done(&e.to_string()),
    }
}

/// CLI arguments handed from `main` to the startup system.
#[derive(Resource)]
struct PendingArgs(Args);

fn setup(
    mut commands: Commands,
    mut input: ResMut<SceneInput>,
    args: Res<PendingArgs>,
    mut meshes: ResMut<Assets<Mesh>>,
    mut materials: ResMut<Assets<StandardMaterial>>,
) {
    let args = args.0.clone();
    let scene = input.0.take().expect("scene consumed once");
    let t = Instant::now();
    let mesh_handles: Vec<Handle<Mesh>> = scene
        .meshes
        .iter()
        .map(|m| {
            let mut mesh = Mesh::new(PrimitiveTopology::TriangleList, RenderAssetUsages::RENDER_WORLD);
            mesh.insert_attribute(Mesh::ATTRIBUTE_POSITION, m.positions.clone());
            mesh.insert_attribute(Mesh::ATTRIBUTE_NORMAL, m.normals.clone());
            mesh.insert_indices(Indices::U32(m.indices.clone()));
            meshes.add(mesh)
        })
        .collect();
    // One material per palette entry, shared by all instances of that color.
    let material_handles: Vec<Handle<StandardMaterial>> = (0..16u8)
        .map(|i| {
            let c = palette_linear(i);
            materials.add(StandardMaterial {
                base_color: Color::LinearRgba(LinearRgba::rgb(c[0], c[1], c[2])),
                perceptual_roughness: 0.8,
                metallic: 0.0,
                ..default()
            })
        })
        .collect();
    let r = to_y_up();
    let batch: Vec<_> = scene
        .instances
        .iter()
        .map(|i| {
            let (_, rot, pos) = i.transform.to_scale_rotation_translation();
            (
                Mesh3d(mesh_handles[i.mesh as usize].clone()),
                MeshMaterial3d(material_handles[i.color as usize & 15].clone()),
                Transform::from_translation(r * pos).with_rotation(r * rot),
            )
        })
        .collect();
    commands.spawn_batch(batch);
    let spawn_ms = t.elapsed().as_secs_f64() * 1e3;

    // Same key direction as bench-cluster, no shadows.
    let light_dir = r * Vec3::new(0.35, -0.5, 0.8).normalize();
    commands.spawn((
        DirectionalLight {
            illuminance: 8_000.0,
            shadow_maps_enabled: false,
            ..default()
        },
        Transform::from_translation(light_dir).looking_at(Vec3::ZERO, Vec3::Y),
    ));
    commands.insert_resource(GlobalAmbientLight {
        brightness: 400.0,
        ..default()
    });
    commands.insert_resource(ClearColor(Color::srgb(0.55, 0.62, 0.70)));

    let mut camera = commands.spawn((
        Camera3d::default(),
        Projection::Perspective(PerspectiveProjection {
            near: 0.05,
            far: 5_000.0,
            ..default()
        }),
        Msaa::Off,
        Tonemapping::None,
        DebandDither::Disabled,
        Transform::default(),
    ));
    if args.occlusion {
        camera.insert((DepthPrepass, OcclusionCulling));
    }
    let camera = camera.id();

    let settings: BTreeMap<String, String> = [
        ("occlusion", args.occlusion.to_string()),
        ("msaa", "off".to_string()),
        ("tonemapping", "none".to_string()),
        ("shadows", "off".to_string()),
        ("vsync", args.common.vsync.to_string()),
        ("seed", args.common.seed.to_string()),
        ("variety", args.common.variety.to_string()),
        ("spawn_ms", format!("{spawn_ms:.0}")),
    ]
    .into_iter()
    .map(|(k, v)| (k.to_string(), v))
    .collect();
    let report = Report {
        bench: bench_name(&args),
        parts: scene.instances.len(),
        unique_meshes: scene.meshes.len(),
        instanced_triangles: scene.instanced_triangles(),
        settings,
        ..Default::default()
    };
    let runner = ViewRunner::new(args.common.select_views(&scene.views), &args.common);
    commands.insert_resource(Bench {
        settle_left: args.settle,
        args,
        runner,
        report,
        camera,
        finished: false,
        pending: Arc::new(AtomicUsize::new(0)),
        synced: Vec::new(),
        measured_view: None,
        seen: HashMap::new(),
    });
}

/// Records GPU pass times from RenderDiagnosticsPlugin. Paths look like
/// `render/<span>[/<child>]/elapsed_gpu`; "total" sums the top-level spans of one readback.
fn record_gpu(store: Res<DiagnosticsStore>, bench: Option<ResMut<Bench>>) {
    let Some(mut bench) = bench else { return };
    let bench = &mut *bench;
    let mut total = 0.0;
    let mut any = false;
    for d in store.iter() {
        let path = d.path().as_str();
        let Some(name) = path
            .strip_prefix("render/")
            .and_then(|p| p.strip_suffix("/elapsed_gpu"))
        else {
            continue;
        };
        let Some(m) = d.measurement() else { continue };
        if bench.seen.get(path) == Some(&m.time) {
            continue;
        }
        bench.seen.insert(path.to_string(), m.time);
        bench.runner.record_gpu(name, m.value);
        if !name.contains('/') {
            total += m.value;
            any = true;
        }
    }
    if any {
        bench.runner.record_gpu("total", total);
    }
}

// Bevy systems take their resources as parameters.
#[allow(clippy::too_many_arguments)]
fn drive(
    mut commands: Commands,
    bench: Option<ResMut<Bench>>,
    mut cameras: Query<(&mut Transform, &mut Projection)>,
    visible: Query<&ViewVisibility, With<Mesh3d>>,
    adapter: Option<Res<RenderAdapterInfo>>,
    queue: Option<Res<RenderQueue>>,
    windows: Query<&Window>,
    mut exit: MessageWriter<AppExit>,
) {
    let Some(mut bench) = bench else { return };
    let bench = &mut *bench;
    if bench.settle_left > 0 {
        bench.settle_left -= 1;
        return;
    }
    if bench.finished {
        // Wait for screenshot readbacks before exiting.
        if bench.pending.load(Ordering::Acquire) == 0 {
            exit.write(AppExit::Success);
        }
        return;
    }
    let plan = bench.runner.begin_frame();
    let measured = plan.is_some() && bench.runner.measuring();
    // Measurement of the previous view just ended: time the GPU work submitted so far.
    if !measured
        && bench.measured_view.take().is_some()
        && let (Some(q), Some(s)) = (&queue, bench.synced.last())
    {
        on_gpu_done(q, s.done.clone(), bench.pending.clone());
    }
    let Some(plan) = plan else {
        if bench.pending.load(Ordering::Acquire) > 0 {
            // Wait for the GPU-completion callbacks, so the report has synced_frame_ms.
            return;
        }
        let mut report = std::mem::take(&mut bench.report);
        if let Some(info) = adapter {
            report.adapter = info.name.clone();
            report.backend = format!("{:?}", info.backend);
            report.driver = format!("{} {}", info.driver, info.driver_info);
        }
        if let Ok(w) = windows.single() {
            report.width = w.physical_width();
            report.height = w.physical_height();
        }
        let mut runner = std::mem::replace(&mut bench.runner, ViewRunner::new(Vec::new(), &bench.args.common));
        for s in &bench.synced {
            let start = *s.start.lock().expect("synced lock");
            let done = *s.done.lock().expect("synced lock");
            if let (Some(start), Some(done)) = (start, done) {
                let ms = (done - start).as_secs_f64() * 1e3 / s.frames.max(1) as f64;
                runner.set_counter(s.view, "synced_frame_ms", ms);
            }
        }
        report.views = runner.into_results();
        let path = bench.args.common.report_path(&bench_name(&bench.args));
        match store(&path, report.to_json().into_bytes()) {
            Ok(()) => {
                println!("report: {}", path.display());
                #[cfg(target_arch = "wasm32")]
                g1_common::web::done("ok");
            }
            Err(e) => {
                error!("writing {}: {e}", path.display());
                exit.write(AppExit::error());
            }
        }
        bench.finished = true;
        return;
    };
    if plan.measure_start
        && let Some(q) = &queue
    {
        let s = Synced {
            view: plan.view,
            frames: 0,
            start: Default::default(),
            done: Default::default(),
        };
        on_gpu_done(q, s.start.clone(), bench.pending.clone());
        bench.synced.push(s);
    }
    if measured {
        if let Some(s) = bench.synced.last_mut() {
            s.frames += 1;
        }
        bench.measured_view = Some(plan.view);
    }
    let r = to_y_up();
    if let Ok((mut tf, mut proj)) = cameras.get_mut(bench.camera) {
        *tf = Transform::from_translation(r * plan.eye).looking_at(r * plan.target, Vec3::Y);
        if let Projection::Perspective(p) = &mut *proj {
            p.fov = plan.fov_y_deg.to_radians();
        }
    }
    if plan.last_warmup {
        // Visibility from the previous frame, which had the same warmup pose.
        let n = visible.iter().filter(|v| v.get()).count();
        bench.runner.set_counter(plan.view, "cpu_visible_instances", n as f64);
    }
    if plan.capture {
        let dir: PathBuf = bench
            .args
            .common
            .report_path(&bench_name(&bench.args))
            .with_extension("");
        let path = dir.join(format!("{}.png", bench.runner.view_name(plan.view)));
        bench.runner.set_screenshot(plan.view, path.display().to_string());
        let pending = bench.pending.clone();
        pending.fetch_add(1, Ordering::AcqRel);
        commands
            .spawn(Screenshot::primary_window())
            .observe(move |shot: On<ScreenshotCaptured>| {
                if let Err(e) = png_bytes(&shot.image).and_then(|b| store(&path, b).map_err(Into::into)) {
                    error!("screenshot {}: {e}", path.display());
                }
                pending.fetch_sub(1, Ordering::AcqRel);
            });
    }
}

/// Encodes a captured screenshot as an RGBA PNG. Same encoder natively and in the browser,
/// where Bevy's `save_to_disk` would trigger a download instead.
fn png_bytes(image: &Image) -> anyhow::Result<Vec<u8>> {
    use bevy::render::render_resource::TextureFormat;
    let data = image
        .data
        .as_ref()
        .ok_or_else(|| anyhow::anyhow!("screenshot has no data"))?;
    let (w, h) = (image.width(), image.height());
    let bgra = matches!(
        image.texture_descriptor.format,
        TextureFormat::Bgra8Unorm | TextureFormat::Bgra8UnormSrgb
    );
    anyhow::ensure!(
        data.len() == (w * h * 4) as usize,
        "unexpected screenshot size {}",
        data.len()
    );
    let rgba: Vec<u8> = data
        .chunks(4)
        .flat_map(|p| {
            if bgra {
                [p[2], p[1], p[0], 255]
            } else {
                [p[0], p[1], p[2], 255]
            }
        })
        .collect();
    let mut out = Vec::new();
    {
        let mut enc = png::Encoder::new(&mut out, w, h);
        enc.set_color(png::ColorType::Rgba);
        enc.set_depth(png::BitDepth::Eight);
        enc.write_header()?.write_image_data(&rgba)?;
    }
    Ok(out)
}
