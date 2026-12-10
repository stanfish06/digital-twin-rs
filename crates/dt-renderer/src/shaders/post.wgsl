// Post: exposure and Khronos PBR Neutral tone mapping into an sRGB target, then FXAA. The
// downsample section builds the backdrop blur chain for overlays from the tone-mapped image.

@vertex
fn vs_fullscreen(@builtin(vertex_index) vi: u32) -> @builtin(position) vec4<f32> {
    let uv = vec2<f32>(f32((vi << 1u) & 2u), f32(vi & 2u));
    return vec4<f32>(uv * 2.0 - 1.0, 0.0, 1.0);
}

//@ tonemap
@group(0) @binding(0) var<uniform> light: Lighting;
@group(0) @binding(1) var hdr: texture_2d<f32>;

// Khronos PBR Neutral: hue-preserving, keeps base colors under normal exposure unchanged.
fn pbr_neutral(c0: vec3<f32>) -> vec3<f32> {
    let start = 0.8 - 0.04;
    let desat = 0.15;
    var c = c0;
    let x = min(c.r, min(c.g, c.b));
    let offset = select(0.04, x - 6.25 * x * x, x < 0.08);
    c -= offset;
    let peak = max(c.r, max(c.g, c.b));
    if (peak < start) {
        return c;
    }
    let d = 1.0 - start;
    let new_peak = 1.0 - d * d / (peak + d - start);
    c *= new_peak / peak;
    let g = 1.0 - 1.0 / (desat * (peak - new_peak) + 1.0);
    return mix(c, vec3<f32>(new_peak), g);
}

@fragment
fn fs_tonemap(@builtin(position) frag: vec4<f32>) -> @location(0) vec4<f32> {
    let c = textureLoad(hdr, vec2<i32>(frag.xy), 0).rgb * light.post.x;
    return vec4<f32>(clamp(pbr_neutral(c), vec3<f32>(0.0), vec3<f32>(1.0)), 1.0);
}

//@ fxaa
@group(0) @binding(0) var ldr: texture_2d<f32>;
@group(0) @binding(1) var lin: sampler;

fn luma(c: vec3<f32>) -> f32 {
    // Perceptual luma from linear color.
    return sqrt(dot(c, vec3<f32>(0.299, 0.587, 0.114)));
}

@fragment
fn fs_fxaa(@builtin(position) frag: vec4<f32>) -> @location(0) vec4<f32> {
    let dims = vec2<f32>(textureDimensions(ldr));
    let rcp = 1.0 / dims;
    let uv = frag.xy * rcp;
    let m = textureSampleLevel(ldr, lin, uv, 0.0).rgb;
    let l_nw = luma(textureSampleLevel(ldr, lin, uv + vec2<f32>(-1.0, -1.0) * rcp, 0.0).rgb);
    let l_ne = luma(textureSampleLevel(ldr, lin, uv + vec2<f32>(1.0, -1.0) * rcp, 0.0).rgb);
    let l_sw = luma(textureSampleLevel(ldr, lin, uv + vec2<f32>(-1.0, 1.0) * rcp, 0.0).rgb);
    let l_se = luma(textureSampleLevel(ldr, lin, uv + vec2<f32>(1.0, 1.0) * rcp, 0.0).rgb);
    let l_m = luma(m);
    let l_min = min(l_m, min(min(l_nw, l_ne), min(l_sw, l_se)));
    let l_max = max(l_m, max(max(l_nw, l_ne), max(l_sw, l_se)));
    if (l_max - l_min < max(0.0312, l_max * 0.125)) {
        return vec4<f32>(m, 1.0);
    }
    var dir = vec2<f32>(-((l_nw + l_ne) - (l_sw + l_se)), (l_nw + l_sw) - (l_ne + l_se));
    let reduce = max((l_nw + l_ne + l_sw + l_se) * 0.25 * (1.0 / 8.0), 1.0 / 128.0);
    let rcp_min = 1.0 / (min(abs(dir.x), abs(dir.y)) + reduce);
    dir = clamp(dir * rcp_min, vec2<f32>(-8.0), vec2<f32>(8.0)) * rcp;
    let a = 0.5 * (textureSampleLevel(ldr, lin, uv + dir * (1.0 / 3.0 - 0.5), 0.0).rgb
        + textureSampleLevel(ldr, lin, uv + dir * (2.0 / 3.0 - 0.5), 0.0).rgb);
    let b = a * 0.5 + 0.25 * (textureSampleLevel(ldr, lin, uv - dir * 0.5, 0.0).rgb
        + textureSampleLevel(ldr, lin, uv + dir * 0.5, 0.0).rgb);
    let l_b = luma(b);
    if (l_b < l_min || l_b > l_max) {
        return vec4<f32>(a, 1.0);
    }
    return vec4<f32>(b, 1.0);
}

//@ downsample
@group(0) @binding(0) var src: texture_2d<f32>;
@group(0) @binding(1) var lin: sampler;

// Dual-filter (Kawase) downsample to half size: the center and four diagonal bilinear taps one
// source texel away cover a 4x4 source block.
@fragment
fn fs_downsample(@builtin(position) frag: vec4<f32>) -> @location(0) vec4<f32> {
    let sd = vec2<f32>(textureDimensions(src));
    // Output size matches the chain's mip sizes: half the source, at least 1.
    let od = vec2<f32>(max(textureDimensions(src) / 2u, vec2<u32>(1u)));
    let uv = frag.xy / od;
    let h = 1.0 / sd;
    var c = textureSampleLevel(src, lin, uv, 0.0).rgb * 4.0;
    c += textureSampleLevel(src, lin, uv + vec2<f32>(-h.x, -h.y), 0.0).rgb;
    c += textureSampleLevel(src, lin, uv + vec2<f32>(h.x, -h.y), 0.0).rgb;
    c += textureSampleLevel(src, lin, uv + vec2<f32>(-h.x, h.y), 0.0).rgb;
    c += textureSampleLevel(src, lin, uv + vec2<f32>(h.x, h.y), 0.0).rgb;
    return vec4<f32>(c / 8.0, 1.0);
}
