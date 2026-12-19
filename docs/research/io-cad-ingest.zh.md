# CAD 导入：产品结构、元数据和稳定的部件 ID

[English](io-cad-ingest.md) | 简体中文

标记：**V[n]** = 已核实，已阅读来源列表中第 n 项资料；**U** = 未核实，注明依据（“mem”表示未经核实的记忆）。

## 结论

CAD 转换由独立的原生 CLI 完成，运行时不包含 CAD 转换。CLI 通过 OCCT 8.0.x 的 XCAF 层（由专用的小型 C++ shim 封装）读取 STEP/IGES，通过 IfcConvert 读取 IFC，通过 Rust crate 读取 glTF/USD/FBX/OBJ。生成统一中间格式：glTF 2.0 搭配正式批准的扩展（KHR_mesh_quantization、EXT_meshopt_compression、EXT_mesh_gpu_instancing），每顶点或实例附带部件索引，另有一个以稳定部件 ID 为键的旁路属性表。打包步骤将其转换成运行时流式格式，桌面和浏览器运行时只加载该格式。调研的七个生产系统中有五个采用同样的结构：离线转换器、自有优化格式、逐部件 ID 和独立的属性存储。Rust 生态有两处缺口需自己实现：现有 OCCT 绑定丢失产品结构，而 `gltf` crate 拒绝需要量化扩展的文件。主要风险是实际的 STEP 文件没有持久部件 ID，因此由 STEP 转换的模型绑定依赖转换器合成的 ID。

## 1. 格式及其承载信息

| 格式 | 当前版本 | 几何 | 装配、实例化 | 属性、PMI、单位 | 是否开放 |
|---|---|---|---|---|---|
| STEP AP203/214/242 | AP242 ed.4 = ISO 10303-242:2025 (2025-08) V[1]；ed.1 2014，ed.2 2020，ed.3 2022 V[2] | B-rep；AP242 新增离散网格 V[20] | 产品树；共享产品定义充当实例 V[20][22] | 名称、颜色、图层、GD&T、单位 V[20] | ISO 文本收费；有免费读取器 |
| IGES | 5.3，1996（U：通过搜索获得的 Wikipedia）；工具列出 5.3 V[26] | 曲面、线框（mem） | 基于 OCCT 的工具只读取颜色和顶层名称 V[26] | 无可用属性 | 开放 |
| JT | ISO 14306-4:2026 “Version 3” V[5]；Siemens 格式参考 V10.6 V[6] | 网格 LOD、可选 XT B-rep V[6] | 产品结构 V[6] | 元数据、PMI V[6] | 规范开放；JT Open Toolkit 面向付费会员 V[6] |
| Parasolid x_t | 读取器支持至 v39 V[18] | B-rep | 有限（mem） | 属性（mem） | 需要 Parasolid 或商业 SDK；据称有公开格式参考（U：Siemens 社区） |
| IFC | 2.3.0.1 (ISO/PAS 16739:2005)、4.0.2.1 (ISO 16739-1:2018)、4.3.2.0 (ISO 16739-1:2024) 为 “Official”；IFC 5 正在开发 V[7] | 扫掠、CSG、B-rep、离散网格（mem） | 空间树、mapped items（mem） | 属性集；每一 IfcRoot 都有 GlobalId V[8] | 开放 |
| glTF 2.0 | 见下文 | 三角形、线、点 | 节点树、EXT_mesh_gpu_instancing | extras、XMP | 开放 |
| OpenUSD | v26.11.1 (2026-10-21) V[11]；AOUSD Core Spec 1.0 于 2025-12-17 发布公告，1.1 进入 ISO 流程 V[12] | 网格、曲线、点 | Prim 树、引用、可实例化 prim V[33] | 任意属性 | 开放 |
| 3D Tiles 1.1 | OGC 22-025r4，发布于 2023-01-12 V[13] | glTF tile；b3dm/i3dm/pnts 已弃用 V[13] | Tile 树、隐式切片 V[13] | 按 tileset、tile、content、feature 保存元数据 V[13] | 开放 |
| FBX、OBJ | FBX SDK 专有（U：未核实许可证） | 网格 | FBX 节点树；OBJ 无（mem） | FBX 用户属性（mem） | 存在开放读取器 |

