# 渲染核心：wgpu、Bevy 或自研渲染器

[English](renderer-core.md) | 简体中文

标记说明：[Vn] = 已验证，已阅读第 n 条一手来源；「源码阅读」指依据代码得出的结论，未运行验证；[Un] = 未验证，依据记忆引用，仅确认第 n 条来源可访问。版本与日期来自 GitHub releases 及 crates.io API [V8]。

## 结论

直接在 wgpu 31 上构建 GPU 驱动的自研渲染器，按 WebGPU 核心特性集进行设计，将仅原生平台提供的特性（间接绘制计数、绑定数组、网格着色器）作为可选快速路径。浏览器是必需的目标平台，而 Bevy 0.20 加速大型静态场景的三种机制（GPU 剔除、multi-draw 批处理和 meshlet）在 wgpu 浏览器后端均被禁用或模拟实现。CAD 专属组件（ID 拾取、剖切封口面、零件半透明显示、轮廓）尚未进入 Bevy 上游，两种路线都需要自研。Bevy 能更快完成首个演示，在该领域已有生产用户；自研路线的主要风险在于工程范围。

## 1. wgpu

- 31.0.1，2026-12-05（31.0.0 2026-12-04、30.0.0 2026-07-01、29.0.0 2026-03-18、28.0.0 2025-12-17）[V1][V2]。官方说明每三个月发布一次含破坏性变更的版本；最近三次的间隔为 3、3.5 和 5 个月。MSRV 1.87 [V3]。
- Vulkan、Metal、DX12 与浏览器 WebGPU 属于「一等支持」；GL/WebGL2 属于「兼容低版本/尽力支持」[V3]。

| 特性 | 原生（Vulkan / DX12 / Metal） | 浏览器，经由 wgpu 的 WebGPU 后端 |
|---|---|---|
| Multi-draw indirect | 自 v27 起始终启用。Metal 自 v31 起对 512 次以上绘制使用 GPU 生成的间接命令缓冲区 [V1] | CPU 循环，每次绘制调用一次 `drawIndirect` [V5] |
| 间接绘制计数 | Vulkan 1.2+、DX12；Metal 不支持 [V4][V6] | 触发 panic [V5]；规范尚未包含 [V10]；gpuweb 自 2021 年和 2025 年起有未关闭的 issue [V64]；Chrome 自 131 起有需标志启用的实验功能 [V14] |
| 计算与存储缓冲区 | 支持 | 支持。规范默认限制：每阶段 8 个存储缓冲区、128 MiB 绑定、256 MiB 缓冲区、8192 px 纹理 [V10]。Dawn 的 tier 可达到每阶段 16 个缓冲区和 4 GiB - 4 [V23] |
| 绑定数组 | 三种平台均支持纹理；Vulkan 支持缓冲区，Metal 有条件支持 [V4][V6] | 触发 panic，报告限制为 0 [V5]。Chrome 155-156：「早期实验」[V15]；规范仅有提案 [V11] |
| 网格着色器 | 三种平台均提供 `EXPERIMENTAL_MESH_SHADER`；naga 有 SPIR-V、HLSL 和 MSL 写入器 [V6]，但特性文档仍称 naga 仅支持 Vulkan [V4] | 无 [V5] |
| 光线追踪 | 三种 hal 后端均报告 `EXPERIMENTAL_RAY_QUERY`；管线仅 Vulkan 支持，为 v31 新增 [V1][V6] | `unimplemented!` [V5] |
| 时间戳查询 | 所有平台均支持在通道边界查询；Vulkan、DX12 以及使用 AMD/Intel GPU 的 Metal 还支持在通道内部查询 [V4] | 仅通道边界；Chrome 以 100 微秒量化 [V16] |
| Immediates | Vulkan、DX12、Metal、GL 模拟实现；v28 将 push constants 改名为 immediates [V1][V4] | Chrome 在 149-150 中发布 `setImmediates`（2026-06-17）[V13]，默认 64 字节 [V10]；wgpu 31.0.1 在此处调用 `set_immediates` 会触发 panic [V5] |
| 纹理压缩 | 桌面端 BC；移动端及「Intel 上的 Vulkan」ETC2/ASTC；ASTC HDR 仅原生端支持 [V4] | BC、ETC2、ASTC 均为可选特性 [V10] |
| 外部/视频纹理 | `EXTERNAL_TEXTURE` 仅在 DX12 与 Metal 上可用，「实现正在进行」；NV12/P010 格式 [V1][V4] | `Device::import_external_texture` 支持视频元素和 `VideoFrame`，零拷贝，v31 新增 [V1] |

