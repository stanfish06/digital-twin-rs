# 仿真模块（“简单物理”）：风、水、刚体

[English](sim-physics.md) | 简体中文

**结论。** 围绕场抽象及固定步长求解器调度器构建模块。首版为带标签的刚体使用 CPU 上的 rapier3d 0.36，自研四种 wgpu 计算求解器（粒子平流、绕过体素化障碍物的程序化且质量守恒的风场、虚拟管道法浅水、可选的至多 128^3 网格 Stable Fluids 烟雾）。通过 vtkio 和 zarrs 导入结果，vdb-rs 及 FMI 协同仿真仅在原生平台使用。首版排除三维自由液面、格子玻尔兹曼、软体和 GPU 刚体。主要风险在于，视觉上类似 CFD 的场会被解读为 CFD 结果，提高准确度的要求可能使小型模块扩张为求解器产品。

记号：[Vn] 表示已验证，调研作者阅读了来源 n。[Vn*] 表示从搜索工具返回的该页面摘录验证，未阅读完整页面。[U] 表示未经验证，注明出处。[D] 表示由已验证数据计算所得。Crate 版本、日期、许可证来自 crates.io API [V23]，发布版本来自 GitHub API。

## 1. 各平台所提供的“物理”功能

| 平台 | 运行内容 | 类别 |
|---|---|---|
| Omniverse PhysX 5.9.1 (2026-10-27) [V2] | 刚体和可变形体求解器，仅 GPU 支持的 PBD 粒子流体 [V1*] | 实时求解器 |
| Omniverse Flow | 稀疏体素烟雾及火焰，“基于 Stable Fluids”，碰撞能力“非常有限” [V3] | 实时求解器 |
| Warp 1.20.0、Newton 1.8.0 (2026-11) | Python GPU 内核框架 [V4]，Newton 是基于 Warp 的机器人学引擎，包含 MuJoCo、XPBD、VBD 和隐式 MPM 求解器 [V5][V6] | 实时求解器，Python/CUDA |
| PhysicsNeMo 2.3.0 (2026-11-21) | 物理机器学习代理模型 [V7]。NVIDIA 的 CAE 蓝图在 192 次 RANS 运行结果上训练模型，根据几何形状及入口流速输出流场 [V8*] | 代理模型推理 |
| Kit-CAE 3.0 | 按需读取 CGNS、EnSight、OpenFOAM、VTK、NanoVDB [V9*] | 回放 |
| Unity HDRP 17.7 water | 风和水流输入驱动 1 至 3 个波段，使网格产生位移，脚本可查询高度 [V10]。基于 FFT [U，记忆] | 程序化效果 |
| Unreal Water | “仅提供 Gerstner 波仿真模型” [V11*] | 程序化效果 |
| Unreal Niagara Fluids | GPU 模板：二维或三维气体及液体、浅水，三维效果面向画面中的重点特效 [V12] | 实时求解器（VFX） |
| CesiumJS 1.148 | ParticleSystem、实验性 VoxelPrimitive，无风场类 [V13]。博客中的风场示例为 2019 年外部投稿 [V14*] | 回放 / 效果 |
| iTwin.js 5.16 | 由外部计算的逐顶点标量和位移通道，支持动画 [V15*] | 回放 |
| Ansys Twin Builder、Simcenter ROM | ROM 和 FMU 组件，与 Fluent、Simulink 协同仿真 [V16*]，ROM 可导出为 FMI/ONNX，无需求解器许可证即可运行 [V17] | 实时求值的 ROM |
| earth.nullschool、webgl-wind、deck.gl | 在浏览器内插值 1 度分辨率的 GFS 预报网格 [V18]，“60fps 下最多 100 万个风场粒子” [V19]，deck.gl-community ParticleLayer（实验性）基于 WebGL2 变换反馈或 WebGPU 计算 [V20] | 数据驱动效果 |
| ParaView | 文件后处理，Catalyst 增加原位可视化与引导控制 [V22*] | 回放 / 原位处理 |

