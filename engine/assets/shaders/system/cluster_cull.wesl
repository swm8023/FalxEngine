@shader(domain(compute), hidden)

// The same kernel runs in separate passes. Each pass ends before the next
// starts. No invocation waits for another workgroup in the same dispatch.
@group(0) @binding(0) var<storage,read> geometry: array<u32>;
@group(0) @binding(1) var<storage,read> records: array<vec4<u32>>;
@group(0) @binding(2) var<storage,read> actual: array<u32>;
@group(0) @binding(3) var<storage,read_write> scratch: array<vec4<u32>>;
@group(0) @binding(4) var<storage,read_write> indices: array<u32>;
@group(0) @binding(5) var<storage,read_write> refs: array<vec4<u32>>;
@group(0) @binding(6) var<storage,read_write> commands: array<u32>;
@group(0) @binding(7) var<storage,read_write> visible: array<vec2<u32>>;
struct ClusterPhase { config: vec4<u32>, }
@group(0) @binding(8) var<uniform> phase: ClusterPhase;

const missing = 0xffffffffu;
fn inside(c:vec3<f32>,e:vec3<f32>)->bool{
    for(var i=0u;i<6u;i++){
        let plane=bitcast<vec4<f32>>(records[i]);
        if dot(plane,vec4<f32>(c,1.0))+dot(abs(plane.xyz),e)< -0.0001{return false;}
    }
    return true;
}
fn vector(k:u32)->vec3<f32>{
    return bitcast<vec3<f32>>(vec3<u32>(geometry[k],geometry[k+1u],geometry[k+2u]));
}
fn traverse(item:u32,emit:bool,lane:u32){
    let base=6u+9u*item;
    let ids=records[base+2u];
    let data=records[base+3u];
    let section=records[base+4u];
    let x=bitcast<vec4<f32>>(records[base+5u]).xyz;
    let y=bitcast<vec4<f32>>(records[base+6u]).xyz;
    let z=bitcast<vec4<f32>>(records[base+7u]).xyz;
    let t=bitcast<vec4<f32>>(records[base+8u]).xyz;
    var visited=0u;
    var rejected=0u;
    var skipped=0u;
    var leaves=0u;
    var cursor=0u;
    if emit{cursor=scratch[item*2u].y;}
    var node=section.x;
    while node<section.y{
        let k=data.z+10u*node;
        let length_i=geometry[k+7u];
        let escape=geometry[k+8u];
        visited++;
        if length_i==0u && phase.config.w==0u {node++; continue;}
        let lo=vector(k);
        let hi=vector(k+3u);
        let center=(hi+lo)*0.5;
        let extent=(hi-lo)*0.5;
        if length_i!=0u{leaves++;}
        if !inside(x*center.x+y*center.y+z*center.z+t,
                    abs(x)*extent.x+abs(y)*extent.y+abs(z)*extent.z){
            if length_i==0u{rejected++;skipped+=escape-node-1u;}
            node=escape;
            continue;
        }
        if emit{
            let first=geometry[k+6u];
            for(var j=lane;j<length_i;j+=64u){
                let dst=cursor+j;
                var src=first+j;
                if data.w!=missing {src=geometry[data.w+src/3u]*3u+src%3u;}
                let vertex=data.x+geometry[data.y+src]*22u;
                refs[dst]=vec4<u32>(vertex,ids.x,ids.y,item);
                indices[dst]=dst;
            }
        }
        cursor+=length_i;
        node++;
    }
    if !emit{
        scratch[item*2u]=vec4<u32>(cursor,missing,visited,rejected);
        scratch[item*2u+1u]=vec4<u32>(skipped,leaves,0u,0u);
    }
}

@pass(role(cluster_cull))
@compute @workgroup_size(64)
fn cluster_main(@builtin(global_invocation_id) gid:vec3<u32>,@builtin(workgroup_id) group:vec3<u32>,@builtin(local_invocation_index) lane:u32){
    let n=phase.config.y;
    if phase.config.x==0u {
        if gid.x>=n{return;}
        let base=6u+gid.x*9u;
        let ids=records[base+2u];
        scratch[gid.x*2u]=vec4<u32>(0u,missing,0u,0u);
        scratch[gid.x*2u+1u]=vec4<u32>(0u);
        if records[base+1u].w!=0u{return;}
        if ids.z!=missing && actual[ids.z]!=ids.w{return;}
        if !inside(bitcast<vec4<f32>>(records[base]).xyz,bitcast<vec4<f32>>(records[base+1u]).xyz){return;}
        traverse(gid.x,false,0u);
    } else if phase.config.x==1u {
        if gid.x!=0u{return;}
        // An entire source instance-section either owns an exclusive output
        // interval or a slot in its original full-section draw. No partial writes.
        var cursor=0u;
        for(var i=0u;i<n;i++){
            let count=scratch[i*2u].x;
            if count==0u{continue;}
            if count<=phase.config.z-cursor{
                scratch[i*2u].y=cursor;
                cursor+=count;
            }else{
                let base=6u+9u*i;
                let fallback=records[base+4u].zw;
                let command=(fallback.x+1u)*5u+1u;
                let slot=commands[command];
                visible[fallback.y+slot]=records[base+2u].xy;
                commands[command]=slot+1u;
                scratch[i*2u+1u].z=1u;
            }
        }
        commands[0]=cursor;
        commands[1]=select(0u,1u,cursor>0u);
    }else if group.x<n && scratch[group.x*2u].y!=missing{
        traverse(group.x,true,lane);
    }
}
