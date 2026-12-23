// Site maps for panels (record D46): textured triangles in one light, written as sRGB values with
// premultiplied alpha, the form in which vello takes images.

//@ draw
struct Area {
    middle: vec2<f32>,
    // Cosine and sine of the turn.
    turn: vec2<f32>,
    half_size: vec2<f32>,
    pad: vec2<f32>,
    // Linear color, and how much of it covers the map.
    tint: vec4<f32>,
}

struct View {
    clip: mat4x4<f32>,
    eye: vec4<f32>,
    // To the light.
    light: vec4<f32>,
    // Scale times cosine and sine of the model's turn, the scale, and the number of areas.
    model: vec4<f32>,
    // `MAX_MAP_AREAS`.
    areas: array<Area, 64>,
}

struct Material {
    color: vec4<f32>,
    // x: alpha below which a pixel is a hole. y: 1 when the colors already hold the light.
    // z: 1 when alpha lets through what lies behind; else every pixel that is no hole is solid.
    style: vec4<f32>,
}

@group(0) @binding(0) var<uniform> view: View;
// One texel per object: sRGB tint and how much of it covers the object.
@group(0) @binding(1) var tints: texture_2d<f32>;
@group(1) @binding(0) var<uniform> material: Material;
@group(1) @binding(1) var image: texture_2d<f32>;
@group(1) @binding(2) var image_sampler: sampler;

struct Varyings {
    @builtin(position) clip: vec4<f32>,
    @location(0) position: vec3<f32>,
    @location(1) normal: vec3<f32>,
    @location(2) uv: vec2<f32>,
    @location(3) color: vec4<f32>,
    @location(4) @interpolate(flat) tint: vec4<f32>,
}

fn linear(c: vec3<f32>) -> vec3<f32> {
    return select(pow((c + 0.055) / 1.055, vec3(2.4)), c / 12.92, c <= vec3(0.04045));
}

fn srgb(c: vec3<f32>) -> vec3<f32> {
    let v = clamp(c, vec3(0.0), vec3(1.0));
    return select(1.055 * pow(v, vec3(1.0 / 2.4)) - 0.055, v * 12.92, v <= vec3(0.0031308));
}

fn turned(p: vec3<f32>) -> vec3<f32> {
    let m = view.model;
    return vec3(m.x * p.x - m.y * p.y, m.y * p.x + m.x * p.y, m.z * p.z);
}

@vertex
fn vs_map(
    @location(0) position: vec3<f32>,
    @location(1) normal: vec4<f32>,
    @location(2) uv: vec2<f32>,
    @location(3) color: vec4<f32>,
    @location(4) object: u32,
) -> Varyings {
    var out: Varyings;
    out.position = turned(position);
    out.clip = view.clip * vec4(out.position, 1.0);
    out.normal = turned(normal.xyz);
    out.uv = uv;
    out.color = vec4(linear(color.rgb), color.a);
    let width = textureDimensions(tints).x;
    let tint = textureLoad(tints, vec2(object % width, object / width), 0);
    out.tint = vec4(linear(tint.rgb), tint.a);
    return out;
}

// A tint keeps the light and dark of what it covers.
fn tinted(c: vec3<f32>, tint: vec4<f32>) -> vec3<f32> {
    let light = sqrt(dot(c, vec3(0.2126, 0.7152, 0.0722)));
    return mix(c, tint.rgb * (0.35 + light), tint.a);
}

@fragment
fn fs_map(in: Varyings) -> @location(0) vec4<f32> {
    let texel = textureSample(image, image_sampler, in.uv);
    let across = cross(dpdx(in.position), dpdy(in.position));
    let base = material.color * texel * in.color;
    if base.a < material.style.x {
        discard;
    }
    // Files without normals are shaded flat. Triangles are seen from both sides.
    var n = select(across, in.normal, dot(in.normal, in.normal) > 0.0);
    n = n / max(length(n), 1e-20);
    n = select(-n, n, dot(n, view.eye.xyz - in.position) >= 0.0);
    let day = 0.38 + 0.22 * n.z + 0.62 * max(dot(n, view.light.xyz), 0.0);
    var c = base.rgb * select(day, 1.0, material.style.y > 0.5);
    c = tinted(c, in.tint);
    for (var i = 0u; i < u32(view.model.w); i++) {
        let a = view.areas[i];
        let d = in.position.xy - a.middle;
        let own = vec2(a.turn.x * d.x + a.turn.y * d.y, a.turn.x * d.y - a.turn.y * d.x);
        if all(abs(own) <= a.half_size) {
            c = tinted(c, a.tint);
        }
    }
    let alpha = select(1.0, base.a, material.style.z > 0.5);
    return vec4(srgb(c) * alpha, alpha);
}

//@ mips
@group(0) @binding(0) var source: texture_2d<f32>;
@group(0) @binding(1) var source_sampler: sampler;

struct Corner {
    @builtin(position) clip: vec4<f32>,
    @location(0) uv: vec2<f32>,
}

@vertex
fn vs_mip(@builtin(vertex_index) i: u32) -> Corner {
    let uv = vec2(f32((i << 1u) & 2u), f32(i & 2u));
    return Corner(vec4(uv * vec2(2.0, -2.0) + vec2(-1.0, 1.0), 0.0, 1.0), uv);
}

@fragment
fn fs_mip(in: Corner) -> @location(0) vec4<f32> {
    return textureSampleLevel(source, source_sampler, in.uv, 0.0);
}
