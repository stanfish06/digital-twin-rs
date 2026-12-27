// Instance selection: frustum test, small-part cull and LOD pick. The including module declares
// the `camera`, `meshes` and `lods` bindings.

fn sphere_visible(c: vec3<f32>, r: f32) -> bool {
    for (var k = 0u; k < 6u; k = k + 1u) {
        let p = camera.planes[k];
        if (dot(p.xyz, c) + p.w < -r) {
            return false;
        }
    }
    return true;
}

// Global LOD index to draw the instance at, or -1 when the part is culled.
fn select_lod(inst: Instance) -> i32 {
    if ((inst.mesh & INSTANCE_HIDDEN) != 0u) {
        return -1;
    }
    let layer = select(LAYER_SOLID, LAYER_SEE_THROUGH, (inst.mesh & INSTANCE_SEE_THROUGH) != 0u);
    if (camera.counts.w != 0u && camera.counts.w != layer) {
        return -1;
    }
    let mesh = meshes[inst.mesh & INSTANCE_MESH];
    let c = xform(inst, mesh.sphere.xyz);
    let r = mesh.sphere.w * max_scale(inst);
    if (!sphere_visible(c, r)) {
        return -1;
    }
    // Pixels (or shadow texels) per meter at the part.
    var px_per_m = camera.eye.w;
    if (camera.proj.x < 0.5) {
        px_per_m = camera.eye.w / max(distance(c, camera.eye.xyz) - r, 0.01);
    }
    // Small-part culling: drop parts below the minimum projected size.
    if (2.0 * r * px_per_m < camera.params.w) {
        return -1;
    }
    // Coarsest LOD whose error stays under the pixel tolerance.
    var lod_i = 0u;
    for (var k = mesh.lod_count - 1u; k > 0u; k = k - 1u) {
        if (lods[mesh.lod_offset + k].error * px_per_m <= camera.params.z) {
            lod_i = k;
            break;
        }
    }
    return i32(mesh.lod_offset + lod_i);
}
