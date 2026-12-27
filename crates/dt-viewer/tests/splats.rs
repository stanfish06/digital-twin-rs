//! Trained splats (record D9) through the `Stage` that the window and the browser use: the order they
//! are blended in is kept while the view stays the same, and made again when it changes.

use dt_renderer::Lighting;
use dt_scenegen::geom::cuboid;
use dt_scenegen::{Instance, Scene, Surface, color};
use dt_viewer::{AssetFolder, Backend, Gpu, Orbit, Sky, Stage, Twin, environment, prepare};
use glam::{Affine3A, Vec3};
use serde_json::json;
use std::io::Write;

const SIZE: (u32, u32) = (320, 200);
const FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba8UnormSrgb;

/// A red and a blue splat 2 m apart along Y, each 0.5 m wide and a little higher.
fn write_splats(path: &std::path::Path) {
    let mut f = std::fs::File::create(path).unwrap();
    write!(f, "ply\nformat binary_little_endian 1.0\nelement vertex 2\n").unwrap();
    for name in [
        "x", "y", "z", "f_dc_0", "f_dc_1", "f_dc_2", "opacity", "scale_0", "scale_1", "scale_2", "rot_0", "rot_1",
        "rot_2", "rot_3",
    ] {
        writeln!(f, "property float {name}").unwrap();
    }
    writeln!(f, "end_header").unwrap();
    let size = 0.5f32.ln();
    for (y, [r, g, b]) in [(-1.0, [1.7, -1.7, -1.7]), (1.0, [-1.7, -1.7, 1.7])] {
        for v in [0.0, y, 0.0, r, g, b, 4.0, size, size, size + 0.1, 1.0, 0.0, 0.0, 0.0] {
            f.write_all(&f32::to_le_bytes(v)).unwrap();
        }
    }
}

fn target(device: &wgpu::Device, (width, height): (u32, u32)) -> wgpu::Texture {
    device.create_texture(&wgpu::TextureDescriptor {
        label: Some("frame"),
        size: wgpu::Extent3d {
            width,
            height,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: FORMAT,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
        view_formats: &[],
    })
}

/// The color in the middle of a new frame.
fn middle(stage: &mut Stage, size: (u32, u32)) -> [u8; 3] {
    let target = target(&stage.device, size);
    stage.render(&target.create_view(&Default::default()));
    stage.finish();
    let buffer = stage.device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("readback"),
        size: 256,
        usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });
    let mut encoder = stage.device.create_command_encoder(&Default::default());
    let mut from = target.as_image_copy();
    from.origin = wgpu::Origin3d {
        x: size.0 / 2,
        y: size.1 / 2,
        z: 0,
    };
    encoder.copy_texture_to_buffer(
        from,
        wgpu::TexelCopyBufferInfo {
            buffer: &buffer,
            layout: wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(256),
                rows_per_image: None,
            },
        },
        wgpu::Extent3d {
            width: 1,
            height: 1,
            depth_or_array_layers: 1,
        },
    );
    stage.queue.submit([encoder.finish()]);
    buffer.map_async(wgpu::MapMode::Read, .., |r| r.unwrap());
    stage.device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
    let bytes = buffer.get_mapped_range(..).unwrap();
    [bytes[0], bytes[1], bytes[2]]
}

fn red([r, _, b]: [u8; 3]) -> bool {
    r > 120 && b < 80
}

fn blue([r, _, b]: [u8; 3]) -> bool {
    b > 120 && r < 80
}

#[test]
fn the_nearest_splat_is_in_front_after_the_view_or_the_splats_change() {
    let gpu = Gpu::open(
        Backend::WebGpu,
        wgpu::InstanceDescriptor::new_without_display_handle,
        |_| Ok(None),
    );
    let Ok(gpu) = pollster::block_on(gpu) else {
        eprintln!("skipped: no GPU");
        return;
    };
    let folder = std::env::temp_dir().join(format!("dt-viewer-{}-splats", std::process::id()));
    std::fs::create_dir_all(&folder).unwrap();
    write_splats(&folder.join("two.ply"));
    let mut mesh = cuboid(Vec3::splat(0.1));
    mesh.name = "machine_0".into();
    let scene = Scene {
        meshes: vec![mesh],
        instances: vec![Instance {
            transform: Affine3A::from_translation(Vec3::new(40.0, 0.0, 0.0)),
            mesh: 0,
            color: color::ORANGE,
            surface: Surface::Paint,
            part_id: 1,
            parent: None,
        }],
        names: vec![String::new()],
        part_properties: vec![0],
        property_sets: vec![Default::default()],
        groups: Vec::new(),
        bounds: (Vec3::splat(-10.0), Vec3::splat(10.0)),
        views: Vec::new(),
    };
    let (scene, meta) = prepare(&scene);
    let (env, lighting) = environment(&Sky::default(), None).unwrap();
    let lighting = Lighting {
        shadows: false,
        ..lighting
    };
    let mut twin = Twin::new("test", &scene, &meta, None);
    let document = |yaw: f64| {
        let splats = json!({ "splats": [{ "id": "two", "source": "two.ply", "up": "z", "yaw": yaw }] });
        serde_json::from_value(splats).unwrap()
    };
    twin.load_document(document(0.0));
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
    stage.set_asset_folder(AssetFolder::Dir(folder.clone()));
    let from = |y: f32| Orbit::looking(Vec3::new(0.0, y, 0.0), Vec3::ZERO, 50.0);
    stage.orbit = from(-6.0);
    // The file loads on a thread of its own.
    let loaded = (0..200).any(|_| {
        std::thread::sleep(std::time::Duration::from_millis(10));
        red(middle(&mut stage, SIZE))
    });
    std::fs::remove_dir_all(&folder).unwrap();
    assert!(loaded, "the red splat never showed");
    let first = middle(&mut stage, SIZE);
    for _ in 0..3 {
        assert_eq!(middle(&mut stage, SIZE), first, "the same view");
    }
    stage.orbit = from(6.0);
    let behind = middle(&mut stage, SIZE);
    assert!(blue(behind), "from the other side: {behind:?}");
    stage.orbit = from(-6.0);
    assert_eq!(middle(&mut stage, SIZE), first, "back again");
    stage.twin.load_document(document(180.0));
    let turned = middle(&mut stage, SIZE);
    assert!(blue(turned), "splats turned around: {turned:?}");
    let small = (160, 100);
    stage.resize(small);
    let resized = middle(&mut stage, small);
    assert!(blue(resized), "after a new size: {resized:?}");
}
