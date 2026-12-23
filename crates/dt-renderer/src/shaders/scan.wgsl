// Scanned surfaces drawn as oriented Gaussian disks (record D45). Two draws and a full-screen pass:
// the disks write depth and an id, then those near that depth add weight * color and weight, and
// the resolve divides the two. Sums do not depend on order, so nothing is sorted.

//@ draw
struct ScanParams {
    // Rows of the scan-to-world transform (rotation times uniform scale, translation in w).
    r0: vec4<f32>,
    r1: vec4<f32>,
    r2: vec4<f32>,
    // x: the transform's scale. y: disk size factor. z: how much of the shading below to apply.
    // w: what gives the color (0 rgb, 1 intensity, 2 height, 3 class, 4 solid).
    style: vec4<f32>,
    // x, y: value at the ends of the ramp.
    range: vec4<f32>,
    solid: vec4<f32>,
    // Ramp colors (linear rgb) at even steps.
    stops: array<vec4<f32>, 8>,
    // x: id of the part's first disk.
    first_id: vec4<u32>,
}

struct ScanChunk {
    origin: vec3<f32>,
    size: f32,
    count: u32,
    radius: f32,
    // Twelve 16-bit counts that only the CPU reads.
    levels: array<u32, 6>,
}

@group(0) @binding(0) var<uniform> camera: Camera;
@group(0) @binding(1) var<uniform> params: ScanParams;
// 16-byte disks, layout in `PackedDisk` of dt-io.
@group(0) @binding(2) var<storage, read> disks: array<vec4<u32>>;
@group(0) @binding(3) var<storage, read> chunks: array<ScanChunk>;
// Per chunk: edge of the cells that hold one of this frame's disks each, 0 when all are drawn.
@group(0) @binding(4) var<storage, read> fill: array<f32>;
@group(0) @binding(5) var<uniform> light: Lighting;

// Extent of a disk in standard deviations. Scan points lie at random: with a radius of 0.6 point
// spacings, a cut at 1.5 leaves 8% of a surface open, at 2 it is 1%.
const REACH: f32 = 2.0;
const CHUNK_SHIFT: u32 = 12u;
// Disk radius over the cell edge it fills: the disk then reaches past the cell's far corner.
const FILL: f32 = 0.7;

struct DiskOut {
    @builtin(position) pos: vec4<f32>,
    // Position on the disk in standard deviations.
    @location(0) uv: vec2<f32>,
    @location(1) @interpolate(flat) color: vec3<f32>,
    @location(2) @interpolate(flat) id: u32,
}

// The palette for classes, sRGB.
const CLASS_COLORS = array<vec3<f32>, 12>(
    vec3<f32>(0.0, 0.447, 0.741), vec3<f32>(0.851, 0.325, 0.098), vec3<f32>(0.929, 0.694, 0.125),
    vec3<f32>(0.494, 0.184, 0.557), vec3<f32>(0.467, 0.675, 0.188), vec3<f32>(0.302, 0.745, 0.933),
    vec3<f32>(0.635, 0.078, 0.184), vec3<f32>(1.0, 0.839, 0.039), vec3<f32>(0.396, 0.51, 0.992),
    vec3<f32>(1.0, 0.271, 0.227), vec3<f32>(0.0, 0.639, 0.639), vec3<f32>(0.796, 0.518, 0.365),
);

fn to_linear(c: vec3<f32>) -> vec3<f32> {
    return select(pow((c + 0.055) / 1.055, vec3<f32>(2.4)), c / 12.92, c <= vec3<f32>(0.04045));
}

fn ramp(t: f32) -> vec3<f32> {
    let x = clamp(t, 0.0, 1.0) * 7.0;
    let i = min(u32(x), 6u);
    return mix(params.stops[i].rgb, params.stops[i + 1u].rgb, x - f32(i));
}

fn oct_decode(e: vec2<f32>) -> vec3<f32> {
    let z = 1.0 - abs(e.x) - abs(e.y);
    let t = max(-z, 0.0);
    return normalize(vec3<f32>(
        select(e.x + t, e.x - t, e.x >= 0.0),
        select(e.y + t, e.y - t, e.y >= 0.0),
        z,
    ));
}

