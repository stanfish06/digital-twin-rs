# 测试规范

[English](testing.md) | 简体中文

所有模块都遵循本测试规范。命令均为从仓库根目录执行的 `Makefile` 目标；在 flake 开发 shell 外执行时，自动通过 `nix develop` 运行。手动配置工具链的宿主机可向 Make 传入空的 `RUN=` 参数，参见[不使用 Nix](development.zh.md#不使用-nix)。

## 工作流

```mermaid
flowchart LR
    change["修改"] --> check["make check：格式检查、clippy、单元测试"]
    check --> render{"涉及渲染或基准测试？"}
    render -->|"是"| bench["原生及 Chromium 查看器截图与基准测试"]
    render -->|"否"| commit["git commit"]
    bench --> commit
    commit -->|"lefthook 提交前检查 .rs 文件"| hook["cargo fmt --check、clippy"]
```

## 测试层次

| 层次 | 工具 | 覆盖内容 | 命令 |
| --- | --- | --- | --- |
| 格式与 lint | rustfmt、启用 `-D warnings` 的 clippy | 所有 crate | `make lint` |
| 单元测试 | `cargo test` | 网格顶点绕序和体积、部件数量和确定性、实例边界（`dt-scenegen`）；cluster 对 LOD 三角形的覆盖（`bench-cluster`）；视图调度和百分位数（`g1-common`）；通过 naga 验证各 WGSL 着色器模块、法线打包、顶点焊接、场景文件往返、级联覆盖、RGBE 解析、辐照度、太阳提取（`dt-renderer`） | `make test` |
| 集成测试 | 通过真实套接字执行 `cargo test` | 生产者写入，查看器接收文档、目录及数据批次并发送点击事件，监视器接收事件（`dt-api` 的 `tests/stream.rs`）；绑定解析、阈值、存储、事件接收器、总线钩子顺序和分发上限、规则匹配、具名状态面板解析、计数和按钮写入信号（`dt-data`）；世界空间面板位置、边缘翻转和距离缩放（`dt-ui`）；两个能力级别上透过半透视墙体的画面和点击，需要 GPU（`dt-viewer` 的 `tests/see_through.rs`） | `make test` |
| 视觉检查 | `dt-viewer` | 每个命名视角在原生和 Chromium 环境离屏渲染为 PNG | `make viewer-shots`、`make viewer-web-shots` |
| 基准测试 | `bench-cluster`、`bench-bevy`、`g1-serve` | 各视图的 GPU 时间、帧时间和截图，覆盖原生与 Chromium | `make g1-cluster`、`make g1-looped`、`make g1-bevy`、`make g1-web-cluster`、`make g1-web-bevy`、`make g1-summary` |
| 文档 | agentdoc | 链接、章节及决策引用、语言镜像、声明、源码指针、模块阅读路径 | `make docs` |

## 视觉检查

`dt-viewer` 使用 `dt-renderer` 渲染生成的工厂场景，通过查看截图判断材质和光照质量。

| 执行命令 | 通过条件 |
| --- | --- |
| `make viewer-shots` | 每个命名视角在 `shots/native` 中生成一个 PNG |
| `make viewer-web-shots` | 每个命名视角在 `shots/web` 中生成一个 PNG，页面无 GPU 验证错误 |
| `make webgl-check` | 在原生和 Chromium 中，每个命名视角的 WebGL2 图像与 WebGPU 图像相差超过 8/255 的像素不超过 0.05%；图像位于 `shots/webgl` |

通过 `ARGS` 传入查看器参数。原生示例为 `ARGS="--hdr assets/env/empty_warehouse_01.hdr"`，浏览器示例为 `ARGS="--hdr empty_warehouse_01.hdr"`。`--debug N` 可查看反照率、法线、粗糙度、AO 和阴影视图。`make env-assets` 下载测试 HDRI。`make viewer` 与 `make viewer-web` 打开交互式查看器。

`make test` 使用的 naga 接受某些 Chromium 编译器拒绝的 WGSL，因此着色器修改还需使用 `make viewer-web-shots` 验证。修改 WebGL2 同样运行的着色器或通道（D38）时，使用 `make webgl-check` 验证：`make test` 只证明着色器可以转换为 GLSL ES 3.0，而原生 WebGL2 运行无法暴露仅由 GL 驱动产生的错误，例如不完整的深度纹理。

## 实时数据检查

已约定的端到端检查验证数据输入和 UI 事件输出：

1. `make runtime` 使用 `crates/dt-runtime/documents/factory.json`（绑定、面板、规则）提供 API。
2. `make signal-gen` 通过 WebSocket 流式发送电机温度（25 至 95 摄氏度）、机柜报警和门状态、传送带速度、机器人关节角度及两台 AGV 的数据（位置、速度、电量、状态和规划路径）。
3. 查看器使用 `ARGS="--connect ws://127.0.0.1:8320/v1/stream"` 加入（原生为 `make viewer`，Chromium 为 `make viewer-web`）。以 60 和 80 摄氏度为阈值，电机分别显示绿色、琥珀色或红色；报警机柜变为琥珀色。
4. `make events` 输出查看器发送的 `dt.part.click`、`dt.part.hover`、`dt.camera.move` 和 `dt.ui.button` 事件。点击后对应部件被选中并显示蓝色。
5. 点击电机打开显示实时温度的面板；点击机柜打开门状态、报警状态及 Acknowledge 按钮。按钮设置 `local/cabinet/{n}/ack`：面板显示 "Yes"，Line 1 HUD 计数增加，`cabinet-ack` 绑定将机柜染成浅蓝色。点击空白处或按 Escape 关闭面板。相机移动时，面板保持在部件附近；被几何体遮挡的区域以 25% 的不透明度透出。
6. 通道视角显示 AGV 叠加层（D27）：地面上的虚线规划路径、轨迹和脉冲圆环，跟随每台 AGV 的标签面板，报警机柜的红色轮廓，以及温度达到 85 摄氏度的电机的琥珀色轮廓。

每一步都必须在原生和 Chromium 中正常工作。`make live-check` 和 `make live-check-web` 将检查脚本化：启动运行时、信号生成器和事件监视器，使用 `--pick` 和 60 个计时帧渲染 closeup 与 aisle 视图。通过条件为点击事件到达，且 `scripts/check-panels.ts` 在 `closeup-picked-ui.json` 中找到带温度的电机面板、在 `closeup-moved-ui.json` 中找到位置已改变的面板、在 `aisle-scene.json` 中找到至少 7 个场景叠加层，并在 `aisle-ui.json` 中找到已经放置的 `agv-0` 面板。`dt-viewer --shots` 在包含面板的截图旁写入 `<shot>-ui.json` UI 树（面板键、矩形和控件值），在文档包含场景配置时写入 `<shot>-scene.json`（各叠加层的点、颜色、虚线参数）。

发射 HUD 检查覆盖控件及其开销。`make hud-check`（Chromium 中为 hud-check-web）提供 `documents/launch.json`，以 30 Hz 运行 `signal-gen --mode launch`，任务时钟加速 40 倍，然后按 60 fps 节奏运行 240 帧（`--frames`）并渲染 closeup。`scripts/check-hud.ts` 的通过条件为仪表、任务时钟和时间轴都有值，各图表序列至少保留 30 个点，且 `closeup-timing.json` 中的帧时间 p95 不超过 33 ms、UI 绘制时间 p95 不超过 8 ms、最大 UI 绘制时间不超过 50 ms。

| 执行命令 | 通过条件 |
| --- | --- |
| `make live-check` | `shots/live-native` 中的 `closeup.png` 显示重新着色的电机和 HUD 面板，`closeup-picked.png` 显示蓝色选中电机及其面板，`closeup-moved.png` 中面板仍紧邻电机；`events.jsonl` 包含 `dt.part.click`；check-panels 输出面板标题、温度和矩形 |
| `make live-check-web` | Chromium 生成同样的结果，位于 `shots/live-web` |
| `make hud-check` | `shots/hud-native/closeup.png` 显示直播信息栏（两组仪表对、T+ 时钟、事件时间轴）、发射轨迹图表以及含带状刻度和条形图的飞行器面板；check-hud 输出控件数量、帧时间与绘制时间 |
| `make hud-check-web` | Chromium 生成同样的结果，位于 `shots/hud-web` |

扫描（D45）与遍历全部扫描点的搜索结果对照检查。`make scan-check`（Chromium 为 `scan-check-web`）首次运行时下载两个公开扫描（77 MB：E57 格式的激光扫描房间和 LAZ 格式的激光雷达体育场，均为 CC BY 4.0），进行转换，提供 `documents/scan.json`，点击房间并将三个视图渲染到 `shots/scan-native`。使用 `--probe 20` 时，查看器在每个视图读取 20 x 20 像素网格，分别包含和不包含扫描，并在 CPU 上找出每个像素中最近的扫描点。`scripts/check-scan.ts` 的通过条件为：在含有扫描的像素中，最多 5% 显示了零件与扫描中较远的一个；房间像素与文件颜色之差的中位数不超过 16（满值 255）；`dt.scan.click` 中的坐标与 `scan-convert --point` 从 E57 文件读取的该点相差不超过 1 mm，其场景位置与根据文档算出的放置位置相差不超过 1 mm；扫描填充了气流网格单元，且位于障碍物内的采样粒子少于 2%；绘制的圆盘不超过 200 万个；帧时间 p95 不超过 33 ms。`make scan-viewer` 以交互方式打开同一场景。

流式加载（D8）以 1 亿个点的扫描检查，`make hall-check` 无需下载即可生成：`scene-scan` 在生成的工厂中于 24 处模拟激光扫描仪，并写出 LAZ 文件。运行将四个视图渲染到 `shots/hall-native`，每个视图之前计时 600 帧；最后一个视图在这些帧中穿过大厅飞行 170 m。通过条件为上述规则（但同时含有零件和扫描点的像素只需 5 个），且任何视图的加载不超过 3 s，读取的文件不超过 60%。`<view>-scan.json` 还统计缺少数据块而绘制其父节点的帧数。`make hall-check-web` 在 Chromium 中通过 HTTP 范围请求执行相同检查；由于页面须读取整个文件，像素与原生运行找到的最近点比较。`--no-wait` 按最后一个计时帧的样子截图。

泼溅（D9）与对全部泼溅的 CPU 渲染结果对照检查。`make splat-check`（Chromium 为 `splat-check-web`）首次运行时下载一个公开的海螺模型（4 MB，CC0），提供 `documents/splat.json`，点击海螺并将四个视图渲染到 `shots/splat-native`：远景、近景、紧贴其侧面，以及被地面截断的第二个海螺。使用 `--probe 24` 时，查看器在关闭 FXAA 的情况下于每个视图读取 24 x 24 像素网格，分别包含和不包含泼溅，并在 CPU 上将全部泼溅混合到这些像素。`scripts/check-splat.ts` 的通过条件为：在含有泼溅的像素中，最多 3% 违反规则，即颜色与 CPU 渲染相差不超过 6（满值 255）；仅当泼溅覆盖超过一半时像素才归其所有；深度误差不超过 2 cm 加 1%；所返回的泼溅的贡献至少为最强者的十分之一。此外，至少 80% 的拾取返回贡献最强的泼溅；每个视图至少 8 个像素含有泼溅；总计至少 20 个像素含有被场景遮挡的泼溅；被点击泼溅的场景位置与根据文档算出的放置位置相差不超过 1 mm；位于障碍物内的采样粒子少于 2%；帧时间 p95 不超过 33 ms。`cargo test -p dt-io` 检查三种文件格式得到相同的泼溅。`make splat-viewer` 以交互方式打开同一场景。

实时图层（D41）与光线追踪结果对照检查。`make layers-check`（Chromium 为 `layers-check-web`）启动带渲染器的运行时和 `scripts/layer-agent.ts`，后者在不使用模型的情况下扮演 AI 智能体：在查看器加入前绘制每种形式的形状各一个，以 30 Hz 移动一个盒子并写入信号，收到点击后标记位置、为被点击的形状重新着色并移除另一个形状。查看器点击柜体并将三个视图渲染到 `shots/layers-native`，其中一个视图含有绕在厂房立柱上的电缆。`scripts/check-layers.ts` 根据 API 描述的形状，对每个视图 30 x 30 像素网格投射光线。通过条件为：含有形状的像素中最多 2% 有误（形状是否正确、距离误差不超过 2 cm 加 1%、颜色相差不超过 14，满值 255），距边缘 3 像素以内的像素不参与判断；每种形式都出现；至少 8 个像素含有被 CAD 遮挡的形状；智能体收到被点击的形状和位置；其黄色标记出现在下一张图像中；盒子发生移动；快照显示这些形状，关闭叠加层的快照则不显示；帧时间 p95 不超过 33 ms。`make layers-viewer` 将该智能体与交互式查看器一同运行。

场地地图（D46）使用内容已知的地图检查。`make map-check`（Chromium 为 `map-check-web`）将生成的工厂写为带纹理地面的 `.glb`，提供 `documents/site.json`，点击地图上的 2 号产线并渲染到 `shots/map-native`；第二次运行在每一帧旋转地图。`scripts/check-map.ts` 的通过条件为：每条产线的地面至少 55% 显示其状态对应的色相；`dt.map.click` 事件指明点击处的产线，且位置与点击处相差不超过 1.5 px；之后主相机朝向该产线，且该产线的动作已运行；无人操作的地图在 120 帧内最多绘制 8 次，旋转的地图至少在 90% 的帧中绘制；帧时间 p95 不超过 33 ms。`make map-viewer` 和 `make site-viewer`（由航拍照片重建的矿场，7 MB，CC BY 4.0）打开可手动操作的地图。

面板外观（D36）有像素检查。`make styles-check-web`（原生为 `styles-check`）用工厂信号提供 `documents/styles.json`，点击一台电机，并将 closeup 和 aisle 渲染到 `shots/styles-web`。`scripts/check-styles.ts` 的通过条件为：两个 Material 表面都是单一不透明颜色，在两个视图中相同，标题对比度不低于 4.5；抖动面板的内边距由完整单元组成，并随其后的场景变化；渐变面板含有渐变；拉丝仪器面板带水平纹理，喷漆面板带纹理，两者标题与面板每种颜色的对比度不低于 4.5；帧时间 p95 不超过 33 ms，UI 绘制时间 p95 不超过 16 ms。悬停、按下和打开动画通过 `make styles-viewer-web` 手动检查。

运动（D31）具有独立的脚本检查。`make motion-check`（Chromium 中为 motion-check-web）提供含运动定义的 `factory.json`，以 30 Hz 运行 signal-gen（机器人关节、门状态、传送带速度），间隔约一秒渲染 aisle 和 closeup 视图。`dt-viewer --shots` 写入 `<shot>-motion.json`，包含每个运动部件的静止和当前变换以及运动读取的信号值。`scripts/check-motion.ts` 的通过条件为各随动部件保持相对于父级的静止偏移，至少 90% 的机器人关节、底座和门与对应信号的角度误差不超过 10 度，且至少 90% 的滚轮和机器人连杆在两次截图之间发生移动。

| 执行命令 | 通过条件 |
| --- | --- |
| `make motion-check` | check-motion 输出所有检查通过；`shots/motion-native/aisle.png` 显示机器人偏离静止姿态，`closeup.png` 中机柜门绕铰链打开 |
| `make motion-check-web` | Chromium 生成同样的结果，位于 `shots/motion-web` |

### 模型与快照检查

部件模型 API（D33）具有无需查看器的检查。`make model-check` 在独立端口（`MODEL_API`，默认 127.0.0.1:8321；已有服务响应时检查失败）启动运行时，生成 `MODEL_PARTS`（默认 100 000）个部件的工厂并加载 `factory.json`，以 30 Hz 运行 signal-gen，然后通过 `scripts/check-model.ts` 模拟目录客户端访问 API。通过条件为：完整数字孪生遍历恰好返回每个节点一次，容器在成员之前且与摘要匹配；每个部件均有容器、名称和类型；边界范围包含各成员的边界；`line/0` 的遍历与容器列表提供的节点及最短深度匹配，深度截断保留根及其直接成员；共享工位出现在两个容器的遍历中；抽样机器人关节至少 90% 与遍历报告的信号角度误差在 10 度以内，无独立运动的部件跟随其安装位置；已绑定的电机带颜色；网格列表与遍历一致且一个 GLB 可解析；带新分组的文档发送 `dt.model.changed`，之前启动的遍历仍可在旧代次完成，含环文档返回 422，原始文档恢复原代次。

| 执行命令 | 通过条件 |
| --- | --- |
| `make model-check` | check-model 输出所有检查通过及遍历速度；`shots/model/model.json` 包含计数、耗时和大小，`shots/model/page.json` 包含遍历的前 50 条记录 |

智能体端点（D43）与遍历结果对照检查。`make find-check` 在独立端口（`FIND_API`，默认 127.0.0.1:8324）启动带 `MODEL_PARTS` 工厂的运行时，`scripts/check-find.ts` 写入固定信号值，因此每次查找都有唯一正确答案，由脚本根据遍历结果算出。通过条件为：按族、位置、词语、信号界限、标记和距离查找时返回相同节点且顺序正确；没有结果时给出数值范围；距离、方向和趋势一致；概览的计数与遍历一致且不超过 6000 个字符；每个调用的耗时中位数低于 250 ms；`/mcp` 与 HTTP 路由回答相同并提供技能。`crates/dt-api/tests/agent.rs` 覆盖错误、文本转义、技能摘要和被拒绝的网页来源。

| 运行 | 通过条件 |
| --- | --- |
| `make find-check` | `check-find` 输出所有检查通过，以及每个调用的耗时和大小；`shots/find/overview.txt` 为智能体首先读取的内容 |

### 智能体检查

智能体 SDK（D44）的单元测试覆盖唤醒条件、运行周期、工具以及使用模拟 API 的 Claude 适配器（`make js-test`，属于 `make test`）。`make agent-check` 在独立端口（`AGENT_API`，默认 127.0.0.1:8326）启动带 20 000 个零件的运行时，以模拟工厂检查智能体，不调用模型。通过条件为：电机超过 80 度时，在保持时间为 1 s 的条件下于 3 s 内唤醒所属产线的智能体一次，且不唤醒相邻产线的智能体；报告指出电机和处于告警的机柜；标记位于两者处，并在电机冷却后消失；没有告警的电机不会得到原因；对智能体形状的点击和提问均得到回答；连接被切断后智能体仍会再次唤醒；脚本化模型无法读取范围之外的内容，并会得知哪个字段或形状有误；工具字段与 MCP 工具一致。

| 运行 | 通过条件 |
| --- | --- |
| `make agent-check` | 所有检查输出 ok；`shots/agent/agents.jsonl` 为智能体日志，`shots/agent/agent.json` 为唤醒时间 |
| `make agent-shots` | `shots/agent/machine.png` 显示 2 号机器电机处的黄色箭头和机柜外的红色方框 |

### 快照检查

快照（D34）使用相同方式检查。`make snapshot-check` 在独立端口（`SNAPSHOT_API`，默认 127.0.0.1:8322）以 `--render` 启动运行时，生成 `SNAPSHOT_PARTS`（默认为 `VIEW_PARTS`）工厂，以 30 Hz 运行 signal-gen，再执行 `scripts/check-snapshot.ts`。每张主体截图与同一相机的空背景（`root: "hall", depth: 0, others: "hide"`）进行比较，差异像素即主体。通过条件为：命名视角按请求尺寸渲染且非空；从两个方向对隐藏其他部件的机器人取景，均无像素超出报告的主体矩形，在每轴至少覆盖矩形的 60%，且长轴至少填满图像的 85%，偏离中心不超过 3%；同一相机相隔一秒的两张截图不同且后一张信号纪元更晚；高亮改变静态主体像素；淡化模式下产线之外的饱和像素不超过 show 模式的四分之一；`x-dt-parts` 等于相同根及深度的遍历部件数；垂直向下的相机画出产线；已绑定电机的色相最接近模型 API 报告的绑定色；错误请求收到相应错误码。

| 执行命令 | 通过条件 |
| --- | --- |
| `make snapshot-check` | check-snapshot 输出所有检查通过及截图时间；`shots/snapshot/robot-0.png` 和 `robot-1.png` 显示独立机器人居中并充满图像，`line-fade.png` 显示浅灰厂房内彩色的产线 0，`line-top.png` 为俯视产线 0，`motor.png` 显示绑定色电机，`closeup.png` 为带面板的近视图；`shots/snapshot/snapshot.json` 包含矩形、覆盖率和耗时 |

### 物理检查

刚体（D35）有基于解析解的单元测试（`cargo test -p dt-sim --features rigid rigid`：自由落体、运动学扫掠、忽略规则、冲量、弹跳、保持重叠、确定性；D37 部分包括：按 F/m 加速的推力、静止重量、摩擦极限、悬挂弹簧、弹簧负载上限、阻力和休眠；D47 部分包括：传送带的速度与摩擦带动、夹持的重量与加速度、压在地面上的被夹持箱体、旋转的夹持者；D39 部分包括：压头的速度与压力、力量不足的升降台、受压后换用更扁形状的箱体；D40 部分包括：移出后再放回的刚体，以及每次以相同方式运送它的传送带；D48 部分包括：以 1 m/s 运送箱体而不将其抬起的滚筒，以及 4000 个放置在距接触 0.05 mm 以内、均未被抛起的箱体），以及在 2 万零件工厂上的进程内运行时测试（`cargo test -p dt-runtime physics`）。`cargo test --release -p dt-runtime loaded_step_times -- --ignored --nocapture` 输出负载下的步进耗时。

`make physics-check` 在独立端口（`PHYSICS_API`，默认 127.0.0.1:8323）以 `--render` 和 `documents/physics.json` 启动运行时，生成 `PHYSICS_PARTS`（默认为 `VIEW_PARTS`）工厂，并通过 API、事件流和快照运行 `scripts/check-physics.ts`。通过条件为：货箱稳定在托盘上；机器人 0 放平的手臂扫过围栏，保持时持续接触，每个机器人-围栏开始事件都有结束事件，规则锁存每个被撞面板的报警；被推出的货箱以超过 3 m/s 的速度落地，只与地面接触，姿态信号与模型遍历一致，重置后回到托盘；静止货箱的读数与重量相差不超过 2%；0.9 倍摩擦极限的推力使货箱移动小于 5 mm，1.25 倍时加速度与（推力 - 摩擦力）/ 质量相差不超过 10%；挂在弹簧上受风的货箱停在平衡点 1 cm 以内；过硬的弹簧被拒绝；`dt-viewer` 点击货箱及其 400 N 按钮（`--look`、`--pick`、`--press`）后货箱滑动；错误请求返回相应错误码；步进耗时 p95 低于 8 ms。

`make cell-check` 在端口 8324（`CELL_API`）以 `--cell` 做同样的运行，由 `scripts/cell.ts` 像产线控制器一样写入传送带、关节、夹爪和压力机信号。通过条件为：传送带以设定速度（误差 3% 以内）运送货箱并使其停在机器人前；夹爪负载与货箱重量相差不超过 5%，货箱以该重量停在托盘上；超过夹爪限值的货箱留在传送带上，提高限值后被提起，限值降到其重量以下时掉落；每次夹持都有开始事件和带原因的结束事件；压力机在 800 N 下不改变小货箱，在 3 kN 下将其压至 0.3 m，在 8 kN 下压至 0.2 m，每个阶段对应一个 `dt.shape.change`，质量不变，压头的力误差在 5% 以内，传送带继续运送该货箱，重置后恢复原形；`dt-viewer` 点击 "Let go"、"0.5 m/s" 和 "3 kN" 后均生效；步进耗时 p95 低于 8 ms。

`make line-check` 在端口 8325（`LINE_API`）以 `documents/line.json` 和 `--stock`（`LINE_STOCK`，默认 24）启动运行时。产线由文档中的工位运行（D48），`scripts/line.ts` 设定节拍、启用 2 号机器人、触发压力机故障并观察。通过条件为：每 9 s 进入一个货箱（误差 0.04 s 以内）；离开的每个货箱都经过压制，并从料位离开；2 号机器人启用前不搬运货箱；故障持续时间与事件所述一致（误差 0.04 s 以内），之后压力机继续工作；入口罩和料位的计数与通过的货箱一致，差值等于产线上的货箱数；传送带速度设为 0 时所有传送带停止；重置使所有货箱归位并将计数清零；`dt-viewer` 点击入口和 1 号机器人面板的 "Stop" 后均生效；产线运行时步进耗时 p95 低于 8 ms。

`make line-study` 在没有窗口和服务器的情况下比较产线（D42）：`documents/line-study.json` 以两个种子将 `documents/line.json` 各运行 4 个仿真小时，分别为原样、压力机更快、增加第二台机器人。它输出每小时产出和各工位的时间去向，并将 `runs.csv` 和 `stations.csv` 写入 `LINE_OUT`（默认 `shots/line-study`）。约需 7 分钟；`LINE_HOURS=1` 约需 2 分钟。`LINE_STUDY` 选择其他文件，此时只检查重复运行。

| 执行命令 | 通过条件 |
| --- | --- |
| `make cell-check` | 所有检查通过；`shots/cell/1-belt.png` 至 `6-dropped.png` 依次显示小货箱在传送带上、在夹爪中、在托盘上，以及大货箱留在传送带上、被搬运、落在地面上；`7-press-800n.png` 至 `10-press-large.png` 依次显示压头下完整、折叠和压扁的小货箱，以及折叠的大货箱和传送带前方的扁货箱；`shots/cell/robot/look-picked.png` 显示机器人面板为 162 N，`shots/cell/belt/look-pressed.png` 显示传送带面板为 0.50 m/s，`shots/cell/press/look-pressed.png` 显示压力机面板为 3000 N |
| `make cell-viewer` | 手动：窗口中循环运行该流程；点击底座打开夹爪面板，点击滚筒打开传送带面板，点击灰色压头打开压力机面板 |
| `make line-check` | 所有检查通过；`shots/line/1-stock.png` 显示绿色入口罩旁的满库存，`2-press.png` 显示压头压在货箱上，`3-robot.png` 显示传送带与料位之间的 1 号机器人；`shots/line/infeed/look-pressed.png` 与 `shots/line/robot/look-pressed.png` 显示带计数的面板 |
| `make line-viewer` | 手动：压力机压平货箱，1 号机器人将其放入料位；点击罩子打开其面板，点击滚筒打开传送带面板，点击灰色压头打开压力机面板，点击机器人底座打开机器人面板（在 2 号机器人上点击 "Start" 使其加入） |
| `make line-study` | 重复第一次运行得到相同数值；报告指出基准方案和更快压力机方案中忙碌或故障时间最长的是 1 号机器人，两台机器人时是压力机；更快的压力机带来的增产不超过基准方案中 1 号机器人的等待时间加 1%；第二台机器人至少增产 15% |
| `make physics-check` | 所有检查通过；`shots/physics/robot-at-fence.png` 显示接触的连杆为红色、被接触面板带蓝色轮廓、被撞面板为橙色；`storage-before.png`、`storage-after-fall.png`、`storage-after-reset.png` 显示最上层货箱在托盘上、在地面上和回到托盘；`storage-hoisted.png` 显示其悬挂在货架上方；`shots/physics/viewer/look-picked.png` 与 `look-pressed.png` 显示其面板先为重量、后为 400 N 且货箱已移动 |
| `make physics-viewer` | 手动：在货架货箱前打开窗口；点击打开其面板，按钮推动货箱，接触力随之变化 |

## 嵌入检查

`make embed-test` 构建元素（`make web-embed`），对 `examples/embed` 执行类型检查，使用 `factory.json` 启动运行时与信号生成器，然后运行 Playwright 测试：Linux 上使用 Nix Chromium（有界面、Vulkan 上的 WebGPU），macOS 上使用已安装的 Google Chrome，也可通过 `DT_CHROMIUM` 指定其他可执行文件。`make embed-dev` 在 http://127.0.0.1:5173 提供手动检查示例；使用 `dt-browser` 打开，添加 `?backend=webgl` 可强制使用 WebGL2。测试在三个页面上运行：使用 WebGPU 的原生 HTML 页面和 React 页面，以及通过主机名 `twin.test` 打开的原生页面。后者不是安全上下文，浏览器不提供 WebGPU，元素因此回退到 WebGL2，并略去面板断言（D38）。

| 测试 | 通过条件 |
| --- | --- |
| 渲染 | `activeBackend()` 返回预期的 API，line HUD 的 Speed 仪表显示页面写入的值，`shots/embed/<page>.png` 显示带面板的场景 |
| 页面写入 | 移动速度滑块、取消 Running 勾选，仪表值先变为 95 再变为 0 |
| 点击 | 点击场景后，页面日志中出现带部件 ID 的 `dt.part.click` 事件 |
| 应用选择 | 对电机 3 执行 `select` 和 `focusPart`，返回 `source: app` 的点击事件，并打开标题为 "Motor 3" 且包含温度的 `motor-info` 面板（`shots/embed/<page>-selected.png`） |
| 运动 | 将 `plant/robot/0/yaw` 从 0 写入 90，使机器人 0 的第一段连杆绕底座转动 90 度（`partSphere`），在 `shots/embed/<page>-robot-0.png` 和 `-robot-90.png` 中展示 |
| 无卡顿 | 从页面加载到环绕、缩放和移动滑块的过程中，无持续达到 500 ms 的长任务 |
| 回退 | `requestAdapter` 返回 null 或 `requestDevice` 失败时元素使用 WebGL2 绘制；没有 WebGPU 时设置 `backend="webgpu"`，`ready` 以具体原因拒绝 |
| 切换后端 | 将 `backend` 属性由 WebGL2 改为 WebGPU 再改回，孪生每次重启后点击仍能返回零件 |
| 运行时 | 运行时页面成功连接，运行时的 line 面板显示信号值，点击事件到达页面（`shots/embed/runtime.png`） |
| 场地地图 | 在 `/site.html` 上点击面板中的地图会产生 `dt.map.click` 事件并移动相机，拖动会旋转地图而相机不变，且没有持续达到 500 ms 的长任务 |
| 场景 | 在 `/scenes.html` 上，每种过渡样式都能打开第二个场景，并返回相同的相机、选择和面板；文档的 `camera` 为第一个视图，其 `view`、`scene`、`back` 动作可用鼠标触发；无法加载的场景保留旧场景；没有空白画面，且没有持续达到 500 ms 的长任务；WebGL2 支持这些过渡（`shots/embed/scenes-*.png`） |
| 半透视 | 在原生 HTML 页面上，分别使用 WebGPU 和 WebGL2，点击画面中央命中机柜门；"See-through cabinets" 滑块为 60 时命中机柜后面的零件，恢复为 0 后再次命中该门（`shots/embed/see-through-*.png`） |
| 加载 | 每种加载动画在第一幅画面之前显示并运动，下一个场景加载时动画显示在旧场景上方（`shots/embed/loader-*.png`） |

## 基准测试

G1 基准测试将绘制方案与运行时隔离，在原生和 Chromium 中测量。

| 执行命令 | 通过条件 |
| --- | --- |
| `make g1-cluster`、`make g1-looped` | 报告和每个视角的截图保存到 `bench/results/`，且 `work_overflow` 和 `cluster_overflow` 均为 0 |
| `make g1-bevy` | 报告和每个视角的截图保存到 `bench/results/` |
| `make g1-web-cluster`、`make g1-web-bevy` | g1-serve 通过 POST 接收报告及每张截图 |

## 测量门槛

每项门槛在其对应决策正式展开前，均在参考 GPU 上分别执行原生及 Chrome 测量。4K 帧以 3840x2160 分辨率离屏渲染，GPU 时间来自时间戳查询，因此不需 4K 显示器。

| 门槛 | 测量内容 | 决策依据 |
| --- | --- | --- |
| G1 | 生成的工厂场景，分别包含 1 万、10 万和 100 万部件，比较 Bevy 0.20 和 cluster 绘制方案原型 | D1 和 D3 |
| G2 | 使用实例化四边形时，在 4K 下 2 ms 内每帧绘制的点数 | 是否需要计算栅格器（D8） |
| G3 | 4K 下 2.5 ms 内每帧绘制的 splat 数 | splat 预算（D9） |
| G4 | 包含 50 个控件和 5 千字形的 4K 仪表板的 vello_gpu 开销 | D10 |
| G5 | OCCT 8 读取与三角剖分时间，以及 1 万与 10 万部件的峰值内存 | 转换器设计（D6） |
| G6 | 100 万平流粒子、1024^2 浅水和 256x256x64 风场投影与渲染器同时运行 | 求解器网格尺寸（D17） |
| G7 | 使用 arrow-ipc 和 cel 时的 wasm 包大小 | 浏览器构建是否保留两者（D12、D15） |

门槛 G1 的方法及结果见[基准测试](bench-g1.zh.md)。

## 环境

- flake 开发 shell（`nix develop` 或通过 `.envrc` 使用 direnv）提供 Rust 工具链及 wasm-bindgen CLI。Linux 上还提供 Chromium；`make doctor` 输出工具版本及 Vulkan 设备。各平台命令见[开发指南](development.zh.md)。
- 门槛仅以参考 GPU（RTX 3060 Laptop，6 GB）的结果为准。开发机 Radeon 780M 的测试用于比较绘制方案，尚未衡量 4K 目标。
- 当前尚未运行 CI。提交涉及 .rs 文件时，lefthook 的提交前钩子执行 `cargo fmt --check` 和 clippy。
- flake 为 `scripts/` 中的信号生成器、事件监视器及面板检查提供 deno。
- `make docs` 需要 PATH 中带 Lean 检查器的 AgentDoc 0.2.0（见[开发指南](development.zh.md)）。flake 不提供它，因此 `make check` 不会运行它。声明代码块检查文档中的逻辑和字面源码锚点；以上测试验证具体实现。

## 规则

- 修复 bug 时应添加在修复前失败的测试。
- 断言基于测试夹具提供的输入，表达需求、契约或领域规则的要求。照抄实现当前输出的测试无法证明任何要求。
- 发现不稳定测试的变更应同时修复或移除该测试；重试次数保持为 0。
- `work_overflow` 或 `cluster_overflow` 非零的基准测试无效，因为丢失了几何体。
- 交付渲染变更时附上每个受影响视图在原生和 Chromium 环境中的查看器截图；涉及绘制方案时也附上基准测试截图。
