// Trained Gaussian splats (record D9). A compute pass projects the splats of every placement into
// one list with sort keys, sort.wgsl orders it, and one instanced draw blends the splats from the
// farthest to the nearest. Blending happens in display colors, as in training. A full-screen pass
// then puts the result over the scene.

struct Projected {
    // Pixels from the top left corner.
    center: vec2<f32>,
    // Standard deviations along the two axes of the ellipse in pixels, 2 x f16 each.
    axes: vec2<u32>,
    // f16 display-encoded rgb and opacity.
    color: vec2<u32>,
    // Meters along the view direction.
    depth: f32,
    // Number of the splat over all placements, from 1; 0 when it is not drawn.
    id: u32,
}

struct SplatView {
    // Viewport in pixels.
    size: vec2<f32>,
    near: f32,
    // Entries of the projected list in use.
    count: u32,
    // Pixels per meter at 1 m.
    focal: f32,
}

const CUTOFF: f32 = 3.0;
// Splats per instance of the draw: one instance per splat costs more vertex time.
const BATCH: u32 = 1024u;

// Standard deviations until a splat fades below 1/255.
fn reach(opacity: f32) -> f32 {
    return min(CUTOFF, sqrt(2.0 * log(max(opacity * 255.0, 1.0))));
}

// Two 16-bit floats, by hand: some Vulkan drivers lack the built-in conversions.
fn halves(p: u32) -> vec2<f32> {
    let h = vec2<u32>(p & 0xffffu, p >> 16u);
    let bits = h & vec2<u32>(0x7fffu);
    // Moves the exponent from a bias of 15 to one of 127. Below the smallest exponent the value is
    // a plain count of 2^-24.
    let normal = bitcast<vec2<f32>>(bits << vec2<u32>(13u)) * 5.192296858534828e33;
    let size = select(normal, vec2<f32>(bits) * 5.9604644775390625e-8, bits < vec2<u32>(0x400u));
    return select(size, -size, h >= vec2<u32>(0x8000u));
}

// Rounds to the nearest; values below 2^-14 become 0.
fn to_halves(v: vec2<f32>) -> u32 {
    let small = min(abs(v), vec2<f32>(65504.0)) * 1.925929944387236e-34;
    let bits = (bitcast<vec2<u32>>(small) + 0x1000u) >> vec2<u32>(13u);
    let h = select(vec2<u32>(0u), bits, abs(v) >= vec2<f32>(6.103515625e-5)) | select(vec2<u32>(0u), vec2<u32>(0x8000u), v < vec2<f32>(0.0));
    return h.x | (h.y << 16u);
}

//@ project
struct SplatParams {
    // Rows of splat space to camera space (x right, y up, z forward, in meters).
    r0: vec4<f32>,
    r1: vec4<f32>,
    r2: vec4<f32>,
    // xyz: the eye in splat space. w: pixels per meter at 1 m.
    eye: vec4<f32>,
    // x: degree of the spherical harmonics. y: words of coefficients per splat. z: flags below.
    // w: number of the first splat.
    info: vec4<u32>,
}
const ANTIALIASED: u32 = 1u;
const LINEAR: u32 = 2u;

// `PackedSplat` of dt-io.
struct Splat {
    x: f32,
    y: f32,
    z: f32,
    rotation: u32,
    scale_xy: u32,
    scale_z_sh: u32,
    color_rg: u32,
    color_b_opacity: u32,
}

@group(0) @binding(0) var<uniform> view: SplatView;
@group(0) @binding(1) var<uniform> params: SplatParams;
@group(0) @binding(2) var<storage, read> splats: array<Splat>;
@group(0) @binding(3) var<storage, read> sh: array<u32>;
// Visible chunks: first splat, splats to draw, first place in the projected list.
@group(0) @binding(4) var<storage, read> items: array<vec4<u32>>;
@group(0) @binding(5) var<storage, read_write> projected: array<Projected>;
@group(0) @binding(6) var<storage, read_write> keys: array<u32>;
// Arguments of the indexed indirect draw, then the count of splats that are drawn.
@group(0) @binding(7) var<storage, read_write> args: array<atomic<u32>, 6>;