浏览器后端的其他差异 [V5]：`Queue::submit` 返回 `None`，`Device::poll(Wait)` 返回错误，所以所有回读（拾取）均为异步；`PolygonMode::Line` 和 `ClampToBorder` 触发 panic；`clear_texture` 尚未实现；仅支持 Fifo 呈现模式；64 位整数和原子操作特性仅原生端支持 [V4]；着色器由浏览器编译，而非 naga [V3]。

WebGL2：wgpu 的 WebGL2 限制将存储缓冲区、存储纹理及计算能力的上限设为 0 [V7]，因此 GPU 驱动的渲染器无法在其上运行，保留它意味着再实现一套 CPU 驱动的渲染器。应将其排除。caniuse 统计 WebGPU 覆盖 86.7% 的全球浏览器使用量，另有 3.3% 部分支持 [V18]。wgpu 未实现 WebGPU 兼容模式 [V1]。

## 2. 浏览器 WebGPU，2026 年末

| 浏览器 | 支持状态 |
|---|---|
| Chrome/Edge | Windows、macOS 和 ChromeOS 自 113 起支持；Android 12+ 自 121 起支持；Linux Intel Gen12+ 自 144 起支持，Linux NVIDIA（驱动版本 535.183.01+）自 147 起支持；其他 Linux GPU 需启用标志 [V9] |
| Firefox | Windows 141（2025-07-22）；Apple Silicon macOS 145（仅 macOS 26）和 147（全部版本，2026-01-13）；Linux 与 Intel Mac 仅 Nightly；Android 需启用首选项 [V9]。149-161 的发行说明（截至 2026-11-24）未提及 Linux 上的 WebGPU [V17] |
| Safari | macOS、iOS、iPadOS 和 visionOS 上的 26；仅在对应 OS 26 或更新版本上默认启用 [V9][V18] |

WASM 限制：

- 内存：wasm32 为 4 GiB，memory64 为 16 GiB [V20]。memory64 支持情况：Chrome 133、Firefox 134，Safari 需启用标志 [V19]。wgpu 31 仅通过 nightly 的 `-Z build-std` 支持 `wasm64-unknown-unknown` [V1]。按 wasm32 规划。
- 线程：SharedArrayBuffer 需要安全上下文和跨源隔离（COOP/COEP 标头）[V21]；Rust 需要 nightly、`build-std` 和 `+atomics,+bulk-memory` [V22]。Bevy 在浏览器中为单线程 [V31]。

## 3. Bevy

