//! G1 baseline benchmark: renders the generated factory with stock Bevy (PBR materials,
//! GPU preprocessing and indirect draws), walks the same views as bench-cluster and writes the
//! same JSON report.

use bevy::asset::RenderAssetUsages;
use bevy::camera::visibility::ViewVisibility;
use bevy::core_pipeline::prepass::DepthPrepass;
use bevy::diagnostic::DiagnosticsStore;
use bevy::light::GlobalAmbientLight;
use bevy::mesh::{Indices, PrimitiveTopology};
use bevy::prelude::*;
use bevy::render::diagnostic::RenderDiagnosticsPlugin;
use bevy::render::occlusion_culling::OcclusionCulling;
use bevy::render::renderer::RenderAdapterInfo;
use bevy::render::view::screenshot::{Screenshot, save_to_disk};
use bevy::render::view::{DebandDither, Msaa, Tonemapping};
use bevy::window::{PresentMode, WindowResolution};
use bevy::winit::WinitSettings;
use clap::Parser;
use dt_scenegen::{Scene, factory, palette_linear};
use g1_common::{BenchArgs, Report, ViewRunner};
use std::collections::{BTreeMap, HashMap};
use std::f32::consts::FRAC_PI_2;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Instant;

/// Report name: "bevy", or "bevy-occl" with `--occlusion`.
fn bench_name(args: &Args) -> &'static str {
    if args.occlusion { "bevy-occl" } else { "bevy" }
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
    /// Screenshots requested but not yet written.
    pending_shots: Arc<AtomicUsize>,
    /// Last harvested measurement time per diagnostic path, to record each GPU sample once.
    seen: HashMap<String, Instant>,
}

/// Scene data handed from `main` to the startup system.
#[derive(Resource)]
struct SceneInput(Option<Scene>);

fn main() -> AppExit {
    let args = Args::parse();
    let t = Instant::now();
    let scene = factory(&args.common.factory());
    let gen_ms = t.elapsed().as_secs_f64() * 1e3;
    eprintln!(
        "scene: {} parts, {} meshes, {} instanced triangles (generate {gen_ms:.0} ms)",
        scene.instances.len(),
        scene.meshes.len(),
        scene.instanced_triangles()
    );
    let a = &args.common;
    let mut app = App::new();
    app.add_plugins((
        DefaultPlugins.set(WindowPlugin {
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
        }),
        RenderDiagnosticsPlugin,
    ))
    .insert_resource(WinitSettings::continuous())
    .insert_resource(SceneInput(Some(scene)))
    .insert_resource(PendingArgs(args))
    .add_systems(Startup, setup)
    .add_systems(Update, (record_gpu, drive).chain());
    app.run()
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
        bench: bench_name(&args).into(),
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
        pending_shots: Arc::new(AtomicUsize::new(0)),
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

fn drive(
    mut commands: Commands,
    bench: Option<ResMut<Bench>>,
    mut cameras: Query<(&mut Transform, &mut Projection)>,
    visible: Query<&ViewVisibility, With<Mesh3d>>,
    adapter: Option<Res<RenderAdapterInfo>>,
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
        if bench.pending_shots.load(Ordering::Acquire) == 0 {
            exit.write(AppExit::Success);
        }
        return;
    }
    let Some(plan) = bench.runner.begin_frame() else {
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
        let runner = std::mem::replace(&mut bench.runner, ViewRunner::new(Vec::new(), &bench.args.common));
        report.views = runner.into_results();
        let path = bench.args.common.report_path(bench_name(&bench.args));
        match report.write(&path) {
            Ok(()) => println!("report: {}", path.display()),
            Err(e) => {
                error!("writing {}: {e}", path.display());
                exit.write(AppExit::error());
            }
        }
        bench.finished = true;
        return;
    };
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
            .report_path(bench_name(&bench.args))
            .with_extension("");
        let path = dir.join(format!("{}.png", bench.runner.view_name(plan.view)));
        if let Err(e) = std::fs::create_dir_all(&dir) {
            error!("creating {}: {e}", dir.display());
        }
        bench.runner.set_screenshot(plan.view, path.display().to_string());
        let pending = bench.pending_shots.clone();
        pending.fetch_add(1, Ordering::AcqRel);
        commands
            .spawn(Screenshot::primary_window())
            .observe(save_to_disk(path))
            .observe(move |_: On<bevy::render::view::screenshot::ScreenshotCaptured>| {
                pending.fetch_sub(1, Ordering::AcqRel);
            });
    }
}
