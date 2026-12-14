// Solid mesh: per-vertex normal, two-sided Lambert + faint rim. Culling is off,
// so the fragment flips the normal toward the camera to avoid dark inner faces
// when the B-rep winding is inconsistent.

struct Cam {
    view_proj: mat4x4<f32>,
    eye: vec4<f32>,
};

@group(0) @binding(0) var<uniform> cam: Cam;

struct VsIn {
    @location(0) pos: vec3<f32>,
    @location(1) normal: vec3<f32>,
};

struct VsOut {
    @builtin(position) clip: vec4<f32>,
    @location(0) normal: vec3<f32>,
    @location(1) world: vec3<f32>,
};

@vertex
fn vs_main(v: VsIn) -> VsOut {
    var o: VsOut;
    o.clip = cam.view_proj * vec4<f32>(v.pos, 1.0);
    o.normal = v.normal;
    o.world = v.pos;
    return o;
}

@fragment
fn fs_main(in: VsOut) -> @location(0) vec4<f32> {
    var n = normalize(in.normal);
    let to_eye = normalize(cam.eye.xyz - in.world);
    if (dot(n, to_eye) < 0.0) {
        n = -n;
    }
    let light = normalize(vec3<f32>(0.45, 0.35, 0.82));
    let diff = max(dot(n, light), 0.0);
    let rim = pow(1.0 - max(dot(n, to_eye), 0.0), 3.0) * 0.16;
    let base = vec3<f32>(0.62, 0.66, 0.74);
    let c = base * (0.30 + 0.75 * diff) + vec3<f32>(rim);
    return vec4<f32>(c, 1.0);
}