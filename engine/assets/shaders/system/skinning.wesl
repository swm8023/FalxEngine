// The vertex stream is tightly packed, with no padding between vec3 attributes.
@shader(domain(compute), hidden)
struct Influence {
    joints: vec4u,
    weights: vec4f,
}
@group(0) @binding(0) var<storage, read> vertices: array<f32>;
@group(0) @binding(1) var<storage, read> influences: array<Influence>;
@group(0) @binding(2) var<storage, read> palette: array<mat4x4f>;
@group(0) @binding(3) var<storage, read_write> deformed: array<f32>;
// params = (palette_offset_mats, vertex_count, influence_stride, flags [0 = LBS; reserved for DQS])
@group(0) @binding(4) var<uniform> params: vec4u;

fn read3(i: u32) -> vec3f {
    return vec3f(vertices[i], vertices[i+1u], vertices[i+2u]);
}

fn safe_unit(v: vec3f, fallback: vec3f) -> vec3f {
    return select(fallback, normalize(v), dot(v,v)>1e-16);
}

@pass(role(skinning), name(deform))
@compute @workgroup_size(64)
fn skin_main(@builtin(global_invocation_id) thread: vec3u) {
    let i = thread.x;
    let count = params.y;
    if (i >= count) { return; }
    let palette_offset = params.x;
    let stride = params.z;
    var m: mat4x4f;
    for (var setIndex = 0u; setIndex < stride; setIndex++) {
        let v = influences[i*stride + setIndex];
        m += palette[palette_offset + v.joints.x]*v.weights.x
           + palette[palette_offset + v.joints.y]*v.weights.y
           + palette[palette_offset + v.joints.z]*v.weights.z
           + palette[palette_offset + v.joints.w]*v.weights.w;
    }
    let j = i * 22u;
    let pos = m * vec4f(read3(j), 1.0);
    let a = m[0].xyz;
    let b = m[1].xyz;
    let c = m[2].xyz;
    let cof = mat3x3f(cross(b,c),cross(c,a),cross(a,b));
    let orientation = select(1.0,-1.0,dot(a,cof[0])<0.0);
    let normal = safe_unit((cof * read3(j+3u))*orientation,read3(j+3u));
    let t = mat3x3f(a,b,c) * read3(j+6u);
    let tangent = safe_unit(t - normal * dot(t,normal),read3(j+6u));
    for (var k=0u; k<3u; k++) {
        deformed[j+k] = pos[k];
        deformed[j+3u+k] = normal[k];
        deformed[j+6u+k] = tangent[k];
    }
    deformed[j+9u] = vertices[j+9u]*orientation;
    for (var k=10u; k<22u; k++) { deformed[j+k] = vertices[j+k]; }
}
