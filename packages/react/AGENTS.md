# packages/react

`<DigitalTwin>` (`@digital-twin-rs/react`): a React component over the `<digital-twin>` element from `packages/web`. Read record D30 in `docs/design.md` and `packages/web/AGENTS.md`.

## Layout

- `packages/react/package.json` and `packages/react/tsconfig.json`: workspace dependency on the web package, React peer dependency, build and declaration settings.
- `src/index.tsx`: the component. Props map to element attributes; `document` and `signals` are loaded and written when they change by reference; `onEvent`, `onReady` and `onError` subscribe to the element's DOM events; `scenes` is set before `document`; `loading` goes into the element's `loading` slot; the ref is the element.

## Rules

- Keep behavior in the element; this package only maps props and events, so plain pages and React apps behave the same.
