//! Development viewer for dt-renderer on the generated factory scene.
//!
//! Interactive: left drag orbits, right drag pans, wheel zooms, 1-5 jump to the named views,
//! D cycles debug views (lit, albedo, normal, roughness, AO, shadow), L toggles shadows, [ and ]
//! change exposure. `--shots DIR` renders every named view offscreen to DIR/<view>.png and exits.
//!
//! `--connect ws://host:port/v1/stream` joins a `dt-runtime`: bindings and signals restyle
//! parts live, and hovering, clicking (selects the part) and moving the camera send
//! `dt.part.hover`, `dt.part.click` and `dt.camera.move` events. With `--shots`, `--pick X,Y`
//! clicks that pixel in the first view and also writes `<view>-picked.png`; `--press` then clicks a
//! button of an open panel.
//!
//! Natively the viewer generates and prepares the scene itself. The browser build (wasm32) loads
//! a scene file written by `--export-scene` and takes its arguments from the page URL.

use anyhow::{Context, Result};
use clap::Parser;
#[cfg(target_arch = "wasm32")]
use dt_renderer::Tier;
use dt_renderer::{Camera, EnvImage, Lighting, RenderScene, Renderer, Settings};
use dt_scenegen::View;
#[cfg(target_arch = "wasm32")]
use dt_viewer::parse_meta;
use dt_viewer::{
    AssetFolder, Assets, Backend, Button, Gpu, Meta, Orbit, ScanManager, Screen, Show, SimManager, Sky, Stage, Twin,
    overlays, show_panels,
};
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
    /// Add the handling cell to line 0, as dt-runtime's --cell does.
    #[arg(long)]
    cell: bool,
    /// Add a stock of this many crates to line 0, as dt-runtime's --stock does.
    #[arg(long, default_value_t = 0)]
    stock: u32,
    /// Window or screenshot size.
    #[arg(long, default_value_t = 1920)]
    width: u32,
    #[arg(long, default_value_t = 1080)]
    height: u32,
    /// Named view to start at.
    #[arg(long, default_value = "closeup")]
    view: String,
    /// Start at a camera of your own, in meters: EX,EY,EZ,TX,TY,TZ (eye, then target). --views
    /// names it "look".
    #[arg(long, allow_hyphen_values = true)]
    look: Option<String>,
    /// Render every named view (or only those in --views) to DIR/<view>.png and exit. Shots with
    /// panels also write DIR/<view>-ui.json, shots with scene overlays DIR/<view>-scene.json,
    /// shots with document motions DIR/<view>-motion.json, shots with maps DIR/<view>-map.json.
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
    /// Render the dark procedural cosmic sky behind the scene while keeping full PBR lighting.
    #[arg(long, default_value_t = false)]
    cosmic_background: bool,
    /// 0 lit, 1 albedo, 2 normal, 3 roughness, 4 AO, 5 sun shadow.
    #[arg(long, default_value_t = 0)]
    debug: u32,
    /// Folder of the files that a document's `scans` (LAS, LAZ, E57, PLY or .dtscan), `splats` (PLY,
    /// SPZ or GLB) and `map` nodes (GLB) name. The browser build loads .dtscan, splat and map files
    /// from ../scans/ instead.
    #[arg(long, default_value = "assets/scans")]
    scans: String,
    /// Adds a named view: NAME:ex,ey,ez,tx,ty,tz (eye and target in meters). More of these after a
    /// slash each make a path: --frames flies along it and the shot is taken at its end. Repeatable.
    #[arg(long)]
    camera: Vec<String>,
    /// With --shots and scans or splats: check a grid of N x N pixels per view against a CPU search
    /// over every scan point (DIR/<view>-probe.json) and a CPU rendering of every splat
    /// (DIR/<view>-splat-probe.json). With live layers, DIR/<view>-layers.json says which shape each
    /// pixel shows.
    #[arg(long, default_value_t = 0)]
    probe: u32,
    /// Runtime stream to join, e.g. ws://127.0.0.1:8320/v1/stream.
    #[arg(long)]
    connect: Option<String>,
    /// With --shots: click pixel X,Y in the first view (a panel button, a map, a part or a scan), then also write <view>-picked.png and
    /// <view>-moved.png (the camera turned 25 degrees) with their UI trees. A click on a map moves
    /// the camera of both to where it flies.
    #[arg(long)]
    pick: Option<String>,
    /// With --pick: after its click, click the button at node PATH of panel ID, given as ID:PATH
    /// (e.g. crate:2.1), render --frames frames and write <view>-pressed.png with its UI tree.
    #[arg(long, requires = "pick")]
    press: Option<String>,
    /// With --shots and --connect: how long to wait for the document and signals before rendering.
    #[arg(long, default_value_t = 3000)]
    wait_ms: u64,
    /// With --shots: render this many frames at up to 60 per second before each shot and write
    /// their timings to DIR/<view>-timing.json.
    #[arg(long, default_value_t = 0)]
    frames: u32,
    /// With --frames: take the shot as the last frame looked, without waiting for missing parts of
    /// scans.
    #[arg(long)]
    no_wait: bool,
    /// Most points of scans drawn in one frame; views that need more show coarser ones.
    #[arg(long, default_value_t = dt_renderer::Settings::default().scan_budget)]
    scan_budget: usize,
    /// With --frames: turn every map a little in each frame, so that each frame draws them again.
    #[arg(long)]
    turn_maps: bool,
    /// Device pixels per logical pixel of the panels in --shots.
    #[arg(long, default_value_t = 1.0)]
    scale: f32,
    /// Graphics API: webgpu, webgl, or auto (webgpu, else webgl). Natively webgl draws through the
    /// WebGL2 code path on the platform's own API, to compare the two without a browser.
    #[arg(long, value_enum, default_value_t)]
    backend: Backend,
    /// Write the prepared scene for the browser build into this directory and exit.
    #[arg(long)]
    export_scene: Option<String>,
    /// Show only this group of the factory and the floor around it, e.g. line/3 or line/3/machine/2.
    #[arg(long)]
    group: Option<String>,
}

