// GPU compute particle advection through a driven wind field with analytic 3D curl noise,
// thermal buoyancy plumes and obstacle SDF deflection (WebGPU core, no optional features).

struct Params {
    // xyz: domain min (m). w: dt (s).
    domain_min_dt: vec4<f32>,
    // xyz: domain max (m). w: sim_time (s).
    domain_max_time: vec4<f32>,
    // xyz: mean wind velocity (m/s). w: curl turbulence amplitude (m/s).
    wind_turb: vec4<f32>,
    // x: gravity (m/s^2). y: drag (1/s). z: thermal buoyancy (m/(s^2 * degC)). w: ambient temp (degC).
    phys: vec4<f32>,
    // x: curl spatial frequency (1/m). y: obstacle deflect radius (m). z: noise scroll speed. w: cooling rate (1/s).
    field: vec4<f32>,
    // x: grid nx. y: grid ny. z: grid nz. w: particle count.
    grid_count: vec4<u32>,
    // x: emitter count. y: step_seed. z: probe count. w: pad.
    counts: vec4<u32>,
}

struct Particle {
    // xyz: world position (m). w: normalized age in [0, 1].
    pos_age: vec4<f32>,
    // xyz: world velocity (m/s). w: scalar attribute (temperature in degC).
    vel_scalar: vec4<f32>,
    // x: unit seed [0, 1]. y: emitter index. z: lifetime (s). w: size scale.
    info: vec4<f32>,
}

struct Emitter {
    // xyz: center (m). w: cumulative emission weight in (0, 1].
    origin_weight: vec4<f32>,
    // xyz: half-extents (m). w: initial launch speed (m/s).
    extent_speed: vec4<f32>,
    // xyz: unit launch direction. w: emission temperature (degC).
    dir_temp: vec4<f32>,
    // x: lifetime (s). y: buoyancy scale. z: size scale. w: spread speed (m/s).
    props: vec4<f32>,
}

@group(0) @binding(0) var<uniform> params: Params;
@group(0) @binding(1) var<storage, read_write> particles: array<Particle>;
@group(0) @binding(2) var<storage, read> sdf_grid: array<vec4<f32>>;
@group(0) @binding(3) var<storage, read> emitters: array<Emitter>;

fn pcg(v_in: u32) -> u32 {
    let state = v_in * 747796405u + 2891336453u;
    let shift = ((state >> 28u) + 4u);
    let word = ((state >> shift) ^ state) * 277803737u;
    return (word >> 22u) ^ word;
}

fn rand01(seed: u32) -> f32 {
    return f32(pcg(seed) & 0x00ffffffu) * (1.0 / 16777216.0);
}

fn hash3(p: vec3<i32>, salt: u32) -> f32 {
    let h = pcg(
        (bitcast<u32>(p.x) * 374761393u)
            ^ (bitcast<u32>(p.y) * 668265263u)
            ^ (bitcast<u32>(p.z) * 2147483647u)
            ^ salt,
    );
    return f32(h & 0x00ffffffu) * (2.0 / 16777216.0) - 1.0;
}

// Smooth 3D value noise with analytic gradient: returns vec4(value, d/dx, d/dy, d/dz).
fn noise3_grad(p: vec3<f32>, salt: u32) -> vec4<f32> {
    let i = vec3<i32>(floor(p));
    let f = fract(p);
    let u = f * f * f * (f * (f * 6.0 - 15.0) + 10.0);
    let du = 30.0 * f * f * (f * (f - 2.0) + 1.0);

    let a = hash3(i + vec3<i32>(0, 0, 0), salt);
    let b = hash3(i + vec3<i32>(1, 0, 0), salt);
    let c = hash3(i + vec3<i32>(0, 1, 0), salt);
    let d = hash3(i + vec3<i32>(1, 1, 0), salt);
    let e = hash3(i + vec3<i32>(0, 0, 1), salt);
    let f1 = hash3(i + vec3<i32>(1, 0, 1), salt);
    let g = hash3(i + vec3<i32>(0, 1, 1), salt);
    let h = hash3(i + vec3<i32>(1, 1, 1), salt);

    let k0 = a;
    let k1 = b - a;
    let k2 = c - a;
    let k3 = e - a;
    let k4 = a - b - c + d;
    let k5 = a - c - e + g;
    let k6 = a - b - e + f1;
    let k7 = -a + b + c - d + e - f1 - g + h;

    let val = k0 + k1 * u.x + k2 * u.y + k3 * u.z
        + k4 * u.x * u.y + k5 * u.y * u.z + k6 * u.z * u.x + k7 * u.x * u.y * u.z;
    let grad = du * vec3<f32>(
        k1 + k4 * u.y + k6 * u.z + k7 * u.y * u.z,
        k2 + k5 * u.z + k4 * u.x + k7 * u.z * u.x,
        k3 + k6 * u.x + k5 * u.y + k7 * u.x * u.y,
    );
    return vec4<f32>(val, grad);
}

