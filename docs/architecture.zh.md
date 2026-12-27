# 架构

[English](architecture.md) | 简体中文

本框架用于渲染三维数字孪生。场景包含 CAD 模型生成的网格、点云和高斯泼溅，并在其上绘制屏幕空间和世界空间 UI（标签、面板、仪表盘）。声明式绑定将外部系统的实时信号映射到场景与 UI 属性。UI 事件回传给这些系统。仿真模块计算风、水及刚体运动。

各项选型的理由见 [设计决策](design.zh.md) 中 D1 至 D48。来源见 `research/`。本篇介绍目标架构及当前实现。已实现的场景路径使用确定性工厂场景生成器及预处理好的网格场景，支持实时信号、面板文档、零件运动、GPU 粒子仿真、激光扫描、训练得到的泼溅、嵌入、模型遍历和截图。转换器与 CAD 加载器，协议适配器，通用场求解器及示例中的 Rust 构建器均为规划内容。英文版 [架构](architecture.md) 中的 claim 代码块描述已实现接口与设计约束，用于检查逻辑一致性并解析指向代码的字面引用。具体行为通过 [测试标准](testing.zh.md) 中的检查验证。

## 范围

**需求。**

- 加载现有 CAD 模型并保留零件结构。
- 在屏幕及三维场景中绘制文字、面板和仪表盘。
- 在同一场景中渲染网格、点云及高斯泼溅。
- 提供 API，接收数据和信号，将其映射到场景和 UI 元素，并发送 UI 事件。
- 提供用于风、水等效果的简单物理引擎。

**已决定。**

- 目标平台为原生桌面（Vulkan、Metal、DX12）及浏览器（wasm32 + WebGPU，以 WebGL2 作为回退）。
- 框架以库 crate 及由场景文件驱动的运行时程序交付。
- 首批 CAD 来源为 STEP、IGES、IFC 及三角网格格式（glTF、USD、FBX、OBJ）。
- 首个孪生场景为工厂或生产线，包含数千至约 100 万零件、实时 PLC 与传感器信号，采用局部坐标。
- 该场景的性能目标为 4K（3840x2160）下 60 fps。
- 团队人数未定，工作应能分给任意人数（见 `plan.md`）。
- 在帧预算允许的范围内尽可能还原真实材质，使用基于物理的程序化材质、基于图像的光照及级联太阳光阴影（D19 至 D22）。

**尚未确认的假设。**

- 参考 GPU 为可供测试的 NVIDIA RTX 3060 Laptop，显存 6 GB。
- CAD 模型的上下文可能包括约 10 亿个点的点云及数百万个高斯泼溅的集合。
- 信号规模为 1 万至 100 万条，频率 1 Hz 至 1 kHz。
- “简单物理”指用于可视化和假设情景探索的信号驱动场，暂不用于须认证的分析。

**首版范围之外。** 单个场地地图（D46）以外的地理空间参考系统和地形、场景编辑器、浏览器内 CAD 导入、三维自由液面、XR、服务端像素流。

## 进程

目标进程共用一套库 crate。目前 `dt-viewer` 管理原生窗口，`dt-runtime` 是提供可选离屏截图和刚体接触功能的 API 服务端，`dt-web` 是浏览器库，`dt-convert` 为规划内容。Rust 应用也可以直接链接这些 crate，无需运行 `dt-runtime`。

| 可执行程序 | 目标 | 职责 |
|---|---|---|
| `dt-convert` | 原生 CLI | 将源资产转换为资产包及打包扫描。只有该进程链接 CAD 内核。 |
| `dt-runtime` | 原生 | 提供文档、信号与事件，可选工厂零件模型、刚体接触和离屏渲染。使用 `--study` 时比较文档中产线的各个方案，然后退出（D42）。协议适配器尚在规划中。 |
| `dt-web` | wasm32 + WebGPU 或 WebGL2 | 在 Web 应用的浏览器画布中渲染，作为 `dt-runtime` 服务端的客户端或由应用直接提供数据（Web 嵌入）。 |

```mermaid
flowchart LR
  SRC["CAD 文件、扫描数据、泼溅文件"] --> CONV["dt-convert"]
  CONV --> STORE[("资产包、扫描、泼溅")]
  PLC["PLC、消息代理"] --> AD
  subgraph RT["dt-runtime，原生"]
    AD["适配器"] --> SIG["信号存储"]
    SRV["API 服务端"] --> SIG
    SIG --> VIEW["渲染器与 UI"]
    VIEW --> BUS["事件总线"]
    BUS --> SRV
  end
  STORE --> VIEW
  STORE -->|"HTTP Range"| WEB["dt-web，浏览器"]
  SRV <-->|"REST 与 WebSocket"| WEB
  EXT["外部应用"] <-->|"REST 与 WebSocket"| SRV
  BUS -->|"webhook、MQTT"| EXT
```

## 工作区

所有 Rust crate 位于同一个 Cargo 工作区。下表及依赖图描述目标模块划分，其中 `dt-core`、`dt-adapters` 和 `dt-app` 为规划内容，`dt-io` 目前只包含点云读取器。

| Crate | 职责 | 能否构建为 wasm32 |
|---|---|---|
| `dt-core` | 场景模型、标识符、f64 变换、场景文件类型、能力级别 | 是 |
| `dt-renderer` | 用于网格、点、泼溅、场和标签的 wgpu 渲染器，支持拾取及轮廓线 | 是 |
| `dt-ui` | 保留式 UI 树、布局、文本塑形、字形图集、控件、图表及二维绘制 | 是 |
| `dt-io` | 点云读取器、圆盘拟合和打包扫描（D8、D45）、泼溅读取器（D9）、用于场地地图的 glTF 网格（D46）。规划：资产包读写、glTF 加载器、场读取器、文件与 HTTP Range 获取 | 读取器是，构建器仅原生 |
| `dt-data` | 信号目录和存储、派生信号、绑定、事件总线 | 是 |
| `dt-sim` | 场、求解器调度器、计算求解器、刚体 | 是 |
| `dt-api` | 传输类型、API 客户端及 `server` feature 下的 API 服务端 | 客户端是，服务端否 |
| `dt-adapters` | MQTT 和 Sparkplug B、OPC UA、Modbus | 否 |
| `dt-app` | 应用构建器、帧循环、窗口及输入集成 | 是 |

当前工作区中，`dt-scenegen` 生成工厂场景及其零件实例和组元数据。`dt-viewer` 通过原生和浏览器共用的 `Stage` 集成 `dt-data`、`dt-io`、`dt-renderer`、`dt-ui`、`dt-sim` 与 API 客户端。`dt-runtime` 也使用其场景准备及渲染器来生成截图。

