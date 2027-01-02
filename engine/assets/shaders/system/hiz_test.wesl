@shader(domain(compute), hidden)

struct Query { old_vp: mat4x4<f32>, vp: mat4x4<f32>, config: vec4<u32>, }
@group(0) @binding(0) var<storage,read> old_depth: array<f32>;
@group(0) @binding(1) var<storage,read> cur_depth: array<f32>;
@group(0) @binding(2) var<storage,read_write> records:array<vec4<u32>>;
@group(0) @binding(3) var<uniform> query:Query;
@group(0) @binding(4) var<storage,read> geometry:array<u32>;

fn occluded(c:vec3<f32>,e:vec3<f32>,past:bool)->bool{
    var size=query.config.xy;
    var lo=vec2<f32>(1.0);
    var hi=vec2<f32>(0.0);
    var nearest=1.0;
    for(var corner=0u;corner<8u;corner++){
        let p=c+e*select(vec3<f32>(-1.0),vec3<f32>(1.0),(vec3<u32>(corner)&vec3<u32>(1u,2u,4u))!=vec3<u32>(0u));
        var clip=query.vp*vec4<f32>(p,1.0);
        if past{clip=query.old_vp*vec4<f32>(p,1.0);}
        // NaNs, the near plane, and unreliable perspective divides pass.
        if !(clip.w>0.0001 && clip.z>0.0001 && clip.z<=clip.w){return false;}
        let ndc=clip.xyz/clip.w;
        let uv=ndc.xy*vec2<f32>(0.5,-0.5)+0.5;
        if !all(uv>=vec2<f32>(0.0))||!all(uv<=vec2<f32>(1.0)){return false;}
        lo=min(lo,uv);
        hi=max(hi,uv);
        nearest=min(nearest,ndc.z);
    }
    let dims=vec2<f32>(size);
    var first=vec2<u32>(max(floor(lo*dims)-1.0,vec2<f32>(0.0)));
    var last=min(vec2<u32>(ceil(hi*dims)+1.0),size-1u);
    var offset=0u;
    // Select a level with at most four texels per axis. Read the entire
    // expanded rectangle, never just the corners.
    while any(last-first>vec2<u32>(3u)){
        offset+=size.x*size.y;
        size=(size+1u)/2u;
        first/=2u;
        last/=2u;
    }
    for(var y=first.y;y<=last.y;y++){
        for(var x=first.x;x<=last.x;x++){
            let k=offset+y*size.x+x;
            var far=1.0;
            if past{far=old_depth[k];}else{far=cur_depth[k];}
            if !(nearest>far+0.0001){return false;}
        }
    }
    return true;
}


// Delayed parent coverage remains in the immutable candidate rows. If the
// current depth cannot confirm it, refine each child against current depth.
// Four uvec4s cover at most 512 nodes. Oversized trees take the instance path.
fn position(k:u32)->vec3<f32>{
    return bitcast<vec3<f32>>(vec3<u32>(geometry[k],geometry[k+1u],geometry[k+2u]));
}
fn refine(base:u32) {
    let data=records[base+3u];
    let section=records[base+4u];
    let x=bitcast<vec4<f32>>(records[base+5u]).xyz;
    let y=bitcast<vec4<f32>>(records[base+6u]).xyz;
    let z=bitcast<vec4<f32>>(records[base+7u]).xyz;
    let t=bitcast<vec4<f32>>(records[base+8u]).xyz;
    var node=section.x;
    while node<section.y{
        let k=data.z+10u*node;
        let lo=position(k);
        let hi=position(k+3u);
        let c=(lo+hi)*0.5;
        let e=(hi-lo)*0.5;
        let world=x*c.x+y*c.y+z*c.z+t;
        let extent=abs(x)*e.x+abs(y)*e.y+abs(z)*e.z;
        if occluded(world,extent,false) {
            let j=node-section.x;
            let address=base+9u+j/128u;
            let lane=(j/32u)%4u;
            records[address][lane]=records[address][lane] | (1u<<(j%32u));
            node=geometry[k+8u];
        }else{node++;}
    }
}

@pass(role(hiz_test))
@compute @workgroup_size(64)
fn test_bounds(@builtin(global_invocation_id) id:vec3<u32>){
    let base=6u+id.x*query.config.z;
    if base+1u>=arrayLength(&records){return;}
    let center=bitcast<vec4<f32>>(records[base]).xyz;
    let extent=bitcast<vec4<f32>>(records[base+1u]).xyz;
    let predicted=occluded(center,extent,true);
    let stage=query.config.w;
    var skip=predicted;
    if stage!=0u{
        let confirmed=predicted && occluded(center,extent,false);
        skip=confirmed || (stage==1u && !predicted);
    }
    records[base+1u].w=select(0u,1u,skip);
    if query.config.z==13u{
        // Clear even on unmodified resident pages. This storage is reused.
        for(var j=0u;j<4u;j++){records[base+9u+j]=vec4<u32>(0u);}
        // Partition once at the root so an overflow can always use a full
        // instance. Later passes may independently refine the same subtree.
        if !skip && stage!=0u && predicted {refine(base);}
    }
}
