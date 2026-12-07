// Full-screen triangle and lighting shared by both shade passes. The including module declares
// the `camera` binding.

@group(2) @binding(0) var vis_tex: texture_2d<u32>;

@vertex
fn vs_fullscreen(@builtin(vertex_index) vi: u32) -> @builtin(position) vec4<f32> {
    let uv = vec2<f32>(f32((vi << 1u) & 2u), f32(vi & 2u));
    return vec4<f32>(uv * 2.0 - 1.0, 0.0, 1.0);
}

fn background(frag_y: f32) -> vec4<f32> {
    let t = frag_y / camera.params.y;
    return vec4<f32>(mix(vec3<f32>(0.55, 0.62, 0.70), vec3<f32>(0.16, 0.17, 0.19), t), 1.0);
}

// Palette color lit by the key light and a sky term; `n` faces the camera.
fn lit(color: u32, n: vec3<f32>) -> vec4<f32> {
    let base = camera.palette[color & 15u].rgb;
    let key = max(dot(n, camera.light.xyz), 0.0);
    let sky = 0.5 + 0.5 * n.z;
    return vec4<f32>(base * (0.12 + 0.28 * sky + 0.7 * key), 1.0);
}