```mermaid
flowchart BT
  renderer["dt-renderer"] --> core["dt-core"]
  ui["dt-ui"] --> core
  io["dt-io"] --> core
  data["dt-data"] --> core
  sim["dt-sim"] --> core
  api["dt-api"] --> data
  adapters["dt-adapters"] --> data
  app["dt-app"] --> renderer
  app --> ui
  app --> io
  app --> data
  app --> sim
  runtime["dt-runtime"] --> app
  runtime --> api
  runtime --> adapters
  web["dt-web"] --> app
  web --> api
  convert["dt-convert"] --> io
```

`dt-renderer`、`dt-ui`、`dt-sim` 和 `dt-data` 互不依赖。`dt-app` 将 `dt-ui` 生成的字形序列和图集传给标签绘制通道，将 `dt-sim` 的场资源传给场显示通道。

### 接口契约

以下为目标架构的模块接口契约。目前已实现的接口通过 `dt-data` 文档和场景模型类型、`dt-renderer` 场景缓冲区及 `dt-api` 传输类型提供。契约发生变更时须更新版本。

| 契约 | 定义于 | 使用者 |
|---|---|---|
| 场景文档：Rust 类型与 JSON Schema | `dt-core` | 场景文件、API、所有 crate |
| 实例状态表 | `dt-core` | `dt-data` 写入状态，`dt-sim` 写入变换，`dt-renderer` 上传 |
| 场描述 | `dt-core` | `dt-sim` 产生，`dt-renderer` 显示 |
| 资产包数据块布局：簇、顶点及实例记录 | `dt-core` | `dt-io` 构建与读取，`dt-renderer` 直接上传 |
| 资产包容器：清单及数据块目录 | `dt-io` | `dt-convert`、运行时 |
| 传输协议：OpenAPI 文档和 WebSocket 帧 | `dt-api` | `dt-web`、外部客户端、进程外适配器 |
| 扩展 trait | 各 trait 所扩展的 crate | 适配器、映射、控件、求解器、加载器、接收端 |

## 场景模型与标识

场景由节点树及每类可渲染对象对应的一张稠密表组成：网格实例、点云、泼溅集合、标签、面板、场。整个设计不采用 ECS。

- **节点。** 包含路径（如 `line1/robot3/axis2`）、父节点、f64 局部变换、标签以及指向属性表的行引用。节点来自 CAD 装配树、场景文件或 API。
- **PartId（u64）。** 加载及重新导入时保持稳定。源格式若包含标识符（IFC GlobalId、AP242 第 4 版 UUID、USD prim 路径），转换器由其生成 PartId，否则通过产品名称与同级索引构成的实例路径生成。
- **InstanceIndex（u32）。** 加载时分配的稠密行索引，用于定位 CPU 表及 GPU 缓冲区，仅在进程内使用。
- **逐实例状态。** 可见性、颜色覆盖、幽灵标记、高亮、变换覆盖，由绑定及 API 写入。CPU 保存稠密实例记录，向 GPU 存储缓冲区上传已修改的区间。
- **组。** 包含键（如 `line/3` 或 `zone/2-1`）、名称和属性。组来自场景（场景生成器的厂房、生产线、工位和区域）以及文档的 `groups`，包含零件和其他组。组隶属关系与安装关系（零件包含安装于其上的对象）形成 `contains` 边，共同构成零件模型的有向无环图（D33）。节点可以属于多个组，如同时归属于生产线和地面区域的工位。

场景文件、绑定及模型 API 资源通过键或 PartId 定位持久零件。查看器的事件载荷还包含临时实例索引（见事件一节）。

世界空间采用右手坐标系、Z 轴向上、单位为米。目前工厂场景的 CPU 和 GPU 均使用 f32 变换。f64 变换及移动相机原点用于更大坐标范围，尚在规划中。

## 帧生命周期

```mermaid
flowchart TD
  A["1. 输入：窗口事件与 API 控制消息"] --> B["2. 信号：将适配器队列排入存储，构建变更列表"]
  B --> C["3. 绑定：更新派生信号，对已变更信号运行映射内核"]
  C --> D["4. 仿真：在时间预算内运行固定步长求解器"]
  D --> E["5. UI：布局有变动的节点，重绘有变动的面板"]
  E --> F["6. 流式加载：选择 LOD、调度加载、在字节预算内上传"]
  F --> G["7. 渲染"]
  G --> H["8. 回读：拾取和探针数据转换为事件与信号"]
  H --> A
```

第 2 至 6 步的目标是使工作量受已变更数据限制。目前共享的 Stage 接收输入数据，应用有变动的绑定，上传样式，计算运动，同步面板和场景标记，推进粒子求解器，执行渲染并轮询回读结果。运动及场景叠加元素处于活动状态时会每帧重新求值。

## 渲染器

`dt-renderer` 是基于 wgpu 的 GPU 驱动渲染器。场景数据位于 GPU 存储缓冲区，由计算通道决定绘制内容。

**能力级别。** `Core` 只使用 WebGPU 核心功能和默认限制，可运行于所有具备这些能力的目标平台。`WebGl2` 是没有存储缓冲区和计算着色器的浏览器所用的回退级别（D38）：场景数据表为整数纹理，由 CPU 执行剔除，暂不绘制 UI 面板。`Native` 为规划内容，在适配器提供所需功能时开启快速路径（间接绘制计数、64 位原子操作、网格着色器）。各级别共用光栅化和着色的着色器，快速路径替换其中的单个通道。

**GPU 场景。** 存储缓冲区保存实例（变换、网格、材质、逐实例状态）、簇（包围范围、偏移、LOD 误差）、量化顶点、索引和材质。资产包构建器将每个网格切分为至多 128 个三角形的簇，并构建一条简化网格 LOD 链。

**绘制方案。** 计算通道对实例和簇执行视锥剔除、选择 LOD，并将保留的（实例、簇）对追加到每种簇大小类别（16、32、64 或 128 个三角形）对应的列表中。四个类别分别进行一次间接绘制，实例数为列表长度。顶点着色器通过簇与顶点索引从存储缓冲区拉取位置。每个渲染通道内的几何绘制调用数固定。Hi-Z 遮挡剔除和更多材质管线变种尚在规划中。

**可见性缓冲区。** 几何通道为每个像素写入两个 u32（实例索引、三角形地址）及 reverse-Z f32 深度。全屏通道根据缓冲区执行着色。拾取、选择遮罩和边线也读取该缓冲区。

