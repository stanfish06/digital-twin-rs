//! See-through walls (record D56), through the `Stage` that the window and the browser use: what is
//! drawn behind them, and what a click on them hits.

use dt_renderer::Lighting;
use dt_scenegen::geom::cuboid;
use dt_scenegen::{Instance, Scene, Surface, color};
use dt_viewer::{Backend, Button, Gpu, Orbit, Sky, Stage, Twin, environment, prepare};
use glam::{Affine3A, Vec3};
use serde_json::json;

const SIZE: (u32, u32) = (320, 200);
const FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba8UnormSrgb;
const CENTER: (u32, u32) = (SIZE.0 / 2, SIZE.1 / 2);
/// Beside the machine, where the walls are in front of the sky.
const BESIDE: (u32, u32) = (SIZE.0 / 2 + 60, SIZE.1 / 2);
const NEAR_WALL: u64 = 1;
const MACHINE: u64 = 2;

/// A machine at the origin, seen along +Y, with a concrete wall in front of it and a wooden one
/// behind it.
fn room(walls: bool) -> Scene {
    let part = |part_id, mesh, y, surface| Instance {
        transform: Affine3A::from_translation(Vec3::Y * y),
        mesh,
        color: color::ORANGE,
        surface,
        part_id,
        parent: None,
    };
    let mut instances = vec![part(MACHINE, 1, 0.0, Surface::Paint)];
    if walls {
        instances.push(part(NEAR_WALL, 0, -3.0, Surface::Concrete));
        instances.push(part(3, 0, 6.0, Surface::Wood));
    }
    let n = instances.len();
    let mesh = |name: &str, size| {
        let mut m = cuboid(size);
        m.name = name.into();
        m
    };
    Scene {
        meshes: vec![
            mesh("wall_0", Vec3::new(20.0, 0.2, 20.0)),
            mesh("machine_0", Vec3::splat(2.0)),
        ],
        instances,
        names: vec![String::new(); n],
        part_properties: vec![0; n],
        property_sets: vec![Default::default()],
        groups: Vec::new(),
        bounds: (Vec3::splat(-10.0), Vec3::splat(10.0)),
        views: Vec::new(),
    }
}

struct Shown {
    stage: Stage,
    target: wgpu::Texture,
}

impl Shown {
    fn new(backend: Backend, scene: &Scene) -> Option<Self> {
        let gpu = Gpu::open(backend, wgpu::InstanceDescriptor::new_without_display_handle, |_| {
            Ok(None)
        });
        let Ok(gpu) = pollster::block_on(gpu) else {
            eprintln!("skipped: no GPU for {backend:?}");
            return None;
        };
        let (scene, meta) = prepare(scene);
        let (env, lighting) = environment(&Sky::default(), None).unwrap();
        // The walls' shadows stay when they turn see-through; without them the pictures compare.
        let lighting = Lighting {
            shadows: false,
            ..lighting
        };
        let mut twin = Twin::new("test", &scene, &meta, None);
        let document = json!({ "see_through": [
            { "material": "concrete*", "amount": { "signal": "walls/near" } },
            { "select": { "parts": [3] }, "amount": { "signal": "walls/far" } },
        ] });
        twin.load_document(serde_json::from_value(document).unwrap());
        twin.collect_events = true;
        let mut stage = Stage::new(
            gpu.device,
            gpu.queue,
            &scene,
            &env,
            lighting,
            Vec::new(),
            "",
            twin,
            FORMAT,
            SIZE,
        )
        .unwrap();
        stage.orbit = Orbit::looking(Vec3::new(0.0, -12.0, 0.0), Vec3::ZERO, 50.0);
        let target = stage.device.create_texture(&wgpu::TextureDescriptor {
            label: Some("frame"),
            size: wgpu::Extent3d {
                width: SIZE.0,
                height: SIZE.1,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: FORMAT,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
        });
        Some(Self { stage, target })
    }

    fn frame(&mut self) {
        self.stage.render(&self.target.create_view(&Default::default()));
        self.stage.finish();
    }

    /// The picture with these see-through amounts, as RGBA rows.
    fn picture(&mut self, near: f64, far: f64) -> Vec<u8> {
        self.stage.twin.write([("walls/near", near), ("walls/far", far)], 1);
        self.frame();
        let row = SIZE.0 * 4;
        assert_eq!(row % wgpu::COPY_BYTES_PER_ROW_ALIGNMENT, 0);
        let device = &self.stage.device;
        let buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("readback"),
            size: (row * SIZE.1) as u64,
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        let mut encoder = device.create_command_encoder(&Default::default());
        encoder.copy_texture_to_buffer(
            self.target.as_image_copy(),
            wgpu::TexelCopyBufferInfo {
                buffer: &buffer,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(row),
                    rows_per_image: None,
                },
            },
            self.target.size(),
        );
        self.stage.queue.submit([encoder.finish()]);
        buffer.map_async(wgpu::MapMode::Read, .., |r| r.unwrap());
        device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
        buffer.get_mapped_range(..).unwrap().to_vec()
    }