glTF 扩展 V[9]：KHR_mesh_quantization、KHR_xmp_json_ld、EXT_mesh_gpu_instancing、EXT_meshopt_compression 和 KHR_gaussian_splatting 已正式批准。KHR_meshopt_compression 为 Release Candidate。EXT_structural_metadata 和 EXT_mesh_features 为 “Draft”，位于 CesiumGS fork，Khronos PR #2151 自 2022-04-25 起一直开放 V[10]。

USD 及 CAD V[12]：AOUSD Geometry Working Group 章程包括 “interoperability standards for CAD geometry data”（CAD 几何数据互操作标准）；Geometry 1.0 “expected later this year”（预计当年晚些时候发布，2026-07-21 所述）；BREP schema 处于 “limited internal release”（有限内部发布）状态。

厂商格式：SVF2 来自 Autodesk 的 Model Derivative 云服务 V[14]。Stream Cache 为专有格式 V[17]。Bentley iMdl 为非标准格式，由 MIT 许可的 iTwin.js 读取 V[16]。XKT v10 有开放规范，工具使用 AGPL-3.0 或商业许可证 V[15]。

## 2. 从 Rust 读取 B-rep CAD

| 方案 | 版本、活动情况 | 调研结果 |
|---|---|---|
| OCCT (C++) | 8.0.2 (2026-11-22)；C++17；LGPL-2.1 加例外条款 V[20] | 读取 AP214、AP203 及 AP242 的部分内容。名称、颜色、图层、GD&T 和装配结构仅能通过 STEPCAFControl_Reader (XCAF) 获取。内置 glTF writer (RWGltf_CafWriter)。8.0 加入带 occurrence 引用及 `Deduplicate` 的 BRepGraph。CMake 含 Emscripten 路径 V[20] |
| opencascade-rs 0.3.0 (2026-08-24)；occt-sys 7.8.1 | 最后提交 2026-11-03 | `read_step` 使用 STEPControl_Reader；无 STEPCAFControl 或 XCAFDoc 绑定，导致树、名称和颜色丢失。固定至 OCCT 7.8；issue #237 “Support OCCT 8.x” 开放中。默认通过 CMake 编译 OCCT V[19] |
| cadrum 0.9.3 (2026-12-04) | MIT 封装，静态 OCCT 8.0.2 | build.rs 从作者的 GitHub releases 下载预构建 OCCT。通过 wasi-sdk Docker 镜像支持 `wasm32-unknown-unknown`。`read_step` 返回扁平的 `Vec<Solid>` V[21] |
| occt-wasm 8.5.0 (2026-12-07) | 通过 Emscripten 使用 OCCT V8 | brotli 压缩约 4.5 MB；TypeScript API 提供 “XCAF assemblies”；产物仅 LGPL-2.1 V[21] |
| truck | crate 最后发布于 2024-09-20；master 活跃 | 已发布 truck-stepio 无装配导入，master 通过未发布的 `truck-assembly` 实现。34 个开放 issue，如 “Fusion's STEP products fail to load”（#136）V[22] |
| ruststep 0.4.0 (2024-09-20) | 最后提交 2025-03-19 | README 明确写着 “DO NOT USE FOR PRODUCT” V[22] |
| Fornjot | 已归档 | README：“This project has been shut down” V[23] |
| step-io 0.4.0 (2026-11-26) | 新项目 | 纯 Rust STEP 读取器，“Experimental”，未找到网格剖分器 V[25] |
| ifc-lite 33.0.0 (2026-12-07，MPL-2.0) | 非常活跃 | Rust 核心，可在 WASM 中运行；IFC2X3/4/4X3；自有精确算术 CSG 内核；暴露 globalId。六天内发布三个主版本。另一 Rust IFC crate ifc_rs 停在 0.1.0-alpha.9 (2024-12-04) V[24] |

LGPL：OCCT 例外只涉及编译进目标代码的头文件内容 V[20]。静态链接到闭源二进制仍适用 LGPL-2.1 的重新链接条款（为作者理解，并非法律意见）。动态链接 OCCT 的独立转换程序使运行时和 WASM 构建不包含 OCCT。