未检查 Windy。调研过的可视化客户端均未直接求解流体方程。逐帧求解器仅见于视觉特效工具及 PhysX/Flow/Newton 技术栈。

## 2. Rust crate（2026 年末）

| Crate | 版本（日期） | 许可证 | Bevy | WASM | 状态 |
|---|---|---|---|---|---|
| rapier3d | 0.36.1 (2026-10-10) | Apache-2.0 | 否（bevy_rapier3d 独立） | 是 | 仅 CPU，0.36.0 增加软体和 C 绑定 [V25] |
| parry3d | 0.31.1 (2026-09-18) | Apache-2.0 | 否 | 是 | 碰撞查询 |
| avian3d | 0.8.0 (2026-10-20) | MIT/Apache | 必需：bevy 0.20 为必选依赖 [V26] | 经 Bevy 支持 | 取代已弃用的 bevy_xpbd_3d 0.5.0 |
| salva3d | 0.11.0 (2026-11-01) | Apache-2.0 | 否 | 是 | CPU SPH，自 2024-02 发布两个版本，最新版本为依赖升级 [V27] |
| nexus3d | 0.7.0 (2026-10-11) | MIT/Apache | 否 | 是，不含 Safari | rust-gpu 着色器实现 GPU 刚体与稀疏网格 MPM，“正处于密集开发中” [V28] |
| wgcore、wgebra、wgparry3d、wgrapier3d | 0.2.x (2024-11-24) | MIT/Apache | 否 | 是 | 已被 Nexus 取代 [V30]，wgsparkl 从未发布，slosh3d 0.10.0（2026-11-02）为 Slang 实现的 MPM |
| rolt、joltc-sys | 0.3.1+Jolt-5.0.0 (2024-05-19) | MIT/Apache | 否 | [U] | “早期开发阶段”，Jolt C++ 版本为 5.7.0 [V31] |
| physx、physx-sys | 0.19.0、0.11.5 (2023-10-11) | MIT/Apache | 否 | 否 | 仓库已归档 [V32] |
| fmi | 0.8.0 (2026-07-28) | MIT/Apache | 否 | 否 [D]：经 libloading 加载 FMU 二进制文件 | FMI 2.0/3.0 导入、模型交换和协同仿真 [V33]，标准已发布至 3.0.2 [V59]。fmi-sim 0.7.0 为“开发中”，fmu-runner 0.4.4 仅支持 FMI 2.0 |

Rapier 的确定性 [V24]：默认在同一机器和构建版本上具有确定性。跨平台确定性需要 `enhanced-determinism`（排除 `simd8`，允许 `parallel`）及符合 IEEE 754 的目标平台，包含 WASM。0.35 的快照不可在 0.36 加载 [V25]。

Nexus 的供应商数据 [V29]：RTX 5080 上 50.5 万个刚体约 14 ms/帧。MPM 耦合为单向（刚体推动粒子）。

## 3. wgpu/WebGPU 预算内的方法

WebGPU 默认限制（CR Draft 2026-11-16）[V34]：三维纹理边长 2048、存储缓冲区绑定 128 MiB、缓冲区 256 MiB，每个阶段 8 个存储缓冲区及 4 个存储纹理。wgpu 31.0.1（2026-12-05）：保守光栅化（仅 Vulkan）及 f64 只在原生使用，在 Web 上 `shader-f16` 与 `float32-filterable` 为可选功能 [V36]。浏览器 [V35]：Chrome 113+（Windows/macOS，Linux 仅 Intel Gen12+ 及 Wayland 上的 NVIDIA）、Firefox 141（Windows）及 147（Apple silicon macOS），Linux 仅 Nightly，Safari 26。[D]：256^3 网格的每个 f32 通道占用 64 MiB，四个通道超过单个默认绑定限制。

