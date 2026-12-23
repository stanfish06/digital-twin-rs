# crates/dt-ui

Panels drawn over the 3D view: a tree of rows, columns, grids, stacks, arcs and widgets laid out with taffy and parley, painted with vello into one texture per panel, clipped to custom 2D silhouettes (with cached SDFs), placed next to a world point, on a 3D curved surface or at one of nine screen docks, animated and hit-tested. Read `docs/architecture.md` (UI) and records D10, D24, D26, D28, D29, D32 and D36 in `docs/design.md`.

## Layout

- `src/lib.rs`: `Ui` (`show`, `hide`, `retain`, `tick`, `paint`, `place`, `drawn`, `hit`, `tree`), `Content`, `Node` and `Kind`, `Look`, `Background` and `Glass`, `Anchor` and `Dock`, `Placed`, `Drawn`, `Spring`, `Fonts`, `place_world`.
- `src/dither.rs`: `Dither` (`Look.dither`), the 8x8 Bayer `threshold`, the cell image `brush` and `snapped_cell`.
- `src/device.rs`: `Device` and `Finish` (`Look.device`), painters of the instrument face: plate, screws, dial, needle, screens, LED bar, lamp, keys, seven-segment digits.
- `src/material.rs`: `Material` color roles from a seed (`Look.material`), `tone` for document colors.
- `src/shape.rs`: `Shape` (`Rect`, `Pill`, `Chamfer`, `Arch`, `Polygon`, `Path`), `ArchEdge`, `build_path`, `flatten_closed`, winding-number `contains`, and `R16Float` Euclidean `compute_sdf`.
- `src/surface.rs`: `Surface`, `SurfaceMode`, `SurfacePlacement`, shared curved/perspective projection (`screen_placement`, `world_placement`, `project_uv`) and triangle-grid inverse `unproject_uv` for hit testing.
- `src/widgets.rs`: the taffy tree built from `Node`s (intrinsic leaf sizes in `measure`), `paint` (silhouette background, clip, border, every leaf), the gauge, tape, chart, flat/parabolic timeline and SVG vector painters, `format_number`.
- `fonts/`: `crates/dt-ui/fonts/Geist-Regular.ttf`, `crates/dt-ui/fonts/Geist-SemiBold.ttf` and `crates/dt-ui/fonts/GeistMono-Medium.ttf` (OFL, `fonts/OFL.txt`), compiled in so the browser build needs no font files.

## Rules

- No dependency on `dt-renderer` or `dt-data` (`docs/plan.md` (Parallel work)). The viewer (`src/present.rs`) turns `dt_data::Node` into `Node` and `Drawn` into `dt_renderer::Overlay`.
- Panel textures are `rgba8unorm` with straight alpha and sRGB-encoded values, as vello writes them; the renderer's overlay shader converts them. Keep both sides in step.
- `paint` repaints only panels whose content or animated values changed; call `show` every frame with the current content and it costs a comparison. Call `tick` once a frame; it returns whether springs or fades still move.
- Leaves have fixed intrinsic sizes; there is no taffy measure callback. A new widget needs a `measure` arm and a painter arm.
- The texture is the box plus a glow margin: `Placed.rect` is the box (hit tests, `tree`), `Placed.texture` the drawn rect.
- `place` takes the renderer's `view_proj` (reverse-Z, clip depth 0 to 1). `hit` uses the placement of the last `place`.
- `tree` is the JSON the viewer writes next to screenshots; `scripts/check-panels.ts` and `scripts/check-hud.ts` read its `key`, `rect`, `title` and `body` fields.
- `dither::threshold` and `bayer` in `overlay.wgsl` are the same matrix; change both.
- `set_pointer` gives the button under the pointer its hover and press state; call it before `paint`.
- A `Kind::Map` leaf shows the texture given to `set_map`, with the names and camera mark of its `MapFace` painted over it. `map_size` is the pixel size to draw it at. `Hit::map` says which map and name is under the pointer.
- With `Look.glass` set, `paint` draws no background or border: the renderer draws the glass under the texture. `drawn` scales glass lengths to target pixels.
