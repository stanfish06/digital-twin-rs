# crates/dt-ui

Panels drawn over the 3D view: a title and rows, laid out with parley, painted with vello into one texture per panel, placed next to a world point or at a screen corner, and hit-tested. Read `docs/architecture.md` (UI) and records D10 and D24 in `docs/design.md`.

## Layout

- `src/lib.rs`: `Ui` (`show`, `hide`, `retain`, `paint`, `place`, `drawn`, `hit`, `tree`), `Content` and `Row`, `Anchor` and `Corner`, `Style`, `place_world`.
- `fonts/`: Geist Regular and SemiBold (OFL, `fonts/OFL.txt`), compiled in so the browser build needs no font files.

## Rules

- No dependency on `dt-renderer` or `dt-data` (`docs/plan.md` (Parallel work)). The viewer turns `dt_data::PanelView` into `Content` and `Drawn` into `dt_renderer::Overlay`.
- Panel textures are `rgba8unorm` with straight alpha and sRGB-encoded values, as vello writes them; the renderer's overlay shader converts them. Keep both sides in step.
- `paint` repaints only panels whose content changed; call `show` every frame with the current content and it costs a comparison.
- `place` takes the renderer's `view_proj` (reverse-Z, clip depth 0 to 1). `hit` uses the placement of the last `place`.
- `tree` is the JSON the viewer writes next to screenshots; `scripts/check-panels.ts` reads its `key`, `rect` and `content` fields.
