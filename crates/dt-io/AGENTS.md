# crates/dt-io

Asset readers. Point clouds: LAS, LAZ, E57 and PLY fitted with one oriented Gaussian disk per point, and the packed `.dtscan` file. Trained Gaussian splats: PLY, SPZ and GLB. Read `docs/architecture.md` (Point clouds and splats) and records D8, D9, D45 and D46 in `docs/design.md`.

## Layout

- `src/scan.rs`: the `.dtscan` file: `ScanIndex` (metadata, chunks, tree) with `locate`, `parse`, `range` and `read` for reading it in parts, the 16-byte `PackedDisk`, `ScanChunk` with its detail levels, `tangent_basis`. Builds for wasm32.
- `src/tree.rs`: `ScanWriter`: writes chunks as they come and merges every 8 into a coarser one.
- `src/convert.rs`: `convert`: a file to a packed scan, large ones in tiles on disk.
- `src/splat.rs`: `Splats::from_bytes` for all three splat formats, the 32-byte `PackedSplat`, `Builder` (chunks of neighbors, largest first), `sh_basis` and `ShRotation`; `src/spz.rs` and `src/glb.rs` are its readers. Builds for wasm32.
- `src/mesh.rs`: `Mesh::from_bytes`: the triangles, objects (nodes with their parents' names), materials and images of a `.glb`, for site maps (D46). `src/gltf.rs`: the container, JSON, accessors and node transforms that it shares with `src/glb.rs`. Builds for wasm32.
- `src/ply.rs`: PLY headers and columns, for points and splats.
- `src/points.rs`: `read_blocks`: a file as blocks of points (`PointCloud`) with f64 positions.
- `src/knn.rs`: k-d tree for the nearest neighbours.
- `src/fit.rs`: `fit_tile`: thinning, planes and spacing, outliers, leaves along a Z-order curve.
- `src/main.rs`: `scan-convert` (`make scan-convert SRC=...`); `--point N` prints a point of the source file without fitting.

## Rules

- Reading and fitting point clouds sits behind the `convert` feature. Browser builds leave it out; the native viewer turns it on.
- `crates/dt-renderer/src/scan.rs` and `crates/dt-renderer/src/shaders/scan.wgsl` decode `PackedDisk`, `ScanChunk` and `tangent_basis` from their own copies, as the renderer may not depend on this crate. Change all of them together, and raise `VERSION` when the file changes.
- Children follow their parent in the index and never have a larger `spacing`; 0 means that every point is there. `ScanIndex::check` holds a file to it, as the renderer walks the tree without checks.
- Positions stay f64 until `ScanMeta::origin` is subtracted.
- A point's index in the source file has to survive: readers mark invalid points as NaN instead of dropping them.
- `crates/dt-renderer/src/shaders/splat.wgsl` decodes `PackedSplat` and holds a copy of `sh_basis`. Change them together.
- SPZ stores splats with Y up and Z to the viewer, trainers' PLY files with Y down. Splats keep the axes of their file; the document's `up` turns them.
- `ScanIndex` and `Splats::from_bytes` read files from the network. Check counts there, before anything indexes by them.
