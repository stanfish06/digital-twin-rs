# bench-g1 - 门槛 G1：cluster 绘制原型与 Bevy 基线

[English](bench-g1.md) | 简体中文

门槛 G1 为[设计决策](design.zh.md)中的 D1（自研 wgpu 渲染器替代 Bevy）和 D3（基于可见性缓冲区的 cluster 顶点拉取）提供决策依据。

## 方法

所有基准测试均渲染 `dt-scenegen` 生成的场景（随机种子 1，variety 为 8），通过 `g1-common::ViewRunner` 遍历相同的五个视角。每个视角运行 120 帧预热、300 帧测量（以下运行采用 60/120）和一帧截图。窗口分辨率为 1920x1080，关闭垂直同步，通过忙循环驱动帧。

- GPU 时间：通过各渲染通道前后的时间戳查询获取，取测量帧的 p50。`cluster` 总时间从第一个通道开始到最后一个通道结束。`bevy` 总时间为 Bevy 顶层 `RenderDiagnosticsPlugin` 时间区间之和。
- 帧时间：连续帧之间的实际时间，取 p50。
- `work_overflow` 或 `cluster_overflow` 非零的运行无效，因为存在几何体丢失。

```mermaid
flowchart LR
  I[instances] -->|cull_instances: frustum, min_px, LOD pick| W[work list: instance, cluster]
  W -->|cull_clusters: frustum| B[4 lists by cluster size 16/32/64/128]
  B -->|write_draws| D[4 indirect draws]
  D -->|geometry pass| V[visibility buffer: entry, triangle]
  V -->|shade pass| S[swapchain]
```

`looped`（`bench-cluster --draw looped`）是 D3 的对照方案。它采用相同的实例筛选方式（视锥体、小部件剔除、LOD 选择），然后按网格 LOD 对可见实例分组，并通过顶点和索引缓冲区为每个 LOD 执行一次 `draw_indexed_indirect`。CPU 每帧为每个 LOD 发出一次绘制，即使该 LOD 没有可见实例。几何通道写入（实例条目、八面体编码的面法线），而 cluster 方案写入（cluster 条目、三角形）；两者使用相同的着色光照方式。两种模式的截图在每通道 255 个级别中最多相差 1 级。

```mermaid
flowchart LR
  I[instances] -->|count_lods: same selection, atomic count per LOD| C[per-LOD counts]
  C -->|prefix_lods: one workgroup scan| A[draw args: instance_count, first_instance]
  I -->|scatter_lods| L[instance ids grouped by LOD]
  A -->|one draw_indexed_indirect per LOD| V[visibility buffer: entry, normal]
  L --> V
  V -->|shade pass| S[swapchain]
```

`bevy` 使用原版 Bevy 0.20.1：GPU 预处理和间接绘制、16 个共享 `StandardMaterial`、一个无阴影的定向光源，关闭 MSAA 与色调映射，不使用 LOD。`bevy-occl` 在此基础上加入深度预通道以及两阶段遮挡剔除。

运行命令：

```sh
make g1-cluster PARTS=1000000 ARGS="--frames 120 --warmup 60"
make g1-looped PARTS=1000000 ARGS="--frames 120 --warmup 60"
make g1-bevy PARTS=1000000 ARGS="--frames 120 --warmup 60"
make g1-bevy PARTS=1000000 ARGS="--frames 120 --warmup 60 --occlusion"
make g1-summary
# 100 万部件下扫描网格数量
make g1-cluster PARTS=1000000 ARGS="--frames 120 --warmup 60 --variety 512 --out bench/results/variety/cluster-1000000-v512.json"
make g1-looped PARTS=1000000 ARGS="--frames 120 --warmup 60 --variety 512 --out bench/results/variety/looped-1000000-v512.json"
```

## 原生运行结果：Radeon 780M（RADV，Vulkan）

所有运行均使用 120 个测量帧。`cluster` 和 `looped` 连续运行，Bevy 各列来自更早的一次测试。时间单位为 ms，取 p50。

