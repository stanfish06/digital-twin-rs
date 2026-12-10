//! Retained UI panels drawn over the 3D view (record D10 in `docs/design.md`).
//!
//! A panel is a title and rows of (label, value) or buttons. `Ui::show` sets a panel's content;
//! `Ui::paint` lays out text with parley and paints changed panels with vello into their own
//! textures; `Ui::place` positions them for the frame: world panels next to a point in the scene,
//! at constant pixel size up to `FULL_SIZE_DISTANCE` and smaller beyond, HUD panels at a screen
//! corner. The app draws the textures with `dt_renderer::Renderer::encode_overlays`. This crate
//! does not depend on the renderer or the data layer.

use glam::{Mat4, Vec3, Vec4};
use parley::fontique::{Blob, Collection, CollectionOptions, SourceCache};
use parley::{FontContext, FontFamily, FontWeight, Layout, LayoutContext, PositionedLayoutItem, StyleProperty};
use serde::Serialize;
use vello::kurbo::{Affine, RoundedRect};
use vello::peniko::{Color, Fill};

const REGULAR: &[u8] = include_bytes!("../fonts/Geist-Regular.ttf");
const SEMIBOLD: &[u8] = include_bytes!("../fonts/Geist-SemiBold.ttf");
const FAMILY: &str = "Geist";

type Text = Layout<[u8; 4]>;

/// World panels keep their pixel size up to this camera distance, in meters, and shrink beyond.
pub const FULL_SIZE_DISTANCE: f32 = 12.0;
/// Smallest world panel scale.
pub const MIN_SCALE: f32 = 0.5;
/// Opacity of the part of a world panel that scene geometry hides.
pub const OCCLUDED_ALPHA: f32 = 0.25;

/// Panel look, in logical pixels.
#[derive(Clone, Debug)]
pub struct Style {
    pub padding: f32,
    pub radius: f32,
    pub min_width: f32,
    pub column_gap: f32,
    pub title_size: f32,
    pub text_size: f32,
    pub row_height: f32,
    pub button_height: f32,
    /// Gap between a world panel and its anchor, and between a HUD panel and the screen edge.
    pub offset: f32,
    pub background: [u8; 4],
    pub title: [u8; 4],
    pub label: [u8; 4],
    pub value: [u8; 4],
    pub button: [u8; 4],
    pub button_text: [u8; 4],
}

