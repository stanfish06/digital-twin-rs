# CAD ingest: product structure, metadata and stable part IDs

English | [简体中文](io-cad-ingest.zh.md)

Tags: **V[n]** = VERIFIED, I read source n in the Sources list. **U** = UNVERIFIED, origin stated ("mem" = my memory, unchecked).

## Answer

Convert CAD in a separate native CLI, never inside the runtime. The CLI reads STEP/IGES through OCCT 8.0.x (XCAF layer, behind a small purpose-built C++ shim), IFC through IfcConvert, and glTF/USD/FBX/OBJ through Rust crates. It writes one intermediate: glTF 2.0 with ratified extensions (KHR_mesh_quantization, EXT_meshopt_compression, EXT_mesh_gpu_instancing), a part index per vertex or instance, and a sidecar property table keyed by a stable part ID. A pack step turns that into the runtime streaming format, the only thing the desktop and browser runtimes load. Five of the seven production systems checked have this shape: offline converter, own optimized format, per-part IDs, separate property store. Two Rust gaps need own code: the existing OCCT bindings drop the product structure, and the `gltf` crate rejects files that require quantization. Main risk: STEP files carry no persistent part IDs in practice, so bindings on STEP-derived models depend on IDs the converter synthesizes.

## 1. Formats and what they carry

| Format | Current version | Geometry | Assembly, instancing | Properties, PMI, units | Open? |
|---|---|---|---|---|---|
| STEP AP203/214/242 | AP242 ed.4 = ISO 10303-242:2025 (2025-08) V[1]; ed.1 2014, ed.2 2020, ed.3 2022 V[2] | B-rep; AP242 adds tessellated V[20] | Product tree; shared product definitions act as instances V[20][22] | Names, colors, layers, GD&T, units V[20] | ISO text paid; free readers |
| IGES | 5.3, 1996 (U: Wikipedia via search); tools list 5.3 V[26] | Surfaces, wireframe (mem) | OCCT-based tools read colors and top-level names only V[26] | None usable | Open |
| JT | ISO 14306-4:2026 "Version 3" V[5]; Siemens format reference V10.6 V[6] | Tessellated LODs, optional XT B-rep V[6] | Product structure V[6] | Metadata, PMI V[6] | Spec open; JT Open Toolkit for fee-paying members V[6] |
| Parasolid x_t | Readers go up to v39 V[18] | B-rep | Limited (mem) | Attributes (mem) | Needs Parasolid or a commercial SDK; public format reference reported (U: Siemens community) |
| IFC | 2.3.0.1 (ISO/PAS 16739:2005), 4.0.2.1 (ISO 16739-1:2018), 4.3.2.0 (ISO 16739-1:2024) "Official"; IFC 5 in development V[7] | Swept, CSG, B-rep, tessellated (mem) | Spatial tree, mapped items (mem) | Property sets; GlobalId on every IfcRoot V[8] | Open |
| glTF 2.0 | see below | Triangles, lines, points | Node tree, EXT_mesh_gpu_instancing | extras, XMP | Open |
| OpenUSD | v26.11.1 (2026-10-21) V[11]; AOUSD Core Spec 1.0 announced 2025-12-17, 1.1 entering ISO process V[12] | Meshes, curves, points | Prim tree, references, instanceable prims V[33] | Arbitrary attributes | Open |
| 3D Tiles 1.1 | OGC 22-025r4, published 2023-01-12 V[13] | glTF tiles; b3dm/i3dm/pnts deprecated V[13] | Tile tree, implicit tiling V[13] | Metadata per tileset, tile, content, feature V[13] | Open |
| FBX, OBJ | FBX SDK proprietary (U: license not checked) | Meshes | FBX node tree; OBJ none (mem) | FBX user properties (mem) | Open readers exist |