```mermaid
flowchart LR
  CULL["剔除和 LOD 选择，计算"] --> VIS["可见性与深度"]
  VIS --> HIZ["供下次剔除使用的 Hi-Z 金字塔"]
  CULL --> SHD["级联阴影：逐级剔除并绘制深度"]
  SHD --> SHADE
  VIS --> SHADE["不透明着色、边线、环境光遮蔽"]
  SHADE --> PTS["扫描：ID 与深度，然后是颜色"]
  PTS --> SPL["泼溅：投影、排序、混合、合成"]
  SPL --> SEE["半透视零件：两层，着色并混合"]
  SEE --> PAN["世界空间面板"]
  PAN --> FLD["场：水面、粒子、切片、体积"]
  FLD --> CAP["剖面封盖"]
  CAP --> TONE["色调映射"]
  TONE --> OVL["选中轮廓和标签"]
  OVL --> SUI["屏幕空间 UI"]
```

- **拾取。** 渲染器将光标下的 ID 与深度纹素复制到缓冲区并异步映射。一帧或多帧后返回对象类别、PartId（或点索引、泼溅索引）和世界坐标。
- **半透视零件（D56）。** `InstanceStyle::see_through` 将零件移出实体场景，并以两个剥离图层绘制在其上。拾取、环境光遮蔽和被遮挡的面板只读取实体场景。
- **剖切与截图淡化。** 剖面封盖尚在规划中。截图的淡化效果通过不透明浅灰色样式覆盖实现（D34）。
- **轮廓线。** 选择遮罩来自可见性缓冲区。绑定轮廓线（D27）由单独的通道实现，`InstanceStyle.outline` 定义每个零件的颜色，通道按颜色分组，向 HDR 缓冲区加入发光的外轮廓。
- **路径（D27）。** `set_paths` 上传带状几何（平铺在地面或面向相机），包含宽度、辉光、虚线和虚线速度。虚线在 GPU 上随 `settings.time` 移动。路径进行深度测试，并在泛光前绘制到 HDR 缓冲区。
- **面板效果（D28、D29）。** `Overlay` 可接收背景（来自泛光 mip 链的圆角矩形背后模糊场景），还可在该矩形中应用液态玻璃（`Glass`：折射、色散、饱和度、色调、边缘光、线条和投影）及面板四周的辉光。
- **抗锯齿。** 色调映射后使用 FXAA。可见性缓冲区不适合使用 MSAA。

**着色。** 全屏通道通过视线与可见性缓冲区指定三角形的交点重建每个像素的位置、重心坐标和屏幕空间导数，无需为每个像素存储属性。

- **材质（D19）。** 每种材质使用 64 字节记录。基于物体空间的程序化图案提供颜色变化、凹凸及粗糙度，无需 UV 或纹理。
- **光照（D21）。** 加载时将环境图像烘焙成预过滤立方体贴图、DFG 表和球谐辐照度，再加上从环境图像提取或直接设置的一盏解析太阳光。
- **阴影（D20）。** 四级级联，均以正交模式通过簇绘制路径执行剔除及仅深度绘制，用旋转的泊松 PCF 采样。
- **环境光遮蔽。** 根据深度计算 GTAO，再进行深度感知模糊，只应用于间接光。
- **色调映射（D22）。** 对 `rgba16float` 缓冲区进行曝光处理及 Khronos PBR Neutral 色调映射，输出至 `rgba8unorm-srgb`。

## 资产

`dt-convert` 将各种源格式转换为统一的中间格式，再生成资产包。运行时加载资产包、打包扫描、泼溅文件以及普通 glTF。在原生平台上，场景文件可直接指定 STEP 或 IFC 文件，由运行时调用 `dt-convert` 并按内容哈希缓存结果。

```mermaid
flowchart LR
  S["STEP、IGES"] --> O["OCCT 8 XCAF 桥接层"]
  I["IFC"] --> C["IfcConvert"]
  T["glTF、USD、FBX、OBJ"] --> R["Rust 读取器"]
  O --> G["中间格式：带零件索引的 GLB 及属性表"]
  C --> G
  R --> G
  G --> P["资产包构建器：实例化、簇、LOD、空间分块"]
  P --> K[".dtpack"]
  P --> RB["与上一个资产包比较的重新绑定报告"]
  L["LAS、LAZ、E57、PCD、PLY"] --> CO["scan-convert"]
```

资产包为一个带数据块目录的文件，可通过 HTTP Range 请求读取：

| 区段 | 内容 |
|---|---|
| 清单 | 版本、单位、包围范围、数据块目录 |
| 节点树 | 父节点索引、名称、PartId |
| 属性表 | 每个零件一行，采用列式存储（Arrow IPC） |
| 网格数据块 | 量化位置、紧凑法线、簇、LOD 链，经 meshopt 压缩 |
| 实例数据块 | 变换、网格、材质、PartId，按空间单元分组 |

```mermaid
stateDiagram-v2
  [*] --> Declared
  Declared --> Converting: 源数据非资产包，仅原生平台
  Converting --> Indexed: 资产包已写入缓存
  Converting --> Failed: 转换器错误
  Declared --> Indexed: 清单、节点树和属性表已加载
  Indexed --> Streaming: 根据屏幕空间误差请求数据块
  Streaming --> Resident: 数据块已上传 GPU 内存池
  Resident --> Streaming: 相机移动，需要更多数据块
  Resident --> Evicted: 内存池已满，逐出最久未使用的数据块
  Evicted --> Streaming: 再次需要数据块
  Failed --> [*]
```

GPU 内存采用多个固定大小的内存池，实行最近最少使用（LRU）逐出策略。每帧上传的数据受字节预算限制。

## 点云与高斯泼溅

- **点（D45）。** `dt-io` 读取 LAS、LAZ、E57 和 PLY，并为每个点拟合一个有向高斯圆盘。`scan-convert` 将结果写为打包的 `.dtscan` 文件，浏览器只加载此格式；原生查看器也可在加载时于内存中转换，并抽稀至 2,000 万个点。`Renderer::set_scans` 接收圆盘及其放置方式。CPU 每帧剔除数据块并决定每块绘制多少圆盘；一个通道写入深度和圆盘 ID，一个通道累加该深度附近的加权颜色，最后将均值写入 HDR。
- **查看器中的扫描。** `ScanManager` 跟随文档的 `scans`：在后台加载文件，写入 `scan/<id>/loaded` 和 `scan/<id>/points`，并向 `SimManager` 提供扫描所填充的网格单元。
- **流式加载（D8）。** `.dtscan` 文件是由粗到细的数据块树。`dt-renderer` 每帧在圆盘预算内选出视图所需的数据块，对缺少的数据块绘制其父节点，并列出缺少的数据块。`ScanManager` 按字节范围读取它们：原生平台由线程读取文件，浏览器通过 HTTP；每帧至多上传 48 个，并保留供拾取读取的副本。尚未实现：作为 `Native` 快速路径的计算光栅化。
- **泼溅（D9）。** `dt-io` 在原生平台和浏览器中将 PLY、SPZ 和 glTF `KHR_gaussian_splatting` 读入统一的分块 GPU 布局。`Renderer::set_splats` 接收缓冲区及其放置方式。CPU 每帧剔除数据块，计算通道投影其中的泼溅，GPU 基数排序对所有放置实例统一排序，再以索引四边形从远至近混合，并被零件和扫描的深度遮挡。结果合成到 HDR，泼溅覆盖像素大部分时写入其平均深度。
- **查看器中的泼溅。** `SplatManager` 跟随文档的 `splats`，方式与 `ScanManager` 处理扫描相同，并写入 `splat/<id>/loaded` 和 `splat/<id>/count`。二者均由 `Assets` 持有。
- **实时图层（D41）。** `dt_data::Layers` 保存程序发送的形状；Hub 和每个查看器的 `World` 各持有一份并传递修改。`LayerManager` 每帧将数量有限的形状转换为泼溅，并作为 `set_splats` 的最后一个放置实例统一绘制。运行时快照以同样方式处理，但没有数量限制。
- **拾取。** 点云拾取返回该点在源文件中的索引及其 f64 源坐标。泼溅覆盖像素大部分时，一个只在拾取时运行的通道列出该像素上的泼溅，并返回贡献光线最多的一个。

