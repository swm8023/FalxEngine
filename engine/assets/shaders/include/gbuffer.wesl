// Shared Falx compact 4x32-bit GBuffer protocol (`falx::gbuffer`).
//
// MRT layout (BasePass outputs 5 attachments; Deferred LightingPass accumulates RGB onto SceneColor):
//   @location(0) scene_color : Rg11b10Ufloat (primary) / Rgba16Float (fallback & planar)
//                              RGB = HDR (Emissive + BakedDiffuse + Unlit) * exposure
//                              A   = planar opaque_alpha (depth / lens signed distance)
//   @location(1) gb_a        : Rgb10a2Unorm (4 B)
//                              RG10 = oct_pack(N) * 0.5 + 0.5, B10 = Roughness,
//                              A2   = bit0 ReceiveShadow | bit1 HasBake
//   @location(2) gb_b        : Rgba8UnormSrgb (4 B)
//                              RGB  = BaseColor (hardware sRGB), A = MaterialAO / StaticAO (linear)
//   @location(3) gb_c        : Rgba8Unorm (4 B)
//                              R    = Metallic
//                              G    = Specular (F0 = 0.08 * Specular; F90 on SpecularTint)
//                              B    = ExtParam (Horizon on DefaultLit, CoatWeight, Translucency, Anisotropy, SubsurfaceWeight)
//                              A    = [3:0] ShadingModelID (0..7) | [6:4] MirrorSlot/DivergingFar | [7] SelectiveFlag
//   @location(4) gb_d        : Rgba8Unorm (4 B)
//                              RGBA = 32-bit CustomData multiplexed by ShadingModelID
//                              DefaultLit: RGBA = oct16x2 geometry normal. Foliage: R = Horizon, GBA = oct12x2.
//                              For these two models only, C.a[7] marks a valid geometry normal in D.

public const SHADING_MODEL_UNLIT: u32 = 0u;
public const SHADING_MODEL_DEFAULT_LIT: u32 = 1u;
public const SHADING_MODEL_CLEAR_COAT: u32 = 2u;
public const SHADING_MODEL_CLOTH: u32 = 3u;
public const SHADING_MODEL_ANISOTROPIC: u32 = 4u;
public const SHADING_MODEL_FOLIAGE: u32 = 5u;
public const SHADING_MODEL_SPECULAR_TINT: u32 = 6u;
public const SHADING_MODEL_SUBSURFACE: u32 = 7u;
public const SHADING_MODEL_AUTO: u32 = 254u;
public const SHADING_MODEL_CUSTOM_FORWARD: u32 = 255u;

public struct GBufferOutputs {
    @location(0) scene_color: vec4<f32>,
    @location(1) gb_a: vec4<f32>,
    @location(2) gb_b: vec4<f32>,
    @location(3) gb_c: vec4<f32>,
    @location(4) gb_d: vec4<f32>,
};

public struct SurfaceGBufferInput {
    scene_color: vec4<f32>,
    base_color: vec3<f32>,
    normal: vec3<f32>,
    metallic: f32,
    specular: f32,
    roughness: f32,
    ao: f32,
    ext_param: f32,
    shading_model: u32,
    receive_shadow: bool,
    has_bake: bool,
    mirror_or_field: u32,
    selective_flag: bool,
    custom_data: vec4<f32>,
};

public struct DecodedGBufferC {
    metallic: f32,
    specular: f32,
    ext_param: f32,
    shading_model: u32,
    mirror_or_field: u32,
    selective_flag: bool,
};

public struct DecodedGBufferAB {
    normal: vec3<f32>,
    roughness: f32,
    receive_shadow: bool,
    has_bake: bool,
    base_color: vec3<f32>,
    ao: f32,
};

public struct TangentBasis {
    t: vec3<f32>,
    b: vec3<f32>,
};

fn safe_unit(v: vec3<f32>) -> vec3<f32> {
    let len2 = dot(v, v);
    return select(vec3<f32>(0.0, 1.0, 0.0), v * inverseSqrt(len2), len2 > 1e-18);
}

fn oct_wrap(p: vec2<f32>) -> vec2<f32> {
    return (1.0 - abs(p.yx)) * select(vec2<f32>(-1.0), vec2<f32>(1.0), p >= vec2<f32>(0.0));
}

public fn oct_pack(n: vec3<f32>) -> vec2<f32> {
    let sum = max(abs(n.x) + abs(n.y) + abs(n.z), 1e-8);
    let p = n.xy / sum;
    return clamp(select(p, oct_wrap(p), n.z < 0.0), vec2<f32>(-1.0), vec2<f32>(1.0));
}

public fn oct_unpack(p: vec2<f32>) -> vec3<f32> {
    let z = 1.0 - abs(p.x) - abs(p.y);
    return safe_unit(vec3<f32>(select(p, oct_wrap(p), z < 0.0), z));
}

public fn oct_pack_unorm(n: vec3<f32>) -> vec2<f32> {
    return oct_pack(n) * 0.5 + 0.5;
}

