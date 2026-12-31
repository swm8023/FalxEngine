// The vertex stream is tightly packed, with no padding between vec3 attributes.
@shader(domain(compute), hidden)
struct Influence {
    joints: vec4u,
    weights: vec4f,
}

struct SkinParams {
    // x = palette_offset (in vec4f units), y = vertex_count, z = influence_stride (0 = morph-only), w = flags (bit0 = DQS, bit1 = Morph active)
    core: vec4u,
    // x = morph_weight_offset (in f32 units), y = morph_target_count, z = reserved, w = reserved
    morph: vec4u,
}

struct DqAccum {
    ref_real: vec4f,
    real: vec4f,
    dual: vec4f,
    has_ref: u32,
}

@group(0) @binding(0) var<storage, read> vertices: array<f32>;
@group(0) @binding(1) var<storage, read> influences: array<Influence>;
@group(0) @binding(2) var<storage, read> palette: array<vec4f>;
@group(0) @binding(3) var<storage, read_write> deformed: array<f32>;
@group(0) @binding(4) var<uniform> params: SkinParams;
@group(0) @binding(5) var<storage, read> morph_offsets: array<u32>;
@group(0) @binding(6) var<storage, read> morph_deltas: array<vec4f>;
@group(0) @binding(7) var<storage, read> morph_weights: array<f32>;

fn read3(i: u32) -> vec3f {
    return vec3f(vertices[i], vertices[i + 1u], vertices[i + 2u]);
}

fn safe_unit(v: vec3f, fallback: vec3f) -> vec3f {
    if (dot(v, v) > 1e-16) {
        return normalize(v);
    }
    return fallback;
}

fn read_mat4(palette_offset: u32, joint: u32) -> mat4x4f {
    let off = palette_offset + joint * 4u;
    return mat4x4f(
        palette[off],
        palette[off + 1u],
        palette[off + 2u],
        palette[off + 3u],
    );
}

fn dq_accum_joint(acc: DqAccum, palette_offset: u32, joint: u32, w: f32) -> DqAccum {
    if (w <= 0.0) {
        return acc;
    }
    var res = acc;
    let off = palette_offset + joint * 2u;
    let qr = palette[off];
    let qd = palette[off + 1u];
    var s = w;
    if (res.has_ref == 0u) {
        res.ref_real = qr;
        res.has_ref = 1u;
    } else if (dot(res.ref_real, qr) < 0.0) {
        s = -w;
    }
    res.real += qr * s;
    res.dual += qd * s;
    return res;
}

fn dq_rotate_vec(qr: vec4f, v: vec3f) -> vec3f {
    return v + 2.0 * cross(qr.xyz, cross(qr.xyz, v) + qr.w * v);
}

fn dq_transform_point(qr: vec4f, qd: vec4f, p: vec3f) -> vec3f {
    let t = 2.0 * (qd.xyz * qr.w - qr.xyz * qd.w + cross(qr.xyz, qd.xyz));
    return dq_rotate_vec(qr, p) + t;
}

