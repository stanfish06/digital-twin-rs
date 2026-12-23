//! The viewer's frame and input logic, independent of the window: the winit app (`main.rs`) and the
//! browser embedding (`dt-web`) drive the same `Stage` with pointer, wheel and key input and call
//! `render` on the surface texture of each frame.

use crate::assets::{AssetFolder, Assets};
use crate::map::Goal;
use crate::sim::SimManager;
use crate::twin::Twin;
use anyhow::{Context, Result};
use dt_renderer::{Camera, EnvImage, Lighting, RenderScene, Renderer, Settings, Tier};
use dt_scenegen::View;
use glam::Vec3;

/// Scene facts stored next to the GPU arrays in the scene file.
pub struct Meta {
    pub views: Vec<View>,
    /// Mesh family of each mesh ("motor", "bolt", ...), for binding selectors.
    pub families: Vec<String>,
    /// Name of each mesh, for motion selectors; empty in older scene files.
    pub meshes: Vec<String>,
    /// Index of the instance each instance is mounted on, for motion; empty when no part has one.
    pub parents: Vec<Option<u32>>,
    /// Groups each instance is in, for selectors; empty in older scene files.
    pub groups: dt_data::GroupKeys,
}

pub fn parse_meta(v: &serde_json::Value) -> Result<Meta> {
    Ok(Meta {
        views: serde_json::from_value(v["views"].clone()).context("scene file has no views")?,
        families: serde_json::from_value(v["families"].clone()).context("scene file has no mesh families")?,
        meshes: serde_json::from_value(v["meshes"].clone()).unwrap_or_default(),
        parents: serde_json::from_value(v["parents"].clone()).unwrap_or_default(),
        groups: serde_json::from_value(v["groups"].clone()).unwrap_or_default(),
    })
}

/// Sun and environment settings for `environment`.
#[derive(Clone, Copy, Debug)]
pub struct Sky {
    /// Sun elevation and azimuth in degrees (azimuth from +X towards +Y).
    pub sun_elevation: f32,
    pub sun_azimuth: f32,
    /// Scale of the sun's illuminance; 0 turns it off.
    pub sun: f32,
    /// Scale of the environment's lighting and background.
    pub env_intensity: f32,
    /// Environment rotation about Z in degrees.
    pub env_yaw: f32,
    pub exposure: f32,
    /// Render the dark procedural cosmic sky behind the scene while keeping full PBR lighting.
    pub cosmic_background: bool,
}

impl Default for Sky {
    fn default() -> Self {
        Self {
            sun_elevation: 55.0,
            sun_azimuth: -38.0,
            sun: 1.0,
            env_intensity: 1.0,
            env_yaw: 0.0,
            exposure: 0.5,
            cosmic_background: false,
        }
    }
}

impl Sky {
    pub fn lighting(&self) -> Lighting {
        let (el, az) = (self.sun_elevation.to_radians(), self.sun_azimuth.to_radians());
        Lighting {
            sun_direction: Vec3::new(el.cos() * az.cos(), el.cos() * az.sin(), el.sin()),
            sun_illuminance: Vec3::new(6.0, 5.7, 5.2) * self.sun,
            env_intensity: self.env_intensity,
            background_intensity: self.env_intensity,
            cosmic_background: self.cosmic_background,
            exposure: self.exposure,
            ..Default::default()
        }
    }
}

/// The environment and the lighting that goes with it. A Radiance .hdr image gives up its sun,
/// which replaces the `sky` sun; without a sun in the image the sun is off. Without an image the
/// environment is a procedural clear sky.
pub fn environment(sky: &Sky, hdr: Option<&[u8]>) -> Result<(EnvImage, Lighting)> {
    let mut light = sky.lighting();
    let env = match hdr {
        Some(bytes) => {
            let mut env = EnvImage::from_hdr(bytes)?;
            env.yaw = sky.env_yaw.to_radians();
            match env.extract_sun(200.0) {
                Some((dir, e)) => {
                    log::info!("hdr sun: direction {dir:.2}, illuminance {e:.1}");
                    light.sun_direction = dir;
                    light.sun_illuminance = e * sky.sun;
                }
                None => light.sun_illuminance = Vec3::ZERO,
            }
            env
        }
        None => EnvImage::sky(light.sun_direction, 1024),
    };
    Ok((env, light))
}