public fn oct_unpack_unorm(encoded: vec2<f32>) -> vec3<f32> {
    return oct_unpack(encoded * 2.0 - 1.0);
}

// Store the same facing-corrected vertex normal used by Forward, independently
// of the normal-mapped shading normal in A. Degenerate inputs keep the depth fallback.
public fn valid_geom_normal(n: vec3<f32>) -> bool {
    let len2 = dot(n, n);
    return len2 > 0.999 && len2 < 1.001;
}

// DefaultLit stores the high bytes of both coordinates first, then the low bytes.
public fn pack_geom_normal_16(n: vec3<f32>) -> vec4<f32> {
    let oct16 = round(oct_pack_unorm(n) * 65535.0);
    let high_bytes = floor(oct16 / 256.0);
    return vec4<f32>(high_bytes, oct16 - high_bytes * 256.0) / 255.0;
}

public fn unpack_geom_normal_16(d: vec4<f32>) -> vec3<f32> {
    // The texture has already divided each byte by 255, and 65535 = 255 * 257.
    return oct_unpack_unorm((d.xy * 256.0 + d.zw) / 257.0);
}

// Foliage reserves D.r for horizon. D.gb hold the high bytes and D.a contains
// the low four bits of X followed by the low four bits of Y.
public fn pack_geom_normal_12(n: vec3<f32>) -> vec3<f32> {
    let oct12 = round(oct_pack_unorm(n) * 4095.0);
    let high_bytes = floor(oct12 / 16.0);
    let low_pair = oct12 - high_bytes * 16.0;
    let packed_low = dot(low_pair, vec2<f32>(1.0, 16.0));
    return vec3<f32>(high_bytes, packed_low) / 255.0;
}

public fn unpack_geom_normal_12(gba: vec3<f32>) -> vec3<f32> {
    let low = round(gba.z * 255.0);
    let low_y = floor(low / 16.0);
    let low_pair = vec2<f32>(low - low_y * 16.0, low_y);
    return oct_unpack_unorm((round(gba.xy * 255.0) * 16.0 + low_pair) / 4095.0);
}

// Branchless orthonormal basis around a unit normal (Duff et al. 2017).
public fn build_orthonormal_basis(n: vec3<f32>) -> TangentBasis {
    let s = select(-1.0, 1.0, n.z >= 0.0);
    let a = -1.0 / (s + n.z);
    let b = n.x * n.y * a;
    let t = vec3<f32>(1.0 + s * n.x * n.x * a, s * b, -s * n.x);
    let bt = vec3<f32>(b, s + n.y * n.y * a, -n.y);
    return TangentBasis(t, bt);
}

public fn encode_tangent_angle(n: vec3<f32>, tangent: vec3<f32>) -> f32 {
    let qn = oct_unpack_unorm(round(oct_pack_unorm(safe_unit(n)) * 1023.0) / 1023.0);
    let basis = build_orthonormal_basis(qn);
    let x = dot(tangent, basis.t);
    let y = dot(tangent, basis.b);
    return fract(atan2(y, x) * 0.15915494309);
}

public fn decode_tangent_angle(n: vec3<f32>, encoded: f32) -> vec3<f32> {
    let basis = build_orthonormal_basis(n);
    let angle = encoded * 6.28318530718;
    return safe_unit(basis.t * cos(angle) + basis.b * sin(angle));
}

public fn pack_gbuffer(s: SurfaceGBufferInput) -> GBufferOutputs {
    var out: GBufferOutputs;
    out.scene_color = s.scene_color;
    if (s.shading_model == SHADING_MODEL_UNLIT) {
        out.gb_a = vec4<f32>(0.0);
        out.gb_b = vec4<f32>(0.0);
        out.gb_c = vec4<f32>(0.0);
        out.gb_d = vec4<f32>(0.0);
        return out;
    }
    let a_flags = select(0u, 1u, s.receive_shadow) | select(0u, 2u, s.has_bake);
    out.gb_a = vec4<f32>(
        oct_pack_unorm(safe_unit(s.normal)),
        clamp(s.roughness, 0.0, 1.0),
        f32(a_flags) / 3.0,
    );
    out.gb_b = vec4<f32>(
        clamp(s.base_color, vec3<f32>(0.0), vec3<f32>(1.0)),
        clamp(s.ao, 0.0, 1.0),
    );
    let c_byte = (s.shading_model & 15u)
        | ((s.mirror_or_field & 7u) << 4u)
        | select(0u, 128u, s.selective_flag);
    out.gb_c = vec4<f32>(
        clamp(s.metallic, 0.0, 1.0),
        clamp(s.specular, 0.0, 1.0),
        clamp(s.ext_param, 0.0, 1.0),
        f32(c_byte) / 255.0,
    );
    out.gb_d = clamp(s.custom_data, vec4<f32>(0.0), vec4<f32>(1.0));
    return out;
}

