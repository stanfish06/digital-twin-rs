// Pick: a 1x1 pass that reads the visibility and depth texels under one pixel and returns
// (instance index + 1, depth bits), or zeros over the background.

@group(0) @binding(0) var<uniform> pick_at: vec4<u32>;
@group(0) @binding(1) var vis_tex: texture_2d<u32>;
// Read through a nearest sampler, as in ao.wgsl.
@group(0) @binding(3) var depth_tex: texture_2d<f32>;
@group(0) @binding(4) var depth_near: sampler;

@vertex
fn vs_fullscreen(@builtin(vertex_index) vi: u32) -> @builtin(position) vec4<f32> {
    let uv = vec2<f32>(f32((vi << 1u) & 2u), f32(vi & 2u));
    return vec4<f32>(uv * 2.0 - 1.0, 0.0, 1.0);
}

@fragment
fn fs_pick() -> @location(0) vec4<u32> {
    let p = vec2<i32>(min(pick_at.xy, textureDimensions(vis_tex) - 1u));
    let entry = textureLoad(vis_tex, p, 0).x;
    if (entry == 0u) {
        return vec4<u32>(0u);
    }
    let instance = load_visible(entry - 1u).x;
    let uv = (vec2<f32>(p) + 0.5) / vec2<f32>(textureDimensions(depth_tex));
    let depth = textureSampleLevel(depth_tex, depth_near, uv, 0.0).x;
    return vec4<u32>(instance + 1u, bitcast<u32>(depth), 0u, 0u);
}
