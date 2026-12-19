# wgpu 三维渲染器上的 UI 层：工具包、文本、标签、布局和图表

[English](ui-layer.md) | 简体中文

标记说明：**V[n]** 表示已阅读第 n 条一手来源（见文末来源），**U** 表示未经验证并说明出处，**M** 表示来自记忆。除另有说明外，版本、发布日期、许可证和依赖版本范围均取自 crates.io API [1]。GitHub 文件读取自默认分支当时的 HEAD。

## 结论

构建由框架维护的轻量保留式 UI 层。场景文件中的 UI 节点即控件树，使用 taffy 0.16 布局、parley 0.14 对文本塑形，通过小型绘制器 trait 绘制。首先采用 vello_gpu 0.5，它可渲染到宿主提供的任意 `wgpu::TextureView`，因此同一棵树可绘制到交换链或三维四边形上的纹理。世界空间标签属于渲染器功能，在三维渲染器中通过字形图集绘制实例化四边形，并在屏幕空间中消除拥挤，如 Cesium、deck.gl 及 MapLibre 的做法。保留 egui 0.38 用于开发工具。目前未找到同时满足 (c)、(d) 和 (f) 且使用宽松许可证的 Rust 工具包：egui 为即时模式且不支持双向文字，Slint 满足这些要求但采用 GPL、署名或商业许可，wgpu API 受 `unstable` feature 限制，Masonry 最接近保留式需求但标记为实验性。主要风险是需要实现通常由工具包提供的控件、输入法和无障碍功能，而二维渲染器的 README 仍将字形缓存标记为实验性。

## 1. 工具包

