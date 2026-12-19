# Plan

English | [简体中文](plan.zh.md)

The original roadmap splits work into tracks and specifies their delivery order. Crate names and milestones below describe the intended end state; the implemented workspace is listed in [architecture](architecture.md). `architecture.md` (Workspace) defines the crates named here, and `testing.md` (Measurement gates) defines the gates.

## Parallel work

Team size is not fixed, so the plan has to work for one person and for many. Three rules make that possible.

1. **Contracts first.** The contracts in `architecture.md` (Contracts) carry every dependency between tracks. They are written and reviewed in stage 0, before the tracks start, and each later change is a versioned change.
2. **Each track tests alone.** Every track has a fixture that stands in for the others, so nobody waits for an integration build.
3. **One integration point.** `dt-renderer`, `dt-ui`, `dt-sim` and `dt-data` never depend on each other, and only `dt-app` joins them. Optional modules sit behind Cargo features, so an unfinished track does not block a release.

| Track | Crates | Stand-alone fixture |
|---|---|---|
| Renderer | `dt-renderer` | Generated scenes, offscreen frames, golden images, frame-time capture |
| Assets | `dt-io`, `dt-convert` | Sample source files, a pack validator, round-trip tests |
| Data and API | `dt-data`, `dt-api` | Signal generator, recorded signal files, headless runtime, protocol tests against the OpenAPI document |
| UI | `dt-ui` | Widget gallery drawn to a texture, golden images |
| Simulation | `dt-sim` | Offscreen solver runs checked against analytic cases (still water stays still, mass is conserved) |
| Adapters | `dt-adapters` | Local MQTT broker, OPC UA simulator server |
| Browser | `dt-web` | A recorded server session replayed to the client |

## Build order

Stage 0 is shared and comes first. After it, every track can start. Each slice is a working build that is demonstrated and reviewed before the next slice starts.

```mermaid
flowchart LR
  S0["Stage 0: gate G1, contracts, workspace skeleton, CI"]
  S0 --> R1["Renderer core"] --> R2["Point and splat passes"] --> R3["Field display passes"]
  S0 --> A1["glTF to pack, streaming"] --> A2["STEP, IGES, IFC conversion, COPC, splat readers"]
  S0 --> D1["Store, bindings, events, API, MQTT"] --> D2["OPC UA, Sparkplug B, Modbus, commands"]
  S0 --> U1["UI tree, widgets, labels"]
  S0 --> M1["Fields, scheduler, solvers"]
  R1 --> SL1["Slice 1: model colored by live signals, pick events out"]
  A1 --> SL1
  D1 --> SL1
  SL1 --> SL2["Slice 2: dashboard, labels, scene file"]
  U1 --> SL2
  SL2 --> SL3["Slice 3: browser client"]
  R2 --> SL4["Slice 4: CAD, scans and splats in one scene"]
  A2 --> SL4
  SL3 --> SL4
  R3 --> SL5["Slice 5: wind and water driven by signals"]
  M1 --> SL5
  SL4 --> SL5
  D2 --> SL6["Slice 6: industrial protocols and commands"]
  SL3 --> SL6
```

One person follows the critical path: stage 0, renderer core, glTF to pack, data and API (slice 1), UI (slice 2), browser (slice 3), then slices 4 to 6 in any order. More people start all five tracks after stage 0 and meet at the slices.