| 部件数 | 视角 | cluster GPU | looped GPU | Bevy GPU | Bevy + occlusion GPU | cluster 帧时间 | looped 帧时间 | Bevy 帧时间 | Bevy + occlusion 帧时间 |
|---:|---|---:|---:|---:|---:|---:|---:|---:|---:|
| 10,000 | overview | 0.43 | 0.43 | 0.93 | 1.66 | 0.48 | 0.52 | 1.81 | 2.84 |
| 10,000 | aisle | 0.77 | 0.72 | 1.06 | 1.50 | 0.86 | 0.72 | 1.74 | 2.97 |
| 10,000 | closeup | 0.90 | 1.02 | 1.01 | 1.48 | 0.95 | 1.03 | 1.68 | 3.07 |
| 10,000 | mezzanine | 0.46 | 0.48 | 0.97 | 1.69 | 0.50 | 0.51 | 1.61 | 2.95 |
| 10,000 | flythrough | 0.54 | 0.53 | 1.02 | 1.88 | 0.58 | 0.56 | 1.69 | 3.27 |
| 100,000 | overview | 1.15 | 1.02 | 5.55 | 11.3 | 1.22 | 1.09 | 6.21 | 12.9 |
| 100,000 | aisle | 1.34 | 1.36 | 3.23 | 4.15 | 1.51 | 1.67 | 3.75 | 5.97 |
| 100,000 | closeup | 1.40 | 1.47 | 2.30 | 3.24 | 1.45 | 1.55 | 3.03 | 5.13 |
| 100,000 | mezzanine | 1.40 | 1.41 | 3.47 | 5.94 | 1.44 | 1.44 | 4.03 | 8.17 |
| 100,000 | flythrough | 1.26 | 1.24 | 3.24 | 5.52 | 1.33 | 1.29 | 4.12 | 7.43 |
| 1,000,000 | overview | 5.46 | 5.08 | 52.1 | 104.1 | 6.04 | 6.21 | 54.8 | 108.5 |
| 1,000,000 | aisle | 4.53 | 4.15 | 15.9 | 19.7 | 4.95 | 4.45 | 16.8 | 22.1 |
| 1,000,000 | closeup | 4.77 | 4.26 | 12.1 | 16.7 | 5.50 | 4.62 | 13.9 | 19.2 |
| 1,000,000 | mezzanine | 4.31 | 4.29 | 16.4 | 27.2 | 4.74 | 4.72 | 17.4 | 29.8 |
| 1,000,000 | flythrough | 4.44 | 4.14 | 16.3 | 26.0 | 4.99 | 4.70 | 18.2 | 28.4 |

按不同网格数量（`--variety`）测量 100 万部件场景的 D3：8 对应 153 个网格与 539 个 LOD 绘制，64 对应 816 个网格与 2,460 个绘制，512 对应 3,111 个网格与 9,185 个绘制。GPU 时间单位为 ms，取 p50。

| variety | 视角 | 剔除 cluster | 剔除 looped | 几何 cluster | 几何 looped | 总时间 cluster | 总时间 looped | 帧时间 cluster | 帧时间 looped |
|---:|---|---:|---:|---:|---:|---:|---:|---:|---:|
| 8 | overview | 2.73 | 2.75 | 2.29 | 1.95 | 5.46 | 5.08 | 6.04 | 6.21 |
| 8 | aisle | 2.36 | 2.45 | 1.85 | 1.43 | 4.53 | 4.15 | 4.95 | 4.45 |
| 8 | closeup | 2.53 | 2.41 | 1.87 | 1.52 | 4.77 | 4.26 | 5.50 | 4.62 |
| 8 | mezzanine | 2.15 | 2.37 | 1.78 | 1.57 | 4.31 | 4.29 | 4.74 | 4.72 |
| 8 | flythrough | 2.29 | 2.37 | 1.77 | 1.42 | 4.44 | 4.14 | 4.99 | 4.70 |
| 64 | overview | 3.07 | 2.61 | 3.30 | 2.13 | 6.92 | 5.20 | 7.50 | 6.32 |
| 64 | aisle | 2.35 | 2.64 | 1.93 | 1.62 | 4.61 | 4.56 | 5.07 | 5.10 |
| 64 | closeup | 2.05 | 2.52 | 1.66 | 1.80 | 4.04 | 4.67 | 4.43 | 5.28 |
| 64 | mezzanine | 2.15 | 2.53 | 1.93 | 1.83 | 4.50 | 4.75 | 4.99 | 5.36 |
| 64 | flythrough | 2.21 | 2.56 | 1.79 | 1.70 | 4.29 | 4.71 | 4.94 | 5.58 |
| 512 | overview | 3.27 | 2.67 | 3.85 | 2.60 | 7.63 | 5.75 | 8.32 | 6.61 |
| 512 | aisle | 2.17 | 2.54 | 2.14 | 1.93 | 4.61 | 4.76 | 4.97 | 5.18 |
| 512 | closeup | 2.08 | 2.60 | 1.88 | 2.61 | 4.29 | 5.59 | 4.67 | 6.19 |
| 512 | mezzanine | 2.12 | 2.64 | 2.70 | 2.91 | 5.19 | 5.93 | 5.81 | 6.57 |
| 512 | flythrough | 2.26 | 2.66 | 2.59 | 2.58 | 5.12 | 5.65 | 5.89 | 6.33 |