## UI

`dt-ui` 维护保留式 UI 节点树。场景文件与 Rust 构建器均可生成此树。

```mermaid
flowchart TD
  SF["场景文件或 Rust 构建器"] --> T["带绑定的保留式 UI 树"]
  D["已绑定的信号值"] --> T
  IN["指针、键盘、射线命中"] --> T
  T -->|"尺寸变化"| LY["布局，taffy"]
  T -->|"值变化"| P["绘制器"]
  LY --> P
  TX["文本布局，parley"] --> P
  P --> SC["屏幕"]
  P --> RT["场景中的四边形纹理"]
  T --> AK["无障碍树"]
```

- **布局与绘制。** 绑定值发生变化而节点大小不变时，只重绘该节点，无需重新布局。绘制器通过 vello 将矩形、路径、字形序列和图像绘制到任意纹理视图，因此同一棵树既可用于屏幕，也可用于世界空间面板。只有面板子树有变动时才重绘其纹理。
- **当前已实现。** 面板的 `body` 为由行、列、网格、堆叠、抛物线弧及控件（数值显示、仪表、刻度带、条形图、图表、平面或抛物线时间轴、矢量图、状态、字段、按钮、选项组、文字、分隔线）组成的树，在文档的 `panels` 中声明，并附带 `theme`、各面板的 `style`（含 `shape`：矩形、胶囊形、切角、抛物线拱、多边形或 SVG 路径）及可选的三维曲面或透视 `surface`（`bend`、`curve_y`、`pitch`、`yaw` 或 `world_size`）。`dt_data::Resolver` 根据存储及历史信号解析内容（D25、D26、D32）。`dt-ui` 使用 taffy 布局节点树，使用 parley 对文本塑形（Geist、Geist Mono），使用 vello 将每个已变更面板绘制到自己的纹理（对于非矩形模糊或玻璃形状另缓存一份 `R16Float` 轮廓有符号距离场），将世界空间面板放置在锚点旁（或布置为三维世界空间曲面），将 HUD 面板停靠在九个位置之一（D24、D32）。弹簧动画、淡入、辉光、背景模糊和渐变由样式决定（D28），`style.glass` 将背景变为液态玻璃（D29）。`style.preset` 指定一种外观（`material`、`dither`、`gradient`、`device`）并提供默认值，`dither` 和 `ramp` 也可单独设置，`documents/styles.json` 对比各种外观（D36）。渲染器在 `encode_overlays` 中绘制面板。文档的 `scene` 增加由渲染器绘制的路径、轨迹和标记（D27）。
- **控件。** 容器（flex、grid）、滚动、文字、数值显示、仪表、条形图、时间序列图、表格、图像、按钮、切换开关、滑块、选择器。图表将历史数据缩减为每列像素的最小值和最大值。
- **标签。** 标签由渲染器通道绘制，从覆盖率图集中以设备像素大小实例化字形四边形，锚定至节点，支持深度测试或始终置顶。屏幕空间网格根据优先级丢弃重叠标签。
- **输入。** 命中检测顺序为屏幕 UI、世界空间面板（将指针映射到面板坐标），最后为场景拾取。点击面板按钮发出 `dt.ui.button`。
- **场地地图（D46）。** `map` 节点显示网格文件。`dt-viewer` 中的 `MapManager` 负责加载文件，将指针输入转换为地图自身的视图，在内容变化时用 `MapPass` 将其绘制到纹理，并将名称和主相机标记交给 `dt-ui` 绘制在其上。
- **检查器。** 在 feature 开关下使用 egui 提供开发者浮层，展示场景树、属性及帧耗时。

## 数据

### 信号存储

信号目录为每个信号路径分配一个稠密 u32 ID。存储以结构分离数组（SoA）列保存每个信号的最新数据，包括值、时间、质量及变更代次。存储忽略早于当前值的采样，在读取变更列表前对每个已变更 ID 只记录一次。历史记录为图表和轨迹所跟踪的信号保留有界环形缓冲区。目录元数据（类型、单位、来源及预期周期）、单生产者适配器队列与派生信号依赖图尚在规划中。

```mermaid
stateDiagram-v2
  [*] --> Unknown
  Unknown --> Good: 首个采样
  Good --> Uncertain: 数据源报告不确定
  Good --> Bad: 数据源报告错误
  Good --> Stale: 在预期周期内无采样
  Uncertain --> Good: 正常采样
  Bad --> Good: 正常采样
  Stale --> Good: 新采样
```

### 绑定

一个绑定包含四个部分。

| 部分 | 示例 |
|---|---|
| 选择器 | 节点路径、标签、属性表查询 |
| 来源 | 信号路径，或按选中零件解析的模板，如 `line1/{part.asset_id}/temp` |
| 映射 | 阈值、值映射、色阶、线性缩放、文本格式 |
| 目标 | 颜色、可见性、幽灵化、变换、标签文本、图表序列、仪表值、告警状态 |

绑定在文档加载时解析为信号与实例的对应关系，颜色映射只编译一次，按信号 ID 建立索引。每帧将绑定应用于有变更的信号，并写入实例状态。UI 解析器单独读取信号值及历史。按映射和目标类别分组的内核以及 CEL 派生信号尚在规划中。

文档的 `see_through` 条目设置零件的透视程度（D56），可按材质名称、按与 `motions` 相同的 `select`，或同时按两者选择：

```json
{ "see_through": [{ "material": "wall", "amount": { "signal": "view/walls", "default": 0.4 } }] }
```

`amount` 从 0（实体）到 1（不可见），可为数值或信号。`element.write({ "view/walls": 0.6 })` 可在场景运行时更改。材质名称来自场景文件元数据中的 `materials` 列表。

### 运动

