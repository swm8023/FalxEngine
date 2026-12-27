// Optional FLXRFL01/02 tail of the environment buffer. All offsets are vec4s
// except pixel indices, which address two RGBA16F texels per vec4.
import super::irradiance_volume::irradiance_volume;

public struct LocalReflections {
    descriptors: u32,
    data: u32,
    alternate: u32,
    blend: f32,
    layout_info: vec4<u32>,
    indices: vec2<u32>,
    second: f32,
    coverage: f32,
};

fn probe_vec(index: u32) -> vec4<f32> {
    return bitcast<vec4<f32>>(irradiance_volume[index]);
}

// Sum of (size / 2^i + 2)^2 over all finer mips. Each mip has a mirrored
// one-texel gutter so ordinary bilinear taps cross all octahedron seams.
fn mip_offset(size: u32, side: u32, mip: u32) -> u32 {
    return 4u * (size * size - side * side) / 3u + 8u * (size - side) + 4u * mip;
}

public fn choose_reflections(start: u32, world: vec3<f32>, blend: f32) -> LocalReflections {
    var probes: LocalReflections;
    let length = arrayLength(&irradiance_volume);
    if (start == 0u || start >= length) {
        return probes;
    }
    let info = irradiance_volume[start];
    let count = info.x;
    let size = info.y;
    let stride = info.z;
    let last = info.w;
    if (count == 0u || count > 8u || last < 2u || last > 7u || size != (4u << last)) {
        return probes;
    }
    if (stride != (mip_offset(size, 4u, last) + 36u) / 2u
        || (length - start - 1u) / count < stride + 3u) {
        return probes;
    }
    probes.descriptors = start + 1u;
    probes.data = probes.descriptors + 3u * count;
    // FLXRFL02 shares box metadata between the two complete GGX atlases.
    // At blend=1 switch the base address, so no extra texels are read.
    let state_stride = count * stride;
    if (blend > 0.0 && length - probes.data == 2u * state_stride) {
        if (blend >= 1.0) {
            probes.data += state_stride;
        } else {
            probes.alternate = state_stride;
            probes.blend = blend;
        }
    }
    probes.layout_info = info;
    var weights = vec2<f32>(0.0);
    var fades = vec2<f32>(0.0);
    var influence = vec2<f32>(0.0);
    // Limit specular reads to the two strongest influences, even in densely
    // authored scenes. Normalize only after fading the union to the sky.
    for (var i = 0u; i < count; i += 1u) {
        let base = probes.descriptors + i * 3u;
        let lo = probe_vec(base + 1u);
        let hi = probe_vec(base + 2u);
        let edge = min(world - lo.xyz, hi.xyz - world);
        if (any(edge <= vec3<f32>(0.0)) || hi.w <= 0.0) {
            continue;
        }
        let delta = world - probe_vec(base).xyz;
        // A product of smooth ramps also has continuous derivatives along
        // the diagonal where two walls, or a wall and the floor, meet.
        let axis = smoothstep(vec3<f32>(0.0), vec3<f32>(max(lo.w, 1e-5)), edge);
        let fade = axis.x * axis.y * axis.z;
        let amount = min(hi.w, 1.0);
        let score = fade * hi.w / (0.36 + dot(delta, delta));
        if (score > weights.x) {
            probes.indices = vec2<u32>(i, probes.indices.x);
            weights = vec2<f32>(score, weights.x);
            fades = vec2<f32>(fade, fades.x);
            influence = vec2<f32>(amount, influence.x);
        } else if (score > weights.y) {
            probes.indices.y = i;
            weights.y = score;
            fades.y = fade;
            influence.y = amount;
        }
    }
    probes.second = weights.y / max(weights.x + weights.y, 1e-20);
    // Normalize the authored local/sky mix as well as the radiance. Two
    // overlapping 50% captures must retain 50% of the global environment.
    let coverage = fades.x + fades.y * (1.0 - fades.x);
    probes.coverage = coverage * mix(influence.x, influence.y, probes.second);
    return probes;
}

