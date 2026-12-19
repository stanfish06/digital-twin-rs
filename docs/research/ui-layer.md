# UI layer on a wgpu 3D renderer: toolkits, text, labels, layout, charts

English | [简体中文](ui-layer.zh.md)

Legend: **V[n]** = read in primary source n (see Sources); **U** = not verified, origin stated; **M** = from memory. Versions, release dates, licenses and dependency ranges come from the crates.io API [1] unless another source is given. GitHub files were read at the default branch head.

## Answer

Build a thin retained UI layer owned by the framework. The scene-file UI nodes are the widget tree; taffy 0.16 lays it out, parley 0.14 shapes text, and a small painter trait draws it, first through vello_gpu 0.5, which renders into any host `wgpu::TextureView`, so one tree goes to the swapchain or to a texture on a 3D quad. World-space labels are a renderer feature, not a toolkit feature: draw them in the 3D renderer as instanced glyph quads from an atlas with screen-space decluttering, as Cesium, deck.gl and MapLibre do. Keep egui 0.38 for developer tooling. No Rust toolkit found meets (c), (d) and (f) together under a permissive license: egui is immediate mode without BiDi, Slint meets them but is GPL / attribution / commercial with a feature-gated `unstable` wgpu API, and Masonry is the closest retained fit but labelled experimental. Main risk: the widget, IME and accessibility work a toolkit would supply, on a 2D renderer whose README still marks glyph caching experimental.

## 1. Toolkits

