# Render core: wgpu, Bevy, or a custom renderer

English | [简体中文](renderer-core.zh.md)

Legend: [Vn] = VERIFIED, I read primary source n. "source-read" = derived from reading code, not running it. [Un] = UNVERIFIED, cited from memory; source n only checked to resolve. Versions and dates: GitHub releases and the crates.io API [V8].

## Answer

Build a custom GPU-driven renderer directly on wgpu 31, designed against the WebGPU core feature set and using native-only features (indirect count, binding arrays, mesh shaders) as optional fast paths. The browser is a required target, and the three mechanisms that make large static scenes fast in Bevy 0.20 (GPU culling, multi-draw batching, meshlets) are disabled or emulated on wgpu's browser backend. The CAD-specific pieces (ID picking, section caps, ghosting, outlines) are not in Bevy upstream and must be written either way. Bevy is the faster route to a first demo and has production users in this domain; the main risk of the custom route is engineering scope.

## 1. wgpu

- 31.0.1, 2026-12-05 (31.0.0 2026-12-04, 30.0.0 2026-07-01, 29.0.0 2026-03-18, 28.0.0 2025-12-17) [V1][V2]. Stated cadence is a breaking release every three months; the last three gaps were 3, 3.5 and 5 months. MSRV 1.87 [V3].
- Vulkan, Metal, DX12 and browser WebGPU are "first class"; GL/WebGL2 is "downlevel/best effort" [V3].

| Feature | Native (Vulkan / DX12 / Metal) | Browser, through wgpu's WebGPU backend |
|---|---|---|
| Multi-draw indirect | Always on since v27. Metal runs 512+ draws through GPU-generated indirect command buffers since v31 [V1] | CPU loop, one `drawIndirect` call per draw [V5] |
| Indirect count | Vulkan 1.2+, DX12; not Metal [V4][V6] | Panics [V5]. Not in the spec [V10]; gpuweb issues open since 2021 and 2025 [V64]; Chrome has a flag-gated experiment since 131 [V14] |
| Compute, storage buffers | Yes | Yes. Spec defaults: 8 storage buffers per stage, 128 MiB binding, 256 MiB buffer, 8192 px textures [V10]. Dawn tiers reach 16 buffers per stage and 4 GiB - 4 [V23] |
| Binding arrays | Textures on all three; buffers on Vulkan, conditionally Metal [V4][V6] | Panics, limits reported as 0 [V5]. Chrome 155-156: "early experimentation" [V15]; spec has proposals only [V11] |
| Mesh shaders | `EXPERIMENTAL_MESH_SHADER` on all three; naga has SPIR-V, HLSL and MSL writers [V6], while the feature doc still says naga is Vulkan-only [V4] | None [V5] |
| Ray tracing | `EXPERIMENTAL_RAY_QUERY` reported by all three hal backends; pipelines Vulkan only, new in v31 [V1][V6] | `unimplemented!` [V5] |
| Timestamp queries | Pass boundaries everywhere; inside passes on Vulkan, DX12, Metal with AMD/Intel GPUs [V4] | Pass boundaries only; Chrome quantizes to 100 microseconds [V16] |
| Immediates | Vulkan, DX12, Metal, GL emulated; renamed from push constants in v28 [V1][V4] | Chrome shipped `setImmediates` in 149-150 (2026-06-17) [V13], default 64 bytes [V10]; wgpu 31.0.1 panics in `set_immediates` here [V5] |
| Texture compression | BC on desktop; ETC2/ASTC on mobile and "Vulkan on Intel"; ASTC HDR native only [V4] | BC, ETC2, ASTC are optional features [V10] |
| External/video textures | `EXTERNAL_TEXTURE` on DX12 and Metal only, "implementation is currently in-progress"; NV12/P010 formats [V1][V4] | `Device::import_external_texture` for video elements and `VideoFrame`, zero copy, new in v31 [V1] |

Other differences on the browser backend [V5]: `Queue::submit` returns `None` and `Device::poll(Wait)` returns an error, so every readback (picking) is asynchronous; `PolygonMode::Line` and `ClampToBorder` panic; `clear_texture` is unimplemented; only Fifo presentation; 64-bit integer and atomic features are native-only [V4]; shaders are compiled by the browser, not naga [V3].

WebGL2: wgpu's WebGL2 limits set storage buffers, storage textures and compute to 0 [V7], so a GPU-driven renderer cannot run there and keeping it means a second, CPU-driven renderer. Drop it. caniuse counts WebGPU as supported for 86.7% of global usage plus 3.3% partial [V18]. wgpu does not implement WebGPU compatibility mode [V1].