// Sorts behind every splat that is drawn.
const HIDDEN: u32 = 0xfffffu;
// Pixel variance added to every splat, as in the reference rasterizer.
const BLUR: f32 = 0.3;
// Keys cover 20 octaves of distance from 2^-7 m up, 13 millionths apart.
const FIRST_OCTAVE: f32 = -7.0;
const OCTAVES: f32 = 20.0;

fn rotation_of(p: u32) -> mat3x3<f32> {
    let largest = p >> 30u;
    var v = vec4<f32>(0.0);
    var sum = 0.0;
    var k = 0u;
    for (var i = 0u; i < 4u; i++) {
        if (i != largest) {
            let c = (f32((p >> (10u * k)) & 1023u) - 512.0) / 511.0 * 0.70710678;
            v[i] = c;
            sum += c * c;
            k += 1u;
        }
    }
    v[largest] = sqrt(max(1.0 - sum, 0.0));
    let q = normalize(v);
    return mat3x3<f32>(
        1.0 - 2.0 * (q.y * q.y + q.z * q.z), 2.0 * (q.x * q.y + q.w * q.z), 2.0 * (q.x * q.z - q.w * q.y),
        2.0 * (q.x * q.y - q.w * q.z), 1.0 - 2.0 * (q.x * q.x + q.z * q.z), 2.0 * (q.y * q.z + q.w * q.x),
        2.0 * (q.x * q.z + q.w * q.y), 2.0 * (q.y * q.z - q.w * q.x), 1.0 - 2.0 * (q.x * q.x + q.y * q.y),
    );
}

fn coefficient(base: u32, k: u32) -> vec3<f32> {
    var out = vec3<f32>(0.0);
    for (var c = 0u; c < 3u; c++) {
        let at = k * 3u + c;
        // Sign-extends the byte.
        out[c] = f32(bitcast<i32>(sh[base + (at >> 2u)] << (24u - 8u * (at & 3u))) >> 24u);
    }
    return out / 127.0;
}

// The view-dependent color along the unit vector `d` from the eye to the splat; the same basis as
// `sh_basis` in dt-io.
fn view_color(index: u32, d: vec3<f32>) -> vec3<f32> {
    let b = index * params.info.y;
    let x = d.x;
    let y = d.y;
    let z = d.z;
    var c = vec3<f32>(0.0);
    if (params.info.x >= 1u) {
        c += coefficient(b, 0u) * (-0.4886025 * y);
        c += coefficient(b, 1u) * (0.4886025 * z);
        c += coefficient(b, 2u) * (-0.4886025 * x);
    }
    let xx = x * x;
    let yy = y * y;
    let zz = z * z;
    if (params.info.x >= 2u) {
        c += coefficient(b, 3u) * (1.0925484 * x * y);
        c += coefficient(b, 4u) * (-1.0925484 * y * z);
        c += coefficient(b, 5u) * (0.31539157 * (2.0 * zz - xx - yy));
        c += coefficient(b, 6u) * (-1.0925484 * x * z);
        c += coefficient(b, 7u) * (0.5462742 * (xx - yy));
    }
    if (params.info.x >= 3u) {
        c += coefficient(b, 8u) * (-0.5900436 * y * (3.0 * xx - yy));
        c += coefficient(b, 9u) * (2.8906114 * x * y * z);
        c += coefficient(b, 10u) * (-0.4570458 * y * (4.0 * zz - xx - yy));
        c += coefficient(b, 11u) * (0.37317634 * z * (2.0 * zz - 3.0 * xx - 3.0 * yy));
        c += coefficient(b, 12u) * (-0.4570458 * x * (4.0 * zz - xx - yy));
        c += coefficient(b, 13u) * (1.4453057 * z * (xx - yy));
        c += coefficient(b, 14u) * (-0.5900436 * x * (xx - 3.0 * yy));
    }
    return c;
}