/// A view from "ex,ey,ez,tx,ty,tz" (eye and target in meters).
fn parse_view(name: &str, pose: &str) -> Result<View> {
    let mut keys = Vec::new();
    for key in pose.split('/') {
        let n: Vec<f32> = key.split(',').map(|v| v.trim().parse()).collect::<Result<_, _>>()?;
        let [ex, ey, ez, tx, ty, tz] = n[..] else {
            anyhow::bail!("{key:?} needs six numbers");
        };
        anyhow::ensure!(
            n.iter().all(|v| v.is_finite()),
            "{key:?} has a number that is not finite"
        );
        keys.push(([ex, ey, ez], [tx, ty, tz]));
    }
    Ok(View {
        name: name.into(),
        keys,
        fov_y_deg: 60.0,
    })
}

impl Args {
    fn scene_file(&self) -> String {
        let cell = if self.cell { "-cell" } else { "" };
        let stock = match self.stock {
            0 => String::new(),
            n => format!("-stock{n}"),
        };
        let group = self.group.iter().map(|g| format!("-{}", g.replace('/', "-")));
        let group: String = group.collect();
        format!(
            "viewer-{}-s{}-v{}{cell}{stock}{group}.bin",
            self.parts, self.seed, self.variety
        )
    }

    fn asset_folder(&self) -> AssetFolder {
        #[cfg(not(target_arch = "wasm32"))]
        return AssetFolder::Dir(self.scans.clone().into());
        #[cfg(target_arch = "wasm32")]
        AssetFolder::Url("../scans".into())
    }

    /// `views` with the --camera ones added.
    fn add_views(&self, views: &mut Vec<View>) -> Result<()> {
        for c in &self.camera {
            let (name, pose) = c.split_once(':').context("--camera takes NAME:ex,ey,ez,tx,ty,tz")?;
            views.push(parse_view(name, pose).with_context(|| format!("--camera {c:?}"))?);
        }
        Ok(())
    }

    /// Adds the --look camera to the named views and starts there.
    fn add_look(&mut self, views: &mut Vec<View>) -> Result<()> {
        let Some(look) = &self.look else { return Ok(()) };
        views.push(parse_view("look", look).context("--look")?);
        self.view = "look".into();
        Ok(())
    }

    fn sky(&self) -> Sky {
        Sky {
            sun_elevation: self.sun_elevation,
            sun_azimuth: self.sun_azimuth,
            sun: self.sun,
            env_intensity: self.env_intensity,
            env_yaw: self.env_yaw,
            exposure: self.exposure,
            cosmic_background: self.cosmic_background,
        }
    }
}

#[cfg(not(target_arch = "wasm32"))]
fn meta_json(meta: &Meta, parts: usize) -> serde_json::Value {
    serde_json::json!({
        "parts": parts,
        "views": meta.views,
        "families": meta.families,
        "meshes": meta.meshes,
        "parents": meta.parents,
        "groups": meta.groups,
        "materials": meta.materials,
    })
}

#[cfg(not(target_arch = "wasm32"))]
fn build_scene(args: &Args) -> Result<(RenderScene, Meta)> {
    let t = web_time::Instant::now();
    let scene = dt_scenegen::factory(&dt_scenegen::FactoryParams {
        parts: args.parts,
        seed: args.seed,
        variety: args.variety,
        cell: args.cell,
        stock: args.stock,
        ..Default::default()
    });
    let scene = match &args.group {
        Some(key) => scene
            .detail(key)
            .with_context(|| format!("the factory has no group {key:?}"))?,
        None => scene,
    };
    let (g, meta) = dt_viewer::prepare(&scene);
    log::info!(
        "scene: {} parts, {} meshes, {} clusters, {} materials ({:.0} ms)",
        scene.instances.len(),
        scene.meshes.len(),
        g.clusters.len(),
        g.materials.len(),
        t.elapsed().as_secs_f64() * 1e3
    );
    Ok((g, meta))
}

/// `dt_viewer::environment` with the arguments' sky and debug view.
fn environment(args: &Args, hdr: Option<Vec<u8>>) -> Result<(EnvImage, Lighting)> {
    let (env, mut light) = dt_viewer::environment(&args.sky(), hdr.as_deref())?;
    light.debug_view = args.debug;
    Ok((env, light))
}

/// The device for `--shots`. In a browser WebGL2 needs a canvas even to draw offscreen.
async fn offscreen_gpu(args: &Args) -> Result<Gpu> {
    Gpu::open(
        args.backend,
        wgpu::InstanceDescriptor::new_without_display_handle,
        |_instance| {
            #[cfg(target_arch = "wasm32")]
            {
                use wasm_bindgen::JsCast;
                let canvas = web_sys::window()
                    .and_then(|w| w.document())
                    .and_then(|d| d.create_element("canvas").ok())
                    .and_then(|c| c.dyn_into::<web_sys::HtmlCanvasElement>().ok())
                    .context("no canvas")?;
                Ok(Some(_instance.create_surface(wgpu::SurfaceTarget::Canvas(canvas))?))
            }
            #[cfg(not(target_arch = "wasm32"))]
            Ok(None)
        },
    )
    .await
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
        let done = std::rc::Rc::new(std::cell::Cell::new(false));
        let mut resolve_slot = None;
        let promise = js_sys::Promise::new(&mut |resolve, _| resolve_slot = Some(resolve));
        let resolve = resolve_slot.expect("promise executor runs synchronously");
        let mapped = done.clone();
        buffer.map_async(wgpu::MapMode::Read, .., move |_| {
            mapped.set(true);
            let _ = resolve.call0(&wasm_bindgen::JsValue::NULL);
        });
        // The browser completes WebGPU maps itself; on WebGL2 they complete when polled.
        while Tier::of(device) == Tier::WebGl2 && !done.get() {
            device.poll(wgpu::PollType::Poll)?;
            if !done.get() {
                sleep_ms(1).await;
            }
        }
        wasm_bindgen_futures::JsFuture::from(promise)
            .await
            .map_err(|e| anyhow::anyhow!("{e:?}"))?;
        Ok(())
    }
}