## 2. Browser WebGPU, late 2026

| Browser | Status |
|---|---|
| Chrome/Edge | Windows, macOS, ChromeOS since 113; Android 12+ since 121; Linux Intel Gen12+ since 144, Linux NVIDIA (driver 535.183.01+) since 147; other Linux GPUs behind a flag [V9] |
| Firefox | Windows 141 (2025-07-22); Apple Silicon macOS 145 (macOS 26 only) and 147 (all versions, 2026-01-13); Linux and Intel Macs Nightly only; Android behind a pref [V9]. Release notes 149-161 (to 2026-11-24) do not mention WebGPU on Linux [V17] |
| Safari | 26 on macOS, iOS, iPadOS, visionOS; on by default only on OS 26 and later [V9][V18] |

WASM limits:
- Memory: 4 GiB for wasm32, 16 GiB for memory64 [V20]. memory64: Chrome 133, Firefox 134, Safari behind a flag [V19]. wgpu 31 supports `wasm64-unknown-unknown` only with nightly `-Z build-std` [V1]. Plan for wasm32.
- Threads: SharedArrayBuffer needs a secure context and cross-origin isolation (COOP/COEP headers) [V21]; Rust needs nightly, `build-std` and `+atomics,+bulk-memory` [V22]. Bevy in browsers is single threaded [V31].

## 3. Bevy

- 0.20.1 (2026-10-28). 0.20.0 2026-10-08, 0.19.0 2026-06-18, 0.18.0 2026-01-13, 0.17.0 2025-09-30: a breaking release every 3.5-5 months [V24]. The migration guides have 117, 64, 103 and 75 entries for 0.17-0.20 [V34]. 0.20 pins wgpu 30 [V33].
- GPU-driven path: multi-draw-indirect batching and GPU frustum culling; 0.19 moved batch-set unpacking, LOD range checks and light clustering to the GPU. Published numbers on a mobile RTX 4090, resolution not stated: 1.6M cube entities with 116k in view, 18.77 ms; all 1.6M visible, 41.2 ms; `bevy_city` with 55k entities, 11.8 ms [V25]. Stock Bevy therefore misses 16.6 ms at about 1M visible instances on hardware above the target GPU.
- Occlusion culling: two-phase Hi-Z, off by default, needs a depth prepass, incompatible with deferred shading [V30].
- Meshlets: feature `meshlet` is labelled experimental; BVH culling since 0.17 (130k instances of an 870k-triangle mesh in about 3.5 ms on an RTX 4070 [V27]); needs `TEXTURE_INT64_ATOMIC`, "works only on the Vulkan and Metal backends", no MSAA [V29]. Not DX12, not browser. 0.20 added raw mesh-shader pipelines, "not supported on web platforms" [V26].
- Browser: the examples README says WebGPU support "is currently experimental" [V31]. GPU culling requires `INDIRECT_FIRST_INSTANCE | IMMEDIATES`, 10 storage buffers and 12 storage textures per stage; otherwise the mode is `PreprocessingOnly` [V28]. wgpu's browser backend maps features by name and no WebGPU feature is named immediates [V5][V10], so Bevy 0.20 in a browser runs without GPU frustum or occlusion culling (source-read, not run). The same file notes that on WebGPU "immediate support can't be guaranteed" [V28].
- Architecture: retained render world [V33]; 0.19 replaced the render graph with ECS schedules, breaking custom passes [V25]; 0.17 decoupled cameras, meshes and lights from `bevy_render` so another renderer can replace it [V27].
- Missing upstream for CAD: `Transform` is f32 [V33], and f64 needs third-party `big_space`, whose README maps 0.13 to Bevy 0.19 with only a 0.14 release candidate two months after 0.20 [V40]; mesh picking is CPU ray casting [V33]; no section-plane code (grep) [V33]; OIT exists but panics with MSAA [V33]; splats are a third-party plugin [V63].
- Embedding: `App::set_runner` plus `app.update()` lets a host drive frames, and `RenderCreation::Manual` accepts an existing wgpu instance, adapter, device and queue [V32][V33]. By default Bevy owns the winit loop and a render thread; in a web worker winit has to be removed [V41].
- Build cost, from Bevy's CI metrics for the `breakout` example at main on a Ryzen 9 9950X: clean release build 95.6 s with 16 jobs, 166.8 s with 8; native binary 190.9 MB; size-optimized wasm 24.9 MB [V35].
- First-hand accounts. Foresight Spatial Labs: "using bevy and egui to build 3D CAD desktop applications" (2022) [V38]; Bevy's lead says their engine is "already used in production" [V36]; their site claims double-precision, billion-element streaming rendering on desktop and browser [V39] (vendor claim; whether Bevy's stock mesh path is used is not stated). Nominal's 2026-03-17 retrospective on Bevy + egui + Foresight's SDK: gains were performance, asset loaders, and compiling a subset of plugins to WASM for web embedding; costs were incremental compile times despite 50 crates, still migrating to 0.17 two months after 0.18 shipped, idle CPU load until switching to `UpdateMode::Reactive`, and Windows driver bugs [V37]. I found no published account from a team that left Bevy for CAD work.

