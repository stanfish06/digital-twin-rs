// Scene paths: glowing ribbons (routes, flow lines, rings) drawn into HDR after shading, depth
// tested against the scene without writing depth. Each path point has two vertices, one per
// side. Flat ribbons get their XY-plane miter offset from the CPU; camera-facing ribbons are
// widened here, perpendicular to the path tangent and the view direction.

struct Fx {
    outline_width: f32,
    outline_glow: f32,
    time: f32,
    inv_exposure: f32,
}

@group(0) @binding(0) var<uniform> camera: Camera;
@group(0) @binding(1) var<uniform> fx: Fx;

struct PathIn {
    // xyz: point (world meters). w: distance along the path.
    @location(0) point: vec4<f32>,
    // xyz: miter offset (flat) or unit tangent (camera-facing). w: side, -1 or 1.
    @location(1) dir: vec4<f32>,
    // Linear rgb times intensity, alpha = opacity.
    @location(2) color: vec4<f32>,
    // x: core width. y: glow. z: dash period. w: dash speed.
    @location(3) params: vec4<f32>,
    // 1: flat in the XY plane. 0: faces the camera.
    @location(4) mode: u32,
}

struct PathOut {
    @builtin(position) pos: vec4<f32>,
    @location(0) color: vec4<f32>,
    @location(1) params: vec4<f32>,
    // x: side in [-1, 1] across the full (halo) width. y: distance along the path.
    @location(2) coord: vec2<f32>,
}

@vertex
fn vs_path(v: PathIn) -> PathOut {
    let p = v.point.xyz;
    let side = v.dir.w;
    let extent = 0.5 * v.params.x * (1.0 + 3.0 * v.params.y);
    var off: vec3<f32>;
    if (v.mode == 1u) {
        off = v.dir.xyz;
    } else {
        var o = cross(v.dir.xyz, camera.eye.xyz - p);
        if (dot(o, o) < 1e-12) {
            o = cross(v.dir.xyz, vec3<f32>(0.0, 0.0, 1.0));
            if (dot(o, o) < 1e-12) {
                o = vec3<f32>(1.0, 0.0, 0.0);
            }
        }
        off = normalize(o);
    }
    var wp = p + off * (side * extent);
    // Pull towards the eye along the view ray (screen position unchanged) so ribbons lying on a
    // surface win the depth test.
    let to_eye = camera.eye.xyz - wp;
    let dist = length(to_eye);
    wp += to_eye / max(dist, 1e-4) * min(0.01 + 0.002 * dist, 0.5 * dist);
    var out: PathOut;
    out.pos = camera.view_proj * vec4<f32>(wp, 1.0);
    out.color = v.color;
    out.params = v.params;
    out.coord = vec2<f32>(side, v.point.w);
    return out;
}

@fragment
fn fs_path(v: PathOut) -> @location(0) vec4<f32> {
    let width = v.params.x;
    let glow = v.params.y;
    let dash = v.params.z;
    let speed = v.params.w;
    let core_half = 0.5 * width;
    let extent = core_half * (1.0 + 3.0 * glow);
    // Derivatives first, in uniform control flow.
    let across_px = fwidth(v.coord.x) * extent;
    let along_px = fwidth(v.coord.y);
    let x = abs(v.coord.x) * extent;
    // Soft core edge: at least one pixel, at most a fifth of the core half-width.
    let soft = max(across_px, 0.2 * core_half);
    let core = 1.0 - smoothstep(core_half - soft, core_half + 0.5 * across_px, x);
    var halo = 0.0;
    if (glow > 0.0) {
        let fall = max(extent - core_half, 1e-4);
        halo = 0.6 * exp(-3.0 * max(x - core_half, 0.0) / fall) * (1.0 - smoothstep(0.75 * extent, extent, x));
    }
    var shape = max(core, halo);
    if (dash > 0.0) {
        // Half of each period is on; q is the distance from the dash center in periods.
        let phase = (v.coord.y - fx.time * speed) / dash;
        let q = abs(fract(phase + 0.25) - 0.5);
        let e = max(along_px / dash, 0.03);
        shape *= 1.0 - smoothstep(0.25 - e, 0.25 + e, q);
    }
    return vec4<f32>(v.color.rgb, v.color.a * shape);
}
