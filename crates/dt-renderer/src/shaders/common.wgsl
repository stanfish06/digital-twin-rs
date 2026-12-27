// Types shared by every pass. Layouts match the #[repr(C)] structs in scene.rs, material.rs and
// renderer.rs.

const PI: f32 = 3.14159265;

struct Camera {
    view_proj: mat4x4<f32>,
    inv_view_proj: mat4x4<f32>,
    // World-space frustum planes; inside when dot(p.xyz, x) + p.w >= 0 for all six.
    planes: array<vec4<f32>, 6>,
    // xyz: eye position (perspective). w: pixels per meter at 1 m, or texels per meter (ortho).
    eye: vec4<f32>,
    // x, y: viewport size. z: LOD error tolerance in pixels. w: minimum part size in pixels.
    params: vec4<f32>,
    // x: 1 for orthographic. y: near plane. z: tan(fov_y / 2). w: aspect.
    proj: vec4<f32>,
    // xyz: unit view direction.
    forward: vec4<f32>,
    // x: instance count. y: x workgroups of the instance dispatch. z: work list capacity.
    // w: LAYER_* of the parts that the view draws.
    counts: vec4<u32>,
    bucket_base: vec4<u32>,
    bucket_cap: vec4<u32>,
}

// Bits of `Instance.mesh` above the mesh index. Culling skips hidden instances in every view and
// sorts the others into the layers of `Camera.counts.w`.
const INSTANCE_HIDDEN: u32 = 0x80000000u;
const INSTANCE_SEE_THROUGH: u32 = 0x40000000u;
const INSTANCE_MESH: u32 = 0x3fffffffu;
const LAYER_SOLID: u32 = 1u;
const LAYER_SEE_THROUGH: u32 = 2u;
// The top byte of the per-instance state flags: 0 is solid, 255 invisible.
const STATE_SEE_THROUGH_SHIFT: u32 = 24u;
// Bits of the per-instance state flags read by the shading pass.
const STATE_HIGHLIGHT: u32 = 2u;
const STATE_SELECTED: u32 = 4u;

struct Instance {
    r0: vec4<f32>,
    r1: vec4<f32>,
    r2: vec4<f32>,
    mesh: u32,
    material: u32,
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

struct Material {
    base_color: vec3<f32>,
    metallic: f32,
    roughness: f32,
    pattern: u32,
    pattern_scale: f32,
    pattern_strength: f32,
    color_variation: f32,
    roughness_variation: f32,
    anisotropy: f32,
    clearcoat: f32,
    axis: vec3<f32>,
    pad: f32,
}

struct Lighting {
    // xyz: unit direction towards the sun.
    sun_dir: vec4<f32>,
    // rgb: sun illuminance.
    sun_color: vec4<f32>,
    cascade_vp: array<mat4x4<f32>, 4>,
    // View-space distance where each cascade ends.
    cascade_far: vec4<f32>,
    // World size of one shadow texel per cascade.
    cascade_texel: vec4<f32>,
    // Irradiance / pi as SH9, rgb in xyz.
    sh: array<vec4<f32>, 9>,
    // x: environment intensity. y: specular mip count - 1. z: background intensity.
    env: vec4<f32>,
    // x: exposure. y: AO strength. z: debug view. w: frame index.
    post: vec4<f32>,
    // x: shadow map size. y: PCF radius in texels. z: normal offset in texels. w: shadows on.
    shadow: vec4<f32>,
}

// Per-frame counters, cleared before each cull. Byte layout matches CONTROL_SIZE in renderer.rs.
struct Control {
    work_count: atomic<u32>,
    bucket_count: array<atomic<u32>, 4>,
    visible_instances: atomic<u32>,
    work_overflow: atomic<u32>,
    bucket_overflow: atomic<u32>,
    lod_triangles: atomic<u32>,
    // x workgroups of the cluster dispatch.
    aux: u32,
    pad: array<u32, 6>,
}

fn xform(i: Instance, p: vec3<f32>) -> vec3<f32> {
    let q = vec4<f32>(p, 1.0);
    return vec3<f32>(dot(i.r0, q), dot(i.r1, q), dot(i.r2, q));
}

fn xform_dir(i: Instance, d: vec3<f32>) -> vec3<f32> {
    return vec3<f32>(dot(i.r0.xyz, d), dot(i.r1.xyz, d), dot(i.r2.xyz, d));
}

// Largest axis scale of the instance transform; 1 for the rigid transforms of CAD parts.
fn max_scale(i: Instance) -> f32 {
    let x = vec3<f32>(i.r0.x, i.r1.x, i.r2.x);
    let y = vec3<f32>(i.r0.y, i.r1.y, i.r2.y);
    let z = vec3<f32>(i.r0.z, i.r1.z, i.r2.z);
    return sqrt(max(dot(x, x), max(dot(y, y), dot(z, z))));
}

fn unpack_normal(p: u32) -> vec3<f32> {
    let e = unpack2x16snorm(p);
    var n = vec3<f32>(e.x, e.y, 1.0 - abs(e.x) - abs(e.y));
    if (n.z < 0.0) {
        let s = select(vec2<f32>(-1.0), vec2<f32>(1.0), n.xy >= vec2<f32>(0.0));
        n = vec3<f32>((1.0 - abs(n.yx)) * s, n.z);
    }
    return normalize(n);
}