100 万部件场景的 cluster 渲染器（计数与运行次数无关；通道时间来自更早的一次测试）：

| 视角 | 可见实例 | 绘制 cluster 数 | LOD 三角形数 | 三角形槽位 | 剔除 ms | 几何 ms | 着色 ms |
|---|---:|---:|---:|---:|---:|---:|---:|
| overview | 253,332 | 253,332 | 1,566,998 | 4,120,864 | 2.50 | 2.18 | 0.37 |
| aisle | 124,264 | 124,272 | 864,453 | 2,135,520 | 2.00 | 1.63 | 0.25 |
| closeup | 91,460 | 91,496 | 663,241 | 1,602,848 | 1.87 | 1.47 | 0.27 |
| mezzanine | 120,746 | 120,754 | 835,446 | 2,072,288 | 1.97 | 1.65 | 0.33 |
| flythrough | 253,332 | 253,332 | 1,566,998 | 4,120,864 | 1.99 | 1.58 | 0.30 |

100 万部件场景的 Bevy 通道时间（ms）：

| bench | 视角 | early_mesh_preprocessing | early prepass | late_mesh_preprocessing | main_opaque_pass_3d | 总时间 |
|---|---|---:|---:|---:|---:|---:|
| bevy | overview | 26.3 | - | - | 25.0 | 52.1 |
| bevy | aisle | 6.85 | - | - | 8.43 | 15.9 |
| bevy-occl | overview | 54.8 | 22.6 | 0.23 | 24.8 | 104.1 |
| bevy-occl | aisle | 8.46 | 1.08 | 8.04 | 1.22 | 19.7 |

## 结论

- 在 100 万部件场景中，cluster 原型各视图的 GPU 时间为 4.3 至 5.5 ms，Bevy 为 12 至 52 ms。
- D3：默认场景（153 个网格）下，100 万部件的各视角中，looped 绘制速度与 cluster 相同或更快（4.1 至 5.1 ms 对 4.3 至 5.5 ms）。剔除成本相同；由于填充，cluster 几何通道慢 0.2 至 0.4 ms。
- 3,111 个网格（9,185 个 LOD 绘制）时，cluster 在五个视角中的四个更快（aisle 4.61 对 4.76、closeup 4.29 对 5.59、mezzanine 5.19 对 5.93、flythrough 5.12 对 5.65）。在 overview 中，looped 依然更快（5.75 对 7.63），此视角的 cluster 几何通道绘制的填充最多。
- looped 几何成本随绘制次数（包括空绘制）增加，cluster 成本随填充槽位增加。780M（Vulkan）上的性能交叉点约介于 800 至 3,000 个不同网格之间。
- 两种方案的工作量存在差异。原型按实例选择 LOD（误差 1 px），跳过小于 1 px 的部件，overview 绘制 157 万个三角形。Bevy 以完整细节绘制视锥体内每个实例（最多 1.12 亿个三角形）。测得的差距同时反映 LOD、小部件剔除和绘制方案的影响。
- 在 overview 中，Bevy 的 `early_mesh_preprocessing`（逐实例 GPU 剔除与变换上传）处理 100 万实例耗时 26 ms，与其不透明物体通道相当。
- Bevy 的遮挡剔除将 aisle 的不透明通道时间从 8.4 ms 降至 1.2 ms，但增加了一个与早期预处理成本相当的后期预处理通道，因此各视角总时间均上升。
- Cluster 填充：overview 为 157 万个实际三角形绘制 412 万个三角形槽位（2.6 倍）。生成网格的粗粒度 LOD 产生的 cluster 中三角形数量远小于 16。
- 在 100 万部件场景中，cluster 剔除（实例通道加 cluster 通道）开销最大，为 1.9 至 2.5 ms。

