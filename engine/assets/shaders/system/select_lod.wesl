@shader(domain(compute), hidden)

@group(0) @binding(0) var<storage,read> payloads: array<vec4<u32>>;
@group(0) @binding(1) var<storage,read> history: array<u32>;
@group(0) @binding(2) var<storage,read_write> actual: array<u32>;
@group(0) @binding(3) var<storage,read> direct_centers: array<vec4<f32>>;

const missing = 0xffffffffu;

@pass(role(select_lod))
@compute @workgroup_size(64)
fn select_main(@builtin(global_invocation_id) id:vec3<u32>) {
    if id.x >= payloads[0].x { return; }
    let slot = payloads[0].y + id.x;
    let base = 2u + id.x * 3u;
    let center = bitcast<vec4<f32>>(payloads[base]);
    let eye = bitcast<vec4<f32>>(payloads[1]);
    let spec = payloads[base+1u];
    let seed = payloads[base+2u];
    var position = center.xyz;
    if seed.z != 0u { position = direct_centers[seed.z - 1u].xyz; }
    let delta = eye.xyz - position;
    let dist = dot(delta,delta) / eye.w;
    actual[slot] = missing;
    if dist > bitcast<f32>(spec.w) { return; }
    let d = dist / center.w;
    var old = seed.y;
    if payloads[0].z != 0u { old = history[slot]; }
    else if seed.x != missing { old = history[seed.x]; }
    // Bits 0..7 carry the level. Bit 8 invalidates velocity on a
    // discontinuity; never use a candidate's mere presence as history.
    old &= ~256u;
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
    var level = select(nearest_ready,last_ready,nearest_ready == missing);
    if ready_count <= 1u { level = last_ready; }
    else if retain_old && old < chosen { level = old; }
    else if chosen_ready { level = chosen; }
    else if old_ready { level = old; }
    else if entry_ready { level = spec.z; }
    actual[slot] = level | select(0u,256u,level!=old);
}