- 0.20.1（2026-10-28）。0.20.0 2026-10-08、0.19.0 2026-06-18、0.18.0 2026-01-13、0.17.0 2025-09-30：每 3.5 至 5 个月发布一个含破坏性变更的版本 [V24]。0.17-0.20 的迁移指南分别包含 117、64、103 和 75 项 [V34]。0.20 固定 wgpu 30 [V33]。
- GPU 驱动路径：multi-draw-indirect 批处理与 GPU 视锥剔除；0.19 将批集合解包、LOD 范围检查及光源聚类移至 GPU。移动版 RTX 4090 上公布的数据（未说明分辨率）：160 万个立方体实体，116 000 个在视野内，18.77 ms；160 万个全部可见，41.2 ms；`bevy_city` 的 55 000 个实体，11.8 ms [V25]。因此在性能高于目标 GPU 的硬件上，约 100 万个实例可见时，原生 Bevy 未达到 16.6 ms 的目标。
- 遮挡剔除：两阶段 Hi-Z，默认关闭，需要深度预通道，与延迟着色不兼容 [V30]。
- Meshlet：特性 `meshlet` 标为实验性；自 0.17 支持 BVH 剔除（RTX 4070 上渲染 13 万个实例，每个为含 87 万个三角形的网格，约 3.5 ms [V27]）；需要 `TEXTURE_INT64_ATOMIC`，「仅可用于 Vulkan 和 Metal 后端」，没有 MSAA [V29]。DX12 与浏览器不支持。0.20 增加了原始网格着色器管线，「Web 平台不支持」[V26]。
- 浏览器：示例 README 称 WebGPU 支持「目前为实验性」[V31]。GPU 剔除需要 `INDIRECT_FIRST_INSTANCE | IMMEDIATES`、每阶段 10 个存储缓冲区与 12 个存储纹理，否则使用 `PreprocessingOnly` 模式 [V28]。wgpu 浏览器后端按名字映射特性，而 WebGPU 没有名为 immediates 的特性 [V5][V10]，因此 Bevy 0.20 在浏览器中运行时没有 GPU 视锥或遮挡剔除（源码阅读，未运行）。同一文件还指出 WebGPU 无法保证 immediates 支持 [V28]。
- 架构：保留模式渲染世界 [V33]；0.19 以 ECS 调度替换渲染图，导致自定义通道不兼容 [V25]；0.17 将相机、网格和光源与 `bevy_render` 解耦，以便替换为其他渲染器 [V27]。
- 上游缺少的 CAD 功能：`Transform` 使用 f32 [V33]，f64 需要第三方 `big_space`，其 README 将 0.13 对应到 Bevy 0.19，在 0.20 发布两个月之后仅有 0.14 候选版 [V40]；网格拾取基于 CPU 光线投射 [V33]；没有剖切平面代码（文本搜索）[V33]；提供 OIT，但与 MSAA 一同使用会触发 panic [V33]；高斯泼溅由第三方插件提供 [V63]。
- 嵌入：`App::set_runner` 配合 `app.update()` 允许宿主驱动帧，`RenderCreation::Manual` 接受现有 wgpu instance、adapter、device 和 queue [V32][V33]。默认 Bevy 拥有 winit 循环和渲染线程；在 Web Worker 中需要移除 winit [V41]。
- 构建成本，来自 Bevy 的 CI 对主分支 `breakout` 示例在 Ryzen 9 9950X 上的测量：干净 release 构建，16 个并行任务耗时 95.6 s，8 个任务耗时 166.8 s；原生二进制 190.9 MB；尺寸优化的 wasm 为 24.9 MB [V35]。
- 一手用户反馈。Foresight Spatial Labs：「使用 bevy 与 egui 构建 3D CAD 桌面应用」（2022）[V38]；Bevy 负责人说其引擎「已用于生产」[V36]；其网站宣称支持在桌面与浏览器中以双精度进行十亿元素的流式渲染 [V39]（厂商陈述，未说明是否使用 Bevy 默认网格路径）。Nominal 于 2026-03-17 发布回顾，总结 Bevy + egui + Foresight SDK 的收益，包括性能、资源加载器及将插件子集编译到 WASM 以嵌入网页；成本包括即使划分为 50 个 crate 仍存在的增量编译时间、0.18 发布两个月后仍在迁移到 0.17、切换至 `UpdateMode::Reactive` 之前的空闲 CPU 占用，以及 Windows 驱动问题 [V37]。未找到已在 CAD 工作中放弃 Bevy 的团队发布的案例。

## 4. 直接在 wgpu 上构建