// Divergence-free 3D curl noise from three decorrelated potential components.
fn curl_noise(p: vec3<f32>) -> vec3<f32> {
    let gx = noise3_grad(p, 0x9e3779b9u).yzw;
    let gy = noise3_grad(p + vec3<f32>(31.4, 17.2, 53.7), 0x85ebca6bu).yzw;
    let gz = noise3_grad(p + vec3<f32>(71.8, 43.1, 19.3), 0xc2b2ae35u).yzw;
    return vec3<f32>(gz.y - gy.z, gx.z - gz.x, gy.x - gx.y);
}

fn load_sdf(x: u32, y: u32, z: u32) -> vec4<f32> {
    let nx = params.grid_count.x;
    let ny = params.grid_count.y;
    let idx = (z * ny + y) * nx + x;
    return sdf_grid[idx];
}

// Trilinear sample of (outward_normal, signed_distance_m).
fn sample_sdf(pos: vec3<f32>) -> vec4<f32> {
    let lo = params.domain_min_dt.xyz;
    let hi = params.domain_max_time.xyz;
    let extent = max(hi - lo, vec3<f32>(1e-3));
    let uvw = clamp((pos - lo) / extent, vec3<f32>(0.0), vec3<f32>(1.0));
    let dims = vec3<f32>(f32(params.grid_count.x), f32(params.grid_count.y), f32(params.grid_count.z));
    let g = clamp(uvw * dims - vec3<f32>(0.5), vec3<f32>(0.0), dims - vec3<f32>(1.0));
    let i0 = vec3<u32>(floor(g));
    let i1 = min(i0 + vec3<u32>(1u), params.grid_count.xyz - vec3<u32>(1u));
    let f = g - vec3<f32>(i0);

    let c000 = load_sdf(i0.x, i0.y, i0.z);
    let c100 = load_sdf(i1.x, i0.y, i0.z);
    let c010 = load_sdf(i0.x, i1.y, i0.z);
    let c110 = load_sdf(i1.x, i1.y, i0.z);
    let c001 = load_sdf(i0.x, i0.y, i1.z);
    let c101 = load_sdf(i1.x, i0.y, i1.z);
    let c011 = load_sdf(i0.x, i1.y, i1.z);
    let c111 = load_sdf(i1.x, i1.y, i1.z);

    let c00 = mix(c000, c100, f.x);
    let c10 = mix(c010, c110, f.x);
    let c01 = mix(c001, c101, f.x);
    let c11 = mix(c011, c111, f.x);
    let c0 = mix(c00, c10, f.y);
    let c1 = mix(c01, c11, f.y);
    let c = mix(c0, c1, f.z);
    let nlen = length(c.xyz);
    let n = select(vec3<f32>(0.0, 0.0, 1.0), c.xyz / nlen, nlen > 1e-5);
    return vec4<f32>(n, c.w);
}

fn pick_emitter(u: f32) -> u32 {
    let n = params.counts.x;
    for (var i = 0u; i < n; i++) {
        if (u <= emitters[i].origin_weight.w) {
            return i;
        }
    }
    return max(n, 1u) - 1u;
}