| 方法 | 已验证的参考点 | 中端 GPU 在 60 Hz 下的估计 |
|---|---|---|
| 浅水，虚拟管道法 | lisyarus/webgpu-shallow-water：每个 NxN 网格使用四个缓冲区，默认 256^2，wgpu-native [V37*]。Chentanez 和 Mueller 2010 增加了飞溅粒子 [V38*] | [D] 1024^2 至 2048^2 |
| Stable Fluids（Stam 1999 [U，记忆]） | Flow 使用该方法 [V3]。GPU Gems 3：通过 20 次 Jacobi 压力迭代模拟火焰 [V60]。室内气流变体：比 CFD 快约 50 倍，准确度较低 [V39*] | [U，调研作者估计] 64^3 至 128^3 |
| MLS-MPM、FLIP/APIC | WebGPU-Ocean：集成显卡约 10 万粒子，“性能尚可的 GPU”约 30 万，因原子操作为 32 位整数，向网格分散值时使用定点数 atomicAdd [V40*] | 10 万至 30 万粒子 |
| SPH、基于位置的流体 | PBF：2013 年的 GPU 上 12.8 万个粒子 10 ms/帧 [V41*]。WebGPU-Ocean 的 SPH 在集成显卡上限于 3 万粒子 [V40*] | 约 10 万粒子 |
| 格子玻尔兹曼 D3Q19 | FluidX3D 3.9（OpenCL，独占 GPU）：每格 55 字节，RTX 4060 上 3,124 MLUPs/s，RTX 3060 上 4,070；许可证禁止商业使用 [V42]。WebGPU：slowernet/cells，192x96x96，Apple M5 上约 1,400 MLUPS（README 声称）[V43*] | [D] RTX 4060 的 25% 算力，每帧一步约 1,300 万格点 |
| FFT 海面、Gerstner | Noniv/web-ocean：WebGPU 计算通道中的六级 256^2 FFT [V44*] | 低成本，忽略障碍物 |
| 质量守恒风场 | QES-Winds：在 GPU 上用红黑 SOR 求解 Poisson 方程，分辨率 1 至 3 m 的 10 km^2 区域，少于 1 分钟 [V45*]。WindNinja 4.0.0：笔记本电脑上仅质量守恒求解需 10 至 35 秒，使用其 OpenFOAM 动量求解器则需 1 至 3 小时 [V46*] | [D，线性缩放] 256x256x64 在数秒内完成，输入变化时求解 |
| 旋度噪声（Bridson 2007 [U，记忆]） | - | 每次采样解析计算 |
| 粒子平流 | WebGL 中 60 fps 下 100 万粒子 [V19]，deck.gl WebGPU 路径的滑块上限 100 万 [V21*] | 100 万及以上 |

优先阅读：[37]、[40]、[43]、[20]。

## 4. 与框架耦合

- 障碍物。浏览器不支持保守光栅化 [V36]：可在计算通道中体素化（FluidX3D 有 `voxelize_mesh` 内核 [V42]），或通过 parry3d、mesh_to_sdf 0.4.0（2024-09-17）在 CPU 上体素化。用 Jump Flooding 生成距离场，需要 log2(n) 轮 [V47*]，256^3 下需要 8 轮。工厂几何体是静态的，每个域仅烘焙一次，按内容哈希缓存，仅重新体素化带移动标记的对象。
- 输入。每个求解器一个参数块，每次步进前由绑定的信号写入：入口速度、风向和风速、水位或源项速率、阀门开度。
- 输出。在计算通道中采样探针点，写入一个小型缓冲区，异步回读，延迟为数帧 [U，未测量]。发布探针值时加上仿真时间。
- 调度。带累加器的固定 dt、限制子步数以及渲染插值 [V48*]，每个求解器设置速率。时间缩放改变累积时间，dt 保持不变，保证稳定性限制仍有效。
- 回放。Rapier 在上述规则下可以逐比特复现。对于不同 GPU 厂商的 WGSL 计算不可作同样假设 [U，常识]，需记录输入并定期保存场检查点。

## 5. 将计算结果作为场导入

