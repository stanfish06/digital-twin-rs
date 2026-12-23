// Overlay: textured UI panels blended over the final image. Panels can be flat screen quads,
// 3D curved/tilted screen-space HUDs, or true 3D curved surfaces in world space with per-pixel
// reverse-Z scene occlusion. Backdrop blur, liquid glass, rim lighting and drop shadows evaluate
// either the analytic rounded-rect SDF or a per-panel R16Float silhouette SDF texture so arbitrary
// 2D shapes (parabolic arches, chamfers, polygons, SVG paths) work uniformly. The glass optics
// follow the WebGL2 lens of github.com/bilalgursen/liquid-glass (MIT).

struct Quad {
    // x, y, width, height in target pixels.
    rect: vec4<f32>,
    viewport: vec2<f32>,
    // Reverse-Z clip depth of the quad (flat/screen3d), or 0 for no depth test.
    depth: f32,
    occluded_alpha: f32,
    // Backdrop shape bounds x0, y0, x1, y1 in panel texture pixels.
    shape: vec4<f32>,
    // x: corner radius (texture px). y: blur radius (target px). z: glow radius (target px).
    // w: glow strength.
    style: vec4<f32>,
    // x: opacity. y: 1 with a backdrop. z: coarsest level of the blur chain. w: shadow offset (px).
    extra: vec4<f32>,
    // x: 0 no glass, 1 card bend, 2 lens bend. y: refraction (px). z: card depth share or lens
    // bevel (px). w: bend curve.
    glass: vec4<f32>,
    // x: dispersion. y: saturation. z: lens light. w: quad padding for the shadow (px).
    glass2: vec4<f32>,
    // sRGB colours with alpha: the tint (alpha = cover), the line inside the rim, the edge outline.
    tint: vec4<f32>,
    line: vec4<f32>,
    outline: vec4<f32>,
    // x: line width, y: outline width (px). z: shadow opacity. w: shadow softness (px).
    shadow: vec4<f32>,
    // Custom silhouette SDF domain [x0, y0, x1, y1] in panel texture pixels.
    sdf_bounds: vec4<f32>,
    // x: surface mode (0 flat, 1 screen3d, 2 world3d). y: bend_rad. z: curve_y_rad.
    // w: metric_x (Screen3d focal distance in px, or World3d texture width in m).
    surface: vec4<f32>,
    // x: pitch_rad. y: yaw_rad. z: tessellation cols. w: tessellation rows.
    surface2: vec4<f32>,
    // x: metric_y (World3d texture height in m). y: 1 when using shape_sdf texture.
    // z, w: UV padding for World3d shadow reach.
    surface3: vec4<f32>,
    // Column-major view_proj * panel_model for World3d surfaces.
    world_mvp: mat4x4<f32>,
    // x: cell side, y: cell origin (texture px). z: tones of a dithered backdrop, 0 for none.
    // w: share of the cells drawn.
    dither: vec4<f32>,
    // sRGB colours of the darkest and the lightest tone.
    dither_dark: vec4<f32>,
    dither_light: vec4<f32>,
}

@group(0) @binding(0) var<uniform> quad: Quad;
@group(0) @binding(1) var panel: texture_2d<f32>;
@group(0) @binding(2) var lin: sampler;
@group(0) @binding(3) var scene_depth: texture_2d<f32>;
// Half-resolution blurred frame with a mip chain; level L has texels of 2^(L + 1) target pixels.
@group(0) @binding(4) var backdrop: texture_2d<f32>;
// Per-panel R16Float signed distance field (in texture pixels) for custom silhouettes.
@group(0) @binding(5) var shape_sdf: texture_2d<f32>;

const LUMA: vec3<f32> = vec3<f32>(0.2126, 0.7152, 0.0722);

struct VsOut {
    @builtin(position) pos: vec4<f32>,
    @location(0) uv: vec2<f32>,
    @location(1) depth_z: f32,
}

