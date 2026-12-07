// Culling: instances -> work list of (instance, cluster) -> one list per cluster size class.
// Each workgroup reserves its output range with one global atomic per list, so contention
// scales with workgroups, not threads.

@group(0) @binding(0) var<uniform> camera: Camera;
@group(0) @binding(1) var<storage, read> instances: array<Instance>;
@group(0) @binding(2) var<storage, read> meshes: array<Mesh>;
@group(0) @binding(3) var<storage, read> lods: array<Lod>;
@group(0) @binding(4) var<storage, read> clusters: array<Cluster>;
@group(0) @binding(5) var<storage, read_write> work: array<vec2<u32>>;
@group(0) @binding(6) var<storage, read_write> visible: array<vec2<u32>>;
@group(0) @binding(7) var<storage, read_write> control: Control;

// Indirect arguments, bound only for the passes that write them: a buffer cannot be
// writable storage and indirect source in the same dispatch.
@group(1) @binding(0) var<storage, read_write> args: Args;

struct Control {
    work_count: atomic<u32>,
    bucket_count: array<atomic<u32>, 4>,
    visible_instances: atomic<u32>,
    work_overflow: atomic<u32>,
    bucket_overflow: atomic<u32>,
    lod_triangles: atomic<u32>,
    cluster_groups_x: u32,
    pad: array<u32, 6>,
}

struct Args {
    // dispatch_workgroups_indirect arguments for cull_clusters.
    dispatch: array<u32, 4>,
    // Four DrawIndirectArgs, one per size class.
    draws: array<u32, 16>,
}

fn sphere_visible(c: vec3<f32>, r: f32) -> bool {
    for (var k = 0u; k < 5u; k = k + 1u) {
        let p = camera.planes[k];
        if (dot(p.xyz, c) + p.w < -r) {
            return false;
        }
    }
    return true;
}

var<workgroup> wg_work: atomic<u32>;
var<workgroup> wg_visible: atomic<u32>;
var<workgroup> wg_tris: atomic<u32>;
var<workgroup> wg_work_base: u32;

@compute @workgroup_size(64)
fn cull_instances(@builtin(workgroup_id) wid: vec3<u32>, @builtin(local_invocation_index) lid: u32) {
    let i = (wid.y * camera.counts.y + wid.x) * 64u + lid;
    var n = 0u;
    var first = 0u;
    var local = 0u;
    if (i < camera.counts.x) {
        let inst = instances[i];
        let mesh = meshes[inst.mesh];
        let c = xform(inst, mesh.sphere.xyz);
        let r = mesh.sphere.w * max_scale(inst);
        if (sphere_visible(c, r)) {
            let dist = max(distance(c, camera.eye.xyz) - r, 0.01);
            let px_per_m = camera.eye.w / dist;
            // Small-part culling: drop parts below the minimum projected size.
            if (2.0 * r * px_per_m >= camera.params.w) {
                // Coarsest LOD whose error stays under the pixel tolerance.
                var lod_i = 0u;
                for (var k = mesh.lod_count - 1u; k > 0u; k = k - 1u) {
                    if (lods[mesh.lod_offset + k].error * px_per_m <= camera.params.z) {
                        lod_i = k;
                        break;
                    }
                }
                let lod = lods[mesh.lod_offset + lod_i];
                n = lod.cluster_count;
                first = lod.cluster_offset;
                local = atomicAdd(&wg_work, n);
                atomicAdd(&wg_visible, 1u);
                atomicAdd(&wg_tris, lod.triangle_count);
            }
        }
    }
    workgroupBarrier();
    if (lid == 0u) {
        wg_work_base = atomicAdd(&control.work_count, atomicLoad(&wg_work));
        atomicAdd(&control.visible_instances, atomicLoad(&wg_visible));
        atomicAdd(&control.lod_triangles, atomicLoad(&wg_tris));
    }
    workgroupBarrier();
    let cap = camera.counts.z;
    for (var k = 0u; k < n; k = k + 1u) {
        let slot = wg_work_base + local + k;
        if (slot < cap) {
            work[slot] = vec2<u32>(i, first + k);
        } else {
            atomicAdd(&control.work_overflow, 1u);
        }
    }
}

@compute @workgroup_size(1)
fn prepare_cluster_dispatch() {
    let n = min(atomicLoad(&control.work_count), camera.counts.z);
    let groups = (n + 63u) / 64u;
    let x = min(groups, 65535u);
    var y = 0u;
    if (x > 0u) {
        y = (groups + x - 1u) / x;
    }
    control.cluster_groups_x = x;
    args.dispatch = array<u32, 4>(x, y, 1u, 0u);
}

var<workgroup> wg_bucket: array<atomic<u32>, 4>;
var<workgroup> wg_bucket_base: array<u32, 4>;

@compute @workgroup_size(64)
fn cull_clusters(@builtin(workgroup_id) wid: vec3<u32>, @builtin(local_invocation_index) lid: u32) {
    let idx = (wid.y * control.cluster_groups_x + wid.x) * 64u + lid;
    let n = min(atomicLoad(&control.work_count), camera.counts.z);
    var size_class = 4u;
    var local = 0u;
    var item = vec2<u32>(0u, 0u);
    if (idx < n) {
        item = work[idx];
        let inst = instances[item.x];
        let cl = clusters[item.y];
        let c = xform(inst, cl.sphere.xyz);
        if (sphere_visible(c, cl.sphere.w * max_scale(inst))) {
            size_class = cl.size_class;
            local = atomicAdd(&wg_bucket[size_class], 1u);
        }
    }
    workgroupBarrier();
    if (lid < 4u) {
        wg_bucket_base[lid] = atomicAdd(&control.bucket_count[lid], atomicLoad(&wg_bucket[lid]));
    }
    workgroupBarrier();
    if (size_class < 4u) {
        let slot = wg_bucket_base[size_class] + local;
        if (slot < camera.bucket_cap[size_class]) {
            visible[camera.bucket_base[size_class] + slot] = item;
        } else {
            atomicAdd(&control.bucket_overflow, 1u);
        }
    }
}

@compute @workgroup_size(4)
fn write_draws(@builtin(local_invocation_index) b: u32) {
    var class_tris = array<u32, 4>(16u, 32u, 64u, 128u);
    let count = min(atomicLoad(&control.bucket_count[b]), camera.bucket_cap[b]);
    args.draws[b * 4u + 0u] = class_tris[b] * 3u;
    args.draws[b * 4u + 1u] = count;
    args.draws[b * 4u + 2u] = 0u;
    args.draws[b * 4u + 3u] = 0u;
}