@pass(role(skinning), name(deform))
@compute @workgroup_size(64)
fn skin_main(@builtin(global_invocation_id) thread: vec3u) {
    let i = thread.x;
    let count = params.core.y;
    if (i >= count) { return; }

    let palette_offset = params.core.x;
    let stride = params.core.z;
    let flags = params.core.w;
    let j = i * 22u;

    var base_pos = read3(j);
    var base_nrm = read3(j + 3u);
    var base_tan = read3(j + 6u);

    if ((flags & 2u) != 0u) {
        let morph_weight_offset = params.morph.x;
        let morph_target_count = params.morph.y;
        let begin = morph_offsets[i];
        let end = morph_offsets[i + 1u];
        var dp = vec3f(0.0);
        var dn = vec3f(0.0);
        var dt = vec3f(0.0);
        var morph_changed = false;
        for (var m = begin; m < end; m++) {
            let base_idx = m * 3u;
            let d0 = morph_deltas[base_idx];
            let target_idx = bitcast<u32>(d0.w);
            if (target_idx < morph_target_count) {
                let w = morph_weights[morph_weight_offset + target_idx];
                if (w != 0.0) {
                    let d1 = morph_deltas[base_idx + 1u];
                    let d2 = morph_deltas[base_idx + 2u];
                    dp += d0.xyz * w;
                    dn += d1.xyz * w;
                    dt += d2.xyz * w;
                    morph_changed = true;
                }
            }
        }
        if (morph_changed) {
            base_pos += dp;
            base_nrm = safe_unit(base_nrm + dn, base_nrm);
            let morphed_tan = base_tan + dt;
            base_tan = safe_unit(morphed_tan - base_nrm * dot(morphed_tan, base_nrm), base_tan);
        }
    }

    var pos = base_pos;
    var normal = base_nrm;
    var tangent = base_tan;
    var orientation = 1.0;

    if (stride != 0u) {
        if ((flags & 1u) != 0u) {
            var acc = DqAccum(vec4f(0.0), vec4f(0.0), vec4f(0.0), 0u);
            for (var set_index = 0u; set_index < stride; set_index++) {
                let v = influences[i * stride + set_index];
                acc = dq_accum_joint(acc, palette_offset, v.joints.x, v.weights.x);
                acc = dq_accum_joint(acc, palette_offset, v.joints.y, v.weights.y);
                acc = dq_accum_joint(acc, palette_offset, v.joints.z, v.weights.z);
                acc = dq_accum_joint(acc, palette_offset, v.joints.w, v.weights.w);
            }
            let len_sq = dot(acc.real, acc.real);
            if (len_sq > 1e-16) {
                let inv_len = 1.0 / sqrt(len_sq);
                let q_real = acc.real * inv_len;
                var q_dual = acc.dual * inv_len;
                q_dual -= q_real * dot(q_real, q_dual);
                pos = dq_transform_point(q_real, q_dual, base_pos);
                normal = safe_unit(dq_rotate_vec(q_real, base_nrm), base_nrm);
                let t = dq_rotate_vec(q_real, base_tan);
                tangent = safe_unit(t - normal * dot(t, normal), base_tan);
            }
        } else {
            var skin_mat = mat4x4f(vec4f(0.0), vec4f(0.0), vec4f(0.0), vec4f(0.0));
            for (var set_index = 0u; set_index < stride; set_index++) {
                let v = influences[i * stride + set_index];
                if (v.weights.x != 0.0) { skin_mat += read_mat4(palette_offset, v.joints.x) * v.weights.x; }
                if (v.weights.y != 0.0) { skin_mat += read_mat4(palette_offset, v.joints.y) * v.weights.y; }
                if (v.weights.z != 0.0) { skin_mat += read_mat4(palette_offset, v.joints.z) * v.weights.z; }
                if (v.weights.w != 0.0) { skin_mat += read_mat4(palette_offset, v.joints.w) * v.weights.w; }
            }
            pos = (skin_mat * vec4f(base_pos, 1.0)).xyz;
            let a = skin_mat[0].xyz;
            let b = skin_mat[1].xyz;
            let c = skin_mat[2].xyz;
            let cof = mat3x3f(cross(b, c), cross(c, a), cross(a, b));
            orientation = select(1.0, -1.0, dot(a, cof[0]) < 0.0);
            normal = safe_unit((cof * base_nrm) * orientation, base_nrm);
            let t = mat3x3f(a, b, c) * base_tan;
            tangent = safe_unit(t - normal * dot(t, normal), base_tan);
        }
    }

    deformed[j] = pos.x;
    deformed[j + 1u] = pos.y;
    deformed[j + 2u] = pos.z;
    deformed[j + 3u] = normal.x;
    deformed[j + 4u] = normal.y;
    deformed[j + 5u] = normal.z;
    deformed[j + 6u] = tangent.x;
    deformed[j + 7u] = tangent.y;
    deformed[j + 8u] = tangent.z;
    deformed[j + 9u] = vertices[j + 9u] * orientation;
    for (var k = 10u; k < 22u; k++) {
        deformed[j + k] = vertices[j + k];
    }
}