文档的 `motions` 控制零件运动（D31）。每项按零件类别、网格名称 glob 模式或零件 ID 选择零件，列出在零件坐标系中执行的步骤：`rotate`（轴、旋转支点、角度）、`translate`（轴、距离），或在世界空间中指定 `position` 和 `heading`，或 `pose`：由七个信号 `<prefix>/{x,y,z,qx,qy,qz,qw}` 给出的世界姿态，替换此前得到的变换（D35 用它移动自由刚体）。数值可为常数或 `offset + scale * source`，来源可以是信号（可平滑，速度可积分）、`rate` 或 `wave`。场景实例可能有父节点，零件姿态由父节点运动应用于其静止姿态，再执行自身步骤得到。

```mermaid
flowchart LR
  S["Store 中的信号"] --> M[Motions.evaluate]
  T["时钟"] --> M
  M --> P["运动零件及子节点的姿态"]
  P --> R[Renderer.set_instances]
  P --> C["包围球：标记、选中对象、面板锚点"]
```

`Twin::animate` 在每帧的 `update` 后运行一次。GPU 剔除读取变换，因此重新写入的实例与其阴影和拾取结果一同移动。

### 事件

UI 及场景交互（点击、悬停、选择、控件操作、相机运动、告警确认）进入事件总线。每个接收端具有一个有界队列，并按事件类型应用策略：悬停和相机事件保留最新一条，其他事件丢弃最旧一条并计数。接收端包括 WebSocket 订阅、webhook 以及 MQTT 发布。事件体使用 CloudEvents 1.0 属性名称。

查看器在事件发出前运行事件总线的钩子（D23），包括通过 `Bus::on` 注册的 Rust 钩子和文档的 `rules`，后者可打开或关闭面板，在查看器的信号存储中设置或切换值，移动相机（`view`）、打开另一个场景（`scene`）以及返回（`back`）。

```mermaid
flowchart LR
  IN["指针和按键"] --> PK["拾取或面板命中"]
  PK --> BUS["总线队列"]
  BUS --> HK["钩子：选择、规则、按钮、应用钩子"]
  HK -->|"emit"| BUS
  HK --> ST["信号存储"]
  HK --> OP["打开的面板"]
  ST --> BD["实例样式绑定"]
  ST --> PN["面板内容行"]
  OP --> PN
  BUS --> WS["运行时连接和接收端"]
```

| 事件 | 数据 |
| --- | --- |
| `dt.part.click` | `part_id`（空白区域为 null）、`instance`、`position`、`pixel` |
| `dt.scan.click` | `scan`、`source`、`point`（源文件中的索引）、`source_position`、`position`、`normal`，以及扫描包含时的 `rgb`、`intensity`、`class` |
| `dt.splat.click` | `splats`、`source`、`splat`（源文件中的索引）、`source_position`、`position`（其中心）、`hit`（点击位置）、`opacity`、`rgb` |
| `dt.layer.click` | `layer`、`shape`、`position`（D41） |
| `dt.map.click` | `panel`、`node`、`map`（文件）、`place` 和 `place_index`、`object`（被点击节点的名称）、`position`、`source_position`（文件中的位置）（D46） |
| `dt.part.hover` | `part_id`，悬停零件变化时发送 |
| `dt.camera.move` | `eye`、`target`，每秒最多 10 次 |
| `dt.scene.open` | `scene`、`from`、`back`；新场景出现时发送（D55） |
| `dt.stop.change` | `scene`、`stops`（`back` 可返回的位置数量）、`back`（最后一个位置所在的场景）（D55） |
| `dt.ui.button` | `panel`、`node`（面板主体中的索引路径）、`label`、`part_id`、`instance` |
| `dt.key.down` | `key`，Escape 关闭弹出的世界空间面板（没有 `at` 的面板） |
| `dt.contact.begin` | 来自运行时（D35）：`a`、`b`（零件 id、名称、族、`n`、类型，动态刚体另含质量）、`point`、`normal`（由 a 指向 b）、`depth`、`speed`、`force`（N）、`sim_time` |
| `dt.contact.end` | 来自运行时：`a`、`b`、`duration`、`sim_time` |
| `dt.force.over`、`dt.force.clear` | 来自运行时（D37）：`body`、以 N 为单位的 `force` 和 `limit`、`sim_time` |
| `dt.hold.begin`、`dt.hold.end` | 来自运行时（D47）：`by`、`body`、`limit`、`sim_time`；结束事件另含 `reason`（`release`、`over`、`reset`）和 `force` |
| `dt.flow.in`、`dt.flow.out` | 来自运行时（D40）：`at`（入口或出口）、`body`、`count`、`sim_time`；离开事件另含 `stay`（s） |
| `dt.station.down`、`dt.station.up` | 来自运行时（D48）：`station`、`failures`、`sim_time`；故障事件另含 `repair`（s） |
| `dt.shape.change` | 来自运行时（D39）：`body`、`stage`（0 为零件自身形状）、`mesh`、`force`、`reason`（`yield`、`reset`）、`sim_time` |
| `dt.agent.report` | 来自智能体（D44），来源为 `agent/<name>`：`agent`、`text` 以及唤醒原因 |

### API

控制面为使用 JSON 的 REST。下表中标记“已实现”的路由当前可用。完整场景控制 API 与 OpenAPI 文档尚在规划中，目前 API 及 JSON 文件共用同一绑定文档。

| 资源 | 用途 |
|---|---|
| `/v1/scene` | 读取或替换整个场景文档 |
| `/v1/assets/{id}` | 增加、替换或移除模型、点云、泼溅 |
| `/v1/nodes/{path}` | 变换、可见性、标签 |
| `/v1/signals` | 已实现：信号目录。`POST /v1/signals:write` 接收低频 JSON 采样 |
| `/v1/bindings/{id}`、`/v1/ui/{id}`、`/v1/sim/{id}` | 绑定、面板及控件、求解器实例 |
| `/v1/document` | 已实现：作为单个资源的完整文档（绑定、面板、规则），`PUT` 更新传递至所有查看器 |
| `/v1/model`、`/v1/model/nodes` | 已实现：零件模型摘要，整个孪生体或指定 `root` 和 `depth` 的子系统包含图分页遍历，可选实时字段（D33） |
| `/v1/model/meshes`、`/v1/model/meshes/{name}` | 已实现：带数量和包围盒的网格列表，以及二进制 glTF 格式的单个网格 |
| `/v1/model:find`、`/v1/model:read` | 已实现：按词语、信号值、告警和距离查找，并以 JSON 或简短文本描述节点、信号或整个孪生（D43） |
| `/mcp` | 已实现：MCP 服务端，提供工具 `twin_find`、`twin_read` 以及技能 `twin-use`（D43） |
| `/v1/snapshots` | 已实现：`POST` 渲染带实时状态的命名视角、自适应取景的子系统或指定相机的 PNG，`GET` 列出视角及渲染器状态（D34，运行时以 `--render` 启动） |
| `/v1/physics`、`/v1/physics/contacts` | 已实现：仿真状态和当前接触的对及其力；`POST /v1/physics:impulse` 和 `:reset` 作用于动态刚体（D35） |
| `/v1/layers`、`/v1/layers/{id}`、`/v1/layers:schema` | 已实现：由程序绘制到每个查看器的形状图层，可读取、替换、修改和移除，并提供形状的 JSON Schema（D41） |
| `/v1/sinks/{id}` | 事件接收端 |
| `/v1/commands` | 回写许可列表和请求 |
| `/v1/stream` | 已实现：为数据面升级为 WebSocket |

