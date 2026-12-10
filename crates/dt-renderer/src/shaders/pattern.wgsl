// Procedural surface detail in object space. Every pattern returns albedo and roughness changes
// and a height gradient that tilts the normal (bump mapping without UVs or tangents). Detail whose
// wavelength drops below about two pixels fades out, and its slope variance moves into roughness,
// so distant surfaces keep their average look without shimmering.

const PATTERN_SMOOTH: u32 = 0u;
const PATTERN_BRUSHED: u32 = 1u;
const PATTERN_SPANGLE: u32 = 2u;
const PATTERN_CAST: u32 = 3u;
const PATTERN_ORANGE_PEEL: u32 = 4u;
const PATTERN_CONCRETE: u32 = 5u;
const PATTERN_RUBBER: u32 = 6u;
const PATTERN_WOOD: u32 = 7u;

fn pcg3d(v0: vec3<u32>) -> vec3<u32> {
    var v = v0 * 1664525u + 1013904223u;
    v.x += v.y * v.z;
    v.y += v.z * v.x;
    v.z += v.x * v.y;
    v ^= v >> vec3<u32>(16u);
    v.x += v.y * v.z;
    v.y += v.z * v.x;
    v.z += v.x * v.y;
    return v;
}

fn hash3(p: vec3<f32>) -> vec3<f32> {
    return vec3<f32>(pcg3d(bitcast<vec3<u32>>(vec3<i32>(p)))) * (1.0 / 4294967296.0);
}

fn hash1u(x: u32) -> f32 {
    var h = x * 747796405u + 2891336453u;
    h = ((h >> ((h >> 28u) + 4u)) ^ h) * 277803737u;
    h = (h >> 22u) ^ h;
    return f32(h) * (1.0 / 4294967296.0);
}

fn grad3(p: vec3<f32>) -> vec3<f32> {
    return hash3(p) * 2.0 - 1.0;
}

// Gradient noise in [-1, 1] (approximately) with its analytic gradient: xyz = d/dx, w = value.
fn noised(x: vec3<f32>) -> vec4<f32> {
    let i = floor(x);
    let f = x - i;
    let u = f * f * f * (f * (f * 6.0 - 15.0) + 10.0);
    let du = 30.0 * f * f * (f * (f - 2.0) + 1.0);
    let ga = grad3(i + vec3<f32>(0.0, 0.0, 0.0));
    let gb = grad3(i + vec3<f32>(1.0, 0.0, 0.0));
    let gc = grad3(i + vec3<f32>(0.0, 1.0, 0.0));
    let gd = grad3(i + vec3<f32>(1.0, 1.0, 0.0));
    let ge = grad3(i + vec3<f32>(0.0, 0.0, 1.0));
    let gf = grad3(i + vec3<f32>(1.0, 0.0, 1.0));
    let gg = grad3(i + vec3<f32>(0.0, 1.0, 1.0));
    let gh = grad3(i + vec3<f32>(1.0, 1.0, 1.0));
    let va = dot(ga, f - vec3<f32>(0.0, 0.0, 0.0));
    let vb = dot(gb, f - vec3<f32>(1.0, 0.0, 0.0));
    let vc = dot(gc, f - vec3<f32>(0.0, 1.0, 0.0));
    let vd = dot(gd, f - vec3<f32>(1.0, 1.0, 0.0));
    let ve = dot(ge, f - vec3<f32>(0.0, 0.0, 1.0));
    let vf = dot(gf, f - vec3<f32>(1.0, 0.0, 1.0));
    let vg = dot(gg, f - vec3<f32>(0.0, 1.0, 1.0));
    let vh = dot(gh, f - vec3<f32>(1.0, 1.0, 1.0));
    let k = vec4<f32>(va, vb - va, vc - va, ve - va);
    let kxy = va - vb - vc + vd;
    let kyz = va - vc - ve + vg;
    let kzx = va - vb - ve + vf;
    let kxyz = -va + vb + vc - vd + ve - vf - vg + vh;
    let value = k.x + u.x * k.y + u.y * k.z + u.z * k.w + u.x * u.y * kxy + u.y * u.z * kyz + u.z * u.x * kzx
        + u.x * u.y * u.z * kxyz;
    let g = ga + u.x * (gb - ga) + u.y * (gc - ga) + u.z * (ge - ga) + u.x * u.y * (ga - gb - gc + gd)
        + u.y * u.z * (ga - gc - ge + gg) + u.z * u.x * (ga - gb - ge + gf)
        + u.x * u.y * u.z * (-ga + gb + gc - gd + ge - gf - gg + gh)
        + du * (vec3<f32>(k.y, k.z, k.w) + u.yzx * vec3<f32>(kxy, kyz, kzx) + u.zxy * vec3<f32>(kzx, kxy, kyz)
        + u.yzx * u.zxy * kxyz);
    return vec4<f32>(g, value);
}

