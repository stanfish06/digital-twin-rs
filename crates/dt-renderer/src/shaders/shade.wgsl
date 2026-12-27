// Shading pass: one full-screen triangle. Each pixel reads (visible entry, triangle) from the
// visibility buffer, intersects its view ray with that triangle to get barycentrics, rebuilds
// position, normal and their screen derivatives, evaluates the material and lights it.

@group(0) @binding(0) var<uniform> camera: Camera;

@group(1) @binding(1) var<uniform> light: Lighting;
@group(1) @binding(2) var vis_tex: texture_2d<u32>;
@group(1) @binding(3) var ao_tex: texture_2d<f32>;
@group(1) @binding(4) var shadow_map: texture_depth_2d_array;
@group(1) @binding(5) var shadow_cmp: sampler_comparison;
@group(1) @binding(6) var sky_cube: texture_cube<f32>;
@group(1) @binding(7) var spec_cube: texture_cube<f32>;
@group(1) @binding(8) var dfg_lut: texture_2d<f32>;
@group(1) @binding(9) var lin: sampler;

fn srgb_to_linear(c: vec3<f32>) -> vec3<f32> {
    return select(pow((c + 0.055) / 1.055, vec3<f32>(2.4)), c / 12.92, c <= vec3<f32>(0.04045));
}

@vertex
fn vs_fullscreen(@builtin(vertex_index) vi: u32) -> @builtin(position) vec4<f32> {
    let uv = vec2<f32>(f32((vi << 1u) & 2u), f32(vi & 2u));
    return vec4<f32>(uv * 2.0 - 1.0, 0.0, 1.0);
}

// World-space direction of the view ray through window position p (pixels).
fn view_ray(p: vec2<f32>) -> vec3<f32> {
    let ndc = vec2<f32>(p.x / camera.params.x * 2.0 - 1.0, 1.0 - p.y / camera.params.y * 2.0);
    let q = camera.inv_view_proj * vec4<f32>(ndc, 1.0, 1.0);
    return normalize(q.xyz / q.w - camera.eye.xyz);
}

// Barycentrics of the point where the ray (o, d) meets the plane of triangle (a, b, c).
fn ray_bary(o: vec3<f32>, d: vec3<f32>, a: vec3<f32>, b: vec3<f32>, c: vec3<f32>) -> vec3<f32> {
    let e1 = b - a;
    let e2 = c - a;
    let n = cross(e1, e2);
    let t = dot(a - o, n) / dot(d, n);
    let p = o + d * t - a;
    let d00 = dot(e1, e1);
    let d01 = dot(e1, e2);
    let d11 = dot(e2, e2);
    let d20 = dot(p, e1);
    let d21 = dot(p, e2);
    let den = d00 * d11 - d01 * d01;
    let v = (d11 * d20 - d01 * d21) / den;
    let w = (d00 * d21 - d01 * d20) / den;
    return vec3<f32>(1.0 - v - w, v, w);
}

fn sh_irradiance(n: vec3<f32>) -> vec3<f32> {
    let s = light.sh;
    let r = s[0].xyz * 0.282095
        + s[1].xyz * 0.488603 * n.y + s[2].xyz * 0.488603 * n.z + s[3].xyz * 0.488603 * n.x
        + s[4].xyz * 1.092548 * n.x * n.y + s[5].xyz * 1.092548 * n.y * n.z
        + s[6].xyz * 0.315392 * (3.0 * n.z * n.z - 1.0)
        + s[7].xyz * 1.092548 * n.x * n.z + s[8].xyz * 0.546274 * (n.x * n.x - n.y * n.y);
    return max(r, vec3<f32>(0.0));
}

// Interleaved gradient noise: per-pixel rotation for the PCF kernel.
fn ign(p: vec2<f32>) -> f32 {
    return fract(52.9829189 * fract(dot(p, vec2<f32>(0.06711056, 0.00583715))));
}

const POISSON: array<vec2<f32>, 12> = array<vec2<f32>, 12>(
    vec2<f32>(-0.326, -0.406), vec2<f32>(-0.840, -0.074), vec2<f32>(-0.696, 0.457),
    vec2<f32>(-0.203, 0.621), vec2<f32>(0.962, -0.195), vec2<f32>(0.473, -0.480),
    vec2<f32>(0.519, 0.767), vec2<f32>(0.185, -0.893), vec2<f32>(0.507, 0.064),
    vec2<f32>(0.896, 0.412), vec2<f32>(-0.322, -0.933), vec2<f32>(-0.792, -0.598),
);

