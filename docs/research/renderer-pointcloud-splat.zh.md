# 在同一个 wgpu 渲染器中集成点云、高斯泼溅与网格

[English](renderer-pointcloud-splat.md) | 简体中文

标记说明：`[n]` = 已验证，已阅读第 n 条来源（见来源列表）；`[U]` = 未验证，并附原因。论文陈述来自 arXiv 摘要，除非引有全文。crate 版本和日期来自 crates.io API [5]。WASM 相关结果标记为「静态」时，表示仅阅读了依赖列表，未进行编译。

## 结论

使用 COPC（一个支持字节范围读取、含八叉树的 LAZ 1.4 文件）流式加载点云，并离线将 LAS/LAZ/E57/PCD/PLY 转换为该格式。原生端采用 Schuetz 式计算着色器光栅化（对存储缓冲区帧缓冲执行 64 位 atomicMin），由八叉树点数预算提供输入；浏览器回退到硬件光栅化的八叉树节点，并使用 Eye-Dome Lighting（EDL）照明，因为 wgpu 尚未实现 WebGPU 的新 64 位原子最小/最大值操作。高斯泼溅（splat）导入 PLY、SPZ v4 和 glTF `KHR_gaussian_splatting`（2026-09-03 批准），使用自有分块 GPU 布局及 LOD 树和固定泼溅数预算，在透明阶段绘制排序后的四边形（GPU 基数排序），使用不透明深度进行深度测试。自研渲染通道，复用 I/O crate。

## 1. 点云格式与 Rust crate

| 格式 | HTTP 字节范围读取与内置 LOD | Rust crate（版本、日期） | WASM |
|---|---|---|---|
| LAS/LAZ | 无 LOD。LAZ 支持分块，COPC 在此基础上构建 [1] | `las` 0.11.2，2026-10-27，MIT；`laz` 0.14.0，2026-11-15，Apache-2.0 | 静态：纯 Rust 依赖，rayon 可选 [5] |
| COPC 1.0 | 支持。一个 LAZ 1.4 文件，仅 PDRF 6-8；`hierarchy` VLR 以页组织 32 字节的条目（key、offset、byteSize、pointCount）；前 589 字节标识该文件；`spacing` 逐级减半 [1] | `copc-streaming` 0.2.0，2026-07-17：异步 `ByteSource`、增量层级页、逐块获取 [6]。`copc-reader`/`copc-writer` 0.10.0，2026-11-08 [7]。`copc-rs` 0.5.0，2025-05-15：README 说明其写入器产生错误的 LOD 分布 [7] | copc-streaming README：「future 无需 Send，兼容 WASM」[6] |
| Entwine EPT 1.1 | 支持 LOD，但各节点分别为一个文件（`ept-data/D-X-Y-Z`，格式 laz/bin/zst），另含 JSON 层级；不使用字节范围读取。`span` 设置逐节点体素网格，例如 256 [2] | 未找到专用 crate；`voxelkloud-io` 0.5.2 声称支持 Potree v2/COPC/EPT（175 次下载）[5] | [U] 未检查 |
| Potree 2.0 | 支持。3 个文件；Potree 加载器针对 `hierarchy.bin` 和八叉树文件发送 `Range: bytes=` 请求；可选 BROTLI 编码 [3] | `potree-rs`，仅 git 仓库，仓库描述称「WASM 兼容」[21] | [U] 仅仓库描述 |
| 3D Tiles 1.1 | 支持 LOD（瓦片树、几何误差），每瓦片一次 GET。`pnts` 已弃用；点云为带 meshopt/量化/Draco 的 glTF `POINTS` 图元 [4] | `bevy_3d_tiles` 0.6.0（2026-11-24，与 Bevy 绑定）；`ogc_3d_tiles` 0.1.0（29 次下载）[5] | [U] |
| E57 | 两项均不支持。 | `e57` 0.11.15，2026-12-01，MIT，无 unsafe；「忽略索引包」[8] | 静态：仅 roxmltree、crc32c [5] |
| PCD / PLY | 两项均不支持。 | `pcd-rs` 0.13.0，2026-03-11；`ply-rs-bw` 4.0.1，2026-07-24（`ply-rs` 0.1.3，2020-08-27 的分支）；`serde_ply` 0.2.2，2026-03-28 | 静态：纯 Rust 依赖 [5] |

`pasture-core`/`pasture-io` 版本均为 0.5.0（2024-06-20），此后主分支无更新；`pasture-io` 含非可选的 `memmap2` 依赖 [5]，因此推测其无法构建至 `wasm32-unknown-unknown` [U：推断]。

