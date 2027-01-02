@shader(domain(compute), hidden)

// Six frustum planes and four vec4 per candidate. The unused zw of
// the first B object/material pairs hold B disjoint (start, count) spans.
@group(0) @binding(0) var<storage,read> candidates_v2: array<vec4<u32>>;
@group(0) @binding(1) var<storage,read_write> visible: array<vec2<u32>>;
@group(0) @binding(2) var<storage,read_write> commands: array<u32>;
@group(0) @binding(3) var<storage,read> selected: array<u32>;

const missing=0xffffffffu;
fn ids(i:u32)->vec2<u32>{
    let base=6u+i*4u;
    if candidates_v2[base+1u].w!=0u{return vec2<u32>(missing);}
    let selection=candidates_v2[base+3u];
    var reset=0u;
    if selection.x!=missing {
        let value=selected[selection.x];
        if (value&~256u)!=selection.y{return vec2<u32>(missing);}
        if (value&256u)!=0u{reset=selection.z;}
    }
    let c=bitcast<vec4<f32>>(candidates_v2[base]);
    let e=bitcast<vec4<f32>>(candidates_v2[base+1u]);
    for(var j=0u;j<6u;j++){
        let p=bitcast<vec4<f32>>(candidates_v2[j]);
        if dot(p,c)+dot(abs(p.xyz),e.xyz)< -0.0001{return vec2<u32>(missing);}
    }
    let record=candidates_v2[base+2u];
    return vec2<u32>(record.x|reset,record.y);
}

// Atomic completion order is not a legal primitive order at depth ties.
// Each lane owns a contiguous range. Compact to the prefix of that range.
var<workgroup> prefix:array<u32,64>;
@pass(role(instance_cull))
@compute @workgroup_size(64)
fn cull(@builtin(workgroup_id) group:vec3<u32>, @builtin(local_invocation_index) lane:u32) {
    let span=candidates_v2[8u+group.x*4u].zw;
    let width=(span.y+63u)/64u;
    let start=span.x+lane*width;
    let end=min(start+width,span.x+span.y);
    var count=0u;
    var first=vec2<u32>(missing);
    for(var i=start;i<end;i++){
        let pair=ids(i);
        if i==start {first=pair;}
        count+=select(0u,1u,pair.x!=missing);
    }
    prefix[lane]=count;
    workgroupBarrier();
    for(var offset=1u;offset<64u;offset*=2u){
        var left=0u;
        if lane>=offset{left=prefix[lane-offset];}
        workgroupBarrier();
        prefix[lane]+=left;
        workgroupBarrier();
    }
    if lane==0u {commands[group.x*5u+1u]=prefix[63u];}
    var pos=span.x+prefix[lane]-count;
    for(var i=start;i<end;i++){
        var pair=first;
        if i!=start{pair=ids(i);}
        if pair.x!=missing {visible[pos]=pair;pos++;}
    }
}
