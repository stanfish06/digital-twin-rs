//! Offscreen rendering for `POST /v1/snapshots` (record D34). One thread owns the GPU device, a
//! renderer over the factory scene and a `Twin` fed from the hub's signals and document, and
//! renders queued shots one at a time.

use anyhow::Result;
use dt_api::server::Hub;
use dt_api::snapshot::{Aim, CameraSpec, Image, Others, Shot, ShotError, ShotQueue, Status, ViewInfo};
use dt_data::{Document, LayersSeen};
use dt_renderer::{Camera, InstanceStyle, Lighting, RenderScene, Renderer, STATE_HIDDEN, STATE_HIGHLIGHT, Settings};
use dt_scenegen::View;
use dt_viewer::camera::resolve;
use dt_viewer::{LayerManager, Meta, Orbit, Twin};
use glam::{Mat4, Vec3};
use std::collections::HashMap;
use std::sync::mpsc::RecvTimeoutError;
use std::time::{Duration, Instant};

/// How often signals and the document are copied while no shot waits, so chart history and
/// integrated motions keep up between shots.
const IDLE_SYNC: Duration = Duration::from_millis(100);
/// Color of faded parts: pale grey, 85% over the material.
const FADE: u32 = u32::from_le_bytes([0xE4, 0xE6, 0xEA, 0xD9]);
const FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba8UnormSrgb;
/// The renderer's near plane, for fitting cameras.
const NEAR: f32 = 0.05;

/// The generated scene as the render thread needs it.
pub struct Prepared {
    scene: RenderScene,
    meta: Meta,
    /// Mesh-space box of each mesh: min, max.
    mesh_boxes: Vec<(Vec3, Vec3)>,
    /// Mesh of each instance.
    instance_mesh: Vec<u32>,
}

impl Prepared {
    pub fn new(scene: &dt_scenegen::Scene) -> Self {
        let (render, meta) = dt_viewer::prepare(scene);
        let mesh_boxes = scene
            .meshes
            .iter()
            .map(|m| {
                m.positions.iter().fold((Vec3::MAX, Vec3::MIN), |(lo, hi), &p| {
                    (lo.min(p.into()), hi.max(p.into()))
                })
            })
            .collect();
        Self {
            instance_mesh: scene.instances.iter().map(|i| i.mesh).collect(),
            scene: render,
            meta,
            mesh_boxes,
        }
    }

    /// The named views as `GET /v1/snapshots` lists them.
    pub fn views(&self) -> Vec<ViewInfo> {
        self.meta
            .views
            .iter()
            .map(|v| {
                let (eye, target) = v.pose(0.0);
                ViewInfo {
                    name: v.name.clone(),
                    camera: CameraSpec {
                        eye: eye.to_array(),
                        target: target.to_array(),
                        fov_y_deg: v.fov_y_deg,
                    },
                }
            })
            .collect()
    }
}

/// Starts the render thread; it sets `Ready` once the scene is on the GPU, or `Failed`.
pub fn spawn(hub: Hub, prepared: Prepared, queue: ShotQueue) {
    let run = move || {
        let t = Instant::now();
        let mut r = match Render::new(hub, prepared) {
            Ok(r) => r,
            Err(e) => {
                log::error!("renderer: {e:#}");
                queue.set_status(Status::Failed(format!("{e:#}")));
                return;
            }
        };
        log::info!("renderer ready in {:.0} ms", t.elapsed().as_secs_f64() * 1e3);
        queue.set_status(Status::Ready);
        loop {
            match queue.jobs.recv_timeout(IDLE_SYNC) {
                Ok(job) => {
                    let _ = job.reply.send(r.shoot(&job.shot));
                }
                Err(RecvTimeoutError::Timeout) => r.sync(),
                Err(RecvTimeoutError::Disconnected) => return,
            }
        }
    };
    std::thread::Builder::new()
        .name("render".into())
        .spawn(run)
        .expect("spawn the render thread");
}

