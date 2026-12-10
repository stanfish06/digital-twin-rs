// Environment bake: equirect -> cube, cube mip chain, GGX prefilter, DFG lookup table.
// Text before the first "//@" is shared; each "//@ name" section becomes its own module with
// entry point `name`, since the sections bind different resources at the same slots.
// World is Z up. Cube faces follow the WebGPU convention (+X, -X, +Y, -Y, +Z, -Z).

const PI: f32 = 3.14159265;

struct Params {
    size: u32,
    mip: u32,
    roughness: f32,
    yaw: f32,
    src_size: u32,
    samples: u32,
    pad0: u32,
    pad1: u32,
}

fn face_dir(face: u32, x: u32, y: u32, size: u32) -> vec3<f32> {
    let u = 2.0 * (f32(x) + 0.5) / f32(size) - 1.0;
    let v = 2.0 * (f32(y) + 0.5) / f32(size) - 1.0;
    var d: vec3<f32>;
    switch face {
        case 0u: { d = vec3<f32>(1.0, -v, -u); }
        case 1u: { d = vec3<f32>(-1.0, -v, u); }
        case 2u: { d = vec3<f32>(u, 1.0, v); }
        case 3u: { d = vec3<f32>(u, -1.0, -v); }
        case 4u: { d = vec3<f32>(u, -v, 1.0); }
        default: { d = vec3<f32>(-u, -v, -1.0); }
    }
    return normalize(d);
}

fn hammersley(i: u32, n: u32) -> vec2<f32> {
    var b = i;
    b = (b << 16u) | (b >> 16u);
    b = ((b & 0x55555555u) << 1u) | ((b & 0xAAAAAAAAu) >> 1u);
    b = ((b & 0x33333333u) << 2u) | ((b & 0xCCCCCCCCu) >> 2u);
    b = ((b & 0x0F0F0F0Fu) << 4u) | ((b & 0xF0F0F0F0u) >> 4u);
    b = ((b & 0x00FF00FFu) << 8u) | ((b & 0xFF00FF00u) >> 8u);
    return vec2<f32>(f32(i) / f32(n), f32(b) * 2.3283064365386963e-10);
}

// GGX half vector around +Z for alpha a.
fn ggx_sample(xi: vec2<f32>, a: f32) -> vec3<f32> {
    let phi = 2.0 * PI * xi.x;
    let cos_t = sqrt((1.0 - xi.y) / (1.0 + (a * a - 1.0) * xi.y));
    let sin_t = sqrt(1.0 - cos_t * cos_t);
    return vec3<f32>(sin_t * cos(phi), sin_t * sin(phi), cos_t);
}

fn basis(n: vec3<f32>) -> mat3x3<f32> {
    var up = vec3<f32>(0.0, 0.0, 1.0);
    if (abs(n.z) > 0.999) {
        up = vec3<f32>(1.0, 0.0, 0.0);
    }
    let t = normalize(cross(up, n));
    let b = cross(n, t);
    return mat3x3<f32>(t, b, n);
}

@group(0) @binding(0) var<uniform> params: Params;

//@ to_cube
@group(0) @binding(1) var equirect: texture_2d<f32>;
@group(0) @binding(2) var cube_out: texture_storage_2d_array<rgba16float, write>;

fn equirect_load(px: vec2<i32>, dims: vec2<i32>) -> vec3<f32> {
    let x = ((px.x % dims.x) + dims.x) % dims.x;
    let y = clamp(px.y, 0, dims.y - 1);
    return textureLoad(equirect, vec2<i32>(x, y), 0).rgb;
}

// Bilinear lookup with horizontal wrap; rgba32float is not filterable in WebGPU core.
fn equirect_sample(d: vec3<f32>) -> vec3<f32> {
    let dims = vec2<i32>(textureDimensions(equirect));
    let lon = atan2(d.y, d.x);
    let lat = asin(clamp(d.z, -1.0, 1.0));
    let uv = vec2<f32>((lon + PI) / (2.0 * PI), (0.5 * PI - lat) / PI);
    let p = uv * vec2<f32>(dims) - 0.5;
    let i = vec2<i32>(floor(p));
    let f = p - floor(p);
    let a = equirect_load(i, dims);
    let b = equirect_load(i + vec2<i32>(1, 0), dims);
    let c = equirect_load(i + vec2<i32>(0, 1), dims);
    let e = equirect_load(i + vec2<i32>(1, 1), dims);
    return mix(mix(a, b, f.x), mix(c, e, f.x), f.y);
}

@compute @workgroup_size(8, 8, 1)
fn to_cube(@builtin(global_invocation_id) id: vec3<u32>) {
    if (id.x >= params.size || id.y >= params.size) {
        return;
    }
    // Undo the yaw: the texel seen in world direction d comes from image direction R(-yaw) d.
    let c = cos(params.yaw);
    let s = sin(params.yaw);
    // Supersample 2x2 so a 512 face does not alias a 2k-4k source.
    var acc = vec3<f32>(0.0);
    for (var k = 0u; k < 4u; k = k + 1u) {
        let o = (vec2<f32>(f32(k & 1u), f32(k >> 1u)) - 0.5) * 0.5;
        let u = 2.0 * (f32(id.x) + 0.5 + o.x) / f32(params.size) - 1.0;
        let v = 2.0 * (f32(id.y) + 0.5 + o.y) / f32(params.size) - 1.0;
        var q: vec3<f32>;
        switch id.z {
            case 0u: { q = vec3<f32>(1.0, -v, -u); }
            case 1u: { q = vec3<f32>(-1.0, -v, u); }
            case 2u: { q = vec3<f32>(u, 1.0, v); }
            case 3u: { q = vec3<f32>(u, -1.0, -v); }
            case 4u: { q = vec3<f32>(u, -v, 1.0); }
            default: { q = vec3<f32>(-u, -v, -1.0); }
        }
        q = normalize(q);
        acc += equirect_sample(vec3<f32>(c * q.x + s * q.y, -s * q.x + c * q.y, q.z));
    }
    textureStore(cube_out, vec2<u32>(id.xy), id.z, vec4<f32>(acc * 0.25, 1.0));
}