// Local curved surface point for texture UV on a surface of size `size` (px or meters).
fn curved_local(uv: vec2<f32>, size: vec2<f32>, bend_rad: f32, curve_y_rad: f32) -> vec3<f32> {
    let lx = (uv.x - 0.5) * size.x;
    let ly = (uv.y - 0.5) * size.y;
    var x1 = lx;
    var z1 = 0.0;
    if (abs(bend_rad) > 1e-4) {
        let rx = size.x / bend_rad;
        let ax = (uv.x - 0.5) * bend_rad;
        x1 = rx * sin(ax);
        z1 = -rx * (1.0 - cos(ax));
    }
    var y1 = ly;
    var z2 = z1;
    if (abs(curve_y_rad) > 1e-4) {
        let ry = size.y / curve_y_rad;
        let ay = (uv.y - 0.5) * curve_y_rad;
        y1 = ry * sin(ay);
        z2 = z1 - ry * (1.0 - cos(ay));
    }
    return vec3<f32>(x1, y1, z2);
}

// Triangle-list grid of `cols * rows` quads (6 vertices per cell), grown by shadow padding.
@vertex
fn vs_overlay(@builtin(vertex_index) vi: u32) -> VsOut {
    let cols = max(u32(quad.surface2.z), 1u);
    let rows = max(u32(quad.surface2.w), 1u);
    let cell = vi / 6u;
    let tri = vi % 6u;
    let cx = cell % cols;
    let cy = cell / cols;
    var ox = 0u;
    var oy = 0u;
    if (tri == 1u || tri == 3u || tri == 4u) {
        ox = 1u;
    }
    if (tri == 2u || tri == 4u || tri == 5u) {
        oy = 1u;
    }
    let frac = vec2<f32>(f32(cx + ox) / f32(cols), f32(cy + oy) / f32(rows));

    var out: VsOut;
    let mode = quad.surface.x;
    if (mode > 1.5) {
        // World3d: true 3D curved surface projected by view_proj * panel_model.
        let pad_uv = vec2<f32>(quad.surface3.z, quad.surface3.w);
        let uv = mix(-pad_uv, vec2<f32>(1.0) + pad_uv, frac);
        let p3 = curved_local(uv, vec2<f32>(quad.surface.w, quad.surface3.x), quad.surface.y, quad.surface.z);
        let clip = quad.world_mvp * vec4<f32>(p3, 1.0);
        let cw = max(clip.w, 1e-4);
        out.pos = vec4<f32>(clip.x, clip.y, 0.0, cw);
        out.uv = uv;
        out.depth_z = clip.z / cw;
    } else if (mode > 0.5) {
        // Screen3d: perspective-projected curved/tilted HUD around quad.rect.
        let pad = quad.glass2.w;
        let pad_uv = vec2<f32>(pad) / max(quad.rect.zw, vec2<f32>(1.0));
        let uv = mix(-pad_uv, vec2<f32>(1.0) + pad_uv, frac);
        let p3 = curved_local(uv, quad.rect.zw, quad.surface.y, quad.surface.z);
        let sp = sin(quad.surface2.x);
        let cp = cos(quad.surface2.x);
        let yr = p3.y * cp - p3.z * sp;
        let zr = p3.y * sp + p3.z * cp;
        let sy = sin(quad.surface2.y);
        let cy_a = cos(quad.surface2.y);
        let xf = p3.x * cy_a - zr * sy;
        let zf = p3.x * sy + zr * cy_a;
        let d = max(quad.surface.w, 1.0);
        let w_clip = max((d + zf) / d, 0.05);
        let center = quad.rect.xy + quad.rect.zw * 0.5;
        let sx = center.x + xf / w_clip;
        let sy_px = center.y + yr / w_clip;
        let ndc = vec2<f32>(sx / quad.viewport.x * 2.0 - 1.0, 1.0 - sy_px / quad.viewport.y * 2.0);
        out.pos = vec4<f32>(ndc * w_clip, 0.0, w_clip);
        out.uv = uv;
        out.depth_z = quad.depth;
    } else {
        // Flat 2D quad.
        let pad = quad.glass2.w;
        let px = quad.rect.xy - vec2<f32>(pad) + frac * (quad.rect.zw + vec2<f32>(2.0 * pad));
        out.pos = vec4<f32>(px.x / quad.viewport.x * 2.0 - 1.0, 1.0 - px.y / quad.viewport.y * 2.0, 0.0, 1.0);
        out.uv = (px - quad.rect.xy) / quad.rect.zw;
        out.depth_z = quad.depth;
    }
    return out;
}

fn srgb_to_linear(c: vec3<f32>) -> vec3<f32> {
    return select(pow((c + 0.055) / 1.055, vec3<f32>(2.4)), c / 12.92, c <= vec3<f32>(0.04045));
}

