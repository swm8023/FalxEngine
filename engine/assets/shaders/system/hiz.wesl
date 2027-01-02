@shader(domain(compute), hidden)

struct Reduction { src:vec4<u32>, dst:vec4<u32>, }
@group(0) @binding(0) var depth:texture_depth_2d;
@group(0) @binding(1) var<storage,read_write> pyramid:array<f32>;
@group(0) @binding(2) var<uniform> reduction:Reduction;

// Level zero uses the depth attachment's exact sample grid. A ceiling
// division at each step preserves the last row and column of odd images.
@pass(role(hiz))
@compute @workgroup_size(8,8)
fn build(@builtin(global_invocation_id) gid:vec3<u32>){
    let input_size=reduction.src.xy;
    let out_size=reduction.dst.xy;
    if any(gid.xy>=out_size){return;}
    let i=reduction.dst.z+gid.y*out_size.x+gid.x;
    if reduction.dst.w==0u{
        pyramid[i]=textureLoad(depth,vec2<i32>(gid.xy),0);
        return;
    }
    var far=0.0;
    for(var k=0u;k<4u;k++){
        let p=gid.xy*2u+vec2<u32>(k%2u,k/2u);
        if all(p<input_size){
            far=max(far,pyramid[reduction.src.z+p.y*input_size.x+p.x]);
        }
    }
    pyramid[i]=far;
}