- Rerun：「我们基于 wgpu 编写了自己的高层渲染 crate」，原生端和 Web 共用一条代码路径 [V43]。re_renderer 0.45.0（2026-12-03），MIT 或 Apache-2.0，wgpu 30，「可以独立使用」[V42]。功能包括点、线、实例化网格、高斯泼溅（每帧 CPU 排序）、体积、GPU 拾取层（RGBA32 目标中的 64 位物体与实例 ID）、跳跃洪泛轮廓及 WebGL 档位。缺少视锥和遮挡剔除、间接绘制及 LOD（文本搜索 0.45.0 源码）。其假设「大多数数据可能每帧发生变化」，与以静态模型为主的 CAD 场景相反。2026-10-28 至 2026-12-03 之间发布了四个次版本；一个未关闭的 issue 请求支持外部深度缓冲区以便与其他渲染器合成 [V44]。应将其作为拾取、轮廓和点四边形的参考实现。
- Zed 在 2026-02-13 合并「gpui: Remove blade, reimplement linux renderer with wgpu」。给出的原因：Blade 导致 NVIDIA/Wayland 上的冻结；wgpu 已成为事实标准，可获得其他项目带来的修复 [V45]。这是 2D UI 案例，支持以 wgpu 作为跨平台层。
- Tiny Glade 与 Tunnet：bevy_ecs 加自研渲染器 [U：第三方列表，来源 62]。

## 5. 其他 Rust 方案

| 项目 | 状态 | 适用性 |
|---|---|---|
| rend3 0.3.0 | 已归档，最后提交 2024-05 [V46] | 不适用 |
| kajiya | 2025-07 归档 [V50] | 不适用 |
| three-d 0.19.0（2026-04） | 仍维护 [V47] | 不适用：仅 OpenGL 3.3 / WebGL2 / GLES3 |
| Fyrox 1.0.1（2026-03） | 仍维护 [V48] | 不适用：完整引擎与编辑器，默认后端为 OpenGL；master 分支有 2.0.0-rc.1 的 wgpu 后端 |
| Blade 0.9.0（2026-09） | 仍维护 [V49] | 不适用：Vulkan/Metal/GLES/WebGL2，无 DX12、无 WebGPU；Zed 已弃用 [V45] |
| renderling | 仍维护，wgpu 30 [V51] | 暂不适用：「alpha」；视锥剔除完成，遮挡剔除「进行中」；着色器采用 rust-gpu |

两次网页搜索均未找到基于 wgpu 的 meshlet 或可见性缓冲区渲染的已发布 crate。

## 6. 百万零件场景技术

