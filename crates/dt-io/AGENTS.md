# crates/dt-io

Asset readers. Point clouds: LAS, LAZ, E57 and PLY fitted with one oriented Gaussian disk per point, and the packed `.dtscan` file. Trained Gaussian splats: PLY, SPZ and GLB. Read `docs/architecture.md` (Point clouds and splats) and records D9, D45 and D46 in `docs/design.md`.

## Layout

- `src/scan.rs`: `Scan` (metadata, chunks, disks, source indices), the 16-byte `PackedDisk`, `ScanChunk` with its detail levels, `tangent_basis`, and the file (`to_bytes`, `from_bytes`). Builds for wasm32.
- `src/splat.rs`: `Splats::from_bytes` for all three splat formats, the 32-byte `PackedSplat`, `Builder` (chunks of neighbors, largest first), `sh_basis` and `ShRotation`; `src/spz.rs` and `src/glb.rs` are its readers. Builds for wasm32.
- `src/mesh.rs`: `Mesh::from_bytes`: the triangles, objects (nodes with their parents' names), materials and images of a `.glb`, for site maps (D46). `src/gltf.rs`: the container, JSON, accessors and node transforms that it shares with `src/glb.rs`. Builds for wasm32.
- `src/ply.rs`: PLY headers and columns, for points and splats.
- `src/points.rs`: `read_points` to a `PointCloud` with f64 positions.
- `src/knn.rs`: k-d tree for the nearest neighbours.
- `src/fit.rs`: `fit`: thinning, planes and spacing, outliers, chunks in coarse to fine order.
- `src/main.rs`: `scan-convert` (`make scan-convert SRC=...`); `--point N` prints a point of the source file without fitting.

## Rules

- Reading and fitting point clouds sits behind the `convert` feature. Browser builds leave it out; the native viewer turns it on.
- `crates/dt-renderer/src/scan.rs` and `crates/dt-renderer/src/shaders/scan.wgsl` decode `PackedDisk`, `ScanChunk` and `tangent_basis` from their own copies, as the renderer may not depend on this crate. Change all of them together, and raise `VERSION` when the file changes.
- Every chunk but the last holds `CHUNK_DISKS` disks: a disk's chunk is its index divided by that.
- Positions stay f64 until `ScanMeta::origin` is subtracted.
- A point's index in the source file has to survive: readers mark invalid points as NaN instead of dropping them.
- `crates/dt-renderer/src/shaders/splat.wgsl` decodes `PackedSplat` and holds a copy of `sh_basis`. Change them together.
- SPZ stores splats with Y up and Z to the viewer, trainers' PLY files with Y down. Splats keep the axes of their file; the document's `up` turns them.
- `from_bytes` reads files from the network. Check counts there, before anything indexes by them.