// Fills place `to` of the projected list; false when the splat cannot be seen.
fn project_splat(index: u32, to: u32) -> bool {
    let s = splats[index];
    let p = vec3<f32>(s.x, s.y, s.z);
    let v = vec3<f32>(dot(params.r0, vec4<f32>(p, 1.0)), dot(params.r1, vec4<f32>(p, 1.0)), dot(params.r2, vec4<f32>(p, 1.0)));
    if (v.z <= view.near) {
        return false;
    }
    let size_z_sh = halves(s.scale_z_sh);
    let size = vec3<f32>(halves(s.scale_xy), size_z_sh.x);
    // The ellipsoid's axes in camera space, one column each.
    let m = rotation_of(s.rotation);
    let ax = vec3<f32>(dot(params.r0.xyz, m[0]), dot(params.r0.xyz, m[1]), dot(params.r0.xyz, m[2])) * size;
    let ay = vec3<f32>(dot(params.r1.xyz, m[0]), dot(params.r1.xyz, m[1]), dot(params.r1.xyz, m[2])) * size;
    let az = vec3<f32>(dot(params.r2.xyz, m[0]), dot(params.r2.xyz, m[1]), dot(params.r2.xyz, m[2])) * size;
    // Leaves out ellipsoids that lie outside the view. The projection below is only good near the
    // middle of a splat: it would smear those beside the eye over the whole image.
    let edge = view.size * 0.5 / params.eye.w;
    let side = sign(v.xy);
    let past = abs(v.xy) - edge * v.z;
    let into = vec2<f32>(length(side.x * ax - edge.x * az), length(side.y * ay - edge.y * az));
    if (any(past > CUTOFF * into + 2.0 * v.z / params.eye.w)) {
        return false;
    }
    // Those axes through the derivative of the perspective projection, in pixels with y down.
    let f = params.eye.w / v.z;
    let bx = f * (ax - az * (v.x / v.z));
    let by = -f * (ay - az * (v.y / v.z));
    var a = dot(bx, bx);
    var c = dot(by, by);
    let b = dot(bx, by);

    let blue_opacity = vec2<f32>(halves(s.color_b_opacity).x, f32(s.color_b_opacity >> 16u) / 65535.0);
    var opacity = blue_opacity.y;
    if ((params.info.z & ANTIALIASED) != 0u) {
        // The blur widens small splats; dim them so that they add as much light as before.
        opacity *= sqrt(max(a * c - b * b, 0.0) / ((a + BLUR) * (c + BLUR) - b * b));
    }
    if (opacity < 1.0 / 255.0) {
        return false;
    }
    a += BLUR;
    c += BLUR;
    let center = view.size * 0.5 + vec2<f32>(v.x, -v.y) * f;
    let extent = reach(opacity) * sqrt(vec2<f32>(a, c));
    if (any(center + extent < vec2<f32>(0.0)) || any(center - extent > view.size)) {
        return false;
    }
    let spread = length(vec2<f32>(0.5 * (a - c), b));
    let angle = 0.5 * atan2(2.0 * b, a - c);
    let axis = vec2<f32>(cos(angle), sin(angle));
    // Wider ellipses than this come from splats next to the eye.
    let widest = 2.0 * max(view.size.x, view.size.y);
    let major = axis * min(sqrt(0.5 * (a + c) + spread), widest);
    let minor = vec2<f32>(-axis.y, axis.x) * min(sqrt(max(0.5 * (a + c) - spread, 0.0)), widest);

    var color = vec3<f32>(halves(s.color_rg), blue_opacity.x);
    color += view_color(index, normalize(p - params.eye.xyz)) * size_z_sh.y;
    color = max(color, vec3<f32>(0.0));
    if ((params.info.z & LINEAR) != 0u) {
        color = srgb_encode(color);
    }
    projected[to] = Projected(
        center,
        vec2<u32>(to_halves(major), to_halves(minor)),
        vec2<u32>(to_halves(color.rg), to_halves(vec2<f32>(color.b, opacity))),
        v.z,
        params.info.w + index,
    );
    // The farthest splat gets the smallest key.
    let t = clamp((log2(length(v)) - FIRST_OCTAVE) / OCTAVES, 0.0, 1.0);
    keys[to] = u32((1.0 - t) * f32(HIDDEN - 1u));
    return true;
}

// x runs over the splats of a chunk, 64 at a time, and y over the visible chunks.
@compute @workgroup_size(64)
fn project(@builtin(workgroup_id) wid: vec3<u32>, @builtin(local_invocation_index) lid: u32) {
    let item = items[wid.y];
    let n = wid.x * 64u + lid;
    var seen = false;
    if (n < item.y) {
        let to = item.z + n;
        seen = project_splat(item.x + n, to);
        if (!seen) {
            keys[to] = HIDDEN;
            projected[to].id = 0u;
        }
    }
    atomicAdd(&args[5], select(0u, 1u, seen));
}