Rust 之外的转换器 V[26]：IfcOpenShell 0.9.0.post1 (2026-10-15，LGPL-3.0)；IfcConvert 输出 OBJ、DAE、GLB、STP、IGS、XML、SVG，并通过 `--use-element-guids` 以 GlobalId 命名元素。web-ifc 0.81 (2026-11-23，MPL-2.0)。Mayo v0.10.0 (2026-07-03，BSD-2)：支持 STEP、IGES 5.3、glTF，提供 CLI。CAD Assistant：闭源，可免费用于商业用途；读取 STEP 装配、名称、颜色、PMI。FreeCAD 26.3 (2026-12-03) 和 cadquery 下的 OCP 8.0.1.1 (2026-09-24) 同样封装 OCCT。

商业方案 V[18][27]：HOOPS Exchange 读取 STEP AP203/214/242 ed.1-3、JT 至 10.11、Parasolid 至 39、IFC 至 4.3，写入 glTF 和 USD；费用未公开。CAD Exchanger：首年加入费、年度维护费，加每终端用户机器分发费。Datakit：“No external licence”，条款需咨询。Pixyz（现 Unity Asset Transformer）：SDK 采用客户维护的 FlexNet 服务器上的浮动许可证，插件仅随 Unity Industry 提供。

## 3. 离散网格格式的 Rust crate

| Crate | 版本（日期） | 备注 |
|---|---|---|
| gltf | 1.4.1 (2024-05-10) | 验证时拒绝不在其扩展列表中的 `extensionsRequired` 条目，列表缺 KHR_mesh_quantization、EXT_meshopt_compression、EXT_mesh_gpu_instancing；相关 issue #408 和 #473 开放中。存在 `from_slice_without_validation` 以及原始扩展 JSON V[28] |
| goth-gltf | 0.3.2 (2026-09-23) | EXT_mesh_gpu_instancing 和 EXT_meshopt_compression 的 JSON struct；不读取 buffer V[28] |
| openusd | 0.9.0 (2026-11-20) | 纯 Rust。usda、usdc、usdz；含实例化的 composition；跟踪 AOUSD Core Spec 1.0.1 V[28] |
| tobj | 4.0.5 (2026-08-02) | OBJ V[28] |
| ufbx、fbxcel | 0.11.7 (2026-12-06)，0.9.0 (2022-10-29) | ufbx 绑定 C 加载器；fbxcel 久未更新 V[28] |
| meshopt | 0.7.0 (2026-10-17) | 封装最新上游 meshoptimizer 1.3。简化、meshlet、`clod_build` cluster LOD、编解码、切线。支持 wasm32 构建，但不含 cluster LOD V[28][29] |
| mikktspace、bevy_mikktspace | 0.3.0 (2022-02-12)，1.0.0 (2026-02-17) | V[28] |
| ktx2；basis-universal、basisu_c_sys | 0.5.0 (2026-04-19)；0.3.1 (2023-11-02)，0.9.1 (2026-09-21) | ktx2 仅解析容器；上游 Basis 为 v2_50 (2026-08-03) V[28] |
| 3D Tiles | bevy_3d_tiles 0.6.0、ogc_3d_tiles 0.1.0 | Bevy 专用，或仅 29 次下载 V[28] |

## 4. 生产系统的处理流程

| 系统 | 转换器 | 运行时格式 | 部件 ID | 属性存储 |
|---|---|---|---|---|
| Autodesk APS V[14] | Model Derivative 云服务，支持 70+ 格式 | SVF2，网格在同一及不同 viewable 之间共享 | 每次转换的 dbId；来源 externalId | SQLite 实体-属性-值数据库 |
| HOOPS Visualize Web (Communicator) V[17] | HOOPS Converter，需 Exchange 许可证 | WebSocket 服务端传输 Stream Cache，或 HTTP 传输 SCS 文件 | 创作阶段固定节点 ID 0..n | 产品结构 XML |
| NVIDIA Omniverse V[30] | HOOPS Exchange、JT Open Toolkit、ODA；独立进程以保持稳定性；建议 16-32 GB RAM | 含引用或可实例化引用的 USD | Prim 路径 | USD 属性 |
| Bentley iTwin V[16] | 连接器写入 iModel | 按需生成并缓存 iMdl tile；Mesh Export API 输出 3D Tiles | 每顶点 24 位要素索引 | iModel |
| xeokit V[15] | convert2xkt（IFC 经由 web-ifc，“alpha”；GLB） | XKT v10：几何复用、量化 | 对象 ID | XKT 中的属性集 |
| Cesium V[31] | Design Tiler (IFC、Revit、glTF)；带数据库的 BIM/CAD Tiler | 3D Tiles | 要素 | EXT_structural_metadata，或外部数据库 |
| Speckle V[32] | 连接器 | JSON 对象图 | `applicationId` | 对象自身 |