| 技术 | 参考 | WebGPU 上的适用性 |
|---|---|---|
| GPU 实例剔除 + Hi-Z | Haar 和 Aaltonen 2015 [U57]；niagara [V53]；Bevy `occlusion_culling` [V30] | 可用：计算加存储缓冲区。[V54] 中的逐实例和逐 meshlet 剔除可在浏览器运行。缺少 multi-draw，见建议部分 |
| Meshlet / 簇 LOD | meshoptimizer 1.3（2026-09-25）上游 [demo/clusterlod.h](https://github.com/zeux/meshoptimizer/blob/master/demo/clusterlod.h)，MIT [V52]；Nanite [U56]；Bevy 64 位可见性缓冲区笔记 [V65] | 层级与剔除可用 [V54]。软件光栅化需要 64 位原子最小/最大值操作：wgpu 仅原生端提供 [V4]；规范列出 `atomic-vec2u-min-max` [V10]，未核实浏览器支持 |
| 可见性缓冲区 | Burns 和 Hunt 2013 [U58] | 整数目标可用；`primitive-index` 为可选特性 [V10] |
| 物体 ID 拾取 | re_renderer `picking_layer.rs` [V42] | 可用，异步回读 |
| 选择轮廓 | 跳跃洪泛，re_renderer `outlines.rs` [V42] | 可用 |
| 反向 Z | Reed [V60] | 可用：浮点深度，近平面为 1 |
| 相机相对 f64 | 无需参考实现 | CPU 端保留 f64，上传 f32 偏移；着色器 f64 仅 Vulkan 支持 [V4]。使用局部坐标时优先级低 |
| 用于半透明显示的 OIT | WBOIT [U59]；webgpu-samples `a-buffer` 中的逐像素列表 [V55] | 两者均可用 |
| 剖切平面及封口面 | `clip-distances`（可选特性）[V10] 或丢弃片元；参照 three.js 的模板缓冲封口 [V61] | 可用，每个平面一次模板通道 |

## 建议

| 方案 | 浏览器中的百万零件 | CAD 通道 | 耦合 |
|---|---|---|---|
| 完整 Bevy 0.20 | 无 GPU 剔除、逐绘制 JS 调用、无 meshlet | 在 Bevy 中自定义 | Bevy `App`/ECS 成为框架 API；每次发行包含 64-117 项迁移事项 |
| 仅 Bevy 渲染 crate | 同上，除非重写网格路径 | 自定义 | 同上：`bevy_render` 强依赖 `bevy_app`、`bevy_ecs`、`bevy_asset`、`bevy_window` 等约 20 个 Bevy crate [V33] |
| 基于 wgpu 自研 | 按 WebGPU 核心特性设计 | 自定义 | 仅 wgpu，约每季度产生破坏性变更 |

选择**基于 wgpu 自研**，采用两种能力档位（参照 re_renderer 的 `DeviceCapabilityTier` [V42]），不支持 WebGL2。

```mermaid
flowchart LR
  S[存储缓冲区中的实例、簇、材质] --> C[计算：视锥与 Hi-Z 剔除、LOD 选择、压缩排列]
  C --> T{档位}
  T -->|WebGPU 核心| A[每个分桶一次索引间接绘制，从存储缓冲区拉取顶点]
  T -->|原生| B[间接绘制计数，可选绑定数组和网格着色器]
  A --> V[可见性和 ID 缓冲区]
  B --> V
  V --> P[着色、拾取、轮廓、OIT、剖切封口]
```

核心档位的绘制方案是依据缺少 multi-draw 得出的设计推断；尚未找到发布该方案的 wgpu 项目。

主要风险为工程范围。框架需要提供材质、阴影、资源加载以及覆盖三个原生后端和三种浏览器引擎的测试矩阵，这些功能 Bevy 已提供。wgpu 浏览器后端也落后于浏览器实际功能（immediates：Chrome 2026-06 发布，wgpu 31.0.1 尚无）。

可能改变该建议的情况：

- 在目标 GPU 上测量显示 Bevy 0.20 能在 Chrome 的工厂场景中保持 60 fps。
- 将浏览器目标放宽到小场景，或需在几周内完成演示：使用完整 Bevy。
- 浏览器标准化 multi-draw，且 Bevy 在 Web 上启用 GPU 剔除。
- 获得 Foresight 引擎的授权（提供源码授权 [V39]）。

## 待解决问题

- 尚无实测。为两条路径均构建原型：Chrome 中 Bevy 0.20 的百万零件场景，以及目标 GPU 上 4K 的核心档位绘制方案。
- 尚未检查 Safari 与 Firefox 的限制档位和可选特性，只检查了 Dawn。
- 尚未找到 wgpu 跟踪浏览器后端 immediates 的 issue（两次搜索）。
- Bevy 的一个文档注释称 DX12 上 GPU 剔除因 wgpu issue 2471 而不可用，但该 issue 已于 2025-04-15 关闭 [V28][V66]；代码仅依据特性与限制启用路径。未运行验证。
- Rust `meshopt` 0.7.0 是否暴露 clusterlod（示例头文件，非库 API）。
- 尚未确认 Chrome 155-156 文章的发布日期，以及来源 56-59 的内容。
- 十亿点与高斯泼溅：见[点云与高斯泼溅研究](renderer-pointcloud-splat.zh.md)。

## 来源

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
