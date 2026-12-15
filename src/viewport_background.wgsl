// Neutral CAD backdrop. Colors are linear in the sRGB render target.
// Keep the grid behind the geometry and thin at both low and high DPI.
struct Out {
    @builtin(position) pos: vec4<f32>,
    @location(0) uv: vec2<f32>,
};

@vertex
fn vs_main(@builtin(vertex_index) vi: u32) -> Out {
    var p = array<vec2<f32>, 3>(
        vec2<f32>(-1.0, -1.0),
        vec2<f32>( 3.0, -1.0),
        vec2<f32>(-1.0,  3.0),
    );
    var o: Out;
    o.pos = vec4<f32>(p[vi], 0.0, 1.0);
    o.uv = p[vi] * 0.5 + vec2<f32>(0.5);
    return o;
}

@fragment
fn fs_main(in: Out) -> @location(0) vec4<f32> {
    let top = vec3<f32>(0.0030, 0.0027, 0.0024);
    let bottom = vec3<f32>(0.0065, 0.0058, 0.0050);
    let base = mix(bottom, top, clamp(in.uv.y, 0.0, 1.0));

    let units_per_pixel = max(fwidth(in.uv), vec2<f32>(0.00001));
    let g = in.uv / (units_per_pixel * 24.0);
    let edge_pixels = min(fract(g), 1.0 - fract(g)) * 24.0;
    let grid = 1.0 - smoothstep(0.25, 1.13, min(edge_pixels.x, edge_pixels.y));
    let c = base + vec3<f32>(0.012, 0.010, 0.008) * grid;

    return vec4<f32>(c, 1.0);
}