fn local_texel(pixel: u32) -> vec3<f32> {
    let pair = irradiance_volume[pixel >> 1u];
    let rgb = select(pair.xy, pair.zw, (pixel & 1u) != 0u);
    // The portable shader profile excludes unpack2x16float. The cooker
    // guarantees positive, finite halves, so rebias their exponents directly.
    let h = vec3<u32>(rgb.x & 65535u, rgb.x >> 16u, rgb.y & 65535u);
    let normal = bitcast<vec3<f32>>((h << vec3<u32>(13u)) + vec3<u32>(0x38000000u));
    return select(normal, vec3<f32>(h) * (1.0 / 16777216.0), h < vec3<u32>(1024u));
}

fn local_mip(base: u32, size: u32, mip: u32, uv: vec2<f32>) -> vec3<f32> {
    let side = size >> mip;
    let position = uv * f32(side) + 0.5;
    let t = fract(position);
    let xy = vec2<u32>(position);
    let pitch = side + 2u;
    let top = 2u * base + mip_offset(size, side, mip) + xy.y * pitch + xy.x;
    let bottom = top + pitch;
    return mix(
        mix(local_texel(top), local_texel(top + 1u), t.x),
        mix(local_texel(bottom), local_texel(bottom + 1u), t.x),
        t.y,
    );
}

fn filtered_map(base: u32, info: vec4<u32>, uv: vec2<f32>, lod: f32) -> vec3<f32> {
    let mip = u32(lod);
    var rgb = local_mip(base, info.y, mip, uv);
    if (fract(lod) > 0.0001 && mip < info.w) {
        rgb = mix(rgb, local_mip(base, info.y, mip + 1u, uv), fract(lod));
    }
    return rgb;
}

fn local_map(probes: LocalReflections, index: u32, world: vec3<f32>, ray: vec3<f32>, lod: f32) -> vec3<f32> {
    let desc = probes.descriptors + index * 3u;
    let center = probe_vec(desc);
    let lo = probe_vec(desc + 1u).xyz;
    let hi = probe_vec(desc + 2u).xyz;
    // Only strictly interior points reach this function. Parallel components
    // have infinite exit distance and must never win the minimum.
    let wall = select(lo, hi, ray >= vec3<f32>(0.0));
    let speed = abs(ray);
    let exit = select(vec3<f32>(1e30), abs(wall - world) / max(speed, vec3<f32>(1e-7)), speed > vec3<f32>(1e-7));
    let projected = (world - center.xyz) + ray * min(exit.x, min(exit.y, exit.z));
    var oct = projected.xy / max(dot(abs(projected), vec3<f32>(1.0)), 1e-10);
    if (projected.z < 0.0) {
        oct = (1.0 - abs(oct.yx)) * select(vec2<f32>(-1.0), vec2<f32>(1.0), oct >= vec2<f32>(0.0));
    }
    let uv = clamp(0.5 * oct + 0.5, vec2<f32>(0.0), vec2<f32>(1.0));
    let base = probes.data + index * probes.layout_info.z;
    var rgb = filtered_map(base, probes.layout_info, uv, lod);
    if (probes.alternate != 0u) {
        let other = filtered_map(base + probes.alternate, probes.layout_info, uv, lod);
        rgb = mix(rgb, other, probes.blend);
    }
    return rgb * center.w;
}

public fn local_radiance(probes: LocalReflections, world: vec3<f32>, ray: vec3<f32>,
                         roughness: f32, fallback: vec3<f32>) -> vec3<f32> {
    if (probes.coverage <= 0.0) {
        return fallback;
    }
    let lod = clamp(roughness, 0.0, 1.0) * f32(probes.layout_info.w);
    var rgb = local_map(probes, probes.indices.x, world, ray, lod);
    if (probes.second > 0.0) {
        rgb = mix(rgb, local_map(probes, probes.indices.y, world, ray, lod), probes.second);
    }
    return mix(fallback, rgb, probes.coverage);
}