问题中提出的模式适用于 APS、HOOPS、iTwin、xeokit 和 Cesium 数据库切片器。Omniverse 和 Speckle 将属性存放在场景图中。Cesium 报告通过 Design Tiler 处理 100+ 建筑模型、400 万对象及 8 亿三角形 V[31]。

## 5. 处理 1M 部件的规模

- 绘制粒度：iTwin “does not render elements - it renders tiles”（渲染 tile 而非元素）。将 tile 内元素合并成尽可能少的网格；拾取和逐元素覆盖使用每顶点的要素索引及顶点着色器查找表 V[16]。EXT_mesh_features 将同样的索引定义为 `_FEATURE_ID_n` 顶点属性；EXT_mesh_gpu_instancing 允许自定义 `_ID` 实例属性 V[9][10]。
- 实例化检测：保留来源的实例化关系，再匹配几何。Pixyz 比较设定精度下的拓扑校验和与顶点位置；快速变体比较尺寸和多边形数（默认 0.98）V[27]。
- 网格剖分容差：HOOPS 和 Omniverse 预设采用 ChordHeightRatio 50 / 600 / 2000 / 5000 / 10000，对应角度 40 / 40 / 40 / 30 / 20 度 V[18][30]。OCCT BRepMesh 接受线性偏差（绝对或相对）及角度偏差，文档示例为 0.01 和 0.5 rad V[20]。
- LOD：meshopt 简化及 cluster LOD V[28]。Pixyz 警告将三角形数减至 10-20% 以下会使几何失真 V[27]。
- 小部件剔除：iTwin 省略尺寸小于 tile 弦误差容限的元素 V[16]。
- 核外处理（out-of-core）：iTwin 按需 tile、HOOPS 流式传输、3D Tiles 隐式切片 V[13][16][17]。
- 大小：规范示例的顶点量化后由 48 字节降至 20 字节 V[9]。meshoptimizer：索引每三角形 1-1.2 字节，量化顶点压缩 2-4 倍，解码 3-6 GB/s V[29]。CAD 估算（16 位位置、打包法线、32 位部件索引）：每三角形 4-9 字节。1M 部件、每部件 2,000 三角形则为 8-18 GB，必须采用实例化和 LOD。

## 6. 跨重新导出的稳定标识

| 来源 | 稳定 | 不稳定 |
|---|---|---|
| STEP | 按基于 AP242 ed.4 编写的 CAx-IF Persistent IDs practice 使用 UUID（`uuid_attribute`）：v1.0 2023-11-28，v1.8 2026-03-13；覆盖产品、产品版本、PMI、拓扑 V[3][4] | `#n` 实例名称（mem：作用域限单文件）；名称是自由文本 |
| IFC | GlobalId，128 位 GUID 用 22 字符表示 V[8] | STEP 实例 ID |
| APS | externalId（Revit UniqueId、AutoCAD handle）V[14] | dbId：“即使是同一模型的不同版本，对象 ID 也可能不同” V[14] |
| iTwin | FederationGuid；ExternalSourceAspect（Identifier、Kind、Scope、Version、Checksum）V[16] | |
| HOOPS | | 连续节点 ID：同一文件跨加载一致 V[17]；重新转换时的行为未记录 |
| USD | Prim 路径 V[33] | 重命名或更改父节点 |
| Speckle | `applicationId` V[32] | `id`，内容哈希 |

可采用 iTwin 的方案：逐部件保存源标识、种类、作用域和校验和，在重新导入时匹配。

## 建议方案

```mermaid
flowchart LR
  S["STEP、IGES"] --> O["OCCT 8 XCAF shim"]
  I[IFC] --> C[IfcConvert]
  T["glTF、USD、FBX、OBJ"] --> R["Rust 读取器"]
  O --> G["中间格式：GLB + 部件索引"]
  C --> G
  R --> G
  G --> P["打包：实例化、LOD、分块"]
  G --> D[("按部件 ID 索引的属性表")]
  P --> K["运行时资产包"]
  K --> N["桌面运行时"]
  K --> W["浏览器运行时"]
  D --> A["数据 API 绑定"]
```

