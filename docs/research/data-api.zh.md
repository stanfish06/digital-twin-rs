# 数据与信号 API：调研结果

[English](data-api.md) | 简体中文

标记：[Vn] 表示已阅读[来源](#来源)中的第 n 项一手资料并核实；[U] 表示未经核实，出处在文中注明；[M] 表示未经核实的记忆；[D] 表示自行推导；[B] 表示本地实测（第 5 节）。版本号附发行日期。

## 结论

将 API 分为控制平面和数据平面，协议适配器独立于渲染器。控制平面采用 HTTP/JSON 资源（节点、资产、信号目录、绑定、订阅、命令），用 OpenAPI 3.2 描述；场景文件是同一模型的序列化形式。数据平面采用通过 WebSocket 二进制帧传输的 protobuf 封装 Arrow IPC 记录批次，适用于原生和浏览器；gRPC 和进程内 Rust trait 仅用于原生。OPC UA、MQTT 5/Sparkplug B 和 Modbus 适配器仅在原生运行时运行，浏览器构建作为其客户端，因为这些协议需要原始 TCP，而 gRPC-Web 不支持客户端流式传输。进程内使用稠密 ID 的 SoA 最新值表、逐帧脏列表、按需历史记录，以及将声明式映射编译成列式内核的绑定，复杂表达式由 CEL 处理。本地实测内核每个元素花费 0.6 ns，CEL 和 Rhai 每次求值分别为 333 ns 和 434 ns。

## 1. 现有产品如何建立绑定模型

| 产品 | 数据标识 | 绑定结构 → 目标 | 刷新；输出 |
|---|---|---|---|
| AWS IoT TwinMaker | 实体 → 组件 → 属性；Lambda 连接器 [V1] | 标签或模型着色器 = (entityId, componentName, propertyName) + 规则组；规则 = 比较（JEXL 语法）→ 图标或十六进制颜色 [V2][V3] | 只读查看器每 30 s 获取场景修改 [V4]；未找到数据刷新率 |
| Azure Digital Twins 3D Scenes Studio（预览） | 孪生 `$dtId` + 属性 | 元素 = `primaryTwinID` + 网格 `objectIDs`；行为视觉元素 = JavaScript 表达式 + 区间（含下限、不含上限）→ 颜色、图标、标签；控件为仪表、链接、数值、历史数据 [V5][V6] | 轮询间隔 = max(10 s, 0.5 s × 孪生数量) [V7] |
| NVIDIA Omniverse | 连接器写入 `.live` 层的 USD 属性 [V8] | 事件节点（On Tick、On Object Change）启动 OmniGraph Action Graph，或者连续求值的 push graph [V9][V10] | 实时会话同步 [V8] |
| Bentley iTwin.js 5.16.0 | Sensor Data REST：连接 → 设备 → 传感器 [V11] | `FeatureOverrideProvider` 回调按模型 > 元素 > 子类别设置外观；decorator 绘制叠加层 [V12][V13] | 应用代码 |
| Grafana 13.3.2 | 数据帧：等长的带类型字段 + 标签 [V14] | 按匹配器（名称、正则、类型）覆盖字段；阈值；值映射（值、范围、正则 → 文本 + 颜色）[V15][V16][V17] | Live：单个 WebSocket 上的多个通道，JSON [V19]；画布按钮 → HTTP 调用 [V18] |
| Rerun 0.45.0 | 实体路径 + 组件；每行多个时间轴 [V20][V21] | blueprint 组件映射：可视化器输入读取任意类型兼容的组件；指定时刻最新值及范围查询 [V22][V23] | 流；`selection_change` 回调 [V24] |
| Foxglove SDK 0.32.1 | 主题 + schema（Protobuf、JSON、FlatBuffers、ROS）[V25][V26] | 面板设置使用消息路径和布局变量 [V27] | 流；由服务端能力启用的发布及服务调用 [V28][V29] |
| ThingsBoard 4.4.1 | 带属性、时间序列、告警的实体 [V30][V31] | SCADA 符号行为：Value（读取属性、时间序列、告警状态），Action（执行 RPC、设置属性）[V32] | 订阅 [V32] |

产品版本来自 GitHub releases [V41] 和 crates.io [V43]。

Schema 语言方面，DTDL Interface 包含 Telemetry、Property、Command、Relationship、Component；v3 面向 Azure Digital Twins，v4 面向 Azure IoT Operations [V33][V34]。3D Tiles 1.1（OGC 22-025r4，2022-12-17 批准）将要素属性存放在列式表中，要素 ID 可作为关联键 [V35][V36][V37][D]。glTF 将 `KHR_interactivity` 列为已正式批准的扩展 [V38]；其定义行为图 [M]，未进行评估。

运行时场景编辑方面，Rerun 在实体路径记录 `Clear`，仅影响指定时刻最新值查询 [V39]；Foxglove 的 `SceneUpdate` 携带删除项和实体，ID 已存在时整体替换实体 [V40]。

产品维护方面，Omniverse 的 IoT 示例仓库已归档（最后推送 2024-09-05）[V41]。3D Scenes Studio 仍为预览版（页面于 2025-08-27 更新）[V7]。TwinMaker 未出现在 AWS 维护模式服务清单中 [V42]；经销商页面（innfactory.de）称其已停止接受新客户 [U]。未发现 Unity 或 Unreal 官方的绑定 schema。

反复出现的概念 [D]：

1. 数据标识与场景独立，例如（实体、组件、属性）、实体路径、主题。
2. 场景侧选择器指定变化对象，例如网格 ID、要素 ID、锚点、SVG 标签。
3. 绑定 = 源引用 + 可选表达式 + 映射表（区间、阈值、值映射 → 颜色、图标、文本）+ 目标属性。
4. 规则以组为单位在多个元素之间复用，避免每对象独立脚本。
5. 云端孪生产品的刷新量级为秒（ADT 轮询间隔 10 s 或更长）；仅 Rerun、Foxglove 和 Grafana Live 采用流式传输。
6. 向外部系统输出数据是服务端显式启用的独立路径。

## 2. 协议与 Rust crate

版本、日期、许可证和下载量来自 crates.io [V43]；仓库活动来自 GitHub [V41]。

| 协议、角色 | Crate | 备注 |
|---|---|---|
| OPC UA 客户端/服务器：浏览、监控项、写入、方法 | async-opcua 0.19.0 (2026-07-18)，MPL-2.0，最后推送 2026-12-06 | 仅 `opc.tcp`；OpenSSL；未实现 PubSub [V44]。`opcua` 0.12.0 (2024-01-01) 已长期未更新。`open62541` 0.12.1 (2026-10-22) 绑定 C 库，未发现 PubSub 项 [V45] |
| OPC UA PubSub：UDP 上的 UADP，或 MQTT 上的 JSON [V46] | 暂无成熟方案（zerodds-opcua-pubsub 1.0.0-rc.7，近期下载 121 次） | 通过 MQTT 读取 JSON 映射 [D] |
| MQTT 5：Receive Maximum 流控、共享订阅 [V47] | rumqttc 0.25.1 (2025-11-21)，Apache-2.0，`v5` 模块 [V48] | 仓库最后推送 2026-05-01；替代方案 paho-mqtt 0.14.0 (EPL-2.0，C 封装) |
| Sparkplug B 3.0 (2022-10-21)：主题 `spBv1.0/group/type/node/[device]`，birth/death 状态，带别名、时间戳、`is_null` 的 protobuf 指标；NCMD/DCMD 命令 [V49][V50] | srad 0.7.0 (2026-11-13)，MIT OR Apache-2.0 | 10 stars；TCK 报告显示 host profile 通过，edge 测试中有一个超时 [V51] |
| Modbus | tokio-modbus 0.17.0 (2025-10-22)，MIT OR Apache-2.0 | |
| Kafka | rdkafka 0.40.0 (2026-11-21)，MIT | 封装 librdkafka |
| Zenoh；ROS 2 | zenoh 1.10.2 (2026-10-28)，EPL-2.0 OR Apache-2.0；rclrs 0.8.0 (2026-09-23)，Apache-2.0 | 浏览器通过路由器 WebSocket 插件访问 Zenoh [V52]；rmw_zenoh 发布 Tier-1 二进制 [V53] |
| AAS、WoT TD、NGSI-LD：资产和接口描述 | basyx-rs 0.2.1 (2023-06-05，近期 7 次下载)；wot-td 0.6.2 (2024-11-22)；ngsi-ld 2.1.0 (2026-11-12) | AAS API 采用 OpenAPI V3.2 [V54][V55]；TD 1.1 是 Recommendation，TD 2.0 是首份草案 [V56][V57]；NGSI-LD 为 ETSI GS CIM 009 v1.9.1 [V58]。适合作为目录导入器 [D] |
| HTTP、WebSocket、gRPC | axum 0.8.9 (2026-04-14)，tokio-tungstenite 0.30.0 (2026-07-11)，tonic 0.14.9 (2026-10-29)，均为 MIT | tonic 已迁移到 grpc/grpc-rust，master 正在准备破坏性变更 [V59]；connectrpc 0.9.1（尚未到 1.0）也支持 gRPC-Web [V60] |
| Arrow；MCAP | arrow-ipc、arrow-flight 60.2.0 (2026-11-21)，Apache-2.0；mcap 0.26.0 (2026-10-19)，MIT | |

## 3. 传输格式和 schema

- Rerun：gRPC。`WriteMessages` 是客户端流，`ReadMessages` 是服务端流；每条消息为携带 Arrow IPC schema + chunk 的 protobuf `ArrowMsg` [V61][V62]。代理缓冲区达到内存上限时丢弃最旧数据 [V61]。浏览器查看器通过 gRPC-Web 读取 [V63][V64]；采用 32 位单线程 Wasm，内存上限 4 GiB [V65]。未找到选择 gRPC 的官方理由。
- Foxglove：WebSocket。控制使用 JSON 文本帧，数据使用带 1 字节操作码的二进制帧；每个通道公布编码和 schema [V28]。录制使用 MCAP；通道 ID 为 uint16，不能将 1M 信号各分配一个通道 [V67][D]。
- 浏览器限制：gRPC-Web 仅支持一元调用和服务端流 [V68]，因此不支持 Arrow Flight `DoPut` [V69][D]。WebTransport：Chrome 97、Firefox 114、Safari 26.4 [V70]。`WebSocketStream`（背压）仅 Chrome 支持 [V71]。SSE 仅文本，无 HTTP/2 时每域名 6 个连接 [V72]。Linux 上的 Firefox 不支持 WebGPU，Linux Chrome 的 GPU 支持限于 Intel Gen12+ [V73]。
- 契约：OpenAPI 3.2.1 (2026-09-10) [V74]；AsyncAPI 3.1.0 [V75]；CloudEvents 1.0.2 支持 HTTP、MQTT、Kafka、webhook 绑定 [V76]。

速率计算 [D]，每个采样 = (u32 ID, i64 时间, f64 值) = 20 字节：1M 信号 × 1 Hz = 20 MB/s；10k × 1 kHz = 200 MB/s，仅适合局域网；1M × 1 kHz = 20 GB/s，超出任何单查看器设计范围。因此订阅需要信号过滤器和最大速率，由发送端合并更新。

## 4. 进程内数据模型

- Rerun chunk：带 row-id 列、每个时间轴及每个组件各自独立列的 Arrow 表，按实体进行微批处理 [V77]。文档指出，一个包含 10,000 个点的 Points3D 比 10,000 个单点实体成本低得多 [V66]，因此不应把 1M 个信号建模成 1M 个实体 [D]。
- Bevy ECS 0.20.1：组件存储新增及变更的 tick，与读取者上次运行的 tick 比较 [V78]；无脏列表时查找变更仍须扫描所有组件 [D]。
- reactive_graph 0.2.16：带运行时依赖跟踪的 signals、memos、effects；文档称用原始更新速度换取更少的 effect 执行次数 [V79]。适合 UI 状态，1M 数值单元则不适合 [D]。
- salsa 0.28.7：每输入记录变更版本；重新计算值相等时回溯版本（backdating）[V80]；适用于派生信号 [D]。
- OPC UA DataValue = 值 + StatusCode + 源端及服务端时间戳 [V81]，即信号存储需要表达的质量和时间模型。

容量估算 [D]：最新值表每行（8 字节值、8 字节时间、1 字节质量、4 字节变更 epoch）共 21 字节，1M 信号需要 21 MB。历史记录不同：10k 信号以 1 kHz 记录 60 s，或 1M 信号各记录 600 条采样，以每采样 12 字节计算均为 7.2 GB，超过 wasm32 的 4 GiB 上限 [V65]。历史记录须按信号显式启用，并按显示分辨率保存（每像素列的最小值、最大值）。60 fps 时，1M × 1 Hz 对应每帧 16.7k 个变更信号；10k × 1 kHz 合并后每帧 10k 次绑定求值。

## 5. 绑定表达式

本地实测 [B]：AMD Ryzen 7 255，单线程，rustc 1.95 release 构建，2M 次求值，5 次运行的最小值，程序仅编译一次，表达式为单位转换加两个阈值（`v*1.8+32 > 176 ? 2 : (… > 140 ? 1 : 0)`）。仅测试一台机器上的一个表达式，结果用于量级判断。

| 方案 | 版本、许可证 [V43] | 沙箱 | 成本 [B] | 1 ms 内求值次数 |
|---|---|---|---|---|
| 声明式映射编译成列式内核（按阈值将 f32 映射到 RGBA） | 自有代码 | 无用户代码 | 0.6 ns | 1.6M |
| fasteval | 0.2.4 (2020-01-25)，MIT；仓库最后推送 2023-11-10 [V41] | 仅数值 | 27 ns | 37k |
| cel | 0.16.1 (2026-11-24)，MIT | 非图灵完备；协作式中断及迭代预算 [V82] | 333 ns | 3k |
| Rhai | 1.27.0 (2026-10-21)，MIT OR Apache-2.0 | 操作次数、调用深度、数据大小限制；AST 遍历器，“比 Python 3 慢 2-3 倍” [V83][V84] | 434 ns | 2.3k |

排除项：evalexpr 14.0.0 (2026-11-21) 的许可证仅为 AGPL-3.0 [V85]；jsonata-rs 0.3.9 自称未完成且为 alpha [V86]。WASM 插件（wasmtime 51.0.1、extism 1.41.0）隔离内存并通过 fuel 或 epoch 限制运行时间 [V87][V88]，尚无实测。Wasmtime 无法在浏览器标签页内部运行 [M]。`cel-interpreter`（同一仓库，最后发布 2025-07-23）已由 `cel` 替代 [V43][D]。

## 6. 事件导出与回写

- 交付 [D]：订阅流最多一次交付，并合并高频事件（悬停、相机移动）；webhook 和 MQTT QoS 1 为至少一次交付，需要事件 ID 去重。每个订阅者拥有有界队列及按事件类型区分的策略（保留最新，或丢弃最旧并计数），UI 线程因此不阻塞。接收端必须支持重连：Rerun SDK 在已建立连接断开后不重连，后续数据丢失 [V89]。
- 回写事实：OPC UA Write 为每节点返回一个状态，可能报告设备未验证的成功，且“回滚由客户端负责” [V90]；AccessLevel 的 `CurrentWrite` 位表示可写性 [V91]。Sparkplug host 可向任意 edge node 或设备指标下发命令 [V49]；每指标授权由 broker ACL 控制 [M]。
- 回写规则 [D]：适配器默认只读；命令资源列出可写信号及其最小值、最大值、步长和限速；每命令包含调用者角色、nonce 和过期时间；UI 确认后发送；仅在订阅值读回后报告成功；记录每条命令。绑定不执行回写。
- 身份验证与授权：OPC UA 会话接受用户名、X.509 或签发令牌身份 [V44]。用户和浏览器使用 OIDC 登录和 JWT bearer（openidconnect 4.1.0、jsonwebtoken 12.0.0）[V43]，如 Rerun 查看器 [V24]，另在升级时校验 Origin，如 Grafana Live [V19]。服务使用 mTLS（rustls 0.23.48）[V43]。浏览器 JavaScript 无法设置 WebSocket 握手头 [M]，故令牌通过首帧传输。

## 建议方案

```mermaid
flowchart LR
  PLC["PLC / broker"] --> AD
  subgraph RT["原生运行时"]
    AD["适配器"] --> ST["信号存储"]
    CP["控制平面"] --> SC["场景与绑定"]
    ST --> BK["绑定内核"]
    SC --> BK
    BK --> RN["渲染器与 UI"]
    RN --> EB["事件总线"]
  end
  EXT["外部系统"] -- "信号批次" --> ST
  EXT -- REST --> CP
  EB -- "WebSocket / webhook / MQTT" --> EXT
  ST -- WebSocket --> BR["浏览器构建"]
  BR -- "事件、命令" --> EB
```

1. API 形态。控制平面：axum 上的 REST、OpenAPI 3.2，资源包括 `nodes`、`assets`、`signals`、`bindings`、`subscriptions`、`commands`；通过 ID 增加、替换、删除模型、点云和 splat。数据平面：WebSocket 二进制帧，以 protobuf（subscribe、credit、batch、event、command）封装 Arrow IPC 载荷（`signal_id: u32`、`time: i64 ns`、每类型一个值列、`quality: u8`），使用 AsyncAPI 3.1 描述；原生端可通过 tonic 或 Rust trait 携带同一消息。事件采用 CloudEvents 1.0.2 属性名。
2. 信号存储。目录分配稠密 `u32` ID 并保存路径、类型、单位、来源、预期周期。最新值表：SoA 值列加时间、质量（good、uncertain、bad、stale）和变更 epoch。适配器写入单生产者队列，每帧开始时排入表及脏列表。只有图表或记录器订阅的信号保存环形缓冲历史。派生信号构成 DAG，以 backdating 方式求值。每预期周期的计时器将沉默信号标为 stale。
3. 绑定模型。绑定 = 选择器（节点 ID、标签、部件元数据查询）+ 源路径模板（`line1/{part.asset_id}/temp`）+ 映射（阈值、值映射、颜色刻度、线性、格式化）+ 目标（颜色、可见性、变换、文本、序列、仪表值、告警状态）。按（映射种类、目标种类）将绑定分组；内核处理脏子集并写入逐实例 GPU 属性范围。CEL 表达式编译为派生信号，每源变更求值一次。
4. 适配器依次实现 push API 本身、支持 JSON 和 Sparkplug B 解码的 MQTT 5、带监控项的 OPC UA 客户端、Modbus TCP 轮询。后续加入 Kafka、Zenoh/ROS 2。AAS、WoT TD 和 DTDL 作为目录导入器。

主要风险是工业适配器依赖尚不成熟的 crate（async-opcua 0.19 使用 OpenSSL，缺 PubSub；srad 0.7 有 10 stars，TCK 一项超时；rumqtt 最后推送 2026-05-01）。在同一 trait 后实现适配器，并允许其通过 push API 在进程外运行，以便替换适配器而无需修改存储。第二个风险是自定义数据平面协议需要为每种客户端语言提供 SDK；替代方案为 Foxglove WebSocket 协议和 Rerun gRPC 服务。

## 待解决问题

- 1 kHz 是屏幕显示需求还是仅录制需求？决定历史大小和合并策略。
- 首次发布需要回写，还是只读？
- 首个工厂场景使用哪些 PLC 系列？未调研 Siemens S7 和 EtherNet/IP。
- 浏览器构建是否须脱离原生运行时工作（宿主页面通过 JS API 推送信号）？
- 绑定是否应该导入或导出 `KHR_interactivity` 行为图？
- 未核实：cel 和 Arrow IPC 的 wasm 包体积；实际 PLC 上的 OPC UA 采样率。

## 来源

1. https://docs.aws.amazon.com/iot-twinmaker/latest/guide/what-is-twinmaker.html
2. https://docs.aws.amazon.com/iot-twinmaker/latest/guide/scenes-editing-add-tags.html
3. https://docs.aws.amazon.com/iot-twinmaker/latest/guide/scenes-editing-add-color-widget.html
4. https://docs.aws.amazon.com/iot-twinmaker/latest/guide/dynamic-scenes.html
5. https://learn.microsoft.com/en-us/azure/digital-twins/how-to-use-3d-scenes-studio
6. https://github.com/microsoft/iot-cardboard-js/blob/main/schemas/3DScenesConfiguration/v1.0.0/3DScenesConfiguration.schema.json
7. https://learn.microsoft.com/en-us/azure/digital-twins/concepts-3d-scenes-studio
8. https://github.com/NVIDIA-Omniverse/iot-samples
9. https://docs.omniverse.nvidia.com/kit/docs/omni.graph.docs/latest/concepts/ActionGraph.html
10. https://docs.omniverse.nvidia.com/extensions/latest/ext_omnigraph.html
11. https://developer.bentley.com/apis/sensor-data/overview/
12. https://www.itwinjs.org/reference/core-common/rendering/featureoverrides/ and https://www.itwinjs.org/reference/core-frontend/views/featureoverrideprovider/
13. https://www.itwinjs.org/learning/frontend/viewdecorations/
14. https://grafana.com/developers/plugin-tools/key-concepts/data-frames
15. https://grafana.com/docs/grafana/latest/visualizations/panels-visualizations/configure-overrides/
16. https://grafana.com/docs/grafana/latest/visualizations/panels-visualizations/configure-thresholds/
17. https://grafana.com/docs/grafana/latest/visualizations/panels-visualizations/configure-value-mappings/
18. https://grafana.com/docs/grafana/latest/visualizations/panels-visualizations/visualizations/canvas/
19. https://grafana.com/docs/grafana/latest/setup-grafana/set-up-grafana-live/
20. https://rerun.com/docs/data-model/entity-component
21. https://rerun.com/docs/data-model/timelines
22. https://rerun.com/docs/data-model/latest-at
23. https://rerun.com/docs/visualize/component-mappings
24. https://rerun.com/docs/integrations/embed-web
25. https://github.com/foxglove/foxglove-sdk
26. https://docs.foxglove.dev/docs/getting-started/custom
27. https://docs.foxglove.dev/docs/visualization/variables
28. https://github.com/foxglove/ws-protocol/blob/main/docs/spec.md
29. https://docs.foxglove.dev/docs/sdk/websocket-server and https://docs.foxglove.dev/docs/visualization/panels/publish
30. https://thingsboard.io/docs/user-guide/digital-twins/entities/
31. https://thingsboard.io/docs/user-guide/digital-twins/time-series-data/
32. https://thingsboard.io/docs/user-guide/scada-symbol-dev/
33. https://github.com/Azure/opendigitaltwins-dtdl/blob/master/DTDL/v4/DTDL.v4.md
34. https://github.com/Azure/opendigitaltwins-dtdl
35. https://docs.ogc.org/cs/22-025r4/22-025r4.html
36. https://github.com/CesiumGS/3d-tiles/blob/main/specification/Metadata/README.adoc
37. https://github.com/CesiumGS/glTF/blob/3d-tiles-next/extensions/2.0/Vendor/EXT_structural_metadata/README.md
38. https://github.com/KhronosGroup/glTF/blob/main/extensions/README.md
39. https://rerun.com/docs/reference/types/archetypes/clear
40. https://docs.foxglove.dev/docs/sdk/schemas/scene-update
41. GitHub REST API， `https://api.github.com/repos/<owner>/<repo>` 及 `/releases/latest`：正文所述仓库和产品的归档标志、最后推送日期、stars 和 release 标签
42. https://docs.aws.amazon.com/general/latest/gr/maintenance_services.html
43. crates.io API， `https://crates.io/api/v1/crates/<name>`: 正文所述各 crate 的版本、发行日期、许可证和近期下载量
44. https://github.com/FreeOpcUa/async-opcua/blob/master/docs/compatibility.md 及 0.19.0 源码树
45. https://docs.rs/open62541/latest/open62541/all.html
46. https://reference.opcfoundation.org/specs/OPC-10000-14/4
47. https://docs.oasis-open.org/mqtt/mqtt/v5.0/os/mqtt-v5.0-os.html
48. https://docs.rs/rumqttc/latest/rumqttc/v5/index.html
49. https://github.com/eclipse-sparkplug/sparkplug/blob/master/specification/src/main/asciidoc/chapters/Sparkplug_4_Topics.adoc
50. https://github.com/eclipse-sparkplug/sparkplug/blob/master/specification/src/main/asciidoc/chapters/Sparkplug_6_Payloads.adoc and https://sparkplug.eclipse.org/specification/
51. https://github.com/dpazj/srad and https://github.com/dpazj/srad/blob/master/tck/CONFORMANCE.md （报告自称由 AI 生成）
52. https://github.com/eclipse-zenoh/zenoh
53. https://github.com/ros2/rmw_zenoh
54. https://industrialdigitaltwin.org/en/content-hub/aasspecifications
55. https://github.com/admin-shell-io/aas-specs-api
56. https://www.w3.org/TR/wot-thing-description11/
57. https://www.w3.org/TR/wot-thing-description-2.0/
58. https://www.etsi.org/deliver/etsi_gs/CIM/001_099/009/
59. https://github.com/grpc/grpc-rust
60. https://github.com/connectrpc/connect-rust
61. https://github.com/rerun-io/rerun/blob/main/crates/store/re_protos/proto/rerun/v1alpha1/sdk_comms.proto
62. https://github.com/rerun-io/rerun/blob/main/crates/store/re_protos/proto/rerun/v1alpha1/log_msg.proto
63. https://rerun.com/docs/reference/grpc
64. https://github.com/rerun-io/rerun/blob/main/Cargo.toml
65. https://rerun.com/docs/getting-started/how-does-rerun-work
66. https://rerun.com/docs/visualize/performance
67. https://mcap.dev/spec
68. https://github.com/grpc/grpc-web
69. https://arrow.apache.org/docs/format/Flight.html
70. https://github.com/mdn/browser-compat-data/blob/main/api/WebTransport.json
71. https://github.com/mdn/browser-compat-data/blob/main/api/WebSocketStream.json
72. https://developer.mozilla.org/en-US/docs/Web/API/Server-sent_events/Using_server-sent_events
73. https://github.com/mdn/browser-compat-data/blob/main/api/GPU.json
74. https://spec.openapis.org/oas/latest.html
75. https://www.asyncapi.com/docs/reference/specification/v3.1.0
76. https://github.com/cloudevents/spec
77. https://rerun.com/docs/data-model/chunks
78. https://docs.rs/bevy_ecs/latest/bevy_ecs/change_detection/index.html
79. https://docs.rs/reactive_graph/latest/reactive_graph/
80. https://salsa-rs.github.io/salsa/reference/algorithm.html
81. https://reference.opcfoundation.org/specs/OPC-10000-4/7.11
82. https://github.com/cel-rust/cel-rust
83. https://rhai.rs/book/safety/index.html
84. https://rhai.rs/book/about/benchmarks.html
85. https://github.com/ISibboI/evalexpr
86. https://github.com/Stedi/jsonata-rs
87. https://docs.wasmtime.dev/examples-interrupting-wasm.html
88. https://github.com/extism/extism
89. https://rerun.com/docs/log/sinks-and-modes
90. https://reference.opcfoundation.org/specs/OPC-10000-4/5.11.4
91. https://reference.opcfoundation.org/specs/OPC-10000-3/8.57