数据面使用每客户端一条 WebSocket 连接。

| 帧 | 编码 | 内容 |
|---|---|---|
| 控制 | 文本，JSON | 含角色、信号筛选器、事件模式、最大速率的 `hello`，以及 `write`、`layer`（一次修改）、`catalog`、`document`、`layers`（发给查看器的修改）、`error` |
| 信号批 | 二进制：1 字节操作码、u32 流 ID、Arrow IPC 消息 | `signal_id: u32`、`time_ns: i64`、`quality: u8` 以及 `value: f64` |
| 事件 | 文本，JSON | `id`、`source`、`type`、`time`、`data` |

目前信号通过 `POST /v1/signals:write`、按路径的 WebSocket JSON 写入和按目录 ID 的 WebSocket Arrow 批次进入运行时存储。发送端按请求速率合并采样。MQTT 数据通路尚在规划中。

外部目录系统通过分页遍历读取零件模型（D33）。每次遍历按同一拓扑顺序恰好列出每个节点一次，包含者在成员之前，游标固定遍历开始时的图代次。改变组的文档产生新代次并发送 `dt.model.changed`，在原代次保留期间，已经开始的遍历可在该代次完成。错误以 `{"error": {"code", "message"}}` 格式返回，附 4xx 状态码。

```mermaid
sequenceDiagram
  participant C as 目录客户端
  participant R as dt-runtime
  C->>R: GET /v1/model/nodes?limit=5000
  R-->>C: 节点 0 至 4999 与下一页游标（代次、偏移、限制、字段）
  Note over R: PUT /v1/document 增加组，产生新代次及 dt.model.changed
  C->>R: GET /v1/model/nodes?cursor=next
  R-->>C: 同一代次的节点 5000 至 9999
  C->>R: GET /v1/model/nodes?root=line/3&depth=2&fields=pose,signals
  R-->>C: line/3 及 2 条边以内的节点，含姿态与信号值
```

智能体通过提问而非分页获取信息（D43）。`Hub::find` 和 `Hub::read` 在模型锁内基于当前图和实时值执行，HTTP 路由、MCP 工具和进程内代码共用它们。信号写入时，Hub 同时记录其趋势。

### 智能体

孪生的智能体（`packages/agent`，D44）是在运行时旁运行的进程。它以监视者身份监听数据流，由普通代码检查唤醒条件，仅在条件满足时调用模型或函数。`find` 和 `read` 携带其范围，由运行时执行。

```mermaid
sequenceDiagram
  participant R as 运行时
  participant A as 智能体
  participant M as 模型或函数
  R->>A: 样本、事件和点击（/v1/stream）
  A->>A: 界限保持 30 s，汇集，预算
  A->>M: 唤醒原因，最近 5 份报告
  M->>A: twin_find、twin_read、twin_draw
  A->>R: 带范围的 model:find 和 model:read，自己的图层
  M-->>A: 报告
  A->>R: 事件 dt.agent.report
```

### 快照

外部程序通过 `POST /v1/snapshots` 获取图像（D34）。API 服务端按 D33 的遍历将主体解析为零件 ID 并加入截图队列。运行时渲染线程从 Hub 复制最新信号和文档，应用绑定与运动，为主体和其他零件设置样式，放置相机并执行离屏渲染。响应头提供相机参数、主体的像素矩形、代次及信号变更代次，以便调用方重复截图或比较两张图像。

```mermaid
sequenceDiagram
  participant C as 客户端
  participant S as API 服务端
  participant T as 渲染线程
  C->>S: POST /v1/snapshots {root: line/0/robot/0, others: hide, fit: {yaw: 150}}
  S->>S: 遍历根节点，取得零件 ID（代次）
  S->>T: 截图任务（最多 8 个等待，否则 503）
  T->>T: 复制信号，绑定与运动，样式，自适应取景，渲染，回读
  T-->>S: PNG、相机、主体矩形、变更代次
  S-->>C: image/png，附 x-dt-camera、x-dt-subject、x-dt-epoch
```

### 适配器和指令

适配器实现同一个 trait 并运行于原生运行时，包括带 JSON 及 Sparkplug B 载荷的 MQTT 5、采用监控项的 OPC UA 客户端、Modbus TCP 轮询。适配器也可作为独立进程运行，通过 API 推送数据。

适配器默认只读，只有在指令资源中列出可写信号及其最小值、最大值、步长和速率限制时才能回写。绑定禁止写入信号。

```mermaid
stateDiagram-v2
  [*] --> Requested
  Requested --> Rejected: 不在许可列表、超出范围或受到速率限制
  Requested --> Expired: 超时未确认
  Requested --> Confirmed: 用户在 UI 确认
  Confirmed --> Sent: 适配器写入
  Sent --> Verified: 读回订阅值
  Sent --> Failed: 写入报错或回读超时
  Verified --> [*]
  Rejected --> [*]
  Expired --> [*]
  Failed --> [*]
```

## 仿真

`dt-sim` 由一组场及固定频率推进求解器的调度器组成，面向指定的物理过程。

```mermaid
flowchart LR
  S["信号输入"] --> P["求解器参数"]
  G["场景几何"] --> B["烘焙障碍物体素和距离场"]
  P --> ST["求解器步进，固定 dt"]
  B --> ST
  X["导入或外部场"] --> F["场"]
  ST --> F
  F --> D["显示：色图、切片、粒子、表面、体积"]
  F --> PR["探针"]
  PR --> O["信号输出"]
```

- **场。** 元素类型（标量、vec2、vec3）、存储形式（二维网格、稠密三维网格、粒子、场景几何的逐顶点属性）、时间（静态、采样序列、实时）、来源（程序化、求解器、导入、外部模型）及单位。每个场的显示都注明其来源和单位。
- **求解器。** 任意矢量场中的粒子平流。风采用均匀流加旋度噪声，由障碍物距离场偏转，绑定信号变化时重求质量守恒投影。浅水使用虚拟管道法。在运行时中为文档 `physics` 条目选中的零件使用 rapier3d 实现刚体（见「刚体」）。信号驱动的机械装置为运动学刚体。
- **调度器。** 固定 dt 和累加器，限制子步数，逐求解器设置频率，支持暂停、单步及时间缩放。求解器共享每帧时间预算，超出时跳过部分步进。
- **耦合。** 每个步进前将绑定信号填入参数块。在 GPU 上对探针位置采样，异步回读并发布为带仿真时间戳的信号。