1. **独立转换 CLI，仅原生。** OCCT（LGPL、C++17、CMake）和转换内存不进入库 crate 和 WASM 构建；后续可用商业 SDK 替换 OCCT 而保持相同输出。浏览器内 STEP 导入仍是可选方案（cadrum、occt-wasm），约 4.5 MB，须遵守 LGPL 条款。
2. **中间格式：glTF 2.0 + 正式批准的扩展 + 旁路属性表。** GLB 含量化、meshopt 压缩的缓冲区，对重复部件实例化，含部件索引属性，以及 SQLite 或 Parquet 属性表。USD 缺量化与压缩层、CAD schema 尚未发布，Rust 读取器未到 1.0。EXT_structural_metadata 仍为草案，暂不作为主属性存储。自定义格式仅用于运行时资产包。
3. **首先采用 OCCT 8.0.x，通过 XCAF 接入。** shim 遍历 XCAF 树并输出网格剖分、变换、名称、颜色、occurrence 路径；可先从 RWGltf_CafWriter 输出入手。opencascade-rs 与 cadrum 会丢弃树结构。
4. **IFC：** 使用 IfcConvert 搭配 `--use-element-guids` 转为 GLB；待 ifc-lite API 稳定后评估。
5. **离散网格输入：** 基于 `gltf-json` 类型、跳过验证并加入 `meshopt` 解码的轻量 glTF 加载器；其余格式采用 `openusd`、`ufbx`、`tobj`。
6. **标识：** 有源 ID 时部件 ID = 源 ID 哈希，否则使用产品名称 occurrence 路径加同级索引；保留几何校验和用于重绑报告。

**主要风险：** STEP 的稳定标识。若导出 CAD 系统未提供 ed.4 UUID，则从名称与树位置合成 ID，重命名或重排装配会破坏绑定。缓解方式为每次重新导入生成重绑报告，并提供用户可编辑的映射表。第二个风险是 OCCT 在 1M 部件 STEP 装配上的时间及内存占用尚未测量。

## 待解决问题

- 哪些 CAD 系统导出 AP242 ed.4 UUID？CAx-IF 测试套件覆盖此项（U：搜索列表）；未发现按厂商划分的结果。
- OCCT 8 读取加网格剖分时间、100k 至 1M 部件时的峰值内存，未找到一手数字。
- `openusd` 能否构建至 wasm32？未核实。

## 来源

