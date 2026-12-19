# Data and signal API: research findings

English | [简体中文](data-api.zh.md)

Markers: `[Vn]` verified against primary source n in [Sources](#sources); `[U]` unverified, origin inline; `[M]` memory, unchecked; `[D]` my derivation; `[B]` measured locally (section 5). Versions carry release dates.

## Answer

Split the API into a control plane and a data plane, and keep protocol adapters out of the renderer. Control plane: HTTP/JSON resources (nodes, assets, signal catalog, bindings, subscriptions, commands) described with OpenAPI 3.2; the scene file is the same model serialized. Data plane: Arrow IPC record batches in a protobuf envelope over WebSocket binary frames for native and browser; gRPC and an in-process Rust trait are native-only carriers. OPC UA, MQTT 5/Sparkplug B and Modbus adapters run only in the native runtime; the browser build is its client, because those protocols need raw TCP and gRPC-Web has no client streaming. In process: a dense-id struct-of-arrays latest-value table, a per-frame dirty list, opt-in history, and bindings as declarative mappings compiled to columnar kernels, with CEL as the escape hatch. Measured here: the kernel costs 0.6 ns per element, CEL 333 ns and Rhai 434 ns per evaluation.

## 1. How existing products model bindings

| Product | Data identity | Binding construct → target | Refresh; output |
|---|---|---|---|
| AWS IoT TwinMaker | entity → component → property; Lambda connectors [V1] | tag or model shader = (entityId, componentName, propertyName) + rule group; rule = comparison (JEXL syntax) → icon or hex color [V2][V3] | read-only viewers pick up scene changes every 30 s [V4]; data refresh rate not found |
| Azure Digital Twins 3D Scenes Studio (preview) | twin `$dtId` + property | element = `primaryTwinID` + mesh `objectIDs`; behavior visual = JavaScript expression + ranges (min inclusive, max exclusive) → color, icon, label; widgets: gauge, link, value, data history [V5][V6] | poll interval = max(10 s, 0.5 s × twins) [V7] |
| NVIDIA Omniverse | USD attribute written by a connector into a `.live` layer [V8] | OmniGraph Action Graph started by event nodes (On Tick, On Object Change), or push graph evaluated continuously [V9][V10] | live-session sync [V8] |
| Bentley iTwin.js 5.16.0 | Sensor Data REST: connection → device → sensor [V11] | `FeatureOverrideProvider` callback sets appearance per model > element > subcategory; decorators draw overlays [V12][V13] | app code |
| Grafana 13.3.2 | data frame: equal-length typed fields + labels [V14] | field overrides by matcher (name, regex, type); thresholds; value mappings (value, range, regex → text + color) [V15][V16][V17] | Live: channels on one WebSocket, JSON [V19]; canvas button → HTTP call [V18] |
| Rerun 0.45.0 | entity path + components; several timelines per row [V20][V21] | blueprint component mapping: a visualizer input reads any type-compatible component; latest-at and range queries [V22][V23] | stream; `selection_change` callback [V24] |
| Foxglove SDK 0.32.1 | topic + schema (Protobuf, JSON, FlatBuffers, ROS) [V25][V26] | panel settings with message paths and layout variables [V27] | stream; publish and service calls behind server capabilities [V28][V29] |
| ThingsBoard 4.4.1 | entity with attributes, time series, alarms [V30][V31] | SCADA symbol behaviors: Value (get attribute, time series, alarm status), Action (execute RPC, set attribute) [V32] | subscription [V32] |

Product versions are from GitHub releases [V41] and crates.io [V43].

Schema languages: DTDL Interfaces hold Telemetry, Property, Command, Relationship, Component; v3 targets Azure Digital Twins, v4 Azure IoT Operations [V33][V34]. 3D Tiles 1.1 (OGC 22-025r4, approved 2022-12-17) stores per-feature properties in column-based tables; the feature id is a usable join key [V35][V36][V37][D]. glTF lists `KHR_interactivity` as ratified [V38]; it defines behavior graphs [M] and was not evaluated.

Runtime scene edits: Rerun logs a `Clear` at an entity path, which affects latest-at queries only [V39]; Foxglove's `SceneUpdate` carries deletions + entities, replacing an entity whole when its id exists [V40].

Product maintenance: Omniverse's IoT samples repo is archived (last push 2024-09-05) [V41]. 3D Scenes Studio is still preview (page updated 2025-08-27) [V7]. TwinMaker is absent from the AWS maintenance list [V42]; a reseller page (innfactory.de) says it is closed to new customers [U]. No first-party Unity or Unreal binding schema found.

Recurring concepts [D]:

1. Data identity is independent of the scene: (entity, component, property), entity path, topic.
2. A scene-side selector names what changes: mesh ids, feature ids, an anchor, an SVG tag.
3. A binding = source reference + optional expression + mapping table (ranges, thresholds, value maps → color, icon, text) + target property.
4. Rules are groups reused across many elements, not per-object scripts.
5. The cloud twin products refresh on a scale of seconds (ADT polls at 10 s or slower); only Rerun, Foxglove and Grafana Live stream.
6. Output to external systems is a separate path the server enables explicitly.

## 2. Protocols and Rust crates

Versions, dates, licenses and download counts are from crates.io [V43]; repository activity from GitHub [V41].

| Protocol, role | Crate | Notes |
|---|---|---|
| OPC UA client/server: browse, monitored items, write, methods | async-opcua 0.19.0 (2026-07-18), MPL-2.0, pushed 2026-12-06 | `opc.tcp` only; OpenSSL; no PubSub implementation [V44]. `opcua` 0.12.0 (2024-01-01) is stale. `open62541` 0.12.1 (2026-10-22) binds the C library; no PubSub items [V45] |
| OPC UA PubSub: UADP over UDP, or JSON over MQTT [V46] | none established (zerodds-opcua-pubsub 1.0.0-rc.7, 121 recent downloads) | read the JSON mapping through MQTT [D] |
| MQTT 5: Receive Maximum flow control, shared subscriptions [V47] | rumqttc 0.25.1 (2025-11-21), Apache-2.0, `v5` module [V48] | repo pushed 2026-05-01; alternative paho-mqtt 0.14.0 (EPL-2.0, C wrapper) |
| Sparkplug B 3.0 (2022-10-21): topics `spBv1.0/group/type/node/[device]`, birth/death state, protobuf metrics with alias, timestamp, `is_null`; NCMD/DCMD commands [V49][V50] | srad 0.7.0 (2026-11-13), MIT OR Apache-2.0 | 10 stars; TCK report: host profile passes, one edge test times out [V51] |
| Modbus | tokio-modbus 0.17.0 (2025-10-22), MIT OR Apache-2.0 | |
| Kafka | rdkafka 0.40.0 (2026-11-21), MIT | wraps librdkafka |
| Zenoh; ROS 2 | zenoh 1.10.2 (2026-10-28), EPL-2.0 OR Apache-2.0; rclrs 0.8.0 (2026-09-23), Apache-2.0 | browsers reach Zenoh through a router WebSocket plugin [V52]; rmw_zenoh ships Tier-1 binaries [V53] |
| AAS, WoT TD, NGSI-LD: asset and interface descriptions | basyx-rs 0.2.1 (2023-06-05, 7 recent downloads); wot-td 0.6.2 (2024-11-22); ngsi-ld 2.1.0 (2026-11-12) | AAS API is OpenAPI V3.2 [V54][V55]; TD 1.1 is a Recommendation, TD 2.0 a first draft [V56][V57]; NGSI-LD is ETSI GS CIM 009 v1.9.1 [V58]. Catalog importers [D] |
| HTTP, WebSocket, gRPC | axum 0.8.9 (2026-04-14), tokio-tungstenite 0.30.0 (2026-07-11), tonic 0.14.9 (2026-10-29), all MIT | tonic moved to grpc/grpc-rust, master "preparing breaking changes" [V59]; connectrpc 0.9.1 (pre-1.0) also serves gRPC-Web [V60] |
| Arrow; MCAP | arrow-ipc, arrow-flight 60.2.0 (2026-11-21), Apache-2.0; mcap 0.26.0 (2026-10-19), MIT | |

## 3. Wire format and schema

- Rerun: gRPC. `WriteMessages` is client-streaming, `ReadMessages` server-streaming; each message is a protobuf `ArrowMsg` carrying an Arrow IPC schema + chunk [V61][V62]. The proxy buffer drops the oldest data at its memory limit [V61]. The browser viewer reads over gRPC-Web [V63][V64]; it is 32-bit Wasm, capped at 4 GiB, single-threaded [V65]. No first-party rationale for gRPC found.
- Foxglove: WebSocket. JSON text frames for control, binary frames with a 1-byte opcode for data; each channel advertises encoding and schema [V28]. Recording is MCAP; its channel ids are uint16, so 1M signals cannot each be a channel [V67][D].
- Browser limits: gRPC-Web has unary and server streaming only [V68], which rules out Arrow Flight `DoPut` [V69][D]. WebTransport: Chrome 97, Firefox 114, Safari 26.4 [V70]. `WebSocketStream` (backpressure) is Chrome-only [V71]. SSE is text-only, 6 connections per domain without HTTP/2 [V72]. WebGPU is absent from Firefox on Linux and limited to Intel Gen12+ GPUs in Chrome on Linux [V73].
- Contracts: OpenAPI 3.2.1 (2026-09-10) [V74]; AsyncAPI 3.1.0 [V75]; CloudEvents 1.0.2 with HTTP, MQTT, Kafka, webhook bindings [V76].

Rate arithmetic [D], sample = (u32 id, i64 time, f64 value) = 20 bytes: 1M signals × 1 Hz = 20 MB/s; 10k × 1 kHz = 200 MB/s, LAN-only; 1M × 1 kHz = 20 GB/s, outside any single-viewer design. Subscriptions need a signal filter and a maximum rate, with conflation at the sender.

## 4. In-process data model

- Rerun chunk: Arrow table with a row-id column, one column per timeline and per component, micro-batched per entity [V77]. Its docs say one Points3D with 10,000 points is much cheaper than 10,000 one-point entities [V66], so 1M signals should not be 1M entities [D].
- Bevy ECS 0.20.1: components store added and changed ticks compared with the reader's last-run tick [V78]; finding changes still scans all components unless a dirty list is kept [D].
- reactive_graph 0.2.16: signals, memos, effects with run-time dependency tracking; its docs say it trades raw update speed for fewer effect runs [V79]. Fits UI state, not 1M numeric cells [D].
- salsa 0.28.7: per-input changed-at revision, and backdating when a recomputed value is equal [V80]; suits derived signals [D].
- OPC UA DataValue = value + StatusCode + source and server timestamps [V81]: the quality and time model the store must hold.

Sizing [D]: a latest-value row (8-byte value, 8-byte time, quality byte, 4-byte change epoch) is 21 bytes, 21 MB for 1M signals. History differs: 60 s at 1 kHz for 10k signals, or 600 samples for each of 1M signals, is 7.2 GB at 12 bytes per sample, above the 4 GiB wasm32 cap [V65]. History must be opt-in per signal and kept at display resolution (min/max per pixel column). Per frame at 60 fps, 1M × 1 Hz gives 16.7k changed signals; 10k × 1 kHz gives 10k binding evaluations after conflation.

## 5. Binding expressions

Local measurement [B]: AMD Ryzen 7 255, one thread, rustc 1.95 release build, 2M evaluations, minimum of 5 runs, program compiled once, expression = unit conversion plus two thresholds (`v*1.8+32 > 176 ? 2 : (… > 140 ? 1 : 0)`). One expression on one machine: an order of magnitude only.

| Option | Version, license [V43] | Sandbox | Cost [B] | Evaluations in 1 ms |
|---|---|---|---|---|
| Declarative mapping as a columnar kernel (f32 → RGBA by thresholds) | own code | no user code | 0.6 ns | 1.6M |
| fasteval | 0.2.4 (2020-01-25), MIT; repo pushed 2023-11-10 [V41] | numeric only | 27 ns | 37k |
| cel | 0.16.1 (2026-11-24), MIT | not Turing-complete; cooperative interrupt and iteration budget [V82] | 333 ns | 3k |
| Rhai | 1.27.0 (2026-10-21), MIT OR Apache-2.0 | limits on operations, call depth, data size; AST walker, "2-3x slower than Python 3" [V83][V84] | 434 ns | 2.3k |

Excluded: evalexpr 14.0.0 (2026-11-21) is AGPL-3.0-only [V85]; jsonata-rs 0.3.9 calls itself incomplete and alpha [V86]. WASM plugins (wasmtime 51.0.1, extism 1.41.0) isolate memory and bound run time with fuel or epochs [V87][V88]; not measured. Wasmtime cannot run inside a browser tab [M]. `cel-interpreter` (same repository, last release 2025-07-23) is superseded by `cel` [V43][D].

## 6. Event export and write-back

- Delivery [D]: subscription streams are at-most-once and conflate high-rate types (hover, camera move); webhooks and MQTT QoS 1 are at-least-once and need an event id for de-duplication. Each subscriber gets a bounded queue with a per-type policy (conflate latest, or drop oldest and count), so the UI thread never blocks. Sinks must reconnect: Rerun's SDK does not after an established connection drops, and later data is lost [V89].
- Write-back facts: an OPC UA Write returns one status per node, may report success the device did not verify, and "Rollback is the responsibility of the Client" [V90]; writability is the `CurrentWrite` bit of AccessLevel [V91]. A Sparkplug host can command any edge-node or device metric [V49]; per-metric authorization is left to broker ACLs [M].
- Write-back rules [D]: adapters are read-only by default; a command resource lists writable signals with min, max, step and rate limit; each command carries caller role, nonce and expiry; the UI confirms before sending; success is reported only after the subscribed value reads back; every command is logged. A binding never writes.
- AuthN/Z: OPC UA sessions take username, X.509 or issued-token identities [V44]. Users and browsers: OIDC login and JWT bearer (openidconnect 4.1.0, jsonwebtoken 12.0.0) [V43], as in Rerun's viewer [V24], plus an Origin check on upgrade, as in Grafana Live [V19]. Services: mTLS (rustls 0.23.48) [V43]. Browser JavaScript cannot set WebSocket handshake headers [M], so the token travels in the first frame.

## Recommendation

```mermaid
flowchart LR
  PLC[PLC / broker] --> AD
  subgraph RT[Native runtime]
    AD[Adapters] --> ST[Signal store]
    CP[Control plane] --> SC[Scene + bindings]
    ST --> BK[Binding kernels]
    SC --> BK
    BK --> RN[Renderer + UI]
    RN --> EB[Event bus]
  end
  EXT[External systems] -- signal batches --> ST
  EXT -- REST --> CP
  EB -- WebSocket / webhook / MQTT --> EXT
  ST -- WebSocket --> BR[Browser build]
  BR -- events, commands --> EB
```

1. API shape. Control plane: REST on axum, OpenAPI 3.2, resources `nodes`, `assets`, `signals`, `bindings`, `subscriptions`, `commands`; models, clouds and splats are added, replaced or removed here by id. Data plane: WebSocket binary frames; protobuf envelope (subscribe, credit, batch, event, command) with Arrow IPC payloads (`signal_id: u32`, `time: i64 ns`, one value column per type, `quality: u8`), documented with AsyncAPI 3.1; tonic or a Rust trait carry the same messages natively. Events use CloudEvents 1.0.2 attribute names.
2. Signal store. A catalog assigns dense `u32` ids and holds path, type, unit, source, expected period. Latest table: struct-of-arrays value columns plus time, quality (good, uncertain, bad, stale) and change epoch. Adapters write into single-producer queues drained at frame start into the table and a dirty list. Ring-buffer history exists only for signals a chart or recorder subscribes to. Derived signals form a DAG evaluated with backdating. A timer per expected period marks silent signals stale.
3. Binding model. Binding = selector (node ids, tags, part-metadata query) + source path template (`line1/{part.asset_id}/temp`) + mapping (thresholds, value map, color scale, linear, format) + target (color, visibility, transform, text, series, gauge value, alarm state). Bindings are stored grouped by (mapping kind, target kind); kernels process the dirty subset and write per-instance GPU attribute ranges. A CEL expression compiles into a derived signal, so it runs once per source change, not once per bound part.
4. Adapters, in order: the push API itself; MQTT 5 with JSON and Sparkplug B decoding; OPC UA client with monitored items; Modbus TCP polling. Later: Kafka, Zenoh/ROS 2. AAS, WoT TD and DTDL become catalog importers.

Main risk: the industrial adapters rest on young crates (async-opcua 0.19 with OpenSSL and no PubSub; srad 0.7 with 10 stars and a timed-out TCK test; rumqtt last pushed 2026-05-01). Put adapters behind one trait and let them run out of process over the push API, so one can be replaced without touching the store. Second risk: the data plane is a custom protocol and needs an SDK per client language; Foxglove's WebSocket protocol and Rerun's gRPC service are the alternatives.

## Open questions

- Is 1 kHz needed on screen or only in recordings? It sets history size and conflation policy.
- Is write-back in the first release, or read-only?
- Which PLC families are in the first factory scene? Siemens S7 and EtherNet/IP were not researched.
- Must the browser build work without the native runtime (host page pushes signals through a JS API)?
- Should bindings import or export `KHR_interactivity` graphs?
- Not verified: wasm bundle size of cel and Arrow IPC; OPC UA sampling rates on real PLCs.

## Sources

1. https://docs.aws.amazon.com/iot-twinmaker/latest/guide/what-is-twinmaker.html
2. https://docs.aws.amazon.com/iot-twinmaker/latest/guide/scenes-editing-add-tags.html
3. https://docs.aws.amazon.com/iot-twinmaker/latest/guide/scenes-editing-add-color-widget.html
4. https://docs.aws.amazon.com/iot-twinmaker/latest/guide/dynamic-scenes.html
5. https://learn.microsoft.com/en-us/azure/digital-twins/how-to-use-3d-scenes-studio
6. https://github.com/microsoft/iot-cardboard-js/blob/main/schemas/3DScenesConfiguration/v1.0.0/3DScenesConfiguration.schema.json
7. https://learn.microsoft.com/en-us/azure/digital-twins/concepts-3d-scenes-studio
8. https://github.com/NVIDIA-Omniverse/iot-samples
9. https://docs.omniverse.nvidia.com/kit/docs/omni.graph.docs/latest/concepts/ActionGraph.html
10. https://docs.omniverse.nvidia.com/extensions/latest/ext_omnigraph.html
11. https://developer.bentley.com/apis/sensor-data/overview/
12. https://www.itwinjs.org/reference/core-common/rendering/featureoverrides/ and https://www.itwinjs.org/reference/core-frontend/views/featureoverrideprovider/
13. https://www.itwinjs.org/learning/frontend/viewdecorations/
14. https://grafana.com/developers/plugin-tools/key-concepts/data-frames
15. https://grafana.com/docs/grafana/latest/visualizations/panels-visualizations/configure-overrides/
16. https://grafana.com/docs/grafana/latest/visualizations/panels-visualizations/configure-thresholds/
17. https://grafana.com/docs/grafana/latest/visualizations/panels-visualizations/configure-value-mappings/
18. https://grafana.com/docs/grafana/latest/visualizations/panels-visualizations/visualizations/canvas/
19. https://grafana.com/docs/grafana/latest/setup-grafana/set-up-grafana-live/
20. https://rerun.com/docs/data-model/entity-component
21. https://rerun.com/docs/data-model/timelines
22. https://rerun.com/docs/data-model/latest-at
23. https://rerun.com/docs/visualize/component-mappings
24. https://rerun.com/docs/integrations/embed-web
25. https://github.com/foxglove/foxglove-sdk
26. https://docs.foxglove.dev/docs/getting-started/custom
27. https://docs.foxglove.dev/docs/visualization/variables
28. https://github.com/foxglove/ws-protocol/blob/main/docs/spec.md
29. https://docs.foxglove.dev/docs/sdk/websocket-server and https://docs.foxglove.dev/docs/visualization/panels/publish
30. https://thingsboard.io/docs/user-guide/digital-twins/entities/
31. https://thingsboard.io/docs/user-guide/digital-twins/time-series-data/
32. https://thingsboard.io/docs/user-guide/scada-symbol-dev/
33. https://github.com/Azure/opendigitaltwins-dtdl/blob/master/DTDL/v4/DTDL.v4.md
34. https://github.com/Azure/opendigitaltwins-dtdl
35. https://docs.ogc.org/cs/22-025r4/22-025r4.html
36. https://github.com/CesiumGS/3d-tiles/blob/main/specification/Metadata/README.adoc
37. https://github.com/CesiumGS/glTF/blob/3d-tiles-next/extensions/2.0/Vendor/EXT_structural_metadata/README.md
38. https://github.com/KhronosGroup/glTF/blob/main/extensions/README.md
39. https://rerun.com/docs/reference/types/archetypes/clear
40. https://docs.foxglove.dev/docs/sdk/schemas/scene-update
41. GitHub REST API, `https://api.github.com/repos/<owner>/<repo>` and `/releases/latest`: archived flag, last push, stars and release tags of the repositories and products named in the text
42. https://docs.aws.amazon.com/general/latest/gr/maintenance_services.html
43. crates.io API, `https://crates.io/api/v1/crates/<name>`: version, release date, license, recent downloads of every crate named in the text
44. https://github.com/FreeOpcUa/async-opcua/blob/master/docs/compatibility.md and the 0.19.0 source tree
45. https://docs.rs/open62541/latest/open62541/all.html
46. https://reference.opcfoundation.org/specs/OPC-10000-14/4
47. https://docs.oasis-open.org/mqtt/mqtt/v5.0/os/mqtt-v5.0-os.html
48. https://docs.rs/rumqttc/latest/rumqttc/v5/index.html
49. https://github.com/eclipse-sparkplug/sparkplug/blob/master/specification/src/main/asciidoc/chapters/Sparkplug_4_Topics.adoc
50. https://github.com/eclipse-sparkplug/sparkplug/blob/master/specification/src/main/asciidoc/chapters/Sparkplug_6_Payloads.adoc and https://sparkplug.eclipse.org/specification/
51. https://github.com/dpazj/srad and https://github.com/dpazj/srad/blob/master/tck/CONFORMANCE.md (the report labels itself AI-generated)
52. https://github.com/eclipse-zenoh/zenoh
53. https://github.com/ros2/rmw_zenoh
54. https://industrialdigitaltwin.org/en/content-hub/aasspecifications
55. https://github.com/admin-shell-io/aas-specs-api
56. https://www.w3.org/TR/wot-thing-description11/
57. https://www.w3.org/TR/wot-thing-description-2.0/
58. https://www.etsi.org/deliver/etsi_gs/CIM/001_099/009/
59. https://github.com/grpc/grpc-rust
60. https://github.com/connectrpc/connect-rust
61. https://github.com/rerun-io/rerun/blob/main/crates/store/re_protos/proto/rerun/v1alpha1/sdk_comms.proto
62. https://github.com/rerun-io/rerun/blob/main/crates/store/re_protos/proto/rerun/v1alpha1/log_msg.proto
63. https://rerun.com/docs/reference/grpc
64. https://github.com/rerun-io/rerun/blob/main/Cargo.toml
65. https://rerun.com/docs/getting-started/how-does-rerun-work
66. https://rerun.com/docs/visualize/performance
67. https://mcap.dev/spec
68. https://github.com/grpc/grpc-web
69. https://arrow.apache.org/docs/format/Flight.html
70. https://github.com/mdn/browser-compat-data/blob/main/api/WebTransport.json
71. https://github.com/mdn/browser-compat-data/blob/main/api/WebSocketStream.json
72. https://developer.mozilla.org/en-US/docs/Web/API/Server-sent_events/Using_server-sent_events
73. https://github.com/mdn/browser-compat-data/blob/main/api/GPU.json
74. https://spec.openapis.org/oas/latest.html
75. https://www.asyncapi.com/docs/reference/specification/v3.1.0
76. https://github.com/cloudevents/spec
77. https://rerun.com/docs/data-model/chunks
78. https://docs.rs/bevy_ecs/latest/bevy_ecs/change_detection/index.html
79. https://docs.rs/reactive_graph/latest/reactive_graph/
80. https://salsa-rs.github.io/salsa/reference/algorithm.html
81. https://reference.opcfoundation.org/specs/OPC-10000-4/7.11
82. https://github.com/cel-rust/cel-rust
83. https://rhai.rs/book/safety/index.html
84. https://rhai.rs/book/about/benchmarks.html
85. https://github.com/ISibboI/evalexpr
86. https://github.com/Stedi/jsonata-rs
87. https://docs.wasmtime.dev/examples-interrupting-wasm.html
88. https://github.com/extism/extism
89. https://rerun.com/docs/log/sinks-and-modes
90. https://reference.opcfoundation.org/specs/OPC-10000-4/5.11.4
91. https://reference.opcfoundation.org/specs/OPC-10000-3/8.57
