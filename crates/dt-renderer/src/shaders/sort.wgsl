// Stable radix sort of 20-bit keys, 4 bits per pass, with the elements' indices as values.
//
// Ported from the PlayCanvas engine's multi-pass radix sort (Copyright (c) 2011-2026 PlayCanvas
// Ltd., MIT License), whose prefix sum comes from kishimisu's WebGPU-Radix-Sort (MIT License).
// The license text is in THIRD_PARTY.md beside Cargo.toml.
//
// Array sizes in workgroup memory are `const`, as Safari refuses overridable ones.

struct SortParams {
    // Workgroups of the histogram and reorder passes.
    groups: u32,
    // Elements to sort; in the prefix passes, sums to add up.
    count: u32,
    // Lowest bit of this pass's digit.
    bit: u32,
    // 1 in the first pass, where every value is its element's own index.
    first: u32,
}

// WebGPU's default limit.
const THREADS: u32 = 256u;
const ROUNDS: u32 = 8u;
const PER_GROUP: u32 = THREADS * ROUNDS;

//@ histogram
@group(0) @binding(0) var<uniform> params: SortParams;
@group(0) @binding(1) var<storage, read> keys: array<u32>;
// Per digit, then per workgroup: how many keys have it.
@group(0) @binding(2) var<storage, read_write> sums: array<u32>;

var<workgroup> counts: array<atomic<u32>, 16>;

@compute @workgroup_size(256)
fn histogram(@builtin(workgroup_id) wid: vec3<u32>, @builtin(local_invocation_index) tid: u32) {
    for (var r = 0u; r < ROUNDS; r++) {
        let i = wid.x * PER_GROUP + r * THREADS + tid;
        let valid = i < params.count;
        // Every invocation runs the atomic and adds 0 past the end: Adreno GPUs drop atomics that
        // only part of a wave runs.
        let digit = (keys[select(0u, i, valid)] >> params.bit) & 15u;
        atomicAdd(&counts[digit], select(0u, 1u, valid));
    }
    workgroupBarrier();
    if (tid < 16u) {
        sums[tid * params.groups + wid.x] = atomicLoad(&counts[tid]);
    }
}

//@ prefix
@group(0) @binding(0) var<uniform> params: SortParams;
@group(0) @binding(1) var<storage, read_write> items: array<u32>;
// The total of each workgroup's items.
@group(0) @binding(2) var<storage, read_write> blocks: array<u32>;

const ITEMS: u32 = THREADS * 2u;
var<workgroup> temp: array<u32, ITEMS>;

// Replaces each item with the sum of those before it in its workgroup (Blelloch's scan).
@compute @workgroup_size(256)
fn prefix(@builtin(workgroup_id) wid: vec3<u32>, @builtin(local_invocation_index) tid: u32) {
    let local = tid * 2u;
    let at = wid.x * ITEMS + local;
    temp[local] = select(0u, items[min(at, params.count - 1u)], at < params.count);
    temp[local + 1u] = select(0u, items[min(at + 1u, params.count - 1u)], at + 1u < params.count);

    var offset = 1u;
    for (var d = ITEMS >> 1u; d > 0u; d >>= 1u) {
        workgroupBarrier();
        if (tid < d) {
            let a = offset * (local + 1u) - 1u;
            let b = offset * (local + 2u) - 1u;
            temp[b] += temp[a];
        }
        offset *= 2u;
    }
    workgroupBarrier();
    if (tid == 0u) {
        blocks[wid.x] = temp[ITEMS - 1u];
        temp[ITEMS - 1u] = 0u;
    }
    for (var d = 1u; d < ITEMS; d *= 2u) {
        offset >>= 1u;
        workgroupBarrier();
        if (tid < d) {
            let a = offset * (local + 1u) - 1u;
            let b = offset * (local + 2u) - 1u;
            let t = temp[a];
            temp[a] = temp[b];
            temp[b] += t;
        }
    }
    workgroupBarrier();
    if (at < params.count) {
        items[at] = temp[local];
    }
    if (at + 1u < params.count) {
        items[at + 1u] = temp[local + 1u];
    }
}

// Adds the sum of all workgroups before this one.
@compute @workgroup_size(256)
fn add_blocks(@builtin(workgroup_id) wid: vec3<u32>, @builtin(local_invocation_index) tid: u32) {
    let at = wid.x * ITEMS + tid * 2u;
    let before = blocks[wid.x];
    if (at < params.count) {
        items[at] += before;
    }
    if (at + 1u < params.count) {
        items[at + 1u] += before;
    }
}

//@ reorder
@group(0) @binding(0) var<uniform> params: SortParams;
@group(0) @binding(1) var<storage, read> keys: array<u32>;
@group(0) @binding(2) var<storage, read> values: array<u32>;
// Where the first key with a digit goes, per digit and workgroup.
@group(0) @binding(3) var<storage, read> starts: array<u32>;
@group(0) @binding(4) var<storage, read_write> keys_out: array<u32>;
@group(0) @binding(5) var<storage, read_write> values_out: array<u32>;

// Per digit, one bit for each invocation whose key has it.
var<workgroup> masks: array<atomic<u32>, 128>;
// Per digit, the keys of earlier rounds.
var<workgroup> before: array<u32, 16>;

@compute @workgroup_size(256)
fn reorder(@builtin(workgroup_id) wid: vec3<u32>, @builtin(local_invocation_index) tid: u32) {
    let word = tid >> 5u;
    let bit = tid & 31u;
    for (var r = 0u; r < ROUNDS; r++) {
        let i = wid.x * PER_GROUP + r * THREADS + tid;
        let valid = i < params.count;
        let from_index = select(0u, i, valid);
        let key = keys[from_index];
        let value = select(values[from_index], i, params.first == 1u);
        let digit = (key >> params.bit) & 15u;
        // Run by every invocation, as in the histogram.
        atomicOr(&masks[digit * 8u + word], select(0u, 1u << bit, valid));
        workgroupBarrier();
        if (valid) {
            // Keys with the same digit keep their order: count those in front of this one.
            var rank = before[digit];
            for (var w = 0u; w < word; w++) {
                rank += countOneBits(atomicLoad(&masks[digit * 8u + w]));
            }
            rank += countOneBits(atomicLoad(&masks[digit * 8u + word]) & ((1u << bit) - 1u));
            let to = starts[digit * params.groups + wid.x] + rank;
            keys_out[to] = key;
            values_out[to] = value;
        }
        workgroupBarrier();
        if (tid < 16u) {
            var n = 0u;
            for (var w = 0u; w < 8u; w++) {
                n += countOneBits(atomicLoad(&masks[tid * 8u + w]));
                atomicStore(&masks[tid * 8u + w], 0u);
            }
            before[tid] += n;
        }
        workgroupBarrier();
    }
}
