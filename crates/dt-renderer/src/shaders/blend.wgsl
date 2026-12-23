// One picture turning into another (record D55). Both have the size of the target.

struct Blend {
    // Share of the new picture, 0 to 1.
    t: f32,
    // 0 fade, 1 dip, 2 dither, 3 wipe; `BlendStyle::index` in blend.rs.
    style: u32,
    // dither: side of a cell in pixels.
    cell: f32,
    _pad: f32,
    // dip: linear color between the pictures.
    color: vec4<f32>,
    // wipe: where the edge moves on the screen (y down), a unit vector.
    dir: vec2<f32>,
    size: vec2<f32>,
}

@group(0) @binding(0) var<uniform> blend: Blend;
@group(0) @binding(1) var before: texture_2d<f32>;
@group(0) @binding(2) var after: texture_2d<f32>;

// Width of the wipe's edge as a share of its way.
const EDGE: f32 = 0.18;

@vertex
fn vs_fullscreen(@builtin(vertex_index) vi: u32) -> @builtin(position) vec4<f32> {
    let uv = vec2<f32>(f32((vi << 1u) & 2u), f32(vi & 2u));
    return vec4<f32>(uv * 2.0 - 1.0, 0.0, 1.0);
}

@fragment
fn fs_blend(@builtin(position) frag: vec4<f32>) -> @location(0) vec4<f32> {
    let at = vec2<i32>(frag.xy);
    let a = textureLoad(before, at, 0).rgb;
    let b = textureLoad(after, at, 0).rgb;
    let t = clamp(blend.t, 0.0, 1.0);
    var c: vec3<f32>;
    switch blend.style {
        case 1u: {
            let up = smoothstep(0.0, 0.5, t);
            let down = smoothstep(0.5, 1.0, t);
            c = mix(mix(a, blend.color.rgb, up), b, down);
        }
        case 2u: {
            c = select(a, b, bayer(floor(frag.xy / blend.cell)) < t);
        }
        case 3u: {
            // 0 where the edge enters the picture and 1 where it leaves, for any direction.
            let reach = dot(abs(blend.dir), blend.size) * 0.5;
            let along = 0.5 + 0.5 * dot(frag.xy - blend.size * 0.5, blend.dir) / reach;
            let edge = smoothstep(0.0, 1.0, t) * (1.0 + EDGE);
            c = mix(b, a, smoothstep(edge - EDGE, edge, along));
        }
        default: {
            c = mix(a, b, smoothstep(0.0, 1.0, t));
        }
    }
    return vec4<f32>(c, 1.0);
}
