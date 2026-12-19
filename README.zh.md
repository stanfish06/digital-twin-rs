# digital-twin-rs

[English](README.md) | 简体中文

一个用于数字孪生 UI 的 Rust 框架，支持 GPU 驱动的渲染、实时信号绑定、可交互的三维部件、声明式面板和 GPU 粒子模拟。可以通过 `<digital-twin>` 元素或 React 组件将查看器嵌入 Web 应用，也可以通过运行时 API 查询部件模型并渲染 PNG 快照。

<table width="100%">
  <tr>
    <th>实时信号驱动的工厂</th>
    <th>科幻指挥舱</th>
  </tr>
  <tr>
    <td width="50%"><img src="./docs/images/factory-live.jpg" width="100%" /></td>
    <td width="50%"><img src="./docs/images/scifi-hud.jpg" width="100%" /></td>
  </tr>
  <tr>
    <th>抛物线发射轨迹 HUD</th>
    <th>嵌入网页的数字孪生</th>
  </tr>
  <tr>
    <td width="50%"><img src="./docs/images/launch-hud.jpg" width="100%" /></td>
    <td width="50%"><img src="./docs/images/web-embed.jpg" width="100%" /></td>
  </tr>
  <tr>
    <th>GPU 气流与热羽流模拟</th>
    <th>通过 API 生成子系统快照</th>
  </tr>
  <tr>
    <td width="50%"><img src="./docs/images/particles-airflow.jpg" width="100%" /></td>
    <td width="50%"><img src="./docs/images/snapshot-line.jpg" width="100%" /></td>
  </tr>
</table>

---

### 安装

在 Linux x86_64（Vulkan）或 macOS Apple silicon（Metal）上从源码构建。当前的包由工作空间本地提供。[开发指南](docs/development.zh.md)提供环境配置步骤，以及 Windows 和 WSL2 的相关说明。

```sh
git clone git@github.com:stanfish06/digital-twin-rs.git
cd digital-twin-rs
make viewer
```

执行 `make web-embed` 后，在使用已构建 Web 包的应用中，将生成的场景文件及文档（例如 `crates/dt-runtime/documents/factory.json`）部署到以下 URL：

```html
<digital-twin scene="/scenes/factory.bin" style="height: 480px"></digital-twin>
<script type="module">
  import "@digital-twin-rs/web";
  const twin = document.querySelector("digital-twin");
  twin.load(await fetch("/factory.json").then(r => r.json()));
  twin.write({ "line/motor/0/temp": 71.5 });
  twin.on("dt.part.click", (e) => console.log(e.data));
</script>
```

其他程序可以遍历部件模型，并生成突出显示子系统、淡化其余厂房区域的 PNG 快照：

```sh
make runtime RENDER=1
```

在另一终端执行：

```sh
curl -s 'http://127.0.0.1:8320/v1/model/nodes?root=line/3&depth=1'
curl -so line.png -d '{"root": "line/3", "others": "fade"}' http://127.0.0.1:8320/v1/snapshots
```

### 开发

- [Linux 环境配置（Vulkan）](./docs/development.zh.md#linux-x86_64)
- [macOS 环境配置（Metal）](./docs/development.zh.md#macos-apple-silicon)
- [Windows / WSL2](./docs/development.zh.md#windows)
- [不使用 Nix 的手动配置](./docs/development.zh.md#不使用-nix)
- [查看器、运行时与 Web 开发命令](./docs/development.zh.md)
- [架构](./docs/architecture.zh.md)
- [设计决策](./docs/design.zh.md)
- [测试规范](./docs/testing.zh.md)
- [构建计划](./docs/plan.zh.md)