// fBm of `octaves` octaves at base frequency `freq`; gradient in object-space units.
fn fbm(p: vec3<f32>, freq: f32, octaves: i32) -> vec4<f32> {
    var acc = vec4<f32>(0.0);
    var amp = 0.5;
    var f = freq;
    for (var o = 0; o < octaves; o = o + 1) {
        let n = noised(p * f + vec3<f32>(f32(o) * 17.13));
        acc += vec4<f32>(n.xyz * f, n.w) * amp;
        amp *= 0.5;
        f *= 2.03;
    }
    return acc;
}

// Fraction of detail at frequency `freq` (cycles per meter) that survives at a footprint of
// `fp` meters per pixel.
fn detail(freq: f32, fp: f32) -> f32 {
    return 1.0 - smoothstep(0.2, 0.6, fp * freq);
}

struct Surface {
    albedo: vec3<f32>,
    metallic: f32,
    roughness: f32,
    // Object-space height gradient (slope) that tilts the normal.
    slope: vec3<f32>,
    // Object-space anisotropy direction and strength.
    tangent: vec3<f32>,
    anisotropy: f32,
    clearcoat: f32,
}

// Orthonormal pair perpendicular to unit vector a.
fn perp_basis(a: vec3<f32>) -> mat2x3<f32> {
    var up = vec3<f32>(0.0, 0.0, 1.0);
    if (abs(a.z) > 0.9) {
        up = vec3<f32>(1.0, 0.0, 0.0);
    }
    let u = normalize(cross(up, a));
    return mat2x3<f32>(u, cross(a, u));
}

// Distance to the nearest and second-nearest feature point of a 3D cell grid, and the nearest cell.
struct Voronoi {
    d1: f32,
    d2: f32,
    cell: vec3<f32>,
}

fn voronoi(x: vec3<f32>) -> Voronoi {
    let i = floor(x);
    var r: Voronoi;
    r.d1 = 8.0;
    r.d2 = 8.0;
    for (var z = -1; z <= 1; z = z + 1) {
        for (var y = -1; y <= 1; y = y + 1) {
            for (var xx = -1; xx <= 1; xx = xx + 1) {
                let c = i + vec3<f32>(f32(xx), f32(y), f32(z));
                let d = length(c + hash3(c) - x);
                if (d < r.d1) {
                    r.d2 = r.d1;
                    r.d1 = d;
                    r.cell = c;
                } else if (d < r.d2) {
                    r.d2 = d;
                }
            }
        }
    }
    return r;
}

