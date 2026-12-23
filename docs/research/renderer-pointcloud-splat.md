# Point clouds and Gaussian splats alongside meshes in one wgpu renderer

English | [简体中文](renderer-pointcloud-splat.zh.md)

Tags: `[n]` = VERIFIED, I read source n (see Sources); `[U]` = UNVERIFIED, reason given. Paper claims are from arXiv abstracts unless full text is cited. Crate versions and dates are from the crates.io API [5]. WASM notes marked "static" mean I read the dependency list; I compiled nothing.

## Answer

Stream points from COPC (one range-readable LAZ 1.4 file with an octree) and convert LAS/LAZ/E57/PCD/PLY to it offline. On native, draw points with a Schuetz-style compute rasterizer (64-bit atomicMin into a storage-buffer framebuffer) fed by an octree point budget; in the browser, fall back to hardware-rasterized octree nodes with eye-dome lighting, because wgpu does not implement WebGPU's new 64-bit atomic min/max feature. For splats, import PLY, SPZ v4 and glTF `KHR_gaussian_splatting` (ratified 2026-09-03), keep an own chunked GPU layout with an LoD tree and a fixed splat budget, and draw sorted quads (GPU radix sort) in the transparent phase, depth-tested against opaque depth. Write the render passes in-house; reuse the I/O crates.

## 1. Point cloud formats and Rust crates

| Format | HTTP range + built-in LOD | Rust crate (version, date) | WASM |
|---|---|---|---|
| LAS/LAZ | No LOD. LAZ is chunked, which COPC builds on [1] | `las` 0.11.2, 2026-10-27, MIT; `laz` 0.14.0, 2026-11-15, Apache-2.0 | static: pure-Rust deps, rayon optional [5] |
| COPC 1.0 | Yes. One LAZ 1.4 file, PDRF 6-8 only; `hierarchy` VLR of 32-byte entries (key, offset, byteSize, pointCount) in pages; first 589 bytes identify the file; `spacing` halves per level [1] | `copc-streaming` 0.2.0, 2026-07-17: async `ByteSource`, incremental hierarchy pages, per-chunk fetch [6]. `copc-reader`/`copc-writer` 0.10.0, 2026-11-08 [7]. `copc-rs` 0.5.0, 2025-05-15: its writer produces wrong LOD distribution per README [7] | copc-streaming README: "No Send requirement on futures - WASM compatible" [6] |
| Entwine EPT 1.1 | LOD yes, but one file per node (`ept-data/D-X-Y-Z` as laz/bin/zst) plus JSON hierarchy; no ranges. `span` sets the per-node voxel grid, e.g. 256 [2] | No dedicated crate found; `voxelkloud-io` 0.5.2 claims Potree v2/COPC/EPT (175 downloads) [5] | [U] not checked |
| Potree 2.0 | Yes. 3 files; the Potree loader sends `Range: bytes=` requests against `hierarchy.bin` and the octree file; optional BROTLI encoding [3] | `potree-rs`, git only, "WASM compatible" per repo description [21] | [U] description only |
| 3D Tiles 1.1 | LOD yes (tile tree, geometric error), one GET per tile. `pnts` is deprecated; points are glTF `POINTS` primitives with meshopt/quantization/Draco [4] | `bevy_3d_tiles` 0.6.0 (2026-11-24, Bevy-bound); `ogc_3d_tiles` 0.1.0 (29 downloads) [5] | [U] |
| E57 | Neither. | `e57` 0.11.15, 2026-12-01, MIT, no unsafe; "ignores index packets" [8] | static: roxmltree, crc32c only [5] |
| PCD / PLY | Neither. | `pcd-rs` 0.13.0, 2026-03-11; `ply-rs-bw` 4.0.1, 2026-07-24 (fork of `ply-rs` 0.1.3, 2020-08-27); `serde_ply` 0.2.2, 2026-03-28 | static: pure-Rust deps [5] |

`pasture-core`/`pasture-io` are at 0.5.0, 2024-06-20 with no later commit on main; `pasture-io` has a non-optional `memmap2` dependency [5], so I expect it not to build for `wasm32-unknown-unknown` [U: inference].