/// Orbit camera around a target point.
#[derive(Clone, Copy, Debug)]
pub struct Orbit {
    pub target: Vec3,
    pub yaw: f32,
    pub pitch: f32,
    pub distance: f32,
    pub fov_y_deg: f32,
}

impl Orbit {
    pub fn from_view(v: &View) -> Self {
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

    pub fn camera(&self) -> Camera {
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

/// Seconds that the camera takes to fly somewhere.
const FLIGHT: f32 = 0.9;
/// Lowest pitch that a flight ends at, in radians, so that halls in front do not hide the goal.
const FLIGHT_PITCH: f32 = 0.45;

/// The camera on its way between two views.
#[derive(Clone, Copy, Debug)]
struct Flight {
    from: Orbit,
    to: Orbit,
    /// Share of the time that has passed.
    t: f32,
}

impl Flight {
    fn new(from: Orbit, goal: &Goal) -> Self {
        Self {
            from,
            to: from.at(goal),
            t: 0.0,
        }
    }

    fn step(&mut self, dt: f32) -> Orbit {
        self.t = (self.t + dt / FLIGHT).min(1.0);
        let s = self.t * self.t * (3.0 - 2.0 * self.t);
        let (a, b) = (self.from, self.to);
        Orbit {
            target: a.target.lerp(b.target, s),
            pitch: a.pitch + (b.pitch - a.pitch) * s,
            // Even steps in zoom.
            distance: a.distance * (b.distance / a.distance).powf(s),
            ..b
        }
    }
}

impl Orbit {
    /// The view of `goal` from the same side.
    pub fn at(&self, goal: &Goal) -> Self {
        let half = (self.fov_y_deg.to_radians() * 0.5).tan();
        Self {
            target: goal.to,
            pitch: self.pitch.max(FLIGHT_PITCH),
            distance: goal.radius.map_or(self.distance, |r| (1.2 * r / half).max(1.0)),
            ..*self
        }
    }
}

/// The UI panels as renderer overlays.
pub fn overlays(ui: &dt_ui::Ui) -> Vec<dt_renderer::Overlay<'_>> {
    ui.drawn()
        .into_iter()
        .map(|d| dt_renderer::Overlay {
            view: d.view,
            rect: d.placed.texture,
            depth: d.placed.depth,
            occluded_alpha: dt_ui::OCCLUDED_ALPHA,
            opacity: d.opacity,
            backdrop: d.backdrop.map(|b| dt_renderer::Backdrop {
                shape: b.shape,
                radius: b.radius,
                blur: b.blur,
                glass: b.glass.map(|g| dt_renderer::Glass {
                    bend: if g.lens {
                        dt_renderer::GlassBend::Lens
                    } else {
                        dt_renderer::GlassBend::Card
                    },
                    refraction: g.refraction,
                    depth: g.depth,
                    curve: g.curve,
                    dispersion: g.dispersion,
                    saturation: g.saturation,
                    tint: g.tint,
                    line: g.line,
                    line_width: g.line_width,
                    outline: g.outline,
                    outline_width: g.outline_width,
                    light: g.light,
                    shadow: g.shadow,
                    shadow_blur: g.shadow_blur,
                    shadow_offset: g.shadow_offset,
                }),
            }),
            sdf: d.sdf,
            surface: d.placed.surface.map(|s| dt_renderer::OverlaySurface {
                world: s.mode == dt_ui::SurfaceMode::World3d,
                bend_rad: s.bend_rad,
                curve_y_rad: s.curve_y_rad,
                pitch_rad: s.pitch_rad,
                yaw_rad: s.yaw_rad,
                metric_x: s.metric_x,
                metric_y: s.metric_y,
                cols: s.cols,
                rows: s.rows,
                world_mvp: s.world_mvp,
            }),
            glow: d.glow,
            glow_strength: d.glow_strength,
            dither: d.dither.map(|d| dt_renderer::OverlayDither {
                cell: d.cell,
                origin: d.origin,
                scene: d.scene.map(|t| (t.dark, t.light, t.levels)),
                reveal: d.reveal,
            }),
        })
        .collect()
}

/// The panels of `device`, or None on `Tier::WebGl2`, which cannot run the panel painter.
pub fn new_ui(device: &wgpu::Device) -> Result<Option<dt_ui::Ui>> {
    if Tier::of(device) == Tier::WebGl2 {
        log::warn!("WebGL2: UI panels are not drawn, their painter needs compute shaders");
        return Ok(None);
    }
    dt_ui::Ui::new(device).map(Some).map_err(anyhow::Error::msg)
}

/// Hands the open panels to `ui`, with their maps drawn as the main camera `cam` on a target of `size`
/// pixels needs them.
#[allow(clippy::too_many_arguments)]
pub fn show_panels(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    twin: &mut Twin,
    assets: &mut Assets,
    ui: &mut dt_ui::Ui,
    cam: &Camera,
    size: (u32, u32),
) {
    assets.maps.sync(device, queue, twin, ui, cam, cam.fov_x(size));
    twin.sync_panels(ui);
    assets.maps.draw(device, queue, ui);
}

/// Pointer buttons: left orbits and clicks, the others pan.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Button {
    Left,
    Right,
    Middle,
}

/// Renderer, panels, twin and camera with the input state of one view.
pub struct Stage {
    pub device: wgpu::Device,
    pub queue: wgpu::Queue,
    pub renderer: Renderer,
    /// None on `Tier::WebGl2`: the panel painter needs compute shaders.
    pub ui: Option<dt_ui::Ui>,
    pub twin: Twin,
    pub sims: SimManager,
    pub assets: Assets,
    pub orbit: Orbit,
    pub lighting: Lighting,
    pub views: Vec<View>,
    drag: Option<Button>,
    /// Panel and node of the map that the drag started on.
    drag_map: Option<(String, Vec<usize>)>,
    flight: Option<Flight>,
    cursor: Option<(f64, f64)>,
    /// Left-button press position, to tell a click from an orbit drag.
    press_at: Option<(f64, f64)>,
    click_at: Option<(u32, u32)>,
    hover_moved: bool,
    /// The pick in flight is a click (else a hover).
    picking_click: bool,
    /// A pick was requested and its result has not been taken yet.
    awaiting_pick: bool,
    clock: web_time::Instant,
    last_frame: web_time::Instant,
    /// Springs or fade-ins still move.
    animating: bool,
    /// Input or data changed since the last frame.
    dirty: bool,
}

/// The cursor, while it is still within 4 px of the press `from`: then a release is a click.
fn click(from: Option<(f64, f64)>, cursor: Option<(f64, f64)>) -> Option<(f64, f64)> {
    let ((x0, y0), (x, y)) = (from?, cursor?);
    ((x - x0).hypot(y - y0) < 4.0).then_some((x, y))
}

impl Stage {
    /// `format` is the view format of the target texture; `size` its pixel size.
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        device: wgpu::Device,
        queue: wgpu::Queue,
        scene: &RenderScene,
        env: &EnvImage,
        lighting: Lighting,
        views: Vec<View>,
        start: &str,
        twin: Twin,
        format: wgpu::TextureFormat,
        size: (u32, u32),
    ) -> Result<Self> {
        let orbit = views
            .iter()
            .find(|v| v.name == start)
            .or(views.first())
            .map(Orbit::from_view)
            .unwrap_or(Orbit {
                target: Vec3::ZERO,
                yaw: 0.5,
                pitch: 0.4,
                distance: 20.0,
                fov_y_deg: 50.0,
            });
        Renderer::check_scene(&device, scene)?;
        let renderer = Renderer::new(&device, &queue, scene, env, format, size, Settings::default());
        let ui = new_ui(&device)?;
        let sims = SimManager::new(scene);
        Ok(Self {
            device,
            queue,
            renderer,
            ui,
            twin,
            sims,
            assets: Assets::new(AssetFolder::None),
            orbit,
            lighting,
            views,
            drag: None,
            drag_map: None,
            flight: None,
            cursor: None,
            press_at: None,
            click_at: None,
            hover_moved: false,
            picking_click: false,
            awaiting_pick: false,
            clock: web_time::Instant::now(),
            last_frame: web_time::Instant::now(),
            animating: false,
            dirty: true,
        })
    }