fn sample_cascade(c: i32, p: vec3<f32>, ng: vec3<f32>, rot: f32) -> f32 {
    let texel = light.cascade_texel[c];
    // Normal offset scaled by the texel size removes acne without peter-panning thin parts.
    let nol = clamp(dot(ng, light.sun_dir.xyz), 0.0, 1.0);
    let offset = ng * texel * light.shadow.z * (1.0 - 0.5 * nol);
    let lp = light.cascade_vp[c] * vec4<f32>(p + offset, 1.0);
    let uv = vec2<f32>(lp.x * 0.5 + 0.5, 0.5 - lp.y * 0.5);
    let depth = lp.z - 0.0002;
    let texel_uv = light.shadow.y / light.shadow.x;
    let cs = vec2<f32>(cos(rot), sin(rot));
    var sum = 0.0;
    for (var i = 0; i < 12; i = i + 1) {
        let o = POISSON[i];
        let r = vec2<f32>(o.x * cs.x - o.y * cs.y, o.x * cs.y + o.y * cs.x);
        sum += textureSampleCompareLevel(shadow_map, shadow_cmp, uv + r * texel_uv, c, depth);
    }
    return sum / 12.0;
}

fn sun_shadow(p: vec3<f32>, ng: vec3<f32>, view_depth: f32, px: vec2<f32>) -> f32 {
    if (light.shadow.w < 0.5) {
        return 1.0;
    }
    if (view_depth >= light.cascade_far[3]) {
        return 1.0;
    }
    var c = 0;
    for (var k = 0; k < 3; k = k + 1) {
        if (view_depth >= light.cascade_far[k]) {
            c = k + 1;
        }
    }
    let rot = ign(px) * 6.2831853;
    var s = sample_cascade(c, p, ng, rot);
    // Blend into the next cascade over the last 10% of this one to hide the seam.
    let far = light.cascade_far[c];
    var begin = 0.0;
    if (c > 0) {
        begin = light.cascade_far[c - 1];
    }
    let t = (view_depth - begin) / (far - begin);
    if (t > 0.9) {
        let w = (t - 0.9) / 0.1;
        var next = 1.0;
        if (c < 3) {
            next = sample_cascade(c + 1, p, ng, rot);
        }
        s = mix(s, next, w);
    }
    return s;
}

fn cosmic_sky(d: vec3<f32>) -> vec3<f32> {
    let n = fbm(d + vec3<f32>(2.4, -1.7, 0.6), 3.0, 3).w;
    let band = smoothstep(-0.35, 0.45, d.z) * (1.0 - smoothstep(0.45, 0.95, d.z));
    let haze = smoothstep(-0.25, 0.45, n) * (0.28 + 0.72 * band);
    let navy = vec3<f32>(0.023, 0.028, 0.049);
    let glow = vec3<f32>(0.024, 0.045, 0.097);
    return mix(navy, glow, haze);
}

fn background(d: vec3<f32>) -> vec3<f32> {
    if (light.env.w > 0.5) {
        return cosmic_sky(d);
    }
    return textureSampleLevel(sky_cube, lin, d, 0.0).rgb * light.env.z;
}

@fragment
fn fs_shade(@builtin(position) frag: vec4<f32>) -> @location(0) vec4<f32> {
    let px = vec2<i32>(frag.xy);
    return shade(frag, textureLoad(vis_tex, px, 0).xy, textureLoad(ao_tex, px, 0).r);
}

// A see-through layer, blended over the solid scene. Ambient occlusion holds the solid scene's
// values, which are those of the surfaces behind.
@fragment
fn fs_shade_see_through(@builtin(position) frag: vec4<f32>) -> @location(0) vec4<f32> {
    let ids = textureLoad(vis_tex, vec2<i32>(frag.xy), 0).xy;
    if (ids.x == 0u) {
        discard;
    }
    let through = load_state(load_visible(ids.x - 1u).x).y >> STATE_SEE_THROUGH_SHIFT;
    // Blending an invisible surface with weight 0 would still round the color behind it.
    if (through == 255u) {
        discard;
    }
    return vec4<f32>(shade(frag, ids, 1.0).rgb, 1.0 - f32(through) / 255.0);
}