## 2. Point rendering methods and numbers

- **Compute rasterization.** Each point is projected, `(depth << 32) | pointIndex` is packed into a u64, and `atomicMin` writes it to a per-pixel buffer after a non-atomic early depth test; a resolve pass colors pixels. The 2022 version renders batches of 10,240 points per 128-thread workgroup with per-batch frustum culling, LOD and adaptive coordinate precision (typically 10 bits per axis) [9][11].
- **Measured, 2560x1140, ms per frame [9]:** RTX 3090, 1,000M points: GL_POINTS 873.9, compute 8.2, prefetch 6.4, with Potree LOD 1.9, LOD plus high-quality shading 4.5. GTX 1060 3 GB, 69M points: GL_POINTS 72.2, compute 6.5, LOD 2.1, LOD plus HQS 5.3. The GTX 1060 could hold only the 69M set. Memory is about 1.6 GB per 100M points [11]. The 2021 paper reports 796M points at 62-64 fps on an RTX 3090 without LOD [10]. Neither paper measures 4K (8.3 MP).
- **High-quality shading (HQS)** averages overlapping points in a depth range with 64-bit atomic adds; it costs 2-3x the basic path in the table above [9][10]. **Continuous LOD** rebuilds a subsampled vertex buffer per frame at up to 17M points/ms and removes popping [13]. **SimLOD** builds the octree while loading (up to 580M points/s, RTX 4090, CUDA) with 128^3 voxel inner nodes; data must fit GPU memory [12].
- **Potree-style:** octree plus point budget (Potree default 1M; load limit 2x budget), adaptive point size, EDL [3].
- **WebGPU limits.** WGSL atomics are `atomic<u32|i32>`. The WebGPU CRD of 2026-11-16 adds feature `"atomic-vec2u-min-max"`: `atomic<vec2<u32>>` is an unsigned 64-bit value with `atomicStoreMin/Max`, storage buffers only [14][15][16]. Dawn defines `Feature::AtomicVec2uMinMax` [17]. wgpu's CTS skip list says the feature "isn't implemented", and wgpu's own `SHADER_INT64_ATOMIC_MIN_MAX` (Vulkan with VK_KHR_shader_atomic_int64, DX12 SM 6.6+, Metal MSL 2.4+) is "native only" [18]. Default limits: `maxStorageBufferBindingSize` 128 MiB, `maxBufferSize` 256 MiB [14]; at 16 B/point one default binding holds 8.39M points, and a 4K u64 framebuffer is 66 MB.
- **Browser WebGPU:** Chrome 113 (Linux from 144), Chrome Android 121, Firefox 141 on Windows and 145-147 on Apple-silicon macOS (no Linux/Android), Safari 26 [19].
- **Rust/wgpu today.** Rerun `re_renderer` 0.45.0 spans quads in the vertex shader from data textures, no LOD; capacity is min(maxTextureDimension2D, 16384) x maxTextureDimension2D points (67M at 8192, 268M at 16384) [20]. `bevy_pointcloud` (git only: Potree octree LOD, EDL, Potree and COPC streaming) and its crates.io fork `bevy_pointcloud_x` 0.3.0, 2026-11-24 (streaming loaders removed) publish no performance numbers [21]. I found no Rust/wgpu compute point rasterizer [U: two GitHub searches].

## 3. Out-of-core streaming design

Design proposal; the bracketed facts are verified, the rest is my inference.

- **Node = one COPC chunk**, fetched by (offset, byteSize); hierarchy pages load lazily [1]. Re-batch to about 10k points per GPU batch so one workgroup culls one batch [9].
- **Selection:** priority-queue traversal by projected node spacing (`spacing / 2^level` over distance) until the point budget is spent; keep a load limit above the draw budget as Potree does (2x) [3].
- **Cache:** a fixed GPU pool with an LRU page table, as Spark does for splats (16M-splat pool, evicts oldest or least useful chunks) [26]; a CPU cache of decoded nodes; LAZ decoding on worker threads.
- **Attributes:** COPC carries PDRF 6-8, so intensity, classification, GPS time and optionally RGB/NIR [1]. Upload position plus one active 4-byte attribute per point; switching attribute re-uploads visible nodes. `copc-temporal` 0.2.0 filters nodes by GPS-time range before decompression [6].
- **Picking and measuring:** the compute framebuffer already holds depth and point index per pixel [9]; read one pixel back. In the raster path write a per-point ID target, as Rerun does [20]. Resolve the picked index to the f64 LAS coordinate on the CPU; f32 GPU positions should be node-relative.