    /// Sets where the document's scans, splats and maps are loaded from.
    pub fn set_asset_folder(&mut self, folder: AssetFolder) {
        self.assets = Assets::new(folder);
        self.dirty = true;
    }

    pub fn resize(&mut self, size: (u32, u32)) {
        if size.0 > 0 && size.1 > 0 {
            self.renderer.resize(&self.device, size);
            self.dirty = true;
        }
    }

    /// Device pixels per CSS or logical pixel.
    pub fn set_scale(&mut self, scale: f32) {
        if let Some(ui) = &mut self.ui {
            ui.set_scale(scale);
        }
    }

    /// Registers an additional fallback font (TTF/OTF bytes) for HUD text shaping.
    pub fn register_font(&mut self, data: std::sync::Arc<Vec<u8>>) {
        if let Some(ui) = &mut self.ui {
            ui.register_font(data);
        }
        self.dirty = true;
    }

    /// The panel under target pixel (x, y).
    fn hit(&self, x: f64, y: f64) -> Option<dt_ui::Hit> {
        self.ui.as_ref()?.hit(x as f32, y as f32)
    }

    /// Moves the camera to a named view; false when there is none.
    pub fn go_to(&mut self, name: &str) -> bool {
        match self.views.iter().find(|v| v.name == name) {
            Some(v) => {
                self.flight = None;
                self.orbit = Orbit::from_view(v);
                self.dirty = true;
                true
            }
            None => false,
        }
    }