## 2. 点云渲染方法与测量数据

- **计算着色器光栅化。** 投影每个点，将 `(depth << 32) | pointIndex` 打包成 u64，在非原子的早期深度测试后，使用 `atomicMin` 写入逐像素缓冲区，再由 resolve 通道为像素着色。2022 年版本以每个 128 线程工作组处理 10 240 个点为一批，支持逐批次视锥剔除、LOD 与自适应坐标精度（通常每轴 10 位）[9][11]。
- **实测，2560x1140，每帧毫秒数 [9]：** RTX 3090，10 亿个点：GL_POINTS 873.9，计算路径 8.2，预取 6.4，加入 Potree LOD 1.9，LOD 加高质量着色 4.5。GTX 1060 3 GB，6900 万个点：GL_POINTS 72.2，计算路径 6.5，LOD 2.1，LOD 加 HQS 5.3。GTX 1060 只能容纳 6900 万点的数据集。每亿点约占 1.6 GB 内存 [11]。2021 年论文报告 RTX 3090 在无 LOD 的情况下渲染 7.96 亿点可达 62-64 fps [10]。两篇论文均未测量 4K（830 万像素）。
- **高质量着色（HQS）** 使用 64 位原子加法，在某个深度范围内对重叠的点求平均；在上述表格中的成本为基本路径的 2-3 倍 [9][10]。**连续 LOD** 每帧重建下采样顶点缓冲区，速度最高达每毫秒 1700 万点，并消除跳变 [13]。**SimLOD** 在加载时构建八叉树（最高每秒 5.8 亿点，RTX 4090，CUDA），内部节点采用 128^3 体素；数据必须装入 GPU 内存 [12]。
- **Potree 风格：** 八叉树加点数预算（Potree 默认 100 万；加载上限为预算的两倍）、自适应点大小及 EDL [3]。
- **WebGPU 限制。** WGSL 原子类型为 `atomic<u32|i32>`。2026-11-16 的 WebGPU CRD 增加特性 `"atomic-vec2u-min-max"`：`atomic<vec2<u32>>` 表示支持 `atomicStoreMin/Max` 的无符号 64 位值，仅适用于存储缓冲区 [14][15][16]。Dawn 定义了 `Feature::AtomicVec2uMinMax` [17]。wgpu 的 CTS 跳过列表指出该特性尚未实现，而 wgpu 自己的 `SHADER_INT64_ATOMIC_MIN_MAX`（带 VK_KHR_shader_atomic_int64 的 Vulkan、DX12 SM 6.6+、Metal MSL 2.4+）「仅原生端支持」[18]。默认限制：`maxStorageBufferBindingSize` 128 MiB、`maxBufferSize` 256 MiB [14]；按每点 16 B 计算，一个默认绑定可以容纳 839 万点，4K u64 帧缓冲区为 66 MB。
- **浏览器 WebGPU：** Chrome 113（Linux 自 144 起）、Chrome Android 121、Windows 上的 Firefox 141 和 Apple Silicon macOS 上的 145-147（无 Linux/Android）、Safari 26 [19]。
- **现有 Rust/wgpu 实现。** Rerun `re_renderer` 0.45.0 在顶点着色器中从数据纹理展开四边形，无 LOD，容量为 min(maxTextureDimension2D, 16384) x maxTextureDimension2D 个点（8192 时约 6700 万，16384 时约 2.68 亿）[20]。`bevy_pointcloud`（仅 git：Potree 八叉树 LOD、EDL、Potree 与 COPC 流式加载）及其 crates.io 分支 `bevy_pointcloud_x` 0.3.0，2026-11-24（移除流式加载器）均未公布性能数据 [21]。尚未找到 Rust/wgpu 计算点云光栅化器 [U：两次 GitHub 搜索]。

## 3. 外存流式加载设计

以下为设计建议，带方括号来源的事实已经核实，其余为推断。

