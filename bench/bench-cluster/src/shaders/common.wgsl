// Types shared by the cull and raster shaders. Layouts match the #[repr(C)] structs in prep.rs
// and render.rs.

struct Camera {
    view_proj: mat4x4<f32>,
    // World-space frustum planes (left, right, bottom, top, near, unused); inside when dot >= 0.
    planes: array<vec4<f32>, 6>,
    // xyz: eye position. w: pixels per meter at 1 m distance.
    eye: vec4<f32>,
    // x, y: viewport size. z: LOD error tolerance in pixels. w: minimum part size in pixels.
    params: vec4<f32>,
    // x: instance count. y: x workgroups of the instance dispatch. z: work list capacity.
    counts: vec4<u32>,
    bucket_base: vec4<u32>,
    bucket_cap: vec4<u32>,
    // xyz: direction towards the key light.
    light: vec4<f32>,
    palette: array<vec4<f32>, 16>,
}

struct Instance {
    r0: vec4<f32>,
    r1: vec4<f32>,
    r2: vec4<f32>,
    mesh: u32,
    color: u32,
    part_lo: u32,
    part_hi: u32,
}

struct Mesh {
    sphere: vec4<f32>,
    lod_offset: u32,
    lod_count: u32,
    pad0: u32,
    pad1: u32,
}

struct Lod {
    cluster_offset: u32,
    cluster_count: u32,
    triangle_count: u32,
    error: f32,
}

struct Cluster {
    sphere: vec4<f32>,
    vertex_offset: u32,
    triangle_offset: u32,
    triangle_count: u32,
    size_class: u32,
}

// Per-frame counters, cleared before the cull pass. Byte layout matches `Counters` in render.rs.
struct Control {
    work_count: atomic<u32>,
    bucket_count: array<atomic<u32>, 4>,
    visible_instances: atomic<u32>,
    work_overflow: atomic<u32>,
    bucket_overflow: atomic<u32>,
    lod_triangles: atomic<u32>,
    // Clusters: x workgroups of the cluster dispatch. Looped: draws with at least one instance.
    aux: u32,
    pad: array<u32, 6>,
}

fn xform(i: Instance, p: vec3<f32>) -> vec3<f32> {
    let q = vec4<f32>(p, 1.0);
    return vec3<f32>(dot(i.r0, q), dot(i.r1, q), dot(i.r2, q));
}

// Largest axis scale of the instance transform; 1 for the rigid transforms of CAD parts.
fn max_scale(i: Instance) -> f32 {
    let x = vec3<f32>(i.r0.x, i.r1.x, i.r2.x);
    let y = vec3<f32>(i.r0.y, i.r1.y, i.r2.y);
    let z = vec3<f32>(i.r0.z, i.r1.z, i.r2.z);
    return sqrt(max(dot(x, x), max(dot(y, y), dot(z, z))));
}
