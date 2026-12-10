// Visibility and shadow geometry: one instanced draw per cluster size class. Each instance is one
// visible cluster; vertices are pulled from storage buffers. The visibility pass writes
// (visible entry + 1, triangle) per pixel; the shadow pass writes depth only.

@group(0) @binding(0) var<uniform> camera: Camera;
@group(0) @binding(1) var<storage, read> instances: array<Instance>;
@group(0) @binding(2) var<storage, read> clusters: array<Cluster>;
@group(0) @binding(3) var<storage, read> cluster_vertices: array<u32>;
@group(0) @binding(4) var<storage, read> cluster_triangles: array<u32>;
@group(0) @binding(5) var<storage, read> vertices: array<vec4<u32>>;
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
    return bitcast<vec3<f32>>(vertices[cluster_vertices[cl.vertex_offset + local]].xyz);
}

// Clip position of corner vi of the cluster triangle, or a point outside the clip volume for
// padding triangles.
fn cluster_corner(vi: u32, ii: u32, out_tri: ptr<function, u32>) -> vec4<f32> {
    let entry = bucket.base + ii;
    let item = visible[entry];
    let cl = clusters[item.y];
    let tri = vi / 3u;
    *out_tri = tri;
    if (tri >= cl.triangle_count) {
        return vec4<f32>(2.0, 2.0, 2.0, 1.0);
    }
    let packed = cluster_triangles[cl.triangle_offset + tri];
    let world = xform(instances[item.x], corner(cl, packed, vi % 3u));
    return camera.view_proj * vec4<f32>(world, 1.0);
}

@vertex
fn vs_geometry(@builtin(vertex_index) vi: u32, @builtin(instance_index) ii: u32) -> VsOut {
    var tri = 0u;
    var out: VsOut;
    out.pos = cluster_corner(vi, ii, &tri);
    out.ids = vec2<u32>(bucket.base + ii + 1u, tri);
    return out;
}

@fragment
fn fs_geometry(in: VsOut) -> @location(0) vec2<u32> {
    return in.ids;
}

@vertex
fn vs_shadow(@builtin(vertex_index) vi: u32, @builtin(instance_index) ii: u32) -> @builtin(position) vec4<f32> {
    var tri = 0u;
    var p = cluster_corner(vi, ii, &tri);
    // Pancake casters in front of the near plane onto it instead of clipping them.
    p.z = max(p.z, 0.0);
    return p;
}
