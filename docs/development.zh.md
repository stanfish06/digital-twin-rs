# 开发指南

[English](development.md) | 简体中文

如何配置工具链、运行查看器、运行时和 Web 嵌入示例，以及执行检查。`make help` 列出所有构建目标。[测试规范](testing.zh.md) 说明每项检查的验证内容。

## 工具链

Nix flake 通过 `rust-toolchain.toml` 固定 Rust 及其 wasm32 目标版本，同时提供版本匹配的 wasm-bindgen CLI、Deno、GNU Make 和 lefthook。使用 Nix 时，在宿主机安装启用 flakes 的 [Nix](https://nixos.org/download/)、Git、[Node.js](https://nodejs.org/) 和 [pnpm](https://pnpm.io/installation)。Vite 要求 Node 20.19.x 或 Node 20 的更高版本，或者 Node 22.12.0 及以上版本；当前检查使用 Node 26.5.0 和 pnpm 12.28.0。Makefile 也支持通过 `RUN=` 参数使用手动配置的工具链（见[不使用 Nix](#不使用-nix)）。Make 目标会自动进入 flake shell；也可以显式进入该 shell 执行单条命令，或使用 direnv。

| 宿主系统 | 原生 GPU 后端 | 浏览器工作流 |
| --- | --- | --- |
| Linux x86_64 | Vulkan | 通过 `dt-browser` 使用 Chromium，支持自动化 GPU 和嵌入检查 |
| macOS Apple silicon | Metal | 构建 Web 包，用支持 WebGPU 的浏览器打开 Vite 示例 |
| Windows | 原生环境尚未配置 | 可以在 WSL2 中尝试 Linux 工具链，GPU 检查需要单独验证 |

在两个受支持的宿主系统上，均可克隆仓库并进入开发环境：

```sh
git clone git@github.com:stanfish06/digital-twin-rs.git
cd digital-twin-rs
nix develop
lefthook install
make help
```

### Linux (x86_64)

在宿主机安装支持 Vulkan 的 GPU 驱动。带窗口的 Chromium 和查看器检查需要 X11 或 Wayland 桌面。flake 提供 Vulkan loader、验证层、`vulkaninfo`、窗口系统库及 `dt-browser`。在 NixOS 上，如果 AMD ICD 安装在已配置的路径，shell 会自动选择 RADV。

```sh
make doctor
make check
make viewer
```

运行 `make viewer-web` 启动 wasm 查看器，或通过 `make embed-dev` 启动嵌入示例，并在另一个 flake shell 中执行 `dt-browser http://127.0.0.1:5173`。修改图形代码时，执行[测试规范](testing.zh.md)中的原生和浏览器检查。

### macOS (Apple silicon)

进入 flake 前先通过 `xcode-select --install` 安装 Xcode Command Line Tools。`aarch64-darwin` shell 支持构建原生与 wasm crate；wgpu 在原生环境使用 Metal。通过以下命令检查工具链并验证原生构建：

```sh
rustc --version
cargo --version
wasm-bindgen --version
make check
make viewer
make viewer-shots
make snapshot-check
```

`make doctor` 还会探测 Chromium 和 Vulkan，而 macOS shell 不提供这两项工具；其中的 `dt-browser` 以 Metal 打开已安装的 Google Chrome，或 `DT_CHROMIUM` 指定的可执行文件。在此平台使用上面的版本检查命令。`make embed-dev` 构建并启动 Web 示例；用支持 WebGPU 的浏览器打开 http://127.0.0.1:5173。`make styles-check-web` 等自动化浏览器截图通过 `dt-browser` 运行；`make embed-test` 使用已安装的 Google Chrome。

### Windows

当前 flake 仅导出 Linux x86_64 和 Apple silicon 的 shell，Makefile 使用 POSIX 命令与脚本。项目尚未提供原生 Windows 构建流程或经过验证的 Windows GPU 测试环境。

在 x86_64 Windows 宿主机开发时，可先[安装 WSL2](https://learn.microsoft.com/windows/wsl/install) 和 Linux 发行版，再在该发行版中安装 Git、Node 和 pnpm，选择 Nix 或手动配置。在 Linux 文件系统中克隆仓库，按上述 Linux 流程执行 Rust 和 TypeScript 检查。WSL2 的 Vulkan 与 WebGPU 行为取决于宿主驱动及 WSL 图形栈；项目尚未在该环境验证原生和浏览器 GPU 检查。请在受支持的 Linux 或 macOS 宿主机完成这些检查。

### 不使用 Nix

机器无法使用 Nix 时，直接安装相同的工具链与平台库：

- Git、GNU Make、[Rustup](https://rustup.rs/)、C/C++ 编译器和 pkg-config。
- Node.js、pnpm、[Deno](https://deno.com/) 和 jq。
- Linux 需要宿主机 Vulkan GPU 驱动与 loader、X11/Wayland 运行时库、Wayland 和 xkbcommon 开发头文件；浏览器和 GPU 检查还需要 Chromium 与 Vulkan 工具。
- macOS 需要 Xcode Command Line Tools（Metal 和系统 SDK）。GNU Make、pkg-config 和 jq 可通过 Homebrew 安装。

例如，Debian/Ubuntu 的 Linux 系统依赖包为：

```sh
sudo apt update
sudo apt install git build-essential pkg-config jq \
  libwayland-dev libxkbcommon-dev libx11-dev libxcursor-dev libxi-dev libxrandr-dev \
  libvulkan1 vulkan-tools vulkan-validationlayers
```

安装宿主 GPU 对应的 Vulkan ICD（例如 AMD/Intel 使用 Mesa Vulkan 驱动，NVIDIA 使用厂商驱动），并通过发行版安装 Chromium。在 Linux 上确认 `vulkaninfo --summary` 能识别硬件 GPU。在 macOS 上使用 Homebrew 时：

```sh
xcode-select --install
brew install git make pkg-config jq
```

如果 Homebrew 的 GNU Make 命名为 `gmake`，请将以下命令中的 `make` 替换为 gmake。

从仓库根目录执行命令时，Rustup 选择 `rust-toolchain.toml` 中固定的 Rust 版本、组件及 wasm 目标。安装与工作空间 Cargo manifest 和锁文件中版本完全一致的 wasm-bindgen CLI（当前为 0.2.130）：

```sh
rustup show
rustc --version
cargo install --locked wasm-bindgen-cli --version 0.2.130
wasm-bindgen --version
node --version
pnpm --version
deno --version
```

向 Make 传入空的 `RUN` 参数，使构建命令直接调用 PATH 中的工具。本指南中的其他目标也可使用该参数：

```sh
make RUN= check
make RUN= viewer
make RUN= web-embed
make RUN= embed-dev
make docs
```

现有 lefthook 配置通过 Nix 执行 Rust 检查。使用手动配置时，在提交前以空的 `RUN=` 参数运行 `make check`。按下文说明单独安装 AgentDoc。

在 Linux 上执行自动化浏览器测试时，`g1-serve` 会启动名为 dt-browser 的命令，并通过 `DT_BROWSER_PROFILE` 传入独立浏览器配置。在 PATH 中创建名为 dt-browser 的可执行脚本，使用与 flake.nix 一致的参数。如果发行版的 Chromium 可执行文件名称不同，请替换 chromium：

```sh
mkdir -p ~/.local/bin
cat > ~/.local/bin/dt-browser <<'BROWSER'
#!/bin/sh
profile="${DT_BROWSER_PROFILE:-$PWD/target/browser-profile}"
mkdir -p "$profile"
exec chromium \
  --user-data-dir="$profile" \
  --no-first-run --no-default-browser-check \
  --enable-unsafe-webgpu --ignore-gpu-blocklist \
  --enable-features=Vulkan --use-angle=vulkan \
  --ozone-platform-hint=auto "$@"
BROWSER
chmod +x ~/.local/bin/dt-browser
export PATH="$HOME/.local/bin:$PATH"
```

使用相同 Make 目标验证原生查看器和浏览器流程。Playwright 配置支持通过 `DT_CHROMIUM` 指定 Chromium 可执行文件路径：

```sh
make RUN= viewer-web-shots
DT_CHROMIUM="$(command -v chromium)" make RUN= embed-test
```

上述浏览器自动化目标使用 Linux Vulkan 参数。macOS 手动环境可构建 wasm 包，并用支持 WebGPU 的浏览器运行 Vite 示例。手动环境配置依据项目的 flake 和 Makefile 编写，完整 GPU 检查需要在目标宿主机验证。

### AgentDoc

安装带 Lean 检查器的 [AgentDoc](https://github.com/stanfish06/AgentDoc) 0.2.0 或更高版本。在 macOS 或 Linux 上先安装 Bun 和 elan，再从 AgentDoc 仓库执行安装脚本：

```sh
git clone https://github.com/stanfish06/AgentDoc.git
cd AgentDoc
scripts/install.sh
agentdoc --version
```

确保安装脚本使用的 bin 目录（默认 ~/.local/bin）位于 `PATH` 中。回到 digital-twin-rs 根目录运行 `make docs`，检查中英文文档、链接、决策记录、源码指针、形式化声明和模块阅读预算。声明检查器验证 Horn 子句中的义务和结论，并检查源码锚点是否仍然存在；可执行测试负责验证程序行为。

## 查看器

`dt-viewer` 使用 `dt-renderer` 渲染 `crates/dt-scenegen` 生成的工厂场景。

```sh
make viewer                 # 打开窗口；1 至 5 切换视角，d 调试视图，l 阴影，[ ] 曝光
make viewer-shots           # 各命名视角截图保存到 shots/native
make viewer-web             # 在 Chromium 中打开同一查看器
make env-assets             # 可选 HDR 环境；之后使用 ARGS="--hdr assets/env/brick_factory_01.hdr"
```

## 运行时与实时数据

`dt-runtime` 提供文档（绑定、面板、规则、场景叠加层），并通过 WebSocket 转发信号与事件。

```sh
make runtime                                     # 在 ws://127.0.0.1:8320/v1/stream 提供 factory.json
make signal-gen                                  # 合成工厂信号
make viewer ARGS="--connect ws://127.0.0.1:8320/v1/stream"
make events                                      # 查看器发出的 UI 事件
```

将 runtime 的 `DOCUMENT=crates/dt-runtime/documents/launch.json` 与 signal-gen 的 `ARGS="--mode launch"` 配合使用，即可运行发射任务 HUD。

`make runtime` 还提供 `VIEW_PARTS` 工厂的部件模型，即默认查看器所绘制的场景（D33）：

```sh
curl -s http://127.0.0.1:8320/v1/model                                       # 总数、根组、代次
curl -s 'http://127.0.0.1:8320/v1/model/nodes?limit=1000'                    # 整个数字孪生遍历的第一页
curl -s 'http://127.0.0.1:8320/v1/model/nodes?root=line/0&depth=1'           # 一条产线及其工位
curl -s 'http://127.0.0.1:8320/v1/model/nodes?root=line/0/robot/0&fields=pose,signals'
curl -s http://127.0.0.1:8320/v1/model/meshes                                # 网格及数量；导出其中一个 GLB：
curl -so mesh.glb http://127.0.0.1:8320/v1/model/meshes/bolt_m10x30
make model-check                                                              # 脚本化检查和遍历速度
```

`make runtime RENDER=1` 还能使用 GPU 渲染该工厂的 PNG 快照（D34）。响应头包含所用相机 (`x-dt-camera`)、主体像素矩形 (`x-dt-subject`) 以及信号纪元 (`x-dt-epoch`)：

```sh
curl -s http://127.0.0.1:8320/v1/snapshots                                   # 状态和命名视角
curl -so closeup.png -X POST -d '{"view": "closeup", "overlays": true}' http://127.0.0.1:8320/v1/snapshots
curl -so robot.png -D - -X POST -d '{"root": "line/0/robot/0", "others": "hide", "fit": {"yaw": 150, "pitch": 20}}' http://127.0.0.1:8320/v1/snapshots
curl -so line.png -X POST -d '{"root": "line/0", "others": "fade", "width": 1920, "height": 1080}' http://127.0.0.1:8320/v1/snapshots
make snapshot-check                                                           # 脚本化检查和截图耗时
```

## 粒子模拟

`documents/particles.json` 运行 `dt-sim` 的工厂气流和热羽流求解器（D17）：65,536 个粒子绕过设备，探针向 HUD 仪表和图表提供数据。

```sh
make particles-viewer     # 运行 runtime、signal-gen --mode particles 和原生查看器
make particles-check      # 四个视角的计时帧，输出到 shots/particles-native
```

## 点云

`documents/scan.json` 将一个激光扫描的房间和一个激光雷达体育场放入工厂（D45）。`make scan-viewer` 首次运行时下载并转换它们（77 MB）。

```sh
make scan-viewer                          # 运行 runtime 和原生查看器，显示两个扫描
make hall-viewer                          # 工厂旁以 1 亿个点扫描的厅
make scan-convert SRC=path/to/cloud.e57   # 将 .e57、.las、.laz 或 .ply 转为源文件旁的 .dtscan
```

若要显示自己的扫描，将文件放在 `assets/scans/` 下（或向查看器传入 `--scans DIR`），并在文档中指定：

```json
"scans": [{
  "id": "hall", "source": "hall/ground-floor.dtscan",
  "at": [102.0, 68.5, 0.0], "pivot": [1.8, 0.25, -1.0], "yaw": 90.0,
  "color": "rgb", "obstacle": true,
  "visible": { "signal": "local/scan/hidden", "scale": -1.0, "offset": 1.0 }
}]
```

`pivot` 是落在 `at` 处的源坐标点；带地理坐标的扫描需要在其中部附近指定一个。`color` 可为 `rgb`、`intensity`、`height`、`class` 或 `solid`。原生查看器直接读取源格式，并抽稀至 2,000 万个点；浏览器需要 `target/web/scans/` 下的 `.dtscan` 文件。

`.dtscan` 文件可以大于内存：查看器只读取相机所需的部分（D8）。它每点占 23 字节；转换超过 1,200 万个点的点云时，运行期间每点还需 25 字节磁盘空间。托管该文件的 Web 服务器必须支持 HTTP 范围请求；`python3 -m http.server` 不支持。`make hall-viewer` 首先在生成的工厂中模拟激光扫描仪并转换其点云：耗时 2 分钟，在 `assets/scans/hall` 中占 2.5 GB；使用 `HALL_POINTS=10000000` 可减小。

## 训练得到的泼溅

`documents/splat.json` 将一个由照片重建的海螺放置两次（D9）。`make splat-viewer` 首次运行时下载（4 MB）并打开它。

文档在 `splats` 下指定泼溅文件。浏览器和原生查看器都直接读取这些文件，所在文件夹与扫描相同：

```json
"splats": [{
  "id": "pump", "source": "pump/trained.ply", "up": "-y",
  "at": [102.0, 68.5, 1.35], "yaw": 90.0, "scale": 1.2, "obstacle": true
}]
```

支持的格式为训练程序写出的 `.ply`、`.spz`，以及带 `KHR_gaussian_splatting` 的 `.glb`（不支持压缩扩展）。SPZ 和 glTF 使用 `"up": "y"`；训练程序写出的 PLY 文件大多需要 `"-y"` 才能直立。`scale` 为文件中每单位对应的米数，仅凭照片无法得到。

## 实时图层

程序（例如 AI 智能体）向运行时发送形状，即可在运行中的孪生里绘图（D41）。`make layers-viewer` 展示一个脚本智能体：点击形状后它会作出回应。在它或 `make runtime` 运行时，可发送自己的形状：

```sh
curl -X PUT http://127.0.0.1:8320/v1/layers/plan -H 'content-type: application/json' -d '{ "shapes": [
  { "id": "zone", "form": { "box": { "size": [2, 2, 1.5] } }, "at": [102.5, 71, 0.8], "color": "#FF453A", "opacity": 0.2 },
  { "id": "route", "form": { "tube": { "points": [[0, 0, 0], [2, 1, 0], [4, 0, 0]], "radius": 0.05, "smooth": true, "arrow": true } },
    "at": [100, 71, 0.3], "color": "#0072BD" }
] }'
curl http://127.0.0.1:8320/v1/layers:schema        # 全部形式和字段，可用作智能体的工具定义
curl -X DELETE http://127.0.0.1:8320/v1/layers/plan
```

使用 `PATCH` 和 `{ "set": [...], "remove": ["zone"] }` 修改单个形状。对于运动，通过 `/v1/stream` 发送 `{ "type": "layer", "change": { "layer": "plan", "set": [...] } }`，`dt.layer.click` 事件也从该连接到达。颜色可跟随信号：`"values": { "of": [{ "signal": "line/temp" }], "range": [20, 90] }`。

## 场地地图

面板中的 `map` 节点显示整个场地的 `.glb` 网格（D46）。`make map-viewer` 打开生成工厂的地图，`make site-viewer` 打开由照片重建的场地（"Site minier d'Arenberg"，作者 nicolas-lissarrague，Zenodo 10235021，CC BY 4.0）。拖动旋转地图，右键拖动移动地图，滚轮缩放，点击使主相机飞到该处。

```json
{ "map": "map/factory.glb", "width": 480, "height": 330, "from": { "yaw": -115, "pitch": 42 },
  "places": [
    { "name": "Line 0", "nodes": "Line 0", "signal": "line/0/state",
      "colors": { "thresholds": [[0.5, "#9A9EA3"], [1.5, "#77AC30"]], "else": "#FF453A" },
      "do": [{ "open": "line" }] },
    { "name": "Gate", "area": { "at": [12, 40], "size": [8, 5], "yaw": 0 } }
  ] }
```

`nodes` 为文件中节点的名称；`area` 为地面上的矩形，单位为世界坐标中的米，用于没有单独建筑节点的文件。未给出 `at`、`pivot`、`yaw` 和 `scale` 时，文件使用世界坐标；`"fly": false` 使主相机保持不动。文件与扫描位于同一文件夹：原生为 `--scans`，浏览器查看器为 `target/web/scans/`，`<digital-twin>` 则使用 `assets` 属性。不支持 Draco 和 meshopt 压缩以及 KTX2 图像。

## 智能体

智能体通过 MCP 查找和读取运行中的孪生（D43）。先启动 `make runtime`，再连接智能体，例如 Claude Code：

```sh
claude mcp add --transport http twin http://127.0.0.1:8320/mcp
```

智能体获得工具 `twin_find` 和 `twin_read`。支持 Skills 扩展的客户端还会加载 `twin-use` 技能，其他客户端将其文件视为资源。不使用 MCP 也可执行相同调用：

```sh
curl -s -X POST -H 'accept: text/plain' http://127.0.0.1:8320/v1/model:read     # 孪生概览
curl -s -X POST -H 'accept: text/plain' http://127.0.0.1:8320/v1/model:find \
  -d '{"family": "motor", "signal": {"path": "temp", "above": 80}, "sort": "highest", "limit": 5}'
make find-check                                                              # 脚本化检查，以及每个调用的耗时和大小
```

技能位于 `crates/dt-api/skills/twin-use`，编译进运行时。

### 孪生的智能体

`packages/agent` 是用于构建在运行时旁自主运行的智能体的 SDK（D44）。智能体在条件满足时唤醒，查看孪生中属于它的部分，在自己的图层中绘制并给出报告：

```ts
import { click, defineAgent, signal, start } from "@digital-twin-rs/agent";
import { claude } from "@digital-twin-rs/agent/claude";

const agent = defineAgent({
  name: "line-0-supervisor",
  scope: "line/0",
  mode: "guide",
  wake: [signal("line/motor/*/temp").above(80).for("30s").rearm(70), click()],
  model: claude(),
  instructions: "Find out why a motor is hot, mark the cause and report it.",
});
const running = await start(agent, {
  url: "http://127.0.0.1:8320",
  onReport: ({ text }) => console.log(text),
});
await running.ask("Which motors are hot?");
```

以 `run: async ({ twin, wakes }) => "report"` 代替 `model` 和 `instructions` 时，智能体为普通代码。`examples/agent` 包含 0 号产线监督智能体的两种版本：

```sh
make agent-demo            # 查看器；2 号机器在 5 s 后故障，此后每 90 s 另一台故障
make agent-demo CLAUDE=1   # 由 Claude 执行，每次唤醒、点击和提问都产生费用
make agent-shots           # 首次故障的图像，shots/agent/machine.png
make agent-check           # 脚本化检查，不调用模型
```

在查看器中点击标记，或在终端输入问题并按 Enter；回答显示在终端中。

## Web 嵌入

`packages/web` 提供 `<digital-twin>` 元素，`packages/react` 提供 React 组件；[架构文档](architecture.zh.md)的 Web 嵌入部分列出了它们的 API。

```sh
make web-embed     # 构建 wasm 模块、包和示例场景
make embed-dev     # 示例应用 http://127.0.0.1:5173
```

Linux 上通过 dt-browser 打开，macOS 使用支持 WebGPU 的浏览器。页面包括 `/`（页面提供数据的原生 HTML）、`/react.html`（React）、`/runtime.html?runtime=ws://...`（由运行时提供数据）。在任一页面添加 `?backend=webgl` 或 `?backend=webgpu` 可强制使用一种图形 API；查看器的对应命令为 `make viewer-web ARGS="--backend webgl"`。`make webgl-check` 逐像素比较各命名视角的 WebGPU 与 WebGL2 图像。

## 检查

```sh
make check         # rustfmt、clippy、oxfmt、oxlint、单元测试；每次提交前执行
make docs          # agentdoc：结构、语言镜像、声明、源码指针、阅读预算
make live-check    # 运行时、信号、原生查看器：点击、面板、叠加层（浏览器版 live-check-web）
make hud-check     # 发射 HUD 控件及帧与绘制时间预算（浏览器版 hud-check-web）
make scan-check    # 工厂中的扫描：遮挡、拾取点、粒子与预算（浏览器版 scan-check-web）
make hall-check    # 1 亿个点的扫描：同上，另查加载时间与读取的文件比例（浏览器版 hall-check-web）
make splat-check   # 训练得到的泼溅：像素与 CPU 渲染对照、拾取、粒子与预算（浏览器版 splat-check-web）
make layers-check  # 脚本智能体发送的形状：像素与光线追踪对照、点击与回应、快照（浏览器版 layers-check-web）
make map-check     # 面板中的场地地图：信号颜色、点击与飞行、重绘次数与预算（浏览器版 map-check-web）
make styles-check  # 面板外观：颜色、对比度、抖动单元与预算（浏览器版 styles-check-web）
make styles-page   # 重新渲染 docs/design-panel-styles.html 的面板图像
make embed-test    # 元素和 React 组件在 Chromium 中的 Playwright 测试
```

检查生成的截图和 UI 树保存在 `shots/`。浏览器检查在 Linux 上需要 Chromium/Vulkan，在 macOS 上需要 Google Chrome。
