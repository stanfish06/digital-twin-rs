// Tone mapping, its inverse and the sRGB curve, shared by the passes that meet the display's colors.

// Khronos PBR Neutral: hue-preserving, keeps base colors under normal exposure unchanged.
fn pbr_neutral(c0: vec3<f32>) -> vec3<f32> {
    let start = 0.8 - 0.04;
    let desat = 0.15;
    var c = c0;
    let x = min(c.r, min(c.g, c.b));
    // The original curve has no scene color for bright, saturated colors, as it mixes them with white.
    // Negative channels, which only `undo_pbr_neutral` makes, stand for those.
    let offset = select(0.04, max(x, 0.0) - 6.25 * x * max(x, 0.0), x < 0.08);
    c -= offset;
    let peak = max(c.r, max(c.g, c.b));
    if (peak < start) {
        return c;
    }
    let d = 1.0 - start;
    let new_peak = 1.0 - d * d / (peak + d - start);
    c *= new_peak / peak;
    let g = 1.0 - 1.0 / (desat * (peak - new_peak) + 1.0);
    return mix(c, vec3<f32>(new_peak), g);
}

// Scene color that `pbr_neutral` maps to `c`. Colors of scans and splats are photos of a lit scene:
// they show as captured, whatever the exposure.
fn undo_pbr_neutral(c_in: vec3<f32>) -> vec3<f32> {
    let start = 0.8 - 0.04;
    let desat = 0.15;
    let d = 1.0 - start;
    // White lies at infinity; stay below it.
    var c = min(c_in, vec3<f32>(0.985));
    let peak_out = max(c.r, max(c.g, c.b));
    if (peak_out >= start) {
        let peak = d * d / (1.0 - peak_out) - d + start;
        let g = 1.0 - 1.0 / (desat * (peak - peak_out) + 1.0);
        c = (c - peak_out * g) / (1.0 - g) * peak / peak_out;
    }
    let x = min(c.r, min(c.g, c.b));
    return c + select(0.04, 0.4 * sqrt(max(x, 0.0)) - max(x, 0.0), x < 0.04);
}

fn srgb_encode(c: vec3<f32>) -> vec3<f32> {
    return select(1.055 * pow(c, vec3<f32>(1.0 / 2.4)) - 0.055, c * 12.92, c <= vec3<f32>(0.0031308));
}

fn srgb_decode(c: vec3<f32>) -> vec3<f32> {
    return select(pow((c + 0.055) / 1.055, vec3<f32>(2.4)), c / 12.92, c <= vec3<f32>(0.04045));
}