@compute @workgroup_size(64)
fn advect(@builtin(global_invocation_id) gid: vec3<u32>) {
    let idx = gid.x;
    if (idx >= params.grid_count.w) {
        return;
    }

    let dt = params.domain_min_dt.w;
    let sim_time = params.domain_max_time.w;
    let lo = params.domain_min_dt.xyz;
    let hi = params.domain_max_time.xyz;
    let ambient = params.phys.w;

    var p = particles[idx];
    var pos = p.pos_age.xyz;
    var age = p.pos_age.w;
    var vel = p.vel_scalar.xyz;
    var temp = p.vel_scalar.w;
    let unit_seed = p.info.x;
    var emit_idx = u32(p.info.y);
    var life = max(p.info.z, 0.25);
    var size_scale = p.info.w;

    let out_of_bounds = any(pos < lo) || any(pos > hi);
    if (age >= 1.0 || out_of_bounds || size_scale <= 0.0) {
        emit_idx = pick_emitter(unit_seed);
        let em = emitters[emit_idx];
        let s0 = (idx * 7u) ^ (params.counts.y * 19937u) ^ 0x517cc1b7u;
        let r = vec3<f32>(rand01(s0), rand01(s0 + 1u), rand01(s0 + 2u)) * 2.0 - vec3<f32>(1.0);
        let j = vec3<f32>(rand01(s0 + 3u), rand01(s0 + 4u), rand01(s0 + 5u)) * 2.0 - vec3<f32>(1.0);
        pos = em.origin_weight.xyz + r * em.extent_speed.xyz;
        vel = em.dir_temp.xyz * em.extent_speed.w + j * em.props.w;
        temp = em.dir_temp.w;
        life = max(em.props.x * (0.75 + 0.5 * rand01(s0 + 6u)), 0.5);
        size_scale = max(em.props.z, 0.2);
        age = 0.0;
    }

    let em = emitters[min(emit_idx, max(params.counts.x, 1u) - 1u)];
    let z_above = max(pos.z - lo.z, 0.0);
    let boundary = smoothstep(0.0, 0.85, z_above);
    let wind = params.wind_turb.xyz * (0.35 + 0.65 * boundary);
    let curl_pos = pos * params.field.x + vec3<f32>(0.0, 0.0, -sim_time * params.field.z);
    let turb = curl_noise(curl_pos) * params.wind_turb.w;
    var flow = wind + turb;

    // Obstacle SDF potential-flow deflection before stepping.
    let sdf0 = sample_sdf(pos);
    let deflect_r = max(params.field.y, 0.05);
    if (sdf0.w < deflect_r) {
        let blend = 1.0 - smoothstep(0.0, deflect_r, sdf0.w);
        let vn = dot(flow, sdf0.xyz);
        if (vn < 0.0) {
            flow -= sdf0.xyz * (vn * blend);
            // Small slip boost around the surface so flow visibly hugs obstacles.
            flow += sdf0.xyz * (abs(vn) * 0.18 * blend * blend);
        }
    }

    let thermal_buoy = max(temp - ambient, 0.0) * params.phys.z * em.props.y;
    let accel = vec3<f32>(0.0, 0.0, thermal_buoy - params.phys.x);
    let drag = clamp(params.phys.y * dt, 0.0, 1.0);
    vel = vel + (flow - vel) * drag + accel * dt;

    // Deflect actual particle velocity smoothly near obstacles too.
    if (sdf0.w < deflect_r) {
        let blend = 1.0 - smoothstep(0.0, deflect_r, sdf0.w);
        let vn = dot(vel, sdf0.xyz);
        if (vn < 0.0) {
            vel -= sdf0.xyz * (vn * blend);
        }
    }

    pos += vel * dt;

    // Post-step surface projection prevents clipping into solid geometry.
    let sdf1 = sample_sdf(pos);
    let margin = 0.05;
    if (sdf1.w < margin) {
        pos += sdf1.xyz * (margin - sdf1.w);
        let vn = dot(vel, sdf1.xyz);
        if (vn < 0.0) {
            vel -= sdf1.xyz * (vn * 1.1);
        }
    }
    if (pos.z < lo.z + 0.05) {
        pos.z = lo.z + 0.05;
        if (vel.z < 0.0) {
            vel.z = -vel.z * 0.2;
        }
    }

    temp = mix(ambient, temp, exp(-dt * params.field.w));
    age += dt / life;

    particles[idx] = Particle(
        vec4<f32>(pos, age),
        vec4<f32>(vel, temp),
        vec4<f32>(unit_seed, f32(emit_idx), life, size_scale),
    );
}