1. https://www.iso.org/standard/84300.html （通过第三方页面获取，直接请求返回 403）
2. https://www.ap242.org/ap242-standard.html
3. https://www.mbx-if.org/home/cax/recpractices/
4. https://www.mbx-if.org/home/wp-content/uploads/2025/10/rec_pracs_PID_v1.7.pdf
5. https://www.iso.org/standard/86064.html
6. https://plm.sw.siemens.com/en-US/plm-components/jt/jt-open-program/
7. https://technical.buildingsmart.org/standards/ifc/ifc-schema-specifications/
8. https://ifc43-docs.standards.buildingsmart.org/IFC/RELEASE/IFC4x3/HTML/lexical/IfcGloballyUniqueId.htm , https://ifc43-docs.standards.buildingsmart.org/IFC/RELEASE/IFC4x3/HTML/lexical/IfcRoot.htm
9. https://github.com/KhronosGroup/glTF/tree/main/extensions （README 及各扩展规范）
10. https://github.com/CesiumGS/glTF/tree/3d-tiles-next/extensions/2.0/Vendor , https://github.com/KhronosGroup/glTF/pull/2151
11. https://github.com/PixarAnimationStudios/OpenUSD/releases
12. https://aousd.org/news/core-spec-announcement/ , https://aousd.org/working-groups/ , https://aousd.org/news/alliance-for-openusd-drives-global-3d-data-interoperability-and-agentic-ai-workflows-with-new-core-specification-milestones-and-members/ , https://aousd.org/feed/
13. https://docs.ogc.org/cs/22-025r4/22-025r4.html , https://github.com/CesiumGS/3d-tiles/blob/main/specification/README.adoc
14. https://aps.autodesk.com/en/docs/model-derivative/v2/developers_guide/basics/preperation , https://aps.autodesk.com/blog/update-svf2-ga-new-streaming-web-format-forge-viewer-now-production-ready , https://aps.autodesk.com/blog/accessing-design-metadata-without-viewer
15. https://xeokit.github.io/xeokit-convert/specs/ , https://github.com/xeokit/xeokit-convert , https://github.com/xeokit/xeokit-sdk
16. https://www.itwinjs.org/learning/display/tileformat/ , https://www.itwinjs.org/learning/display/tilecache/ , https://www.itwinjs.org/bis/guide/fundamentals/federationguids/ , https://www.itwinjs.org/bis/domains/provenance-in-bis/ , https://developer.bentley.com/apis/mesh-export/overview/ , https://github.com/iTwin/itwinjs-core
17. https://docs.techsoft3d.com/communicator/latest/overview/technical-overview.html , https://docs.techsoft3d.com/communicator/latest/prog_guide/data_import/authoring/libsc-assembly-tree-node-ids.html , https://docs.techsoft3d.com/communicator/latest/overview/faqs.html
18. https://docs.techsoft3d.com/hoops/exchange/start/supported-formats.html , https://docs.techsoft3d.com/hoops/exchange/api/c/enums/A3DETessellationLevelOfDetail.html
19. https://github.com/bschwind/opencascade-rs （0.3.0 源码、issue 237） , https://crates.io/crates/occt-sys
20. https://github.com/Open-Cascade-SAS/OCCT (releases, V8_0_0 notes, OCCT_LGPL_EXCEPTION.txt, RWGltf sources) , https://dev.opencascade.org/doc/overview/html/occt_user_guides__step.html , https://dev.opencascade.org/doc/overview/html/occt_user_guides__xde.html , https://dev.opencascade.org/doc/overview/html/occt_user_guides__mesh.html
21. https://github.com/lzpel/cadrum （0.9.3 源码） , https://github.com/andymai/occt-wasm
22. https://github.com/ricosjp/truck (master, issues, crates.io dependencies of truck-stepio 0.3.0) , https://github.com/ricosjp/ruststep
23. https://github.com/hannobraun/fornjot
24. https://github.com/LTplus-AG/ifc-lite , https://crates.io/crates/ifc-lite-core , https://github.com/MetabuildDev/ifc_rs
25. https://github.com/elgar328/step-io
26. https://pypi.org/project/ifcopenshell/ , https://docs.ifcopenshell.org/ifcconvert/usage.html , https://github.com/ThatOpen/engine_web-ifc , https://github.com/fougue/mayo , https://opencascade.com/products/cad-assistant/ , https://github.com/FreeCAD/FreeCAD/releases , https://github.com/CadQuery/OCP/releases
27. https://cadexchanger.com/products/sdk/pricing/ , https://www.datakit.com/en/crosscad_ware.php , https://docs.unity.com/en-us/asset-transformer-sdk/2025.7/manual/installation/license/licensingintro , https://unity.com/products/pixyz/faq , https://docs.unity.com/en-us/asset-transformer-sdk/2026.4/api/python/algo_functions , https://docs.unity.com/en-us/asset-transformer-sdk/2026.1/manual/sdktips/optimization-guidelines
28. https://crates.io/crates/<name> （第 3 节所述各 crate 的 API 和源码） , https://github.com/gltf-rs/gltf/issues
29. https://github.com/zeux/meshoptimizer (README, releases)
30. https://docs.omniverse.nvidia.com/kit/docs/omni.kit.converter.hoops_core/latest/Overview.html , https://docs.omniverse.nvidia.com/kit/docs/omni.kit.converter.cad/latest/Overview.html , https://docs.omniverse.nvidia.com/kit/docs/omni.kit.converter.jt_core/latest/Overview.html
31. https://cesium.com/learn/bim-cad/tiling-bim-cad-models/bim-cad-tiler-selection-guide/ , https://cesium.com/blog/2024/12/03/cesium-design-tiler-and-revit-add-in/
32. https://docs.speckle.systems/developers/data-schema/object-schema , https://docs.speckle.systems/developers/data-schema/concepts
33. https://openusd.org/release/glossary.html