| Toolkit | Version (date) | License | Renderer | Draws into a host-owned wgpu target | WASM | Mode |
|---|---|---|---|---|---|---|
| egui + egui-wgpu | 0.38.0 (2026-12-01) | MIT OR Apache-2.0 | own tessellator, wgpu ^30 | Yes: `Renderer::render(&mut RenderPass<'static>, ..)` V[3] | Yes V[4] | Immediate |
| vello (compute) | 0.12.1 (2026-12-07) | Apache-2.0 OR MIT | wgpu ^30, compute shaders | Renderer only | WebGPU only (needs compute) V[7] | n/a |
| vello_gpu (was vello_hybrid) | 0.5.0 (2026-12-07) | Apache-2.0 OR MIT | CPU strips + GPU raster; wgpu ^30 or WebGL2 | Yes: `render(scene, resources, encoder, RenderTarget { view, .. })` V[8] | Yes, incl. WebGL2 V[8] | n/a |
| Masonry / Xilem | 0.5.0 (2026-12-03) | Apache-2.0 | `imaging` 0.0.2 -> Vello, wgpu ^30 | Host-driven `RenderRoot`: events in, `redraw()` returns a paint plan and AccessKit update V[10]; `imaging_wgpu` targets application-owned textures V[11] | Not documented (U) | Retained |
| GPUI | 0.2.2 (2025-10-22) | Apache-2.0 | own; `gpui_wgpu`, `gpui_web` exist in Zed's tree, not on crates.io V[12] | No API found (U) | gpui-kit README claims wasm32 V[12] | Hybrid |
| iced | 0.14.0 (2025-12-07) | MIT | iced_wgpu, wgpu ^27 (master: 30) | Yes: [iced examples/integration](https://github.com/iced-rs/iced/tree/master/examples/integration) V[13] | Web listed V[13] | Elm, view rebuilt per message |
| Slint | 1.19.1 (2026-11-24) | GPL-3.0 / royalty-free with attribution, excludes embedded / commercial V[14] | FemtoVG, Skia, Vello, software | Yes: `SkiaWGPU30Renderer::render_to_texture()` behind `unstable-wgpu-30/31` V[14] | Yes V[14] | Retained |
| Makepad | 1.0.0 (2025-05-13), repo active | MIT OR Apache-2.0 | own platform layer, no wgpu dependency V[15] | No | Yes V[15] | Retained + DSL |
| Blitz / dioxus-native | 0.3.0-beta.6 / 0.8.0-alpha.4 (2026-11-27) | MIT OR Apache-2.0 | anyrender -> vello, vello_gpu, vello_cpu, Skia | `wgpu_texture` example: host texture inside a document V[16] | `wasm_hello` example exists; status U | Retained DOM |
| Freya | 0.5.4 (2026-11-22) | MIT | Skia | None found (U) | U | Retained |
| Floem | 0.2.0 (2024-11-14), last push 2026-09-24 | MIT | vger, vello, Skia, tiny-skia V[17] | None found (U) | U | Retained |

- egui text: skrifa + vello_cpu rasteriser since 0.34.0, harfrust shaping since 0.35.0, system fonts through fontique and colour emoji since 0.37.0 V[2]. BiDi issue #1016 and the Parley PR #5784 are still open V[5]. Its README names layout as the main cost of immediate mode V[4].
- Vello: the README now calls the compute `vello` crate experimental and keeps it under the upstream research directory; vello_gpu is 'intended to become the primary renderer for production GPU use', is 'slightly less mature' than vello_cpu, marks glyph caching experimental and panics on mask layers V[6][8].
- GPUI outside Zed: gpui-component 0.12.0 (2026-11-30) pins `gpui-pre`, a snapshot of Zed's tree published from an account that is not a Zed owner V[1][12].
- Slint: `.slint` markup, loadable at run time with `slint-interpreter` V[1].
- Others: vizia 0.4.0 (Skia), tessera-ui 4.0.0 (wgpu ^30), bevy_ui 0.20.1 (taffy ^0.14, parley ^0.11).
- Embedded in practice: egui in Rerun 0.45 (re_renderer drawn inside egui through `egui_wgpu::CallbackTrait` V[23]) and bevy_egui 0.43.1 (`render_egui_to_image` puts egui on a mesh V[24]); Slint in its own `bevy-hosts-slint-gpu` example with ray-cast input forwarding V[14]; Vello in bevy_vello 0.15.0. iced and Blitz: examples only. Masonry, GPUI, Makepad, Freya, Floem: none found.
- wgpu coupling: majors shipped 26 (2025-07-10), 27 (2025-10-01), 28 (2025-12-18), 29 (2026-03-19), 30 (2026-07-01), 31 (2026-12-04). egui-wgpu, vello, vello_gpu, glyphon, masonry_winit and re_renderer require ^30; iced_wgpu 0.14 requires ^27. The slowest UI dependency sets the host's wgpu version.

## 2. Text stack

- Shared pieces: both stacks shape with HarfRust 0.16.2 (port of HarfBuzz 15.2.0, no Graphite) and parse fonts with skrifa / read-fonts V[18][19][21]. rustybuzz is archived V[21].
- Parley 0.14.0 (2026-12-02): Fontique (enumeration, fallback), HarfRust, Skrifa, ICU4X (bidi, segmentation); layout, selection and editing; 0.14 reshapes at line breaks and applies UAX #9 L1; no hyphenation V[18]. Used by Masonry (^0.12), Blitz (^0.13) and bevy_text (^0.11); Bevy no longer depends on cosmic-text. Rasterisation is the renderer's job (Vello's `glifo` 0.6.0, 'experimental' V[9]).
- cosmic-text 0.19.0 (2026-04-22): HarfRust shaping, swash rasteriser, fontdb loading, own bidi layout and fallback; full feature set on Linux, macOS, Windows only V[19]. Used by glyphon, iced (fork), `gpui_wgpu`, bevy_rich_text3d.
- glyphon 0.12.0 (2026-07-09): cosmic-text + etagere atlas, draws inside an existing render pass, wgpu ^30 V[20].
- swash 0.2.10 (2026-07-17) is cosmic-text's rasteriser. fontdue 0.9.5 (2026-10-19) has no shaping and one maintainer V[22].
- CJK and complex scripts: HarfRust in both. WASM: a browser exposes no system fonts, so fonts are bundled or fetched (inference); egui 0.37 on web rasterises missing glyphs through an off-screen canvas V[2].

## 3. World-space text at scale

- Cesium: canvas glyph -> `bitmap-sdf` -> texture atlas; 48 px glyphs, radius 8 V[25].
- deck.gl `TextLayer`: atlas built from `characterSet`, 64 px default, optional SDF through TinySDF; `CollisionFilterExtension` resolves collisions on the GPU every frame V[26].
- MapLibre GL JS: `CollisionIndex` over a screen-space `GridIndex` with 25 px cells; symbols are tested then inserted in order V[27].
- Rerun: 3D-view labels are egui shapes laid out on the CPU each frame (`create_labels` returns `Vec<egui::Shape>`); decluttering is one heuristic that collapses multi-line labels when more than five are visible V[23].
- Bevy: world-space UI PR #21812 is open, not merged; bevy_rich_text3d 0.8.1 builds a mesh of per-glyph quads over a raster atlas V[24].
- xeokit: HTML elements over the canvas V[35]. Other CAD viewers not checked.
- Rust MSDF: fdsm 0.8.0 (2025-10-02, pure Rust, MIT) with fdsm-skrifa 0.2.0 (2026-03-06). msdfgen 0.2.1 (2023-01-17) and kaku 0.1.1 (2024-07-26, wgpu 0.20) are stale.
- Slug: US patent 10,373,352 was dedicated to the public domain effective 2026-03-17, with MIT reference shaders V[28]. Rust crates found (sluggrs_skylines, wgpu-font-renderer) have under 2,500 recent downloads; not evaluated.
- Inference: labels with a fixed pixel size are rasterised at device resolution and stay sharp at any camera distance with a plain coverage atlas. SDF, MSDF or curve rendering is needed only for text sized in world units.
- No benchmark of thousands of labels was found for any Rust toolkit.

## 4. Layout

taffy 0.16.1 (2026-11-30, MIT) implements CSS Block, Flexbox and Grid, keeps a per-node layout cache, and `mark_dirty` invalidates a node and its ancestors V[29]. It is used by Servo, Blitz, Bevy, Slint, Floem and GPUI V[29], at different pins (bevy_ui ^0.14, gpui =0.9.0, blitz-dom ^0.16). Alternatives: morphorm 0.10.0 (2026-12-01), yoga bindings 0.5.0 (2025-01-16), clay-layout 0.4.0 (2025-06-03); stretch stopped in 2019. For (d): a bound value that leaves a node's size unchanged needs a repaint and no `mark_dirty`.

## 5. Real-time charts

- egui_plot 0.39.0 (2026-12-01): immediate mode, emits egui shapes V[30].
- plotters 0.3.7 (2024-09-08), last push 2026-04-13.
- charming 0.6.0 (2025-06-17): wraps Apache ECharts and needs a JS engine (deno_core) or the browser V[30]; it cannot draw into a wgpu pass.
- No maintained GPU line or heatmap crate appeared in a crates.io keyword search (shallow search, U).
- Rerun: aggregates on the CPU once a pixel spans 2 or more time units; bucket width is one physical pixel and buckets are anchored on the timeline, so panning does not shift them; policies Average, Min, Max, MinMax, MinMaxAverage; drawn with egui_plot V[23]. Output size follows plot width, not history length.

## 6. HTML / webview overlay

- wry 0.58.2: `build_as_child` works on macOS, Windows and Linux X11 only; [wry examples/wgpu.rs](https://github.com/tauri-apps/wry/blob/dev/examples/wgpu.rs) puts a transparent child webview over a wgpu surface and panics on Wayland V[31].
- egui 0.38 `EmbeddedView` with egui_webview 0.1.0 (CEF natively, iframe on web): the view sits below a hole cut in a transparent egui surface, or above it, where popups lose shadows V[2]. gpui-fast documents the same per-platform composition V[12].
- World-space panels need off-screen rendering: cef-rs 158.1.0 has an `osr` example, servo 0.8.0 (2026-11-07) has `OffscreenRenderingContext` V[31]. Blitz renders HTML/CSS in-process, without JS V[16].
- Costs: a second input, focus and IME path; per-platform compositing; no depth test against the scene; CEF's size. Latency: no measurement found.
- In the browser, a DOM overlay covers screen-space UI but cannot sit on a 3D quad.

## 7. Windowing, input, accessibility

- winit: stable 0.30.13 (2026-03-02); 0.31 has been in beta since 2025-11-16 (beta.4 on 2026-10-24) V[32]. 0.31 splits into winit-core plus per-platform crates and adds unified pointer events (`PointerKind`, `FingerId`, pen), `request_ime_update`, `Ime::DeleteSurrounding`, `ImeHints` and `can_create_surfaces` V[32]. egui-winit, masonry_winit and accesskit_winit target 0.30; dioxus-native pins `=0.31.0-beta.4`; iced master uses a git fork V[13].
- Multi-window: iced ships a `multi_window` example V[13]; egui viewports (M).
- AccessKit 0.25.2 (2026-10-25): adapters for Windows UIA, macOS, Unix AT-SPI, Android and iOS; no web adapter listed; push model that needs only stable node ids V[33]. accesskit_winit 0.34.3 targets winit ^0.30.5.
- WebGPU: Chromium 113+ on Windows, macOS, ChromeOS and 121+ on Android; on Linux only Intel Gen12+ (144) and NVIDIA on Wayland (147). Firefox 141 on Windows, 145/147 on Apple-silicon macOS, Nightly only on Linux. Safari 26 V[34]. vello_gpu's WebGL2 backend covers the gap for 2D V[8].

## 8. Reference frameworks: gpui and rune

The owner named two Rust UI frameworks as references for the `dt-ui` and event work: gpui (Zed's UI framework) and rune (Anomaly). Both draw their own UI on the GPU. Neither is a dependency. This section lists what each does for events, state and testing, and what this project takes. It comes from reading their source [36, 37]. The Git revisions were unavailable.

| Concern | gpui | rune | Taken here |
| --- | --- | --- | --- |
| Events between components | `cx.emit(event)` on an entity that implements `EventEmitter<E>`; `cx.subscribe(&entity, ...)` registers a callback (gpui app/context.rs). | Handlers such as `.on_press(\|s: &mut S\| ..)` mutate app state; the view function runs again on the next commit. | One event bus per viewer (`dt_data::Bus`) with Rust hooks by event-type pattern, plus declarative rules from the document (D23). |
| When emitted events run | Emits inside a handler become `Effect::Emit` entries in `pending_effects`; `App::flush_effects` drains them in a loop after the handler returns (gpui app.rs). | Handlers are queued and applied between frames. | `Bus::dispatch` runs hooks for queued events; events a hook emits join the same queue and run in the same call, up to a cap per call so a hook loop cannot freeze a frame. |
| Unsubscribing | `Subscription` cancels its callback when dropped (gpui subscription.rs). | Not applicable: handlers belong to elements and go away with them. | `Bus::on` returns a `HookId` and `Bus::off` removes it. No drop guard: hooks usually live as long as the viewer. |
| Values that change every frame | Not separated: `cx.notify()` re-renders the view. | `Live<T>` binds scroll, zoom and meters straight to element properties with no view re-run; `Tracked<T>` and `Selector<T>` cache derived values by read versions. | Panels and bindings read the signal store. A panel's resolved rows are compared with the previous frame's and the panel is repainted only when they differ. Values that components write go into the same store, so other panels and bindings read them like external signals. |
| Headless checks | Test mode with a fake platform. | Every app runs headless: `--snap` writes a PNG and `--tree` writes the element tree with laid-out rects as JSON, for agents and tests. | `dt-viewer --shots` writes `<shot>-ui.json` next to each PNG (`dt_ui::Ui::tree`): each panel's key, rect and row text, so `live-check` checks panel contents and placement without reading pixels. |

Not taken: gpui's entity and context model with typed events (the twin's events are data that also leave the process, so they stay JSON with CloudEvents names), and rune's Taffy layout and spring animation (panels are a title and a list of rows for now, laid out by hand).

## Recommendation

Own a thin retained layer; do not adopt a toolkit as the core.

```mermaid
graph TD
  SF[Scene file or Rust builder] --> T[Retained UI node tree with data bindings]
  D[Live data 10-60 Hz] --> T
  IN[winit events and ray-cast hits] --> T
  T -->|size changed: mark_dirty| LY[taffy layout]
  T -->|value changed: repaint only| P[Painter trait]
  LY --> P
  TX[parley text layout] --> P
  P --> VG[vello_gpu backend]
  VG --> SC[Swapchain view]
  VG --> RT[Offscreen texture on a quad in the 3D pass]
  T --> AK[AccessKit tree update]
  LB[Label pass in 3D renderer: instanced glyph quads, atlas, grid declutter] --> SC
```

- Why: (f) already forces the framework to hold a retained node tree, so the remaining choice is what lays out, shapes and paints it. taffy, parley, AccessKit and winit 0.30 are libraries with several independent users. vello_gpu takes a host `TextureView`, which gives (c), and has a WebGL2 path for (e).
- Cost: write the widgets (button, toggle, slider, dropdown, scroll and virtual list, table, text input on parley's editing utilities), focus and keyboard navigation, IME plumbing, the AccessKit tree, theming, chart primitives with per-pixel min/max decimation, and the label pass. My estimate, not sourced: 4-6 engineer-months to a first usable set, then maintenance.
- egui: use it for inspectors in the same render pass. As the core it fails (d) and (f) by design and lacks BiDi.
- Slint: closest off-the-shelf fit; ruled out by license terms for a framework and by the `unstable` wgpu API.
- Masonry: same building blocks (parley, AccessKit, Vello) and a host-driven `RenderRoot`; re-evaluate once it drops the experimental label and `imaging` leaves 0.0.x.
- Main risk: scope, compounded by vello_gpu maturity (0.5.0, experimental glyph cache, panics on unsupported features). Mitigation: keep the painter trait narrow so the backend can be replaced, and draw UI text through the same glyph-atlas pass as labels.

## Open questions

- How many labels are visible at once, and what is the declutter budget per frame?
- Are in-world panels perspective-mapped quads or screen-aligned billboards? Billboards need no render-to-texture.
- Is BiDi / RTL text required?
- Can framework users accept GPL or a commercial license? That decides whether Slint stays an option.
- Must the browser target cover Linux and Firefox (WebGL2 fallback), or is Chromium and Safari WebGPU enough?
- Does the scene-file UI vocabulary follow CSS flex and grid, which maps to taffy and to a DOM overlay?
- vello_gpu frame cost at 4K with dashboard content: no published measurement found.
- Not verified: Masonry, Xilem and Blitz on wasm; Slint's wgpu-texture path on web; GPUI, Freya and Floem embedding; webview overlay latency; CAD viewers other than xeokit; egui's per-frame cost at dashboard scale.

## Sources

1. https://crates.io/api/v1/crates/{name} , https://crates.io/api/v1/crates/{name}/{version}/dependencies , https://crates.io/api/v1/crates/{name}/owners
2. https://github.com/emilk/egui/blob/main/CHANGELOG.md
3. https://github.com/emilk/egui/blob/main/crates/egui-wgpu/src/renderer.rs
4. https://github.com/emilk/egui/blob/main/README.md
5. https://github.com/emilk/egui/issues/1016 , https://github.com/emilk/egui/pull/5784
6. https://github.com/linebender/vello/blob/main/README.md
7. https://github.com/linebender/vello/blob/main/ARCHITECTURE.md
8. https://github.com/linebender/vello/blob/main/vello_gpu/README.md , https://github.com/linebender/vello/blob/main/vello_gpu/CHANGELOG.md , https://github.com/linebender/vello/blob/main/vello_gpu/src/render/wgpu/mod.rs
9. https://github.com/linebender/vello/blob/main/glifo/README.md
10. https://github.com/linebender/xilem/blob/main/README.md , https://github.com/linebender/xilem/blob/main/masonry/README.md , https://github.com/linebender/xilem/blob/main/masonry_core/src/app/render_root.rs
11. https://github.com/forest-rs/imaging/blob/main/README.md
12. https://github.com/zed-industries/zed/blob/main/crates/gpui/README.md , https://github.com/zed-industries/zed/tree/main/crates , https://github.com/longbridge/gpui-kit/blob/main/README.md , https://github.com/longbridge/gpui-fast/blob/main/README.md
13. https://github.com/iced-rs/iced/blob/master/CHANGELOG.md , https://github.com/iced-rs/iced/blob/master/Cargo.toml , https://github.com/iced-rs/iced/tree/master/examples , https://github.com/iced-rs/iced/blob/master/README.md
14. https://github.com/slint-ui/slint/blob/master/LICENSE.md , https://github.com/slint-ui/slint/blob/master/api/rs/slint/Cargo.toml , https://github.com/slint-ui/slint/blob/master/api/rs/slint/lib.rs , https://github.com/slint-ui/slint/blob/master/examples/bevy/bevy-hosts-slint-gpu/README.md , https://github.com/slint-ui/slint/blob/master/README.md
15. https://github.com/makepad/makepad/blob/main/README.md , https://github.com/makepad/makepad/blob/main/platform/Cargo.toml
16. https://github.com/DioxusLabs/blitz/blob/main/README.md , https://github.com/DioxusLabs/blitz/tree/main/examples , https://github.com/DioxusLabs/anyrender/blob/main/README.md
17. https://github.com/freya-rs/freya/blob/main/README.md , https://github.com/lapce/floem/blob/main/README.md
18. https://github.com/linebender/parley/blob/main/README.md , https://github.com/linebender/parley/blob/main/CHANGELOG.md
19. https://github.com/pop-os/cosmic-text/blob/main/README.md , https://github.com/pop-os/cosmic-text/blob/main/CHANGELOG.md
20. https://github.com/grovesNL/glyphon/blob/main/README.md
21. https://github.com/harfbuzz/harfrust/blob/main/README.md , https://github.com/harfbuzz/rustybuzz
22. https://github.com/mooman219/fontdue/blob/master/README.md
23. https://github.com/rerun-io/rerun/blob/main/crates/views/re_view_spatial/src/ui.rs , https://github.com/rerun-io/rerun/blob/main/crates/views/re_view_time_series/src/aggregation.rs , https://github.com/rerun-io/rerun/blob/main/crates/views/re_view_time_series/src/util.rs , https://github.com/rerun-io/rerun/blob/main/crates/viewer_support/re_viewer_context/src/gpu_bridge/re_renderer_callback.rs
24. https://github.com/bevyengine/bevy/pull/21812 , https://github.com/mintlu8/bevy_rich_text3d/blob/main/README.md , https://github.com/vladbat00/bevy_egui/blob/main/README.md
25. https://github.com/CesiumGS/cesium/blob/main/packages/engine/Source/Scene/LabelCollection.js , https://github.com/CesiumGS/cesium/blob/main/packages/engine/Source/Scene/SDFSettings.js
26. https://github.com/visgl/deck.gl/blob/master/docs/api-reference/layers/text-layer.md , https://github.com/visgl/deck.gl/blob/master/docs/api-reference/extensions/collision-filter-extension.md
27. https://github.com/maplibre/maplibre-gl-js/blob/main/src/symbol/collision_index.ts
28. https://terathon.com/blog/decade-slug.html
29. https://github.com/DioxusLabs/taffy/blob/main/README.md , https://github.com/DioxusLabs/taffy/blob/main/CHANGELOG.md , https://github.com/DioxusLabs/taffy/blob/main/src/tree/taffy_tree.rs
30. https://github.com/emilk/egui_plot/blob/main/README.md , https://github.com/emilk/egui_plot/blob/main/ECOSYSTEM.md , https://github.com/yuankunzhang/charming/blob/main/README.md
31. https://github.com/tauri-apps/wry/blob/dev/README.md , https://github.com/tauri-apps/wry/blob/dev/examples/wgpu.rs , https://github.com/tauri-apps/cef-rs/tree/dev/examples , https://github.com/servo/servo/blob/main/components/shared/paint/rendering_context.rs
32. https://github.com/rust-windowing/winit/blob/master/winit/src/changelog/v0.31.md , https://github.com/rust-windowing/winit/releases
33. https://github.com/AccessKit/accesskit/blob/main/README.md
34. https://github.com/gpuweb/gpuweb/wiki/Implementation-Status
35. https://github.com/xeokit/xeokit-sdk/blob/master/src/plugins/AnnotationsPlugin/AnnotationsPlugin.js
36. https://github.com/zed-industries/gpui/blob/main/crates/gpui/src/app.rs , https://github.com/zed-industries/gpui/blob/main/crates/gpui/src/app/context.rs , https://github.com/zed-industries/gpui/blob/main/crates/gpui/src/subscription.rs
37. https://github.com/anomalyco/rune/blob/dev/ARCHITECTURE.md , https://github.com/anomalyco/rune/blob/dev/crates/rune/README.md
