// Looped mode culling, the comparator for design decision D3. Same instance selection as cull.wgsl,
// then the visible instances are grouped by mesh LOD for one indexed indirect draw per LOD:
// count instances per LOD -> prefix sum into the draw arguments -> scatter instance ids.

@group(0) @binding(0) var<uniform> camera: Camera;
@group(0) @binding(1) var<storage, read> instances: array<Instance>;
@group(0) @binding(2) var<storage, read> meshes: array<Mesh>;
@group(0) @binding(3) var<storage, read> lods: array<Lod>;
// Visible instances per LOD, cleared each frame.
@group(0) @binding(4) var<storage, read_write> lod_counts: array<atomic<u32>>;
// Per instance: (LOD + 1, slot within that LOD's range); x = 0 when culled.
@group(0) @binding(5) var<storage, read_write> slots: array<vec2<u32>>;
@group(0) @binding(6) var<storage, read_write> control: Control;

// One DrawIndexedIndirectArgs per LOD. index_count, first_index and base_vertex are written at
// upload; these passes fill instance_count and first_instance.
@group(1) @binding(0) var<storage, read_write> draws: array<DrawArgs>;
// Instance ids grouped by LOD; draw k reads lod_list[first_instance ..][.. instance_count].
@group(1) @binding(1) var<storage, read_write> lod_list: array<u32>;

struct DrawArgs {
    index_count: u32,
    instance_count: u32,
    first_index: u32,
    base_vertex: i32,
    first_instance: u32,
}

var<workgroup> wg_visible: atomic<u32>;
var<workgroup> wg_tris: atomic<u32>;

@compute @workgroup_size(64)
fn count_lods(@builtin(workgroup_id) wid: vec3<u32>, @builtin(local_invocation_index) lid: u32) {
    let i = (wid.y * camera.counts.y + wid.x) * 64u + lid;
    if (i < camera.counts.x) {
        var s = vec2<u32>(0u, 0u);
        let l = select_lod(instances[i]);
        if (l >= 0) {
            s = vec2<u32>(u32(l) + 1u, atomicAdd(&lod_counts[u32(l)], 1u));
            atomicAdd(&wg_visible, 1u);
            atomicAdd(&wg_tris, lods[u32(l)].triangle_count);
        }
        slots[i] = s;
    }
    workgroupBarrier();
    if (lid == 0u) {
        atomicAdd(&control.visible_instances, atomicLoad(&wg_visible));
        atomicAdd(&control.lod_triangles, atomicLoad(&wg_tris));
    }
}

const SCAN: u32 = 256u;
var<workgroup> wg_sums: array<u32, SCAN>;
var<workgroup> wg_draws: atomic<u32>;

// One workgroup: each thread sums a contiguous chunk of LODs, the workgroup scans the chunk sums,
// then each thread writes first_instance for its chunk.
@compute @workgroup_size(SCAN)
fn prefix_lods(@builtin(local_invocation_index) lid: u32) {
    let n = camera.counts.w;
    let per = (n + SCAN - 1u) / SCAN;
    let start = lid * per;
    let end = min(start + per, n);
    var sum = 0u;
    for (var k = start; k < end; k = k + 1u) {
        sum = sum + atomicLoad(&lod_counts[k]);
    }
    wg_sums[lid] = sum;
    workgroupBarrier();
    // Hillis-Steele inclusive scan over the chunk sums.
    for (var off = 1u; off < SCAN; off = off << 1u) {
        var v = 0u;
        if (lid >= off) {
            v = wg_sums[lid - off];
        }
        workgroupBarrier();
        wg_sums[lid] = wg_sums[lid] + v;
        workgroupBarrier();
    }
    var base = wg_sums[lid] - sum;
    var nonempty = 0u;
    for (var k = start; k < end; k = k + 1u) {
        let c = atomicLoad(&lod_counts[k]);
        draws[k].instance_count = c;
        draws[k].first_instance = base;
        base = base + c;
        nonempty = nonempty + select(0u, 1u, c > 0u);
    }
    atomicAdd(&wg_draws, nonempty);
    workgroupBarrier();
    if (lid == 0u) {
        control.aux = atomicLoad(&wg_draws);
    }
}

@compute @workgroup_size(64)
fn scatter_lods(@builtin(workgroup_id) wid: vec3<u32>, @builtin(local_invocation_index) lid: u32) {
    let i = (wid.y * camera.counts.y + wid.x) * 64u + lid;
    if (i >= camera.counts.x) {
        return;
    }
    let s = slots[i];
    if (s.x > 0u) {
        lod_list[draws[s.x - 1u].first_instance + s.y] = i;
    }
}
