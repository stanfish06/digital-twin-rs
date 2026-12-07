// Looped mode raster. Geometry pass: one indexed draw per mesh LOD with a position vertex
// buffer; each draw instance is one entry of lod_list. Writes (list entry + 1, octahedral face
// normal) per pixel. Shade pass: reads that buffer and lights the pixel.

@group(0) @binding(0) var<uniform> camera: Camera;
@group(0) @binding(1) var<storage, read> instances: array<Instance>;
@group(0) @binding(2) var<storage, read> lod_list: array<u32>;

struct VsOut {
    @builtin(position) pos: vec4<f32>,
    @location(0) world: vec3<f32>,
    @location(1) @interpolate(flat) entry: u32,
}

@vertex
fn vs_looped(@location(0) p: vec3<f32>, @builtin(instance_index) ii: u32) -> VsOut {
    let world = xform(instances[lod_list[ii]], p);
    var out: VsOut;
    out.pos = camera.view_proj * vec4<f32>(world, 1.0);
    out.world = world;
    out.entry = ii + 1u;
    return out;
}

fn oct_wrap(v: vec2<f32>) -> vec2<f32> {
    return (1.0 - abs(v.yx)) * select(vec2<f32>(-1.0), vec2<f32>(1.0), v >= vec2<f32>(0.0));
}

fn oct_encode(n: vec3<f32>) -> vec2<f32> {
    let p = n.xy / (abs(n.x) + abs(n.y) + abs(n.z));
    if (n.z >= 0.0) {
        return p;
    }
    return oct_wrap(p);
}

fn oct_decode(e: vec2<f32>) -> vec3<f32> {
    var n = vec3<f32>(e, 1.0 - abs(e.x) - abs(e.y));
    if (n.z < 0.0) {
        n = vec3<f32>(oct_wrap(n.xy), n.z);
    }
    return normalize(n);
}

@fragment
fn fs_looped(in: VsOut) -> @location(0) vec2<u32> {
    // Face normal from screen-space derivatives of the world position (flat per triangle).
    var n = normalize(cross(dpdx(in.world), dpdy(in.world)));
    if (dot(n, camera.eye.xyz - in.world) < 0.0) {
        n = -n;
    }
    return vec2<u32>(in.entry, pack2x16snorm(oct_encode(n)));
}

@fragment
fn fs_shade_looped(@builtin(position) frag: vec4<f32>) -> @location(0) vec4<f32> {
    let ids = textureLoad(vis_tex, vec2<i32>(frag.xy), 0).xy;
    if (ids.x == 0u) {
        return background(frag.y);
    }
    let inst = instances[lod_list[ids.x - 1u]];
    return lit(inst.color, oct_decode(unpack2x16snorm(ids.y)));
}
