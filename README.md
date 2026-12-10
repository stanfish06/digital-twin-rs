# digital-twin-rs

A Rust framework for digital twin UIs: a GPU-driven WebGPU renderer, live signals bound to part colors and outlines, declarative HUD and in-scene panels, and part events, running natively and in the browser. Web apps embed it as a `<digital-twin>` element or a React component and feed it signals or connect it to a runtime.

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
</table>

---

### Installation

There are no published packages yet; build from source on Linux x86_64 with Nix, a Vulkan GPU, and Node with pnpm for the web packages. macOS and Windows are not set up.

```sh
git clone git@github.com:stanfish06/digital-twin-rs.git
cd digital-twin-rs
make viewer        # native viewer on the generated factory scene
make embed-dev     # web example on http://127.0.0.1:5173 (open with dt-browser)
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

### Development

- [Development setup, commands and checks](./docs/development.md)
- [Architecture](./docs/architecture.md)
- [Design decisions](./docs/design.md)
- [Testing standard](./docs/testing.md)
- [Build plan](./docs/plan.md)