- **一个节点对应一个 COPC 数据块**，按 (offset, byteSize) 获取；层级页按需加载 [1]。重新批处理为每 GPU 批约 1 万个点，使一个工作组剔除一个批次 [9]。
- **选择：** 根据节点间距投影值（`spacing / 2^level` 除以距离）通过优先队列遍历，直至用完点数预算；像 Potree 一样令加载上限高于绘制预算（两倍）[3]。
- **缓存：** 使用带 LRU 页表的固定 GPU 池，参照 Spark 对泼溅的做法（1600 万泼溅池，淘汰最旧或最不重要的数据块）[26]；CPU 缓存已解码节点；LAZ 解码在 worker 线程中进行。
- **属性：** COPC 携带 PDRF 6-8，因此包含强度、分类、GPS 时间，以及可选 RGB/NIR [1]。每个点上传位置和一个当前启用的 4 字节属性；切换属性时重新上传可见节点。`copc-temporal` 0.2.0 在解压前按 GPS 时间范围过滤节点 [6]。
- **拾取与测量：** 计算路径的帧缓冲区已包含逐像素深度与点索引 [9]，回读单一像素即可。光栅化路径写入逐点 ID 目标，参照 Rerun [20]。在 CPU 上将拾取索引解析为 f64 LAS 坐标；GPU 的 f32 位置应采用相对于节点的坐标。

## 4. 高斯泼溅格式（2026 年末）

- **INRIA PLY：** 通用来源格式，缩放值处于对数空间，不透明度为 sigmoid 变换前的值 [25]。**.splat** 无球谐；**.ksplat** 所属项目已停止积极开发 [37]。略过这两种格式。
- **SPZ（Niantic，MIT）：** 写入器默认生成文件格式第 4 版：ZSTD、32 字节明文标头、每属性独立压缩流、扩展记录；仍可加载 v1-3（gzip）。最新打标签的库发行版本为 v3.0.0（2026-05-05）[22]。
- **SOG v3（PlayCanvas）：** 无损 WebP 属性图像加 `meta.json`，相比 PLY 大小约缩减至 1/15 至 1/20。**Streamed SOG v1：** `lod-meta.json` 二叉空间树，其叶节点将 LOD 层级映射到 SOG 数据块中的泼溅范围 [25]。
- **glTF `KHR_gaussian_splatting`：** 2026-01-27 合并；2026-02-03 宣布候选版 [24]；2026-09-03 状态变更为「Complete, Ratified by the Khronos Group」[23]。`POINTS` 图元、线性缩放、激活后的不透明度、球谐 0-3 阶、要求 `colorSpace`。压缩扩展均为未合并的 PR：`_compression_spz_2`（#2531）、`_EGSC`（#2605）、`_lgsc`（#2551），另有 `_wide_gamut_color`（#2539）[23]。CesiumJS 已可读取 `spz_2` [27]；PlayCanvas 尚不支持并称其为草案 [25]。
- **3D Tiles：** Cesium 将泼溅瓦片集以 glTF 作为负载、按 3D Tiles 树流式加载（2026-04-27，1.1 亿泼溅示例）[27]。高斯泼溅是拟议 OGC 3D Tiles 2.0 工作项的次要范围之一（征求意见期 2026-06-30 至 07-23），尚非已发布标准 [28]。
- **OpenUSD：** `UsdVolParticleField3DGaussianSplat` 在 26.03 发布；SPZ 转 USD 转换器在 26.05 发布 [29]。
- **MPEG：** V-PCC 与 G-PCC 的高斯泼溅编码修订处于委员会修订草案阶段 [30]。
- **统一内部格式：** 不采用上述任一种作为内存格式。使用自有分块 GPU 布局（Spark 紧凑格式为每泼溅 16 B，f32 中心坐标格式为 32 B [26]）和 LOD 树。将 glTF KHR 用作无损交换格式，SPZ 用作压缩交换格式。

## 5. Rust/wgpu 高斯泼溅实现

所有项目均固定使用 wgpu 30；wgpu 目前为 31.0.1（2026-12-05）[5]。

