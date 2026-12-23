# Development

English | [简体中文](development.zh.md)

How to set up the toolchain, run the viewer, the runtime and the web embedding, and run the checks. `make help` lists every target; `docs/testing.md` says what each check verifies.

## Toolchain

The Nix flake pins Rust and its wasm32 target through `rust-toolchain.toml`, the matching wasm-bindgen CLI, Deno, GNU Make and lefthook. For the Nix setup, install [Nix](https://nixos.org/download/) with flakes enabled, Git, [Node.js](https://nodejs.org/) and [pnpm](https://pnpm.io/installation) on the host. Vite requires Node 20.19.x or newer within Node 20, or Node 22.12.0 or later; Node 26.5.0 and pnpm 12.28.0 were used for the current checks. A manual toolchain is also supported through the Makefile’s `RUN=` override (see [Without Nix](#without-nix)). The Make targets enter the flake shell automatically; enter it explicitly for individual commands or use direnv.

| Host | Native GPU backend | Browser workflow |
| --- | --- | --- |
| Linux x86_64 | Vulkan | Chromium via `dt-browser`; automated GPU and embedding checks |
| macOS Apple silicon | Metal | Build the web packages and open the Vite example with a WebGPU-capable browser |
| Windows | Native setup pending | WSL2 can be used to explore the Linux toolchain; GPU checks require separate validation |

Clone the repository and enter the shell on either supported host:

```sh
git clone git@github.com:stanfish06/digital-twin-rs.git
cd digital-twin-rs
nix develop
lefthook install
make help
```

### Linux (x86_64)

Install a Vulkan-capable GPU driver on the host and use an X11 or Wayland desktop for the headed Chromium and viewer checks. The flake supplies the Vulkan loader, validation layers, `vulkaninfo`, windowing libraries and `dt-browser`. On NixOS the shell automatically selects RADV if the AMD ICD is installed at the configured path.

```sh
make doctor
make check
make viewer
```

Run `make viewer-web` for the wasm viewer, or start the embedding example with `make embed-dev` and open `dt-browser http://127.0.0.1:5173` in another shell inside the flake. Use the native and browser checks in [Testing](testing.md) for graphics changes.

### macOS (Apple silicon)

Install the Xcode Command Line Tools with `xcode-select --install` before entering the flake. The `aarch64-darwin` shell builds the native and wasm crates; wgpu uses Metal for native rendering. Use these commands to inspect the toolchain and verify the native build:

```sh
rustc --version
cargo --version
wasm-bindgen --version
make check
make viewer
make viewer-shots
make snapshot-check
```

`make doctor` also probes Chromium and Vulkan, which the macOS shell does not supply; its `dt-browser` opens the installed Google Chrome on Metal, or the executable in `DT_CHROMIUM`. Use the version commands above on this host. `make embed-dev` builds and serves the web example; open http://127.0.0.1:5173 in a WebGPU-capable browser. Scripted browser shots such as `make styles-check-web` run through `dt-browser`; `make embed-test` uses the installed Google Chrome.

### Windows

The flake exports only the Linux x86_64 and Apple silicon shells, and the Makefile uses POSIX commands and scripts. There is currently no native Windows build procedure or verified Windows GPU test environment.

For development on an x86_64 Windows host, [install WSL2](https://learn.microsoft.com/windows/wsl/install) with a Linux distribution, then install Git, Node and pnpm inside that distribution. Choose the Nix or manual setup. Clone into its Linux filesystem and follow the Linux setup above for the Rust and TypeScript checks. WSL2 Vulkan and WebGPU behavior depends on the host driver and WSL graphics stack; the native and browser GPU checks have not been validated there. Use a supported Linux or macOS host for those checks.

### Without Nix

Use this path on a machine where Nix is unavailable. Install the same toolchain and platform libraries directly:

- Git, GNU Make, [Rustup](https://rustup.rs/), a C/C++ compiler and pkg-config.
- Node.js, pnpm, [Deno](https://deno.com/) and jq.
- On Linux, the host Vulkan GPU driver and loader, X11/Wayland runtime libraries, and Wayland and xkbcommon development headers. Install Chromium and Vulkan tools for browser and GPU checks.
- On macOS, Xcode Command Line Tools (Metal and the system SDK). Homebrew can supply GNU Make, pkg-config and jq.

For example, the Linux system packages on Debian/Ubuntu are:

```sh
sudo apt update
sudo apt install git build-essential pkg-config jq \
  libwayland-dev libxkbcommon-dev libx11-dev libxcursor-dev libxi-dev libxrandr-dev \
  libvulkan1 vulkan-tools vulkan-validationlayers
```

Install the Vulkan ICD for the host GPU (for example, Mesa Vulkan drivers for AMD/Intel or the vendor's NVIDIA driver) and Chromium from your distribution. On Linux, confirm that `vulkaninfo --summary` identifies your hardware GPU. On macOS, if using Homebrew:

```sh
xcode-select --install
brew install git make pkg-config jq
```

If Homebrew GNU Make is available as `gmake`, substitute it for `make` below.

From the repository root, Rustup picks the Rust version, components and wasm target in `rust-toolchain.toml`. Install the wasm-bindgen CLI at the exact version in the workspace Cargo manifest and lockfile (currently 0.2.130):

```sh
rustup show
rustc --version
cargo install --locked wasm-bindgen-cli --version 0.2.130
wasm-bindgen --version
node --version
pnpm --version
deno --version
```

Pass an empty `RUN` to Make so the recipes call the tools on `PATH` directly. Use this override with any target from the rest of the guide:

```sh
make RUN= check
make RUN= viewer
make RUN= web-embed
make RUN= embed-dev
make docs
```

The installed lefthook configuration invokes Nix for Rust checks. On a manual setup, run `make check` with the empty `RUN=` override before committing. Install AgentDoc separately as described below.

For automated browser runs on Linux, the `g1-serve` binary launches a command named `dt-browser` and passes a separate profile as `DT_BROWSER_PROFILE`. Create a local executable named dt-browser on your PATH with the same flags as flake.nix. Replace chromium with the executable used by your distribution if needed:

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

Verify the native viewer and the browser workflow with the same Make targets. The Playwright config accepts `DT_CHROMIUM` for the Chromium executable path:

```sh
make RUN= viewer-web-shots
DT_CHROMIUM="$(command -v chromium)" make RUN= embed-test
```

These browser automation targets use Vulkan flags on Linux. The macOS manual setup supports building the wasm packages and running the Vite example in a WebGPU-capable browser. The manual setup is derived from the project's flake and Makefile; complete GPU runs need to be verified on the target host.

### AgentDoc

Install [AgentDoc](https://github.com/stanfish06/AgentDoc) 0.2.0 or later with its Lean checker. On macOS or Linux, install Bun and elan first, then build from its checkout using its installer:

```sh
git clone https://github.com/stanfish06/AgentDoc.git
cd AgentDoc
scripts/install.sh
agentdoc --version
```

Ensure the installer’s bin directory (by default ~/.local/bin) is on `PATH`. Return to the digital-twin-rs root and run `make docs`. This checks the English and Chinese documents, links, decision records, source pointers and formal claims, and the module reading budgets. The claim checker verifies Horn-clause obligations and conclusions and checks that source anchors still exist; behavioral correctness is covered by the executable checks.

## Viewer

`dt-viewer` renders the generated factory scene (`crates/dt-scenegen`).

```sh
make viewer                 # window; 1 to 5 jump to views, d debug views, l shadows, [ ] exposure
make viewer-shots           # every named view to shots/native
make viewer-web             # the same viewer in Chromium
make env-assets             # optional HDR environments; then ARGS="--hdr assets/env/brick_factory_01.hdr"
```

## Runtime and live data

`dt-runtime` serves a document (bindings, panels, rules, scene overlays) and relays signals and events over WebSocket.

```sh
make runtime                                     # factory.json on ws://127.0.0.1:8320/v1/stream
make signal-gen                                  # synthetic factory signals
make viewer ARGS="--connect ws://127.0.0.1:8320/v1/stream"
make events                                      # UI events the viewer sends
```

`DOCUMENT=crates/dt-runtime/documents/launch.json` with `ARGS="--mode launch"` on `signal-gen` runs the launch HUD instead.

`make runtime` also serves the part model of the `VIEW_PARTS` factory, the scene the viewers draw by default (D33):

```sh
curl -s http://127.0.0.1:8320/v1/model                                       # totals, root groups, generation
curl -s 'http://127.0.0.1:8320/v1/model/nodes?limit=1000'                    # first page of a walk of the whole twin
curl -s 'http://127.0.0.1:8320/v1/model/nodes?root=line/0&depth=1'           # a line and its stations
curl -s 'http://127.0.0.1:8320/v1/model/nodes?root=line/0/robot/0&fields=pose,signals'
curl -s http://127.0.0.1:8320/v1/model/meshes                                # meshes with counts; one as GLB:
curl -so mesh.glb http://127.0.0.1:8320/v1/model/meshes/bolt_m10x30
make model-check                                                              # scripted check and walk speed
```

`make runtime RENDER=1` also renders PNG snapshots of that factory on the GPU (D34). The response headers carry the camera used (`x-dt-camera`), the subject's pixel rectangle (`x-dt-subject`) and the signal epoch (`x-dt-epoch`):

```sh
curl -s http://127.0.0.1:8320/v1/snapshots                                   # status and named views
curl -so closeup.png -X POST -d '{"view": "closeup", "overlays": true}' http://127.0.0.1:8320/v1/snapshots
curl -so robot.png -D - -X POST -d '{"root": "line/0/robot/0", "others": "hide", "fit": {"yaw": 150, "pitch": 20}}' http://127.0.0.1:8320/v1/snapshots
curl -so line.png -X POST -d '{"root": "line/0", "others": "fade", "width": 1920, "height": 1080}' http://127.0.0.1:8320/v1/snapshots
make snapshot-check                                                           # scripted check and shot times
```

## Particle simulation

`documents/particles.json` runs the `dt-sim` airflow and thermal plume solver over the factory (D17): 65,536 particles deflected around equipment, with probes feeding HUD gauges and charts.

```sh
make particles-viewer     # runtime, signal-gen --mode particles and the native viewer
make particles-check      # four views with timed frames to shots/particles-native
```

## Point clouds

`documents/scan.json` places a laser-scanned room and a lidar stadium in the factory (D45). `make scan-viewer` downloads and converts them on the first run (77 MB).

```sh
make scan-viewer                          # runtime and native viewer with the two scans
make hall-viewer                          # a hall scanned with 100 million points, beside the factory
make scan-convert SRC=path/to/cloud.e57   # .e57, .las, .laz or .ply to .dtscan, beside the source
```

To show your own scan, put the file under `assets/scans/` (or pass the viewer `--scans DIR`) and name it in a document:

```json
"scans": [{
  "id": "hall", "source": "hall/ground-floor.dtscan",
  "at": [102.0, 68.5, 0.0], "pivot": [1.8, 0.25, -1.0], "yaw": 90.0,
  "color": "rgb", "obstacle": true,
  "visible": { "signal": "local/scan/hidden", "scale": -1.0, "offset": 1.0 }
}]
```

`pivot` is the source point that lands on `at`; a georeferenced scan needs one near its middle. `color` is `rgb`, `intensity`, `height`, `class` or `solid`. The native viewer reads the source formats directly, thinned to 20M points; the browser needs the `.dtscan` file under `target/web/scans/`.

A `.dtscan` file can be larger than memory: the viewer reads the parts that the camera needs (D8). It takes 23 bytes a point, and converting a cloud of over 12M points takes 25 bytes a point more on disk for as long as it runs. A web server that hosts it has to answer HTTP range requests; `python3 -m http.server` does not. `make hall-viewer` first simulates a laser scanner in the generated factory and converts its cloud: 2 minutes, 2.5 GB in `assets/scans/hall`, or less with `HALL_POINTS=10000000`.

## Trained splats

`documents/splat.json` places a photographed seashell twice (D9). `make splat-viewer` downloads it on the first run (4 MB) and opens it.

A document names splat files under `splats`. The browser and the native viewer both read them as they are, from the same folders as scans:

```json
"splats": [{
  "id": "pump", "source": "pump/trained.ply", "up": "-y",
  "at": [102.0, 68.5, 1.35], "yaw": 90.0, "scale": 1.2, "obstacle": true
}]
```

The formats are `.ply` as trainers write it, `.spz`, and `.glb` with `KHR_gaussian_splatting` (no compressed extensions). SPZ and glTF have `"up": "y"`; PLY files from trainers mostly stand upright with `"-y"`. `scale` is meters per file unit, which photos alone do not give.

## Live layers

A program, such as an AI agent, draws in a running twin by sending shapes to the runtime (D41). `make layers-viewer` shows a scripted agent at work: click a shape and it answers. With that or `make runtime` running, send your own:

```sh
curl -X PUT http://127.0.0.1:8320/v1/layers/plan -H 'content-type: application/json' -d '{ "shapes": [
  { "id": "zone", "form": { "box": { "size": [2, 2, 1.5] } }, "at": [102.5, 71, 0.8], "color": "#FF453A", "opacity": 0.2 },
  { "id": "route", "form": { "tube": { "points": [[0, 0, 0], [2, 1, 0], [4, 0, 0]], "radius": 0.05, "smooth": true, "arrow": true } },
    "at": [100, 71, 0.3], "color": "#0072BD" }
] }'
curl http://127.0.0.1:8320/v1/layers:schema        # every form and field, for an agent's tool definition
curl -X DELETE http://127.0.0.1:8320/v1/layers/plan
```

`PATCH` with `{ "set": [...], "remove": ["zone"] }` changes single shapes. For motion, send `{ "type": "layer", "change": { "layer": "plan", "set": [...] } }` over `/v1/stream`, where `dt.layer.click` events arrive too. A color can follow signals: `"values": { "of": [{ "signal": "line/temp" }], "range": [20, 90] }`.

## Site maps

A `map` node in a panel shows a `.glb` mesh of the whole site (D46). `make map-viewer` opens one of the generated factory, `make site-viewer` a photographed one ("Site minier d'Arenberg" by nicolas-lissarrague, Zenodo 10235021, CC BY 4.0). Drag turns the map, right drag moves it, the wheel zooms and a click flies the main camera there.

```json
{ "map": "map/factory.glb", "width": 480, "height": 330, "from": { "yaw": -115, "pitch": 42 },
  "places": [
    { "name": "Line 0", "nodes": "Line 0", "signal": "line/0/state",
      "colors": { "thresholds": [[0.5, "#9A9EA3"], [1.5, "#77AC30"]], "else": "#FF453A" },
      "do": [{ "open": "line" }] },
    { "name": "Gate", "area": { "at": [12, 40], "size": [8, 5], "yaw": 0 } }
  ] }
```

`nodes` is the name of nodes in the file; `area` is a rectangle on the ground in world meters, for files without a node per building. Without `at`, `pivot`, `yaw` and `scale` the file is in world coordinates; `"fly": false` keeps the main camera where it is. Files lie in the folder of the scans: `--scans` natively, `target/web/scans/` for the browser viewer, and the `assets` attribute of `<digital-twin>`. Draco and meshopt compression and KTX2 images are not read.

## Agents

An agent searches and reads the running twin over MCP (D43). Start `make runtime`, then connect one, for example Claude Code:

```sh
claude mcp add --transport http twin http://127.0.0.1:8320/mcp
```

It gets the tools `twin_find` and `twin_read`. Clients with the Skills extension also load the `twin-use` skill; others see its files as resources. The same calls work without MCP:

```sh
curl -s -X POST -H 'accept: text/plain' http://127.0.0.1:8320/v1/model:read     # overview of the twin
curl -s -X POST -H 'accept: text/plain' http://127.0.0.1:8320/v1/model:find \
  -d '{"family": "motor", "signal": {"path": "temp", "above": 80}, "sort": "highest", "limit": 5}'
make find-check                                                              # scripted check, time and size of each call
```

The skill is in `crates/dt-api/skills/twin-use` and is compiled into the runtime.

### Agents of the twin

`packages/agent` is the SDK for agents that run by themselves next to the runtime (D44). An agent wakes on a condition, looks at its part of the twin, draws in its own layer and reports:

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

With `run: async ({ twin, wakes }) => "report"` in place of `model` and `instructions`, the agent is plain code. `examples/agent` has both versions of a supervisor for line 0:

```sh
make agent-demo            # viewer; machine 2 fails after 5 s, then another every 90 s
make agent-demo CLAUDE=1   # the same with Claude, which costs money on each wake, click and question
make agent-shots           # the first failure as an image, shots/agent/machine.png
make agent-check           # scripted check, no model
```

Click a mark in the viewer, or type a question and Enter in the terminal; the answer appears in the terminal.

## Web embedding

`packages/web` is the `<digital-twin>` element and `packages/react` the React component; `docs/architecture.md` (Web embedding) lists their API.

```sh
make web-embed     # build the wasm module, the packages and the example's scene
make embed-dev     # example app on http://127.0.0.1:5173; open with dt-browser on Linux or a WebGPU-capable browser on macOS
make webgl-check   # every named view with WebGPU and with WebGL2, compared pixel by pixel
```

Pages: `/` (plain HTML fed by the page), `/react.html` (React), `/runtime.html?runtime=ws://...` (fed by a runtime). `?backend=webgl` or `?backend=webgpu` forces one graphics API on any of them; `make viewer-web ARGS="--backend webgl"` does the same for the viewer.

## Checks

```sh
make check         # rustfmt, clippy, oxfmt, oxlint, unit tests; run before each commit
make docs          # agentdoc: structure, mirrors, claims, code pointers, route budgets
make live-check    # runtime, signals, native viewer: click, panels, overlays (live-check-web in Chromium)
make hud-check     # launch HUD widgets and frame and paint budgets (hud-check-web in Chromium)
make scan-check    # scans in the factory: occlusion, picked point, particles, budgets (scan-check-web in Chromium)
make hall-check    # a scan of 100 million points: the same, load times and share of the file read (hall-check-web in Chromium)
make splat-check   # trained splats: pixels against a CPU rendering, picks, particles, budgets (splat-check-web in Chromium)
make layers-check  # shapes from a scripted agent: pixels against a ray tracer, click and answer, snapshot (layers-check-web in Chromium)
make map-check     # site map in a panel: colors by signal, click and flight, redraws, budgets (map-check-web in Chromium)
make styles-check  # panel looks: colors, contrast, dither cells, budgets (styles-check-web in Chromium)
make styles-page   # render the panel images of docs/design-panel-styles.html again
make embed-test    # Playwright tests of the element and React component in Chromium
```

Screenshots and UI trees from the checks go to `shots/`. Browser targets need Chromium/Vulkan on Linux or Google Chrome on macOS.