/// Renders frames of `cam` into `view` until the pick at (x, y) lands.
#[allow(clippy::too_many_arguments)]
async fn pick_pixel(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    renderer: &mut Renderer,
    cam: &Camera,
    light: &Lighting,
    view: &wgpu::TextureView,
    (x, y): (u32, u32),
) -> Result<dt_renderer::Pick> {
    renderer.prepare(queue, cam, light);
    renderer.request_pick(queue, x, y);
    let mut enc = device.create_command_encoder(&Default::default());
    renderer.encode(&mut enc, view);
    queue.submit([enc.finish()]);
    renderer.after_submit();
    loop {
        #[cfg(not(target_arch = "wasm32"))]
        device.poll(wgpu::PollType::wait_indefinitely())?;
        #[cfg(target_arch = "wasm32")]
        device.poll(wgpu::PollType::Poll)?;
        if let Some(p) = renderer.take_pick() {
            return Ok(p);
        }
        sleep_ms(1).await;
    }
}

/// For an n x n grid of pixels: what the renderer shows (part or scan, and how far), what it shows
/// without the scans, and the nearest scan point in the pixel found on the CPU.
#[allow(clippy::too_many_arguments)]
async fn probe_scans(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    renderer: &mut Renderer,
    scans: &mut ScanManager,
    cam: &Camera,
    light: &Lighting,
    view: &wgpu::TextureView,
    shot: &[u8],
    n: u32,
) -> Result<serde_json::Value> {
    let (w, h) = renderer.size();
    let pixels: Vec<(u32, u32)> = (0..n * n)
        .map(|i| ((i % n * 2 + 1) * w / (2 * n), (i / n * 2 + 1) * h / (2 * n)))
        .collect();
    let mut shown = Vec::with_capacity(pixels.len());
    for p in &pixels {
        shown.push(pick_pixel(device, queue, renderer, cam, light, view, *p).await?);
    }
    let points = scans.nearest(renderer.view_proj(), cam.eye, (w, h), &pixels).await?;
    let searched = points.is_some();
    let points = points.unwrap_or_else(|| vec![None; pixels.len()]);
    scans.show(device, renderer, false);
    let mut parts = Vec::with_capacity(pixels.len());
    for p in &pixels {
        parts.push(pick_pixel(device, queue, renderer, cam, light, view, *p).await?);
    }
    scans.show(device, renderer, true);
    renderer.prepare(queue, cam, light);
    Ok(pixels
        .iter()
        .zip(shown)
        .zip(parts)
        .zip(points)
        .map(|(((pixel, s), p), point)| {
            let far = |v: glam::Vec3| v.distance(cam.eye);
            let named = s.scan.and_then(|h| scans.describe(&h));
            let at = |d: &serde_json::Value| -> Option<glam::Vec3> {
                Some(glam::Vec3::from_array(
                    serde_json::from_value(d["position"].clone()).ok()?,
                ))
            };
            let texel = 4 * (pixel.1 * w + pixel.0) as usize;
            serde_json::json!({
                "pixel": [pixel.0, pixel.1],
                "shown": if s.scan.is_some() { "scan" } else if s.hit.is_some() { "part" } else { "none" },
                "distance": s.scan.map(|h| far(h.position)).or(s.hit.map(|h| far(h.position))),
                // The point the renderer names: how far it lies from the surface in the pixel, its
                // color in the file, and the color of the pixel in the shot.
                "point_off": s.scan.zip(named.as_ref().and_then(at)).map(|(h, p)| p.distance(h.position)),
                "scan": named.as_ref().map(|d| d["scan"].clone()),
                "rgb": named.as_ref().and_then(|d| d.get("rgb").cloned()),
                "pixel_rgb": &shot[texel..texel + 3],
                "part_distance": p.hit.map(|h| far(h.position)),
                "nearest_point": point,
                // Whether the scans were small enough to look for it.
                "searched": searched,
            })
        })
        .collect())
}

/// The pixels of an RGBA8 texture, row by row.
async fn read_pixels(device: &wgpu::Device, queue: &wgpu::Queue, tex: &wgpu::Texture) -> Result<Vec<u8>> {
    let (w, h) = (tex.width(), tex.height());
    let pitch = (w * 4).next_multiple_of(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT);
    let buffer = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("pixels"),
        size: pitch as u64 * h as u64,
        usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });
    let mut enc = device.create_command_encoder(&Default::default());
    enc.copy_texture_to_buffer(
        tex.as_image_copy(),
        wgpu::TexelCopyBufferInfo {
            buffer: &buffer,
            layout: wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(pitch),
                rows_per_image: None,
            },
        },
        tex.size(),
    );
    queue.submit([enc.finish()]);
    map_read(device, &buffer).await?;
    let data = buffer.get_mapped_range(..)?;
    Ok(data
        .chunks(pitch as usize)
        .take(h as usize)
        .flat_map(|row| &row[..(w * 4) as usize])
        .copied()
        .collect())
}