// Matches `tangent_basis` in dt-io.
fn tangent_basis(n: vec3<f32>) -> mat2x3<f32> {
    let s = select(-1.0, 1.0, n.z >= 0.0);
    let a = -1.0 / (s + n.z);
    let b = n.x * n.y * a;
    return mat2x3<f32>(
        vec3<f32>(1.0 + s * n.x * n.x * a, s * b, -s * n.x),
        vec3<f32>(b, s + n.y * n.y * a, -n.y),
    );
}

fn turn(v: vec3<f32>) -> vec3<f32> {
    return vec3<f32>(dot(params.r0.xyz, v), dot(params.r1.xyz, v), dot(params.r2.xyz, v));
}

// Radii are stored relative to the largest one of their chunk.
fn radius_of(v: u32, largest: f32) -> f32 {
    return largest * exp2((f32(v) - 255.0) * (16.0 / 255.0));
}

// `lift` moves the disk toward the eye by that many radii.
fn disk(vid: u32, iid: u32, lift: f32) -> DiskOut {
    var corners = array<vec2<f32>, 6>(
        vec2<f32>(-1.0, -1.0),
        vec2<f32>(1.0, -1.0),
        vec2<f32>(1.0, 1.0),
        vec2<f32>(-1.0, -1.0),
        vec2<f32>(1.0, 1.0),
        vec2<f32>(-1.0, 1.0),
    );
    let d = disks[iid];
    let chunk = chunks[iid >> CHUNK_SHIFT];
    let q = vec3<f32>(f32(d.x & 0xffffu), f32(d.x >> 16u), f32(d.y & 0xffffu)) / 65535.0;
    let local = chunk.origin + q * chunk.size;
    let center = turn(local) + vec3<f32>(params.r0.w, params.r1.w, params.r2.w);
    let n_local = oct_decode(vec2<f32>(f32((d.y >> 16u) & 0xffu), f32(d.y >> 24u)) / 255.0 * 2.0 - 1.0);
    // Where disks were left out, the small ones grow to fill their cell; those that already do keep
    // their size.
    let least = FILL * fill[iid >> CHUNK_SHIFT];
    let own = vec2<f32>(radius_of(d.z >> 24u, chunk.radius), radius_of((d.w >> 8u) & 0xffu, chunk.radius));
    var radius = max(own, vec2<f32>(least));
    radius *= params.style.x * params.style.y;

    let to_eye = camera.eye.xyz - center;
    let dist = max(length(to_eye), 1e-4);
    let view = to_eye / dist;
    var n = normalize(turn(n_local));
    n = select(-n, n, dot(n, view) >= 0.0);

    let basis = tangent_basis(n_local);
    let angle = f32(d.w & 0xffu) / 256.0 * PI;
    var axis_u = normalize(turn(basis[0] * cos(angle) + basis[1] * sin(angle)));
    var axis_v = cross(n, axis_u);
    // A disk under a pixel wide faces the viewer and covers one pixel: tilted, it would fall
    // between pixel centers and leave holes.
    let pixel = 0.75 * dist / camera.eye.w / REACH;
    if (radius.x < pixel) {
        let facing = tangent_basis(view);
        axis_u = facing[0];
        axis_v = facing[1];
    }
    radius = max(radius, vec2<f32>(pixel));

    let uv = corners[vid] * REACH;
    // Stay in front of the near plane, where the depth pass still draws the disk: clip.w is the
    // depth of its middle and clip.z the distance of the plane.
    let clip = camera.view_proj * vec4<f32>(center, 1.0);
    let room = 0.5 * dist * (1.0 - clip.z / max(clip.w, clip.z));
    let toward = view * min(lift * radius.x, room);
    let world = center + axis_u * (uv.x * radius.x) + axis_v * (uv.y * radius.y) + toward;

    let mode = u32(params.style.w);
    let span = max(params.range.y - params.range.x, 1e-6);
    var color = params.solid.rgb;
    if (mode == 0u) {
        color = to_linear(vec3<f32>(f32(d.z & 0xffu), f32((d.z >> 8u) & 0xffu), f32((d.z >> 16u) & 0xffu)) / 255.0);
    } else if (mode == 1u) {
        color = ramp((f32((d.w >> 16u) & 0xffu) / 255.0 - params.range.x) / span);
    } else if (mode == 2u) {
        color = ramp((center.z - params.range.x) / span);
    } else if (mode == 3u) {
        color = to_linear(CLASS_COLORS[(d.w >> 24u) % 12u]);
    }
    // Light from the sun's side, the viewer and above; 1 on a surface that faces all three.
    let shade = 0.25 + 0.35 * max(dot(n, light.sun_dir.xyz), 0.0) + 0.25 * dot(n, view) + 0.15 * (n.z * 0.5 + 0.5);
    color *= mix(1.0, shade, params.style.z);

    var out: DiskOut;
    out.pos = camera.view_proj * vec4<f32>(world, 1.0);
    out.uv = uv;
    out.color = color;
    out.id = params.first_id.x + iid;
    return out;
}

