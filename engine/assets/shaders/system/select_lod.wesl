@shader(domain(compute), hidden)

@group(0) @binding(0) var<storage,read> payloads: array<vec4<u32>>;
@group(0) @binding(1) var<storage,read> history: array<u32>;
@group(0) @binding(2) var<storage,read_write> actual: array<u32>;

const missing = 0xffffffffu;

@pass(role(select_lod))
@compute @workgroup_size(64)
fn select_main(@builtin(global_invocation_id) id:vec3<u32>) {
    if id.x >= payloads[0].x { return; }
    let base = 1u + id.x * 4u;
    let center = bitcast<vec4<f32>>(payloads[base]);
    let eye = bitcast<vec4<f32>>(payloads[base+1u]);
    let spec = payloads[base+2u];
    let seed = payloads[base+3u];
    let delta = eye.xyz - center.xyz;
    let dist = dot(delta,delta) / eye.w;
    actual[id.x] = missing;
    if dist > bitcast<f32>(spec.w) { return; }
    let d = dist / center.w;
    var old = seed.y;
    if seed.x != missing { old = history[seed.x]; }
    var chosen = missing;
    var nearest_ready = missing;
    var last_ready = missing;
    var old_ready = false;
    var retain_old = false;
    var entry_ready = false;
    var chosen_ready = false;
    var ready_count = 0u;
    for(var i = 0u; i < spec.y; i++) {
        let tier = payloads[spec.x+i];
        let ready = tier.y != 0u;
        if chosen == missing && (d <= bitcast<f32>(tier.z) || i+1u == spec.y) {
            chosen = tier.x;
            chosen_ready = ready;
        }
        if !ready { continue; }
        ready_count++;
        last_ready = tier.x;
        if nearest_ready == missing && d <= bitcast<f32>(tier.z) { nearest_ready = tier.x; }
        if tier.x == old {
            old_ready = true;
            retain_old = d <= bitcast<f32>(tier.w);
        }
        if tier.x == spec.z { entry_ready = true; }
    }
    if ready_count <= 1u { actual[id.x] = last_ready; return; }
    if retain_old && old < chosen { actual[id.x] = old; return; }
    if chosen_ready { actual[id.x] = chosen; return; }
    if old_ready { actual[id.x] = old; return; }
    if entry_ready { actual[id.x] = spec.z; return; }
    actual[id.x] = select(nearest_ready,last_ready,nearest_ready == missing);
}
