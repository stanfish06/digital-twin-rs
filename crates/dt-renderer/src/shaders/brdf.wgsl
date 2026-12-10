// Cook-Torrance specular (GGX, height-correlated Smith, Schlick Fresnel), Lambert diffuse,
// Burley's anisotropic GGX and a Kelemen clear coat. Roughness is perceptual; alpha = r^2.

fn d_ggx(noh: f32, a: f32) -> f32 {
    let a2 = a * a;
    let f = (noh * a2 - noh) * noh + 1.0;
    return a2 / (PI * f * f);
}

fn d_ggx_aniso(noh: f32, toh: f32, boh: f32, at: f32, ab: f32) -> f32 {
    let d = vec3<f32>(ab * toh, at * boh, at * ab * noh);
    let d2 = dot(d, d);
    let b2 = at * ab / d2;
    return at * ab * b2 * b2 / PI;
}

fn v_smith(nov: f32, nol: f32, a: f32) -> f32 {
    let a2 = a * a;
    let gv = nol * sqrt((nov - nov * a2) * nov + a2);
    let gl = nov * sqrt((nol - nol * a2) * nol + a2);
    return 0.5 / max(gv + gl, 1e-5);
}

fn v_smith_aniso(at: f32, ab: f32, tov: f32, bov: f32, tol: f32, bol: f32, nov: f32, nol: f32) -> f32 {
    let lv = nol * length(vec3<f32>(at * tov, ab * bov, nov));
    let ll = nov * length(vec3<f32>(at * tol, ab * bol, nol));
    return 0.5 / max(lv + ll, 1e-5);
}

fn f_schlick(f0: vec3<f32>, voh: f32) -> vec3<f32> {
    let f = pow(1.0 - voh, 5.0);
    return f + f0 * (1.0 - f);
}

fn v_kelemen(loh: f32) -> f32 {
    return 0.25 / max(loh * loh, 1e-4);
}

struct Shading {
    n: vec3<f32>,
    v: vec3<f32>,
    t: vec3<f32>,
    b: vec3<f32>,
    nov: f32,
    diffuse: vec3<f32>,
    f0: vec3<f32>,
    roughness: f32,
    anisotropy: f32,
    clearcoat: f32,
    // Multiple-scattering energy compensation for the specular lobe.
    energy: vec3<f32>,
}

// Radiance reflected towards v from a light of unit irradiance arriving from l.
fn direct(s: Shading, l: vec3<f32>) -> vec3<f32> {
    let h = normalize(s.v + l);
    let nol = clamp(dot(s.n, l), 0.0, 1.0);
    let noh = clamp(dot(s.n, h), 0.0, 1.0);
    let loh = clamp(dot(l, h), 0.0, 1.0);
    let a = max(s.roughness * s.roughness, 0.002);
    var d: f32;
    var vis: f32;
    if (abs(s.anisotropy) > 0.01) {
        let at = max(a * (1.0 + s.anisotropy), 0.002);
        let ab = max(a * (1.0 - s.anisotropy), 0.002);
        d = d_ggx_aniso(noh, dot(s.t, h), dot(s.b, h), at, ab);
        vis = v_smith_aniso(at, ab, dot(s.t, s.v), dot(s.b, s.v), dot(s.t, l), dot(s.b, l), s.nov, nol);
    } else {
        d = d_ggx(noh, a);
        vis = v_smith(s.nov, nol, a);
    }
    let f = f_schlick(s.f0, loh);
    let spec = d * vis * f * s.energy;
    var color = (s.diffuse / PI + spec) * nol;
    if (s.clearcoat > 0.0) {
        let fc = (0.04 + 0.96 * pow(1.0 - loh, 5.0)) * s.clearcoat;
        let cc = d_ggx(noh, 0.01) * v_kelemen(loh) * fc;
        color = color * (1.0 - fc) + vec3<f32>(cc * nol);
    }
    return color;
}
