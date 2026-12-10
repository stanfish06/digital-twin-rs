// Instanced velocity-aligned particle billboards drawn into HDR after paths, depth-tested
// against the scene without writing depth. Reads the 48-byte Particle record written by dt-sim.

struct Particle {
    // xyz: world position (m). w: normalized age in [0, 1].
    pos_age: vec4<f32>,
    // xyz: world velocity (m/s). w: scalar attribute (e.g. temperature degC).
    vel_scalar: vec4<f32>,
    // x: unit seed. y: emitter index. z: lifetime (s). w: size scale.
    info: vec4<f32>,
}

struct ParticleParams {
    // x: base radius (m). y: velocity stretch (s). z: opacity. w: color_by (0=speed, 1=scalar).
    style: vec4<f32>,
    // x: value min. y: value max. z: HDR intensity. w: max streak length (m).
    range: vec4<f32>,
    // 4 color stops: xyz = linear rgb, w = normalized stop position in [0, 1].
    stops: array<vec4<f32>, 4>,
}

@group(0) @binding(0) var<uniform> camera: Camera;
@group(0) @binding(1) var<uniform> params: ParticleParams;
@group(0) @binding(2) var<storage, read> particles: array<Particle>;

struct ParticleOut {
    @builtin(position) pos: vec4<f32>,
    @location(0) color_alpha: vec4<f32>,
    // xy: quad local coords in [-1, 1]. z: half_len / radius (>= 1.0).
    @location(1) uv_aspect: vec3<f32>,
}

fn sample_ramp(t_in: f32) -> vec3<f32> {
    let t = clamp(t_in, 0.0, 1.0);
    let s0 = params.stops[0];
    let s1 = params.stops[1];
    let s2 = params.stops[2];
    let s3 = params.stops[3];
    if (t <= s1.w) {
        let u = clamp((t - s0.w) / max(s1.w - s0.w, 1e-4), 0.0, 1.0);
        return mix(s0.xyz, s1.xyz, u);
    }
    if (t <= s2.w) {
        let u = clamp((t - s1.w) / max(s2.w - s1.w, 1e-4), 0.0, 1.0);
        return mix(s1.xyz, s2.xyz, u);
    }
    let u = clamp((t - s2.w) / max(s3.w - s2.w, 1e-4), 0.0, 1.0);
    return mix(s2.xyz, s3.xyz, u);
}

@vertex
fn vs_particle(
    @builtin(vertex_index) vid: u32,
    @builtin(instance_index) iid: u32,
) -> ParticleOut {
    var corners = array<vec2<f32>, 6>(
        vec2<f32>(-1.0, -1.0),
        vec2<f32>(1.0, -1.0),
        vec2<f32>(1.0, 1.0),
        vec2<f32>(-1.0, -1.0),
        vec2<f32>(1.0, 1.0),
        vec2<f32>(-1.0, 1.0),
    );
    let corner = corners[vid];
    let p = particles[iid];
    let pos = p.pos_age.xyz;
    let age = p.pos_age.w;
    let vel = p.vel_scalar.xyz;
    let size_scale = p.info.w;

    var out: ParticleOut;
    if (size_scale <= 0.0 || age < 0.0 || age >= 1.0) {
        out.pos = vec4<f32>(2.0, 2.0, 0.0, 1.0);
        out.color_alpha = vec4<f32>(0.0);
        out.uv_aspect = vec3<f32>(0.0, 0.0, 1.0);
        return out;
    }

    let to_eye = camera.eye.xyz - pos;
    let dist = length(to_eye);
    let view_dir = to_eye / max(dist, 1e-4);

    // Minimum world radius keeps distant streamlines crisp from overview cameras.
    let min_world = 0.70 * dist / max(camera.eye.w, 1.0);
    let radius = max(params.style.x * size_scale, min_world);

    let vel_perp = vel - view_dir * dot(vel, view_dir);
    let speed_perp = length(vel_perp);
    let streak = min(speed_perp * params.style.y, max(params.range.w, 0.0));
    let half_len = radius + 0.5 * streak;

    var axis_along: vec3<f32>;
    if (speed_perp > 1e-3) {
        axis_along = vel_perp / speed_perp;
    } else {
        var fallback = cross(view_dir, vec3<f32>(0.0, 0.0, 1.0));
        if (dot(fallback, fallback) < 1e-6) {
            fallback = cross(view_dir, vec3<f32>(1.0, 0.0, 0.0));
        }
        axis_along = normalize(fallback);
    }
    let axis_across = normalize(cross(view_dir, axis_along));

    let wp = pos + axis_along * (corner.x * half_len) + axis_across * (corner.y * radius);

    let speed = length(vel);
    let val = select(speed, p.vel_scalar.w, params.style.w > 0.5);
    let t = (val - params.range.x) / max(params.range.y - params.range.x, 1e-4);
    let col = sample_ramp(t);
    let fade = smoothstep(0.0, 0.07, age) * (1.0 - smoothstep(0.84, 1.0, age));

    out.pos = camera.view_proj * vec4<f32>(wp, 1.0);
    out.color_alpha = vec4<f32>(col, params.style.z * fade);
    out.uv_aspect = vec3<f32>(corner, half_len / max(radius, 1e-5));
    return out;
}

@fragment
fn fs_particle(v: ParticleOut) -> @location(0) vec4<f32> {
    let aspect = max(v.uv_aspect.z, 1.0);
    let p_local = vec2<f32>(v.uv_aspect.x * aspect, v.uv_aspect.y);
    let seg = max(aspect - 1.0, 0.0);
    let dx = max(abs(p_local.x) - seg, 0.0);
    let d = length(vec2<f32>(dx, p_local.y));

    // Gaussian filament cross-section with a directional comet taper along +velocity (+x).
    let tail = mix(0.28, 1.0, smoothstep(-1.0, 0.40, v.uv_aspect.x));
    let gaussian = exp(-3.4 * d * d) * (1.0 - smoothstep(0.75, 1.0, d));
    let core = exp(-7.5 * d * d) * tail;
    let shape = gaussian * tail;
    let alpha = v.color_alpha.w * shape;
    if (alpha < 0.003) {
        discard;
    }
    let hdr = v.color_alpha.xyz * (params.range.z * (0.85 + 0.75 * core));
    return vec4<f32>(hdr, alpha);
}