| 格式 | Crate、版本（日期） | 说明 |
|---|---|---|
| OpenVDB | vdb-rs 0.6.0 (2024-01-04)，MIT | 只读、无点网格，依赖 blosc-src（C），能否构建 wasm32 存疑 [D] [V49] |
| NanoVDB | nanovdb-rs 0.0.7 (2026-08-30)，MPL-2.0 | 仅 FloatGrid，不支持 Vec3f、BLOSC [V50]。上游 PNanoVDB.h 面向 C99/GLSL/HLSL，不支持 WGSL [V51] |
| VTK legacy、XML | vtkio：稳定版 0.6.3 (2021-03-14)，0.7.0-rc2 (2026-03-21) | 默认 `compression` feature 引入 xz2（C），master 依赖 quick-xml 的 git fork [V52] |
| NetCDF | netcdf 0.12.1 (2026-07-26) | 绑定 netcdf-c，仅原生 [V53]。netcdf-reader 0.13.0（2026-11-11）为较新的纯 Rust 实现 [V54] |
| GRIB | grib 0.21.0 (2026-11-16) | 纯 Rust GRIB2 实现，带浏览器演示 [V55] |
| Zarr | zarrs 0.23.14 (2026-08-14) | V3 和部分 V2，使用 `--no-default-features` 支持 wasm32 [V56] |
| CGNS、EnSight、OpenFOAM | 无成熟方案 | cgns-sys 0.2.1（2020），paraviz-io 0.3.4（2026-12-04，下载量 34）未经测试 |
| USD | openusd 0.9.0 (2026-11-20)，MIT | 不含 C++，schema feature 包括 `physics` 和 `vol` [V57]。UsdVol 场指向 OpenVDB 资产 [V58] |

对于 CFD 输出，使用 ParaView/VTK 离线转换为 VTK 图像数据、VDB 或 Zarr。

## 6. 场数据模型及显示成本

场包括元素类型（标量、vec2、vec3，f32 或 f16）、存储方式、时间及来源。

- 存储：Grid2D（高度场、风场切片）、稠密 Grid3D、Sparse（类似 VDB 的块结构，以后实现）、Particles、MeshAttribute（场景几何体上的逐顶点值，如 iTwin 及 VTK）。
- 时间：静态、采样序列（保留两个帧并插值）、实时（由求解器维护，双缓冲）。
- 来源：程序化、自研求解器、导入结果或外部模型，附单位。

| 显示形式 | GPU 成本（调研作者估计） |
|---|---|
| 网格属性色图 | 一个顶点属性 |
| 切片平面 | 每个被覆盖像素一次过滤三维采样 |
| 粒子、短尾迹线 | N 个精灵，每个粒子每步一次场采样 |
| 流线 | 计算通道中种子数 x 步数次采样，仅在场变化时重新计算 |
| 高度场表面 | 每个网格顶点一次采样 |
| 等值面 | 射线步进，或计算通道中的 Marching Cubes 结合前缀和紧缩 |
| 体积射线步进 | 4K 下每帧 830 万像素 x 64 步 = 5.3 亿次采样，以四分之一分辨率渲染 |

## 建议

首版包括：

1. 场：Grid2D、稠密 Grid3D、Particles、MeshAttribute。显示：色图、切片、粒子、高度场表面、四分之一分辨率射线步进。
2. 在 WebGPU 默认限制内的自研 WGSL 计算求解器：(a) 任意矢量场中的粒子平流；(b) 由障碍物距离场偏转的均匀流加旋度噪声，再进行质量守恒投影，网格至多 256x256x64，绑定信号变化时重新求解；(c) 至多 1024^2 的虚拟管道法浅水，用于溢水、水渠和储罐液位；(d) 至多 128^3 的 Stable Fluids 烟雾或热羽流，通过开关启用。
3. 刚体：rapier3d 和 parry3d，开启 `enhanced-determinism`。仅在场景文件中带标签的零件添加碰撞体，信号驱动机械为运动学刚体。
4. 调度器：固定步长、逐求解器速率、暂停、单步、时间缩放、检查点。
5. 导入：两个目标平台均使用 vtkio 和 zarrs，vdb-rs 和 fmi 为运行时二进制程序的原生专用 feature，由其经数据 API 向浏览器客户端提供转换后的数据块。