    /// Turns the camera to the part with `part_id` from its current direction, at a distance that
    /// fits the part's bounding sphere 4 times over; false when no part has the id.
    pub fn focus(&mut self, part_id: u64) -> bool {
        let Some([x, y, z, r]) = self.twin.part_sphere(part_id) else {
            return false;
        };
        self.flight = None;
        self.orbit.target = Vec3::new(x, y, z);
        let half = (self.orbit.fov_y_deg.to_radians() * 0.5).tan();
        self.orbit.distance = (4.0 * r / half).max(1.0);
        self.dirty = true;
        true
    }

    /// Marks the frame stale after a change from outside (data, a document).
    pub fn touch(&mut self) {
        self.dirty = true;
    }

    /// Flies the camera to `goal`.
    pub fn fly_to(&mut self, goal: &Goal) {
        self.flight = Some(Flight::new(self.orbit, goal));
        self.dirty = true;
    }

    /// Pointer at target pixel (x, y): orbits or pans while a button is down, else hovers. A drag that
    /// started on a map turns or moves the map.
    pub fn pointer_move(&mut self, x: f64, y: f64) {
        let drag = self.drag.zip(self.cursor);
        if let (Some((b, (x0, y0))), Some((panel, path))) = (drag, &self.drag_map) {
            let (dx, dy) = ((x - x0) as f32, (y - y0) as f32);
            self.assets.maps.drag(panel, path, b, dx, dy);
            self.dirty = true;
        } else if let Some((b, (x0, y0))) = drag {
            self.flight = None;
            let (dx, dy) = ((x - x0) as f32, (y - y0) as f32);
            let o = &mut self.orbit;
            match b {
                Button::Left => {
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
            self.dirty = true;
        }
        self.cursor = Some((x, y));
        self.hover_moved = true;
    }

    pub fn pointer_leave(&mut self) {
        self.cursor = None;
        self.drag = None;
        self.drag_map = None;
        self.press_at = None;
        // Buttons drop their hover state.
        self.dirty = true;
    }

    pub fn pointer_down(&mut self, b: Button) {
        self.drag = Some(b);
        self.drag_map = self.pointed().and_then(|h| Some((h.key, h.map?.path)));
        if b == Button::Left {
            self.press_at = self.cursor;
            // Buttons show their pressed state.
            self.dirty = true;
        }
    }

    /// The panel under the pointer.
    fn pointed(&self) -> Option<dt_ui::Hit> {
        let (x, y) = self.cursor?;
        self.hit(x, y)
    }

    /// A left release within 4 px of its press is a click: on a panel button it presses the
    /// button, on a map it flies to what is there, elsewhere on a panel it does nothing, and on the
    /// scene it picks a part.
    pub fn pointer_up(&mut self, b: Button) {
        self.drag = None;
        self.drag_map = None;
        if b != Button::Left {
            return;
        }
        // Pressed buttons go back up, also when this is no click.
        self.dirty = true;
        if let Some((x, y)) = click(self.press_at.take(), self.cursor) {
            match self.hit(x, y) {
                Some(hit) => {
                    if let Some(path) = hit.button {
                        self.twin.press(&hit.key, &path);
                    } else if let Some(map) = hit.map
                        && let Some(goal) = self.assets.maps.click(&hit.key, &map, &mut self.twin)
                    {
                        self.fly_to(&goal);
                    }
                }
                None => self.click_at = Some((x as u32, y as u32)),
            }
        }
    }

    /// Wheel steps (positive zooms in), for the map under the pointer or else the scene.
    pub fn wheel(&mut self, steps: f32) {
        if let Some((panel, map)) = self.pointed().and_then(|h| Some((h.key, h.map?))) {
            self.assets.maps.wheel(&panel, &map, steps);
            self.dirty = true;
            return;
        }
        self.flight = None;
        self.orbit.distance = (self.orbit.distance * 0.88f32.powf(steps)).max(0.05);
        self.dirty = true;
    }

    /// Keys: 1 to 5 jump to the named views, d cycles debug views, l toggles shadows, [ and ]
    /// change exposure, Escape closes pop-up panels (and leaves debug views).
    pub fn key(&mut self, key: &str) {
        match key {
            "1" | "2" | "3" | "4" | "5" => {
                let i: usize = key.parse().unwrap_or(1);
                if let Some(v) = self.views.get(i - 1) {
                    self.flight = None;
                    self.orbit = Orbit::from_view(v);
                }
            }
            "d" => self.lighting.debug_view = (self.lighting.debug_view + 1) % 6,
            "l" => self.lighting.shadows = !self.lighting.shadows,
            "[" => self.lighting.exposure /= 1.25,
            "]" => self.lighting.exposure *= 1.25,
            "Escape" => {
                self.lighting.debug_view = 0;
                self.twin.key("Escape");
            }
            _ => {}
        }
        self.dirty = true;
    }

    /// Whether the next frame would differ: live data, moving dashes, animations, a pending pick
    /// or input since the last frame.
    pub fn wants_frame(&self) -> bool {
        self.dirty
            || self.twin.connected()
            || self.awaiting_pick
            || self.click_at.is_some()
            || self.hover_moved
            || self.animating
            || !self.twin.world.document.scene.is_empty()
            || self.twin.animating()
            || self.flight.is_some()
            || self.assets.loading()
            // The last frame lacked parts of a scan, which the next one requests.
            || self.renderer.scan_stats().wanted > 0
            || self.ui.as_ref().is_some_and(|ui| self.assets.maps.working(ui))
            || self.sims.has_active()
            || !self.twin.world.document.sim.is_empty()
    }

    /// Updates the twin and panels and renders the frame into `target` (a view of the surface
    /// texture in the format given to `new`). Call `finish` after presenting.
    pub fn render(&mut self, target: &wgpu::TextureView) {
        self.dirty = false;
        let now = web_time::Instant::now();
        let frame_dt = (now - self.last_frame).as_secs_f32().min(0.1);
        self.last_frame = now;
        if let Some(f) = &mut self.flight {
            self.orbit = f.step(frame_dt);
            if f.t >= 1.0 {
                self.flight = None;
            }
        }
        let cam = self.orbit.camera();
        // The pointer over a panel hovers no part.
        let hit = self.pointed();
        let over_panel = hit.is_some();
        if let Some(ui) = &mut self.ui {
            // A drag that leaves the click distance turns the camera and presses nothing.
            ui.set_pointer(hit.as_ref(), click(self.press_at, self.cursor).is_some());
        }
        let twin = &mut self.twin;
        twin.camera(&cam);
        twin.update();
        twin.upload(&mut self.renderer, &self.queue);
        twin.animate(&mut self.renderer, &self.queue, self.clock.elapsed().as_secs_f64());
        // A click takes the pick slot before a hover; a busy slot keeps the click for later.
        if let Some((x, y)) = self.click_at {
            if self.renderer.request_pick(&self.queue, x, y) {
                self.click_at = None;
                self.picking_click = true;
                self.awaiting_pick = true;
            }
        } else if self.hover_moved
            && self.drag.is_none()
            && !over_panel
            // A click that the renderer has to repeat goes first.
            && !(self.awaiting_pick && self.picking_click)
            && let Some((x, y)) = self.cursor
            && self.renderer.request_pick(&self.queue, x as u32, y as u32)
        {
            self.hover_moved = false;
            self.picking_click = false;
            self.awaiting_pick = true;
        }
        if over_panel || self.cursor.is_none() {
            self.hover_moved = false;
        }
        if self.drag.is_none() {
            let map = hit.as_ref().and_then(|h| Some((h.key.as_str(), h.map.as_ref()?)));
            self.assets.maps.hover(map);
        }
        self.animating = false;
        if let Some(ui) = &mut self.ui {
            let size = self.renderer.size();
            show_panels(&self.device, &self.queue, twin, &mut self.assets, ui, &cam, size);
            self.animating = ui.tick(frame_dt);
            ui.paint(&self.device, &self.queue);
        }
        let time = self.clock.elapsed().as_secs_f32();
        self.renderer.settings.time = time;
        twin.sync_scene(&mut self.renderer, &self.device, &self.queue, time);
        let sun = self.lighting.sun_direction;
        self.assets
            .sync(&self.device, &self.queue, &mut self.renderer, twin, sun);
        self.sims.sync(&self.device, twin, &mut self.assets);
        self.renderer.prepare(&self.queue, &cam, &self.lighting);
        if let Some(ui) = &mut self.ui {
            ui.place(self.renderer.view_proj(), cam.eye, self.renderer.size());
        }
        let mut enc = self.device.create_command_encoder(&Default::default());
        self.sims
            .step(&self.device, &self.queue, &mut enc, &mut self.renderer, twin, frame_dt);
        self.renderer.encode(&mut enc, target);
        if let Some(ui) = &self.ui {
            self.renderer
                .encode_overlays(&self.device, &self.queue, &mut enc, target, &overlays(ui));
        }
        self.queue.submit([enc.finish()]);
    }

    /// After the frame is presented: starts the pick readback and hands a finished pick to the twin.
    pub fn finish(&mut self) {
        self.renderer.after_submit();
        self.sims.after_submit(&self.device, &mut self.twin);
        // Completes buffer maps natively and on WebGL2; WebGPU in a browser completes them itself.
        let _ = self.device.poll(wgpu::PollType::Poll);
        if let Some(p) = self.renderer.take_pick() {
            self.awaiting_pick = false;
            self.twin.on_pick(p, self.picking_click);
            if self.picking_click {
                self.assets.click(&p, &mut self.twin);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_flight_ends_with_the_whole_goal_in_view() {
        let from = Orbit {
            target: Vec3::new(5.0, 0.0, 1.0),
            yaw: 0.3,
            pitch: 0.1,
            distance: 4.0,
            fov_y_deg: 50.0,
        };
        let goal = Goal {
            to: Vec3::new(80.0, 40.0, 3.0),
            radius: Some(12.0),
        };
        let mut f = Flight::new(from, &goal);
        let mut last = from.target.distance(goal.to);
        while f.t < 1.0 {
            let o = f.step(1.0 / 60.0);
            let left = o.target.distance(goal.to);
            assert!(left <= last && o.yaw == from.yaw);
            last = left;
        }
        let end = f.step(1.0);
        assert_eq!(end.target, goal.to);
        // A ball of that radius fits between the edges of the picture.
        let reach = 25f32.to_radians().sin() * end.distance;
        assert!(reach > 12.0 && reach < 16.0, "{reach}");
        // Without a size the camera keeps its distance.
        let near = Goal { radius: None, ..goal };
        assert_eq!(from.at(&near).distance, from.distance);
    }
}