struct Render {
    hub: Hub,
    document: tokio::sync::watch::Receiver<Document>,
    device: wgpu::Device,
    queue: wgpu::Queue,
    renderer: Renderer,
    ui: dt_ui::Ui,
    twin: Twin,
    layers: LayerManager,
    /// Live layers copied from the hub so far.
    layers_seen: LayersSeen,
    light: Lighting,
    views: Vec<View>,
    instance_of: HashMap<u64, usize>,
    mesh_boxes: Vec<(Vec3, Vec3)>,
    instance_mesh: Vec<u32>,
    /// The shot texture, kept while the size stays.
    target: Option<wgpu::Texture>,
    /// Hub catalog entries and store epoch copied so far.
    catalog_seen: usize,
    epoch: u64,
    clock: Instant,
}

impl Render {
    fn new(hub: Hub, p: Prepared) -> Result<Self> {
        let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle());
        let (device, queue) = pollster::block_on(dt_viewer::request_device(&instance, None))?;
        let (env, light) = dt_viewer::environment(&dt_viewer::Sky::default(), None)?;
        let renderer = Renderer::new(
            &device,
            &queue,
            &p.scene,
            &env,
            FORMAT,
            (1280, 720),
            Settings::default(),
        );
        let ui = dt_ui::Ui::new(&device).map_err(anyhow::Error::msg)?;
        let twin = Twin::new("runtime", &p.scene, &p.meta, None);
        let instance_of = p
            .scene
            .instances
            .iter()
            .enumerate()
            .map(|(k, i)| (i.part_lo as u64 | (i.part_hi as u64) << 32, k))
            .collect();
        let mut document = hub.subscribe_document();
        document.mark_changed();
        let mut r = Self {
            hub,
            document,
            device,
            queue,
            renderer,
            ui,
            twin,
            layers: LayerManager::default(),
            layers_seen: LayersSeen::default(),
            light,
            views: p.meta.views,
            instance_of,
            mesh_boxes: p.mesh_boxes,
            instance_mesh: p.instance_mesh,
            target: None,
            catalog_seen: 0,
            epoch: 0,
            clock: Instant::now(),
        };
        r.sync();
        Ok(r)
    }

    /// Copies a new document, layer changes, catalog additions and samples written since the last copy, applies
    /// them to instance states, and advances motions. Idle syncs every IDLE_SYNC keep integrated
    /// motions (belt rollers) stepping at that interval, so a shot's poses do not depend on how
    /// long ago the previous shot was.
    fn sync(&mut self) {
        if self.document.has_changed().unwrap_or(false) {
            let d = self.document.borrow_and_update().clone();
            self.twin.load_document(d);
        }
        let c = self.hub.changes(self.catalog_seen, self.epoch);
        self.catalog_seen = c.catalog_len;
        self.epoch = c.epoch;
        self.twin.receive_layers(self.hub.layer_changes(&mut self.layers_seen));
        self.twin.receive_catalog(c.added);
        self.twin.receive_batch(c.samples);
        self.twin.update();
        let time = self.clock.elapsed().as_secs_f64();
        self.twin.animate(&mut self.renderer, &self.queue, time);
    }

    fn shoot(&mut self, shot: &Shot) -> Result<Image, ShotError> {
        let t0 = Instant::now();
        self.sync();
        let subject: Option<Vec<usize>> = shot
            .subject
            .as_ref()
            .map(|ids| ids.iter().filter_map(|id| self.instance_of.get(id).copied()).collect());
        self.restyle(subject.as_deref(), shot.others, shot.highlight);
        let (w, h) = (shot.width, shot.height);
        let cam = self.aim(&shot.aim, subject.as_deref(), w, h)?;
        if self.renderer.size() != (w, h) {
            self.renderer.resize(&self.device, (w, h));
        }
        if self.target.as_ref().is_none_or(|t| (t.width(), t.height()) != (w, h)) {
            self.target = Some(self.device.create_texture(&wgpu::TextureDescriptor {
                label: Some("snapshot"),
                size: wgpu::Extent3d {
                    width: w,
                    height: h,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: FORMAT,
                usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
                view_formats: &[],
            }));
        }
        let tex = self.target.as_ref().expect("snapshot texture");
        let view = tex.create_view(&Default::default());
        // A validation error fails the shot instead of returning a blank image.
        let scope = self.device.push_error_scope(wgpu::ErrorFilter::Validation);
        let seconds = self.clock.elapsed().as_secs_f32();
        self.renderer.settings.time = seconds;
        if shot.overlays {
            self.twin.sync_panels(&mut self.ui);
            // Settle springs and fade-ins so panels show their final values.
            self.ui.tick(10.0);
            self.ui.paint(&self.device, &self.queue);
            self.twin
                .sync_scene(&mut self.renderer, &self.device, &self.queue, seconds);
        } else {
            self.renderer.set_paths(&self.device, &self.queue, &[]);
        }
        // Every shape is in the picture, however long its splats take.
        let sun = self.light.sun_direction;
        self.layers.sync(&self.device, &self.queue, &self.twin, sun, usize::MAX);
        let shapes = self.layers.draw().filter(|_| shot.overlays);
        self.renderer.set_splats(&self.device, shapes.as_slice());
        self.renderer.prepare(&self.queue, &cam, &self.light);
        let view_proj = self.renderer.view_proj();
        if shot.overlays {
            self.ui.place(view_proj, cam.eye, (w, h));
        }
        let row_pitch = (w * 4).next_multiple_of(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT);
        let buffer = self.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("snapshot readback"),
            size: row_pitch as u64 * h as u64,
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        let mut enc = self.device.create_command_encoder(&Default::default());
        self.renderer.encode(&mut enc, &view);
        if shot.overlays {
            self.renderer.encode_overlays(
                &self.device,
                &self.queue,
                &mut enc,
                &view,
                &dt_viewer::overlays(&self.ui),
            );
        }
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
        self.queue.submit([enc.finish()]);
        let rgba = read(&self.device, &buffer, row_pitch, w, h).map_err(|e| ShotError::Render(format!("{e:#}")))?;
        if let Some(e) = pollster::block_on(scope.pop()) {
            return Err(ShotError::Render(format!("GPU validation error: {e}")));
        }
        let png = encode_png(&rgba, w, h).map_err(|e| ShotError::Render(format!("{e:#}")))?;
        let subject_rect = subject.as_deref().and_then(|s| self.rect(view_proj, s, w, h));
        Ok(Image {
            png,
            camera: CameraSpec {
                eye: cam.eye.to_array(),
                target: cam.target.to_array(),
                fov_y_deg: cam.fov_y_deg,
            },
            subject_rect,
            epoch: self.epoch,
            render_ms: t0.elapsed().as_secs_f64() * 1e3,
        })
    }

    /// Writes every instance's style: its bindings' style, with the subject highlighted and the
    /// other parts faded or hidden as the shot asks. Without a subject, the bindings' style.
    fn restyle(&mut self, subject: Option<&[usize]>, others: Others, highlight: bool) {
        let n = self.instance_mesh.len();
        let mut inside = vec![subject.is_none(); n];
        for &i in subject.unwrap_or(&[]) {
            inside[i] = true;
        }
        let styles: Vec<InstanceStyle> = (0..n)
            .map(|i| {
                let mut s = self.twin.style(i);
                if subject.is_none() {
                    return s;
                }
                match (inside[i], others) {
                    (true, _) if highlight => s.flags |= STATE_HIGHLIGHT,
                    (true, _) | (false, Others::Show) => {}
                    (false, Others::Fade) => {
                        s = InstanceStyle {
                            color: FADE,
                            flags: s.flags & STATE_HIDDEN,
                            ..Default::default()
                        }
                    }
                    (false, Others::Hide) => s.flags |= STATE_HIDDEN,
                }
                s
            })
            .collect();
        self.renderer.set_styles(&self.queue, 0, &styles);
    }

    /// Corners of instance `i`'s mesh box at its current pose.
    fn corners(&self, i: usize) -> [Vec3; 8] {
        let (lo, hi) = self.mesh_boxes[self.instance_mesh[i] as usize];
        let pose = self.twin.world.poses[i];
        std::array::from_fn(|k| {
            let p = Vec3::new(
                if k & 1 == 0 { lo.x } else { hi.x },
                if k & 2 == 0 { lo.y } else { hi.y },
                if k & 4 == 0 { lo.z } else { hi.z },
            );
            pose.transform_point3(p)
        })
    }

    fn aim(&self, aim: &Aim, subject: Option<&[usize]>, w: u32, h: u32) -> Result<Camera, ShotError> {
        Ok(match aim {
            Aim::View(name) => {
                if self.twin.world.document.views.iter().any(|v| v.name == *name) {
                    let now = self.views.first().map(Orbit::from_view);
                    return now
                        .and_then(|now| {
                            let named = dt_data::CameraSpec::Named(name.clone());
                            resolve(&named, &now, &self.twin, &self.views)
                        })
                        .map(|o| o.camera())
                        .ok_or_else(|| ShotError::NoView(name.clone()));
                }
                let v = self
                    .views
                    .iter()
                    .find(|v| v.name == *name)
                    .ok_or_else(|| ShotError::NoView(name.clone()))?;
                let (eye, target) = v.pose(0.0);
                Camera {
                    eye,
                    target,
                    fov_y_deg: v.fov_y_deg,
                }
            }
            Aim::Camera(c) => Camera {
                eye: c.eye.into(),
                target: c.target.into(),
                fov_y_deg: c.fov_y_deg,
            },
            &Aim::Fit {
                yaw_deg,
                pitch_deg,
                fov_y_deg,
                margin,
            } => {
                let parts = subject.unwrap_or(&[]);
                if parts.is_empty() {
                    return Err(ShotError::EmptySubject);
                }
                // Camera basis for the asked direction; the eye looks along `forward`.
                let (yaw, pitch) = (yaw_deg.to_radians(), pitch_deg.to_radians());
                let forward = -Vec3::new(pitch.cos() * yaw.cos(), pitch.cos() * yaw.sin(), pitch.sin());
                let right = forward.cross(Vec3::Z).normalize();
                let up = right.cross(forward);
                // A corner (x, y, z) in that basis is on screen within 1 / margin of the image when
                // |x - ex| <= kx (z - ez) and |y - ey| <= ky (z - ez) for the eye (ex, ey, ez). The
                // eye nearest the parts that keeps every corner inside is exact: each side's
                // tightest corner fixes one line, and the eye sits where the stricter axis puts it.
                let tan_y = (fov_y_deg * 0.5).to_radians().tan();
                let (kx, ky) = (tan_y * w as f32 / h as f32 / margin, tan_y / margin);
                let pts: Vec<Vec3> = parts
                    .iter()
                    .flat_map(|&i| self.corners(i))
                    .map(|p| Vec3::new(p.dot(right), p.dot(up), p.dot(forward)))
                    .collect();
                let (mut r, mut l, mut t, mut b, mut near) = (f32::MIN, f32::MIN, f32::MIN, f32::MIN, f32::MAX);
                for p in &pts {
                    r = r.max(p.x - kx * p.z);
                    l = l.max(-p.x - kx * p.z);
                    t = t.max(p.y - ky * p.z);
                    b = b.max(-p.y - ky * p.z);
                    near = near.min(p.z);
                }
                let ez = (-(r + l) / (2.0 * kx))
                    .min(-(t + b) / (2.0 * ky))
                    .min(near - 4.0 * NEAR);
                // On the axis that did not set the distance the eye may slide; center the
                // projected corners there.
                let ex = centered(&pts, 0, (r + kx * ez, -l - kx * ez), ez);
                let ey = centered(&pts, 1, (t + ky * ez, -b - ky * ez), ez);
                let eye = right * ex + up * ey + forward * ez;
                Camera {
                    eye,
                    target: eye + forward * (near - ez).max(1.0),
                    fov_y_deg,
                }
            }
        })
    }

    /// Pixel rectangle of the subject's posed mesh boxes, clipped to the image. A box corner
    /// behind the camera makes the rectangle the whole image.
    fn rect(&self, view_proj: Mat4, subject: &[usize], w: u32, h: u32) -> Option<[u32; 4]> {
        let (fw, fh) = (w as f32, h as f32);
        let (mut lo, mut hi) = ((f32::MAX, f32::MAX), (f32::MIN, f32::MIN));
        for &i in subject {
            for p in self.corners(i) {
                let c = view_proj * p.extend(1.0);
                if c.w <= 1e-6 {
                    lo = (0.0, 0.0);
                    hi = (fw, fh);
                    continue;
                }
                let x = (c.x / c.w * 0.5 + 0.5) * fw;
                let y = (0.5 - c.y / c.w * 0.5) * fh;
                lo = (lo.0.min(x), lo.1.min(y));
                hi = (hi.0.max(x), hi.1.max(y));
            }
        }
        let (x0, y0) = (lo.0.clamp(0.0, fw).floor(), lo.1.clamp(0.0, fh).floor());
        let (x1, y1) = (hi.0.clamp(0.0, fw).ceil(), hi.1.clamp(0.0, fh).ceil());
        (x1 > x0 && y1 > y0).then_some([x0 as u32, y0 as u32, x1 as u32, y1 as u32])
    }
}

