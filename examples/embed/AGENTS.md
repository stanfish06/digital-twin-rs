# examples/embed

Vite app that embeds the twin next to page controls, and the Playwright tests for the embedding. Read `docs/testing.md` (Embedding checks) and records D30 and D38 in `docs/design.md`.

## Layout

- `examples/embed/package.json` and `examples/embed/vite.config.ts`: workspace packages and five Vite entry pages. `examples/embed/playwright.config.ts` sets the Chromium executable and GPU flags.
- `examples/embed/index.html`, `src/vanilla.ts`: plain-HTML page; the app feeds `src/document.json` and simulated plant data (`src/plant.ts`) and logs twin events.
- `examples/embed/react.html`, `src/react.tsx`: the same with `<DigitalTwin>`.
- `examples/embed/runtime.html`, `src/runtime.ts`: the element joined to a runtime (`?runtime=ws://...`).
- `examples/embed/site.html`, `src/site.ts`: a panel with a site map (D46), files from the `assets` folder; `tests/site.spec.ts` clicks and turns it.
- `examples/embed/scenes.html`, `src/scenes.ts`, `src/hall.json`, `src/line.json`: two scenes with transitions, the way back and the loading animations (D55); `tests/scenes.spec.ts`. The dev server holds a file back for `?delay=ms`.
- `tests/embed.spec.ts`: per page: renders, page write changes a panel value, a click reaches the page, app selection opens the part's panel, a page write turns a robot through the document's motions, no long task over 500 ms; the third page has no WebGPU and falls back to WebGL2. Then the fallback without an adapter and switching `backend`. `tests/runtime.spec.ts`: the runtime page (needs `DT_RUNTIME_URL`).
- `tests/see-through.spec.ts`: the slider that makes the machines' cabinets see-through, and clicks through them, with WebGPU and WebGL2 (D56).
- `public/scenes/factory.bin`, `public/scenes/line.bin`, `public/scans/map/factory.glb`: scene files (the hall, and line 2 of it) and site map written by `make web-embed` (gitignored).

## Rules

- Tests run in the nix Chromium with the `dt-browser` WebGPU flags (the installed Google Chrome on macOS), headed, one worker; run them through `make embed-test`, which also starts the runtime and signal generator.
- Read panel values through `panels()` (the UI tree), not from pixels; screenshots go to `shots/embed` for visual review.