// One instance per started batch.
@compute @workgroup_size(1)
fn count_batches() {
    atomicStore(&args[1], (atomicLoad(&args[5]) + BATCH - 1u) / BATCH);
}

//@ draw
@group(0) @binding(0) var<uniform> view: SplatView;
@group(0) @binding(1) var<storage, read> projected: array<Projected>;
@group(0) @binding(2) var<storage, read> order: array<u32>;

struct SplatOut {
    @builtin(position) pos: vec4<f32>,
    // Position on the ellipse in standard deviations.
    @location(0) uv: vec2<f32>,
    @location(1) @interpolate(flat) color: vec4<f32>,
    @location(2) @interpolate(flat) depth: f32,
}

struct SplatTargets {
    // Premultiplied display color.
    @location(0) color: vec4<f32>,
    // Premultiplied depth in meters. The target keeps only red; blending uses alpha.
    @location(1) depth: vec4<f32>,
}

@vertex
fn vs_splat(@builtin(vertex_index) vid: u32, @builtin(instance_index) iid: u32) -> SplatOut {
    // Four corners per splat, shared by its two triangles through the index buffer.
    let place = iid * BATCH + (vid >> 2u);
    var out: SplatOut;
    if (place >= view.count) {
        return out;
    }
    let s = projected[order[place]];
    // Splats that are not drawn sort last, in the final batch.
    if (s.id == 0u) {
        return out;
    }
    let corner = vec2<f32>(f32(vid & 1u), f32((vid >> 1u) & 1u)) * 2.0 - 1.0;
    let color = vec4<f32>(halves(s.color.x), halves(s.color.y));
    let uv = corner * reach(color.a);
    let at = s.center + halves(s.axes.x) * uv.x + halves(s.axes.y) * uv.y;
    // Reverse-Z: the near plane is at 1 and infinity at 0.
    out.pos = vec4<f32>(at.x / view.size.x * 2.0 - 1.0, 1.0 - at.y / view.size.y * 2.0, view.near / s.depth, 1.0);
    out.uv = uv;
    out.color = color;
    out.depth = s.depth;
    return out;
}

@fragment
fn fs_splat(v: SplatOut) -> SplatTargets {
    let r2 = dot(v.uv, v.uv);
    let alpha = min(v.color.a, 1.0) * exp(-0.5 * r2);
    if (r2 > CUTOFF * CUTOFF || alpha < 1.0 / 255.0) {
        discard;
    }
    return SplatTargets(vec4<f32>(v.color.rgb * alpha, alpha), vec4<f32>(v.depth * alpha, 0.0, 0.0, alpha));
}

//@ composite
@group(0) @binding(0) var<uniform> light: Lighting;
@group(0) @binding(1) var<uniform> view: SplatView;
@group(0) @binding(2) var splat_color: texture_2d<f32>;
@group(0) @binding(3) var splat_depth: texture_2d<f32>;
// Copy of the HDR target.
@group(0) @binding(4) var scene: texture_2d<f32>;

@vertex
fn vs_fullscreen(@builtin(vertex_index) vi: u32) -> @builtin(position) vec4<f32> {
    let uv = vec2<f32>(f32((vi << 1u) & 2u), f32(vi & 2u));
    return vec4<f32>(uv * 2.0 - 1.0, 0.0, 1.0);
}

// Mixes with what the scene will look like after tone mapping, and stores the scene color that
// tone mapping turns into the mix.
@fragment
fn fs_composite(@builtin(position) frag: vec4<f32>) -> @location(0) vec4<f32> {
    let p = vec2<i32>(frag.xy);
    let s = textureLoad(splat_color, p, 0);
    if (s.a <= 0.0) {
        discard;
    }
    let exposure = max(light.post.x, 1e-4);
    let behind = clamp(pbr_neutral(textureLoad(scene, p, 0).rgb * exposure), vec3<f32>(0.0), vec3<f32>(1.0));
    let mixed = s.rgb + (1.0 - s.a) * srgb_encode(behind);
    let shown = srgb_decode(clamp(mixed, vec3<f32>(0.0), vec3<f32>(1.0)));
    return vec4<f32>(undo_pbr_neutral(shown) / exposure, 1.0);
}

