// Part outlines: a full-screen pass added onto the HDR image after shading. A pixel takes the
// outline color of the nearest differently outlined instance among 8 directions x 5 radii: a
// crisp core within `outline_width` pixels and an exponential halo out to `outline_glow` pixels.
// Neighbours with the same outline color as the pixel's own instance count as the same part, so
// a part made of several instances gets one silhouette and nothing is drawn inside it.

struct Fx {
    outline_width: f32,
    outline_glow: f32,
    time: f32,
    inv_exposure: f32,
}

@group(0) @binding(0) var<uniform> fx: Fx;
@group(0) @binding(1) var vis_tex: texture_2d<u32>;
@group(0) @binding(2) var<storage, read> visible: array<vec2<u32>>;
// Per instance: x color, y flags, z outline (sRGB RGBA8, alpha = intensity), w unused.
@group(0) @binding(3) var<storage, read> states: array<vec4<u32>>;

const NONE: u32 = 0xffffffffu;
// Outline colors scale by this in HDR so they read bright after PBR Neutral tone mapping.
const OUTLINE_GAIN: f32 = 1.8;

const DIRS: array<vec2<f32>, 8> = array<vec2<f32>, 8>(
    vec2<f32>(1.0, 0.0), vec2<f32>(0.7071068, 0.7071068), vec2<f32>(0.0, 1.0), vec2<f32>(-0.7071068, 0.7071068),
    vec2<f32>(-1.0, 0.0), vec2<f32>(-0.7071068, -0.7071068), vec2<f32>(0.0, -1.0), vec2<f32>(0.7071068, -0.7071068),
);

@vertex
fn vs_fullscreen(@builtin(vertex_index) vi: u32) -> @builtin(position) vec4<f32> {
    let uv = vec2<f32>(f32((vi << 1u) & 2u), f32(vi & 2u));
    return vec4<f32>(uv * 2.0 - 1.0, 0.0, 1.0);
}

fn srgb_to_linear(c: vec3<f32>) -> vec3<f32> {
    return select(pow((c + 0.055) / 1.055, vec3<f32>(2.4)), c / 12.92, c <= vec3<f32>(0.04045));
}

fn instance_at(p: vec2<i32>, size: vec2<i32>) -> u32 {
    if (any(p < vec2<i32>(0)) || any(p >= size)) {
        return NONE;
    }
    let e = textureLoad(vis_tex, p, 0).x;
    if (e == 0u) {
        return NONE;
    }
    return visible[e - 1u].x;
}

fn outline_of(i: u32) -> u32 {
    if (i == NONE) {
        return 0u;
    }
    return states[i].z;
}

@fragment
fn fs_outline(@builtin(position) frag: vec4<f32>) -> @location(0) vec4<f32> {
    let size = vec2<i32>(textureDimensions(vis_tex));
    let own_instance = instance_at(vec2<i32>(frag.xy), size);
    let own = outline_of(own_instance);
    let width = max(fx.outline_width, 0.5);
    let glow = max(fx.outline_glow, width);
    let spread = max(glow - width, 1.0);
    var radii = array<f32, 5>(min(1.0, width), width, width + spread * 0.33, width + spread * 0.66, glow);
    var core = 0.0;
    var nearest = 1e9;
    var color = 0u;
    var hit_weight = 0.0;
    for (var k = 0; k < 5; k = k + 1) {
        let r = radii[k];
        // Halo weight of this ring: 1 at the core edge, e^-2 at the glow radius.
        let w = exp(-2.0 * max(r - width, 0.0) / spread);
        for (var d = 0; d < 8; d = d + 1) {
            let q = vec2<i32>(floor(frag.xy + DIRS[d] * r));
            let other = instance_at(q, size);
            if (other == own_instance) {
                continue;
            }
            let o = outline_of(other);
            if ((o >> 24u) == 0u || o == own) {
                continue;
            }
            hit_weight += w;
            if (r <= width + 0.01) {
                core = 1.0;
            }
            if (r < nearest) {
                nearest = r;
                color = o;
            }
        }
    }
    if (color == 0u) {
        return vec4<f32>(0.0);
    }
    let c = unpack4x8unorm(color);
    // Next to a straight edge about 3 of the 8 directions hit on every ring.
    let halo = clamp(hit_weight / 3.0, 0.0, 1.0) * 0.7;
    let strength = max(core, halo) * c.a * OUTLINE_GAIN * fx.inv_exposure;
    return vec4<f32>(srgb_to_linear(c.rgb) * strength, 0.0);
}