排除：FLIP/MPM/SPH 液体、格子玻尔兹曼、软体、流体与刚体双向耦合、GPU 稀疏体积、GRIB/NetCDF（尚无地理空间需求）、Avian（Bevy）、Jolt 和 PhysX 绑定、Nexus（待支持 Safari 且 API 稳定后重新评估）。

插件接口：一个 trait，三种适配器。场景文件声明各求解器实例、求解域包围盒、分辨率、速率及信号到参数和探针到信号的绑定。

```rust
trait Solver {
    fn describe(&self) -> SolverDesc; // parameters, input fields, output fields, probes
    fn step(&mut self, ctx: &mut StepCtx, dt: f32);
    fn checkpoint(&self) -> Vec<u8>;
    fn restore(&mut self, bytes: &[u8]);
}
```

适配器：GPU（计算通道图，自研或用户 WGSL）、CPU（Rapier 或用户 Rust）、外部求解器（原生 FMU 协同仿真，或通过数据 API 读取参数并写入场数据块的任意进程）。

```mermaid
flowchart LR
  S["信号输入"] --> P["求解器参数"]
  G["场景几何"] --> B["体素与 SDF 烘焙"]
  P --> ST["求解器步进，固定 dt"]
  B --> ST
  X["导入或外部场"] --> F["场"]
  ST --> F
  F --> D["显示算子"]
  F --> PR["探针"]
  PR --> O["信号输出"]
```

主要风险：误解输出及范围扩张。由实时信号驱动的风场看起来像预测结果。缓解方式：每个场必须包含来源与单位，且在所有显示位置呈现。任何必须准确的计算均使用导入结果或外部模型。

第二个风险：缺少 wgpu 实测数据。上文的吞吐量数据均来自 OpenCL、CUDA、其他硬件或 README，而求解器与目标为 4K 下 60 fps 的渲染器共享 GPU。为求解器设置每帧毫秒预算，预算超出时跳过步进。在确定网格大小前，于中端 GPU 上分别在原生和 Chrome 中测量 (b) 与 (c)。

## 待解决问题

- 与渲染器同时运行时，测量风场投影、1024^2 浅水、100 万粒子、4K 四分之一分辨率射线步进的成本。
- 工厂场景碰撞体数量。调研未找到接近 100 万个静态碰撞体的 Rapier 数据，计划暂只覆盖带标签的子集。
- 浏览器会话是原生运行时的客户端还是独立运行？由此决定 vdb-rs、fmi 和 netcdf 可运行的位置。
- 由何种工具产生要导入的结果（Fluent、OpenFOAM、STAR-CCM+）？由此决定采用 EnSight/CGNS 读取器还是离线转换。
- 客户端 ROM 或代理模型推理（ONNX）：未调研。
- 未验证：Unity 的 FFT 基础方法、Niagara 的液体方法、Windy 内部实现、rolt 和 slosh 的 WASM 构建、wgpu 回读延迟、跨厂商 WGSL 计算可复现性、Stable Fluids 的网格估计。

## 来源