## 4. Splat formats (late 2026)

- **INRIA PLY:** universal source format; log-space scale, pre-sigmoid opacity [25]. **.splat** has no spherical harmonics; **.ksplat**'s project is "no longer in active development" [37]. Skip both.
- **SPZ (Niantic, MIT):** file-format version 4 is the writer default: ZSTD, 32-byte plaintext header, one independently compressed stream per attribute, extension records; v1-3 (gzip) still load. Latest tagged library release v3.0.0, 2026-05-05 [22].
- **SOG v3 (PlayCanvas):** lossless-WebP attribute images plus `meta.json`, about 15-20x smaller than PLY. **Streamed SOG v1:** `lod-meta.json` binary spatial tree whose leaves map LOD level to a splat range in a SOG chunk [25].
- **glTF `KHR_gaussian_splatting`:** merged 2026-01-27; release candidate announced 2026-02-03 [24]; status changed to "Complete, Ratified by the Khronos Group" on 2026-09-03 [23]. `POINTS` primitive, linear scale, activated opacity, SH degree 0-3, required `colorSpace`. Compression extensions are all open PRs: `_compression_spz_2` (#2531), `_EGSC` (#2605), `_lgsc` (#2551), plus `_wide_gamut_color` (#2539) [23]. CesiumJS already reads `spz_2` [27]; PlayCanvas does not and calls it a draft [25].
- **3D Tiles:** Cesium streams splat tilesets as a 3D Tiles tree with glTF payloads (2026-04-27; 110M-splat example) [27]. Splats are a secondary-scope item of the proposed OGC 3D Tiles 2.0 work item (comment period 2026-06-30 to 07-23), not a published standard [28].
- **OpenUSD:** `UsdVolParticleField3DGaussianSplat` shipped in 26.03; SPZ-to-USD converter in 26.05 [29].
- **MPEG:** Gaussian splat coding amendments to V-PCC and G-PCC are at Committee Draft Amendment stage [30].
- **Canonical internal format:** none of the above. Use an own chunked GPU layout (Spark uses 16 B/splat packed or 32 B/splat with f32 centers [26]) with an LoD tree. Treat glTF KHR as the lossless interchange and SPZ as the compressed one.

## 5. Rust/wgpu splat implementations

All pin wgpu 30; wgpu is at 31.0.1, 2026-12-05 [5].

| Project | Version | License | Features | Sort / raster | WASM | Published numbers |
|---|---|---|---|---|---|---|
| brush [31] | release v0.3.0 (2025-09-14); main active to 2026-11-22 | Apache-2.0 | Trainer plus viewer; PLY, compressed PLY, animated sequences; Mip mode; SH tables to degree 4 | GPU radix sort; compute tile rasterizer on Burn/CubeCL that returns an image tensor, not a wgpu render pass; depends on Burn git main | Yes; README: Chrome 134+ on Windows/macOS | "generally faster than gsplat", no figures |
| wgpu-3dgs-viewer / -core [32] | 0.8.0, 2026-08-23 | MIT OR Apache-2.0 | PLY, SPZ (v4 and SH 0-4 only on unreleased master); multi-model; selection; caller-supplied `depth_stencil` state | GPU radix sort, instanced quads, `ALPHA_BLENDING` | crates.io category `wasm`; native-only deps gated | None |
| web-splat [33] | not on crates.io; tag v1.0.0 (2024-01-18), commits to 2026-10-23 | Apache-2.0 | PLY, compressed NPZ; Mip-Splatting kernel field | GPU radix sort (Fuchsia port), 24-bit keys by default | Yes; WebGL2 fallback renders unsorted | >200 fps RTX 3090, about 130 fps Radeon R9 380, bonsai at 1200x799 |
| bevy_gaussian_splatting [34] | 9.0.1, 2026-11-28, Bevy 0.20 | MIT OR Apache-2.0 | 2DGS, 3DGS, 4DGS; PLY, SOG, Streamed SOG, glTF KHR load/save; LOD and SPZ unchecked on its roadmap | GPU radix default; rayon/std CPU sorts | Yes, WebGPU; web feature set uses SH degree 0 | None |
| Rerun [20] | 0.45.0, 2026-12-03; splats since 0.36.0 (2026-08-10), marked unstable | MIT OR Apache-2.0 | PLY; SH to degree 3; EWA quads from data textures | CPU sort every frame, within one batch only | Yes, including WebGL | None |

## 6. Large splat scenes

- **Shipping designs converge on an LoD tree plus a fixed splat budget.** Spark 2.x (v2.4.0, 2026-10-20): every interior node is a merged splat; a traversal picks the best N splats (default 500K-2.5M by platform) in O(N log N); `.RAD` files stream coarse-to-fine over HTTP ranges into a shared LRU-paged GPU pool; building the tree at load costs 1-3 s per 1M splats [26]. PlayCanvas: Streamed SOG with a global budget (default 1M), GPU sort on WebGPU, worker CPU sort on WebGL, one global sort across all splat objects [25]. Cesium: 3D Tiles hierarchy, WebAssembly CPU sort; a crash above about 16M splats was fixed in 1.140 [27].
- **Research [35]:** Hierarchical 3DGS (2024; code is alpha and the dataset must fit in RAM [36]); Octree-GS (anchor-based, trained that way); LODGE (2025: distance-selected subsets, chunk streaming with opacity blending at borders); A LoD of Gaussians (2025: out-of-core, sequential point trees); Virtual Memory for 3DGS (2025); FilterGS (2026-03: serial tree traversal took over 60% of render time in prior LoD methods); Budgeted-GS (2026-10: post-hoc moment-matched tree, city scene at 1920x1080 in real time on one consumer GPU).
- **Sort-free [35]:** StopThePop re-sorts per tile in a software rasterizer, 4% slower than 3DGS. Weighted-sum rendering needs models optimized for it; 1.23x faster on a mobile GPU. StochasticSplats trades Monte Carlo sample count for speed. None fits a hardware quad pipeline with stock assets [U: my reading of the abstracts].
- **Anti-aliasing:** Mip-Splatting is a training-time 3D filter plus a 2D filter replacing dilation [35]. The renderer must apply matching opacity compensation with the trainer's filter size (0.1 for Mip-Splatting and Brush, 0.3 for gsplat); SPZ, SOG and PLY comments record the flag, glTF does not [25].
- **Cost:** fill rate dominates: dozens to hundreds of blended fragments per pixel; MSAA off [25][26]. Spark's rule of thumb is 1-5M splats on a computer, 10-20M on some desktops [26]. I found no 4K figures [U].

## 7. Compositing

- **Order:** opaque meshes and points (depth write) -> splats (depth test on, depth write off, back-to-front) -> transparent meshes. `wgpu-3dgs-viewer` accepts a depth-stencil state for this [32]; a compute tile rasterizer must sample scene depth inside its kernel, which brush does not offer [31].
- **Transparent meshes:** no exact order against splats exists without per-pixel sorting; sort all splats globally [25], then draw transparent meshes, and document the artifact.
- **Depth and picking:** PlayCanvas splats write no depth, so depth-based post effects fail; its picker renders a separate ID plus depth pass, optionally at quarter resolution, and returns a world point [25]. Do the same: a pick pass with an alpha threshold that writes splat ID and depth.
- **Color:** the Khronos spec defines splat color as display-referred, requires blending before any transfer-function conversion, and says lighting, exposure and tone mapping generally do not apply [23]. Blend splats in their own encoded-color target and composite after tone mapping. PlayCanvas instead runs splats through its tone curve by default, with an opt-out [25].
- **Clipping:** cull by splat center against planes/boxes in the preprocess pass, and discard per fragment for a clean cut [U: design inference, no primary source].

## 8. Drawing raw points as surfaces, and the choice of sort

- **Points to disks.** Neighbours of a point give a plane by principal component analysis; the disk lies in it. GARD-GS lifts lidar points this way (k = 30) and reports 19.56 dB PSNR on MatrixCity Aerial, against 27.43 dB for CityGaussianV2 trained on photos [40]. Surfaces that the scanner missed stay empty.
- **Drawing disks.** Botsch et al. draw opaque disks in three passes: depth, additive accumulation of weighted attributes near that depth, and normalization [41]. It needs no sort, and D45 uses it.
- **Sorts that wait.** `wgpu_sort` spins on earlier partitions (`while true`) and `web-splat` keeps that lookback [42][33]. Apple and ARM GPUs do not guarantee that a spinning workgroup lets others proceed. PlayCanvas uses its one-sweep sort on NVIDIA only and a multipass 4-bit sort elsewhere, which needs at most 5 storage buffers and no subgroups [39].
- **Subgroups.** `brush-sort` needs them, and wgpu 30 does not expose them in browsers [U: read in the wgpu 30.0.1 source, not tested].

## Recommendation

1. **Formats first.** Points: COPC streamed through `copc-streaming` or `copc-reader`; LAS/LAZ and E57 imported with `las`, `laz`, `e57` and converted offline; Potree 2.0 and 3D Tiles later. Splats: PLY, SPZ v4, glTF KHR; SOG later.
2. **Points:** compute rasterizer on adapters with `SHADER_INT64_ATOMIC_MIN_MAX`, HQS optional; otherwise (all browsers, older GPUs) octree nodes as quads with a smaller budget and EDL.
3. **Splats:** quads plus GPU radix sort plus LoD-tree budget on both targets, since WebGPU has compute shaders.
4. **Write the passes in-house.** Every candidate is bound to another frame graph (Bevy, Rerun, Burn) or is a single-model viewer without LoD or streaming, and shared depth, picking IDs, clipping and color handling all reach inside the passes. Port the multipass radix sort of PlayCanvas [39] (MIT; section 8).

**Main risk:** the 1B-point, 60 fps, 4K, mid-range-GPU target has no published measurement behind it. The data points are an RTX 3090 at 2.9 MP and a GTX 1060 limited to 69M points by memory [9], so the point budget must come from a prototype. The browser also gets a second point renderer, which doubles test surface.

## Open questions

1. Which target GPUs expose 64-bit atomic min/max through wgpu, and what point budget holds 16.6 ms at 4K?
2. Does Chrome stable expose `atomic-vec2u-min-max`, and when will naga? It is not in Chrome's "What's New in WebGPU" titles through Chrome 155-156 [38].
3. Cost of a two-pass 32-bit fallback (atomicMin on depth, then write index where depth matches) in WGSL: no measurement found.
4. Does `gltf` 1.4.1, 2024-05-10 parse `KHR_gaussian_splatting:*` attribute names? Not checked.
5. SPZ v4 in Rust: `spz` 0.0.6, 2025-12-23 predates v4 and depends on tokio, memmap2 and libc [5]; `wgpu-3dgs-core` has v4 only on master [32].
6. Maximum storage-buffer sizes browsers actually grant above the 128 MiB default.

## Sources

1. https://copc.io/ (source: https://github.com/copcio/copcio.github.io)
2. https://github.com/connormanning/entwine/blob/master/doc/source/entwine-point-tile.md
3. https://github.com/potree/potree (src/modules/loader/2.0/OctreeLoader.js, src/viewer/viewer.js); https://github.com/potree/PotreeConverter
4. https://github.com/CesiumGS/3d-tiles/blob/main/specification/README.adoc and specification/TileFormats/glTF/README.adoc
5. https://crates.io/api/v1/crates/NAME and /NAME/VERSION/dependencies for each crate named
6. https://github.com/360-geo/copc
7. https://github.com/pka/copc-rs ; https://github.com/roteiro-gis/copc-rust
8. https://github.com/cry-inc/e57
9. https://arxiv.org/abs/2204.01287 (full text: https://ar5iv.labs.arxiv.org/html/2204.01287)
10. https://arxiv.org/abs/2104.07526 (full text: https://ar5iv.labs.arxiv.org/html/2104.07526)
11. https://github.com/m-schuetz/compute_rasterizer
12. https://arxiv.org/abs/2310.03567 ; https://github.com/m-schuetz/SimLOD
13. https://www.cg.tuwien.ac.at/research/publications/2019/schuetz-2019-CLOD/
14. https://www.w3.org/TR/webgpu/ (CRD 2026-11-16)
15. https://www.w3.org/TR/WGSL/ (CRD 2026-11-28)
16. https://github.com/gpuweb/gpuweb/blob/main/proposals/atomic-64-min-max.md
17. https://github.com/google/dawn/blob/main/src/dawn/native/Features.cpp
18. https://github.com/gfx-rs/wgpu/blob/trunk/cts_runner/skip.lst ; https://docs.rs/wgpu/latest/wgpu/struct.Features.html
19. https://github.com/mdn/browser-compat-data/blob/main/api/GPU.json
20. https://github.com/rerun-io/rerun/tree/main/crates/ui_tools/re_renderer/src (renderer/point_cloud.rs, renderer/gaussian_splat.rs, transparent_sort.rs, allocator/data_texture_source.rs); https://github.com/rerun-io/rerun/blob/main/docs/content/changelog/changeset-0-36.md
21. https://github.com/rlamarche/bevy_pointcloud ; https://github.com/Arvikasoft/bevy_pointcloud_x ; https://github.com/rlamarche/potree-rs
22. https://github.com/nianticlabs/spz
23. https://github.com/KhronosGroup/glTF/tree/main/extensions/2.0/Khronos/KHR_gaussian_splatting ; https://github.com/KhronosGroup/glTF/commit/81762cc328b160eafaa0d577dd547a998401ade9 ; https://github.com/KhronosGroup/glTF/pull/2531
24. https://www.khronos.org/news/press/gltf-gaussian-splatting-press-release
25. https://github.com/playcanvas/developer-site/tree/main/docs/user-manual/gaussian-splatting (formats/*, building/lod-streaming.md, performance.md, picking.md, tonemapping.md, anti-aliasing.md, rendering-architecture/renderers.md)
26. https://github.com/sparkjsdev/spark/tree/main/docs/docs (new-features-2.0.md, lod-getting-started.md, performance.md)
27. https://github.com/CesiumGS/cesium/blob/main/CHANGES.md ; https://cesium.com/blog/2026/04/27/3d-gaussian-splats-lod/
28. https://www.ogc.org/requests/ogc-seeks-public-comment-on-proposed-3d-tiles-2-0-community-standard-work-item/
29. https://github.com/PixarAnimationStudios/OpenUSD/blob/dev/CHANGELOG.md
30. https://www.mpeg.org/154th-meeting-of-mpeg/ ; https://www.mpeg.org/standards/Explorations/45/
31. https://github.com/ArthurBrussee/brush (README, Cargo.toml, crates/brush-render, crates/brush-sort)
32. https://github.com/LioQing/wgpu-3dgs-viewer ; https://github.com/LioQing/wgpu-3dgs-core
33. https://github.com/KeKsBoTer/web-splat
34. https://github.com/mosure/bevy_gaussian_splatting
35. arXiv abstracts: 2406.12080, 2403.17898, 2505.23158, 2507.01110, 2506.19415, 2603.23891, 2610.03162, 2402.00525, 2410.18931, 2503.24366, 2311.16493 (https://arxiv.org/abs/ID)
36. https://github.com/graphdeco-inria/hierarchical-3d-gaussians
37. https://github.com/antimatter15/splat ; https://github.com/mkkellogg/GaussianSplats3D
38. https://developer.chrome.com/docs/web-platform/webgpu/news
39. https://github.com/playcanvas/engine/tree/main/src/scene/graphics/radix-sort
40. https://arxiv.org/html/2608.05704
41. https://diglib.eg.org/server/api/core/bitstreams/ab750d74-9535-4a79-833b-6e99b0d5f8c1/content (Botsch et al. 2005)
42. https://github.com/KeKsBoTer/wgpu_sort/blob/master/src/radix_sort.wgsl