//@ downsample
@group(0) @binding(1) var cube_prev: texture_2d_array<f32>;
@group(0) @binding(2) var cube_out: texture_storage_2d_array<rgba16float, write>;

@compute @workgroup_size(8, 8, 1)
fn downsample(@builtin(global_invocation_id) id: vec3<u32>) {
    if (id.x >= params.size || id.y >= params.size) {
        return;
    }
    let p = vec2<i32>(id.xy) * 2;
    let f = i32(id.z);
    let c = textureLoad(cube_prev, p, f, 0) + textureLoad(cube_prev, p + vec2<i32>(1, 0), f, 0)
        + textureLoad(cube_prev, p + vec2<i32>(0, 1), f, 0) + textureLoad(cube_prev, p + vec2<i32>(1, 1), f, 0);
    textureStore(cube_out, vec2<u32>(id.xy), id.z, c * 0.25);
}

//@ prefilter

@group(0) @binding(1) var sky: texture_cube<f32>;
@group(0) @binding(2) var sky_sampler: sampler;
@group(0) @binding(3) var spec_out: texture_storage_2d_array<rgba16float, write>;

@compute @workgroup_size(8, 8, 1)
fn prefilter(@builtin(global_invocation_id) id: vec3<u32>) {
    if (id.x >= params.size || id.y >= params.size) {
        return;
    }
    let n = face_dir(id.z, id.x, id.y, params.size);
    if (params.samples <= 1u) {
        let lod = log2(f32(params.src_size) / f32(params.size));
        textureStore(spec_out, vec2<u32>(id.xy), id.z, vec4<f32>(textureSampleLevel(sky, sky_sampler, n, lod).rgb, 1.0));
        return;
    }
    let a = params.roughness * params.roughness;
    let tbn = basis(n);
    // Filtered importance sampling: read the mip whose texel matches each sample's solid angle.
    let omega_p = 4.0 * PI / (6.0 * f32(params.src_size) * f32(params.src_size));
    var acc = vec3<f32>(0.0);
    var weight = 0.0;
    for (var i = 0u; i < params.samples; i = i + 1u) {
        let h = tbn * ggx_sample(hammersley(i, params.samples), a);
        let l = 2.0 * dot(n, h) * h - n;
        let nol = dot(n, l);
        if (nol > 0.0) {
            let noh = max(dot(n, h), 0.0);
            let d = a * a / (PI * pow(noh * noh * (a * a - 1.0) + 1.0, 2.0));
            let pdf = d / 4.0 + 1e-6;
            let omega_s = 1.0 / (f32(params.samples) * pdf);
            let lod = max(0.5 * log2(omega_s / omega_p) + 1.0, 0.0);
            acc += textureSampleLevel(sky, sky_sampler, l, lod).rgb * nol;
            weight += nol;
        }
    }
    textureStore(spec_out, vec2<u32>(id.xy), id.z, vec4<f32>(acc / max(weight, 1e-6), 1.0));
}

//@ integrate_dfg

@group(0) @binding(1) var dfg_out: texture_storage_2d<rgba16float, write>;

fn v_smith_ggx_correlated(nov: f32, nol: f32, a: f32) -> f32 {
    let a2 = a * a;
    let gv = nol * sqrt(nov * nov * (1.0 - a2) + a2);
    let gl = nov * sqrt(nol * nol * (1.0 - a2) + a2);
    return 0.5 / (gv + gl);
}

// x: NoV, y: perceptual roughness. Output r = sum (1 - Fc) G_vis, g = sum Fc G_vis, so the
// single-scattering specular is F0 * r + g and its albedo is r + g.
@compute @workgroup_size(8, 8, 1)
fn integrate_dfg(@builtin(global_invocation_id) id: vec3<u32>) {
    if (id.x >= params.size || id.y >= params.size) {
        return;
    }
    let nov = max((f32(id.x) + 0.5) / f32(params.size), 1e-3);
    let r = (f32(id.y) + 0.5) / f32(params.size);
    let a = r * r;
    let v = vec3<f32>(sqrt(1.0 - nov * nov), 0.0, nov);
    var acc = vec2<f32>(0.0);
    for (var i = 0u; i < params.samples; i = i + 1u) {
        let h = ggx_sample(hammersley(i, params.samples), a);
        let l = 2.0 * dot(v, h) * h - v;
        let nol = clamp(l.z, 0.0, 1.0);
        let noh = clamp(h.z, 0.0, 1.0);
        let voh = clamp(dot(v, h), 0.0, 1.0);
        if (nol > 0.0) {
            let g = v_smith_ggx_correlated(nov, nol, a) * 4.0 * voh * nol / max(noh, 1e-4);
            let fc = pow(1.0 - voh, 5.0);
            acc += vec2<f32>(g * (1.0 - fc), g * fc);
        }
    }
    acc /= f32(params.samples);
    textureStore(dfg_out, vec2<u32>(id.xy), vec4<f32>(acc, 0.0, 1.0));
}