- [1] https://docs.omniverse.nvidia.com/kit/docs/omni_physics/latest/dev_guide/particles/particles.html
- [2] https://github.com/NVIDIA-Omniverse/PhysX/releases
- [3] https://docs.omniverse.nvidia.com/extensions/latest/ext_fluid-dynamics/understanding.html
- [4] https://github.com/NVIDIA/warp
- [5] https://github.com/newton-physics/newton
- [6] https://newton-physics.github.io/newton/latest/solvers/index.html
- [7] https://github.com/NVIDIA/physicsnemo
- [8] https://developer.nvidia.com/blog/rapidly-create-real-time-physics-digital-twins-with-nvidia-omniverse-blueprints/
- [9] https://docs.omniverse.nvidia.com/guide-kit-cae/latest/v3/importing-data.html
- [10] https://docs.unity3d.com/Packages/com.unity.render-pipelines.high-definition@17.7/manual/water-water-system-simulation.html
- [11] https://dev.epicgames.com/documentation/unreal-engine/simulating-waves-using-the-water-waves-asset-in-unreal-engine
- [12] https://dev.epicgames.com/documentation/unreal-engine/niagara-fluids-reference-in-unreal-engine
- [13] https://cesium.com/learn/cesiumjs/ref-doc/VoxelPrimitive.html
- [14] https://cesium.com/blog/2019/04/29/gpu-powered-wind/
- [15] https://www.itwinjs.org/learning/geometry/polyfaceauxdata/
- [16] https://ansyshelp.ansys.com/public/Views/Secured/Electronics/v252/en/Subsystems/TwinBuilder/Content/TwinBuilderCoupling.htm
- [17] https://www.siemens.com/en-us/products/simcenter/integration-solutions/reduced-order-modeling/
- [18] https://github.com/cambecc/earth
- [19] https://github.com/mapbox/webgl-wind
- [20] https://visgl.github.io/deck.gl-community/docs/modules/geo-layers/api-reference/particle-layer
- [21] https://visgl.github.io/deck.gl-community/docs/modules/geo-layers/developer-guide/wind-showcase
- [22] https://docs.paraview.org/en/latest/Catalyst/introduction.html
- [23] https://crates.io/api/v1/crates/rapier3d （各 crate 使用相应端点）
- [24] https://rapier.rs/docs/user_guides/rust/determinism/
- [25] https://github.com/dimforge/rapier/blob/master/CHANGELOG.md
- [26] https://github.com/avianphysics/avian/blob/main/crates/avian3d/Cargo.toml
- [27] https://github.com/dimforge/salva
- [28] https://github.com/dimforge/nexus
- [29] https://dimforge.com/blog/2026/10/25/dimforge-Q3-technical-report
- [30] https://dimforge.com/blog/2026/07/01/dimforge-Q2-technical-report
- [31] https://github.com/SecondHalfGames/jolt-rust
- [32] https://github.com/EmbarkStudios/physx-rs
- [33] https://github.com/jondo2010/rust-fmi
- [34] https://www.w3.org/TR/webgpu/
- [35] https://github.com/gpuweb/gpuweb/wiki/Implementation-Status
- [36] https://github.com/gfx-rs/wgpu/blob/trunk/wgpu-types/src/features.rs
- [37] https://github.com/lisyarus/webgpu-shallow-water
- [38] https://matthias-research.github.io/pages/publications/hfFluid.pdf
- [39] https://doi.org/10.1111/j.1600-0668.2008.00559.x
- [40] https://github.com/matsuoka-601/WebGPU-Ocean
- [41] https://dl.acm.org/doi/pdf/10.1145/2461912.2461984
- [42] https://github.com/ProjectPhysX/FluidX3D
- [43] https://github.com/slowernet/cells
- [44] https://github.com/Noniv/web-ocean
- [45] https://gibbs.science/publications/2021/bozorgmehr-etal-2021.pdf
- [46] https://ninjastorm.firelab.org/windninja/howdoes/solvers.html 和 https://firelab.github.io/windninja/pdf/WindNinja_tutorial1.pdf
- [47] https://www.comp.nus.edu.sg/~tants/jfa/i3d06.pdf
- [48] https://gafferongames.com/post/fix_your_timestep/
- [49] https://github.com/Traverse-Research/vdb-rs
- [50] https://github.com/ototoi/nanovdb-rs
- [51] https://github.com/AcademySoftwareFoundation/openvdb/blob/master/nanovdb/nanovdb/PNanoVDB.h
- [52] https://github.com/elrnv/vtkio
- [53] https://github.com/georust/netcdf
- [54] https://github.com/roteiro-gis/netcdf-rust
- [55] https://github.com/noritada/grib-rs
- [56] https://github.com/zarrs/zarrs/blob/main/zarrs/src/lib.rs
- [57] https://github.com/mxpv/openusd
- [58] https://openusd.org/release/api/usd_vol_page_front.html
- [59] https://github.com/modelica/fmi-standard/releases
- [60] https://developer.nvidia.com/gpugems/gpugems3/part-v-physics-simulation/chapter-30-real-time-simulation-and-rendering-3d-fluids
