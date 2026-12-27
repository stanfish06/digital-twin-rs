# crates/dt-renderer

Renders a prepared scene (meshes cut into clusters, instances, materials) with GPU culling (CPU culling on WebGL2), a visibility buffer, procedural PBR materials, image-based lighting, cascaded sun shadows, GTAO, tone mapping and FXAA. Read `docs/architecture.md` (Renderer) and records D2, D3, D19 to D22, D38, D45 and D56 in `docs/design.md`.

## Layout

- `src/scene.rs`: `build` turns `MeshInput` and `InstanceInput` into a `RenderScene`: welds vertices by position and normal, builds the LOD chain and clusters (meshopt, native only). `to_bytes` and `from_bytes` write and read the scene file the browser build loads.
- `src/material.rs`: the 64-byte `Material` record, `Pattern` and presets (paint, galvanized, stainless, aluminum, zinc plated, black oxide, cast iron, concrete, rubber, wood, plastic).
- `src/table.rs`: `Tier` (`Core` or `WebGl2`, read from the device limits) and `Table`, a scene table stored as a storage buffer or an integer texture.
- `src/cull.rs`: `CpuCull`, the culling of `select` and `cull` on the CPU for `Tier::WebGl2`.
- `src/env.rs`: `EnvImage` (procedural sky or Radiance `.hdr`), sun extraction, SH9 irradiance, and `EnvGpu::bake` (cube map, GGX prefilter, DFG table).
- `src/shadow.rs`: cascade splits and fitting, frustum planes.
- `src/renderer.rs`: `Renderer`, `Settings`, `Camera` (`up`: +Z, or +Y when looking along Z), `Lighting`; pipelines, bind groups and the frame graph in `encode`; `InstanceStyle` (color, flags, outline), `Path` ribbons (`set_paths`), `ParticleCloud` instanced GPU billboards (`set_particle_clouds`), `Overlay` panels with `Backdrop` blur, `Glass`, custom `R16Float` silhouette SDF, `OverlayDither` scene tones and opening (D36), `OverlaySurface` 3D curved/perspective projection and glow (`encode_overlays`).
- `src/scan.rs`: scans as Gaussian disks (D45): `ScanTree`, `ScanDraw` (`Renderer::set_scans`), the pool of chunks (`load_scan_chunk`, `wanted_scan_chunks`), the choice of chunks and detail per frame, the depth, color and resolve passes, and disk ids for picks.
- `src/splat.rs`: trained splats: `SplatBuffers` with `write_chunk`, `SplatDraw` (`Renderer::set_splats`), chunk culling and the budget, the project, draw, composite, depth and pick passes. `src/sort.rs`: the GPU radix sort; THIRD_PARTY.md holds the licenses of its sources.
- `src/see_through.rs`: `SeeThroughPass`, the peeled layers of see-through parts, shaded and blended over HDR (D56); both tiers.
- `src/map.rs`: `MapPass`, the site map of a panel: `MapBuffers`, `MapTarget`, one textured draw into a texture of its own, apart from `Renderer`.
- `src/blend.rs`: `BlendPass`, two pictures of the target's size blended by a `BlendStyle` for transitions (D55); both tiers.
- `src/gpu.rs`: wgpu helpers and `wgsl_section`.
- `src/shaders/`: `common` (shared structs), `fetch_storage` and `fetch_texture` (the `load_*` table reads of each tier), `select` and `cull` (instance and cluster culling), `raster` (visibility and shadow depth), `pattern` (procedural surfaces), `brdf`, `shade` (material and lighting pass), `outline` (part outlines added to HDR), `path` (ribbons into HDR), `particle` (velocity-aligned particle billboards into HDR), `scan` (disks of scanned surfaces), `splat` and `sort` (trained splats), `tone` (the tone curve and its inverse), `ao`, `post` (tone map, FXAA, backdrop downsample), `overlay` (UI panels, liquid glass ported from github.com/bilalgursen/liquid-glass), `pick`, `env` (bake passes), `blend` (transitions), `bayer` (the dither matrix of `overlay` and `blend`).

## Rules

- Use only WebGPU core features and default limits (D2): at most 8 storage buffers per stage, 4 bind groups, no filtering of `rgba32float`.
- Everything except the compute cull, scans and splats also runs on WebGL2 (D38). Read scene tables through `load_*`, keep `src/cull.rs` equal to `select.wgsl` and `cull.wgsl`, and read depth with `textureSampleLevel` through the non-filtering `near` sampler: `textureLoad` on a depth texture returns 0 on WebGL2. `make test` translates the shaders to GLSL ES 3.0; `make webgl-check` compares the pictures. `overlay` does not run on WebGL2 yet and still uses `textureLoad`.
- A WGSL module may not declare two resources at the same group and binding. Files with several entry points that bind differently (`env`, `ao`, `post`) are split into `//@ name` sections; `wgsl_section` builds one module per section.
- Chromium's compiler (Tint) is stricter than naga: mixing `*` with `^`, `&` or `|` needs parentheses. `make test` validates every module with naga only, so a shader change also needs `make viewer-web-shots`.
- `CameraUniform` and `LightingUniform` in `renderer.rs` mirror `Camera` and `Lighting` in `src/shaders/common.wgsl` field for field. Change both together. Cameras sit at a 512-byte stride for dynamic offsets.
- Materials are object-space procedural patterns with no UVs (D19). Pattern detail fades with the pixel footprint and its lost slope variance goes into roughness; keep that when adding a pattern.
- Shadow cascades reuse the cluster cull path in orthographic mode (`camera.proj.x = 1`) with their own, smaller list set (D20).
- `Renderer` keeps a CPU copy of the instance buffer for hidden-bit uploads. Write instance records only through `set_instances` and `set_styles`, which keep the copy in sync. `set_instances` may give an instance another mesh; it tracks what the instances can put into the cull lists and rebuilds the lists when they are too small.
- An instance's mesh word carries `INSTANCE_HIDDEN` and `INSTANCE_SEE_THROUGH` in its top bits: mask it with `INSTANCE_MESH`. A pass that reads the visibility buffer sees only solid parts (D56).
- `undo_pbr_neutral` in `tone.wgsl` inverts `pbr_neutral` beside it. Change both together. Bright, saturated splat and scan colors are negative channels in HDR.
- `splat.wgsl` converts 16-bit floats by hand: `unpack2x16float` and `pack2x16float` are missing on some Vulkan drivers, and the shader test refuses them.
- The splat pick lists the splats under the pixel before splats write their depth, since the scene can hide some of them only by the depth from before.
- A rendering change is handed over with viewer screenshots of the affected views, native and Chromium (`docs/testing.md` (Rules)).