```rust
trait Solver {
    fn describe(&self) -> SolverDesc; // parameters, input fields, output fields, probes
    fn step(&mut self, ctx: &mut StepCtx, dt: f32);
    fn checkpoint(&self) -> Vec<u8>;
    fn restore(&mut self, bytes: &[u8]);
}
```

三种适配器实现该 trait：GPU（WGSL 计算通道）、CPU（用户编写的 Rust）及外部求解器（通过 API 读取参数、写入场数据块的进程）。

### 刚体

以 `--parts` 启动且文档含 `physics` 条目时，`dt-runtime` 运行物理线程（D35）。该线程把运动计算为运动学姿态，把 `forces` 计算为作用于动态刚体的力（D37），驱动传送带表面，夹紧或松开 `holds`（D47），驱动 `slides`（D39），让零件从 `sources` 进入、从 `exits` 离开（D40），读取 `sensors` 并运行 `stations`（D48），以固定频率步进 `dt_sim::rigid::RigidWorld`，并把开始或停止接触的对以及超过限值的力转换为事件、规则写入和信号。零件所受挤压力超过其 `yields` 条目的某一阶段时，在求解器和所有查看器中换用该阶段的网格。不需要 GPU；浏览器构建不链接 rapier。

```mermaid
flowchart LR
  SIG["Hub 信号"] --> W["RigidWorld.step"]
  CMD["冲量、重置"] --> W
  BTN["dt.ui.button"] -->|"力、传送带、夹持、滑轨、来源和工位的输入"| SIG
  W --> EV["dt.contact.*、dt.force.*、dt.hold.*、dt.shape.*、dt.flow.*、dt.station.*"]
  EV --> RU["规则"]
  W --> OUT["接触计数、力、姿态、形状"]
  RU --> SIG
  OUT --> SIG
```

| `physics` 字段 | 含义 |
|---|---|
| `rate_hz`、`gravity` | 默认 60 Hz（最多 1000）和 `[0, 0, -9.81]` m/s² |
| `bodies` | `id`、`select`（族、网格名通配、零件 id、组键通配 `group`）、`kind`（`auto`、`static`、`kinematic`、`dynamic`）、`density`、`friction`、`restitution`、`force_limit`（N）、`surface`（零件坐标系中的三个数值，m/s） |
| `forces` | `id`、`select`（动态刚体），以及以下之一：`push`（`force`、`frame`、`at`）、`spring`（`to` 为 `point` 或 `part`，以及 `at`、`length`、`stiffness`、`damping`）、`drag`（`flow`、`area`、`cd`、`density`） |
| `holds` | `id`、`by`（夹持者）、`take`（动态刚体）、`when`、`reach`（m，默认 0.02）、`limit`（N）、`load`（信号路径，默认 `physics/{part}/hold`） |
| `slides` | `id`、`select`（动态刚体）、`axis`、`range`（相对静止位置，m）、`to`（m）、`speed`（m/s）、`force`（N） |
| `yields` | `id`、`select`（动态刚体）、`axis`（默认 `z`）、`stages`：每项含 `over`（N，递增）和 `mesh`（名称） |
| `sources` | `id`、`take`（零件池，动态刚体）、`by`（入口）、`at`、`every`（s）、`gap`（m，默认 0.05）、`when` |
| `exits` | `id`、`by`、`zone`（零件坐标系中的 `min`、`max`，m）、`after`（在区域内停留的秒数，默认 0） |
| `sensors` | `id`、`by`、`take`（动态刚体）、`zone`、`signal`（计数的路径） |
| `stations` | `id`、`each`（`{name}` 的取值组）、`when`、`steps`、`fails`（`after` 为忙碌秒数，`for` 为修复秒数，`set` 为故障期间的信号值） |
| `steps` | 以下之一：`set`（信号）、`until`（`signal` 加 `at_least` 或 `below`，以及 `any`、`all`；`blocked_while`）、`move`（姿态）加 `over`（s）、`for`（s）；`as`：`waiting`、`busy`、`blocked` |
| `poses` | 按姿态名称给出的信号值 |
| `defaults`、`seed` | 尚无值时写入的信号；随机抽样的种子 |
| `ignore` | 最多 64 个互不接触的选择对 |
| `rules` | `on`、可选 `select`（主体一方）、`do` 中为 `set` 或 `toggle` |

信号：`physics/{part_id}/contacts`、`physics/{part_id}/force`（其接触法向力之和，N）、每个夹持的 `load`（N）、`physics/{part_id}/shape`（屈服零件的阶段）、`physics/{part_id}/count`（通过入口或出口的零件数）、`station/{id}/state`（0 等待、1 忙碌、2 阻塞、3 故障、4 关闭）、`station/{id}/cycles` 和 `station/{id}/failures`，以及动态刚体的 `physics/{part_id}/{x,y,z,qx,qy,qz,qw}`，`Document::all_motions` 将其转换为 `pose` 运动。

## Web 嵌入

Web 应用通过 `<digital-twin>` 元素（`packages/web`）或 `<DigitalTwin>` React 组件（`packages/react`）嵌入孪生体，见 D30。

| 部件 | 职责 |
|---|---|
| `dt_viewer::Stage` | 渲染器、面板、孪生体与相机，接收指针、滚轮及按键输入，将一帧渲染到纹理视图 |
| `dt_viewer::Show` | 当前场景的 `Stage`、到其他场景和视图的过渡，以及可返回的停留点（D55） |
| `dt-web` 的 `Viewer` | 在页面画布中绘图的 wasm-bindgen 类，包装 `Show`，以 JSON 传递数据 |
| `<digital-twin>` | 获取 wasm 模块及场景，调整画布尺寸，转发输入，运行帧循环，验证返回结果，分发事件 |