## 浏览器运行：Chromium（Vulkan 上的 WebGPU），Radeon 780M

两个基准测试均构建为 wasm32，在 flake 的 Chromium 中运行。`g1-serve` 提供 `target/web`，使用独立配置文件打开页面，并通过 POST 接收报告和截图。

```mermaid
sequenceDiagram
  participant M as make g1-web-*
  participant S as g1-serve
  participant B as Chromium page (wasm)
  M->>M: build wasm, wasm-bindgen; bench-cluster --export-scene
  M->>S: start with --open page?args=...
  S->>B: launch dt-browser with bench flags
  B->>S: GET page, wasm, scene file
  B->>S: POST /log, /results/<report and PNGs>
  B->>S: POST /done
  S->>B: close browser, exit
```

- bench-cluster 加载在原生环境准备的场景（meshoptimizer 无法构建为 wasm32）。Bevy 在 wasm 中生成场景。
- Chrome 将 requestAnimationFrame 限制在显示刷新率内，即使启用 `--disable-gpu-vsync --disable-frame-rate-limit` 或在 X11 下也是如此。因此两个基准测试均通过 `ControlFlow::Poll` 驱动帧（Bevy 使用 `UpdateMode::reactive(0)`）。bench-cluster 最多允许 2 个在途帧，Bevy 无此限制。
- `synced_frame_ms`：从 GPU 完成首个测量帧之前提交的工作，到完成最后一个测量帧之间的时间，除以帧数。即使 CPU 超前 GPU，它仍然有效。Bevy 在 WebGPU 上不提供通道时间戳，因此仅采用此指标与 `frame_ms`。
- 浏览器中的 `frame_ms` 分辨率为 0.1 ms（无跨源隔离的 `performance.now`）。
- 截图与原生结果匹配：bench-cluster 像素完全一致，Bevy 视觉一致。

```sh
make g1-web-cluster PARTS=1000000 ARGS="--frames 120 --warmup 60"
make g1-web-cluster PARTS=1000000 ARGS="--frames 120 --warmup 60 --draw looped"
make g1-web-bevy PARTS=1000000 ARGS="--frames 120 --warmup 60"
make g1-web-bevy PARTS=1000000 ARGS="--frames 120 --warmup 60 --occlusion"
```

时间单位为 ms，除 `synced` 外取 p50。GPU 总时间为各通道时间戳差值之和（仅 bench-cluster）。

