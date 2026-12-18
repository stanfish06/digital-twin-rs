# digital-twin-rs

A Rust framework for digital twin UIs: a GPU-driven WebGPU renderer, live signals bound to part colors and outlines, declarative HUD and in-scene panels, part events and GPU particle simulation, running natively and in the browser. Web apps embed it as a `<digital-twin>` element or a React component, and external programs read the part model and take PNG snapshots of the twin or one subsystem from the runtime's REST API.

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

There are no published packages yet. Build from source with Nix on Linux x86_64 (Vulkan) or macOS on Apple silicon (Metal), plus Node and pnpm for the web packages. `dt-browser` and the Chromium checks are Linux-only, and Windows is not set up.

```sh
git clone git@github.com:stanfish06/digital-twin-rs.git
cd digital-twin-rs
make viewer            # native viewer on the generated factory scene
make particles-viewer  # GPU airflow and thermal plume simulation over the factory
make embed-dev         # web example on http://127.0.0.1:5173 (open with dt-browser)
```

In a web app, after `make web-embed`:

```html
<digital-twin scene="/scenes/factory.bin"></digital-twin>
<script type="module">
  import "@digital-twin-rs/web";
  const twin = document.querySelector("digital-twin");
  twin.load(myDocument);                       // bindings, panels, rules
  twin.write({ "line/motor/0/temp": 71.5 });   // signal values
  twin.on("dt.part.click", (e) => console.log(e.data));
</script>
```

From another program, walk the part model and take a PNG of a subsystem with the rest of the hall faded:

```sh
make runtime RENDER=1
curl -s 'http://127.0.0.1:8320/v1/model/nodes?root=line/3&depth=1'
curl -so line.png -d '{"root": "line/3", "others": "fade"}' http://127.0.0.1:8320/v1/snapshots
```

### Development

- [Development setup, commands and checks](./docs/development.md)
- [Architecture](./docs/architecture.md)
- [Design decisions](./docs/design.md)
- [Testing standard](./docs/testing.md)
- [Build plan](./docs/plan.md)