/// For an n x n grid of pixels: the color, depth and splat that the renderer shows, and what a CPU
/// rendering of every splat over the scene without them gives. Particles are left out of both.
#[allow(clippy::too_many_arguments)]
async fn probe_splats(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    renderer: &mut Renderer,
    assets: &mut Assets,
    cam: &Camera,
    light: &Lighting,
    tex: &wgpu::Texture,
    n: u32,
) -> Result<serde_json::Value> {
    let (w, h) = renderer.size();
    let view = tex.create_view(&Default::default());
    let pixels: Vec<(u32, u32)> = (0..n * n)
        .map(|i| ((i % n * 2 + 1) * w / (2 * n), (i / n * 2 + 1) * h / (2 * n)))
        .collect();
    renderer.set_particle_clouds(device, queue, &[]);
    // It mixes neighboring pixels, which the reference does not.
    renderer.settings.fxaa = false;
    let forward = (cam.target - cam.eye).normalize();
    let depth = |p: glam::Vec3| (p - cam.eye).dot(forward);
    let mut shown = Vec::with_capacity(pixels.len());
    for p in &pixels {
        shown.push(pick_pixel(device, queue, renderer, cam, light, &view, *p).await?);
    }
    let with = read_pixels(device, queue, tex).await?;
    assets.show_splats(device, renderer, false);
    let mut behind = Vec::with_capacity(pixels.len());
    for p in &pixels {
        let pick = pick_pixel(device, queue, renderer, cam, light, &view, *p).await?;
        behind.push(
            pick.hit
                .map(|h| depth(h.position))
                .or(pick.scan.map(|h| depth(h.position))),
        );
    }
    let without = read_pixels(device, queue, tex).await?;
    assets.show_splats(device, renderer, true);
    renderer.settings.fxaa = true;
    renderer.prepare(queue, cam, light);
    let expected = assets.splats.reference(cam, (w, h), &pixels, &behind);
    Ok(pixels
        .iter()
        .zip(shown)
        .zip(behind)
        .zip(expected)
        .map(|(((pixel, s), behind), e)| {
            let at = 4 * (pixel.1 * w + pixel.0) as usize;
            let scene = glam::Vec3::from_array([0, 1, 2].map(|c| without[at + c] as f32 / 255.0));
            let mixed = (e.color + scene * (1.0 - e.alpha)).clamp(glam::Vec3::ZERO, glam::Vec3::ONE) * 255.0;
            let weight = |hit: dt_renderer::SplatHit| {
                let of = e.weights.iter().find(|(k, _)| *k == (hit.draw, hit.splat));
                of.map_or(0.0, |(_, w)| *w)
            };
            serde_json::json!({
                "pixel": [pixel.0, pixel.1],
                "shown": if s.splat.is_some() { "splat" } else if s.scan.is_some() { "scan" } else if s.hit.is_some() { "part" } else { "none" },
                "rgb": &with[at..at + 3],
                "rgb_without": &without[at..at + 3],
                "depth": s.splat.map(|h| depth(h.position)),
                "depth_without": behind,
                "expected_alpha": e.alpha,
                "expected_rgb": mixed.to_array(),
                "expected_depth": e.depth,
                // What the named splat adds to the pixel, and the most that any splat adds.
                "named_weight": s.splat.map(weight),
                "best_weight": e.weights.iter().fold(0.0f32, |m, (_, w)| m.max(*w)),
                "layers": e.weights.len(),
                "hidden_layers": e.hidden,
            })
        })
        .collect())
}

/// For an n x n grid of pixels: the shape of a live layer that the renderer shows, its color, and how
/// far the scene is there without the layers; with the camera, so that a script can tell what should
/// be there.
#[allow(clippy::too_many_arguments)]
async fn probe_layers(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    renderer: &mut Renderer,
    assets: &mut Assets,
    cam: &Camera,
    light: &Lighting,
    view: &wgpu::TextureView,
    shot: &[u8],
    n: u32,
) -> Result<serde_json::Value> {
    let (w, h) = renderer.size();
    let pixels: Vec<(u32, u32)> = (0..n * n)
        .map(|i| ((i % n * 2 + 1) * w / (2 * n), (i / n * 2 + 1) * h / (2 * n)))
        .collect();
    let mut shown = Vec::with_capacity(pixels.len());
    for p in &pixels {
        let pick = pick_pixel(device, queue, renderer, cam, light, view, *p).await?;
        shown.push(pick.splat.and_then(|h| assets.describe_layer(&h)));
    }
    assets.show_splats(device, renderer, false);
    let mut behind = Vec::with_capacity(pixels.len());
    for p in &pixels {
        let pick = pick_pixel(device, queue, renderer, cam, light, view, *p).await?;
        behind.push(pick.hit.map(|h| h.position.distance(cam.eye)));
    }
    assets.show_splats(device, renderer, true);
    renderer.prepare(queue, cam, light);
    let list = pixels.iter().zip(shown).zip(behind).map(|(((x, y), shown), behind)| {
        let at = 4 * (y * w + x) as usize;
        serde_json::json!({ "pixel": [x, y], "shown": shown, "rgb": &shot[at..at + 3], "scene_distance": behind })
    });
    Ok(serde_json::json!({
        "size": [w, h],
        "camera": { "eye": cam.eye.to_array(), "target": cam.target.to_array(), "fov_y_deg": cam.fov_y_deg },
        "pixels": list.collect::<Vec<_>>(),
    }))
}

