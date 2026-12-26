@shader(domain(ui), hidden)
@keyword
override OUTPUT_SRGB: bool = false;

struct UiBatch {
    viewport: vec2<f32>,
    base_quad: u32,
    _pad: u32,
};

struct UiQuad {
    rect: vec4<f32>,
    uv_rect: vec4<f32>,
    fill_color: vec4<f32>,
    border_color: vec4<f32>,
    border_width: vec4<f32>,
    radius: vec4<f32>,
    flags: vec4<u32>,
};

@group(0) @binding(0) var<uniform> ui_batch: UiBatch;
@group(0) @binding(1) var<storage, read> quads: array<UiQuad>;
@group(0) @binding(2) var ui_tex: texture_2d<f32>;
@group(0) @binding(3) var ui_sampler: sampler;

struct VsOut {
    @builtin(position) clip_pos: vec4<f32>,
    @location(0) local_uv: vec2<f32>,
    @location(1) tex_uv: vec2<f32>,
    @location(2) fill_color: vec4<f32>,
    @location(3) border_color: vec4<f32>,
    @location(4) border_width: vec4<f32>,
    @location(5) radius: vec4<f32>,
    @location(6) size: vec2<f32>,
    @location(7) @interpolate(flat) mode: u32,
};

@vertex
fn vertex_main(
    @builtin(vertex_index) vid: u32,
    @builtin(instance_index) iid: u32,
) -> VsOut {
    let q = quads[ui_batch.base_quad + iid];

    var corner = vec2<f32>(0.0, 0.0);
    if (vid == 1u) {
        corner = vec2<f32>(1.0, 0.0);
    } else if (vid == 2u) {
        corner = vec2<f32>(1.0, 1.0);
    } else if (vid == 3u) {
        corner = vec2<f32>(0.0, 0.0);
    } else if (vid == 4u) {
        corner = vec2<f32>(1.0, 1.0);
    } else if (vid == 5u) {
        corner = vec2<f32>(0.0, 1.0);
    }

    let px = q.rect.xy + corner * q.rect.zw;
    let vp = max(ui_batch.viewport, vec2<f32>(1.0, 1.0));
    let ndc = vec2<f32>(
        (px.x / vp.x) * 2.0 - 1.0,
        1.0 - (px.y / vp.y) * 2.0,
    );

    var out: VsOut;
    out.clip_pos = vec4<f32>(ndc, 0.0, 1.0);
    out.local_uv = corner;
    out.tex_uv = mix(q.uv_rect.xy, q.uv_rect.zw, corner);
    out.fill_color = q.fill_color;
    out.border_color = q.border_color;
    out.border_width = q.border_width;
    out.radius = q.radius;
    out.size = q.rect.zw;
    out.mode = q.flags.x;
    return out;
}

fn srgb_to_linear(c: vec3<f32>) -> vec3<f32> {
    let lo = c / 12.92;
    let hi = pow(max((c + vec3<f32>(0.055)) / 1.055, vec3<f32>(0.0)), vec3<f32>(2.4));
    return select(lo, hi, c > vec3<f32>(0.04045));
}

fn linear_to_srgb(c: vec3<f32>) -> vec3<f32> {
    let lo = c * 12.92;
    let hi = 1.055 * pow(max(c, vec3<f32>(0.0)), vec3<f32>(1.0 / 2.4)) - vec3<f32>(0.055);
    return select(lo, hi, c > vec3<f32>(0.0031308));
}

fn sd_rounded_box(p: vec2<f32>, half_size: vec2<f32>, radii: vec4<f32>) -> f32 {
    let rx = select(vec2<f32>(radii.x, radii.w), vec2<f32>(radii.y, radii.z), p.x > 0.0);
    let r = min(select(rx.x, rx.y, p.y > 0.0), min(half_size.x, half_size.y));
    let q = abs(p) - half_size + vec2<f32>(r, r);
    return min(max(q.x, q.y), 0.0) + length(max(q, vec2<f32>(0.0, 0.0))) - r;
}

@pass(role(ui_2d), name(ui), vertex(vertex_main), cull(none), blend(blend), depth_write(false))
@fragment
fn fragment_main(in: VsOut) -> @location(0) vec4<f32> {
    let sampled = textureSample(ui_tex, ui_sampler, in.tex_uv);

    if (in.mode == 2u) {
        // GlyphMask: atlas stores RGBA8 [255, 255, 255, alpha]; fill_color is sRGB.
        let alpha = in.fill_color.a * sampled.a;
        if (alpha <= 0.001) {
            discard;
        }
        var rgb = in.fill_color.rgb;
        if (!OUTPUT_SRGB) {
            rgb = srgb_to_linear(rgb);
        }
        return vec4<f32>(rgb, alpha);
    }

    if (in.mode == 3u) {
        // GlyphColor: atlas stores RGBA8 sRGB color glyph.
        let col = sampled * in.fill_color;
        if (col.a <= 0.001) {
            discard;
        }
        var rgb = col.rgb;
        if (!OUTPUT_SRGB) {
            rgb = srgb_to_linear(rgb);
        }
        return vec4<f32>(rgb, col.a);
    }

    let half_size = max(in.size * 0.5, vec2<f32>(0.5, 0.5));
    let p = (in.local_uv - vec2<f32>(0.5, 0.5)) * in.size;
    let outer_d = sd_rounded_box(p, half_size, in.radius);
    let outer_alpha = clamp(0.5 - outer_d, 0.0, 1.0);
    if (outer_alpha <= 0.001) {
        discard;
    }

    if (in.mode == 1u) {
        // Textured UI Image: sampled is linear (hardware sRGB texture), tint is sRGB.
        let tint_lin = srgb_to_linear(in.fill_color.rgb);
        var rgb = sampled.rgb * tint_lin;
        let alpha = sampled.a * in.fill_color.a * outer_alpha;
        if (alpha <= 0.001) {
            discard;
        }
        if (OUTPUT_SRGB) {
            rgb = linear_to_srgb(rgb);
        }
        return vec4<f32>(rgb, alpha);
    }

    // SolidRect + optional independent 4-side border.
    let bw = in.border_width;
    let has_border = (bw.x + bw.y + bw.z + bw.w) > 0.001 && in.border_color.a > 0.001;
    var final_col = in.fill_color;
    if (has_border) {
        let inner_half = max(
            vec2<f32>(half_size.x - (bw.x + bw.y) * 0.5, half_size.y - (bw.z + bw.w) * 0.5),
            vec2<f32>(0.0, 0.0),
        );
        let inner_center = vec2<f32>((bw.x - bw.y) * 0.5, (bw.z - bw.w) * 0.5);
        let max_b = max(max(bw.x, bw.y), max(bw.z, bw.w));
        let inner_r = max(in.radius - vec4<f32>(max_b), vec4<f32>(0.0));
        let inner_d = sd_rounded_box(p - inner_center, inner_half, inner_r);
        let border_mix = clamp(inner_d + 0.5, 0.0, 1.0);
        final_col = mix(in.fill_color, in.border_color, border_mix);
    }

    let alpha = final_col.a * outer_alpha;
    if (alpha <= 0.001) {
        discard;
    }
    var rgb = final_col.rgb;
    if (!OUTPUT_SRGB) {
        rgb = srgb_to_linear(rgb);
    }
    return vec4<f32>(rgb, alpha);
}