| 项目 | 版本 | 许可证 | 功能 | 排序 / 光栅化 | WASM | 已公布测量数据 |
|---|---|---|---|---|---|---|
| brush [31] | release v0.3.0（2025-09-14）；main 活跃至 2026-11-22 | Apache-2.0 | 训练器与查看器；PLY、压缩 PLY、动画序列；Mip 模式；最高 4 阶球谐表 | GPU 基数排序；基于 Burn/CubeCL 的计算瓦片光栅化器返回图像张量，未提供 wgpu 渲染通道；依赖 Burn git main | 支持；README：Windows/macOS 上 Chrome 134+ | 「通常比 gsplat 更快」，无数值 |
| wgpu-3dgs-viewer / -core [32] | 0.8.0，2026-08-23 | MIT 或 Apache-2.0 | PLY、SPZ（v4 和 0-4 阶球谐仅存在于未发布的 master）；多模型；选择；接受调用方提供的 `depth_stencil` 状态 | GPU 基数排序、实例化四边形、`ALPHA_BLENDING` | crates.io 分类为 `wasm`；仅原生端的依赖受条件控制 | 无 |
| web-splat [33] | 未发布至 crates.io；tag v1.0.0（2024-01-18），提交至 2026-10-23 | Apache-2.0 | PLY、压缩 NPZ；Mip-Splatting 核字段 | GPU 基数排序（从 Fuchsia 移植），默认 24 位键 | 支持；WebGL2 回退时无排序渲染 | 1200x799 下的 bonsai 场景：RTX 3090 超过 200 fps，Radeon R9 380 约 130 fps |
| bevy_gaussian_splatting [34] | 9.0.1，2026-11-28，Bevy 0.20 | MIT 或 Apache-2.0 | 2DGS、3DGS、4DGS；PLY、SOG、Streamed SOG、glTF KHR 加载/保存；路线图上的 LOD 与 SPZ 未完成 | 默认 GPU 基数排序；rayon/std CPU 排序 | 支持 WebGPU；Web 特性集使用 0 阶球谐 | 无 |
| Rerun [20] | 0.45.0，2026-12-03；自 0.36.0（2026-08-10）支持泼溅，标为不稳定 | MIT 或 Apache-2.0 | PLY；最高 3 阶球谐；从数据纹理绘制 EWA 四边形 | 每帧 CPU 排序，仅在单个批次内 | 支持，包括 WebGL | 无 |

## 6. 大型高斯泼溅场景

- **已发布的设计趋向 LOD 树及固定泼溅预算。** Spark 2.x（v2.4.0，2026-10-20）：每个内部节点为合并后的泼溅；在 O(N log N) 时间内遍历选择最重要的 N 个泼溅（默认值随平台为 50 万至 250 万）；`.RAD` 文件以从粗到细的顺序，通过 HTTP 字节范围读取流入共享 LRU 分页 GPU 池；加载时构建树每百万泼溅耗时 1-3 s [26]。PlayCanvas：带全局预算的 Streamed SOG（默认 100 万），WebGPU 上 GPU 排序，WebGL 上 worker CPU 排序，对所有泼溅对象执行一次全局排序 [25]。Cesium：3D Tiles 层级、WebAssembly CPU 排序；1.140 修复了约 1600 万个泼溅以上的崩溃 [27]。
- **研究 [35]：** Hierarchical 3DGS（2024；代码处于 alpha，且数据集必须装入 RAM [36]）；Octree-GS（基于锚点，以此方式训练）；LODGE（2025：按距离选择子集，分块流式加载并在边界处混合不透明度）；A LoD of Gaussians（2025：外存、顺序点树）；Virtual Memory for 3DGS（2025）；FilterGS（2026-03：以前的 LOD 方法中串行树遍历占渲染时间 60% 以上）；Budgeted-GS（2026-10：后处理矩匹配树，在消费级 GPU 上以 1920x1080 实时渲染城市场景）。
- **免排序方法 [35]：** StopThePop 在软件光栅化器中逐瓦片重新排序，相比 3DGS 慢 4%。加权求和渲染需要针对此技术优化的模型，移动 GPU 上速度提高至 1.23 倍。StochasticSplats 通过蒙特卡洛采样数权衡速度。从摘要判断，均不适合以原始资源驱动的硬件四边形管线 [U：摘要阅读推断]。
- **抗锯齿：** Mip-Splatting 在训练时使用 3D 滤波器，并使用 2D 滤波器替换膨胀操作 [35]。渲染器必须使用与训练器滤波器尺寸相匹配的不透明度补偿（Mip-Splatting 和 Brush 为 0.1，gsplat 为 0.3）；SPZ、SOG 和 PLY 注释均记录该标志，glTF 不记录 [25]。
- **成本：** 填充率占主导，每像素混合数十至数百个片元；关闭 MSAA [25][26]。Spark 的经验值为计算机上 100 万至 500 万个泼溅，部分桌面机达到 1000 万至 2000 万 [26]。尚未找到 4K 数据 [U]。

## 7. 合成

