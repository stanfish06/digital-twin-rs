// Pick: reads the visibility and depth texels under one pixel and writes what is there.
// out: [0] 0 nothing, 1 a part, 2 a scan, 3 a splat (written by splat.wgsl); [1] instance index, [2] PartId low, [3] PartId high,
// [4] depth bits, [5] scan disk id or splat number.

@group(0) @binding(0) var<uniform> camera: Camera;
@group(0) @binding(1) var<storage, read> instances: array<Instance>;
@group(0) @binding(2) var<storage, read> visible: array<vec2<u32>>;
@group(0) @binding(3) var<storage, read_write> out: array<u32, 8>;
@group(0) @binding(4) var vis_tex: texture_2d<u32>;
@group(0) @binding(5) var depth_tex: texture_depth_2d;
@group(0) @binding(6) var<uniform> pick_at: vec4<u32>;
// One zero texel when the scene has no scans.
@group(0) @binding(7) var scan_ids: texture_2d<u32>;

@compute @workgroup_size(1)
fn pick() {
    let p = vec2<i32>(min(pick_at.xy, textureDimensions(vis_tex) - 1u));
    let scan = textureLoad(scan_ids, min(p, vec2<i32>(textureDimensions(scan_ids)) - 1), 0).x;
    if (scan != 0u) {
        out[0] = 2u;
        out[4] = bitcast<u32>(textureLoad(depth_tex, p, 0));
        out[5] = scan;
        return;
    }
    let ids = textureLoad(vis_tex, p, 0).xy;
    if (ids.x == 0u) {
        out[0] = 0u;
        return;
    }
    let item = visible[ids.x - 1u];
    let inst = instances[item.x];
    out[0] = 1u;
    out[1] = item.x;
    out[2] = inst.part_lo;
    out[3] = inst.part_hi;
    out[4] = bitcast<u32>(textureLoad(depth_tex, p, 0));
}