fn linear_to_srgb(c: vec3<f32>) -> vec3<f32> {
    let k = max(c, vec3<f32>(0.0));
    return select(1.055 * pow(k, vec3<f32>(1.0 / 2.4)) - 0.055, k * 12.92, k <= vec3<f32>(0.0031308));
}

// Panel texels are sRGB-encoded with straight alpha (vello's output); returns linear rgb.
// Transparent outside the texture (the shadow padding).
fn panel_texel(uv: vec2<f32>) -> vec4<f32> {
    if (any(uv < vec2<f32>(0.0)) || any(uv > vec2<f32>(1.0))) {
        return vec4<f32>(0.0);
    }
    let c = textureSampleLevel(panel, lin, uv, 0.0);
    return vec4<f32>(srgb_to_linear(c.rgb), c.a);
}

// Luminance-weighted panel content on three rings of 8 taps (a third, two thirds and the full
// radius, each ring turned 15 degrees from the last). Fewer rings leave ghost copies of thin lines.
// rgb: color weighted by luminance and alpha; a: the weights' sum.
fn glow_taps(uv: vec2<f32>, radius: f32, uv_per_px: vec2<f32>) -> vec4<f32> {
    var sum = vec4<f32>(0.0);
    var wsum = 0.0;
    for (var k = 0; k < 24; k = k + 1) {
        let ring = f32(k / 8);
        let ang = f32(k % 8) * 0.7853982 + ring * 0.2617994;
        let r = (ring + 1.0) / 3.0 * radius;
        let w = 1.0 - 0.3 * ring;
        let t = panel_texel(uv + vec2<f32>(cos(ang), sin(ang)) * r * uv_per_px);
        let l = clamp(dot(t.rgb, LUMA), 0.0, 1.0) * t.a;
        sum += vec4<f32>(t.rgb * l, l) * w;
        wsum += w;
    }
    return sum / wsum;
}

// Blurred frame at screen uv: a 3x3 tent of bilinear taps at the level matching the radius.
fn blurred(screen_uv: vec2<f32>, radius: f32) -> vec3<f32> {
    let lod = clamp(log2(max(radius, 1.0)) - 1.0, 0.0, quad.extra.z);
    let step = exp2(lod + 1.0) / quad.viewport;
    var c = vec3<f32>(0.0);
    for (var j = -1; j <= 1; j = j + 1) {
        for (var i = -1; i <= 1; i = i + 1) {
            let w = f32((2 - abs(i)) * (2 - abs(j)));
            c += textureSampleLevel(backdrop, lin, screen_uv + vec2<f32>(f32(i), f32(j)) * step, lod).rgb * w;
        }
    }
    return c / 16.0;
}

// Cell of texture pixel `tp` in the panel's dither grid.
fn dither_cell(tp: vec2<f32>) -> vec2<f32> {
    return floor((tp - vec2<f32>(quad.dither.y)) / quad.dither.x);
}

// 8x8 Bayer threshold of a cell, in (0, 1); `threshold` in dt-ui's dither.rs is the same matrix.
fn bayer(cell: vec2<f32>) -> f32 {
    let c = bitcast<vec2<u32>>(vec2<i32>(cell)) & vec2<u32>(7u);
    let q = c.x ^ c.y;
    var v = 0u;
    for (var b = 0u; b < 3u; b = b + 1u) {
        v = v | (((q >> b) & 1u) << (5u - (2u * b)));
        v = v | (((c.y >> b) & 1u) << (4u - (2u * b)));
    }
    return (f32(v) + 0.5) / 64.0;
}

// The frame behind texture pixel `tp` (at target pixel `at`), one luminance per cell, in
// `quad.dither.z` tones from dark to light. `scale` is texture px per target px.
fn dithered_scene(at: vec2<f32>, tp: vec2<f32>, scale: f32) -> vec3<f32> {
    let cell = dither_cell(tp);
    let centre = (cell + 0.5) * quad.dither.x + quad.dither.y;
    let lod = clamp(log2(max(quad.dither.x / scale, 1.0)) - 1.0, 0.0, quad.extra.z);
    let uv = (at + (centre - tp) / scale) / quad.viewport;
    let s = textureSampleLevel(backdrop, lin, uv, lod).rgb;
    let luma = clamp(linear_to_srgb(vec3<f32>(dot(s, LUMA))).x, 0.0, 1.0);
    let steps = quad.dither.z - 1.0;
    let low = min(floor(luma * steps), steps - 1.0);
    let up = step(bayer(cell), luma * steps - low);
    return srgb_to_linear(mix(quad.dither_dark.rgb, quad.dither_light.rgb, (low + up) / steps));
}