impl Default for Style {
    fn default() -> Self {
        Self {
            padding: 12.0,
            radius: 8.0,
            min_width: 180.0,
            column_gap: 24.0,
            title_size: 14.0,
            text_size: 13.0,
            row_height: 22.0,
            button_height: 26.0,
            offset: 16.0,
            background: [18, 20, 24, 225],
            title: [242, 244, 247, 255],
            label: [160, 166, 175, 255],
            value: [235, 238, 242, 255],
            button: [0x00, 0x72, 0xBD, 255],
            button_text: [255, 255, 255, 255],
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct Content {
    pub title: String,
    pub rows: Vec<Row>,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Row {
    pub label: String,
    pub value: String,
    /// sRGB color of the value text.
    pub color: Option<[u8; 4]>,
    /// A button that shows `label`; `Ui::hit` reports its row index.
    pub button: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum Corner {
    TopLeft,
    TopRight,
    BottomLeft,
    BottomRight,
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Anchor {
    /// Next to a world point (meters).
    World([f32; 3]),
    Screen(Corner),
}

/// Where a panel lands this frame.
#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
pub struct Placed {
    /// x, y, width, height in target pixels.
    pub rect: [f32; 4],
    /// Reverse-Z clip depth for world panels.
    pub depth: Option<f32>,
}

/// One panel to draw: its texture and placement.
pub struct Drawn<'a> {
    pub view: &'a wgpu::TextureView,
    pub placed: Placed,
}

/// What a pointer position hits.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Hit {
    pub key: String,
    /// Row index of the button under the pointer.
    pub button: Option<usize>,
}

struct Texture {
    view: wgpu::TextureView,
    size: (u32, u32),
}

struct Panel {
    key: String,
    anchor: Anchor,
    content: Content,
    /// Logical size from the last paint.
    size: (f32, f32),
    /// Button rects in logical panel coordinates: (row, x0, y0, x1, y1).
    buttons: Vec<(usize, [f32; 4])>,
    texture: Option<Texture>,
    dirty: bool,
    placed: Option<Placed>,
    /// Camera distance, for drawing far world panels first.
    distance: f32,
}

pub struct Ui {
    fonts: FontContext,
    layouts: LayoutContext<[u8; 4]>,
    vello: vello::Renderer,
    panels: Vec<Panel>,
    scale: f32,
    pub style: Style,
}

fn color(c: [u8; 4]) -> Color {
    Color::from_rgba8(c[0], c[1], c[2], c[3])
}

impl Ui {
    pub fn new(device: &wgpu::Device) -> Result<Self, String> {
        let start = web_time::Instant::now();
        let mut collection = Collection::new(CollectionOptions {
            shared: false,
            system_fonts: false,
        });
        for data in [REGULAR, SEMIBOLD] {
            collection.register_fonts(Blob::new(std::sync::Arc::new(data)), None);
        }
        let vello = vello::Renderer::new(
            device,
            vello::RendererOptions {
                use_cpu: false,
                antialiasing_support: vello::AaSupport::area_only(),
                // One thread: wasm32 has no threads, and a few panels need few pipelines.
                num_init_threads: std::num::NonZeroUsize::new(1),
                pipeline_cache: None,
            },
        )
        .map_err(|e| format!("vello: {e}"))?;
        log::info!("ui ready in {} ms", start.elapsed().as_millis());
        Ok(Self {
            fonts: FontContext {
                collection,
                source_cache: SourceCache::default(),
            },
            layouts: LayoutContext::new(),
            vello,
            panels: Vec::new(),
            scale: 1.0,
            style: Style::default(),
        })
    }

    /// Device pixels per logical pixel.
    pub fn set_scale(&mut self, scale: f32) {
        if scale != self.scale {
            self.scale = scale;
            self.panels.iter_mut().for_each(|p| p.dirty = true);
        }
    }

    /// Adds panel `key` or updates it; it repaints only when the content changed.
    pub fn show(&mut self, key: &str, anchor: Anchor, content: Content) {
        match self.panels.iter_mut().find(|p| p.key == key) {
            Some(p) => {
                p.anchor = anchor;
                if p.content != content {
                    p.content = content;
                    p.dirty = true;
                }
            }
            None => self.panels.push(Panel {
                key: key.to_owned(),
                anchor,
                content,
                size: (0.0, 0.0),
                buttons: Vec::new(),
                texture: None,
                dirty: true,
                placed: None,
                distance: 0.0,
            }),
        }
    }

    pub fn hide(&mut self, key: &str) {
        self.panels.retain(|p| p.key != key);
    }

    /// Keeps the panels for which `keep` returns true.
    pub fn retain(&mut self, mut keep: impl FnMut(&str) -> bool) {
        self.panels.retain(|p| keep(&p.key));
    }

    pub fn contains(&self, key: &str) -> bool {
        self.panels.iter().any(|p| p.key == key)
    }

    fn text(&mut self, s: &str, size: f32, bold: bool) -> Layout<[u8; 4]> {
        let mut b = self.layouts.ranged_builder(&mut self.fonts, s, 1.0, true);
        b.push_default(StyleProperty::FontFamily(FontFamily::named(FAMILY)));
        b.push_default(StyleProperty::FontSize(size));
        b.push_default(StyleProperty::FontWeight(if bold {
            FontWeight::SEMI_BOLD
        } else {
            FontWeight::NORMAL
        }));
        let mut layout = b.build(s);
        layout.break_all_lines(None);
        layout
    }

    /// Lays out and paints every changed panel into its texture.
    pub fn paint(&mut self, device: &wgpu::Device, queue: &wgpu::Queue) {
        let start = web_time::Instant::now();
        let mut painted = 0;
        for i in 0..self.panels.len() {
            if !self.panels[i].dirty {
                continue;
            }
            self.panels[i].dirty = false;
            painted += 1;
            if let Err(e) = self.paint_panel(device, queue, i) {
                log::error!("panel {}: {e}", self.panels[i].key);
            }
        }
        if painted > 0 {
            log::debug!(
                "painted {painted} panels in {:.2} ms",
                start.elapsed().as_secs_f64() * 1e3
            );
        }
    }

    fn paint_panel(&mut self, device: &wgpu::Device, queue: &wgpu::Queue, i: usize) -> Result<(), String> {
        let st = self.style.clone();
        let content = self.panels[i].content.clone();
        let title = self.text(&content.title, st.title_size, true);
        let rows: Vec<(Text, Option<Text>)> = content
            .rows
            .iter()
            .map(|r| {
                let label = self.text(&r.label, st.text_size, r.button);
                let value = (!r.button).then(|| self.text(&r.value, st.text_size, false));
                (label, value)
            })
            .collect();
        let label_w = rows
            .iter()
            .filter(|(_, v)| v.is_some())
            .map(|(l, _)| l.width())
            .fold(0.0, f32::max);
        let value_w = rows
            .iter()
            .filter_map(|(_, v)| v.as_ref())
            .map(|v| v.width())
            .fold(0.0, f32::max);
        let button_w = rows
            .iter()
            .filter(|(_, v)| v.is_none())
            .map(|(l, _)| l.width() + 2.0 * st.padding)
            .fold(0.0, f32::max);
        let inner = (label_w + st.column_gap + value_w)
            .max(title.width())
            .max(button_w)
            .max(st.min_width - 2.0 * st.padding);
        let width = inner + 2.0 * st.padding;
        let title_h = if content.title.is_empty() {
            0.0
        } else {
            title.height() + 6.0
        };
        let rows_h: f32 = content
            .rows
            .iter()
            .map(|r| {
                if r.button {
                    st.button_height + 6.0
                } else {
                    st.row_height
                }
            })
            .sum();
        let height = st.padding * 2.0 + title_h + rows_h;

        let mut scene = vello::Scene::new();
        let base = Affine::scale(self.scale as f64);
        scene.fill(
            Fill::NonZero,
            base,
            color(st.background),
            None,
            &RoundedRect::new(0.0, 0.0, width as f64, height as f64, st.radius as f64),
        );
        let mut y = st.padding;
        if !content.title.is_empty() {
            draw_text(&mut scene, base, &title, st.padding, y, st.title);
            y += title_h;
        }
        let mut buttons = Vec::new();
        for (k, (row, (label, value))) in content.rows.iter().zip(&rows).enumerate() {
            if row.button {
                let top = y + 3.0;
                let r = [st.padding, top, width - st.padding, top + st.button_height];
                scene.fill(
                    Fill::NonZero,
                    base,
                    color(st.button),
                    None,
                    &RoundedRect::new(r[0] as f64, r[1] as f64, r[2] as f64, r[3] as f64, 6.0),
                );
                let tx = (width - label.width()) / 2.0;
                let ty = top + (st.button_height - label.height()) / 2.0;
                draw_text(&mut scene, base, label, tx, ty, st.button_text);
                buttons.push((k, r));
                y += st.button_height + 6.0;
            } else {
                let ty = y + (st.row_height - label.height()) / 2.0;
                draw_text(&mut scene, base, label, st.padding, ty, st.label);
                if let Some(v) = value {
                    let vx = width - st.padding - v.width();
                    draw_text(&mut scene, base, v, vx, ty, row.color.unwrap_or(st.value));
                }
                y += st.row_height;
            }
        }

        let size = (
            (width * self.scale).ceil().max(1.0) as u32,
            (height * self.scale).ceil().max(1.0) as u32,
        );
        let p = &mut self.panels[i];
        if p.texture.as_ref().is_none_or(|t| t.size != size) {
            let tex = device.create_texture(&wgpu::TextureDescriptor {
                label: Some("ui panel"),
                size: wgpu::Extent3d {
                    width: size.0,
                    height: size.1,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                // vello writes straight-alpha sRGB values through a storage binding.
                format: wgpu::TextureFormat::Rgba8Unorm,
                usage: wgpu::TextureUsages::STORAGE_BINDING | wgpu::TextureUsages::TEXTURE_BINDING,
                view_formats: &[],
            });
            p.texture = Some(Texture {
                view: tex.create_view(&Default::default()),
                size,
            });
        }
        p.size = (width, height);
        p.buttons = buttons;
        let view = &p.texture.as_ref().expect("texture created above").view;
        self.vello
            .render_to_texture(
                device,
                queue,
                &scene,
                view,
                &vello::RenderParams {
                    base_color: Color::TRANSPARENT,
                    width: size.0,
                    height: size.1,
                    antialiasing_method: vello::AaConfig::Area,
                },
            )
            .map_err(|e| e.to_string())
    }

    /// Positions every panel for a camera with world-to-clip `view_proj` (reverse-Z) at `eye`,
    /// on a target of `viewport` pixels. World panels behind the camera are not placed.
    pub fn place(&mut self, view_proj: Mat4, eye: Vec3, viewport: (u32, u32)) {
        let (vw, vh) = (viewport.0 as f32, viewport.1 as f32);
        let off = self.style.offset * self.scale;
        for p in &mut self.panels {
            let (w, h) = (p.size.0 * self.scale, p.size.1 * self.scale);
            p.placed = match p.anchor {
                Anchor::Screen(c) => {
                    let x = match c {
                        Corner::TopLeft | Corner::BottomLeft => off,
                        _ => vw - off - w,
                    };
                    let y = match c {
                        Corner::TopLeft | Corner::TopRight => off,
                        _ => vh - off - h,
                    };
                    Some(Placed {
                        rect: [x, y, w, h],
                        depth: None,
                    })
                }
                Anchor::World(a) => {
                    p.distance = (Vec3::from(a) - eye).length();
                    place_world(view_proj, eye, Vec3::from(a), (vw, vh), (w, h), off)
                }
            };
        }
    }

    /// Placed panels in draw order: world panels far to near, then HUD panels.
    fn order(&self) -> Vec<usize> {
        let mut idx: Vec<usize> = (0..self.panels.len())
            .filter(|&i| self.panels[i].placed.is_some() && self.panels[i].texture.is_some())
            .collect();
        idx.sort_by(|&a, &b| {
            let (pa, pb) = (&self.panels[a], &self.panels[b]);
            let hud = |p: &Panel| matches!(p.anchor, Anchor::Screen(_));
            hud(pa).cmp(&hud(pb)).then(pb.distance.total_cmp(&pa.distance))
        });
        idx
    }

    /// Panels to draw this frame, in order.
    pub fn drawn(&self) -> Vec<Drawn<'_>> {
        self.order()
            .into_iter()
            .map(|i| {
                let p = &self.panels[i];
                Drawn {
                    view: &p.texture.as_ref().expect("filtered in order").view,
                    placed: p.placed.expect("filtered in order"),
                }
            })
            .collect()
    }

    /// The topmost panel under target pixel (x, y), and the button there.
    pub fn hit(&self, x: f32, y: f32) -> Option<Hit> {
        self.order().into_iter().rev().find_map(|i| {
            let p = &self.panels[i];
            let r = p.placed?.rect;
            if x < r[0] || y < r[1] || x > r[0] + r[2] || y > r[1] + r[3] {
                return None;
            }
            // Logical panel coordinates.
            let k = p.size.0 / r[2];
            let (lx, ly) = ((x - r[0]) * k, (y - r[1]) * k);
            let button = p
                .buttons
                .iter()
                .find(|(_, b)| lx >= b[0] && lx <= b[2] && ly >= b[1] && ly <= b[3])
                .map(|(row, _)| *row);
            Some(Hit {
                key: p.key.clone(),
                button,
            })
        })
    }

    /// The panels as JSON for headless checks: key, anchor, placement and content.
    pub fn tree(&self) -> serde_json::Value {
        serde_json::Value::Array(
            self.order()
                .into_iter()
                .map(|i| {
                    let p = &self.panels[i];
                    serde_json::json!({
                        "key": p.key,
                        "anchor": p.anchor,
                        "rect": p.placed.map(|pl| pl.rect),
                        "occlusion_tested": p.placed.is_some_and(|pl| pl.depth.is_some()),
                        "content": p.content,
                    })
                })
                .collect(),
        )
    }
}

/// Places a `size` panel next to world point `anchor`: right of and above it, flipped to stay
/// on screen; scaled down past `FULL_SIZE_DISTANCE`. The depth is taken a little in front of the
/// anchor so the anchor's own surface does not hide the panel.
pub fn place_world(
    view_proj: Mat4,
    eye: Vec3,
    anchor: Vec3,
    viewport: (f32, f32),
    size: (f32, f32),
    offset: f32,
) -> Option<Placed> {
    let clip = view_proj * Vec4::from((anchor, 1.0));
    if clip.w <= 1e-3 {
        return None;
    }
    let (vw, vh) = viewport;
    let ax = (clip.x / clip.w + 1.0) * 0.5 * vw;
    let ay = (1.0 - clip.y / clip.w) * 0.5 * vh;
    let to_eye = eye - anchor;
    let dist = to_eye.length();
    let s = (FULL_SIZE_DISTANCE / dist.max(1e-3)).clamp(MIN_SCALE, 1.0);
    let (w, h, off) = (size.0 * s, size.1 * s, offset * s);
    let mut x = ax + off;
    if x + w > vw {
        x = ax - off - w;
    }
    let mut y = ay - off - h;
    if y < 0.0 {
        y = ay + off;
    }
    let front = anchor + to_eye.normalize_or_zero() * (0.25 * dist).min(0.5);
    let fc = view_proj * Vec4::from((front, 1.0));
    Some(Placed {
        rect: [x, y, w, h],
        depth: Some(if fc.w > 1e-3 { fc.z / fc.w } else { 1.0 }),
    })
}

fn draw_text(scene: &mut vello::Scene, base: Affine, layout: &Layout<[u8; 4]>, x: f32, y: f32, c: [u8; 4]) {
    let at = base * Affine::translate((x as f64, y as f64));
    for line in layout.lines() {
        for item in line.items() {
            let PositionedLayoutItem::GlyphRun(run) = item else {
                continue;
            };
            let r = run.run();
            scene
                .draw_glyphs(r.font())
                .font_size(r.font_size())
                .transform(at)
                // parley and vello use the same 2.14 fixed-point coordinates.
                .normalized_coords(bytemuck::cast_slice::<_, i16>(r.normalized_coords()))
                .brush(color(c))
                .draw(
                    Fill::NonZero,
                    run.positioned_glyphs().map(|g| vello::Glyph {
                        id: g.id,
                        x: g.x,
                        y: g.y,
                    }),
                );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn camera() -> (Mat4, Vec3) {
        let eye = Vec3::new(0.0, -10.0, 2.0);
        let view = glam::camera::rh::view::look_at_mat4(eye, Vec3::new(0.0, 0.0, 2.0), Vec3::Z);
        let proj = glam::camera::rh::proj::directx::perspective_infinite_reverse(50f32.to_radians(), 16.0 / 9.0, 0.1);
        (proj * view, eye)
    }

    #[test]
    fn world_panels_sit_above_right_of_the_anchor_and_flip_at_the_edges() {
        let (vp, eye) = camera();
        let vpx = (1600.0, 900.0);
        let p = place_world(vp, eye, Vec3::new(0.0, 0.0, 2.0), vpx, (200.0, 100.0), 16.0).unwrap();
        // The anchor projects to the centre; 10 m away keeps full size.
        assert_eq!(p.rect, [816.0, 334.0, 200.0, 100.0]);
        let d = p.depth.unwrap();
        assert!(d > 0.0 && d < 1.0);
        // Near the right edge the panel goes to the left of the anchor.
        let right = place_world(vp, eye, Vec3::new(6.5, 0.0, 2.0), vpx, (200.0, 100.0), 16.0).unwrap();
        assert!(right.rect[0] + right.rect[2] <= 1600.0);
        // Behind the camera: not placed.
        assert!(place_world(vp, eye, Vec3::new(0.0, -20.0, 2.0), vpx, (200.0, 100.0), 16.0).is_none());
    }

    #[test]
    fn far_world_panels_shrink_to_the_minimum_scale() {
        let (vp, eye) = camera();
        let far = place_world(
            vp,
            eye,
            Vec3::new(0.0, 14.0, 2.0),
            (1600.0, 900.0),
            (200.0, 100.0),
            16.0,
        )
        .unwrap();
        assert!((far.rect[2] - 200.0 * FULL_SIZE_DISTANCE / 24.0).abs() < 1e-3);
        let very_far = place_world(
            vp,
            eye,
            Vec3::new(0.0, 200.0, 2.0),
            (1600.0, 900.0),
            (200.0, 100.0),
            16.0,
        )
        .unwrap();
        assert_eq!(very_far.rect[2], 200.0 * MIN_SCALE);
    }
}
