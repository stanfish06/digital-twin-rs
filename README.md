# digital-twin-rs

English | [简体中文](README.zh.md)

A Rust framework for digital twin UIs with GPU-driven rendering, live signal bindings, interactive 3D parts, declarative panels and GPU particle simulation. Embed the viewer in a web app as a `<digital-twin>` element or React component, or query the part model and render PNG snapshots through the runtime API.

<table width="100%">
  <tr>
    <th>Factory with live signals</th>
    <th>Sci-fi command deck</th>
  </tr>
  <tr>
    <td width="50%"><img src="./docs/images/factory-live.jpg" width="100%" /></td>
    <td width="50%"><img src="./docs/images/scifi-hud.jpg" width="100%" /></td>
  </tr>
  <tr>
    <th>Parabolic launch HUD</th>
    <th>Embedded in a web page</th>
  </tr>
  <tr>
    <td width="50%"><img src="./docs/images/launch-hud.jpg" width="100%" /></td>
    <td width="50%"><img src="./docs/images/web-embed.jpg" width="100%" /></td>
  </tr>
  <tr>
    <th>GPU airflow and thermal plumes</th>
    <th>Subsystem snapshot from the API</th>
  </tr>
  <tr>
    <td width="50%"><img src="./docs/images/particles-airflow.jpg" width="100%" /></td>
    <td width="50%"><img src="./docs/images/snapshot-line.jpg" width="100%" /></td>
  </tr>
</table>

---

### Installation

Build from source on Linux x86_64 (Vulkan) or macOS Apple silicon (Metal). The packages are currently workspace-local. See the [development guide](docs/development.md) for setup, including Windows and WSL2 considerations.

```sh
git clone git@github.com:stanfish06/digital-twin-rs.git
cd digital-twin-rs
make viewer
```

After `make web-embed`, in a web app using the built packages, serve the generated scene and a document such as `crates/dt-runtime/documents/factory.json` at the URLs below:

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

From another program, walk the part model and take a PNG of a subsystem with the rest of the hall faded:

```sh
make runtime RENDER=1
```

In a second terminal:

```sh
curl -s 'http://127.0.0.1:8320/v1/model/nodes?root=line/3&depth=1'
curl -so line.png -d '{"root": "line/3", "others": "fade"}' http://127.0.0.1:8320/v1/snapshots
```

### Development

- [Linux setup (Vulkan)](./docs/development.md#linux-x86_64)
- [macOS setup (Metal)](./docs/development.md#macos-apple-silicon)
- [Windows / WSL2](./docs/development.md#windows)
- [Manual setup without Nix](./docs/development.md#without-nix)
- [Viewer, runtime and web commands](./docs/development.md)
- [Architecture](./docs/architecture.md)
- [Design decisions](./docs/design.md)
- [Testing standard](./docs/testing.md)
- [Build plan](./docs/plan.md)
