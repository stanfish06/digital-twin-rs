// Scene tables as integer data textures (Tier::WebGl2, which has no storage buffers). Texel i of a
// table is at (i % 2048, i / 2048); the width matches TABLE_WIDTH in table.rs. Records of 2 or 4
// texels never cross a row because 2048 is a multiple of both.

fn table_at(i: u32) -> vec2<u32> {
    return vec2<u32>(i & 2047u, i >> 11u);
}

//@ geometry
@group(0) @binding(1) var instances: texture_2d<u32>;
@group(0) @binding(2) var clusters: texture_2d<u32>;
@group(0) @binding(3) var cluster_vertices: texture_2d<u32>;
@group(0) @binding(4) var cluster_triangles: texture_2d<u32>;
@group(0) @binding(5) var vertices: texture_2d<u32>;
@group(0) @binding(6) var visible: texture_2d<u32>;

fn load_instance(i: u32) -> Instance {
    let at = table_at(i * 4u);
    let ids = textureLoad(instances, at + vec2<u32>(3u, 0u), 0);
    return Instance(
        bitcast<vec4<f32>>(textureLoad(instances, at, 0)),
        bitcast<vec4<f32>>(textureLoad(instances, at + vec2<u32>(1u, 0u), 0)),
        bitcast<vec4<f32>>(textureLoad(instances, at + vec2<u32>(2u, 0u), 0)),
        ids.x,
        ids.y,
        ids.z,
        ids.w,
    );
}

fn load_cluster(i: u32) -> Cluster {
    let at = table_at(i * 2u);
    let t = textureLoad(clusters, at + vec2<u32>(1u, 0u), 0);
    return Cluster(bitcast<vec4<f32>>(textureLoad(clusters, at, 0)), t.x, t.y, t.z, t.w);
}

fn load_cluster_vertex(i: u32) -> u32 {
    return textureLoad(cluster_vertices, table_at(i), 0).x;
}

fn load_triangle(i: u32) -> u32 {
    return textureLoad(cluster_triangles, table_at(i), 0).x;
}

fn load_vertex(i: u32) -> vec4<u32> {
    return textureLoad(vertices, table_at(i), 0);
}

fn load_visible(i: u32) -> vec2<u32> {
    return textureLoad(visible, table_at(i), 0).xy;
}

//@ shade
@group(1) @binding(0) var materials: texture_2d<u32>;
@group(1) @binding(10) var states: texture_2d<u32>;

fn load_material(i: u32) -> Material {
    let at = table_at(i * 4u);
    let a = bitcast<vec4<f32>>(textureLoad(materials, at, 0));
    let b = textureLoad(materials, at + vec2<u32>(1u, 0u), 0);
    let c = bitcast<vec4<f32>>(textureLoad(materials, at + vec2<u32>(2u, 0u), 0));
    let d = bitcast<vec4<f32>>(textureLoad(materials, at + vec2<u32>(3u, 0u), 0));
    return Material(
        a.xyz,
        a.w,
        bitcast<f32>(b.x),
        b.y,
        bitcast<f32>(b.z),
        bitcast<f32>(b.w),
        c.x,
        c.y,
        c.z,
        c.w,
        d.xyz,
        d.w,
    );
}

fn load_state(i: u32) -> vec4<u32> {
    return textureLoad(states, table_at(i), 0);
}

//@ visible
@group(0) @binding(2) var visible: texture_2d<u32>;

fn load_visible(i: u32) -> vec2<u32> {
    return textureLoad(visible, table_at(i), 0).xy;
}

//@ outline
@group(0) @binding(3) var states: texture_2d<u32>;

fn load_state(i: u32) -> vec4<u32> {
    return textureLoad(states, table_at(i), 0);
}
