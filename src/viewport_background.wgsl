// Isometric CAD-style background: vertical gradient + faint ground grid.
// Drawn with depth writes off, alpha opaque.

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
    let top = vec3<f32>(0.028, 0.040, 0.065);
    let bot = vec3<f32>(0.170, 0.205, 0.265);
    let base = mix(bot, top, clamp(in.uv.y, 0.0, 1.0));

    // faint grid, ~16 cells across, ~1 px lines
    let cells = 16.0;
    let g = in.uv * cells;
    let d = min(fract(g.x), 1.0 - fract(g.x)) + min(fract(g.y), 1.0 - fract(g.y));
    let line = 1.0 - smoothstep(0.0, 0.06, d);
    let c = base + vec3<f32>(0.09, 0.12, 0.16) * line;

    return vec4<f32>(c, 1.0);
}