## 4. Building directly on wgpu

- Rerun: "We have written our own high-level rendering crate on top of wgpu", one code path for native and web [V43]. re_renderer 0.45.0 (2026-12-03), MIT OR Apache-2.0, wgpu 30, "can be used standalone" [V42]. Has: points, lines, instanced meshes, Gaussian splats (CPU-sorted each frame), volumes, a GPU picking layer (64-bit object and instance IDs in an RGBA32 target), jump-flood outlines, a WebGL tier. Lacks: frustum and occlusion culling, indirect draws, LOD (grep of the 0.45.0 source). It assumes "most data may change every frame", the opposite of a mostly static CAD scene. Four minor releases between 2026-10-28 and 2026-12-03; an open issue asks for external depth buffers for compositing with another renderer [V44]. Use it as reference code for picking, outlines and point quads, not as a base.
- Zed merged "gpui: Remove blade, reimplement linux renderer with wgpu" on 2026-02-13. Stated reasons: Blade caused freezes on NVIDIA/Wayland; wgpu is "the de-facto standard" and gets fixes from other projects [V45]. A 2D UI case; it supports wgpu as the portability layer.
- Tiny Glade and Tunnet: bevy_ecs plus a custom renderer [U: third-party list, source 62].

## 5. Other Rust options

| Project | State | Fit |
|---|---|---|
| rend3 0.3.0 | Archived, last commit 2024-05 [V46] | No |
| kajiya | Archived 2025-07 [V50] | No |
| three-d 0.19.0 (2026-04) | Alive [V47] | No: OpenGL 3.3 / WebGL2 / GLES3 only |
| Fyrox 1.0.1 (2026-03) | Alive [V48] | No: full engine and editor, default backend OpenGL; a wgpu backend is on master as 2.0.0-rc.1 |
| Blade 0.9.0 (2026-09) | Alive [V49] | No: Vulkan/Metal/GLES/WebGL2, no DX12, no WebGPU; Zed left it [V45] |
| renderling | Alive, wgpu 30 [V51] | Not yet: "alpha"; frustum culling done, occlusion culling "in progress"; shaders in rust-gpu |

Two web searches found no published crate that provides meshlet or visibility-buffer rendering on wgpu.

## 6. Techniques for 1M-part scenes