glTF extensions V[9]: KHR_mesh_quantization, KHR_xmp_json_ld, EXT_mesh_gpu_instancing, EXT_meshopt_compression and KHR_gaussian_splatting are ratified. KHR_meshopt_compression is a Release Candidate. EXT_structural_metadata and EXT_mesh_features are "Draft", live in the CesiumGS fork, and Khronos PR #2151 has been open since 2022-04-25 V[10].

USD and CAD V[12]: the AOUSD Geometry Working Group charter includes "interoperability standards for CAD geometry data"; Geometry 1.0 was "expected later this year" (stated 2026-07-21); a BREP schema is in "limited internal release".

Vendor formats: SVF2 comes from Autodesk's Model Derivative cloud service V[14]. Stream Cache is "proprietary" V[17]. Bentley iMdl is "non-standard", read by MIT-licensed iTwin.js V[16]. XKT v10 has an open spec; tooling is AGPL-3.0 or commercial V[15].

## 2. Reading B-rep CAD from Rust

| Option | Version, activity | Findings |
|---|---|---|
| OCCT (C++) | 8.0.2 (2026-11-22); C++17; LGPL-2.1 plus exception V[20] | Reads AP214, AP203 "and some parts of AP242". Names, colors, layers, GD&T and assembly structure come only through STEPCAFControl_Reader (XCAF). Has a glTF writer (RWGltf_CafWriter). 8.0 adds BRepGraph with occurrence references and `Deduplicate`. CMake has Emscripten paths V[20] |
| opencascade-rs 0.3.0 (2026-08-24); occt-sys 7.8.1 | Last commit 2026-11-03 | `read_step` uses STEPControl_Reader; no STEPCAFControl or XCAFDoc binding, so tree, names and colors are lost. Pinned to OCCT 7.8; issue #237 "Support OCCT 8.x" open. Compiles OCCT via CMake by default V[19] |
| cadrum 0.9.3 (2026-12-04) | MIT wrapper, static OCCT 8.0.2 | build.rs downloads prebuilt OCCT from the author's GitHub releases. Targets `wasm32-unknown-unknown` via a wasi-sdk Docker image. `read_step` returns a flat `Vec<Solid>` V[21] |
| occt-wasm 8.5.0 (2026-12-07) | OCCT V8 via Emscripten | About 4.5 MB brotli; TypeScript API with "XCAF assemblies"; output LGPL-2.1-only V[21] |
| truck | Crates last published 2024-09-20; master active | Published truck-stepio has no assembly import; master has it through an unpublished `truck-assembly` crate. 34 open issues, e.g. "Fusion's STEP products fail to load" (#136) V[22] |
| ruststep 0.4.0 (2024-09-20) | Last commit 2025-03-19 | README: "DO NOT USE FOR PRODUCT" V[22] |
| Fornjot | Archived | README: "This project has been shut down" V[23] |
| step-io 0.4.0 (2026-11-26) | New | Pure-Rust STEP reader, "Experimental", no tessellator found V[25] |
| ifc-lite 33.0.0 (2026-12-07, MPL-2.0) | Very active | Rust core, runs as WASM; IFC2X3/4/4X3; own exact-arithmetic CSG kernel; exposes globalId. Three major versions in six days. The other Rust IFC crate, ifc_rs, stopped at 0.1.0-alpha.9 (2024-12-04) V[24] |

LGPL: the OCCT exception covers only header material compiled into object code V[20]. Static linking into a closed binary still falls under LGPL-2.1 relinking terms (my reading, not legal advice). A converter executable that links OCCT dynamically keeps this out of the runtime and the WASM build.

Converters outside Rust V[26]: IfcOpenShell 0.9.0.post1 (2026-10-15, LGPL-3.0); IfcConvert writes OBJ, DAE, GLB, STP, IGS, XML, SVG and names elements by GlobalId with `--use-element-guids`. web-ifc 0.81 (2026-11-23, MPL-2.0). Mayo v0.10.0 (2026-07-03, BSD-2): STEP, IGES 5.3, glTF, with a CLI. CAD Assistant: closed, free for commercial use; reads STEP assembly, names, colors, PMI. FreeCAD 26.3 (2026-12-03) and OCP 8.0.1.1 (2026-09-24, under cadquery) also wrap OCCT.

Commercial V[18][27]: HOOPS Exchange reads STEP AP203/214/242 ed.1-3, JT to 10.11, Parasolid to 39, IFC to 4.3, writes glTF and USD; fees not public. CAD Exchanger: first-year joining fee, annual maintenance, plus a per-end-user-machine distribution fee. Datakit: "No external licence", terms on request. Pixyz (now Unity Asset Transformer): SDK as floating licenses on a customer-run FlexNet server; plugin only with Unity Industry.

## 3. Rust crates for tessellated formats

| Crate | Version (date) | Note |
|---|---|---|
| gltf | 1.4.1 (2024-05-10) | Validation rejects `extensionsRequired` entries outside its list, which lacks KHR_mesh_quantization, EXT_meshopt_compression, EXT_mesh_gpu_instancing; issues #408 and #473 for these are open. `from_slice_without_validation` and raw extension JSON exist V[28] |
| goth-gltf | 0.3.2 (2026-09-23) | JSON structs for EXT_mesh_gpu_instancing and EXT_meshopt_compression; no buffer reading V[28] |
| openusd | 0.9.0 (2026-11-20) | Pure Rust. usda, usdc, usdz; composition with instancing; tracks AOUSD Core Spec 1.0.1 V[28] |
| tobj | 4.0.5 (2026-08-02) | OBJ V[28] |
| ufbx, fbxcel | 0.11.7 (2026-12-06), 0.9.0 (2022-10-29) | ufbx binds the C loader; fbxcel is stale V[28] |
| meshopt | 0.7.0 (2026-10-17) | Wraps meshoptimizer 1.3, the upstream latest. Simplification, meshlets, `clod_build` cluster LOD, codecs, tangents. Builds for wasm32 without cluster LOD V[28][29] |
| mikktspace, bevy_mikktspace | 0.3.0 (2022-02-12), 1.0.0 (2026-02-17) | V[28] |
| ktx2; basis-universal, basisu_c_sys | 0.5.0 (2026-04-19); 0.3.1 (2023-11-02), 0.9.1 (2026-09-21) | ktx2 parses the container only; upstream Basis is v2_50 (2026-08-03) V[28] |
| 3D Tiles | bevy_3d_tiles 0.6.0, ogc_3d_tiles 0.1.0 | Bevy-specific, or 29 downloads V[28] |

## 4. Production pipelines

| System | Converter | Runtime format | Part IDs | Property store |
|---|---|---|---|---|
| Autodesk APS V[14] | Model Derivative cloud, 70+ formats | SVF2, meshes shared within and across viewables | dbId per translation; externalId from source | SQLite entity-attribute-value database |
| HOOPS Visualize Web (Communicator) V[17] | HOOPS Converter, needs an Exchange license | Stream Cache via WebSocket server, or SCS files over HTTP | Node IDs 0..n fixed at authoring | Product-structure XML |
| NVIDIA Omniverse V[30] | HOOPS Exchange, JT Open Toolkit, ODA; separate process "to maintain stability"; 16-32 GB RAM advised | USD with references or instanceable references | Prim paths | USD attributes |
| Bentley iTwin V[16] | Connectors write an iModel | iMdl tiles generated on demand and cached; Mesh Export API emits 3D Tiles | 24-bit feature index per vertex | The iModel |
| xeokit V[15] | convert2xkt (IFC via web-ifc, "alpha"; GLB) | XKT v10: geometry reuse, quantized | Object IDs | Property sets in XKT |
| Cesium V[31] | Design Tiler (IFC, Revit, glTF); BIM/CAD Tiler with Database | 3D Tiles | Features | EXT_structural_metadata, or external database |
| Speckle V[32] | Connectors | JSON object graph | `applicationId` | The objects |

The pattern in the question holds for APS, HOOPS, iTwin, xeokit and Cesium's database tiler. Omniverse and Speckle keep properties in the scene graph. Cesium reports 100+ building models, 4 million objects and 800 million triangles through the Design Tiler V[31].

## 5. Scale handling for 1M parts

- Draw granularity: iTwin "does not render elements - it renders tiles". It merges elements per tile into as few meshes as possible; picking and per-element overrides use the per-vertex feature index and a lookup table in the vertex shader V[16]. EXT_mesh_features defines the same as `_FEATURE_ID_n` vertex attributes; EXT_mesh_gpu_instancing allows a custom `_ID` instance attribute V[9][10].
- Instancing detection: keep source instancing, then match geometry. Pixyz compares topology checksums and vertex positions at a set precision; its fast variant compares dimensions and polygon count (default 0.98) V[27].
- Tessellation tolerance: HOOPS and Omniverse presets use ChordHeightRatio 50 / 600 / 2000 / 5000 / 10000 with angle 40 / 40 / 40 / 30 / 20 degrees V[18][30]. OCCT BRepMesh takes linear deflection (absolute or relative) and angular deflection; doc example 0.01 and 0.5 rad V[20].
- LOD: meshopt simplification and cluster LOD V[28]. Pixyz warns that decimating below 10-20% of the triangles distorts geometry V[27].
- Small-part culling: iTwin omits elements smaller than the tile's chord tolerance V[16].
- Out-of-core: iTwin on-demand tiles, HOOPS streaming, 3D Tiles implicit tiling V[13][16][17].
- Size: quantization takes the spec's example vertex from 48 to 20 bytes V[9]. meshoptimizer: 1-1.2 bytes per triangle for indices, 2-4x on quantized vertices, 3-6 GB/s decode V[29]. My estimate for CAD (16-bit position, packed normal, 32-bit part index): 4-9 bytes per triangle. 1M parts at 2,000 triangles is 8-18 GB, so instancing and LOD are required.

## 6. Stable identity across re-exports

| Source | Stable | Not stable |
|---|---|---|
| STEP | UUIDs (`uuid_attribute`) per the CAx-IF Persistent IDs practice, written against AP242 ed.4: v1.0 2023-11-28, v1.8 2026-03-13; covers products, product versions, PMI, topology V[3][4] | `#n` instance names (mem: scoped to one file); names are free text |
| IFC | GlobalId, 128-bit GUID in 22 characters V[8] | STEP instance ids |
| APS | externalId (Revit UniqueId, AutoCAD handle) V[14] | dbId: "Even for a different version of the same model, the Object IDs could be different" V[14] |
| iTwin | FederationGuid; ExternalSourceAspect (Identifier, Kind, Scope, Version, Checksum) V[16] | |
| HOOPS | | Sequential node IDs: same across loads of one file V[17]; behavior across re-conversion not documented |
| USD | Prim path V[33] | Rename or reparent |
| Speckle | `applicationId` V[32] | `id`, a content hash |

iTwin's scheme is the one to copy: per part, store source identifier, kind, scope and checksum, and match on re-import.

## Recommendation

```mermaid
flowchart LR
  S[STEP, IGES] --> O[OCCT 8 XCAF shim]
  I[IFC] --> C[IfcConvert]
  T[glTF, USD, FBX, OBJ] --> R[Rust readers]
  O --> G[Intermediate: GLB + part index]
  C --> G
  R --> G
  G --> P[pack: instancing, LOD, chunks]
  G --> D[(Property table by part ID)]
  P --> K[Runtime pack]
  K --> N[Desktop runtime]
  K --> W[Browser runtime]
  D --> A[Data API bindings]
```

1. **Separate converter CLI, native only.** OCCT (LGPL, C++17, CMake) and conversion memory stay out of the library crates and the WASM build; a commercial SDK can replace OCCT later behind the same output. In-browser STEP import stays possible (cadrum, occt-wasm) at about 4.5 MB plus LGPL terms.
2. **Intermediate: glTF 2.0 plus ratified extensions plus sidecar.** GLB with quantized, meshopt-compressed buffers, instancing for repeated parts, a part index attribute, and a SQLite or Parquet property table. Not USD: no quantization or compression layer, CAD schema unreleased, Rust reader pre-1.0. Not EXT_structural_metadata as the main store: still Draft. A custom format only for the runtime pack.
3. **Kernel route first: OCCT 8.0.x through XCAF.** The shim walks the XCAF tree and emits tessellation, transforms, names, colors and occurrence paths; RWGltf_CafWriter output is a fast start. opencascade-rs and cadrum discard the tree.
4. **IFC:** IfcConvert to GLB with `--use-element-guids`; evaluate ifc-lite once its API settles.
5. **Tessellated inputs:** thin glTF loader on `gltf-json` types without validation plus `meshopt` decode; `openusd`, `ufbx`, `tobj` for the rest.
6. **Identity:** part ID = hash of the source ID if present, else occurrence path of product names plus sibling index; keep a geometry checksum for rebind reports.

**Main risk:** stable identity for STEP. Without ed.4 UUIDs from the exporting CAD system, IDs come from names and tree position, and a renamed or reordered assembly breaks bindings. Mitigation: a rebind report on every re-import and a user-editable mapping table. Second risk: OCCT time and memory on a 1M-part STEP assembly are unmeasured.

## Open questions

- Which CAD systems export AP242 ed.4 UUIDs? CAx-IF test suites cover it (U: search listing); no per-vendor results found.
- OCCT 8 read plus tessellation time and peak memory at 100k to 1M parts: no primary numbers found.
- Does `openusd` build for wasm32? Not checked.

## Sources

1. https://www.iso.org/standard/84300.html (read through a third-party page fetch; direct requests returned 403)
2. https://www.ap242.org/ap242-standard.html
3. https://www.mbx-if.org/home/cax/recpractices/
4. https://www.mbx-if.org/home/wp-content/uploads/2025/10/rec_pracs_PID_v1.7.pdf
5. https://www.iso.org/standard/86064.html
6. https://plm.sw.siemens.com/en-US/plm-components/jt/jt-open-program/
7. https://technical.buildingsmart.org/standards/ifc/ifc-schema-specifications/
8. https://ifc43-docs.standards.buildingsmart.org/IFC/RELEASE/IFC4x3/HTML/lexical/IfcGloballyUniqueId.htm , https://ifc43-docs.standards.buildingsmart.org/IFC/RELEASE/IFC4x3/HTML/lexical/IfcRoot.htm
9. https://github.com/KhronosGroup/glTF/tree/main/extensions (README and per-extension specs)
10. https://github.com/CesiumGS/glTF/tree/3d-tiles-next/extensions/2.0/Vendor , https://github.com/KhronosGroup/glTF/pull/2151
11. https://github.com/PixarAnimationStudios/OpenUSD/releases
12. https://aousd.org/news/core-spec-announcement/ , https://aousd.org/working-groups/ , https://aousd.org/news/alliance-for-openusd-drives-global-3d-data-interoperability-and-agentic-ai-workflows-with-new-core-specification-milestones-and-members/ , https://aousd.org/feed/
13. https://docs.ogc.org/cs/22-025r4/22-025r4.html , https://github.com/CesiumGS/3d-tiles/blob/main/specification/README.adoc
14. https://aps.autodesk.com/en/docs/model-derivative/v2/developers_guide/basics/preperation , https://aps.autodesk.com/blog/update-svf2-ga-new-streaming-web-format-forge-viewer-now-production-ready , https://aps.autodesk.com/blog/accessing-design-metadata-without-viewer
15. https://xeokit.github.io/xeokit-convert/specs/ , https://github.com/xeokit/xeokit-convert , https://github.com/xeokit/xeokit-sdk
16. https://www.itwinjs.org/learning/display/tileformat/ , https://www.itwinjs.org/learning/display/tilecache/ , https://www.itwinjs.org/bis/guide/fundamentals/federationguids/ , https://www.itwinjs.org/bis/domains/provenance-in-bis/ , https://developer.bentley.com/apis/mesh-export/overview/ , https://github.com/iTwin/itwinjs-core
17. https://docs.techsoft3d.com/communicator/latest/overview/technical-overview.html , https://docs.techsoft3d.com/communicator/latest/prog_guide/data_import/authoring/libsc-assembly-tree-node-ids.html , https://docs.techsoft3d.com/communicator/latest/overview/faqs.html
18. https://docs.techsoft3d.com/hoops/exchange/start/supported-formats.html , https://docs.techsoft3d.com/hoops/exchange/api/c/enums/A3DETessellationLevelOfDetail.html
19. https://github.com/bschwind/opencascade-rs (source at 0.3.0, issue 237) , https://crates.io/crates/occt-sys
20. https://github.com/Open-Cascade-SAS/OCCT (releases, V8_0_0 notes, OCCT_LGPL_EXCEPTION.txt, RWGltf sources) , https://dev.opencascade.org/doc/overview/html/occt_user_guides__step.html , https://dev.opencascade.org/doc/overview/html/occt_user_guides__xde.html , https://dev.opencascade.org/doc/overview/html/occt_user_guides__mesh.html
21. https://github.com/lzpel/cadrum (source at 0.9.3) , https://github.com/andymai/occt-wasm
22. https://github.com/ricosjp/truck (master, issues, crates.io dependencies of truck-stepio 0.3.0) , https://github.com/ricosjp/ruststep
23. https://github.com/hannobraun/fornjot
24. https://github.com/LTplus-AG/ifc-lite , https://crates.io/crates/ifc-lite-core , https://github.com/MetabuildDev/ifc_rs
25. https://github.com/elgar328/step-io
26. https://pypi.org/project/ifcopenshell/ , https://docs.ifcopenshell.org/ifcconvert/usage.html , https://github.com/ThatOpen/engine_web-ifc , https://github.com/fougue/mayo , https://opencascade.com/products/cad-assistant/ , https://github.com/FreeCAD/FreeCAD/releases , https://github.com/CadQuery/OCP/releases
27. https://cadexchanger.com/products/sdk/pricing/ , https://www.datakit.com/en/crosscad_ware.php , https://docs.unity.com/en-us/asset-transformer-sdk/2025.7/manual/installation/license/licensingintro , https://unity.com/products/pixyz/faq , https://docs.unity.com/en-us/asset-transformer-sdk/2026.4/api/python/algo_functions , https://docs.unity.com/en-us/asset-transformer-sdk/2026.1/manual/sdktips/optimization-guidelines
28. https://crates.io/crates/<name> (API and crate source for every crate named in section 3) , https://github.com/gltf-rs/gltf/issues
29. https://github.com/zeux/meshoptimizer (README, releases)
30. https://docs.omniverse.nvidia.com/kit/docs/omni.kit.converter.hoops_core/latest/Overview.html , https://docs.omniverse.nvidia.com/kit/docs/omni.kit.converter.cad/latest/Overview.html , https://docs.omniverse.nvidia.com/kit/docs/omni.kit.converter.jt_core/latest/Overview.html
31. https://cesium.com/learn/bim-cad/tiling-bim-cad-models/bim-cad-tiler-selection-guide/ , https://cesium.com/blog/2024/12/03/cesium-design-tiler-and-revit-add-in/
32. https://docs.speckle.systems/developers/data-schema/object-schema , https://docs.speckle.systems/developers/data-schema/concepts
33. https://openusd.org/release/glossary.html