/// The eye coordinate on `axis` (0: right, 1: up) within `range` at which the corners `pts`
/// (camera basis, depth in z) reach equally far to both sides of the image, by bisection.
fn centered(pts: &[Vec3], axis: usize, range: (f32, f32), ez: f32) -> f32 {
    let (mut lo, mut hi) = (range.0.min(range.1), range.0.max(range.1));
    for _ in 0..24 {
        let mid = 0.5 * (lo + hi);
        let (mut most, mut least) = (f32::MIN, f32::MAX);
        for p in pts {
            let s = (p[axis] - mid) / (p.z - ez);
            most = most.max(s);
            least = least.min(s);
        }
        // Corners reach further to the positive side: move the eye that way.
        if most + least > 0.0 {
            lo = mid;
        } else {
            hi = mid;
        }
    }
    0.5 * (lo + hi)
}

/// Maps the readback buffer and returns tightly packed RGBA rows.
fn read(device: &wgpu::Device, buffer: &wgpu::Buffer, row_pitch: u32, w: u32, h: u32) -> Result<Vec<u8>> {
    let (tx, rx) = std::sync::mpsc::channel();
    buffer.map_async(wgpu::MapMode::Read, .., move |r| {
        let _ = tx.send(r);
    });
    device.poll(wgpu::PollType::wait_indefinitely())?;
    rx.recv()??;
    let mut rgba = Vec::with_capacity((w * h * 4) as usize);
    {
        let data = buffer.get_mapped_range(..)?;
        for row in data.chunks(row_pitch as usize).take(h as usize) {
            rgba.extend_from_slice(&row[..(w * 4) as usize]);
        }
    }
    buffer.unmap();
    Ok(rgba)
}

fn encode_png(rgba: &[u8], w: u32, h: u32) -> Result<Vec<u8>> {
    let mut out = Vec::new();
    let mut e = png::Encoder::new(&mut out, w, h);
    e.set_color(png::ColorType::Rgba);
    e.set_depth(png::BitDepth::Eight);
    e.set_compression(png::Compression::Fast);
    e.write_header()?.write_image_data(rgba)?;
    Ok(out)
}
