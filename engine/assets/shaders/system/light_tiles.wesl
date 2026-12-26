import falx::scene_common::View;

@shader(domain(compute), hidden)
@group(0) @binding(0) var<uniform> view: View;
@group(0) @binding(1) var<uniform> inverse_vp: mat4x4<f32>;
@group(0) @binding(2) var depth: texture_depth_2d;
@group(0) @binding(3) var<storage, read_write> tiles: array<vec2<u32>>;

// One mask per tile for the prepass surfaces, another for the whole frustum.
// A transparent surface may be much nearer than any opaque depth in this tile.
var<workgroup> low: array<vec3<f32>, 256>;
var<workgroup> high: array<vec3<f32>, 256>;
var<workgroup> opaque_mask: atomic<u32>;
var<workgroup> glass_mask: atomic<u32>;

fn overlaps(plane: vec4<f32>, p: vec3<f32>, r: f32) -> bool {
    return dot(plane, vec4<f32>(p,1.)) >= -r*length(plane.xyz) - 1.e-5;
}

@pass(role(build_light_tiles))
@compute @workgroup_size(16,16,1)
fn tile_main(@builtin(global_invocation_id) pixel: vec3<u32>,
             @builtin(local_invocation_index) lane: u32,
             @builtin(workgroup_id) tile: vec3<u32>) {
    let size = textureDimensions(depth);
    let grid = (size + 15u) / 16u;
    var a = vec3<f32>(1.e20);
    var b = -a;
    if (all(pixel.xy < size)) {
        let z = textureLoad(depth, vec2<i32>(pixel.xy), 0);
        if (z < 1.) {
            let ndc = (vec2<f32>(pixel.xy)+0.5)/vec2<f32>(size)*vec2<f32>(2.,-2.)+vec2<f32>(-1.,1.);
            let p = inverse_vp*vec4<f32>(ndc,z,1.);
            a = p.xyz/p.w;
            b = a;
        }
    }
    low[lane] = a;
    high[lane] = b;
    if (lane == 0u) {
        atomicStore(&opaque_mask,0u);
        atomicStore(&glass_mask,0u);
    }
    workgroupBarrier();
    for (var s = 128u; s > 0u; s >>= 1u) {
        if (lane < s) {
            low[lane] = min(low[lane],low[lane+s]);
            high[lane] = max(high[lane],high[lane+s]);
        }
        workgroupBarrier();
    }
    if (lane < min(32u,u32(view.shadow_params.x+0.5))) {
        let light = view.lights[lane];
        let p = light.pos_kind.xyz;
        let r = max(0.001,light.dir_range.w) + 0.002;
        let m = transpose(view.view_projection);
        let uv = vec2<f32>(tile.xy * 16u)/vec2<f32>(size);
        let q = uv*2.-1.;
        let t = q + 32./vec2<f32>(size);
        if (overlaps(m[0]-q.x*m[3],p,r) && overlaps(t.x*m[3]-m[0],p,r)
            && overlaps(-m[1]-q.y*m[3],p,r) && overlaps(t.y*m[3]+m[1],p,r)) {
            atomicOr(&glass_mask, 1u << lane);
            let delta = max(max(low[0]-p,p-high[0]),vec3<f32>(0.));
            let dir = light.dir_range.xyz;
            let faces = light.pos_kind.w < 2.5 || dot(max(dir*low[0],dir*high[0])-dir*p,vec3<f32>(1.)) >= -0.002;
            if (dot(delta,delta) <= r*r && faces) {
                atomicOr(&opaque_mask, 1u << lane);
            }
        }
    }
    workgroupBarrier();
    if (lane == 0u) {
        let i = tile.y*grid.x+tile.x;
        if (i == 0u) { tiles[0] = grid.xy; }
        tiles[1u+i] = vec2<u32>(atomicLoad(&opaque_mask),atomicLoad(&glass_mask));
    }
}
