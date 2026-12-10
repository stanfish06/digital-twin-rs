// Overlay: textured screen rectangles (UI panels) blended over the final image. A quad with a
// depth fades where scene geometry is in front of it (reverse-Z: a larger depth is closer).

struct Quad {
    // x, y, width, height in target pixels.
    rect: vec4<f32>,
    viewport: vec2<f32>,
    // Reverse-Z clip depth of the quad, or 0 for no depth test.
    depth: f32,
    occluded_alpha: f32,
}

@group(0) @binding(0) var<uniform> quad: Quad;
@group(0) @binding(1) var panel: texture_2d<f32>;
@group(0) @binding(2) var lin: sampler;
@group(0) @binding(3) var scene_depth: texture_depth_2d;

struct VsOut {
    @builtin(position) pos: vec4<f32>,
    @location(0) uv: vec2<f32>,
}

// Four vertices as a triangle strip.
@vertex
fn vs_overlay(@builtin(vertex_index) vi: u32) -> VsOut {
    let uv = vec2<f32>(f32(vi & 1u), f32((vi >> 1u) & 1u));
    let px = quad.rect.xy + uv * quad.rect.zw;
    var out: VsOut;
    out.pos = vec4<f32>(px.x / quad.viewport.x * 2.0 - 1.0, 1.0 - px.y / quad.viewport.y * 2.0, 0.0, 1.0);
    out.uv = uv;
    return out;
}

fn srgb_to_linear(c: vec3<f32>) -> vec3<f32> {
    return select(pow((c + 0.055) / 1.055, vec3<f32>(2.4)), c / 12.92, c <= vec3<f32>(0.04045));
}

// Panel texels are sRGB-encoded with straight alpha (vello's output); the target is an sRGB view.
@fragment
fn fs_overlay(in: VsOut) -> @location(0) vec4<f32> {
    let c = textureSample(panel, lin, in.uv);
    var a = c.a;
    if (quad.depth > 0.0) {
        let size = vec2<i32>(textureDimensions(scene_depth));
        let p = clamp(vec2<i32>(in.pos.xy), vec2<i32>(0), size - 1);
        if (textureLoad(scene_depth, p, 0) > quad.depth) {
            a *= quad.occluded_alpha;
        }
    }
    return vec4<f32>(srgb_to_linear(c.rgb), a);
}