// Color of the surface `ids` (visible entry + 1, triangle) at window position `frag`.
fn shade(frag: vec4<f32>, ids: vec2<u32>, ao_raw: f32) -> vec4<f32> {
    let eye = camera.eye.xyz;
    let ray = view_ray(frag.xy);
    if (ids.x == 0u) {
        return vec4<f32>(background(ray), 1.0);
    }
    let item = load_visible(ids.x - 1u);
    let inst = load_instance(item.x);
    let cl = load_cluster(item.y);
    let packed = load_triangle(cl.triangle_offset + ids.y);
    var la: vec3<f32>;
    var lb: vec3<f32>;
    var lc: vec3<f32>;
    var na: vec3<f32>;
    var nb: vec3<f32>;
    var nc: vec3<f32>;
    {
        let va = load_vertex(load_cluster_vertex(cl.vertex_offset + (packed & 0xffu)));
        let vb = load_vertex(load_cluster_vertex(cl.vertex_offset + ((packed >> 8u) & 0xffu)));
        let vc = load_vertex(load_cluster_vertex(cl.vertex_offset + ((packed >> 16u) & 0xffu)));
        la = bitcast<vec3<f32>>(va.xyz);
        lb = bitcast<vec3<f32>>(vb.xyz);
        lc = bitcast<vec3<f32>>(vc.xyz);
        na = unpack_normal(va.w);
        nb = unpack_normal(vb.w);
        nc = unpack_normal(vc.w);
    }
    let pa = xform(inst, la);
    let pb = xform(inst, lb);
    let pc = xform(inst, lc);

    // Barycentrics at this pixel and one pixel right and down give position and its derivatives.
    let b0 = ray_bary(eye, ray, pa, pb, pc);
    let bx = ray_bary(eye, view_ray(frag.xy + vec2<f32>(1.0, 0.0)), pa, pb, pc);
    let by = ray_bary(eye, view_ray(frag.xy + vec2<f32>(0.0, 1.0)), pa, pb, pc);
    let p = pa * b0.x + pb * b0.y + pc * b0.z;
    let po = la * b0.x + lb * b0.y + lc * b0.z;
    let dpo_dx = la * (bx.x - b0.x) + lb * (bx.y - b0.y) + lc * (bx.z - b0.z);
    let dpo_dy = la * (by.x - b0.x) + lb * (by.y - b0.y) + lc * (by.z - b0.z);
    let footprint = max(length(dpo_dx), length(dpo_dy));

    let v = -ray;
    var ng = normalize(cross(pb - pa, pc - pa));
    if (dot(ng, v) < 0.0) {
        ng = -ng;
    }
    var n_obj = normalize(na * b0.x + nb * b0.y + nc * b0.z);
    var n = normalize(xform_dir(inst, n_obj));
    // Thin parts are seen from both sides: face the interpolated normal towards the viewer.
    if (dot(n, ng) < 0.0) {
        n = -n;
        n_obj = -n_obj;
    }

    let m = load_material(inst.material);
    var surf = eval_pattern(m, po, n_obj, footprint, (inst.part_lo * 2654435761u) ^ inst.part_hi);
    // Color override from bindings: replaces the base color but keeps the pattern's shading.
    // x: color override (sRGB RGBA8, alpha = blend). y: STATE_* flags. z: outline color.
    let state = load_state(item.x);
    let over = unpack4x8unorm(state.x);
    if (over.a > 0.0) {
        surf.albedo = mix(surf.albedo, srgb_to_linear(over.rgb), over.a);
    }
    n = normalize(xform_dir(inst, normalize(n_obj - surf.slope)));
    // Bent normals can face away from the viewer at grazing angles; pull them back.
    let nv = dot(n, v);
    if (nv < 0.02) {
        n = normalize(n + v * (0.02 - nv));
    }

    var s: Shading;
    s.n = n;
    s.v = v;
    s.nov = clamp(dot(n, v), 1e-4, 1.0);
    s.diffuse = surf.albedo * (1.0 - surf.metallic);
    s.f0 = mix(vec3<f32>(0.04), surf.albedo, surf.metallic);
    s.roughness = surf.roughness;
    s.anisotropy = surf.anisotropy;
    s.clearcoat = surf.clearcoat;
    if (abs(s.anisotropy) > 0.01) {
        var t = xform_dir(inst, surf.tangent);
        t = t - n * dot(t, n);
        if (dot(t, t) < 1e-6) {
            s.anisotropy = 0.0;
            t = vec3<f32>(1.0, 0.0, 0.0);
        }
        s.t = normalize(t);
        s.b = cross(n, s.t);
    }
    let dfg = textureSampleLevel(dfg_lut, lin, vec2<f32>(s.nov, s.roughness), 0.0).xy;
    let e_ss = s.f0 * dfg.x + dfg.y;
    let ess = max(dfg.x + dfg.y, 1e-3);
    s.energy = 1.0 + s.f0 * (1.0 / ess - 1.0);

    let ao = mix(1.0, ao_raw, light.post.y);
    let view_depth = dot(p - eye, camera.forward.xyz);

    // Sun.
    let l = light.sun_dir.xyz;
    var color = vec3<f32>(0.0);
    if (dot(ng, l) > 0.0 || dot(n, l) > 0.0) {
        let sh = sun_shadow(p, ng, view_depth, frag.xy);
        color += direct(s, l) * light.sun_color.rgb * sh;
    }

    // Image-based lighting with multiple-scattering compensation (Fdez-Aguera 2019).
    var bent = n;
    if (abs(s.anisotropy) > 0.01) {
        let dir = select(s.t, s.b, s.anisotropy >= 0.0);
        let at = cross(dir, v);
        let an = cross(at, dir);
        bent = normalize(mix(n, an, abs(s.anisotropy) * clamp(5.0 * s.roughness, 0.0, 1.0)));
    }
    let r = reflect(-v, bent);
    let lod = s.roughness * light.env.y;
    let radiance = textureSampleLevel(spec_cube, lin, r, lod).rgb * light.env.x;
    let irradiance = sh_irradiance(n) * light.env.x;
    let ems = 1.0 - ess;
    let f_avg = s.f0 + (1.0 - s.f0) / 21.0;
    let f_ms = e_ss * f_avg / (1.0 - ems * f_avg);
    let kd = s.diffuse * max(vec3<f32>(1.0) - e_ss - f_ms * ems, vec3<f32>(0.0));
    // Specular occlusion from AO (Lagarde 2014) and from reflections below the surface.
    let spec_ao = clamp(pow(s.nov + ao, exp2(-16.0 * s.roughness - 1.0)) - 1.0 + ao, 0.0, 1.0);
    let horizon = min(1.0 + dot(r, ng), 1.0);
    var ibl = kd * irradiance * ao + (e_ss * radiance + f_ms * ems * irradiance) * spec_ao * horizon * horizon;
    if (s.clearcoat > 0.0) {
        let fc = (0.04 + 0.96 * pow(1.0 - s.nov, 5.0)) * s.clearcoat;
        let rc = reflect(-v, n);
        let cc = textureSampleLevel(spec_cube, lin, rc, 0.1 * light.env.y).rgb * light.env.x;
        ibl = ibl * (1.0 - fc) + cc * fc * spec_ao;
    }
    color += ibl;

    // Highlight (amber, from bindings) and selection (blue): a tint that strengthens at the rim.
    if ((state.y & (STATE_HIGHLIGHT | STATE_SELECTED)) != 0u) {
        let rim = pow(1.0 - s.nov, 2.0);
        let tint = select(vec3<f32>(1.0, 0.5, 0.05), vec3<f32>(0.2, 0.6, 1.0), (state.y & STATE_SELECTED) != 0u);
        color = mix(color, tint * 2.5, 0.3 + 0.5 * rim);
    }

    // Debug views: 1 albedo, 2 normal, 3 roughness, 4 AO, 5 shadow.
    let dbg = i32(light.post.z);
    if (dbg == 1) {
        color = surf.albedo;
    } else if (dbg == 2) {
        color = n * 0.5 + 0.5;
    } else if (dbg == 3) {
        color = vec3<f32>(s.roughness);
    } else if (dbg == 4) {
        color = vec3<f32>(ao_raw);
    } else if (dbg == 5) {
        color = vec3<f32>(sun_shadow(p, ng, view_depth, frag.xy));
    }
    return vec4<f32>(color, 1.0);
}
