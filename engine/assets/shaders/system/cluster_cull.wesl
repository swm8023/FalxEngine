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
@group(0) @binding(8) var<uniform> cluster_phase_v3: ClusterPhase;

const missing = 0xffffffffu;
fn stride()->u32{return (cluster_phase_v3.config.w>>1u)&127u;}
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
fn contained(c:vec3<f32>,e:vec3<f32>)->bool{
    for(var i=0u;i<6u;i++){
        let plane=bitcast<vec4<f32>>(records[i]);
        if dot(plane,vec4<f32>(c,1.0))-dot(abs(plane.xyz),e)<0.0001{return false;}
    }
    return true;
}
fn traverse(item:u32){
    let base=6u+stride()*item;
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
    var accepted=0u;
    let spans=(cluster_phase_v3.config.y&65535u)*2u+records[base+5u].w;
    // A fully inside instance with no occlusion mask can use the exact
    // original section. All descendants have the same frustum result.
    if section.y-section.x>8u && stride()==9u && (cluster_phase_v3.config.w&1u)!=0u
       && contained(bitcast<vec4<f32>>(records[base]).xyz,bitcast<vec4<f32>>(records[base+1u]).xyz){
        scratch[item*2u]=vec4<u32>(records[base+6u].w,missing,0u,0u);
        scratch[item*2u+1u]=vec4<u32>(section.y-section.x,0u,0u,0u);
        return;
    }
    if data.w!=missing {
        for(var k=0u;k<(section.y-section.x+127u)/128u;k++){scratch[spans+k]=vec4<u32>(0u);}
    }
    var node=section.x;
    while node<section.y{
        let k=data.z+10u*node;
        let length_i=geometry[k+7u];
        let escape=geometry[k+8u];
        visited++;
        if length_i==0u && (cluster_phase_v3.config.w&1u)==0u {node++; continue;}
        if stride()==13u{
            let j=node-section.x;
            let flags=records[base+9u+j/128u][(j/32u)%4u];
            if (flags&(1u<<(j%32u)))!=0u{
                rejected++;
                skipped+=escape-node-1u;
                node=escape;
                continue;
            }
        }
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
        if length_i!=0u{
            // Each accepted leaf owns one scratch slot, even on overflow.
            // Never touch another section's IB before the scan admits us.
            if data.w!=missing{
                let j=node-section.x;
                let slot=spans+j/128u;
                let word=(j/32u)%4u;
                scratch[slot][word]=scratch[slot][word]|(1u<<(j%32u));
            }else{
                scratch[spans+accepted]=vec4<u32>(geometry[k+6u],length_i,cursor,0u);
            }
            accepted++;
        }
        cursor+=length_i;
        node++;
    }
    scratch[item*2u]=vec4<u32>(cursor,missing,visited,rejected);
    scratch[item*2u+1u]=vec4<u32>(skipped,leaves,0u,accepted);
}

// In a spatially reordered section, a depth tie must still be won in
// source triangle order. The shared reverse table maps source triangle to
// node; each lane owns a contiguous interval in the original IB.
var<workgroup> prefix:array<u32,64>;
fn survives(table:u32,mask:u32,t:u32)->bool{
    let j=geometry[table+t];
    return (scratch[mask+j/128u][(j/32u)%4u]&(1u<<(j%32u)))!=0u;
}
fn ordered_scatter(item:u32,base:u32,lane:u32,identity:u32,output:u32,mask:u32){
    let data=records[base+3u];
    let first=records[base+7u].w/3u;
    let count=records[base+6u].w/3u;
    let width=(count+63u)/64u;
    let start=first+lane*width;
    let end=min(first+count,start+width);
    var total=0u;
    for(var t=start;t<end;t++){
        total+=select(0u,1u,survives(data.w,mask,t));
    }
    prefix[lane]=total;
    workgroupBarrier();
    for(var offset=1u;offset<64u;offset*=2u){
        var left=0u;
        if lane>=offset{left=prefix[lane-offset];}
        workgroupBarrier();
        prefix[lane]+=left;
        workgroupBarrier();
    }
    var out_i=output+3u*(prefix[lane]-total);
    for(var t=start;t<end;t++){
        if survives(data.w,mask,t){
            for(var i=0u;i<3u;i++){
                indices[out_i+i]=identity|(data.x+geometry[data.y+t*3u+i]);
            }
            out_i+=3u;
        }
    }
}

// Distribute admitted leaf spans across independent groups. The previous
// implementation walked the BVH again in every lane of one group per item.
fn scatter(item:u32,part:u32,lane:u32){
    let header=scratch[item*2u];
    if header.y==missing{return;}
    let base=6u+stride()*item;
    let data=records[base+3u];
    let groups=max(1u,cluster_phase_v3.config.w>>8u);
    let identity=item<<20u;
    if header.x==records[base+6u].w{
        let src=data.y+records[base+7u].w;
        for(var j=part*64u+lane;j<header.x;j+=64u*groups){
            indices[header.y+j]=identity|(data.x+geometry[src+j]);
        }
        return;
    }
    let spans=(cluster_phase_v3.config.y&65535u)*2u+records[base+5u].w;
    if data.w!=missing{
        if part==0u{ordered_scatter(item,base,lane,identity,header.y,spans);}
        return;
    }
    let accepted=scratch[item*2u+1u].w;
    for(var i=part;i<accepted;i+=groups){
        let span=scratch[spans+i];
        for(var j=lane;j<span.y;j+=64u){
            let src=span.x+j;
            indices[header.y+span.z+j]=identity|(data.x+geometry[data.y+src]);
        }
    }
}

