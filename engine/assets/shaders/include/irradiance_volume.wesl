import super::scene_common::baked_visibility;

// FLXIRR01/02 baked diffuse lighting. Slot 22 is shared by the Forward geometry
// pass and Deferred lighting (0..21 are occupied there). No additional texture.
// Keep integer access to the shared storage. The reflection tail contains raw
// half pairs that must not be canonicalized as floating point NaNs.
@group(0) @binding(22) public var<storage, read> irradiance_volume: array<vec4<u32>>;

fn grid_value(index: u32) -> vec4<f32> {
    return bitcast<vec4<f32>>(irradiance_volume[index]);
}

public struct VolumeLighting {
    front: vec3<f32>,
    back: vec3<f32>,
    confidence: f32,
};

public fn sample_irradiance_volume(world: vec3<f32>, geom_n: vec3<f32>, n: vec3<f32>,
                                   atlas_offset: u32, blend: f32) -> VolumeLighting {
    let empty = VolumeLighting(vec3<f32>(0.0), vec3<f32>(0.0), 0.0);
    let origin_gain = grid_value(0u);
    // Old environments bind a single zero vec4. Do not access the grid.
    if (origin_gain.w <= 0.0) {
        return empty;
    }
    let step_fade = grid_value(1u);
    let dims_bias = grid_value(2u);
    let dims = vec3<u32>(dims_bias.xyz);
    let point = (world - origin_gain.xyz) / step_fade.xyz;
    let edge = min(point, dims_bias.xyz - 1.0 - point);
    let margin = min(edge.x, min(edge.y, edge.z));
    if (margin < 0.0) {
        return empty;
    }
    let fade = select(1.0, smoothstep(0.0, max(step_fade.w, 1e-5), margin), step_fade.w > 0.0);
    let bias = dims_bias.w * min(step_fade.x, min(step_fade.y, step_fade.z));
    let p = clamp(point + geom_n * bias / step_fade.xyz, vec3<f32>(0.0), dims_bias.xyz - 1.0);
    let cell = min(vec3<u32>(p), dims - vec3<u32>(2u));
    let t = p - vec3<f32>(cell);
    // FLXIRR02 stores a second lattice with identical visibility. Derive its
    // extent from the validated binding and the optional reflection boundary.
    // Both endpoints read only one state. Legacy grids always use state A.
    var first = 3u;
    var alternate = 0u;
    if (blend > 0.0) {
        let length = arrayLength(&irradiance_volume);
        let end = select(length, min(length, atlas_offset), atlas_offset != 0u);
        let stride = 6u * dims.x * dims.y * dims.z;
        if (end == first + 2u * stride) {
            if (blend >= 1.0) {
                first += stride;
            } else {
                alternate = stride;
            }
        }
    }
    var even = vec3<f32>(0.0);
    var odd = vec3<f32>(0.0);
    var weights = 0.0;
    for (var i = 0u; i < 8u; i += 1u) {
        let corner = vec3<u32>(i & 1u, (i >> 1u) & 1u, i >> 2u);
        let coord = cell + corner;
        let start = first + 6u * (coord.x + dims.x * (coord.y + dims.y * coord.z));
        var px = grid_value(start);
        var nx = grid_value(start + 1u);
        var py = grid_value(start + 2u);
        var ny = grid_value(start + 3u);
        var pz = grid_value(start + 4u);
        var nz = grid_value(start + 5u);
        if (alternate != 0u) {
            let b = start + alternate;
            px = mix(px, grid_value(b), blend);
            nx = mix(nx, grid_value(b + 1u), blend);
            py = mix(py, grid_value(b + 2u), blend);
            ny = mix(ny, grid_value(b + 3u), blend);
            pz = mix(pz, grid_value(b + 4u), blend);
            nz = mix(nz, grid_value(b + 5u), blend);
        }
        // Rays store the distance to the first blocker in units of grid
        // spacing. Reject samples behind walls before normalizing weights.
        let delta = p - vec3<f32>(coord);
        let limit = select(vec3<f32>(nx.w, ny.w, nz.w), vec3<f32>(px.w, py.w, pz.w), delta >= vec3<f32>(0.0));
        let free = limit - abs(delta);
        let visibility = smoothstep(-0.04, 0.02, min(free.x, min(free.y, free.z)));
        let tri = select(1.0 - t, t, corner != vec3<u32>(0u));
        let w = select(0.0, tri.x * tri.y * tri.z * visibility, any(limit > vec3<f32>(0.0)));
        // Even and odd parts of a quadratic fit through the six axial
        // E/pi samples. This reproduces constant and first-order light
        // exactly and also provides the back lobe without further reads.
        even += ((px.rgb + nx.rgb) * (n.x * n.x)
              +  (py.rgb + ny.rgb) * (n.y * n.y)
              +  (pz.rgb + nz.rgb) * (n.z * n.z)) * w;
        odd += ((px.rgb - nx.rgb) * n.x
             +  (py.rgb - ny.rgb) * n.y
             +  (pz.rgb - nz.rgb) * n.z) * w;
        weights += w;
    }
    // Reduce both lobes of the baked field without raising fallback sky light.
    let scale = 0.5 * origin_gain.w / max(weights, 1e-5) * baked_visibility(world, 2u);
    return VolumeLighting(
        max(vec3<f32>(0.0), (even + odd) * scale),
        max(vec3<f32>(0.0), (even - odd) * scale),
        fade * smoothstep(0.0, 0.05, weights),
    );
}