fn round_rect(p: vec2<f32>, half: vec2<f32>, r: f32) -> f32 {
    let q = abs(p) - half + vec2<f32>(r);
    return length(max(q, vec2<f32>(0.0))) + min(max(q.x, q.y), 0.0) - r;
}

// Signed distance in panel texture pixels: custom SDF texture when enabled, else analytic round_rect.
fn shape_dist_tex(tp: vec2<f32>, center: vec2<f32>, half: vec2<f32>, r: f32) -> f32 {
    if (quad.surface3.y > 0.5) {
        let b = quad.sdf_bounds;
        let suv = clamp((tp - b.xy) / max(b.zw - b.xy, vec2<f32>(1.0)), vec2<f32>(0.0), vec2<f32>(1.0));
        return textureSampleLevel(shape_sdf, lin, suv, 0.0).r;
    }
    return round_rect(tp - center, half, r);
}

// The reference darkens linear colour; on sRGB values the same factor is k^(1/2.2).
fn dim(k: f32) -> f32 {
    return pow(clamp(k, 0.0, 1.0), 1.0 / 2.2);
}

// Lens surface height over the bevel: 0 on the rim, 1 from `bevel` in.
fn lens_height(d: f32, bevel: f32) -> f32 {
    let t = pow(clamp(-d / bevel, 0.0, 1.0), 1.0 / 1.4);
    return sqrt(1.0 - (1.0 - t) * (1.0 - t));
}

// Frosted frame at screen pixel `at` bent by `bend`, colours read `split` apart along it.
fn bent(at: vec2<f32>, bend: vec2<f32>, split: f32, frost: f32) -> vec3<f32> {
    if (split <= 0.0) {
        return blurred((at + bend) / quad.viewport, frost);
    }
    return vec3<f32>(
        blurred((at + bend * (1.0 + split)) / quad.viewport, frost).r,
        blurred((at + bend) / quad.viewport, frost).g,
        blurred((at + bend * (1.0 - split)) / quad.viewport, frost).b);
}

struct GlassOut {
    // Linear rgb of the glass, its coverage, and the drop shadow's alpha outside it.
    rgb: vec3<f32>,
    cover: f32,
    shadow: f32,
}