- **顺序：** 不透明网格与点（写深度）→ 泼溅（开启深度测试，关闭深度写入，由远及近）→ 透明网格。为此 `wgpu-3dgs-viewer` 可以接收深度模板状态 [32]；计算瓦片光栅化器需要在内核中采样场景深度，brush 未提供该功能 [31]。
- **透明网格：** 若不逐像素排序，无法获得透明网格与泼溅的精确顺序；对全部泼溅进行全局排序 [25]，随后绘制透明网格，并记录由此产生的视觉瑕疵。
- **深度与拾取：** PlayCanvas 的泼溅不写深度，因此基于深度的后处理效果会失效；其拾取器单独执行 ID 加深度的通道，可选用四分之一分辨率，并返回世界空间点 [25]。采用类似方式：使用 alpha 阈值的拾取通道，写入泼溅 ID 和深度。
- **颜色：** Khronos 规范将泼溅颜色定义为显示参考颜色，要求在任何传递函数变换之前混合，并指出通常不应用光照、曝光及色调映射 [23]。在泼溅自己的编码颜色目标中混合，并在色调映射后进行合成。PlayCanvas 默认让泼溅经过其色调曲线，可选择关闭 [25]。
- **裁剪：** 预处理通道按泼溅中心与平面/盒子的关系剔除，并逐片元丢弃以获得干净的剖切边界 [U：设计推断，无一手来源]。

## 8. 将原始点绘制为表面，以及排序方案的选择

- **从点到圆盘。** 对邻点做主成分分析得到平面，圆盘位于该平面内。GARD-GS 以此方式提升激光雷达点（k = 30），在 MatrixCity Aerial 上报告 PSNR 19.56 dB，而使用照片训练的 CityGaussianV2 为 27.43 dB [40]。扫描仪未采集到的表面保持缺失。
- **绘制圆盘。** Botsch 等人用三个通道绘制不透明圆盘：深度、在该深度附近累加加权属性、归一化 [41]。该方法无需排序，D45 采用此方法。
- **需要等待的排序。** `wgpu_sort` 对先前分区自旋等待（`while true`），`web-splat` 保留了该回看机制 [42][33]。Apple 和 ARM GPU 不保证自旋的工作组会让其他工作组继续执行。PlayCanvas 仅在 NVIDIA 上使用单次扫描排序，其他平台使用多通道 4 位排序，最多需要 5 个存储缓冲区，且不需要 subgroup [39]。
- **Subgroup。** `brush-sort` 需要 subgroup，而 wgpu 30 在浏览器中不提供 [U：阅读 wgpu 30.0.1 源码得出，未测试]。

## 建议

1. **优先实现格式。** 点云：通过 `copc-streaming` 或 `copc-reader` 流式加载 COPC；使用 `las`、`laz`、`e57` 导入 LAS/LAZ 和 E57，再离线转换；后续支持 Potree 2.0 和 3D Tiles。泼溅：PLY、SPZ v4、glTF KHR，后续支持 SOG。
2. **点云：** 在支持 `SHADER_INT64_ATOMIC_MIN_MAX` 的适配器上使用计算光栅化器，HQS 可选；其余情况（所有浏览器及较旧 GPU）将八叉树节点绘制为四边形，并采用较小的点数预算和 EDL。
3. **高斯泼溅：** 两个目标平台均采用四边形、GPU 基数排序与 LOD 树预算，因为 WebGPU 支持计算着色器。
4. **自研渲染通道。** 各个候选方案均绑定到另一套帧图（Bevy、Rerun、Burn），或为缺少 LOD 与流式加载的单模型查看器；共享深度、拾取 ID、裁剪和颜色处理均需要修改渲染通道的内部实现。移植 PlayCanvas 的多通道基数排序 [39]（MIT，见第 8 节）。

**主要风险：** 尚无公开测量支持在中档 GPU 上以 60 fps、4K 分辨率渲染十亿点的目标。现有数据来自 290 万像素下的 RTX 3090 及受内存限制、仅容纳 6900 万点的 GTX 1060 [9]，所以必须通过原型确定点数预算。浏览器还将引入第二套点云渲染器，使测试范围扩大一倍。

## 待解决问题

1. 哪些目标 GPU 通过 wgpu 暴露 64 位原子最小/最大值操作？什么点数预算能够在 4K 下保持 16.6 ms？
2. Chrome 稳定版是否暴露 `atomic-vec2u-min-max`，naga 何时支持？截至 Chrome 155-156，其「What's New in WebGPU」标题未包含此特性 [38]。
3. WGSL 两通道 32 位后备方案的成本（先对深度执行 atomicMin，再在深度匹配时写入索引）：未找到测量数据。
4. `gltf` 1.4.1（2024-05-10）能否解析 `KHR_gaussian_splatting:*` 属性名？未检查。
5. Rust 中的 SPZ v4：`spz` 0.0.6（2025-12-23）早于 v4，并依赖 tokio、memmap2 与 libc [5]；`wgpu-3dgs-core` 仅在 master 上支持 v4 [32]。
6. 浏览器实际允许的高于默认 128 MiB 的最大存储缓冲区大小。

## 来源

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
