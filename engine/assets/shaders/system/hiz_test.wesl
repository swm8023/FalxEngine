@shader(domain(compute), hidden)

struct Query { old_vp: mat4x4<f32>, vp: mat4x4<f32>, config: vec4<u32>, }
@group(0) @binding(0) var<storage,read> old_depth: array<f32>;
@group(0) @binding(1) var<storage,read> cur_depth: array<f32>;
@group(0) @binding(2) var<storage,read_write> records:array<vec4<u32>>;
@group(0) @binding(3) var<uniform> query:Query;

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
}
