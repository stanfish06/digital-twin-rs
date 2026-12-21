// Scene tables as storage buffers (Tier::Core). fetch_texture.wgsl has the same functions over
// data textures; a pass reads tables only through these functions. Sections are included per pass
// because passes bind the tables at different slots.

//@ geometry
@group(0) @binding(1) var<storage, read> instances: array<Instance>;
@group(0) @binding(2) var<storage, read> clusters: array<Cluster>;
@group(0) @binding(3) var<storage, read> cluster_vertices: array<u32>;
@group(0) @binding(4) var<storage, read> cluster_triangles: array<u32>;
@group(0) @binding(5) var<storage, read> vertices: array<vec4<u32>>;
@group(0) @binding(6) var<storage, read> visible: array<vec2<u32>>;

fn load_instance(i: u32) -> Instance {
    return instances[i];
}

fn load_cluster(i: u32) -> Cluster {
    return clusters[i];
}

fn load_cluster_vertex(i: u32) -> u32 {
    return cluster_vertices[i];
}

fn load_triangle(i: u32) -> u32 {
    return cluster_triangles[i];
}

fn load_vertex(i: u32) -> vec4<u32> {
    return vertices[i];
}

fn load_visible(i: u32) -> vec2<u32> {
    return visible[i];
}

//@ shade
@group(1) @binding(0) var<storage, read> materials: array<Material>;
@group(1) @binding(10) var<storage, read> states: array<vec4<u32>>;

fn load_material(i: u32) -> Material {
    return materials[i];
}

fn load_state(i: u32) -> vec4<u32> {
    return states[i];
}

//@ visible
@group(0) @binding(2) var<storage, read> visible: array<vec2<u32>>;

fn load_visible(i: u32) -> vec2<u32> {
    return visible[i];
}

//@ outline
@group(0) @binding(3) var<storage, read> states: array<vec4<u32>>;

fn load_state(i: u32) -> vec4<u32> {
    return states[i];
}