// Where splats hide most of the scene, their mean depth hides paths, particles and panels.
@fragment
fn fs_depth(@builtin(position) frag: vec4<f32>) -> @builtin(frag_depth) f32 {
    let p = vec2<i32>(frag.xy);
    let a = textureLoad(splat_color, p, 0).a;
    if (a <= 0.5) {
        discard;
    }
    return view.near * a / max(textureLoad(splat_depth, p, 0).x, 1e-6);
}

//@ pick
@group(0) @binding(0) var<uniform> view: SplatView;
@group(0) @binding(1) var<uniform> pick_at: vec4<u32>;
@group(0) @binding(2) var<storage, read> projected: array<Projected>;
@group(0) @binding(3) var<storage, read_write> under: Under;
// As pick.wgsl returns it: kind 3, depth bits, splat number; all 0 where splats hide nothing.
@group(0) @binding(4) var<storage, read_write> out: vec4<u32>;
@group(0) @binding(5) var splat_color: texture_2d<f32>;
@group(0) @binding(6) var splat_depth: texture_2d<f32>;
@group(0) @binding(7) var scene_depth: texture_depth_2d;

// Splats that can be compared under one pixel; more are left out.
const PLACE_BITS: u32 = 12u;
const PLACES: u32 = 1u << PLACE_BITS;

struct Layer {
    id: u32,
    alpha: f32,
    // From the eye, the order in which splats are drawn.
    distance: f32,
    pad: u32,
}

// The splats over the picked pixel.
struct Under {
    count: atomic<u32>,
    // The largest contribution, and in the low bits the place of its splat in `layers`.
    best: atomic<u32>,
    pad: vec2<u32>,
    layers: array<Layer, PLACES>,
}

fn picked_pixel() -> vec2<u32> {
    return min(pick_at.xy, textureDimensions(splat_color) - 1u);
}

// Lists the splats over the pixel. Those behind the scene are not drawn and do not count.
@compute @workgroup_size(256)
fn find_splats(@builtin(global_invocation_id) id: vec3<u32>) {
    if (id.x >= view.count) {
        return;
    }
    let s = projected[id.x];
    let pixel = picked_pixel();
    let d = vec2<f32>(pixel) + 0.5 - s.center;
    let major = halves(s.axes.x);
    let minor = halves(s.axes.y);
    let uv = vec2<f32>(dot(d, major) / max(dot(major, major), 1e-9), dot(d, minor) / max(dot(minor, minor), 1e-9));
    let r2 = dot(uv, uv);
    let alpha = min(halves(s.color.y).y, 1.0) * exp(-0.5 * r2);
    if (s.id == 0u || r2 > CUTOFF * CUTOFF || alpha < 1.0 / 255.0) {
        return;
    }
    if (view.near / s.depth < textureLoad(scene_depth, pixel, 0)) {
        return;
    }
    let place = atomicAdd(&under.count, 1u);
    if (place < PLACES) {
        let ray = vec3<f32>((s.center - view.size * 0.5) / view.focal, 1.0);
        under.layers[place] = Layer(s.id, alpha, s.depth * length(ray), 0u);
    }
}

// What each of them adds to the pixel: its opacity times the light that those in front let through.
@compute @workgroup_size(256)
fn weigh_splats(@builtin(global_invocation_id) id: vec3<u32>) {
    let count = min(atomicLoad(&under.count), PLACES);
    if (id.x >= count) {
        return;
    }
    let own = under.layers[id.x];
    var light = own.alpha;
    for (var k = 0u; k < count; k++) {
        let other = under.layers[k];
        if (other.distance < own.distance || (other.distance == own.distance && k < id.x)) {
            light *= 1.0 - other.alpha;
        }
    }
    let score = u32(clamp(light, 0.0, 1.0) * f32((1u << (32u - PLACE_BITS)) - 1u));
    atomicMax(&under.best, (score << PLACE_BITS) | id.x);
}

@compute @workgroup_size(1)
fn name_splat() {
    let pixel = picked_pixel();
    let alpha = textureLoad(splat_color, pixel, 0).a;
    let count = atomicExchange(&under.count, 0u);
    let best = atomicExchange(&under.best, 0u);
    out = vec4<u32>(0u);
    if (alpha > 0.5 && count > 0u) {
        let depth = view.near * alpha / max(textureLoad(splat_depth, pixel, 0).x, 1e-6);
        out = vec4<u32>(3u, bitcast<u32>(depth), under.layers[best & (PLACES - 1u)].id, 0u);
    }
}