// Liquid glass at target pixel `at`; `tp` is the point in panel texture pixels, `center` and `half`
// are the shape's centre and half size in texture pixels, and `scale` is texture px per target px.
fn liquid_glass(at: vec2<f32>, tp: vec2<f32>, center: vec2<f32>, half: vec2<f32>, r: f32, scale: f32) -> GlassOut {
    var out: GlassOut;
    let d = shape_dist_tex(tp, center, half, r) / scale;
    let p = (tp - center) / scale;
    let half_px = max(half / scale, vec2<f32>(1.0));
    let ny = p.y / half_px.y;
    let nx = p.x / half_px.x;

    // Drop shadow: tight + ambient, below the glass, stronger towards the bottom.
    if (quad.shadow.z > 0.0) {
        let soft = quad.shadow.w;
        let off = quad.extra.w;
        let v_fade = smoothstep(-0.1, 0.9, ny) * 0.92 + 0.08;
        let outside = smoothstep(-4.0, 14.0, d);
        let d_near = shape_dist_tex(tp - vec2<f32>(0.0, off * scale), center, half, r) / scale;
        let d_far = shape_dist_tex(tp - vec2<f32>(0.0, off * 1.6 * scale), center, half, r) / scale;
        let near = 1.0 - smoothstep(-6.0, soft, d_near);
        let far = 1.0 - smoothstep(-10.0, soft * 1.5, d_far);
        let sh = clamp((near + far) * quad.shadow.z * v_fade * outside, 0.0, 0.85);
        out.shadow = 1.0 - dim(1.0 - sh);
    }
    out.cover = 1.0 - smoothstep(-0.5, 0.5, d);
    if (out.cover <= 0.0) {
        return out;
    }

    let e = 1.0;
    let dx_d = shape_dist_tex(tp + vec2<f32>(e * scale, 0.0), center, half, r) / scale - d;
    let dy_d = shape_dist_tex(tp + vec2<f32>(0.0, e * scale), center, half, r) / scale - d;
    let dir = normalize(vec2<f32>(dx_d, dy_d) + 1e-6);
    let lens = quad.glass.x > 1.5;
    let bevel = quad.glass.z;
    var bend: vec2<f32>;
    var depth = 0.0;
    var normal = vec3<f32>(0.0, 0.0, 1.0);
    if (lens) {
        // Bevel bend: inwards, strongest on the rim.
        let h = lens_height(d, bevel);
        let gx = lens_height(d + dx_d, bevel) - h;
        let gy = lens_height(d + dy_d, bevel) - h;
        normal = normalize(vec3<f32>(-vec2<f32>(gx, gy) / e * 42.0, 1.0));
        depth = clamp(1.0 - h, 0.0, 1.0);
        let edge = 1.0 - smoothstep(0.0, bevel, -d);
        bend = -dir * quad.glass.y * pow(edge, quad.glass.w);
    } else {
        // Card bend: towards the centre, strongest at the rim, fading over `depth` of the half size.
        let ratio = clamp(1.0 - abs(d) / (min(half_px.x, half_px.y) * bevel), 0.0, 1.0);
        let k = pow(ratio, quad.glass.w) * smoothstep(1.5, -0.5, d);
        bend = -p / max(length(p), 1e-4) * k * quad.glass.y;
    }
    // The reference works on sRGB values from here on.
    var g = linear_to_srgb(bent(at, bend, quad.glass2.x * 0.35, quad.style.y));
    // Vibrancy.
    g = max(mix(vec3<f32>(dot(g, LUMA)), g, quad.glass2.y), vec3<f32>(0.0));
    let light = quad.glass2.z;
    if (light > 0.0) {
        // Top reflection.
        let top = (1.0 - smoothstep(-0.05, 0.75, ny)) * (1.0 - nx * 0.12) * 0.3 * 0.6 * light / 0.55;
        let k = 1.0 - vec3<f32>(1.0, 1.0, 0.72) * top;
        g *= pow(clamp(k, vec3<f32>(0.0), vec3<f32>(1.0)), vec3<f32>(1.0 / 2.2));
    }
    // Tint over what shows through.
    g = mix(g, quad.tint.rgb, quad.tint.a);
    if (light > 0.0) {
        let up = clamp(-dir.y, 0.0, 1.0);
        let right = clamp(dir.x, 0.0, 1.0);
        let left = clamp(-dir.x, 0.0, 1.0);
        let down = clamp(dir.y, 0.0, 1.0);
        // Inner shading: just inside the rim, a wide band on the left, a deep ring.
        let inner = 0.1 * light / 0.55;
        let inner_band = smoothstep(bevel * -0.19, bevel * -0.024, d);
        g *= dim(1.0 - inner_band * (up + left * 0.6 + right * 0.3 + down * 0.15) * inner * 2.2);
        let deep_band = smoothstep(bevel * -0.73, bevel * -0.13, d);
        g *= dim(1.0 - deep_band * left * inner * 2.0);
        let hx = (d + bevel * 0.45) / (bevel * 0.26);
        let ring = exp(-hx * hx);
        g *= dim(1.0 - ring * (right * 0.9 + up * 0.5 + left * 0.4 + down * 0.3) * inner * 1.5);
        // Rim light and fresnel from a studio light on the right.
        let fresnel = pow(clamp(1.0 - normal.z, 0.0, 1.0), 6.0);
        let rim_w = 1.1;
        let rim_line = 1.0 - smoothstep(0.0, rim_w * 1.6, abs(d + rim_w * 1.8));
        let fall = exp(-(p.y / 30.0) * (p.y / 30.0));
        let studio = right * right * fall * 0.9 + down * down * 0.2 + left * left * 0.55;
        g += vec3<f32>(rim_line * studio * light + fresnel * right * step(0.001, light));
        // Caustic: warm light gathering inside the bottom edge.
        g += vec3<f32>(1.0, 0.92, 0.86) * smoothstep(0.72, 0.98, depth) * down * 0.08 * light / 0.55;
    }
    // A line just inside the rim, then an outline on the very edge.
    let aa = 0.5;
    let lw = quad.shadow.x;
    if (lw > 0.0) {
        g = mix(g, quad.line.rgb, smoothstep(-lw - aa, -lw + aa, d) * quad.line.a);
    }
    let ow = quad.shadow.y;
    if (ow > 0.0) {
        g = mix(g, quad.outline.rgb, smoothstep(-ow - aa, -ow + aa, d) * quad.outline.a);
    }
    out.rgb = srgb_to_linear(clamp(g, vec3<f32>(0.0), vec3<f32>(1.0)));
    return out;
}