@vertex
fn vs_depth(@builtin(vertex_index) vid: u32, @builtin(instance_index) iid: u32) -> DiskOut {
    return disk(vid, iid, 0.0);
}

@fragment
fn fs_depth(v: DiskOut) -> @location(0) u32 {
    if (dot(v.uv, v.uv) > REACH * REACH) {
        discard;
    }
    return v.id;
}

@vertex
fn vs_color(@builtin(vertex_index) vid: u32, @builtin(instance_index) iid: u32) -> DiskOut {
    // Disks of one surface lie within about a radius of each other's depth; those of a surface
    // behind do not and fail the depth test.
    return disk(vid, iid, 1.0);
}

@fragment
fn fs_color(v: DiskOut) -> @location(0) vec4<f32> {
    let r2 = dot(v.uv, v.uv);
    if (r2 > REACH * REACH) {
        discard;
    }
    let w = exp(-0.5 * r2);
    return vec4<f32>(v.color * w, w);
}

//@ resolve
@group(0) @binding(0) var<uniform> light: Lighting;
@group(0) @binding(1) var ids: texture_2d<u32>;
@group(0) @binding(2) var sums: texture_2d<f32>;

@vertex
fn vs_fullscreen(@builtin(vertex_index) vi: u32) -> @builtin(position) vec4<f32> {
    let uv = vec2<f32>(f32((vi << 1u) & 2u), f32(vi & 2u));
    return vec4<f32>(uv * 2.0 - 1.0, 0.0, 1.0);
}

// Scene color that `pbr_neutral` in post.wgsl maps to `c`. Scan colors are photos of a lit scene:
// they show as captured, whatever the exposure.
fn undo_pbr_neutral(c_in: vec3<f32>) -> vec3<f32> {
    let start = 0.8 - 0.04;
    let desat = 0.15;
    let d = 1.0 - start;
    // White lies at infinity; stay below it.
    var c = min(c_in, vec3<f32>(0.985));
    let peak_out = max(c.r, max(c.g, c.b));
    if (peak_out >= start) {
        let peak = d * d / (1.0 - peak_out) - d + start;
        let g = 1.0 - 1.0 / (desat * (peak - peak_out) + 1.0);
        c = max((c - peak_out * g) / (1.0 - g), vec3<f32>(0.0)) * peak / peak_out;
    }
    let x = min(c.r, min(c.g, c.b));
    return c + select(0.04, 0.4 * sqrt(x) - x, x < 0.04);
}

@fragment
fn fs_resolve(@builtin(position) frag: vec4<f32>) -> @location(0) vec4<f32> {
    let p = vec2<i32>(frag.xy);
    let sum = textureLoad(sums, p, 0);
    if (textureLoad(ids, p, 0).x == 0u || sum.a <= 0.0) {
        discard;
    }
    return vec4<f32>(undo_pbr_neutral(sum.rgb / sum.a) / max(light.post.x, 1e-4), 1.0);
}