public fn unpack_gbuffer_c(raw_c: vec4<f32>) -> DecodedGBufferC {
    let c_byte = u32(round(clamp(raw_c.a, 0.0, 1.0) * 255.0));
    return DecodedGBufferC(
        raw_c.r,
        raw_c.g,
        raw_c.b,
        c_byte & 15u,
        (c_byte >> 4u) & 7u,
        (c_byte & 128u) != 0u,
    );
}

public fn unpack_gbuffer_ab(raw_a: vec4<f32>, raw_b: vec4<f32>) -> DecodedGBufferAB {
    let a_flags = u32(round(clamp(raw_a.a, 0.0, 1.0) * 3.0));
    return DecodedGBufferAB(
        oct_unpack_unorm(raw_a.rg),
        clamp(raw_a.b, 0.04, 1.0),
        (a_flags & 1u) != 0u,
        (a_flags & 2u) != 0u,
        raw_b.rgb,
        raw_b.a,
    );
}

public fn unpack_gbuffer_d(raw_d: vec4<f32>) -> vec4<f32> {
    return raw_d;
}

fn unproject_pixel(pixel_center: vec2<f32>, depth: f32, inv_size: vec2<f32>, inv_vp: mat4x4<f32>) -> vec3<f32> {
    let ndc = pixel_center * inv_size * vec2<f32>(2.0, -2.0) + vec2<f32>(-1.0, 1.0);
    let p = inv_vp * vec4<f32>(ndc, depth, 1.0);
    return p.xyz / max(abs(p.w), 1e-8) * select(1.0, -1.0, p.w < 0.0);
}

// Reconstruct a silhouette-guarded geometric face normal from depth using
// 3-tap minimum depth difference along X and Y.
public fn reconstruct_geom_normal(
    depth_tex: texture_depth_2d,
    coord: vec2<i32>,
    dims: vec2<i32>,
    inv_vp: mat4x4<f32>,
    world_center: vec3<f32>,
    center_depth: f32,
    view_dir: vec3<f32>,
    shading_n: vec3<f32>,
) -> vec3<f32> {
    let max_c = dims - vec2<i32>(1);
    let inv_size = 1.0 / max(vec2<f32>(dims), vec2<f32>(1.0));
    let center_px = vec2<f32>(coord) + 0.5;

    let c_l = clamp(coord + vec2<i32>(-1, 0), vec2<i32>(0), max_c);
    let c_r = clamp(coord + vec2<i32>(1, 0), vec2<i32>(0), max_c);
    let c_u = clamp(coord + vec2<i32>(0, -1), vec2<i32>(0), max_c);
    let c_d = clamp(coord + vec2<i32>(0, 1), vec2<i32>(0), max_c);

    let d_l = textureLoad(depth_tex, c_l, 0);
    let d_r = textureLoad(depth_tex, c_r, 0);
    let d_u = textureLoad(depth_tex, c_u, 0);
    let d_d = textureLoad(depth_tex, c_d, 0);

    let valid_l = (c_l.x != coord.x) && (d_l < 1.0);
    let valid_r = (c_r.x != coord.x) && (d_r < 1.0);
    let valid_u = (c_u.y != coord.y) && (d_u < 1.0);
    let valid_d = (c_d.y != coord.y) && (d_d < 1.0);
    if ((!valid_l && !valid_r) || (!valid_u && !valid_d)) {
        return shading_n;
    }

    let err_l = select(1e9, abs(center_depth - d_l), valid_l);
    let err_r = select(1e9, abs(d_r - center_depth), valid_r);
    let use_l = err_l < err_r;
    let px_x = select(center_px + vec2<f32>(1.0, 0.0), center_px + vec2<f32>(-1.0, 0.0), use_l);
    let dp_x = select(d_r, d_l, use_l);
    let raw_dx = unproject_pixel(px_x, dp_x, inv_size, inv_vp) - world_center;
    let dx = select(raw_dx, -raw_dx, use_l);

    let err_u = select(1e9, abs(center_depth - d_u), valid_u);
    let err_d = select(1e9, abs(d_d - center_depth), valid_d);
    let use_u = err_u < err_d;
    let px_y = select(center_px + vec2<f32>(0.0, 1.0), center_px + vec2<f32>(0.0, -1.0), use_u);
    let dp_y = select(d_d, d_u, use_u);
    let raw_dy = unproject_pixel(px_y, dp_y, inv_size, inv_vp) - world_center;
    let dy = select(raw_dy, -raw_dy, use_u);

    let raw = cross(dy, dx);
    let len2 = dot(raw, raw);
    if (len2 <= 1e-18) {
        return shading_n;
    }
    var geom = raw * inverseSqrt(len2);
    if (dot(geom, view_dir) < 0.0) {
        geom = -geom;
    }
    let align = dot(geom, shading_n);
    let trust = smoothstep(0.15, 0.45, align);
    return safe_unit(mix(shading_n, geom, trust));
}
