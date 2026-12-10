// Samples the airflow + thermal plume field at probe points on the GPU for async readback.

struct Params {
    domain_min_dt: vec4<f32>,
    domain_max_time: vec4<f32>,
    wind_turb: vec4<f32>,
    phys: vec4<f32>,
    field: vec4<f32>,
    grid_count: vec4<u32>,
    counts: vec4<u32>,
}

struct Emitter {
    origin_weight: vec4<f32>,
    extent_speed: vec4<f32>,
    dir_temp: vec4<f32>,
    props: vec4<f32>,
}

@group(0) @binding(0) var<uniform> params: Params;
@group(0) @binding(1) var<storage, read> sdf_grid: array<vec4<f32>>;
@group(0) @binding(2) var<storage, read> emitters: array<Emitter>;
@group(0) @binding(3) var<storage, read> probe_pos: array<vec4<f32>>;
@group(0) @binding(4) var<storage, read_write> probe_out: array<vec4<f32>>;

fn pcg(v_in: u32) -> u32 {
    let state = v_in * 747796405u + 2891336453u;
    let shift = ((state >> 28u) + 4u);
    let word = ((state >> shift) ^ state) * 277803737u;
    return (word >> 22u) ^ word;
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

fn curl_noise(p: vec3<f32>) -> vec3<f32> {
    let gx = noise3_grad(p, 0x9e3779b9u).yzw;
    let gy = noise3_grad(p + vec3<f32>(31.4, 17.2, 53.7), 0x85ebca6bu).yzw;
    let gz = noise3_grad(p + vec3<f32>(71.8, 43.1, 19.3), 0xc2b2ae35u).yzw;
    return vec3<f32>(gz.y - gy.z, gx.z - gz.x, gy.x - gx.y);
}

fn load_sdf(x: u32, y: u32, z: u32) -> vec4<f32> {
    let nx = params.grid_count.x;
    let ny = params.grid_count.y;
    return sdf_grid[(z * ny + y) * nx + x];
}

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

    let c00 = mix(load_sdf(i0.x, i0.y, i0.z), load_sdf(i1.x, i0.y, i0.z), f.x);
    let c10 = mix(load_sdf(i0.x, i1.y, i0.z), load_sdf(i1.x, i1.y, i0.z), f.x);
    let c01 = mix(load_sdf(i0.x, i0.y, i1.z), load_sdf(i1.x, i0.y, i1.z), f.x);
    let c11 = mix(load_sdf(i0.x, i1.y, i1.z), load_sdf(i1.x, i1.y, i1.z), f.x);
    let c = mix(mix(c00, c10, f.y), mix(c01, c11, f.y), f.z);
    let nlen = length(c.xyz);
    let n = select(vec3<f32>(0.0, 0.0, 1.0), c.xyz / nlen, nlen > 1e-5);
    return vec4<f32>(n, c.w);
}

@compute @workgroup_size(64)
fn sample_probes(@builtin(global_invocation_id) gid: vec3<u32>) {
    let idx = gid.x;
    let count = params.counts.z;
    if (idx >= count) {
        return;
    }
    let pos = probe_pos[idx].xyz;
    let lo = params.domain_min_dt.xyz;
    let sim_time = params.domain_max_time.w;
    let ambient = params.phys.w;

    let z_above = max(pos.z - lo.z, 0.0);
    let boundary = smoothstep(0.0, 0.85, z_above);
    let wind = params.wind_turb.xyz * (0.35 + 0.65 * boundary);
    let curl_pos = pos * params.field.x + vec3<f32>(0.0, 0.0, -sim_time * params.field.z);
    var flow = wind + curl_noise(curl_pos) * params.wind_turb.w;

    let sdf = sample_sdf(pos);
    let deflect_r = max(params.field.y, 0.05);
    if (sdf.w < deflect_r) {
        let blend = 1.0 - smoothstep(0.0, deflect_r, sdf.w);
        let vn = dot(flow, sdf.xyz);
        if (vn < 0.0) {
            flow -= sdf.xyz * (vn * blend);
        }
    }

    // Approximate local plume temperature from nearby thermal emitters advected slightly downwind.
    var temp = ambient;
    let em_count = params.counts.x;
    let wind_n = select(vec3<f32>(0.0), normalize(params.wind_turb.xyz), length(params.wind_turb.xyz) > 1e-4);
    for (var i = 0u; i < em_count; i++) {
        let em = emitters[i];
        let delta_t = em.dir_temp.w - ambient;
        if (delta_t > 1.0) {
            let rel = pos - em.origin_weight.xyz;
            let dz = max(rel.z, 0.0);
            let shifted = rel - wind_n * (dz * 0.45);
            let horiz = length(shifted.xy);
            let spread = 0.6 + 0.35 * dz;
            let w = exp(-(horiz * horiz) / (2.0 * spread * spread)) * exp(-dz * 0.28);
            if (rel.z >= -0.3) {
                temp = max(temp, ambient + delta_t * w);
            }
        }
    }

    probe_out[idx] = vec4<f32>(flow, temp);
}