/// Runs frames without drawing until every part of the scans that `cam` needs is on the GPU. Returns
/// how long that took, in ms.
async fn settle(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    renderer: &mut Renderer,
    assets: &mut Assets,
    twin: &mut Twin,
    cam: &Camera,
    light: &Lighting,
) -> Result<f64> {
    let start = web_time::Instant::now();
    loop {
        assets.sync(device, queue, renderer, twin, light.sun_direction);
        renderer.prepare(queue, cam, light);
        // Uploads pile up until a submit.
        queue.submit([]);
        #[cfg(not(target_arch = "wasm32"))]
        let _ = device.poll(wgpu::PollType::Poll);
        if !assets.loading() && renderer.scan_stats().wanted == 0 {
            return Ok(start.elapsed().as_secs_f64() * 1e3);
        }
        anyhow::ensure!(start.elapsed().as_secs() < 120, "the view did not load in 2 minutes");
        sleep_ms(4).await;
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
    let press_at: Option<(&str, Vec<usize>)> = match &args.press {
        Some(p) => {
            let (panel, path) = p.split_once(':').context("--press takes ID:PATH")?;
            Some((panel, path.split('.').map(str::parse).collect::<Result<_, _>>()?))
        }
        None => None,
    };
    let (w, h) = (args.width, args.height);
    let format = wgpu::TextureFormat::Rgba8UnormSrgb;
    // A validation error (e.g. a shader the browser's compiler rejects) fails the run instead of
    // writing blank images.
    let scope = device.push_error_scope(wgpu::ErrorFilter::Validation);
    Renderer::check_scene(device, scene)?;
    let settings = Settings {
        scan_budget: args.scan_budget,
        ..Settings::default()
    };
    let mut renderer = Renderer::new(device, queue, scene, env, format, (w, h), settings);
    let mut ui = dt_viewer::new_ui(device)?;
    if let Some(ui) = &mut ui {
        ui.set_scale(args.scale);
    }
    let mut assets = Assets::new(args.asset_folder());
    assets.sync(device, queue, &mut renderer, twin, light.sun_direction);
    let load = web_time::Instant::now();
    while assets.loading() {
        anyhow::ensure!(
            load.elapsed().as_secs() < 120,
            "scans and splats did not load in 2 minutes"
        );
        sleep_ms(20).await;
        assets.sync(device, queue, &mut renderer, twin, light.sun_direction);
    }
    if !assets.scans.is_empty() || !assets.splats.is_empty() {
        log::info!("scans and splats ready after {:.1} s", load.elapsed().as_secs_f32());
    }
    let mut sims = SimManager::new(scene);
    // A shot shows the developed flow, however long that takes.
    sims.warm_budget = std::time::Duration::MAX;
    // What blocks particles loads on its own, whatever the camera sees.
    let mut waited = 0;
    loop {
        sims.sync(device, twin, &mut assets);
        if !sims.is_empty() || twin.world.document.sim.is_empty() {
            break;
        }
        anyhow::ensure!(waited < 120_000, "the simulation's obstacles did not load in 2 minutes");
        sleep_ms(20).await;
        waited += 20;
        assets.sync(device, queue, &mut renderer, twin, light.sun_direction);
    }
    if args.frames == 0 && !sims.is_empty() {
        sims.warm_steps(device, queue, &mut renderer, twin, 90);
    }
    let clock = web_time::Instant::now();
    // Cleared at the end of each timed frame; mapping it waits for the GPU.
    let fence = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("frame fence"),
        size: 4,
        usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });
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
    // In --views order, so the pick goes to the first view named there.
    match &wanted {
        Some(names) => {
            for n in names {
                let v = meta
                    .views
                    .iter()
                    .find(|v| v.name == *n)
                    .with_context(|| format!("no view {n:?}"))?;
                jobs.push((v.name.clone(), v, 0.0, false));
            }
        }
        None => jobs.extend(meta.views.iter().map(|v| (v.name.clone(), v, 0.0, false))),
    }
    // The pick renders the first view twice more: picked (selection and opened panels), and moved
    // (the camera turned, to show world panels follow their anchor).
    if pick_at.is_some()
        && let Some((name, v)) = jobs.first().map(|(n, v, ..)| (n.clone(), *v))
    {
        jobs.insert(1, (format!("{name}-picked"), v, 0.0, true));
        jobs.insert(2, (format!("{name}-moved"), v, 25.0, false));
        if press_at.is_some() {
            jobs.insert(2, (format!("{name}-pressed"), v, 0.0, false));
        }
    }
    // Where a click on a map sent the camera, for the shots after it.
    let mut flown: Option<Orbit> = None;
    let pressed_job = press_at.is_some().then_some(2);
    for (job, (name, v, yaw, picked)) in jobs.into_iter().enumerate() {
        let pose = |t: f32, flown: Option<Orbit>| {
            let (eye, target) = match flown.map(|o| o.camera()) {
                Some(c) => (c.eye, c.target),
                None => v.pose(t),
            };
            Camera {
                eye: target + glam::Quat::from_rotation_z(yaw.to_radians()) * (eye - target),
                target,
                fov_y_deg: v.fov_y_deg,
            }
        };
        if job > 2 + usize::from(press_at.is_some()) {
            flown = None;
        }
        let mut cam = pose(0.0, flown);
        let mut before_ms = settle(device, queue, &mut renderer, &mut assets, twin, &cam, light).await?;
        if picked && let Some((x, y)) = pick_at {
            // Panels take the click before the scene, as in `Stage::pointer_up`.
            if let Some(hit) = ui.as_ref().and_then(|ui| ui.hit(x as f32, y as f32)) {
                log::info!("click at ({x}, {y}): panel {}, button {:?}", hit.key, hit.button);
                if let Some(path) = hit.button {
                    twin.press(&hit.key, &path);
                } else if let Some(map) = hit.map
                    && let Some(goal) = assets.maps.click(&hit.key, &map, twin)
                {
                    log::info!("the map sends the camera to {goal:?}");
                    flown = Some(Orbit::from_view(v).at(&goal));
                    cam = pose(0.0, flown);
                    before_ms += settle(device, queue, &mut renderer, &mut assets, twin, &cam, light).await?;
                }
            } else {
                let pick = pick_pixel(device, queue, &mut renderer, &cam, light, &view, (x, y)).await?;
                log::info!("pick at ({x}, {y}): {:?} {:?} {:?}", pick.hit, pick.scan, pick.splat);
                twin.on_pick(pick, true);
                assets.click(&pick, twin);
            }
        }
        if pressed_job == Some(job)
            && let Some((panel, path)) = &press_at
        {
            // The middle of the button as the last shot placed it, through the same hit test as
            // a pointer click.
            let ui = ui
                .as_ref()
                .context("--press needs panels, which WebGL2 does not draw")?;
            let tree = ui.tree();
            let rect = tree
                .as_array()
                .into_iter()
                .flatten()
                .filter(|p| p["key"] == *panel)
                .flat_map(|p| p["button_rects"].as_array().into_iter().flatten())
                .find(|b| b["path"] == serde_json::json!(path))
                .and_then(|b| serde_json::from_value::<[f32; 4]>(b["rect"].clone()).ok())
                .with_context(|| format!("no button {path:?} on an open panel {panel:?}"))?;
            let hit = ui
                .hit((rect[0] + rect[2]) * 0.5, (rect[1] + rect[3]) * 0.5)
                .context("another panel or the screen edge covers the button")?;
            anyhow::ensure!(
                hit.key == *panel && hit.button.as_ref() == Some(path),
                "the middle of button {path:?} on panel {panel:?} hits button {:?} on panel {:?}",
                hit.button,
                hit.key
            );
            twin.press(panel, path);
        }
        // Timed frames: data keeps arriving, springs move, panels repaint.
        let mut timing: Vec<(f64, f64)> = Vec::new();
        let mut last = web_time::Instant::now();
        // Frames that showed some part of a scan coarser than the view asks for.
        let mut drawn_coarse = 0;
        // CPU time to load and choose what is drawn.
        let mut choosing = Vec::new();
        for i in 0..args.frames {
            let t0 = web_time::Instant::now();
            let dt = (t0 - last).as_secs_f32();
            last = t0;
            twin.update();
            twin.upload(&mut renderer, queue);
            twin.animate(&mut renderer, queue, clock.elapsed().as_secs_f64());
            let cam = pose((i + 1) as f32 / args.frames as f32, flown);
            let p0 = web_time::Instant::now();
            if args.turn_maps {
                assets.maps.drag_all(1.0);
            }
            if let Some(ui) = &mut ui {
                show_panels(device, queue, twin, &mut assets, ui, &cam, (w, h));
                ui.tick(dt);
                ui.paint(device, queue);
            }
            let paint_ms = p0.elapsed().as_secs_f64() * 1e3;
            let time = clock.elapsed().as_secs_f32();
            renderer.settings.time = time;
            twin.sync_scene(&mut renderer, device, queue, time);
            let c0 = web_time::Instant::now();
            assets.sync(device, queue, &mut renderer, twin, light.sun_direction);
            sims.sync(device, twin, &mut assets);
            renderer.prepare(queue, &cam, light);
            choosing.push(c0.elapsed().as_secs_f64() * 1e3);
            drawn_coarse += (renderer.scan_stats().wanted > 0) as u32;
            if let Some(ui) = &mut ui {
                ui.place(renderer.view_proj(), cam.eye, (w, h));
            }
            let mut enc = device.create_command_encoder(&Default::default());
            sims.step(device, queue, &mut enc, &mut renderer, twin, dt.max(1.0 / 60.0));
            renderer.encode(&mut enc, &view);
            if let Some(ui) = &ui {
                renderer.encode_overlays(device, queue, &mut enc, &view, &overlays(ui));
            }
            enc.clear_buffer(&fence, 0, None);
            queue.submit([enc.finish()]);
            sims.after_submit(device, twin);
            map_read(device, &fence).await?;
            fence.unmap();
            timing.push((t0.elapsed().as_secs_f64() * 1e3, paint_ms));
            let spent = t0.elapsed().as_millis() as u32;
            if spent < 16 {
                sleep_ms(16 - spent).await;
            }
        }
        if !timing.is_empty() {
            out.push((
                format!("{name}-timing.json"),
                serde_json::to_vec_pretty(&timing_summary(&timing))?,
            ));
        }
        let cam = pose(if args.frames > 0 { 1.0 } else { 0.0 }, flown);
        let after_ms = if args.no_wait {
            0.0
        } else {
            settle(device, queue, &mut renderer, &mut assets, twin, &cam, light).await?
        };
        twin.update();
        twin.upload(&mut renderer, queue);
        twin.animate(&mut renderer, queue, clock.elapsed().as_secs_f64());
        if let Some(ui) = &mut ui {
            // Without timed frames, settle springs and fade-ins so the shot shows final values.
            let mut passed = if args.frames == 0 {
                10.0
            } else {
                last.elapsed().as_secs_f32()
            };
            let load = web_time::Instant::now();
            loop {
                show_panels(device, queue, twin, &mut assets, ui, &cam, (w, h));
                ui.tick(std::mem::take(&mut passed));
                ui.paint(device, queue);
                // A map needs its file, and one that grows with its panel a second drawing.
                if !assets.maps.working(ui) {
                    break;
                }
                anyhow::ensure!(load.elapsed().as_secs() < 120, "the maps did not load in 2 minutes");
                sleep_ms(4).await;
            }
        }
        let time = clock.elapsed().as_secs_f32();
        renderer.settings.time = time;
        twin.sync_scene(&mut renderer, device, queue, time);
        assets.sync(device, queue, &mut renderer, twin, light.sun_direction);
        // The shot shows every shape, however many frames they take.
        while assets.layers.working() {
            assets.sync(device, queue, &mut renderer, twin, light.sun_direction);
        }
        sims.sync(device, twin, &mut assets);
        renderer.prepare(queue, &cam, light);
        if let Some(ui) = &mut ui {
            ui.place(renderer.view_proj(), cam.eye, (w, h));
        }
        let buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("shot readback"),
            size: row_pitch as u64 * h as u64,
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        let mut enc = device.create_command_encoder(&Default::default());
        sims.step(device, queue, &mut enc, &mut renderer, twin, 1.0 / 60.0);
        renderer.encode(&mut enc, &view);
        if let Some(ui) = &ui {
            renderer.encode_overlays(device, queue, &mut enc, &view, &overlays(ui));
        }
        let sim_sample_bufs = if !sims.is_empty() {
            sims.encode_sample_readback(device, &mut enc, 1024)
        } else {
            Vec::new()
        };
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
        sims.after_submit(device, twin);
        map_read(device, &buffer).await?;
        let mut sim_samples: Vec<(usize, Vec<dt_sim::ParticleRecord>)> = Vec::with_capacity(sim_sample_bufs.len());
        for (idx, count, sbuf) in sim_sample_bufs {
            map_read(device, &sbuf).await?;
            let range = sbuf.get_mapped_range(..)?;
            let recs: &[dt_sim::ParticleRecord] = bytemuck::cast_slice(&range);
            sim_samples.push((idx, recs[..count as usize].to_vec()));
            drop(range);
            sbuf.unmap();
        }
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
        if let Some(tree) = ui.as_ref().map(dt_ui::Ui::tree)
            && tree.as_array().is_some_and(|t| !t.is_empty())
        {
            out.push((format!("{name}-ui.json"), serde_json::to_vec_pretty(&tree)?));
        }
        let maps = assets.maps.report();
        if maps.as_array().is_some_and(|m| !m.is_empty()) {
            out.push((format!("{name}-map.json"), serde_json::to_vec_pretty(&maps)?));
        }
        if twin.animating() {
            out.push((
                format!("{name}-motion.json"),
                serde_json::to_vec(&twin.motion_report())?,
            ));
        }
        if !twin.marks.is_empty() {
            out.push((format!("{name}-scene.json"), serde_json::to_vec_pretty(&twin.marks)?));
        }
        if !sims.is_empty() {
            out.push((
                format!("{name}-sim.json"),
                serde_json::to_vec_pretty(&sims.build_report(&sim_samples))?,
            ));
        }
        if !assets.splats.is_empty() {
            out.push((
                format!("{name}-splat.json"),
                serde_json::to_vec_pretty(&assets.splats.report(&renderer))?,
            ));
            if args.probe > 0 {
                let probe =
                    probe_splats(device, queue, &mut renderer, &mut assets, &cam, light, &tex, args.probe).await?;
                out.push((format!("{name}-splat-probe.json"), serde_json::to_vec(&probe)?));
            }
        }
        if !assets.layers.is_empty() {
            let mut report = assets.layers.report(twin);
            if args.probe > 0 {
                let n = args.probe;
                report["probe"] =
                    probe_layers(device, queue, &mut renderer, &mut assets, &cam, light, &view, &rgba, n).await?;
            }
            out.push((format!("{name}-layers.json"), serde_json::to_vec(&report)?));
        }
        if !assets.scans.is_empty() {
            let scans = &mut assets.scans;
            let mut report = scans.report(&renderer);
            // Waiting time before the first frame and after the last one, for the parts that were
            // still missing then.
            report["load_ms"] = serde_json::json!({ "before": before_ms, "after": after_ms });
            report["coarse_frames"] = drawn_coarse.into();
            if !choosing.is_empty() {
                report["choose_ms"] = percentiles(choosing);
            }
            out.push((format!("{name}-scan.json"), serde_json::to_vec_pretty(&report)?));
            if args.probe > 0 {
                let n = args.probe;
                let probe = probe_scans(device, queue, &mut renderer, scans, &cam, light, &view, &rgba, n).await?;
                out.push((format!("{name}-probe.json"), serde_json::to_vec(&probe)?));
            }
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

fn percentiles(mut v: Vec<f64>) -> serde_json::Value {
    v.sort_by(f64::total_cmp);
    let at = |q: f64| v[((v.len() - 1) as f64 * q).round() as usize];
    serde_json::json!({ "p50": at(0.5), "p95": at(0.95), "max": at(1.0) })
}

/// Percentiles of (frame ms, UI paint ms) for `--frames`.
fn timing_summary(t: &[(f64, f64)]) -> serde_json::Value {
    serde_json::json!({
        "frames": t.len(),
        "frame_ms": percentiles(t.iter().map(|x| x.0).collect()),
        "ui_paint_ms": percentiles(t.iter().map(|x| x.1).collect()),
    })
}

/// The window's surface and what it shows.
struct Open {
    screen: Screen,
    show: Show,
}

async fn open_window(
    window: Arc<Window>,
    display: OwnedDisplayHandle,
    backend: Backend,
    parts: (RenderScene, EnvImage, Lighting, Meta, Twin, String),
    assets: AssetFolder,
    size: (u32, u32),
) -> Result<Open> {
    let (scene, env, lighting, meta, twin, start) = parts;
    let mut gpu = Gpu::open(
        backend,
        || wgpu::InstanceDescriptor::new_with_display_handle(Box::new(display.clone())),
        |instance| Ok(Some(instance.create_surface(window.clone())?)),
    )
    .await?;
    let surface = gpu.surface.take().context("the window has no surface")?;
    let screen = Screen::new(surface, &gpu.adapter, &gpu.device, size)?;
    let format = screen.format;
    let mut stage = Stage::new(
        gpu.device, gpu.queue, &scene, &env, lighting, meta.views, &start, twin, format, size,
    )?;
    stage.set_asset_folder(assets);
    // --look names a view that the document's start must not replace.
    let show = Show::new(stage, format, "", (start == "look").then_some("look"), None);
    Ok(Open { screen, show })
}

#[cfg(target_arch = "wasm32")]
type PendingGpu = std::rc::Rc<std::cell::RefCell<Option<Result<Open>>>>;

struct App {
    args: Args,
    /// Handed to the stage when the window exists.
    parts: Option<(RenderScene, EnvImage, Lighting, Meta, Twin, String)>,
    window: Option<Arc<Window>>,
    gpu: Option<Open>,
    #[cfg(target_arch = "wasm32")]
    pending: PendingGpu,
    error: Option<anyhow::Error>,
}

impl App {
    fn new(args: Args, scene: RenderScene, env: EnvImage, lighting: Lighting, meta: Meta, twin: Twin) -> Self {
        let start = args.view.clone();
        Self {
            args,
            parts: Some((scene, env, lighting, meta, twin, start)),
            window: None,
            gpu: None,
            #[cfg(target_arch = "wasm32")]
            pending: Default::default(),
            error: None,
        }
    }

    fn redraw(&mut self) {
        let Some(gpu) = &mut self.gpu else { return };
        let Some((frame, view)) = gpu.screen.frame(&gpu.show.stage.device) else {
            return;
        };
        if let Some(w) = &self.window {
            gpu.show.set_scale(w.scale_factor() as f32);
        }
        gpu.show.render(&view);
        gpu.show.stage.queue.present(frame);
        gpu.show.finish();
        // The window has one scene; an app with more loads the file here and calls `open`.
        if let Some(r) = gpu.show.take_request() {
            log::warn!("this viewer has no scene {:?}", r.scene);
            gpu.show.fail();
        }
    }
}

impl Open {
    fn resize(&mut self, size: PhysicalSize<u32>) {
        if size.width > 0 && size.height > 0 {
            self.screen.resize(&self.show.stage.device, (size.width, size.height));
            self.show.resize((size.width, size.height));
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
        // The canvas fills the page and follows the browser window.
        #[cfg(target_arch = "wasm32")]
        {
            use winit::platform::web::WindowExtWebSys;
            if let Some(canvas) = window.canvas() {
                let style = canvas.style();
                for (k, v) in [("width", "100vw"), ("height", "100vh"), ("outline", "none")] {
                    let _ = style.set_property(k, v);
                }
            }
        }
        self.window = Some(window.clone());
        let Some(parts) = self.parts.take() else { return };
        let s = window.inner_size();
        let size = if s.width > 0 && s.height > 0 {
            (s.width, s.height)
        } else {
            (self.args.width, self.args.height)
        };
        let init = open_window(
            window.clone(),
            event_loop.owned_display_handle(),
            self.args.backend,
            parts,
            self.args.asset_folder(),
            size,
        );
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
                Some(Ok(mut gpu)) => {
                    // The page can have changed size while the GPU started.
                    if let Some(w) = &self.window {
                        gpu.resize(w.inner_size());
                    }
                    self.gpu = Some(gpu);
                }
                Some(Err(e)) => {
                    g1_common::web::done(&format!("{e:#}"));
                    return event_loop.exit();
                }
                None => {}
            }
        }
        if let WindowEvent::CloseRequested = event {
            return event_loop.exit();
        }
        if let WindowEvent::RedrawRequested = event {
            return self.redraw();
        }
        let Some(gpu) = &mut self.gpu else { return };
        if let WindowEvent::Resized(size) = event {
            return gpu.resize(size);
        }
        let stage = &mut gpu.show.stage;
        match event {
            WindowEvent::MouseInput { state, button, .. } => {
                let b = match button {
                    MouseButton::Left => Button::Left,
                    MouseButton::Middle => Button::Middle,
                    _ => Button::Right,
                };
                match state {
                    ElementState::Pressed => stage.pointer_down(b),
                    ElementState::Released => stage.pointer_up(b),
                }
            }
            WindowEvent::CursorMoved { position, .. } => stage.pointer_move(position.x, position.y),
            WindowEvent::CursorLeft { .. } => stage.pointer_leave(),
            WindowEvent::MouseWheel { delta, .. } => stage.wheel(match delta {
                MouseScrollDelta::LineDelta(_, y) => y,
                MouseScrollDelta::PixelDelta(p) => p.y as f32 / 60.0,
            }),
            WindowEvent::KeyboardInput { event, .. } if event.state == ElementState::Pressed => {
                match &event.logical_key {
                    Key::Character(c) => stage.key(c.as_str()),
                    Key::Named(NamedKey::Escape) => stage.key("Escape"),
                    _ => {}
                }
            }
            _ => {}
        }
        if gpu.show.wants_frame()
            && let Some(w) = &self.window
        {
            w.request_redraw();
        }
    }

    /// Live data, moving dashes and animations need a frame loop even without input; so does a
    /// pick waiting for its result.
    fn about_to_wait(&mut self, _event_loop: &ActiveEventLoop) {
        if let (Some(gpu), Some(w)) = (&self.gpu, &self.window)
            && gpu.show.wants_frame()
        {
            w.request_redraw();
        }
    }
}

#[cfg(not(target_arch = "wasm32"))]
fn main() -> Result<()> {
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("info,wgpu_core=warn,wgpu_hal=warn"))
        .init();
    let mut args = Args::parse();
    let (scene, mut meta) = build_scene(&args)?;
    if let Some(dir) = &args.export_scene {
        let path = std::path::Path::new(dir).join(args.scene_file());
        std::fs::create_dir_all(dir)?;
        std::fs::write(&path, scene.to_bytes(&meta_json(&meta, args.parts)))?;
        println!("scene: {}", path.display());
        return Ok(());
    }
    args.add_views(&mut meta.views)?;
    let hdr = match &args.hdr {
        Some(p) => Some(std::fs::read(p).with_context(|| format!("reading {p}"))?),
        None => None,
    };
    args.add_look(&mut meta.views)?;
    let (env, light) = environment(&args, hdr)?;
    let mut twin = Twin::new("viewer-native", &scene, &meta, args.connect.as_deref());
    if let Some(dir) = &args.shots {
        let gpu = pollster::block_on(offscreen_gpu(&args))?;
        let shots = pollster::block_on(render_shots(
            &gpu.device,
            &gpu.queue,
            &scene,
            &meta,
            &env,
            &light,
            &args,
            &mut twin,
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
    let mut args = match Args::try_parse_from(g1_common::web::url_args("dt-viewer")) {
        Ok(a) => a,
        Err(e) => return g1_common::web::done(&e.to_string()),
    };
    wasm_bindgen_futures::spawn_local(async move {
        let run = async {
            let url = format!("../scenes/{}", args.scene_file());
            let bytes = g1_common::web::fetch_bytes(&url).await.map_err(anyhow::Error::msg)?;
            let (meta, scene) = RenderScene::from_bytes(&bytes).with_context(|| format!("parsing {url}"))?;
            let mut meta = parse_meta(&meta)?;
            args.add_views(&mut meta.views)?;
            args.add_look(&mut meta.views)?;
            let hdr = match &args.hdr {
                Some(name) => Some(
                    g1_common::web::fetch_bytes(&format!("../env/{name}"))
                        .await
                        .map_err(anyhow::Error::msg)?,
                ),
                None => None,
            };
            let (env, light) = environment(&args, hdr)?;
            let mut twin = Twin::new("viewer-web", &scene, &meta, args.connect.as_deref());
            if let Some(dir) = &args.shots {
                let gpu = offscreen_gpu(&args).await?;
                for (name, bytes) in
                    render_shots(&gpu.device, &gpu.queue, &scene, &meta, &env, &light, &args, &mut twin).await?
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
