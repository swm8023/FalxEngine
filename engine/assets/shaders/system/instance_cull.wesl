@shader(domain(compute), hidden)

// 6 world-space frustum planes followed by [center, extent, object/material/batch/base, selection].
@group(0) @binding(0) var<storage,read> candidates: array<vec4<u32>>;
@group(0) @binding(1) var<storage,read_write> visible: array<vec2<u32>>;
@group(0) @binding(2) var<storage,read_write> commands: array<atomic<u32>>;

@group(0) @binding(3) var<storage,read> selected: array<u32>;

@pass(role(instance_cull))
@compute @workgroup_size(64)
fn cull(@builtin(global_invocation_id) id:vec3<u32>) {
    let base = 6u + id.x * 4u;
    if base + 3u >= arrayLength(&candidates) { return; }
    if candidates[base+1u].w!=0u{return;}
    let selection = candidates[base+3u];
    if selection.x != 0xffffffffu && selected[selection.x] != selection.y { return; }
    let c = bitcast<vec4<f32>>(candidates[base]);
    let e = bitcast<vec4<f32>>(candidates[base+1u]);
    for (var i=0u; i<6u; i++) {
        let plane = bitcast<vec4<f32>>(candidates[i]);
        if dot(plane,c) + dot(abs(plane.xyz),e.xyz) < -0.0001 { return; }
    }
    let record = candidates[base+2u];
    // One invocation per candidate. The CPU reserved disjoint worst-case spans.
    let slot = atomicAdd(&commands[record.z*5u+1u],1u);
    visible[record.w+slot] = record.xy;
}