    /// The part that a click in the middle hits.
    fn click(&mut self, near: f64) -> Option<u64> {
        self.stage.twin.write([("walls/near", near)], 1);
        self.stage.pointer_move(CENTER.0 as f64, CENTER.1 as f64);
        self.stage.pointer_down(Button::Left);
        self.stage.pointer_up(Button::Left);
        for _ in 0..60 {
            self.frame();
            std::thread::sleep(std::time::Duration::from_millis(8));
            let events = self.stage.twin.take_events();
            if let Some(e) = events.into_iter().find(|e| e.kind == "dt.part.click") {
                return e.data["part_id"].as_u64();
            }
        }
        panic!("no click event within 60 frames");
    }
}

fn pixel(picture: &[u8], (x, y): (u32, u32)) -> [u8; 3] {
    let i = ((y * SIZE.0 + x) * 4) as usize;
    [picture[i], picture[i + 1], picture[i + 2]]
}

/// Largest difference of a channel.
fn difference(a: &[u8], b: &[u8]) -> u8 {
    a.iter().zip(b).map(|(a, b)| a.abs_diff(*b)).max().unwrap()
}

fn walls_show_what_is_behind_them(backend: Backend) {
    let Some(mut shown) = Shown::new(backend, &room(true)) else {
        return;
    };
    let mut empty = Shown::new(backend, &room(false)).unwrap();
    let solid = shown.picture(0.0, 0.0);
    let half = shown.picture(0.5, 0.0);
    let open = shown.picture(1.0, 0.0);
    // Between the solid wall and no wall, on the machine and on the far wall beside it.
    for at in [CENTER, BESIDE] {
        let [s, h, o] = [&solid, &half, &open].map(|p| pixel(p, at));
        assert!(
            difference(&s, &o) > 30,
            "{at:?}: {s:?} and {o:?} are too alike to compare"
        );
        for c in 0..3 {
            let (lo, hi) = (s[c].min(o[c]), s[c].max(o[c]));
            assert!(
                (lo..=hi).contains(&h[c]),
                "{at:?}: {h:?} is not between {s:?} and {o:?}"
            );
        }
        assert!(
            difference(&h, &s) > 5 && difference(&h, &o) > 5,
            "{at:?}: {s:?} {h:?} {o:?}"
        );
    }
    // The machine hides a see-through far wall; beside it the far wall shows through the near one.
    let both = shown.picture(0.5, 0.5);
    let near_only = shown.picture(0.5, 1.0);
    assert_eq!(pixel(&both, CENTER), pixel(&near_only, CENTER));
    assert!(difference(&pixel(&both, BESIDE), &pixel(&near_only, BESIDE)) > 5);
    // Invisible walls leave the picture of a scene without them, and 0 brings them back.
    assert!(difference(&shown.picture(1.0, 1.0), &empty.picture(0.0, 0.0)) <= 1);
    assert!(difference(&shown.picture(0.0, 0.0), &solid) <= 1);
}

#[test]
fn walls_show_what_is_behind_them_on_webgpu() {
    walls_show_what_is_behind_them(Backend::WebGpu);
}

#[test]
fn walls_show_what_is_behind_them_on_the_webgl2_path() {
    walls_show_what_is_behind_them(Backend::WebGl);
}

#[test]
fn a_click_passes_through_a_see_through_wall() {
    for backend in [Backend::WebGpu, Backend::WebGl] {
        let Some(mut shown) = Shown::new(backend, &room(true)) else {
            continue;
        };
        assert_eq!(shown.click(0.0), Some(NEAR_WALL), "{backend:?}");
        assert_eq!(shown.click(0.1), Some(MACHINE), "{backend:?}");
        assert_eq!(shown.click(0.0), Some(NEAR_WALL), "{backend:?}");
    }
}