| 工具包 | 版本（日期） | 许可证 | 渲染器 | 可绘制至宿主拥有的 wgpu 目标 | WASM | 模式 |
|---|---|---|---|---|---|---|
| egui + egui-wgpu | 0.38.0 (2026-12-01) | MIT OR Apache-2.0 | 自有多边形细分器，wgpu ^30 | 是：`Renderer::render(&mut RenderPass<'static>, ..)` V[3] | 是 V[4] | 即时模式 |
| vello（计算） | 0.12.1 (2026-12-07) | Apache-2.0 OR MIT | wgpu ^30、计算着色器 | 仅渲染器 | 仅 WebGPU（需要计算通道）V[7] | 不适用 |
| vello_gpu（原 vello_hybrid） | 0.5.0 (2026-12-07) | Apache-2.0 OR MIT | CPU 条带 + GPU 光栅化，wgpu ^30 或 WebGL2 | 是：`render(scene, resources, encoder, RenderTarget { view, .. })` V[8] | 是，包含 WebGL2 V[8] | 不适用 |
| Masonry / Xilem | 0.5.0 (2026-12-03) | Apache-2.0 | `imaging` 0.0.2 -> Vello，wgpu ^30 | 由宿主驱动的 `RenderRoot`：接收事件，`redraw()` 返回绘制计划与 AccessKit 更新 V[10]，`imaging_wgpu` 以应用拥有的纹理为目标 V[11] | 未有文档（U） | 保留模式 |
| GPUI | 0.2.2 (2025-10-22) | Apache-2.0 | 自有渲染器，Zed 源码树中有 `gpui_wgpu`、`gpui_web`，未发布于 crates.io V[12] | 未找到 API（U） | gpui-kit README 声称支持 wasm32 V[12] | 混合模式 |
| iced | 0.14.0 (2025-12-07) | MIT | iced_wgpu，wgpu ^27（master 为 30） | 是：[iced examples/integration](https://github.com/iced-rs/iced/tree/master/examples/integration) V[13] | 列出 Web V[13] | Elm，每条消息重建视图 |
| Slint | 1.19.1 (2026-11-24) | GPL-3.0 / 署名免版税（不含嵌入式）/ 商业许可 V[14] | FemtoVG、Skia、Vello、软件渲染 | 是：`unstable-wgpu-30/31` feature 下的 `SkiaWGPU30Renderer::render_to_texture()` V[14] | 是 V[14] | 保留模式 |
| Makepad | 1.0.0 (2025-05-13)，仓库活跃 | MIT OR Apache-2.0 | 自有平台层，无 wgpu 依赖 V[15] | 否 | 是 V[15] | 保留模式 + DSL |
| Blitz / dioxus-native | 0.3.0-beta.6 / 0.8.0-alpha.4 (2026-11-27) | MIT OR Apache-2.0 | anyrender -> vello、vello_gpu、vello_cpu、Skia | `wgpu_texture` 示例：在文档中嵌入宿主纹理 V[16] | 有 `wasm_hello` 示例，状态 U | 保留式 DOM |
| Freya | 0.5.4 (2026-11-22) | MIT | Skia | 未找到（U） | U | 保留模式 |
| Floem | 0.2.0 (2024-11-14)，最近提交 2026-09-24 | MIT | vger、vello、Skia、tiny-skia V[17] | 未找到（U） | U | 保留模式 |

- egui 文本：从 0.34.0 起使用 skrifa + vello_cpu 光栅化，从 0.35.0 起使用 harfrust 塑形，从 0.37.0 起经 Fontique 加载系统字体并支持彩色 emoji V[2]。BiDi issue #1016 及 Parley PR #5784 仍未关闭 V[5]。其 README 将布局列为即时模式的主要开销 V[4]。
- Vello：README 目前将计算版 `vello` crate 标记为实验性，将其置于上游 research 目录。vello_gpu “旨在成为生产环境的主要 GPU 渲染器”，比 vello_cpu “成熟度略低”，字形缓存为实验功能，蒙版层会发生 panic V[6][8]。
- Zed 之外的 GPUI：gpui-component 0.12.0（2026-11-30）固定依赖 `gpui-pre`，该包为 Zed 源码树快照，由非 Zed 所有者的账户发布 V[1][12]。
- Slint：采用 `.slint` 标记语言，运行时可通过 `slint-interpreter` 加载 V[1]。
- 其他：vizia 0.4.0（Skia）、tessera-ui 4.0.0（wgpu ^30）、bevy_ui 0.20.1（taffy ^0.14、parley ^0.11）。
- 实际嵌入案例：Rerun 0.45（通过 `egui_wgpu::CallbackTrait` 在 egui 中绘制 re_renderer V[23]）、bevy_egui 0.43.1（`render_egui_to_image` 将 egui 放在网格上 V[24]）；Slint 自有的 `bevy-hosts-slint-gpu` 示例，通过射线转发输入 V[14]；Vello 在 bevy_vello 0.15.0 中。iced 和 Blitz 仅找到示例，Masonry、GPUI、Makepad、Freya、Floem 未找到案例。
- wgpu 耦合：各主版本发布日期为 26（2025-07-10）、27（2025-10-01）、28（2025-12-18）、29（2026-03-19）、30（2026-07-01）、31（2026-12-04）。egui-wgpu、vello、vello_gpu、glyphon、masonry_winit 和 re_renderer 需要 ^30，iced_wgpu 0.14 需要 ^27。宿主的 wgpu 版本由 UI 依赖中更新最慢的一项决定。

## 2. 文本技术栈

- 共用组件：两种技术栈均通过 HarfRust 0.16.2（移植自 HarfBuzz 15.2.0，不含 Graphite）执行文本塑形，通过 skrifa / read-fonts 解析字体 V[18][19][21]。rustybuzz 已归档 V[21]。
- Parley 0.14.0（2026-12-02）：Fontique（枚举、后备字体）、HarfRust、Skrifa、ICU4X（双向文本、分段），支持布局、选择、编辑。0.14 在换行处重新塑形并应用 UAX #9 L1，不支持断字连字符 V[18]。Masonry（^0.12）、Blitz（^0.13）及 bevy_text（^0.11）均在使用，Bevy 已移除 cosmic-text 依赖。光栅化由渲染器完成（Vello 的 `glifo` 0.6.0 为实验性 V[9]）。
- cosmic-text 0.19.0（2026-04-22）：HarfRust 塑形、swash 光栅化器、fontdb 字体加载、自有双向文本布局及后备字体功能，完整功能仅适用于 Linux、macOS、Windows V[19]。glyphon、iced（fork）、`gpui_wgpu`、bevy_rich_text3d 均在使用。
- glyphon 0.12.0（2026-07-09）：cosmic-text + etagere 图集，在现有渲染通道中绘制，wgpu ^30 V[20]。
- swash 0.2.10（2026-07-17）是 cosmic-text 的光栅化器。fontdue 0.9.5（2026-10-19）无塑形功能，仅一位维护者 V[22]。
- 中日韩及复杂文字：两个方案均通过 HarfRust 支持。WASM：浏览器无法直接访问系统字体，需要随程序打包或获取字体（推断）。Web 上的 egui 0.37 通过离屏画布光栅化缺失字形 V[2]。

## 3. 大规模世界空间文字

- Cesium：画布字形 -> `bitmap-sdf` -> 纹理图集，字形 48 px，半径 8 V[25]。
- deck.gl `TextLayer`：通过 `characterSet` 构建图集，默认 64 px，可选 TinySDF 实现 SDF。`CollisionFilterExtension` 每帧在 GPU 上解决碰撞 V[26]。
- MapLibre GL JS：`CollisionIndex` 构建于屏幕空间的 `GridIndex` 上（单元 25 px），依次测试并放入符号 V[27]。
- Rerun：三维视图的标签为每帧在 CPU 上布局的 egui 图形（`create_labels` 返回 `Vec<egui::Shape>`）。消除拥挤仅有一个启发式方法：可见标签超过五个时折叠多行标签 V[23]。
- Bevy：世界空间 UI PR #21812 尚未合并，bevy_rich_text3d 0.8.1 在光栅图集上构建逐字形四边形网格 V[24]。
- xeokit：在画布上覆盖 HTML 元素 V[35]。未检查其他 CAD 查看器。
- Rust MSDF：fdsm 0.8.0（2025-10-02，纯 Rust，MIT），配合 fdsm-skrifa 0.2.0（2026-03-06）使用。msdfgen 0.2.1（2023-01-17）和 kaku 0.1.1（2024-07-26，wgpu 0.20）长期未更新。
- Slug：美国专利 10,373,352 于 2026-03-17 起进入公有领域，并提供 MIT 许可的参考着色器 V[28]。找到的 Rust crate（sluggrs_skylines、wgpu-font-renderer）近期下载量均不足 2,500，未评估。
- 推断：像素大小固定的标签按设备分辨率光栅化，普通覆盖率图集即可使标签在任意相机距离保持清晰。采用世界单位指定大小的文字才需要 SDF、MSDF 或曲线渲染。
- 未找到针对任一 Rust 工具包同时绘制数千标签的基准测试。

## 4. 布局

taffy 0.16.1（2026-11-30，MIT）实现 CSS Block、Flexbox 和 Grid，每个节点具有独立布局缓存，`mark_dirty` 使节点及其祖先的缓存失效 V[29]。Servo、Blitz、Bevy、Slint、Floem 和 GPUI 均在使用 V[29]，各自固定不同版本（bevy_ui ^0.14、gpui =0.9.0、blitz-dom ^0.16）。替代方案包括 morphorm 0.10.0（2026-12-01）、yoga 绑定 0.5.0（2025-01-16）、clay-layout 0.4.0（2025-06-03）。stretch 于 2019 年停止更新。对于 (d)，绑定值若未改变节点尺寸，则只需重绘，无需调用 `mark_dirty`。

## 5. 实时图表

- egui_plot 0.39.0（2026-12-01）：即时模式，输出 egui 图形 V[30]。
- plotters 0.3.7（2024-09-08），最近提交于 2026-04-13。
- charming 0.6.0（2025-06-17）：封装 Apache ECharts，需要 JS 引擎（deno_core）或浏览器 V[30]，无法绘制到 wgpu 渲染通道。
- crates.io 关键词搜索未发现仍在维护的 GPU 折线或热图 crate（初步搜索，U）。
- Rerun：一个像素对应两个或更多时间单位时在 CPU 上聚合数据。桶宽为一个物理像素并锚定在时间轴上，因此平移时桶的位置不发生移动。聚合策略包括 Average、Min、Max、MinMax、MinMaxAverage，通过 egui_plot 绘制 V[23]。输出规模由图表宽度决定，与历史长度无关。

## 6. HTML / WebView 浮层

- wry 0.58.2：`build_as_child` 仅支持 macOS、Windows 和 Linux X11。[wry examples/wgpu.rs](https://github.com/tauri-apps/wry/blob/dev/examples/wgpu.rs) 在 wgpu surface 上方放置透明子 WebView，在 Wayland 上会 panic V[31]。
- egui 0.38 的 `EmbeddedView` 配合 egui_webview 0.1.0（原生 CEF，Web 上 iframe）：视图位于透明 egui surface 的开孔下方或上方，后者使弹出层缺少阴影 V[2]。gpui-fast 文档描述了同样的逐平台合成方式 V[12]。
- 世界空间面板需要离屏渲染：cef-rs 158.1.0 有 `osr` 示例，servo 0.8.0（2026-11-07）具有 `OffscreenRenderingContext` V[31]。Blitz 在进程内渲染 HTML/CSS，无 JS V[16]。
- 开销：第二套输入、焦点和输入法路径，逐平台合成，无法与场景深度测试，以及 CEF 的体积。未找到延迟测量。
- 浏览器中 DOM 浮层可用于屏幕空间 UI，但无法置于三维四边形上。

## 7. 窗口、输入、无障碍

- winit：稳定版 0.30.13（2026-03-02），0.31 自 2025-11-16 起处于 beta（2026-10-24 为 beta.4）V[32]。0.31 拆分为 winit-core 和各平台 crate，增加统一指针事件（`PointerKind`、`FingerId`、触控笔）、`request_ime_update`、`Ime::DeleteSurrounding`、`ImeHints` 及 `can_create_surfaces` V[32]。egui-winit、masonry_winit 和 accesskit_winit 面向 0.30，dioxus-native 固定为 `=0.31.0-beta.4`，iced master 使用 git fork V[13]。
- 多窗口：iced 提供 `multi_window` 示例 V[13]，egui viewports（M）。
- AccessKit 0.25.2（2026-10-25）：提供 Windows UIA、macOS、Unix AT-SPI、Android 和 iOS 适配器，未列出 Web 适配器。推送模型只需要稳定的节点 ID V[33]。accesskit_winit 0.34.3 针对 winit ^0.30.5。
- WebGPU：Chromium 在 Windows、macOS、ChromeOS 上自 113+ 支持，Android 上自 121+ 支持，Linux 仅支持 Intel Gen12+（144）及 Wayland 上的 NVIDIA（147）。Firefox 在 Windows 上为 141，Apple silicon macOS 上为 145/147，Linux 仅 Nightly。Safari 26 V[34]。vello_gpu 的 WebGL2 后端填补二维绘制的兼容性空白 V[8]。

## 8. 参考框架：gpui 和 rune

项目负责人指定了两个 Rust UI 框架供 `dt-ui` 和事件系统参考：gpui（Zed 的 UI 框架）和 rune（Anomaly）。两者均在 GPU 上自行绘制 UI，且均未被引入为依赖。本节记录两者在事件、状态和测试方面的机制，以及本项目采用的设计。依据是对两者源代码的阅读 [36, 37]，具体 Git 修订版本未能获取。

| 关注点 | gpui | rune | 本项目采用 |
| --- | --- | --- | --- |
| 组件间事件 | 在实现 `EventEmitter<E>` 的实体上调用 `cx.emit(event)`，通过 `cx.subscribe(&entity, ...)` 注册回调（gpui app/context.rs）。 | `.on_press(\|s: &mut S\| ..)` 等处理器修改应用状态，下次提交再次执行视图函数。 | 每个查看器有一个事件总线（`dt_data::Bus`），按事件类型模式注册 Rust 钩子，加上文档的声明式规则（D23）。 |
| 事件执行时机 | 处理器中发送的事件变为 `pending_effects` 内的 `Effect::Emit` 条目。`App::flush_effects` 在处理器返回后循环排空条目（gpui app.rs）。 | 处理器在帧间排队并应用。 | `Bus::dispatch` 为队列中事件执行钩子，钩子发出的新事件进入同一队列，在同次调用执行，每次调用设定处理上限以防钩子循环卡住一帧。 |
| 取消订阅 | 丢弃 `Subscription` 时取消回调（gpui subscription.rs）。 | 不适用，处理器属于元素并随元素销毁。 | `Bus::on` 返回 `HookId`，通过 `Bus::off` 移除。无需 drop guard，钩子通常与查看器生命周期相同。 |
| 每帧变化的值 | 未单独处理，`cx.notify()` 触发视图重绘。 | `Live<T>` 将滚动、缩放和仪表值直接绑定到元素属性，无需重新运行视图。`Tracked<T>` 和 `Selector<T>` 按读取版本缓存派生值。 | 面板和绑定读取信号存储，将面板解析后的内容行与上一帧比较，发生变化时才重绘。组件写入的值也进入同一存储，其他面板或绑定可以像读取外部信号一样读取它们。 |
| 无头检查 | 通过模拟平台运行测试模式。 | 每个应用可无头运行。`--snap` 输出 PNG，`--tree` 将元素树及布局后的矩形导出为 JSON，供代理和测试使用。 | `dt-viewer --shots` 在每张 PNG 旁输出 `<shot>-ui.json`（`dt_ui::Ui::tree`）：包含每个面板的键、矩形及内容行文字，所以 `live-check` 无需读取像素就能检查内容和位置。 |

未采用的设计包括 gpui 带类型事件的实体和上下文模型（孪生事件是还要传到进程外的数据，采用带 CloudEvents 名称的 JSON），以及 rune 的 Taffy 布局和弹簧动画（调研时面板只有标题和内容行列表，由手写布局实现）。

## 建议

自主构建轻量保留式 UI 层。

```mermaid
graph TD
  SF["场景文件或 Rust 构建器"] --> T["带数据绑定的保留式 UI 节点树"]
  D["实时数据 10-60 Hz"] --> T
  IN["winit 事件及射线命中"] --> T
  T -->|"尺寸变化：mark_dirty"| LY["taffy 布局"]
  T -->|"值变化：只重绘"| P["绘制器 trait"]
  LY --> P
  TX["parley 文本布局"] --> P
  P --> VG["vello_gpu 后端"]
  VG --> SC["交换链视图"]
  VG --> RT["三维通道中四边形上的离屏纹理"]
  T --> AK["AccessKit 树更新"]
  LB["三维渲染器标签通道：实例化字形四边形、图集、网格消除拥挤"] --> SC
```

- 理由：(f) 已经要求框架保存保留式节点树，剩下的选择是如何布局、塑形、绘制。taffy、parley、AccessKit 和 winit 0.30 都是有独立用户的库。vello_gpu 接收宿主的 `TextureView`，满足 (c)，还具有满足 (e) 的 WebGL2 路径。
- 成本：需编写控件（按钮、切换开关、滑块、下拉菜单、滚动及虚拟列表、表格、基于 parley 编辑功能的文本输入）、焦点与键盘导航、输入法接入、AccessKit 树、主题、带每像素 min/max 降采样的图表图元和标签通道。原调研作者估计（无来源）首套可用控件需 4 至 6 工程师月，之后还需维护。
- egui：用于同一渲染通道内的检查器。作为核心 UI 层，其设计无法满足 (d) 和 (f)，且缺少 BiDi。
- Slint：现成方案中最符合需求，但框架用途受其许可证及 `unstable` wgpu API 限制。
- Masonry：同样使用 parley、AccessKit、Vello，具备宿主驱动的 `RenderRoot`。待其取消实验性标记且 `imaging` 超过 0.0.x 后再评估。
- 主要风险：工作范围及 vello_gpu 的成熟度（0.5.0、实验性字形缓存、不支持的功能会 panic）。缓解方式：使绘制器 trait 的接口尽量小，以便替换后端，并通过标签使用的同一个字形图集通道绘制 UI 文本。

## 待解决问题

- 同时可见多少标签，每帧消除拥挤的预算是多少？
- 场景内面板采用透视映射四边形，还是与屏幕平行的公告板？公告板无需绘制至纹理。
- 是否需要 BiDi / RTL 文本？
- 框架用户是否能接受 GPL 或商业许可？这决定 Slint 是否仍可作为候选方案。
- 浏览器目标是否必须覆盖 Linux 和 Firefox（WebGL2 回退），还是 Chromium 和 Safari 的 WebGPU 即可？
- 场景文件中 UI 的描述形式是否遵循 CSS flex 和 grid，以便映射到 taffy 及 DOM 浮层？
- 未找到 vello_gpu 在 4K 分辨率下绘制仪表盘内容的已发布帧耗时数据。
- 未验证：Masonry、Xilem 和 Blitz 在 wasm 上的运行情况，Slint 在 Web 上的 wgpu 纹理路径，GPUI、Freya 和 Floem 嵌入情况，WebView 浮层延迟，xeokit 之外的 CAD 查看器，以及 egui 绘制仪表盘规模 UI 的逐帧开销。

## 来源

1. https://crates.io/api/v1/crates/{name} , https://crates.io/api/v1/crates/{name}/{version}/dependencies , https://crates.io/api/v1/crates/{name}/owners
2. https://github.com/emilk/egui/blob/main/CHANGELOG.md
3. https://github.com/emilk/egui/blob/main/crates/egui-wgpu/src/renderer.rs
4. https://github.com/emilk/egui/blob/main/README.md
5. https://github.com/emilk/egui/issues/1016 , https://github.com/emilk/egui/pull/5784
6. https://github.com/linebender/vello/blob/main/README.md
7. https://github.com/linebender/vello/blob/main/ARCHITECTURE.md
8. https://github.com/linebender/vello/blob/main/vello_gpu/README.md , https://github.com/linebender/vello/blob/main/vello_gpu/CHANGELOG.md , https://github.com/linebender/vello/blob/main/vello_gpu/src/render/wgpu/mod.rs
9. https://github.com/linebender/vello/blob/main/glifo/README.md
10. https://github.com/linebender/xilem/blob/main/README.md , https://github.com/linebender/xilem/blob/main/masonry/README.md , https://github.com/linebender/xilem/blob/main/masonry_core/src/app/render_root.rs
11. https://github.com/forest-rs/imaging/blob/main/README.md
12. https://github.com/zed-industries/zed/blob/main/crates/gpui/README.md , https://github.com/zed-industries/zed/tree/main/crates , https://github.com/longbridge/gpui-kit/blob/main/README.md , https://github.com/longbridge/gpui-fast/blob/main/README.md
13. https://github.com/iced-rs/iced/blob/master/CHANGELOG.md , https://github.com/iced-rs/iced/blob/master/Cargo.toml , https://github.com/iced-rs/iced/tree/master/examples , https://github.com/iced-rs/iced/blob/master/README.md
14. https://github.com/slint-ui/slint/blob/master/LICENSE.md , https://github.com/slint-ui/slint/blob/master/api/rs/slint/Cargo.toml , https://github.com/slint-ui/slint/blob/master/api/rs/slint/lib.rs , https://github.com/slint-ui/slint/blob/master/examples/bevy/bevy-hosts-slint-gpu/README.md , https://github.com/slint-ui/slint/blob/master/README.md
15. https://github.com/makepad/makepad/blob/main/README.md , https://github.com/makepad/makepad/blob/main/platform/Cargo.toml
16. https://github.com/DioxusLabs/blitz/blob/main/README.md , https://github.com/DioxusLabs/blitz/tree/main/examples , https://github.com/DioxusLabs/anyrender/blob/main/README.md
17. https://github.com/freya-rs/freya/blob/main/README.md , https://github.com/lapce/floem/blob/main/README.md
18. https://github.com/linebender/parley/blob/main/README.md , https://github.com/linebender/parley/blob/main/CHANGELOG.md
19. https://github.com/pop-os/cosmic-text/blob/main/README.md , https://github.com/pop-os/cosmic-text/blob/main/CHANGELOG.md
20. https://github.com/grovesNL/glyphon/blob/main/README.md
21. https://github.com/harfbuzz/harfrust/blob/main/README.md , https://github.com/harfbuzz/rustybuzz
22. https://github.com/mooman219/fontdue/blob/master/README.md
23. https://github.com/rerun-io/rerun/blob/main/crates/views/re_view_spatial/src/ui.rs , https://github.com/rerun-io/rerun/blob/main/crates/views/re_view_time_series/src/aggregation.rs , https://github.com/rerun-io/rerun/blob/main/crates/views/re_view_time_series/src/util.rs , https://github.com/rerun-io/rerun/blob/main/crates/viewer_support/re_viewer_context/src/gpu_bridge/re_renderer_callback.rs
24. https://github.com/bevyengine/bevy/pull/21812 , https://github.com/mintlu8/bevy_rich_text3d/blob/main/README.md , https://github.com/vladbat00/bevy_egui/blob/main/README.md
25. https://github.com/CesiumGS/cesium/blob/main/packages/engine/Source/Scene/LabelCollection.js , https://github.com/CesiumGS/cesium/blob/main/packages/engine/Source/Scene/SDFSettings.js
26. https://github.com/visgl/deck.gl/blob/master/docs/api-reference/layers/text-layer.md , https://github.com/visgl/deck.gl/blob/master/docs/api-reference/extensions/collision-filter-extension.md
27. https://github.com/maplibre/maplibre-gl-js/blob/main/src/symbol/collision_index.ts
28. https://terathon.com/blog/decade-slug.html
29. https://github.com/DioxusLabs/taffy/blob/main/README.md , https://github.com/DioxusLabs/taffy/blob/main/CHANGELOG.md , https://github.com/DioxusLabs/taffy/blob/main/src/tree/taffy_tree.rs
30. https://github.com/emilk/egui_plot/blob/main/README.md , https://github.com/emilk/egui_plot/blob/main/ECOSYSTEM.md , https://github.com/yuankunzhang/charming/blob/main/README.md
31. https://github.com/tauri-apps/wry/blob/dev/README.md , https://github.com/tauri-apps/wry/blob/dev/examples/wgpu.rs , https://github.com/tauri-apps/cef-rs/tree/dev/examples , https://github.com/servo/servo/blob/main/components/shared/paint/rendering_context.rs
32. https://github.com/rust-windowing/winit/blob/master/winit/src/changelog/v0.31.md , https://github.com/rust-windowing/winit/releases
33. https://github.com/AccessKit/accesskit/blob/main/README.md
34. https://github.com/gpuweb/gpuweb/wiki/Implementation-Status
35. https://github.com/xeokit/xeokit-sdk/blob/master/src/plugins/AnnotationsPlugin/AnnotationsPlugin.js
36. https://github.com/zed-industries/gpui/blob/main/crates/gpui/src/app.rs , https://github.com/zed-industries/gpui/blob/main/crates/gpui/src/app/context.rs , https://github.com/zed-industries/gpui/blob/main/crates/gpui/src/subscription.rs
37. https://github.com/anomalyco/rune/blob/dev/ARCHITECTURE.md , https://github.com/anomalyco/rune/blob/dev/crates/rune/README.md
