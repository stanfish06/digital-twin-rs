// 8x8 Bayer threshold of a cell, in (0, 1); `threshold` in dt-ui's dither.rs is the same matrix.
fn bayer(cell: vec2<f32>) -> f32 {
    let c = bitcast<vec2<u32>>(vec2<i32>(cell)) & vec2<u32>(7u);
    let q = c.x ^ c.y;
    var v = 0u;
    for (var b = 0u; b < 3u; b = b + 1u) {
        v = v | (((q >> b) & 1u) << (5u - (2u * b)));
        v = v | (((c.y >> b) & 1u) << (4u - (2u * b)));
    }
    return (f32(v) + 0.5) / 64.0;
}
