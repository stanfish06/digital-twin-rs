// Ground-truth ambient occlusion (Jimenez et al. 2016) from the depth buffer, then a 5x5
// depth-aware blur, each a full-screen pass. Text before the first "//@" is shared by both.

@group(0) @binding(0) var<uniform> camera: Camera;
// Bound as unfilterable float and read through a nearest sampler: GLSL cannot fetch texels of a
// depth sampler, and a GL depth texture without a sampler object keeps a filter that reads as 0.
@group(0) @binding(1) var depth_tex: texture_2d<f32>;
@group(0) @binding(3) var depth_near: sampler;

@vertex
fn vs_fullscreen(@builtin(vertex_index) vi: u32) -> @builtin(position) vec4<f32> {
    let uv = vec2<f32>(f32((vi << 1u) & 2u), f32(vi & 2u));
    return vec4<f32>(uv * 2.0 - 1.0, 0.0, 1.0);
}

fn depth_at(p: vec2<i32>) -> f32 {
    let uv = (vec2<f32>(p) + 0.5) / vec2<f32>(textureDimensions(depth_tex));
    return textureSampleLevel(depth_tex, depth_near, uv, 0.0).x;
}

struct AoParams {
    // x: radius in meters. y: falloff start fraction. z: max radius in pixels. w: frame.
    p: vec4<f32>,
}

// View-space position (camera looks down -z) of pixel px with reverse-Z infinite depth d.
fn view_pos(px: vec2<f32>, d: f32) -> vec3<f32> {
    let z = camera.proj.y / max(d, 1e-7);
    let ndc = vec2<f32>(px.x / camera.params.x * 2.0 - 1.0, 1.0 - px.y / camera.params.y * 2.0);
    return vec3<f32>(ndc.x * camera.proj.w * camera.proj.z * z, ndc.y * camera.proj.z * z, -z);
}

fn load_pos(p: vec2<i32>) -> vec3<f32> {
    let dims = vec2<i32>(textureDimensions(depth_tex));
    let q = clamp(p, vec2<i32>(0), dims - 1);
    return view_pos(vec2<f32>(q) + 0.5, depth_at(q));
}

//@ gtao
@group(0) @binding(2) var<uniform> ao: AoParams;

fn fast_acos(x: f32) -> f32 {
    let ax = abs(x);
    var r = -0.156583 * ax + 1.5707963;
    r *= sqrt(1.0 - ax);
    return select(PI - r, r, x >= 0.0);
}

@fragment
fn fs_gtao(@builtin(position) frag: vec4<f32>) -> @location(0) f32 {
    let px = vec2<i32>(frag.xy);
    let d = depth_at(px);
    if (d <= 0.0) {
        return 1.0;
    }
    let pos = load_pos(px);
    // Normal from the smaller of the two depth differences on each axis, so edges stay sharp.
    let l = load_pos(px - vec2<i32>(1, 0));
    let r = load_pos(px + vec2<i32>(1, 0));
    let t = load_pos(px - vec2<i32>(0, 1));
    let b = load_pos(px + vec2<i32>(0, 1));
    let dx = select(r - pos, pos - l, abs(pos.z - l.z) < abs(r.z - pos.z));
    let dy = select(b - pos, pos - t, abs(pos.z - t.z) < abs(b.z - pos.z));
    let n = normalize(cross(dy, dx));
    let v = normalize(-pos);

    let radius = ao.p.x;
    let px_per_m = camera.params.y / (2.0 * camera.proj.z * -pos.z);
    let radius_px = min(radius * px_per_m, ao.p.z);
    if (radius_px < 1.0) {
        return 1.0;
    }
    let noise = fract(52.9829189 * fract(dot(vec2<f32>(px), vec2<f32>(0.06711056, 0.00583715))));
    let noise2 = fract(noise * 7.13 + 0.31);
    let slices = 2;
    let steps = 6;
    let falloff_start = radius * ao.p.y;
    var vis = 0.0;
    for (var s = 0; s < slices; s = s + 1) {
        let phi = (f32(s) + noise) * PI / f32(slices);
        let omega = vec2<f32>(cos(phi), -sin(phi));
        let dir = vec3<f32>(omega.x, -omega.y, 0.0);
        let ortho = dir - v * dot(dir, v);
        let axis = cross(dir, v);
        let proj_n = n - axis * dot(n, axis);
        let proj_len = length(proj_n);
        let sgn = sign(dot(ortho, proj_n));
        let cos_n = clamp(dot(proj_n, v) / max(proj_len, 1e-5), 0.0, 1.0);
        let nang = sgn * fast_acos(cos_n);
        var hcos = vec2<f32>(-1.0, -1.0);
        for (var side = 0; side < 2; side = side + 1) {
            let sd = select(-1.0, 1.0, side == 0);
            for (var k = 0; k < steps; k = k + 1) {
                let st = (f32(k) + noise2) / f32(steps);
                let off = omega * sd * max(st * st * radius_px, 1.0 + f32(k));
                let sp = load_pos(px + vec2<i32>(round(off)));
                let dv = sp - pos;
                let len = length(dv);
                let c = dot(dv / max(len, 1e-5), v);
                let w = clamp((radius - len) / max(radius - falloff_start, 1e-4), 0.0, 1.0);
                let cw = mix(-1.0, c, w);
                if (side == 0) {
                    hcos.x = max(hcos.x, cw);
                } else {
                    hcos.y = max(hcos.y, cw);
                }
            }
        }
        // Horizon angles on both sides, clamped to the normal's hemisphere.
        let h0 = nang + max(-fast_acos(hcos.y) - nang, -PI * 0.5);
        let h1 = nang + min(fast_acos(hcos.x) - nang, PI * 0.5);
        let sin_n = sin(nang);
        let a0 = (cos_n + 2.0 * h0 * sin_n - cos(2.0 * h0 - nang)) * 0.25;
        let a1 = (cos_n + 2.0 * h1 * sin_n - cos(2.0 * h1 - nang)) * 0.25;
        vis += proj_len * (a0 + a1);
    }
    return clamp(vis / f32(slices), 0.0, 1.0);
}

//@ blur
@group(0) @binding(2) var ao_in: texture_2d<f32>;

@fragment
fn fs_blur(@builtin(position) frag: vec4<f32>) -> @location(0) f32 {
    let dims = textureDimensions(depth_tex);
    let px = vec2<i32>(frag.xy);
    let d0 = depth_at(px);
    if (d0 <= 0.0) {
        return 1.0;
    }
    let z0 = camera.proj.y / d0;
    var sum = 0.0;
    var wsum = 0.0;
    for (var y = -2; y <= 2; y = y + 1) {
        for (var x = -2; x <= 2; x = x + 1) {
            let q = clamp(px + vec2<i32>(x, y), vec2<i32>(0), vec2<i32>(dims) - 1);
            let z = camera.proj.y / max(depth_at(q), 1e-7);
            let w = exp(-abs(z - z0) / (0.02 * z0));
            sum += textureLoad(ao_in, q, 0).r * w;
            wsum += w;
        }
    }
    return sum / max(wsum, 1e-5);
}