// `po`: object-space position, `n`: object-space normal, `fp`: meters per pixel, `seed`: per part.
fn eval_pattern(m: Material, po: vec3<f32>, n: vec3<f32>, fp: f32, seed: u32) -> Surface {
    var s: Surface;
    s.albedo = m.base_color;
    s.metallic = m.metallic;
    s.roughness = m.roughness;
    s.slope = vec3<f32>(0.0);
    s.tangent = vec3<f32>(0.0);
    s.anisotropy = 0.0;
    s.clearcoat = m.clearcoat;
    let f = m.pattern_scale;
    let k = m.pattern_strength;

    // Per-part variation: no two castings or paint batches are identical.
    let h0 = hash1u(seed);
    let h1 = hash1u(seed ^ 0x9e3779b9u);
    s.albedo *= 1.0 + (h0 - 0.5) * m.color_variation;
    s.roughness *= 1.0 + (h1 - 0.5) * m.roughness_variation;
    // Low-frequency patina over metres, independent of the pattern.
    let patina = noised(po * 0.9 + vec3<f32>(h0 * 31.0)).w;
    s.albedo *= 1.0 + 0.5 * m.color_variation * patina;

    var lost = 0.0;
    switch m.pattern {
        case PATTERN_BRUSHED: {
            let a = normalize(m.axis);
            let b = perp_basis(a);
            // Long streaks: high frequency across the brushing direction, almost none along it.
            let q = vec3<f32>(dot(po, b[0]) * f, dot(po, b[1]) * f, dot(po, a) * f * 0.01);
            let n1 = noised(q);
            let n2 = noised(q * vec3<f32>(3.1, 3.1, 1.0) + 7.0);
            let vis = detail(f, fp);
            let g = (n1.x + 0.5 * n2.x) * b[0] * f + (n1.y + 0.5 * n2.y) * b[1] * f;
            s.slope = g * (0.00002 * k) * vis;
            s.roughness *= 1.0 + 0.35 * k * (n1.w + 0.5 * n2.w) * mix(0.3, 1.0, vis);
            lost = (1.0 - vis) * 0.02 * k;
            s.tangent = a;
            s.anisotropy = m.anisotropy;
        }
        case PATTERN_SPANGLE: {
            let v = voronoi(po * f);
            let hc = hash3(v.cell + 3.7);
            let vis = detail(f, fp);
            // Each zinc crystal reflects with its own roughness, brightness and tilt.
            let r_cell = m.roughness * (0.55 + 1.0 * hc.x * m.roughness_variation * 2.0);
            s.roughness = mix(s.roughness * 1.15, r_cell, vis);
            s.albedo *= mix(1.0, 0.9 + 0.2 * hc.y, vis * k);
            // Darker grain boundaries.
            s.albedo *= mix(1.0, smoothstep(0.0, 0.08, v.d2 - v.d1) * 0.25 + 0.75, vis * k);
            s.slope = (hash3(v.cell + 11.0) - 0.5) * 0.35 * k * vis;
            lost = (1.0 - vis) * 0.04 * k;
        }
        case PATTERN_CAST: {
            let vis = detail(f, fp);
            let g = fbm(po, f, 3);
            s.slope = g.xyz * (0.25 * k / f) * vis;
            s.roughness *= 1.0 + 0.2 * g.w * k;
            lost = (1.0 - vis) * 0.08 * k;
        }
        case PATTERN_ORANGE_PEEL: {
            let vis = detail(f, fp);
            let g = noised(po * f);
            s.slope = g.xyz * f * (0.0006 * k) * vis;
            lost = (1.0 - vis) * 0.004 * k;
        }
        case PATTERN_CONCRETE: {
            // Large damp and oil stains, mid-scale trowel marks, fine aggregate.
            let stain = fbm(po, 0.35 * f, 3).w;
            let mid = noised(po * 2.5 * f).w;
            let fine_f = 180.0 * f;
            let vis = detail(fine_f, fp);
            let fine = fbm(po, fine_f, 2);
            let dark = smoothstep(0.05, 0.35, stain);
            s.albedo *= (1.0 - 0.28 * dark * k) * (1.0 + m.color_variation * (0.6 * mid + 0.35 * fine.w * vis));
            s.roughness = clamp(s.roughness - 0.18 * dark * k + 0.08 * mid, 0.2, 1.0);
            s.slope = fine.xyz * (0.12 * k / fine_f) * vis;
            lost = (1.0 - vis) * 0.05 * k;
        }
        case PATTERN_RUBBER: {
            let vis = detail(f, fp);
            let g = fbm(po, f, 2);
            s.slope = g.xyz * (0.15 * k / f) * vis;
            lost = (1.0 - vis) * 0.03 * k;
        }
        case PATTERN_WOOD: {
            let a = normalize(m.axis);
            let b = perp_basis(a);
            let warp = noised(po * vec3<f32>(3.0) + vec3<f32>(h0 * 13.0)).w;
            let r = length(vec2<f32>(dot(po, b[0]), dot(po, b[1])) + vec2<f32>(h0, h1) * 0.4);
            let ring = fract(r * f + warp * 1.6);
            let late = smoothstep(0.55, 0.95, ring);
            s.albedo *= mix(1.0, 0.62, late * k);
            let grain_f = 900.0;
            let vis = detail(grain_f, fp);
            let q = vec3<f32>(dot(po, b[0]) * grain_f, dot(po, b[1]) * grain_f, dot(po, a) * 9.0);
            let g = noised(q);
            s.slope = (g.x * b[0] + g.y * b[1]) * grain_f * 0.00003 * vis;
            s.roughness *= 1.0 + 0.15 * late;
            lost = (1.0 - vis) * 0.02;
        }
        default: {}
    }
    // Slope variance the pixel can no longer resolve widens the specular lobe.
    s.roughness = clamp(sqrt(s.roughness * s.roughness + lost), 0.045, 1.0);
    // Keep the slope in the surface plane.
    s.slope -= n * dot(s.slope, n);
    return s;
}
