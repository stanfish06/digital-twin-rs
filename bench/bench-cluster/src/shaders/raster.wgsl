// Geometry pass: one instanced draw per size class. Each instance is one visible cluster;
// vertices are pulled from storage buffers. Writes (cluster entry + 1, triangle) per pixel.
// Shade pass: reads that visibility buffer and lights the triangle with its face normal.

@group(0) @binding(0) var<uniform> camera: Camera;
@group(0) @binding(1) var<storage, read> instances: array<Instance>;
@group(0) @binding(2) var<storage, read> clusters: array<Cluster>;
@group(0) @binding(3) var<storage, read> cluster_vertices: array<u32>;
@group(0) @binding(4) var<storage, read> cluster_triangles: array<u32>;
@group(0) @binding(5) var<storage, read> positions: array<vec4<f32>>;
@group(0) @binding(6) var<storage, read> visible: array<vec2<u32>>;

struct Bucket {
    base: u32,
    class_tris: u32,
    pad0: u32,
    pad1: u32,
}
@group(1) @binding(0) var<uniform> bucket: Bucket;

struct VsOut {
    @builtin(position) pos: vec4<f32>,
    @location(0) @interpolate(flat) ids: vec2<u32>,
}

fn corner(cl: Cluster, packed: u32, k: u32) -> vec3<f32> {
    let local = (packed >> (8u * k)) & 0xffu;
    return positions[cluster_vertices[cl.vertex_offset + local]].xyz;
}

@vertex
fn vs_geometry(@builtin(vertex_index) vi: u32, @builtin(instance_index) ii: u32) -> VsOut {
    let entry = bucket.base + ii;
    let item = visible[entry];
    let cl = clusters[item.y];
    let tri = vi / 3u;
    var out: VsOut;
    if (tri >= cl.triangle_count) {
        // Padding triangle: all three corners at one point outside the clip volume.
        out.pos = vec4<f32>(2.0, 2.0, 2.0, 1.0);
        out.ids = vec2<u32>(0u, 0u);
        return out;
    }
    let packed = cluster_triangles[cl.triangle_offset + tri];
    let world = xform(instances[item.x], corner(cl, packed, vi % 3u));
    out.pos = camera.view_proj * vec4<f32>(world, 1.0);
    out.ids = vec2<u32>(entry + 1u, tri);
    return out;
}

@fragment
fn fs_geometry(in: VsOut) -> @location(0) vec2<u32> {
    return in.ids;
}

@group(2) @binding(0) var vis_tex: texture_2d<u32>;

@vertex
fn vs_fullscreen(@builtin(vertex_index) vi: u32) -> @builtin(position) vec4<f32> {
    let uv = vec2<f32>(f32((vi << 1u) & 2u), f32(vi & 2u));
    return vec4<f32>(uv * 2.0 - 1.0, 0.0, 1.0);
}

@fragment
fn fs_shade(@builtin(position) frag: vec4<f32>) -> @location(0) vec4<f32> {
    let ids = textureLoad(vis_tex, vec2<i32>(frag.xy), 0).xy;
    if (ids.x == 0u) {
        let t = frag.y / camera.params.y;
        return vec4<f32>(mix(vec3<f32>(0.55, 0.62, 0.70), vec3<f32>(0.16, 0.17, 0.19), t), 1.0);
    }
    let item = visible[ids.x - 1u];
    let inst = instances[item.x];
    let cl = clusters[item.y];
    let packed = cluster_triangles[cl.triangle_offset + ids.y];
    let p0 = xform(inst, corner(cl, packed, 0u));
    let p1 = xform(inst, corner(cl, packed, 1u));
    let p2 = xform(inst, corner(cl, packed, 2u));
    var n = normalize(cross(p1 - p0, p2 - p0));
    if (dot(n, camera.eye.xyz - p0) < 0.0) {
        n = -n;
    }
    let base = camera.palette[inst.color & 15u].rgb;
    let key = max(dot(n, camera.light.xyz), 0.0);
    let sky = 0.5 + 0.5 * n.z;
    return vec4<f32>(base * (0.12 + 0.28 * sky + 0.7 * key), 1.0);
}