| 用途 | 元素 API |
|---|---|
| 场景及外观 | 属性 `scene`（场景文件 URL 或 `scenes` 中的名称；更换时以过渡打开新场景）、JS 属性 `scenes`（`{name: {scene, document?}}`）、`assets`（文档的扫描、泼溅和地图文件所在文件夹的 URL）、`view`、`hdr`、`exposure`、`wasm`（覆盖模块 URL）、`backend`（`auto`、`webgpu`、`webgl`）、`loader`（加载动画：`squircle`、`ring`、`dots`、`bars`、`grid`、`fold`、`line`、`sheen`、`none`；带有 `slot="loading"` 的子元素可取代它） |
| 应用数据输入 | `load(document)`、`write({path: value}, time?)` |
| 运行时数据输入 | 属性 `runtime`（流 URL），由运行时发送文档及信号 |
| 指令 | `select(partId)`、`focusPart(partId)`、`goTo(camera, transition?)`、`openScene(name, {view, transition, part}?)`、`back("stop" 或 "scene")`、`emit(type, data)` |
| 事件输出 | `twin-event` DOM 事件与 `on(pattern, handler)`（`*`、`dt.part.*` 或单个类型）：零件点击（含类别及 `n`）、悬停、面板按钮、按键、相机运动、应用事件 |
| 查询 | `panels()`、`partId(family, n)`、`parts()`、`camera()`、`views()`、`stops()`、`moving()`、`currentScene`、`connected()`、`activeBackend()` |

在查看器准备就绪前发出的调用会在其就绪后按顺序执行。连接运行时后，孪生体也将其事件发给运行时。仅当输入、数据、动画或待处理的拾取需要时，元素才渲染一帧。

文档可以指定相机的起始位置、命名其他位置，并设置场景切换的方式（D55）：

```json
{
  "camera": { "target": [72, 50, 0], "yaw": -130, "pitch": 36, "distance": 105 },
  "views": [{ "name": "press", "camera": { "part": { "family": "motor", "n": 3 }, "pitch": 25 } }],
  "transition": { "style": "dither", "seconds": 0.8, "cell": 6 },
  "rules": [{ "on": "dt.part.click", "select": { "family": "motor" }, "do": [{ "view": { "part": "{part}" } }] }]
}
```

## 平台差异

| | 原生 | 浏览器 |
|---|---|---|
| GPU API | 通过 wgpu 使用 Vulkan、Metal、DX12 | WebGPU，缺少时使用 WebGL2（D38） |
| 线程 | 窗口线程、异步 I/O 运行时、解码工作线程池 | 单个 wasm32 线程及用于解码的 Web Workers |
| 内存 | 主机 RAM | wasm32 限制为 4 GiB，各内存池大小不超过该限制 |
| 资产访问 | 文件及 HTTP | HTTP Range 请求 |
| CAD 来源 | 通过 `dt-convert` 转换并缓存 | 仅资产包及 glTF |
| 信号 | API 服务端、规划中的适配器 | 运行时的 WebSocket 客户端或宿主页面 |
| 场导入 | VTK、Zarr、OpenVDB、FMI 协同仿真 | VTK 与 Zarr，其他来源由运行时按数据块提供 |

## 扩展点

| Trait | 可新增 |
|---|---|
| `Adapter` | 信号来源或接收端协议 |
| `Mapping` | 绑定内核 |
| `Widget` | UI 节点类型 |
| `Solver` | 仿真求解器 |
| `AssetLoader` | 运行时资产格式 |
| `EventSink` | 事件目的地 |

## API 形式

以下两种形式构建同一场景文档，名称为示意。

```rust
let mut app = dt::App::new();

app.scene().add_asset("line", "assets/line1.step")?;
app.signals().add_source(Mqtt::new("mqtt://broker:1883").topics(["line1/#"]));

app.scene().bind(
    Binding::select(Selector::tag("motor"))
        .source("line1/{part.asset_id}/temp")
        .map(Mapping::thresholds([(60.0, GREEN), (80.0, AMBER)], RED))
        .target(Target::Color),
);

app.on::<PartClicked>(|event, ctx| ctx.events().emit(event));
app.run()
```

```json
{
  "assets": { "line": { "src": "assets/line1.step" } },
  "sources": [{ "kind": "mqtt", "url": "mqtt://broker:1883", "topics": ["line1/#"] }],
  "bindings": [{
    "select": { "tag": "motor" },
    "source": "line1/{part.asset_id}/temp",
    "map": { "thresholds": [[60, "#77AC30"], [80, "#EDB120"]], "else": "#A2142F" },
    "target": "color"
  }],
  "ui": [{ "panel": "motor-temps", "anchor": "top-right", "children": [
    { "chart": { "series": "line1/*/temp", "window_s": 300 } }
  ]}],
  "sim": [{ "solver": "wind", "domain": "hall-a", "params": { "speed": { "signal": "weather/wind_speed" } } }],
  "sinks": [{ "kind": "webhook", "url": "https://example.invalid/events", "types": ["dt.part.click"] }]
}
```

## 性能

### 帧预算

4K 分辨率下 16.6 ms 的初步分配。下表是用于测试的目标值，实测数据另行记录。

| 阶段 | ms |
|---|---|
| 信号、绑定、UI 布局 | 1.5 |
| 仿真 | 2.0 |
| 剔除和可见性 | 3.5 |
| 着色和后处理 | 3.0 |
| 点 | 2.0 |
| 泼溅 | 2.5 |
| 标签和 UI 绘制 | 1.5 |
| 余量 | 0.6 |

级联阴影（D20）尚无独立预算行。开启阴影的 G1 复测将决定如何为其分配用时。

参考显卡的 GPU 内存为 6 GB。网格、点、泼溅、场及 UI 纹理内存池共用约 4 GB，其余供 4K 渲染目标（约 0.5 GB）及桌面使用。这一划分也是计划分配值。

## 风险

1. **规模。** 渲染器、UI 层、数据层及仿真模块各自都是一个项目，且团队人数未定。`plan.md` 中的构建顺序限定每个可运行阶段的前置工作，其并行工作规则允许更多参与者缩短工期。
2. **参考硬件。** G1 测量及开发检查脚本覆盖特定开发机器。拟定的参考 GPU 与 4K 目标仍需另行测量。
3. **待验证的绘制方案。** D3 在 wgpu 中尚无已发布的先例。
4. **STEP 标识。** STEP 模型上的绑定依赖合成 ID。
5. **较新的依赖。** vello_gpu 0.5（实验性字形缓存）、async-opcua 0.19（无 PubSub，依赖 OpenSSL）、srad 0.7、rumqttc（最近一次发布 2025-11-21）。
6. **wgpu 更新频繁。** 每 3 至 5 个月一次破坏性更新，UI crate 跟进滞后。
7. **仿真被误认为 CFD。** 见 D17。

## 待解决问题

一旦某项问题由决策记录回答，就移除该项。

1. 是以 RTX 3060 Laptop 作为参考 GPU，还是让性能门槛使用更快的显卡？
2. 首版需要向 PLC 回写，还是只需输出 UI 事件？
3. 屏幕上是否需要 1 kHz，或者只有录像记录需要？
4. 首个工厂场景使用哪些 PLC 系列和协议？
5. 导入的仿真结果由哪些工具产生（Fluent、OpenFOAM、STAR-CCM+）？
6. 是否需要支持从右到左或双向文本？
7. 哪些 CAD 系统导出 STEP 文件，是否写入 AP242 第 4 版 UUID？