| 部件数 | 视角 | cluster synced | looped synced | Bevy synced | Bevy + occlusion synced | cluster 帧时间 | looped 帧时间 | Bevy 帧时间 | Bevy + occlusion 帧时间 | cluster GPU | looped GPU |
|---:|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| 10,000 | overview | 1.91 | 1.97 | 4.53 | 5.30 | 1.20 | 1.50 | 4.50 | 5.20 | 0.75 | 0.76 |
| 10,000 | aisle | 1.97 | 2.00 | 4.28 | 5.05 | 2.70 | 2.60 | 4.30 | 5.00 | 1.04 | 1.03 |
| 10,000 | closeup | 2.04 | 2.17 | 4.20 | 4.82 | 2.90 | 2.90 | 4.10 | 4.60 | 1.21 | 1.32 |
| 10,000 | mezzanine | 1.74 | 2.06 | 4.24 | 4.92 | 1.50 | 1.40 | 4.30 | 4.90 | 0.79 | 0.81 |
| 10,000 | flythrough | 1.84 | 1.95 | 4.26 | 5.10 | 2.80 | 1.80 | 4.20 | 4.90 | 0.93 | 0.93 |
| 100,000 | overview | 2.48 | 2.41 | 11.6 | 12.4 | 3.00 | 3.00 | 11.3 | 12.2 | 1.42 | 1.30 |
| 100,000 | aisle | 2.73 | 2.64 | 9.46 | 10.5 | 3.00 | 3.10 | 8.90 | 9.90 | 1.70 | 1.64 |
| 100,000 | closeup | 2.60 | 2.81 | 9.02 | 9.74 | 3.00 | 3.10 | 8.20 | 8.80 | 1.59 | 1.75 |
| 100,000 | mezzanine | 2.51 | 2.55 | 11.3 | 12.7 | 3.00 | 3.10 | 9.00 | 9.90 | 1.66 | 1.68 |
| 100,000 | flythrough | 2.54 | 2.56 | 13.5 | 14.6 | 3.00 | 3.10 | 10.1 | 10.9 | 1.58 | 1.56 |
| 1,000,000 | overview | 7.46 | 5.98 | 79.0 | 84.5 | 7.10 | 5.90 | 76.2 | 80.7 | 5.49 | 4.47 |
| 1,000,000 | aisle | 5.80 | 5.73 | 71.4 | 75.0 | 5.60 | 5.60 | 50.3 | 51.9 | 4.33 | 4.19 |
| 1,000,000 | closeup | 5.72 | 6.05 | 52.1 | 55.0 | 5.40 | 5.70 | 47.0 | 48.2 | 4.11 | 4.36 |
| 1,000,000 | mezzanine | 6.06 | 6.05 | 186.6 | 199.0 | 5.80 | 5.80 | 49.8 | 51.3 | 4.41 | 4.41 |
| 1,000,000 | flythrough | 6.53 | 6.28 | 227.6 | 254.2 | 6.10 | 5.70 | 59.1 | 65.5 | 4.30 | 4.25 |

100 万部件的 mezzanine 和 flythrough 的 Bevy synced 值（187 至 254 ms）受前面视角积压的 GPU 工作影响而偏高：Bevy 不受限制地超前 GPU，排队工作减慢后续帧。单独运行（`--views mezzanine`）时，mezzanine 的 synced 为 51 ms，frame 为 50 ms。100 万部件下使用 Bevy 的 frame 列。

浏览器中 100 万部件、3,111 个网格的 D3 测量（`--variety 512`，9,185 个 LOD 绘制）：

| 视角 | 几何 cluster | 几何 looped | GPU 总时间 cluster | GPU 总时间 looped | synced cluster | synced looped |
|---|---:|---:|---:|---:|---:|---:|
| overview | 3.39 | 2.19 | 7.04 | 5.30 | 8.89 | 7.13 |
| aisle | 1.98 | 1.75 | 4.69 | 4.80 | 6.27 | 6.59 |
| closeup | 1.76 | 2.39 | 4.34 | 5.50 | 5.97 | 7.26 |
| mezzanine | 2.55 | 2.63 | 5.25 | 5.73 | 7.18 | 7.96 |
| flythrough | 2.38 | 2.26 | 5.26 | 5.37 | 7.55 | 7.50 |

浏览器测试结论：

- D1：Bevy 在 Chrome 中的 1 万部件（4.1 至 5.3 ms）和 10 万部件（8.2 至 14.6 ms）场景满足 16.6 ms 预算，100 万部件场景的各视角帧时间则为 47 至 81 ms。遮挡剔除在每行均更慢。cluster 原型在 100 万部件时保持 5.7 至 7.5 ms。
- 对 cluster 原型而言，Chrome 相比原生在 1 万部件时每帧增加约 1.2 ms（synced 为 1.7 至 2.0 ms，原生 frame 为 0.5 至 1.0 ms），在 100 万部件时增加 1 至 1.5 ms。
- Chrome 中 D3 的结果与原生一致：100 万部件、153 个网格时，除 closeup 外，looped 与 cluster 相当或更快；3,111 个网格时，cluster 在 aisle、closeup 和 mezzanine 更快，looped 在 overview 更快。在 9,185 个绘制时，Chrome 的单次绘制成本未超过原生 Vulkan。

## 尚未测量

- RTX 3060 参考机器。