// One scan group owns a page (<=4096 sections, <=256 leaves of 128
// triangles per section). Even the sum before admission fits in u32.
// Each lane owns a contiguous interval, so offsets retain section order.


// Velocity only. Reset history if the previous *actual* level differed.
fn object_ids(b:u32)->vec2<u32>{
    let ids = records[b+2u];
    if ids.z!=missing && (actual[ids.z]&256u)!=0u {
        return vec2<u32>(ids.x|(records[b+4u].z&0x80000000u),ids.y);
    }
    return ids.xy;
}
fn admit(i:u32,cursor:u32){
    scratch[i*2u].y=cursor;
    let b=6u+stride()*i;
    refs[i]=vec4<u32>(records[b].w,object_ids(b),i);
}

// One workgroup per graphics batch. Exclusive item ends live in the
// unused translation.w lanes at the front of the page. Index intervals
// start at immutable firstIndex, so adjacent batches cannot overlap.
fn end_item(batch:u32)->u32{return records[6u+stride()*batch+8u].w;}
fn scan_page(first:u32,n:u32,lane:u32,cmd:u32,offset_i:u32,limit:u32)->bool{
    let width=(n+63u)/64u;
    let start=first+width*lane;
    let end=min(first+n,start+width);
    var local_count=0u;
    for(var i=start;i<end;i++){local_count+=scratch[i*2u].x;}
    prefix[lane]=local_count;
    workgroupBarrier();
    for(var offset=1u;offset<64u;offset*=2u){
        var left=0u;
        if lane>=offset{left=prefix[lane-offset];}
        workgroupBarrier();
        prefix[lane]+=left;
        workgroupBarrier();
    }
    let total=prefix[63u];
    // No externally visible writes until the whole group agrees on capacity.
    if total>limit{return false;}
    var cursor=offset_i+(prefix[lane]-local_count);
    for(var i=start;i<end;i++){
        let count=scratch[i*2u].x;
        if count!=0u{admit(i,cursor);}
        cursor+=count;
    }
    if lane==0u{
        commands[cmd]=total;
        commands[cmd+1u]=select(0u,1u,total>0u);
    }
    return true;
}

@pass(role(cluster_cull))
@compute @workgroup_size(64)
fn cluster_main(@builtin(global_invocation_id) gid:vec3<u32>,@builtin(workgroup_id) group:vec3<u32>,@builtin(local_invocation_index) lane:u32){
    let n=cluster_phase_v3.config.y&65535u;
    let ref_count=cluster_phase_v3.config.y>>16u;
    if cluster_phase_v3.config.x==0u {
        if gid.x>=n{return;}
        let base=6u+gid.x*stride();
        let ids=records[base+2u];
        scratch[gid.x*2u]=vec4<u32>(0u,missing,0u,0u);
        scratch[gid.x*2u+1u]=vec4<u32>(0u);
        if records[base+1u].w!=0u{return;}
        if ids.z!=missing && (actual[ids.z]&~256u)!=ids.w{return;}
        if !inside(bitcast<vec4<f32>>(records[base]).xyz,bitcast<vec4<f32>>(records[base+1u]).xyz){return;}
        traverse(gid.x);
    } else if cluster_phase_v3.config.x==1u {
        // Tiny batches avoid scan barriers. Overfull batches use the exact
        // first-fit walk, preserving earlier sections and filling later gaps.
        let batch=group.x;
        let cmd=batch*5u;
        let end=end_item(batch);
        var start=0u;
        if batch!=0u {start=end_item(batch-1u);}
        let offset_i=commands[cmd+2u];
        var upper=cluster_phase_v3.config.z;
        if end<n {upper=commands[cmd+7u];}
        let capacity=upper-offset_i;
        if n>64u && n==ref_count{
            if scan_page(start,end-start,lane,cmd,offset_i,capacity){return;}
        }
        if lane!=0u{return;}
        // An entire source instance-section either owns an exclusive output
        // interval or a slot in its original full-section draw. No partial writes.
        var cursor=0u;
        for(var i=start;i<end;i++){
            let count=scratch[i*2u].x;
            if count==0u{continue;}
            if i<ref_count && count<=capacity-cursor{
                admit(i,offset_i+cursor);
                cursor+=count;
            }else{
                let base=6u+stride()*i;
                let fallback=records[base+4u].zw;
                let command=(fallback.x&0x7fffffffu)*5u+1u;
                let slot=commands[command];
                visible[fallback.y+slot]=object_ids(base);
                commands[command]=slot+1u;
                scratch[i*2u+1u].z=1u;
            }
        }
        commands[cmd]=cursor;
        commands[cmd+1u]=select(0u,1u,cursor>0u);
    }else if group.x<n{
        scatter(group.x,group.y,lane);
    }
}
