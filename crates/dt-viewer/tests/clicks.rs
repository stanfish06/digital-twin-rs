//! Clicks on live shapes, through the `Stage` that the window and the browser use.

use dt_data::{LayerChange, Shape};
use dt_viewer::{Button, Sky, Stage, Twin, environment, prepare, request_device};
use glam::Vec3;
use serde_json::json;

const SIZE: (u32, u32) = (320, 200);
const FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba8UnormSrgb;
/// Above the hall, where nothing else is.
const AT: Vec3 = Vec3::new(0.0, 0.0, 200.0);

/// A shape that changes in every frame outdates each pick on it unless the viewer waits for the answer.
#[test]
fn a_click_finds_a_shape_that_changes_in_every_frame() {
    let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle());
    let Ok((device, queue)) = pollster::block_on(request_device(&instance, None)) else {
        eprintln!("skipped: no GPU");
        return;
    };
    let factory = dt_scenegen::factory(&dt_scenegen::FactoryParams {
        parts: 1_000,
        ..Default::default()
    });
    let (scene, meta) = prepare(&factory);
    let (env, lighting) = environment(&Sky::default(), None).unwrap();
    let twin = Twin::new("test", &scene, &meta, None);
    let mut stage = Stage::new(
        device, queue, &scene, &env, lighting, meta.views, "", twin, FORMAT, SIZE,
    )
    .unwrap();
    (stage.orbit.target, stage.orbit.distance) = (AT, 5.0);
    stage.twin.collect_events = true;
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
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
        view_formats: &[],
    });
    let view = target.create_view(&Default::default());
    let mut clicked = None;
    for frame in 0..60 {
        let radius = 1.0 + 0.01 * (frame % 10) as f32;
        let ball = json!({ "id": "ball", "at": AT.to_array(), "form": { "sphere": { "radius": radius } } });
        stage.twin.receive_layers(vec![LayerChange {
            layer: "test".into(),
            set: vec![Shape::from_value(ball).unwrap()],
            ..Default::default()
        }]);
        if frame == 5 {
            stage.pointer_move(SIZE.0 as f64 / 2.0, SIZE.1 as f64 / 2.0);
            stage.pointer_down(Button::Left);
            stage.pointer_up(Button::Left);
        }
        stage.render(&view);
        stage.finish();
        // About the time between two frames of a window, so that readbacks land.
        std::thread::sleep(std::time::Duration::from_millis(8));
        let events = stage.twin.take_events();
        if let Some(e) = events.into_iter().find(|e| e.kind == "dt.layer.click") {
            clicked = Some((frame, e.data));
            break;
        }
    }
    let (frame, data) = clicked.expect("a click event within 60 frames");
    assert_eq!((&data["layer"], &data["shape"]), (&json!("test"), &json!("ball")));
    assert!(frame < 20, "answered in frame {frame}");
}