| Technique | Reference | Under WebGPU |
|---|---|---|
| GPU instance culling + Hi-Z | Haar and Aaltonen 2015 [U57]; niagara [V53]; Bevy `occlusion_culling` [V30] | Works: compute plus storage buffers. Per-instance and per-meshlet culling run in a browser in [V54]. Multi-draw is missing, see Recommendation |
| Meshlets / cluster LOD | meshoptimizer 1.3 (2026-09-25) upstream [demo/clusterlod.h](https://github.com/zeux/meshoptimizer/blob/master/demo/clusterlod.h), MIT [V52]; Nanite [U56]; Bevy's 64-bit visbuffer notes [V65] | Hierarchy and culling work [V54]. Software raster needs 64-bit atomic min/max: native-only in wgpu [V4]; the spec lists `atomic-vec2u-min-max` [V10], browser status not checked |
| Visibility buffer | Burns and Hunt 2013 [U58] | Works with integer targets; `primitive-index` is an optional feature [V10] |
| Object-ID picking | re_renderer `picking_layer.rs` [V42] | Works, asynchronous readback |
| Selection outlines | Jump flooding, re_renderer `outlines.rs` [V42] | Works |
| Reverse-Z | Reed [V60] | Works: float depth, near plane at 1 |
| Camera-relative f64 | none needed | CPU side: keep f64, upload f32 offsets; shader f64 is Vulkan-only [V4]. Low priority with local coordinates |
| OIT for ghosting | WBOIT [U59]; per-pixel lists in webgpu-samples `a-buffer` [V55] | Both work |
| Section planes + caps | `clip-distances` (optional feature) [V10] or fragment discard; stencil caps as in three.js [V61] | Works, one stencil pass per plane |

## Recommendation

| Option | Browser at 1M parts | CAD passes | Coupling |
|---|---|---|---|
| Full Bevy 0.20 | No GPU culling, per-draw JS calls, no meshlets | Custom, inside Bevy | Bevy `App`/ECS become framework API; 64-117 migration items per release |
| Bevy render crates only | Same, unless the mesh path is rewritten | Custom | Same: `bevy_render` hard-depends on `bevy_app`, `bevy_ecs`, `bevy_asset`, `bevy_window` and about 20 more Bevy crates [V33] |
| Custom on wgpu | Designed for WebGPU core | Custom | wgpu only, breaking about quarterly |

Choose **custom on wgpu**, with two capability tiers (the pattern of re_renderer's `DeviceCapabilityTier` [V42]) and no WebGL2.

```mermaid
flowchart LR
  S[Instances, clusters, materials in storage buffers] --> C[Compute: frustum and Hi-Z cull, LOD select, compact]
  C --> T{Tier}
  T -->|WebGPU core| A[One indexed-indirect draw per bucket, vertices pulled from storage buffers]
  T -->|Native| B[Indirect count, optional binding arrays and mesh shaders]
  A --> V[Visibility and ID buffer]
  B --> V
  V --> P[Shading, picking, outlines, OIT, section caps]
```

The core-tier draw scheme is my design inference from the missing multi-draw; I did not find a wgpu project that ships it.

Main risk: scope. The framework must supply materials, shadows, asset loading and a test matrix over three native backends and three browser engines, which Bevy has today. wgpu's browser backend also lags browsers (immediates: Chrome 2026-06, absent in wgpu 31.0.1).

What would change this:
- A measurement showing Bevy 0.20 holds 60 fps on the factory scene in Chrome on the target GPU.
- The browser target relaxed to small scenes, or a demo needed within weeks: use full Bevy.
- Browsers standardizing multi-draw and Bevy enabling GPU culling on the web.
- Licensing Foresight's engine (they offer source licences [V39]) instead of building.

## Open questions

- Nothing was measured. Prototype both: Bevy 0.20 in Chrome on a 1M-part scene, and the core-tier draw scheme at 4K on the target GPU.
- Safari and Firefox limit tiers and optional features were not checked; only Dawn's.
- No wgpu tracking issue found for browser-backend immediates (two searches).
- A Bevy doc comment says GPU culling is unavailable on DX12 because of wgpu issue 2471, which closed 2025-04-15 [V28][V66]; the code gates only on features and limits. Not tested.
- Whether Rust `meshopt` 0.7.0 exposes clusterlod (a demo header, not library API).
- Not confirmed: publication date of the Chrome 155-156 post; contents of sources 56-59.
- 1B points and splats: see `renderer-pointcloud-splat.md`.

## Sources

1. https://github.com/gfx-rs/wgpu/blob/v31.0.1/CHANGELOG.md
2. https://github.com/gfx-rs/wgpu/releases
3. https://github.com/gfx-rs/wgpu/blob/v31.0.1/README.md
4. https://github.com/gfx-rs/wgpu/blob/v31.0.1/wgpu-types/src/features.rs
5. https://github.com/gfx-rs/wgpu/blob/v31.0.1/wgpu/src/backend/webgpu.rs (also v30.0.2)
6. https://github.com/gfx-rs/wgpu/tree/v31.0.1/wgpu-hal/src and https://github.com/gfx-rs/wgpu/tree/v31.0.1/naga/src/back
7. https://github.com/gfx-rs/wgpu/blob/v31.0.1/wgpu-types/src/limits.rs
8. https://crates.io/api/v1/crates/wgpu (same API for the other crates)
9. https://github.com/gpuweb/gpuweb/wiki/Implementation-Status (edited 2026-10-02)
10. https://github.com/gpuweb/gpuweb/blob/main/spec/index.bs (commit 3a0b16f7, 2026-12-04)
11. https://github.com/gpuweb/gpuweb/tree/main/proposals
12. https://developer.chrome.com/docs/web-platform/webgpu/news
13. https://developer.chrome.com/blog/new-in-webgpu-149-150
14. https://developer.chrome.com/blog/new-in-webgpu-131
15. https://developer.chrome.com/blog/new-in-webgpu-155-156
16. https://developer.chrome.com/blog/new-in-webgpu-121
17. https://www.firefox.com/en-US/firefox/147.0/releasenotes/ (and 141.0 to 163.0)
18. https://github.com/Fyrd/caniuse/blob/main/features-json/webgpu.json
19. https://github.com/WebAssembly/website/blob/main/features.json
20. https://github.com/WebAssembly/spec/blob/main/document/js-api/index.bs
21. https://developer.mozilla.org/en-US/docs/Web/JavaScript/Reference/Global_Objects/SharedArrayBuffer
22. https://github.com/RReverser/wasm-bindgen-rayon
23. https://github.com/google/dawn/blob/main/src/dawn/native/Limits.cpp
24. https://github.com/bevyengine/bevy/releases
25. https://bevy.org/news/bevy-0-19/
26. https://bevy.org/news/bevy-0-20/
27. https://bevy.org/news/bevy-0-17/
28. https://github.com/bevyengine/bevy/blob/v0.20.1/crates/bevy_render/src/batching/gpu_preprocessing.rs
29. https://github.com/bevyengine/bevy/blob/v0.20.1/crates/bevy_pbr/src/meshlet/mod.rs
30. https://github.com/bevyengine/bevy/blob/v0.20.1/crates/bevy_render/src/occlusion_culling/mod.rs
31. https://github.com/bevyengine/bevy/blob/v0.20.1/examples/README.md
32. https://github.com/bevyengine/bevy/blob/v0.20.1/crates/bevy_render/src/settings.rs
33. https://github.com/bevyengine/bevy/tree/v0.20.1/crates (bevy_render/Cargo.toml, bevy_transform, bevy_picking/src/mesh_picking, bevy_core_pipeline/src/oit, bevy_app/src/app.rs)
34. https://bevy.org/learn/migration-guides/
35. https://metrics.bevy.org/compile-stats.html, https://github.com/bevyengine/twitcher
36. https://bevy.org/news/bevys-sixth-birthday/
37. https://nominal.io/blog/nominal-connect-shipping-realtime-desktop-software-with-rust-bevy-and-egui
38. https://github.com/bevyengine/bevy/discussions/5522
39. https://www.fslabs.ca/ and https://www.fslabs.ca/spatialengine
40. https://github.com/aevyrie/big_space
41. https://nickb.dev/blog/a-bevy-app-entirely-off-the-main-thread/
42. https://github.com/rerun-io/rerun/tree/0.45.0/crates/ui_tools/re_renderer
43. https://github.com/rerun-io/rerun/blob/0.45.0/ARCHITECTURE.md
44. https://github.com/rerun-io/rerun/issues/13045
45. https://github.com/zed-industries/zed/pull/46758
46. https://github.com/BVE-Reborn/rend3
47. https://github.com/asny/three-d
48. https://github.com/FyroxEngine/Fyrox
49. https://github.com/kvark/blade
50. https://github.com/EmbarkStudios/kajiya
51. https://github.com/schell/renderling
52. https://github.com/zeux/meshoptimizer/blob/master/demo/clusterlod.h
53. https://github.com/zeux/niagara
54. https://github.com/Scthe/nanite-webgpu
55. https://github.com/webgpu/webgpu-samples/tree/main/sample/a-buffer
56. https://advances.realtimerendering.com/s2021/Karis_Nanite_SIGGRAPH_Advances_2021_final.pdf
57. https://advances.realtimerendering.com/s2015/aaltonenhaar_siggraph2015_combined_final_footer_220dpi.pdf
58. https://jcgt.org/published/0002/02/04/
59. https://jcgt.org/published/0002/02/09/
60. https://www.reedbeta.com/blog/depth-precision-visualized/
61. https://github.com/mrdoob/three.js/blob/dev/examples/webgl_clipping_stencil.html
62. https://github.com/ThierryBerger/bevy_awesome_prod
63. https://github.com/mosure/bevy_gaussian_splatting
64. https://github.com/gpuweb/gpuweb/issues/5175 and https://github.com/gpuweb/gpuweb/issues/1354
65. https://jms55.github.io/posts/2025-03-27-virtual-geometry-bevy-0-16/
66. https://github.com/gfx-rs/wgpu/issues/2471