// Output is linear, straight alpha; the target is an sRGB view.
@fragment
fn fs_overlay(in: VsOut) -> @location(0) vec4<f32> {
    let tex = vec2<f32>(textureDimensions(panel, 0));
    let tp = in.uv * tex;
    // Derivatives in uniform control flow for perspective-correct anti-aliasing and glow taps.
    let fw_uv = fwidth(in.uv);
    let fw_tp = max(fwidth(tp.x), fwidth(tp.y));
    let flat_scale = max(tex.x / max(quad.rect.z, 1.0), 1e-4);
    let scale = select(flat_scale, max(fw_tp, 1e-4), quad.surface.x > 0.5);
    let uv_per_px = select(1.0 / max(quad.rect.zw, vec2<f32>(1.0)), max(fw_uv, vec2<f32>(1e-5)), quad.surface.x > 1.5);

    let c = panel_texel(in.uv);
    var rgb = c.rgb;
    var a = c.a;
    if (quad.style.z > 0.0 && quad.style.w > 0.0) {
        // Halo under the content: panel over halo.
        let g = glow_taps(in.uv, quad.style.z, uv_per_px);
        let h = clamp(g.a * quad.style.w * 3.0, 0.0, 1.0);
        let hc = g.rgb / max(g.a, 1e-4);
        let ha = a + h * (1.0 - a);
        if (ha > 0.0) {
            rgb = (rgb * a + hc * h * (1.0 - a)) / ha;
        }
        a = ha;
    }
    if (quad.extra.y > 0.5 && quad.glass.x > 0.5) {
        // Liquid glass under the panel content, and its shadow under both.
        let s = quad.shape;
        let center = 0.5 * (s.xy + s.zw);
        let half = 0.5 * abs(s.zw - s.xy);
        let r = clamp(quad.style.x, 0.0, min(half.x, half.y));
        let g = liquid_glass(in.pos.xy, tp, center, half, r, scale);
        let full = a + g.cover * (1.0 - a);
        if (full > 0.0) {
            rgb = (rgb * a + g.rgb * g.cover * (1.0 - a)) / full;
        }
        // Shadow is black: it only adds alpha where nothing else is.
        let total = full + g.shadow * (1.0 - full);
        if (total > 0.0) {
            rgb = rgb * full / total;
        }
        a = total;
    } else if (quad.extra.y > 0.5) {
        let s = quad.shape;
        let center = 0.5 * (s.xy + s.zw);
        let hs = 0.5 * abs(s.zw - s.xy);
        let r = clamp(quad.style.x, 0.0, min(hs.x, hs.y));
        let d = shape_dist_tex(tp, center, hs, r);
        // Anti-alias over one target pixel, measured in texture pixels.
        let cov = clamp(0.5 - d / scale, 0.0, 1.0);
        if (cov > 0.0) {
            var b: vec3<f32>;
            if (quad.dither.z > 0.5) {
                b = dithered_scene(in.pos.xy, tp, scale);
            } else {
                b = blurred(in.pos.xy / quad.viewport, quad.style.y);
            }
            let full = max(a, cov);
            rgb = mix(b, rgb, a / full);
            a = full;
        }
    }
    if (in.depth_z > 0.0) {
        let size = vec2<i32>(textureDimensions(scene_depth));
        let p = clamp(vec2<i32>(in.pos.xy), vec2<i32>(0), size - 1);
        if (textureLoad(scene_depth, p, 0).x > in.depth_z) {
            a *= quad.occluded_alpha;
        }
    }
    // An opening panel shows the cells below its progress.
    if (quad.dither.w < 1.0 && bayer(dither_cell(tp)) > quad.dither.w) {
        a = 0.0;
    }
    return vec4<f32>(rgb, a * quad.extra.x);
}
