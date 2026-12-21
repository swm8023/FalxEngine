import package::pbr_lighting::{map_coord, wrap_coord, map_filter_grad, sample_map_grad, direct_ggx, fresnel_schlick_roughness, schlick_weight, unit_vector};
import package::scene_common::{
    PunctualLight, View, Object, Material, outside_planar_clip,
    transform_world_position, transform_world_normal, transform_world_tangent, lightmap_uv_coord,
};
import package::gbuffer::{
    SHADING_MODEL_UNLIT, SHADING_MODEL_DEFAULT_LIT, SHADING_MODEL_CLEAR_COAT,
    SHADING_MODEL_CLOTH, SHADING_MODEL_ANISOTROPIC, SHADING_MODEL_FOLIAGE,
    SHADING_MODEL_SPECULAR_TINT, GBufferOutputs, SurfaceGBufferInput, PlanarReceiver,
    pack_gbuffer, unpack_gbuffer_c, unpack_gbuffer_ab, unpack_gbuffer_d,
    oct_pack_unorm, oct_unpack_unorm, encode_tangent_angle, decode_tangent_angle,
    reconstruct_geom_normal,
};

override USE_ALPHA_MASK: bool = false;
override USE_PLANAR_CLIP: bool = false;

struct VertexOutput {
    @invariant @builtin(position) clip_position: vec4<f32>,
    @location(0) world_position: vec3<f32>,
    @location(1) normal: vec3<f32>,
    @location(2) tangent: vec4<f32>,
    @location(3) uv: vec2<f32>,
    @location(4) uv1: vec2<f32>,
    @location(5) color: vec4<f32>,
    @location(6) raw_uv1: vec2<f32>,
    @location(7) extra_uv: vec4<f32>,
    @location(8) @interpolate(flat) draw_ids: vec2<u32>,
};

// @group(0): Pass / View (bound once per RenderPass)
@group(0) @binding(0) var<uniform> view: View;
@group(0) @binding(1) var shadow_map: texture_depth_2d;
@group(0) @binding(2) var shadow_sampler: sampler_comparison;
@group(0) @binding(3) var irradiance_map: texture_cube<f32>;
@group(0) @binding(4) var prefilter_map: texture_cube<f32>;
@group(0) @binding(5) var brdf_lut: texture_2d<f32>;
@group(0) @binding(6) var ibl_sampler: sampler;
@group(0) @binding(7) var screen_ao: texture_2d<f32>;
@group(0) @binding(8) var reflection_depth: texture_depth_2d;
@group(0) @binding(9) var reflection_velocity: texture_2d<f32>;
@group(0) @binding(10) var reflection_history: texture_2d<f32>;

@group(0) @binding(11) var<storage, read> light_tiles: array<vec2<u32>>;
@group(0) @binding(12) var<uniform> inverse_vp: mat4x4<f32>;
@group(0) @binding(13) var gb_a: texture_2d<f32>;
@group(0) @binding(14) var gb_b: texture_2d<f32>;
@group(0) @binding(15) var gb_c: texture_2d<f32>;
@group(0) @binding(16) var gb_d: texture_2d<f32>;
@group(0) @binding(17) var<uniform> planar_receivers: array<PlanarReceiver, 4>;
@group(0) @binding(18) var plane0: texture_2d<f32>;
@group(0) @binding(19) var plane1: texture_2d<f32>;
@group(0) @binding(20) var plane2: texture_2d<f32>;
@group(0) @binding(21) var plane3: texture_2d<f32>;

fn tile_mask(position:vec2<f32>, transparent:bool)->u32 {
    let size=light_tiles[0];
    let tile=vec2<u32>(position)/16u;
    if (any(tile >= size)) { return 0xffffffffu; }
    let pair=light_tiles[1u + tile.y*size.x + tile.x];
    return select(pair.x,pair.y,transparent);
}

// @group(1): Material (persistent MaterialStorageBuffer + shared cross-frame texture set)
@group(1) @binding(0) var<storage, read> materials: array<Material>;
@group(1) @binding(1) var base_color_texture: texture_2d<f32>;
@group(1) @binding(2) var normal_texture: texture_2d<f32>;
@group(1) @binding(3) var mr_texture: texture_2d<f32>;
@group(1) @binding(4) var occlusion_texture: texture_2d<f32>;
@group(1) @binding(5) var emissive_texture: texture_2d<f32>;
@group(1) @binding(6) var detail_texture: texture_2d<f32>;
@group(1) @binding(7) var base_color_sampler: sampler;
@group(1) @binding(8) var<storage, read> layer_texels: array<u32>;

// @group(2): Object (persistent per-view storage buffer indexed via Vertex Slot 1 + lightmap/planar)
@group(2) @binding(0) var<storage, read> objects: array<Object>;
@group(2) @binding(1) var lightmap: texture_2d<f32>;
@group(2) @binding(2) var planar_color: texture_2d<f32>;

// Current draw's storage indices and uniform screen-space UV gradients, initialized at
// the top of fragment_main in uniform control flow for WebGPU/Tint uniformity compliance.
var<private> cur_obj_idx: u32;
var<private> cur_mat_idx: u32;
var<private> duv_dx: vec2<f32>;
var<private> duv_dy: vec2<f32>;
var<private> duv1_dx: vec2<f32>;
var<private> duv1_dy: vec2<f32>;
var<private> dextra_dx: vec4<f32>;
var<private> dextra_dy: vec4<f32>;

fn slot_uv(input: VertexOutput, i:u32) -> vec2<f32> {
    let a=materials[cur_mat_idx].map_uv[2u*i];
    let b=materials[cur_mat_idx].map_uv[2u*i+1u];
    let coord=map_coord(a,b,input.uv,input.raw_uv1,input.extra_uv);
    let tr=materials[cur_mat_idx].uv_transform;
    return coord*tr.xy+tr.zw;
}

fn slot_uv_dx(i:u32) -> vec2<f32> {
    let a=materials[cur_mat_idx].map_uv[2u*i];
    let b=materials[cur_mat_idx].map_uv[2u*i+1u];
    let st=select(select(duv_dx,duv1_dx,a.w==1.),select(dextra_dx.xy,dextra_dx.zw,a.w==3.),a.w>=2.);
    return vec2<f32>(dot(a.xy,st),dot(b.xy,st))*materials[cur_mat_idx].uv_transform.xy;
}

fn slot_uv_dy(i:u32) -> vec2<f32> {
    let a=materials[cur_mat_idx].map_uv[2u*i];
    let b=materials[cur_mat_idx].map_uv[2u*i+1u];
    let st=select(select(duv_dy,duv1_dy,a.w==1.),select(dextra_dy.xy,dextra_dy.zw,a.w==3.),a.w>=2.);
    return vec2<f32>(dot(a.xy,st),dot(b.xy,st))*materials[cur_mat_idx].uv_transform.xy;
}

fn layer_pixel(offset:u32, size:vec2<u32>, xy:vec2<i32>, mode:u32) -> vec4<f32> {
    let dims=vec2<i32>(size);
    let clamp_axis=vec2<bool>((mode&3u)!=0u,(mode&12u)!=0u);
    let coord=select((xy+dims)%dims,clamp(xy,vec2<i32>(0),dims-1),clamp_axis);
    return unpack4x8unorm(layer_texels[offset+u32(coord.y)*size.x+u32(coord.x)]);
}

fn layer_level(offset:u32, size:vec2<u32>, st:vec2<f32>, mode:u32, point:bool) -> vec4<f32> {
    let uv = fract(wrap_coord(st,f32(mode),vec2<f32>(size))) * vec2<f32>(size);
    if (point) { return layer_pixel(offset,size,vec2<i32>(floor(uv)),mode); }
    let pos = uv-0.5;
    let p = vec2<i32>(floor(pos));
    let t = fract(pos);
    let lo = mix(layer_pixel(offset,size,p,mode),layer_pixel(offset,size,p+vec2<i32>(1,0),mode),t.x);
    let hi = mix(layer_pixel(offset,size,p+vec2<i32>(0,1),mode),layer_pixel(offset,size,p+vec2<i32>(1),mode),t.x);
    return mix(lo,hi,t.y);
}

// Extension maps share one buffer. Header entries are (offset, width, height, reserved).
fn layer(input:VertexOutput, i:u32, fallback:vec4<f32>) -> vec4<f32> {
    if ((materials[cur_mat_idx].texture_flags & (1u << (i+7u)))==0u) { return fallback; }
    let idx = (i-5u)*4u;
    var offset = layer_texels[idx];
    var size = vec2<u32>(layer_texels[idx+1u],layer_texels[idx+2u]);
    let mode = u32(materials[cur_mat_idx].map_uv[2u*i+1u].w);
    let st = slot_uv(input,i);
    let sampling = map_filter_grad(slot_uv_dx(i),slot_uv_dy(i),mode,size);
    if (offset==0u) { return fallback; }
    let lod = min(sampling.x,floor(log2(f32(max(size.x,size.y)))));
    for (var k=0u; k<u32(lod); k++) {
        offset += size.x*size.y;
        size = max(vec2<u32>(1u), size/2u);
    }
    let value = layer_level(offset,size,st,mode,sampling.y>0.);
    if (fract(lod)==0.) { return value; }
    let next = max(vec2<u32>(1u),size/2u);
    return mix(value,layer_level(offset+size.x*size.y,next,st,mode,sampling.y>0.),fract(lod));
}

fn srgb_linear(c:vec3<f32>)->vec3<f32>{
    return select(c/12.92,pow((c+0.055)/1.055,vec3<f32>(2.4)),c>vec3<f32>(0.04045));
}

// Sample once per fragment. Direct lights and environment share this surface.
var<private> cloth_translucency:f32;
var<private> cloth_sheen:f32;
var<private> top_weight:f32;
var<private> top_rough:f32;
var<private> surface_f0:vec3<f32>;
var<private> surface_f90:vec3<f32>;
var<private> silk:vec4<f32>;
var<private> fiber_axis:vec3<f32>;
var<private> anisotropy:f32;
var<private> retro:f32;
var<private> volume_depth:f32;
var<private> ao_screen:f32;
var<private> ao_bent:vec3<f32>;
var<private> ao_has_bent:bool;
var<private> ao_geom_n:vec3<f32>;
var<private> ao_material:f32;

@vertex
fn vertex_main(
    @location(0) position: vec3<f32>,
    @location(1) normal: vec3<f32>,
    @location(2) tangent: vec4<f32>,
    @location(3) uv: vec2<f32>,
    @location(4) uv1: vec2<f32>,
    @location(5) color: vec4<f32>,
    @location(6) extra: vec4<f32>,
    @location(7) draw_ids: vec2<u32>,
) -> VertexOutput {
    let obj = objects[draw_ids.x];
    let world = transform_world_position(obj, position);
    var output: VertexOutput;
    output.clip_position = view.view_projection * world;
    output.world_position = world.xyz;
    output.normal = transform_world_normal(obj, normal);
    output.tangent = transform_world_tangent(obj, tangent);
    output.uv = uv;
    output.raw_uv1 = uv1;
    output.color = color;
    output.extra_uv = extra;
    output.uv1 = lightmap_uv_coord(obj, uv1);
    output.draw_ids = draw_ids;
    return output;
}

// Keep all standard shafts, dust and sun PCSS in the top square, even
// when a light below it has its own six faces in the same depth texture.
fn sun_compare(uv: vec2<f32>, depth: f32) -> f32 {
    let dims = vec2<f32>(textureDimensions(shadow_map));
    let p = clamp(uv*dims.x,vec2<f32>(0.5),vec2<f32>(dims.x-0.5));
    return textureSampleCompareLevel(shadow_map,shadow_sampler,p/dims,depth);
}

// Percentage-closer soft shadows in a padded cube projection. Compute the
// change in reciprocal depth on the actual receiver plane for each tap.
// Otherwise a broad source casts false shadows on grazing surfaces.
fn local_shadow(light: PunctualLight, page: vec4<f32>, to_light: vec3<f32>,
                 normal: vec3<f32>, screen: vec2<f32>) -> f32 {
    let size = page.x;
    let near = page.y;
    let half_size = 0.5*size*page.z;
    let side = abs(to_light);
    let major = max(side.x,max(side.y,side.z));
    if (major <= near) { return 1.; }
    let axis = select(select(2u,1u,side.y >= side.z),0u,side.x >= max(side.y,side.z));
    let sign_axis = select(1.,-1.,to_light[axis] > 0.);
    var front = vec3<f32>(0.);
    front[axis] = sign_axis;
    let up = select(vec3<f32>(0.,1.,0.),vec3<f32>(0.,0.,1.),axis == 1u);
    let right = cross(front,up);
    let tile = u32(light.color_intensity.w)-1u + 2u*axis + select(0u,1u,sign_axis < 0.);
    let dims = vec2<f32>(textureDimensions(shadow_map));
    let columns = u32(dims.x)/u32(size);
    let origin = vec2<f32>(f32(tile%columns),f32(tile/columns))*size + vec2<f32>(0.,dims.x);
    let n = select(-normal,normal,dot(to_light,normal)>0.);
    let nl = dot(n,to_light)*inverseSqrt(dot(to_light,to_light));
    let texel = major/half_size;
    let point = -to_light + n*texel*sqrt(max(0.,1.-nl*nl));
    let a = max(dot(point,front), near);
    let uv = origin + 0.5*size + vec2<f32>(dot(right,point),-dot(up,point))*(half_size/a);
    let k = 1./(1.-near/max(0.001,light.dir_range.w));
    let nz = near*k;
    let bias = max(0.24*texel, page.w*a) * (1.8-nl);
    let z = k - nz/a - bias*nz/(a*a);
    let slope = vec2<f32>(dot(n,right), -dot(n,up))
              * (nz / (half_size*max(-dot(n,point),a*0.17)));
    let phase = fract(dot(screen,vec2<f32>(0.75487767,0.5698403)) + view.eye.w);
    var dir = vec2<f32>(cos(6.2831853*phase),sin(6.2831853*phase));
    let turn = mat2x2<f32>(vec2<f32>(-0.73736888,0.67549029),vec2<f32>(-0.67549029,-0.73736888));
    let emitter = light.cone_params.z * half_size / a;
    let border = max(0.5,0.08*size-1.);
    var width = 1.;
    if (emitter > 0.25) {
        let search = min(border, max(2.,1.5*emitter));
        var blocker = vec2<f32>(0.);
        for (var i=0; i<12; i++) {
            let r = f32(i)/12.;
            let p = vec2<i32>(uv + dir*(r*r*search));
            let delta = vec2<f32>(p)+0.5-uv;
            let d = textureLoad(shadow_map,p,0);
            let penumbra = emitter * ((z + dot(slope,delta) - d)*a/nz);
            let w = smoothstep(0.,0.55,penumbra)
                   * (1.-smoothstep(penumbra+0.5,penumbra+1.8,length(delta)))
                   / max(1.,penumbra);
            blocker += vec2<f32>(penumbra,1.)*w;
            dir = turn*dir;
        }
        width = clamp(blocker.x/max(blocker.y,1.e-6),1.,max(1.,border));
    }
    let taps = select(6,20,width>1.1);
    var visible = 0.;
    for (var i=0; i<taps; i++) {
        let delta = dir*width*sqrt((f32(i)+0.5)/f32(taps));
        let q = clamp(uv+delta,origin+0.5,origin+size-0.5);
        visible += textureSampleCompareLevel(shadow_map,shadow_sampler,q/dims,z+dot(slope,q-uv));
        dir = turn*dir;
    }
    return visible/f32(taps);
}

fn sample_shadow_pcf(world_pos: vec3<f32>, n_dot_l: f32) -> f32 {
    let sc = view.shadow_view_projection * vec4<f32>(world_pos, 1.0);
    let inv_w = 1.0 / max(abs(sc.w), 0.0001);
    let ndc = sc.xyz * inv_w;
    let uv = vec2<f32>(ndc.x * 0.5 + 0.5, 0.5 - ndc.y * 0.5);
    let in_bounds = uv.x >= 0.0 && uv.x <= 1.0 && uv.y >= 0.0 && uv.y <= 1.0 && ndc.z >= 0.0 && ndc.z <= 1.0;
    let clamped_uv = clamp(uv, vec2<f32>(0.001), vec2<f32>(0.999));
    let bias = view.shadow_params.z * max(1.0 - n_dot_l, 0.25);
    let depth = clamp(ndc.z - bias, 0.0, 1.0);
    let texel = view.shadow_params.w;

    var sum = 0.0;
    sum += sun_compare(clamped_uv + vec2<f32>(-texel, -texel), depth);
    sum += sun_compare(clamped_uv + vec2<f32>(0.0, -texel), depth);
    sum += sun_compare(clamped_uv + vec2<f32>(texel, -texel), depth);
    sum += sun_compare(clamped_uv + vec2<f32>(-texel, 0.0), depth);
    sum += sun_compare(clamped_uv, depth);
    sum += sun_compare(clamped_uv + vec2<f32>(texel, 0.0), depth);
    sum += sun_compare(clamped_uv + vec2<f32>(-texel, texel), depth);
    sum += sun_compare(clamped_uv + vec2<f32>(0.0, texel), depth);
    sum += sun_compare(clamped_uv + vec2<f32>(texel, texel), depth);
    let factor = sum / 9.0;
    let enabled = view.shadow_params.y > 0.5;
    return select(1.0, factor, enabled && in_bounds);
}

// Percentage-closer soft shadows for an extended directional emitter.
// The orthographic source spans 24 m laterally and 59.5 m in depth.
// A short blocker search limits penumbrae near contacts and avoids
// detaching small details like chair legs from their receivers.
fn soft_shadow(pos: vec3<f32>, surface_normal: vec3<f32>, light: vec3<f32>, screen: vec2<f32>) -> f32 {
    let texel = view.shadow_params.w;
    let nl = clamp(dot(surface_normal, light), 0.0, 1.0);
    let offset = 4.0 * texel * sqrt(max(0.0, 1.0 - nl * nl));
    let receiver = pos + surface_normal * offset;
    let ndc = (view.shadow_view_projection * vec4<f32>(receiver, 1.0)).xyz;
    let uv = vec2<f32>(0.5 + 0.5 * ndc.x, 0.5 - 0.5 * ndc.y);
    if (view.shadow_params.y < 0.5 || ndc.z <= 0.0 || ndc.z >= 1.0 ||
        any(uv < vec2<f32>(0.0)) || any(uv > vec2<f32>(1.0))) { return 1.0; }
    let z = ndc.z - view.shadow_params.z * max(1.0 - nl, 0.18);
    let radius = clamp(view.light_direction.w, 1.e-5, 0.05);
    let dim = vec2<i32>(i32(textureDimensions(shadow_map).x));
    // Follow the receiver plane only within a bounded depth window (~3.5 cm)
    // that tapers at grazing incidence so wide PCSS kernels cannot punch through
    // thin curtain folds, window frames, or exterior walls.
    let ln = (view.shadow_view_projection * vec4<f32>(surface_normal, 0.)).xyz;
    let slope = vec2<f32>(ln.x, -ln.y) * ((12. * 24. / 59.5) / max(nl, 0.16));
    let max_slope_dz = 0.0006 * smoothstep(0.0, 0.20, nl);
    let search = clamp(radius * 4. / 24., texel, texel * 32.);
    let phase = fract(dot(screen, vec2<f32>(0.75487767,0.5698403)) + view.eye.w);
    let angle = phase * 6.2831853;
    var offset_dir = vec2<f32>(cos(angle),sin(angle));
    let turn = mat2x2<f32>(vec2<f32>(-0.73736888,0.67549029),vec2<f32>(-0.67549029,-0.73736888));
    var blocker = vec2<f32>(0.);
    for (var i = 0; i < 24; i++) {
        let radial = f32(i) / 24.;
        let p = vec2<i32>((uv + offset_dir * (search * radial)) * vec2<f32>(dim));
        let depth = textureLoad(shadow_map, clamp(p, vec2<i32>(0), dim - 1), 0);
        let delta = (vec2<f32>(p) + 0.5) * texel - uv;
        let dz = clamp(dot(slope, delta), -max_slope_dz, max_slope_dz);
        let gap = (z + dz - depth) * 59.5;
        // Ignore a candidate if even the edge ray of the sun disk would
        // miss it. Prefer close occluders to avoid broad light leaks where
        // a near prop and the far window share a shadow footprint.
        let penumbra = radius * max(0.,gap) / 24.;
        let w = smoothstep(0.,0.024,gap)
              * (1. - smoothstep(penumbra+texel*0.4,penumbra+texel*1.4,length(delta)))
              / (0.12+max(0.,gap));
        blocker += vec2<f32>(gap,1.) * w;
        offset_dir = turn * offset_dir;
    }
    let separation = blocker.x / max(0.001,blocker.y);
    let size = clamp(radius * separation / 24., texel * 0.85, texel * 40.);
    var visible = 0.;
    for (var j = 0; j < 32; j++) {
        let delta = size * offset_dir * sqrt((f32(j)+0.5)/32.);
        let dz = clamp(dot(slope, delta), -max_slope_dz, max_slope_dz);
        visible += sun_compare(uv + delta, z + dz);
        offset_dir = turn * offset_dir;
    }
    return visible / 32.;
}

// Convolve the GGX lobe with the apparent diameter of a sphere.
// Broadening alpha^2, not the final RGB, preserves its integrated energy
// and retains sharp highlights for small or distant emitters.
fn area_alpha_squared(roughness: f32, variance: f32) -> f32 {
    let a = roughness * roughness;
    // Apply the same roughness floor as direct_dielectric in variance space.
    return clamp(a*a + variance, 0.045*0.045*0.045*0.045, 1.0);
}

fn fabric(base: vec3<f32>, n: vec3<f32>, v: vec3<f32>, l: vec3<f32>) -> vec3<f32> {
    let translucency = cloth_translucency;
    let sheen = cloth_sheen;
    if (translucency <= 0. && sheen <= 0. && all(silk.rgb==vec3<f32>(0.))) { return vec3<f32>(0.); }
    let nl = dot(n,l);
    let nv = clamp(dot(n,v), 0.0, 1.0);
    let scatter = translucency * max(-nl, 0.0) * base;
    let rim = (1.0 - nv) * (1.0 - nv) * (1.0 - nv);
    let fibers = sheen * sqrt(base) * (0.045 + rim) * max(0.0, nl);
    // Charlie distribution and Ashikhmin visibility for glTF sheen.
    let h=unit_vector(v+l);
    let nh=clamp(dot(n,h),0.,1.);
    let inv=1./max(silk.a*silk.a,0.0025);
    let d=(2.+inv)*0.15915494*pow(max(0.,1.-nh*nh),0.5*inv);
    let vis=0.25/max(0.0001,nv+max(nl,0.)-nv*max(nl,0.));
    let front_horizon = smoothstep(0.0, 0.15, dot(ao_geom_n, l));
    return (scatter + fibers * front_horizon) * 0.31830989 + silk.rgb*d*vis*max(0.,nl)*front_horizon;
}

// Schlick transmittance of a neutral varnish or glaze (IOR about 1.5).
fn coat_fresnel(cosine: f32) -> f32 {
    return 0.04 + 0.96 * schlick_weight(cosine);
}

fn dielectric_f0() -> f32 {
    if ((materials[cur_mat_idx].texture_flags&1024u)!=0u){
        let index=materials[cur_mat_idx].pbr_data[5].x;
        let f=(index-1.)/(index+1.);
        return f*f;
    }
    let eta = materials[cur_mat_idx].optics.y;
    let contrast = (eta-1.)/(eta+1.);
    return mix(0.04, contrast*contrast, materials[cur_mat_idx].optics.x);
}

fn apply_film(film: vec4<f32>, film_weight: f32, nm: f32, n: vec3<f32>, v: vec3<f32>) {
    if(film_weight>0.){
        // Two-interface thin film, evaluated at representative RGB wavelengths.
        let nv=clamp(dot(n,v),0.,1.);
        let cos_t=sqrt(max(0.,1.-(1.-nv*nv)/(film.y*film.y)));
        let phase=12.5663706*film.y*nm*cos_t/vec3<f32>(650.,510.,475.);
        let r1=(1.-film.y)/(1.+film.y);
        let root=sqrt(min(surface_f0,vec3<f32>(0.9999)));
        let eta=(1.+root)/(1.-root);
        let r2=(film.y-eta)/(film.y+eta);
        let interference=2.*r1*r2*cos(phase);
        let intensity=(r1*r1+r2*r2+interference)/(1.+r1*r1*r2*r2+interference);
        surface_f0=mix(surface_f0,clamp(intensity,vec3<f32>(0.),vec3<f32>(1.)),film_weight);
    }
}

fn illuminate(base: vec3<f32>, metallic: f32, roughness: f32, n: vec3<f32>, coat_n: vec3<f32>,
              v: vec3<f32>, l: vec3<f32>, energy: vec3<f32>, variance: f32, diffuse_weight: f32) -> vec3<f32> {
    let half_dir = unit_vector(v + l);
    let angular = schlick_weight(dot(v, half_dir));
    let f=mix(surface_f0,surface_f90,angular);
    let a2=area_alpha_squared(roughness,variance);
    let front_horizon = smoothstep(0.0, 0.15, dot(ao_geom_n, l));
    let front_energy = energy * front_horizon;
    var under=direct_ggx(base,metallic,a2,n,v,l,half_dir,front_energy,diffuse_weight,f);
    if (anisotropy>0.){
        // Elliptic GGX distribution. Preserve the diffuse term and replace the specular lobe.
        let ax=mix(sqrt(a2),1.,anisotropy*anisotropy);
        let ay=sqrt(a2);
        let h=vec3<f32>(dot(fiber_axis,half_dir),dot(cross(n,fiber_axis),half_dir),max(dot(n,half_dir),0.));
        let q=vec3<f32>(h.x/ax,h.y/ay,h.z);
        let d=dot(q,q);
        let iso=1.+(a2-1.)*h.z*h.z;
        let ratio=iso*iso/max(1.e-14,a2*ax*ay*d*d);
        under+=direct_ggx(vec3<f32>(0.),metallic,a2,n,v,l,half_dir,front_energy,0.,f)*(ratio-1.);
    }
    if(retro>0.){
        let back=reflect(-v,n);
        let h=unit_vector(back+l);
        let fresnel=mix(surface_f0,surface_f90,schlick_weight(dot(back,h)));
        under=mix(under,direct_ggx(base,metallic,a2,n,back,l,h,front_energy,diffuse_weight,fresnel),retro);
    }
    under+=fabric(base,n,v,l)*energy*diffuse_weight;
    let coat = top_weight;
    if (coat <= 0.0) { return under; }
    let ac = area_alpha_squared(top_rough, variance);
    let fresnel = 0.04 + 0.96 * angular;
    let reflected = direct_ggx(vec3<f32>(0.0), 0.0, ac, coat_n, v, l,
                               half_dir, front_energy, 1.0, vec3<f32>(fresnel));
    return under * (1.0 - coat * fresnel) + coat * reflected;
}

// Scalar Lagarde specular occlusion for static material/baked occlusion and AO-off fallback.
fn scalar_specular_occlusion(n_dot_v: f32, ao: f32, roughness: f32) -> f32 {
    let a = clamp(ao, 0.0, 1.0);
    let nv = clamp(n_dot_v, 0.0, 1.0);
    let r = clamp(roughness, 0.04, 1.0);
    return clamp(pow(max(nv + a, 1e-5), exp2(-16.0 * r - 1.0)) - 1.0 + a, 0.0, 1.0);
}

// Smooth spherical-cap intersection proxy between a specular lobe cone (theta_s)
// and a visibility cone (theta_v) separated by angle d.
fn cone_cap_overlap(theta_s: f32, theta_v: f32, d: f32) -> f32 {
    let t_min = min(theta_s, theta_v);
    let t_max = max(theta_s, theta_v);
    let t = clamp((d - (t_max - t_min)) / max(2.0 * t_min, 1e-5), 0.0, 1.0);
    let s = 1.0 - t * t * (3.0 - 2.0 * t);
    return s * (1.0 - cos(t_min));
}

// Directional cone-vs-cone specular occlusion from screen-space GTAO (ao, bent_world),
// normalized against the unoccluded geometric hemisphere so open flat/normal-mapped
// surfaces preserve full reflection across all viewing angles.
fn directional_specular_occlusion(
    r_dir: vec3<f32>,
    roughness: f32,
    ao: f32,
    bent_world: vec3<f32>,
    geom_n: vec3<f32>,
) -> f32 {
    let a = clamp(ao, 0.0, 1.0);
    if (a >= 0.999) { return 1.0; }
    let r = clamp(roughness, 0.04, 1.0);
    let theta_v = acos(clamp(1.0 - a, 0.0, 1.0));
    let theta_s = clamp(acos(clamp(1.0 - r * r, 0.0, 1.0)), 0.22, 1.5707963);
    let d_occ = acos(clamp(dot(r_dir, bent_world), -1.0, 1.0));
    let d_open = acos(clamp(dot(r_dir, geom_n), -1.0, 1.0));
    let occ = cone_cap_overlap(theta_s, theta_v, d_occ);
    let unocc = cone_cap_overlap(theta_s, 1.5707963, d_open);
    if (unocc < 1e-4) { return a; }
    return clamp(occ / unocc, 0.0, 1.0);
}

fn screen_specular_occlusion(r_dir: vec3<f32>, n_dot_v: f32, roughness: f32) -> f32 {
    if (ao_has_bent) {
        return directional_specular_occlusion(r_dir, roughness, ao_screen, ao_bent, ao_geom_n);
    }
    return scalar_specular_occlusion(n_dot_v, ao_screen, roughness);
}

fn combine_specular_occlusion(
    r_dir: vec3<f32>,
    n_dot_v: f32,
    roughness: f32,
    static_ao: f32,
) -> f32 {
    let static_so = scalar_specular_occlusion(n_dot_v, static_ao, roughness);
    return min(static_so, screen_specular_occlusion(r_dir, n_dot_v, roughness));
}

fn rect_hemisphere_visibility(delta: vec3<f32>, facing: f32, right: vec3<f32>, up: vec3<f32>,
                              size: vec2<f32>, r: vec3<f32>, cosine: f32, geom_n: vec3<f32>) -> f32 {
    if (cosine <= 0.001) { return 0.0; }
    let hit = r * (facing / cosine) - delta;
    let loc = clamp(vec2<f32>(dot(hit, right), dot(hit, up)), -size, size);
    let to_rect = delta + right * loc.x + up * loc.y;
    return smoothstep(-0.02, 0.08, dot(geom_n, unit_vector(to_rect)));
}

// Approximate the integral of the microfacet lobe over an oriented
// rectangle. In the reflection plane, the two edge integrals have smooth
// GGX-like tails. Oblique projections widen the footprint along the tilt.
fn rect_reflection(delta: vec3<f32>, facing: f32, right: vec3<f32>, up: vec3<f32>,
                   size: vec2<f32>, r: vec3<f32>, cosine: f32, nv: f32, roughness: f32,
                   f0: vec3<f32>, feather: f32) -> vec3<f32> {
    if (cosine <= 0.001) { return vec3<f32>(0.0); }
    let distance = facing / cosine;
    let hit = r * distance - delta;
    let location = vec2<f32>(dot(hit, right), dot(hit, up));
    let slant = vec2<f32>(dot(r, right), dot(r, up)) / cosine;
    let alpha = max(0.002, roughness * roughness);
    let width = max(1.8 * alpha * distance, 0.001);
    // A softbox has a finite falloff at its edges. Add that emitter
    // footprint separately from the material's own glossy lobe.
    let variance = (width * width + feather * feather) * (1.0 + slant * slant);
    let lo = location - size;
    let hi = location + size;
    let coverage = 0.5 * (hi * inverseSqrt(hi * hi + variance) - lo * inverseSqrt(lo * lo + variance));
    let f = fresnel_schlick_roughness(nv, f0, roughness);
    let masking = nv / max(nv * (1.0 - alpha) + alpha, 1e-5);
    return f * max(coverage.x * coverage.y, 0.0) * masking;
}

fn rectangle(light: PunctualLight, axis: vec4<f32>, delta: vec3<f32>, dist2: f32,
             n: vec3<f32>, coat_n: vec3<f32>, v: vec3<f32>, base: vec3<f32>,
             metallic: f32, roughness: f32, falloff: f32, diffuse_weight: f32,
             horizon: f32, mirror: PlanarHit) -> vec3<f32> {
    let forward = light.dir_range.xyz;
    let facing = -dot(delta, forward);
    if (facing <= 0.0) { return vec3<f32>(0.0); }
    let size = vec2<f32>(length(axis.xyz), axis.w);
    let area = 4.0 * size.x * size.y;
    let incident = light.color_intensity.rgb * falloff;
    // Intensity is measured in the normal direction. Saturate the point
    // approximation near the emitter at the finite, hemispherical limit.
    var result = vec3<f32>(0.0);
    if (diffuse_weight > 0.0) {
        let l = unit_vector(delta);
        let diffuse = (base * (1.0-metallic) * (0.30557749 * max(0.0, dot(n,l))) + fabric(base,n,v,l))
                    * (diffuse_weight * facing / max(sqrt(dist2), 1e-5)) / (dist2 + area*0.31830989);
        result = incident * diffuse;
    }
    // Reject both lobes before evaluating planar visibility or the edge integral.
    let coat = top_weight;
    let ray = reflect(-v, n);
    let top_ray = reflect(-v, coat_n);
    let cosine = -dot(ray, forward);
    let top_cosine = -dot(top_ray, forward);
    if (cosine <= 0.001 && (coat <= 0.0 || top_cosine <= 0.001)) { return result; }

    // Integrate the emitter over the unoccluded part of the reflected
    // footprint. Where its luminous surface is already in the capture,
    // only add the difference in incident radiance.
    let captured = mirror.sample_color;
    var plane_vis = 1.0;
    if (captured.w > 0.) {
        plane_vis = plane_visibility(mirror, max(0., sqrt(dist2) - light.cone_params.z));
    }
    let static_ao = min(ao_material, horizon);
    let base_nv = clamp(dot(n, v), 0.0, 1.0);
    let base_so = combine_specular_occlusion(ray, base_nv, roughness, static_ao);
    let base_vis = mix(min(horizon, base_so), min(horizon, plane_vis), captured.w);
    let radiance = incident / max(area, 1e-6);
    let base_unresolved = max(vec3<f32>(0.), radiance * base_vis - captured.rgb * captured.w);
    var coat_unresolved = vec3<f32>(0.);
    if (coat > 0.0) {
        let coat_nv = clamp(dot(coat_n, v), 0.0, 1.0);
        let coat_so = combine_specular_occlusion(top_ray, coat_nv, max(top_rough, 0.045), static_ao);
        let coat_vis = mix(min(horizon, coat_so), min(horizon, plane_vis), captured.w);
        coat_unresolved = max(vec3<f32>(0.), radiance * coat_vis - captured.rgb * captured.w);
    }
    if (all(base_unresolved == vec3<f32>(0.)) && all(coat_unresolved == vec3<f32>(0.))) { return result; }

    let right = unit_vector(axis.xyz);
    let up = cross(right, forward);
    let f0 = surface_f0;
    let base_hemi = rect_hemisphere_visibility(delta, facing, right, up, size, ray, cosine, ao_geom_n);
    var light_spec = rect_reflection(delta, facing, right, up, size, ray, cosine,
                                     base_nv, roughness, f0, light.cone_params.z)
                   * base_unresolved * base_hemi;
    if (coat > 0.0) {
        let nv = clamp(dot(coat_n, v), 0., 1.);
        let top_hemi = rect_hemisphere_visibility(delta, facing, right, up, size, top_ray, top_cosine, ao_geom_n);
        let top = rect_reflection(delta, facing, right, up, size, top_ray, top_cosine,
                                  nv, top_rough, vec3<f32>(0.04), light.cone_params.z);
        light_spec = light_spec * (1.0 - coat * coat_fresnel(nv)) + top * coat * coat_unresolved * top_hemi;
    }
    return result + light_spec;
}

fn cell_sample(uv: vec2<f32>, grid: vec2<f32>, frame: f32) -> vec3<f32> {
    let index = frame % (grid.x * grid.y);
    let cell = vec2<f32>(index % grid.x, floor(index / grid.x));
    let half_texel = 0.5 * grid / vec2<f32>(textureDimensions(emissive_texture));
    let pos = cell + clamp(uv, half_texel, 1.0 - half_texel);
    return textureSampleLevel(emissive_texture, base_color_sampler, pos/grid, 0.0).rgb;
}

fn emission(uv: vec2<f32>, ddx: vec2<f32>, ddy: vec2<f32>) -> vec3<f32> {
    let grid = materials[cur_mat_idx].layers.yz;
    if (grid.x * grid.y > 1.0) {
        let frame = materials[cur_mat_idx].layers.w * view.env_params.w;
        return mix(cell_sample(uv, grid, floor(frame)),
                   cell_sample(uv, grid, floor(frame) + 1.0), fract(frame));
    }
    return sample_map_grad(emissive_texture, base_color_sampler, uv, ddx, ddy, materials[cur_mat_idx].map_uv[9].w).rgb;
}

// Trace the reflected ray to the room's proxy walls. The capture is local
// and the sky outside the box must never reflect a second copy of the room.
fn probe_ray(origin: vec3<f32>, r: vec3<f32>) -> vec3<f32> {
    if (view.probe_position.w < 0.5) { return r; }
    let wall = select(view.probe_min.xyz, view.probe_max.xyz, r >= vec3<f32>(0.0));
    let t = abs(wall - origin) / max(abs(r), vec3<f32>(1.0e-6));
    let hit = origin + r * min(t.x, min(t.y, t.z));
    return unit_vector(hit - view.probe_position.xyz);
}

// March a world-space specular ray against this frame's prepass. The
// camera and object velocities point into the previous linear HDR image.
// A failed depth test is a miss, never a sample of a foreground silhouette.
fn screen_reflection(p: vec3<f32>, n: vec3<f32>, r: vec3<f32>, roughness: f32) -> vec4<f32> {
    let miss = vec4<f32>(0.0);
    let fade = (1.0 - smoothstep(0.14, 0.46, roughness)) * view.reflection.w;
    if (fade <= 0.0 || dot(n, r) < 0.005) { return miss; }
    let dimensions = vec2<f32>(textureDimensions(reflection_depth));
    let near = view.reflection.x;
    let far = view.reflection.y;
    let reach = view.reflection.z;
    let start = view.view_projection * vec4<f32>(p, 1.0);
    let bias = clamp(start.w * 0.0011, 0.0012, 0.014);
    let origin = start + view.view_projection * vec4<f32>(n*bias, 0.0);
    let direction = view.view_projection * vec4<f32>(r, 0.0);
    var last_t = 0.0;
    var low = 0.0;
    var high = 0.0;
    var found = false;
    var uv = vec2<f32>(0.0);
    let stride = max(0.006, min(0.036, 0.0035*start.w));
    // The next two distances are independent of their depth samples. Issue
    // both reads together, then test the nearer contact first. The second
    // probe must not skip over a foreground occluder or the end of the ray.
    let depth_end = vec2<i32>(dimensions) - 1;
    for (var i=0; i<26; i+=2) {
        let t0 = min(reach, last_t*1.258 + stride);
        let t1 = min(reach, t0*1.258 + stride);
        let c0 = origin + direction*t0;
        let c1 = origin + direction*t1;
        let uv0 = c0.xy / max(c0.w,near) * vec2<f32>(0.5,-0.5) + 0.5;
        let uv1 = c1.xy / max(c1.w,near) * vec2<f32>(0.5,-0.5) + 0.5;
        let d0 = textureLoad(reflection_depth, clamp(vec2<i32>(uv0*dimensions),vec2<i32>(0),depth_end), 0);
        let d1 = textureLoad(reflection_depth, clamp(vec2<i32>(uv1*dimensions),vec2<i32>(0),depth_end), 0);
        let s0 = c0.w - near*far/mix(far,near,d0);
        let s1 = c1.w - near*far/mix(far,near,d1);
        if (c0.w <= near || any(abs(uv0 - 0.5) >= vec2<f32>(0.5))) { return miss; }
        let first = s0 > bias;
        if (!first && (t0 >= reach || c1.w <= near || any(abs(uv1 - 0.5) >= vec2<f32>(0.5)))) {
            return miss;
        }
        if (first || s1 > bias) {
            low = select(t0,last_t,first);
            high = select(t1,t0,first);
            if (select(s1,s0,first) >= clamp(1.75*(high-low),0.042,0.38)) { return miss; }
            uv = select(uv1,uv0,first);
            found = true;
            break;
        }
        // Any later hit has zero confidence for this cone width.
        if (t1 >= reach || t1*roughness*roughness >= 0.17) { return miss; }
        last_t = t1;
    }
    if (!found) { return miss; }
    for (var i=0; i<4; i++) {
        let mid = (low+high)*0.5;
        let clip = origin + direction*mid;
        let q = clip.xy / clip.w * vec2<f32>(0.5,-0.5) + 0.5;
        let depth = textureLoad(reflection_depth, vec2<i32>(q*dimensions), 0);
        if (clip.w - near*far/mix(far,near,depth) > bias) {
            uv = q;
            high = mid;
        } else { low = mid; }
    }
    if (high*roughness*roughness >= 0.17 || high <= bias*1.8 || high >= reach) { return miss; }
    let mv = textureLoad(reflection_velocity, vec2<i32>(uv*dimensions), 0);
    let old_uv = uv - mv.xy;
    let edge = min(old_uv, vec2<f32>(1.) - old_uv);
    if (mv.w < 0.5 || min(edge.x, edge.y) <= 0.0) { return miss; }
    let previous = textureLoad(reflection_history, vec2<i32>(old_uv*dimensions), 0);
    let error = abs(mv.z - previous.a) / max(0.02, mv.z);
    if (error > 0.05) { return miss; }
    let confidence = fade * smoothstep(0.0, 0.048, min(edge.x, edge.y))
        * (1.0-smoothstep(0.008, 0.05, error))
        * (1.0-smoothstep(reach*0.35, reach, high))
        * (1.0 - smoothstep(0.02, 0.17, high*roughness*roughness))
        * smoothstep(bias*1.8, bias*8.0, high);
    // A short cone filter softens reflection detail as the footprint grows.
    // Reject samples at a different depth to avoid bleeding over silhouettes.
    let radius = clamp(high * roughness*roughness * 0.14 / max(0.1,mv.z), 0., 0.0075);
    let pixel = vec2<f32>(dimensions.y/dimensions.x, 1.) * radius;
    var total = textureSampleLevel(reflection_history, ibl_sampler, old_uv, 0.).rgb * 2.;
    var weight = 2.;
    for (var i=0; i<4; i++) {
        let delta = select(vec2<f32>(pixel.x,0.), vec2<f32>(0.,pixel.y), i>=2);
        let q = old_uv + delta*select(-1., 1., (i&1) != 0);
        let tap = textureSampleLevel(reflection_history, ibl_sampler, q, 0.);
        let w = 1. - smoothstep(0.02, 0.11, abs(mv.z-tap.a)/max(0.02,mv.z));
        total += tap.rgb*w;
        weight += w;
    }
    return vec4<f32>(min(max(total/weight, vec3<f32>(0.)), vec3<f32>(18.)), confidence);
}

// A rough specular lobe subtends several directions. A rotating disk
// distributed across TAA samples softens partial hits at silhouettes.
// Keep misses in the denominator to cross-fade rather than stretch edges.
fn glossy_trace(p: vec3<f32>, n: vec3<f32>, r: vec3<f32>, roughness: f32,
                pixel: vec2<f32>) -> vec4<f32> {
    if (roughness < 0.09) { return screen_reflection(p,n,r,roughness); }
    if (roughness >= 0.46) { return vec4<f32>(0.); }
    let up = select(vec3<f32>(0.,1.,0.),vec3<f32>(1.,0.,0.),abs(r.y)>0.98);
    let u = unit_vector(cross(r,up));
    let v = cross(r,u);
    let seed = fract(52.982 * fract(dot(pixel,vec2<f32>(0.06711056,0.00583715))));
    let phase = 6.283185 * fract(seed + view.eye.w);
    var offset = vec2<f32>(cos(phase),sin(phase));
    let turn = mat2x2<f32>(vec2<f32>(-0.5,0.8660254),vec2<f32>(-0.8660254,-0.5));
    var sum = vec4<f32>(0.);
    for (var i=0; i<3; i++) {
        let width = (0.34+0.59*f32(i))*roughness*roughness;
        let ray = unit_vector(r+(offset.x*u+offset.y*v)*width);
        let result = screen_reflection(p,n,ray,roughness);
        sum += vec4<f32>(result.rgb,1.) * result.w;
        offset = turn * offset;
    }
    return vec4<f32>(sum.rgb / max(0.0001,sum.w),sum.w / 3.);
}

struct PlanarHit {
    sample_color: vec4<f32>,
    // Cumulative visible fraction of the glossy footprint at logarithmic
    // distances from 12.5 cm to 16 m. An average depth would switch the
    // entire window on/off as one reflected object enters the footprint.
    near_visibility: vec4<f32>,
    far_visibility: vec4<f32>,
};

fn plane_visibility(hit: PlanarHit, distance: f32) -> f32 {
    let level = clamp(log2(max(distance,0.125)) + 3., 0., 7.);
    let k = u32(level);
    let near = hit.near_visibility;
    let far = hit.far_visibility;
    let a = select(near[k & 3u], far[k & 3u], k >= 4u);
    let b = select(near[(k+1u) & 3u], far[min(k+1u,7u) & 3u], k >= 3u);
    return mix(1., mix(a,b,fract(level)),hit.sample_color.w);
}

// Plane captures contain linear HDR and positive view depth in alpha.
// A flat ray stays on the receiver's pixel. For a perturbed ray, reproject
// at the reflected scene depth so contact detail doesn't swim with the grain.
fn sample_plane(plane_tex:texture_2d<f32>,tr:vec4<f32>,plane:vec4<f32>,optics:f32,p: vec3<f32>, n: vec3<f32>, r: vec3<f32>, roughness: f32) -> PlanarHit {
    let miss = PlanarHit(vec4<f32>(0.),vec4<f32>(1.),vec4<f32>(1.));
    let h = dot(vec4<f32>(p,1.),plane);
    if (view.planar_transform.x < 0. || optics > 0. || tr.x <= 0. || abs(h) > 0.009 || dot(n,plane.xyz) < 0.95) {
        return miss;
    }
    let v0 = view.view_projection * vec4<f32>(p - h * plane.xyz,1.);
    let flat = v0.xy * (0.5 / v0.w) + 0.5;
    let center_uv = flat * tr.xy + tr.zw;
    let center = textureSampleLevel(plane_tex, ibl_sampler, center_uv, 0.);
    let dir = view.view_projection * vec4<f32>(reflect(r,plane.xyz),0.);
    let travel = select(max(0.,center.w - 2. - v0.w), 32., center.w < 1.999);
    let end = v0 + dir * (travel / max(0.2,dir.w));
    let q = end.xy * (0.5 / max(0.01,end.w)) + 0.5;
    let uv = q * tr.xy + tr.zw;
    let edge = min(uv,vec2<f32>(1.)-uv);
    let coverage = smoothstep(0.0,0.06,min(edge.x,edge.y))
        * (1. - smoothstep(0.003,0.009,abs(h))) * smoothstep(0.95,0.995,dot(n,plane.xyz))
        * (1. - smoothstep(0.52,0.86,roughness));
    if (coverage <= 0.) { return miss; }

    // A finite glossy cone, narrow at a contact, wider on distant geometry.
    // Measure focal length from VP rows; include the off-axis crop.
    let rows = transpose(view.view_projection);
    let focal = vec2<f32>(length(rows[0].xyz),length(rows[1].xyz))*0.5;
    let cone = roughness*roughness*travel / max(0.01,v0.w+travel);
    let radius = min(vec2<f32>(0.117),focal*cone*1.58)*tr.xy;
    let jitter = fract(dot(floor(uv*vec2<f32>(textureDimensions(plane_tex))),vec2<f32>(0.75487767,0.5698403)));
    let angle = fract(jitter + view.eye.w) * 6.2831853;
    var offset = vec2<f32>(cos(angle),sin(angle));
    let step = mat2x2<f32>(vec2<f32>(-0.73736888,0.67549029),vec2<f32>(-0.67549029,-0.73736888));
    var total = vec3<f32>(0.);
    var near_vis = vec4<f32>(0.);
    var far_vis = vec4<f32>(0.);
    let first = vec4<f32>(0.125,0.25,0.5,1.);
    let last = first * 16.;
    var weight = 0.;
    for (var i=0; i<64; i++) {
        let k = (f32(i)+0.5)/64.;
        let tap = textureSampleLevel(plane_tex, ibl_sampler, uv + radius * offset * sqrt(k),0.);
        // Give the center the highest weight and smoothly attenuate the rim.
        let w = 1. / ((1.+2.55*k)*(1.+2.55*k));
        total += tap.rgb * w;
        let gap = select(max(0.,tap.w-2.-v0.w),32.,tap.w<1.999);
        let d = vec4<f32>(gap / max(0.2,dir.w));
        near_vis += w * smoothstep(first*.71,first*1.41,d);
        far_vis += w * smoothstep(last*.71,last*1.41,d);
        weight += w;
        offset = step * offset;
    }
    return PlanarHit(vec4<f32>(total / weight, coverage),near_vis/weight,far_vis/weight);
}

// For a transmitting draw the plane slot is the opaque HDR snapshot,
// including sky. The alpha channel contains 1 - depth for foreground tests.
// The conjugate camera already includes the ideal paraxial bend and
// sees past foreground occluders. Trace the two spherical interfaces to
// correct for lens thickness, oblique rays and the IOR of each channel.
fn optical_uv(point: vec3<f32>) -> vec2<f32> {
    let homogeneous = view.view_projection * vec4<f32>(point,1.);
    let projected = 0.5 + homogeneous.xy * (0.5 / max(1.e-5,homogeneous.w));
    let tr = objects[cur_obj_idx].planar_receiver_transform;
    let q = projected * tr.xy + tr.zw;
    return vec2<f32>(q.x,1.-q.y);
}

fn crown_ray(input: VertexOutput, normal: vec3<f32>, eye: vec3<f32>, tint: vec3<f32>,
             rough: f32, eta: f32, ray: vec3<f32>) -> vec3<f32> {
    let optics = materials[cur_mat_idx].optics;
    let center = objects[cur_obj_idx].planar_receiver_plane.xyz;
    let focal = objects[cur_obj_idx].planar_receiver_plane.w;
    let radius = materials[cur_mat_idx].lens.x;
    let local_z = unit_vector(objects[cur_obj_idx].normal_to_world[2].xyz);
    let axis = select(-local_z,local_z,dot(local_z,eye) >= 0.);
    let offset = radius*normal - axis*(2.*radius-optics.z);
    let b = dot(offset,ray);
    let discr = b*b - dot(offset,offset) + radius*radius;
    if (discr <= 0.) { return vec3<f32>(0.); }
    let path = max(0.,sqrt(discr)-b);
    let inward = -unit_vector(offset + ray*path);
    let out_ray = refract(ray,inward,eta);
    if (dot(out_ray,out_ray) < 1.e-5) { return vec3<f32>(0.); }
    let f = (eta-1.)/(eta+1.);
    let escape = (1.-f*f)*(1.-f*f)
        * (1.-pow(1.-clamp(-dot(out_ray,inward),0.,1.),5.))
        * (1.-pow(1.-clamp(dot(normal,eye),0.,1.),5.));
    let absorption = pow(max(tint,vec3<f32>(1.e-6)),vec3<f32>(path/optics.w));

    let incidence = -eye/max(0.02,dot(eye,axis));
    let point = input.world_position + incidence * dot(input.world_position-center,axis);
    let uv = optical_uv(point);
    let paraxial = incidence - (point-center)/focal;
    let exit_point = input.world_position + ray*path;
    let real = out_ray/max(0.02,-dot(out_ray,axis));
    let displacement = exit_point - point - real*dot(point-exit_point,axis);
    let depth = textureSampleLevel(planar_color,ibl_sampler,uv,0.).a;
    let distance = max(0.001,dot(view.eye.xyz-center,axis));
    let reciprocal = 1./distance - 1./focal;
    let aberration = displacement*(1.-reciprocal*depth) + (real-paraxial)*depth;
    let offset_uv = optical_uv(point+aberration)-uv;
    // At a caustic the projected footprint is singular. Fade back to the
    // paraxial image instead of fetching the opposite edge of the texture.
    let q = uv + offset_uv * (1.-smoothstep(0.022,0.12,length(offset_uv)));
    let size = vec2<f32>(textureDimensions(planar_color));
    let cone = min(0.05*size.y, rough*rough * abs(depth) * size.y / distance);
    let taps = select(1,12,cone > 0.45);
    var sum = vec3<f32>(0.);
    for (var i=0; i<taps; i++) {
        let phase = 6.2831853*view.eye.w + 2.3999632*f32(i);
        let disk = vec2<f32>(sin(phase),cos(phase)) * sqrt(f32(i)/f32(taps));
        sum += textureSampleLevel(planar_color,ibl_sampler,q+disk*cone/size,0.).rgb;
    }
    return sum * (escape/f32(taps)) * absorption;
}

fn transmitted_ray(input: VertexOutput, normal: vec3<f32>, eye: vec3<f32>,
                   tint: vec3<f32>, rough: f32, eta: f32) -> vec3<f32> {
    let optics = materials[cur_mat_idx].optics;
    let ray = refract(-eye, normal, 1.0 / eta);
    if (view.planar_transform.x >= 0. && materials[cur_mat_idx].lens.x > 0. && objects[cur_obj_idx].planar_receiver_transform.x > 0.) {
        return crown_ray(input,normal,eye,tint,rough,eta,ray);
    }
    let path = volume_depth / max(-dot(ray,normal), 0.06);
    let surface_z = 1.-input.clip_position.z;
    let bias = max(0.00001, surface_z * 0.002);
    let clip = view.view_projection * vec4<f32>(input.world_position + path * ray,1.);
    let projected = clip.xy / max(clip.w,0.0001) * vec2<f32>(0.5,-0.5) + vec2<f32>(0.5);
    let size = vec2<f32>(textureDimensions(planar_color));
    let here = input.clip_position.xy / size;
    let edge = min(projected, 1.-projected) * size;
    let visible = smoothstep(0.0, 12.0, min(edge.x,edge.y)) * step(0.0001,clip.w);
    let uv = mix(here, projected, visible);
    let fallback = textureLoad(planar_color,vec2<i32>(input.clip_position.xy),0).rgb;
    // Roughness broadens the refracted cone in proportion to the optical path.
    let cone = rough*rough*path*size.y / max(clip.w,0.01);
    let taps = select(1, 12, cone > 0.45);
    let theta = 6.2831853*view.eye.w;
    var sum = vec4<f32>(0.);
    for (var i=0; i<taps; i++) {
        let phase = theta + 2.3999632*f32(i);
        let r = sqrt(f32(i)/f32(taps)) * min(cone,64.);
        let q = uv + vec2<f32>(sin(phase),cos(phase)) * (r/size);
        if (any(q < 0.5/size) || any(q > 1.-0.5/size)) { continue; }
        let sample_color = textureSampleLevel(planar_color,ibl_sampler,q,0.);
        let w = 1.-smoothstep(bias,2.*bias,sample_color.w - surface_z);
        sum += vec4<f32>(sample_color.rgb, 1.) * w;
    }
    // Fall back to the undistorted pixel at silhouettes and frame borders.
    let incident = mix(fallback, sum.rgb/max(sum.w,1e-5), smoothstep(0.,1.,sum.w));
    let absorption = pow(max(tint,vec3<f32>(1.e-6)), vec3<f32>(path/optics.w));
    let fresnel = (eta-1.)/(eta+1.);
    let escape = (1.-fresnel*fresnel) * (1.-pow(1.-clamp(dot(normal,eye),0.,1.),5.));
    if(materials[cur_mat_idx].pbr_data[5].y>0.){
        let extinction=pow(max(materials[cur_mat_idx].pbr_data[4].rgb,vec3<f32>(1.e-6)),vec3<f32>(path/optics.w));
        return incident*tint*extinction*escape;
    }
    return incident * absorption * escape;
}

fn through_glass(input: VertexOutput, normal: vec3<f32>, eye: vec3<f32>,
                 tint: vec3<f32>, rough: f32) -> vec3<f32> {
    let spread = materials[cur_mat_idx].lens.y;
    let rays = select(1,3,spread > 0.);
    var light = vec3<f32>(0.);
    for (var i = 0; i < rays; i++) {
        let eta = max(1.,materials[cur_mat_idx].optics.y + spread * (0.5 * f32(i) - 0.5));
        let sample_color = transmitted_ray(input,normal,eye,tint,rough,eta);
        if (rays == 1) { return sample_color; }
        light[i] = sample_color[i];
    }
    return light;
}


fn capture_fog_transmittance(world: vec3<f32>, v: vec3<f32>) -> f32 {
    let outside = max(world - view.probe_max.xyz, view.probe_min.xyz - world);
    let t = max(outside, vec3<f32>(0.0)) / max(abs(v), vec3<f32>(1.0e-5));
    let path = min(length(world - view.eye.xyz), max(t.x, max(t.y, t.z)));
    return exp(view.reflection.w * path);
}

// Shared BRDF, shadow, GTAO, SSR and IBL. Only the material inputs differ.
// When `deferred_additive` is true, BasePass already wrote Emissive + BakedDiffuse
// (and the planar fog background term) directly into MRT 0 SceneColor.
fn shade(world:vec3<f32>,pixel:vec2<f32>,base:vec3<f32>,metallic:f32,roughness:f32,
         n:vec3<f32>,geom_n:vec3<f32>,coat_n:vec3<f32>,v:vec3<f32>,occlusion:f32,
         emissive:vec3<f32>,baked_rgb:vec3<f32>,baked_scale:f32,horizon:f32,
         receive_shadow:bool,excluded:u32,has_bake:bool,capture:bool,blend:bool,
         deferred_additive:bool,mirror:PlanarHit,reflected:vec3<f32>,ray_roughness:f32)->vec3<f32> {
    var hit = mirror.sample_color;
    if (hit.w <= 0. && view.reflection.w > 0.) {
        hit = glossy_trace(world, geom_n, reflected, ray_roughness, pixel);
    }
    // Directional light + PCF soft shadow
    let sun_dir = unit_vector(view.light_direction.xyz);
    let sun_ndotl = max(dot(n, sun_dir), 0.0);
    let sun_radius = view.light_direction.w;
    var shadow = 1.0;
    // A back-facing surface can still scatter transmitted light or expose
    // its varnish. Otherwise both lobes are zero and the PCSS taps are unused.
    let mat_translucency = cloth_translucency;
    let sun_facing = sun_ndotl > 0. || mat_translucency > 0.
        || (top_weight > 0. && dot(coat_n, sun_dir) > 0.);
    if (sun_facing && view.shadow_params.y > 0.5 && receive_shadow) {
        if (sun_radius > 0.0) {
            shadow = soft_shadow(world, geom_n, sun_dir, pixel);
        } else {
            shadow = sample_shadow_pcf(world, sun_ndotl);
        }
    }
    // A one-texel white fallback keeps the legacy material ABI and needs no AO pass.
    ao_screen = 1.0;
    ao_bent = geom_n;
    ao_has_bent = false;
    ao_geom_n = geom_n;
    ao_material = occlusion;
    if (!capture && textureDimensions(screen_ao).x > 1u) {
        let ao_dims = vec2<i32>(textureDimensions(screen_ao)) - 1;
        let ao_sample = textureLoad(screen_ao, clamp(vec2<i32>(pixel), vec2<i32>(0), ao_dims), 0);
        ao_screen = clamp(ao_sample.r, 0.0, 1.0);
        if (dot(ao_sample.gba, ao_sample.gba) > 1e-4) {
            ao_bent = unit_vector(ao_sample.gba);
            ao_has_bent = true;
        }
    }
    let visibility = min(occlusion, ao_screen);
    let sun_energy = view.light_color.rgb * shadow;
    var color = illuminate(base, metallic, roughness, n, coat_n, v, sun_dir, sun_energy, 0.25*sun_radius*sun_radius,
                           select(1.0, 1.0 - view.light_color.w, has_bake));

    // Punctual (Point & Spot) lights
    let light_count = min(u32(view.shadow_params.x + 0.5), 32u);
    for (var mask = tile_mask(pixel,blend) & ~excluded; mask != 0u; mask &= mask - 1u) {
        let i = firstTrailingBit(mask);
        if (i >= light_count) { break; }
        let light = view.lights[i];
        let to_light = light.pos_kind.xyz - world;
        let range = max(light.dir_range.w, 0.001);
        let dist2 = dot(to_light, to_light);
        let range2 = range * range;
        if (dist2 >= range2) { continue; }
        // A finite rectangle can illuminate a surface even if its centre is
        // behind the horizon. Restrict the early rejection to punctual lights.
        if (light.pos_kind.w < 2.5 && dot(n, to_light) <= 0.
            && (mat_translucency <= 0. || (has_bake && light.cone_params.w == 1.))
            && (top_weight <= 0. || dot(coat_n, to_light) <= 0.)) { continue; }
        let ratio2 = dist2 / range2;
        let win = max(1.0 - ratio2 * ratio2, 0.0);
        let diffuse_weight = select(1.0, 1.0 - light.cone_params.w, has_bake);
        if (light.pos_kind.w > 2.5) {
            color += rectangle(light, view.areas[i], to_light, dist2, n, coat_n, v, base,
                               metallic, roughness, win * win, diffuse_weight, horizon, mirror);
            continue;
        }
        let l_dir = unit_vector(to_light);
        let radius = light.cone_params.z;
        let radius2 = radius * radius;
        var atten = (win * win) / (dist2 + max(0.05, radius2));
        if (light.pos_kind.w > 1.5) {
            let spot_cos = dot(-l_dir, unit_vector(light.dir_range.xyz));
            let cone = clamp(
                (spot_cos - light.cone_params.y) / max(light.cone_params.x - light.cone_params.y, 0.0001),
                0.0,
                1.0,
            );
            atten *= cone * cone;
        }
        if (atten <= 0.) { continue; }
        if (light.color_intensity.w > 0. && receive_shadow) {
            atten *= local_shadow(light,view.areas[i],to_light,geom_n,pixel);
            if (atten <= 0.) { continue; }
        }
        var spec_visibility = horizon;
        if (diffuse_weight < 1.) {
            var local_vis = horizon;
            if (light.color_intensity.w == 0.) {
                let p_so = combine_specular_occlusion(l_dir, max(dot(n, v), 0.0), roughness, min(occlusion, horizon));
                local_vis = min(horizon, p_so);
            }
            if (mirror.sample_color.w > 0.) {
                let plane_vis = min(horizon, plane_visibility(mirror, max(0., sqrt(dist2) - radius)));
                spec_visibility = mix(local_vis, plane_vis, mirror.sample_color.w);
            } else {
                spec_visibility = local_vis;
            }
        }
        let energy = light.color_intensity.rgb * atten * mix(1.,spec_visibility,1.-diffuse_weight);
        let variance = 0.25 * radius2 / max(dist2 + radius2, 1.0e-6);
        color += illuminate(base, metallic, roughness, n, coat_n, v, l_dir, energy, variance, diffuse_weight);
    }

    // IBL (Diffuse Irradiance + GGX Prefiltered Specular + BRDF LUT) + ambient fallback
    let f0 = surface_f0;
    let n_dot_v = max(dot(n, v), 0.0001);
    let brdf = select(vec2<f32>(1.,0.),textureSampleLevel(brdf_lut, ibl_sampler,
                      vec2<f32>(n_dot_v, roughness), 0.0).rg,view.env_params.z > 0.);
    // Return energy lost to multiple GGX scattering through the broad
    // irradiance lobe. Consume the same energy from the diffuse substrate.
    let single = min(f0*brdf.x+surface_f90*brdf.y,vec3<f32>(1.));
    let missing = max(0.,1.-brdf.x-brdf.y);
    let mean_f = f0+(1.-f0)*(1./21.);
    let multiple = single*mean_f*missing/max(vec3<f32>(1.e-5),1.-mean_f*missing);
    let k_d = max(vec3<f32>(0.),1.-single-multiple) * (1.0 - metallic);
    let bent=unit_vector(mix(n,unit_vector(v-fiber_axis*dot(fiber_axis,v)),anisotropy*(1.-roughness)*0.65));
    let r_refl = unit_vector(mix(reflect(-v, bent), v, retro));
    let r_dir = probe_ray(world, r_refl);
    let distance_to_edge = min(world-view.probe_min.xyz, view.probe_max.xyz-world);
    let inside = select(1.0, smoothstep(-0.08, 0.05, min(distance_to_edge.x, min(distance_to_edge.y, distance_to_edge.z))),
        view.probe_position.w > 0.5);
    let prefiltered = textureSampleLevel(
        prefilter_map,
        ibl_sampler,
        r_dir,
        roughness * view.env_params.x,
    ).rgb;
    // Reflected colour already contains the incident radiance.
    let probe_gain = view.ibl_ambient.w * view.env_params.z * inside;
    let under_hit = hit.w * (1. - 0.85*smoothstep(0.04,0.41,roughness-ray_roughness)*(1.-mirror.sample_color.w));
    let static_ao = min(occlusion, horizon);
    let base_screen_so = screen_specular_occlusion(r_refl, n_dot_v, roughness);
    let base_so = min(scalar_specular_occlusion(n_dot_v, static_ao, roughness), base_screen_so);
    let base_hit_so = mix(min(occlusion, mix(visibility, base_screen_so, 0.5)), visibility, mirror.sample_color.w);
    let ibl_spec = mix(prefiltered*probe_gain*min(horizon, base_so), hit.rgb*base_hit_so, under_hit) * single;
    let response = base*k_d + multiple;

    var indirect: vec3<f32>;
    if (has_bake) {
        if (deferred_additive) {
            // Baked diffuse was already accumulated into SceneColor during BasePass.
            indirect = ibl_spec;
        } else {
            // Do not add ambient/IBL diffuse a second time. The bake contains
            // static visibility. Use contact AO sparingly for dynamic occluders.
            let diffuse = baked_rgb * baked_rgb * baked_scale * response;
            indirect = diffuse * mix(1.0, visibility, 0.32) + ibl_spec;
        }
    } else {
        let irradiance = textureSampleLevel(irradiance_map, ibl_sampler, n, 0.0).rgb;
        let ibl_diff = irradiance * response * inside;
        let ambient = view.ibl_ambient.rgb * base * (1.0 - metallic);
        indirect = (ibl_diff * view.ibl_ambient.w * view.env_params.z + ambient) * visibility + ibl_spec;
    }
    // A baked single-sided receiver records the front hemisphere. Thin
    // leaves and fabrics also transmit part of the opposing irradiance.
    if (mat_translucency > 0.) {
        let opposite = textureSampleLevel(irradiance_map, ibl_sampler, -n, 0.).rgb;
        let through = base * k_d * (opposite * probe_gain + view.ibl_ambient.rgb);
        indirect += through * mat_translucency * mix(0.45,1.,min(visibility,horizon));
    }
    let coat = top_weight;
    if (coat > 0.0) {
        let rc = max(top_rough, 0.045);
        let coat_refl = reflect(-v, coat_n);
        let direction = probe_ray(world, coat_refl);
        let top = textureSampleLevel(prefilter_map, ibl_sampler, direction, rc * view.env_params.x).rgb;
        let nv = max(dot(coat_n, v), 0.0);
        let lut = textureSampleLevel(brdf_lut, ibl_sampler, vec2<f32>(nv, rc), 0.0).rg;
        let coat_screen_so = screen_specular_occlusion(coat_refl, nv, rc);
        let coat_so = min(scalar_specular_occlusion(nv, static_ao, rc), coat_screen_so);
        let coat_hit_so = mix(min(occlusion, mix(visibility, coat_screen_so, 0.5)), visibility, mirror.sample_color.w);
        let spec = mix(top*probe_gain*min(horizon, coat_so), hit.rgb*coat_hit_so, hit.w) * (0.04 * lut.x + lut.y);
        indirect = indirect * (1.0 - coat * coat_fresnel(nv)) + coat * spec;
    }
    if (any(silk.rgb > vec3<f32>(0.0))) {
        let silk_so = combine_specular_occlusion(r_refl, n_dot_v, max(silk.w, 0.25), static_ao);
        indirect += silk.rgb * (view.ibl_ambient.rgb * visibility + prefiltered * probe_gain * min(horizon, silk_so))
            * pow(1. - min(n_dot_v, 1.), mix(5., 1., silk.w));
    }
    var lit = color + indirect + select(emissive, vec3<f32>(0.0), deferred_additive);
    if (capture && view.reflection.w < 0. && view.probe_position.w > 0.) {
        // The main atmospheric pass runs after the reflection is sampled.
        // Account here for the segment outside the local room volume.
        let tr = capture_fog_transmittance(world, v);
        if (deferred_additive) {
            lit = lit * tr;
        } else {
            lit = mix(view.reflection.rgb, lit, tr);
        }
    }
    return lit;
}

struct EvaluatedSurface {
    capture: bool,
    blend: bool,
    is_unlit: bool,
    is_additive: bool,
    opaque_alpha: f32,
    base_rgba: vec4<f32>,
    base: vec3<f32>,
    tint: vec3<f32>,
    metallic: f32,
    roughness: f32,
    n: vec3<f32>,
    geom_n: vec3<f32>,
    coat_n: vec3<f32>,
    v: vec3<f32>,
    occlusion: f32,
    emissive: vec3<f32>,
    baked: vec4<f32>,
    has_bake: bool,
    obj_lighting: vec4<f32>,
    transmission: f32,
    dielectric_f0_rgb: vec3<f32>,
    has_film: bool,
};

fn evaluate_material(input: VertexOutput) -> EvaluatedSurface {
    // Precompute screen-space UV gradients in strictly uniform control flow.
    duv_dx = dpdx(input.uv);
    duv_dy = dpdy(input.uv);
    duv1_dx = dpdx(input.raw_uv1);
    duv1_dy = dpdy(input.raw_uv1);
    dextra_dx = dpdx(input.extra_uv);
    dextra_dy = dpdy(input.extra_uv);
    cur_obj_idx = input.draw_ids.x;
    cur_mat_idx = input.draw_ids.y;

    let capture = view.planar_transform.x < 0.;
    if (USE_PLANAR_CLIP) {
        if (outside_planar_clip(view.planar_plane, input.world_position)) {
            discard;
        }
    }
    var opaque_alpha = select(1.,2.+1./max(0.0001,input.clip_position.w),capture);
    if (capture && view.planar_transform.w > 0.5) {
        // Signed projected distance u / (1 + u*(1/s - 1/f)), used for
        // ray corrections at the actual distance of the visible surface.
        let u = dot(view.planar_plane,vec4<f32>(input.world_position,1.));
        let d = 1. + u*view.planar_transform.z;
        opaque_alpha = clamp(sign(d)*u/max(abs(d),1.e-6),-65504.,65504.);
    }
    let tex_flags = materials[cur_mat_idx].texture_flags;
    let blend = (tex_flags & 32u) != 0u;
    var base_rgba = materials[cur_mat_idx].base_color * input.color;
    if ((tex_flags & 1u) != 0u) {
        base_rgba *= sample_map_grad(
            base_color_texture,
            base_color_sampler,
            slot_uv(input,0u),
            slot_uv_dx(0u),
            slot_uv_dy(0u),
            materials[cur_mat_idx].map_uv[1].w,
        );
    }
    if (USE_ALPHA_MASK) {
        if (base_rgba.a < materials[cur_mat_idx].alpha_cutoff) {
            discard;
        }
    }
    let is_unlit = (tex_flags & 2048u) != 0u;
    let is_additive = (tex_flags & 64u) != 0u;
    var emissive = vec3<f32>(0.0);
    if (!is_unlit) {
        emissive = materials[cur_mat_idx].emissive_factor.rgb * materials[cur_mat_idx].pbr_data[4].w;
        if ((tex_flags & 16u) != 0u) {
            emissive *= emission(slot_uv(input,4u), slot_uv_dx(4u), slot_uv_dy(4u));
        }
    }

    let raw_n = unit_vector(input.normal);
    var n = raw_n;
    var geom_n = raw_n;
    var v = vec3<f32>(0.0, 0.0, 1.0);
    var coat_n = raw_n;
    var occlusion = 1.0;
    var tint = base_rgba.rgb;
    var metallic = 0.0;
    var transmission = 0.0;
    var base = base_rgba.rgb;
    var surface_roughness = 0.5;
    var dielectric_f0_rgb = vec3<f32>(0.04);
    var has_film = false;
    if (!is_unlit && !is_additive) {
        var mr_sample = vec3<f32>(1.0);
        if ((tex_flags & 4u) != 0u) {
            mr_sample = sample_map_grad(
                mr_texture,
                base_color_sampler,
                slot_uv(input,2u),
                slot_uv_dx(2u),
                slot_uv_dy(2u),
                materials[cur_mat_idx].map_uv[5].w,
            ).rgb;
        }
        var occ_sample = 1.0;
        if ((tex_flags & 512u) != 0u) {
            occ_sample = mr_sample.r;
        } else if ((tex_flags & 8u) != 0u) {
            occ_sample = sample_map_grad(
                occlusion_texture,
                base_color_sampler,
                slot_uv(input,3u),
                slot_uv_dx(3u),
                slot_uv_dy(3u),
                materials[cur_mat_idx].map_uv[7].w,
            ).r;
        }
        occlusion = mix(1.0, occ_sample, materials[cur_mat_idx].occlusion_strength);

        // The disabled layer performs no extra texture fetch. Repeating the
        // detail independently keeps the UV islands and trim sheet intact.
        var grain = vec3<f32>(0.0);
        let detail = materials[cur_mat_idx].detail;
        if (detail.x > 0.0) {
            let uv_tr = materials[cur_mat_idx].uv_transform;
            let detail_uv = (input.uv*uv_tr.xy+uv_tr.zw) * detail.x;
            let detail_dx = duv_dx * uv_tr.xy * detail.x;
            let detail_dy = duv_dy * uv_tr.xy * detail.x;
            grain = textureSampleGrad(detail_texture, base_color_sampler, detail_uv, detail_dx, detail_dy).rgb * 2.0
                    - vec3<f32>(256.0 / 255.0);
        }
        tint = clamp(base_rgba.rgb * (1.0 + detail.y * grain.z),
                     vec3<f32>(0.0), vec3<f32>(1.0));
        metallic = clamp(materials[cur_mat_idx].metallic * mr_sample.b, 0.0, 1.0);
        let white=vec4<f32>(1.);
        let trans=materials[cur_mat_idx].optics.x*layer(input,12u,white).r;
        transmission = select(0.,trans*(1.-metallic),trans>0. && !capture);
        volume_depth=materials[cur_mat_idx].optics.z*layer(input,13u,white).g;
        base = tint * (1.-transmission);
        surface_roughness = clamp(materials[cur_mat_idx].roughness * mr_sample.g + grain.z * detail.w, 0.04, 1.0);

        // Parallel rays use the projection's world-space depth axis, including
        // reflected views. Perspective cameras still use the finite eye.
        let rows = transpose(view.view_projection);
        let ray_to_eye = select(view.eye.xyz - input.world_position, -rows[2].xyz, all(rows[3].xyz == vec3<f32>(0.)));
        v = unit_vector(ray_to_eye) * select(1., view.planar_transform.y, capture);
        geom_n = select(raw_n, -raw_n, (tex_flags & 128u) != 0u && dot(raw_n,v) < 0.0);
        let t = unit_vector(input.tangent.xyz - geom_n * dot(geom_n, input.tangent.xyz));
        let b = cross(geom_n, t) * input.tangent.w;
        var substrate = geom_n;
        if ((tex_flags & 2u) != 0u) {
            let normal_sample = sample_map_grad(
                normal_texture,
                base_color_sampler,
                slot_uv(input,1u),
                slot_uv_dx(1u),
                slot_uv_dy(1u),
                materials[cur_mat_idx].map_uv[3].w,
            ).xyz;
            let tangent_xy = normal_sample.xy * 2.0 - vec2<f32>(1.0);
            // Native BC5 has no blue channel. The software fallback and RGB
            // normal maps supply one. Use the positive tangent hemisphere.
            let tangent_z = select(normal_sample.z * 2.0 - 1.0,
                sqrt(max(0.0, 1.0 - dot(tangent_xy, tangent_xy))), normal_sample.z == 0.0);
            let nscale = materials[cur_mat_idx].normal_scale;
            substrate = unit_vector(
                t * (tangent_xy.x * nscale)
                    + b * (tangent_xy.y * nscale)
                    + geom_n * tangent_z
            );
        }
        // Surface-gradient bump mapping. Project the fine slopes into the
        // normal-mapped tangent plane so the embossing follows coarse relief.
        let slope = (t * grain.x + b * grain.y) * detail.z;
        n = unit_vector(substrate + slope - substrate * dot(substrate, slope));
        top_weight=materials[cur_mat_idx].emissive_factor.w*layer(input,5u,white).r;
        top_rough=materials[cur_mat_idx].layers.x*layer(input,6u,white).g;
        let extended=(tex_flags&1024u)!=0u;
        coat_n=select(unit_vector(mix(geom_n,n,0.67)),geom_n,extended);
        if ((tex_flags&16384u)!=0u){
            let cn=layer(input,7u,vec4<f32>(0.5,0.5,1.,1.)).xyz*2.-1.;
            coat_n=unit_vector((t*cn.x+b*cn.y)*materials[cur_mat_idx].pbr_data[3].w+geom_n*cn.z);
        }
        let spec=materials[cur_mat_idx].pbr_data[0];
        let spec_weight=spec.w*layer(input,8u,white).a;
        let spec_color=spec.rgb*srgb_linear(layer(input,9u,white).rgb);
        let dielectric=min(vec3<f32>(1.),spec_color*dielectric_f0())*spec_weight;
        dielectric_f0_rgb = dielectric;
        surface_f0=mix(dielectric,tint,metallic);
        surface_f90=vec3<f32>(mix(spec_weight,1.,metallic));
        let cloth=materials[cur_mat_idx].pbr_data[1];
        silk=vec4<f32>(cloth.rgb*srgb_linear(layer(input,10u,white).rgb),cloth.w*layer(input,11u,white).a);
        let film=materials[cur_mat_idx].pbr_data[2];
        let film_weight=film.x*layer(input,14u,white).r;
        has_film = film_weight > 0.001;
        let nm=mix(film.z,film.w,layer(input,15u,white).g);
        apply_film(film,film_weight,nm,n,v);
        let an=layer(input,16u,vec4<f32>(1.,0.5,1.,1.));
        let pbr3=materials[cur_mat_idx].pbr_data[3];
        let angle=pbr3.y+atan2(an.y*2.-1.,an.x*2.-1.);
        let axis=t*cos(angle)+b*sin(angle);
        fiber_axis=unit_vector(axis-n*dot(axis,n));
        anisotropy=pbr3.x*an.z;
        retro=pbr3.z*layer(input,17u,white).r;
    }
    // Bound high-frequency highlights using the variance across the pixel
    // footprint in strictly uniform control flow before unlit/additive returns.
    let dx = dpdx(n);
    let dy = dpdy(n);
    let variance = min(0.015, 0.08 * (dot(dx, dx) + dot(dy, dy)));
    let a = surface_roughness * surface_roughness;
    let roughness = min(1.0, sqrt(sqrt(a*a + variance)));
    let obj_lighting = objects[cur_obj_idx].lighting;
    let has_bake = obj_lighting.x > 0.0 && !blend;
    var baked = vec4<f32>(0.,0.,0.,1.);
    if (has_bake) { baked = textureSampleLevel(lightmap, ibl_sampler, input.uv1, 0.0); }
    return EvaluatedSurface(capture, blend, is_unlit, is_additive, opaque_alpha, base_rgba, base, tint, metallic, roughness, n, geom_n, coat_n, v, occlusion, emissive, baked, has_bake, obj_lighting, transmission, dielectric_f0_rgb, has_film);
}

@fragment
fn fragment_main(input: VertexOutput) -> @location(0) vec4<f32> {
    let surf = evaluate_material(input);
    let capture = surf.capture;
    let blend = surf.blend;
    let is_unlit = surf.is_unlit;
    let is_additive = surf.is_additive;
    let opaque_alpha = surf.opaque_alpha;
    let base_rgba = surf.base_rgba;
    let base = surf.base;
    let tint = surf.tint;
    let metallic = surf.metallic;
    let roughness = surf.roughness;
    let n = surf.n;
    let geom_n = surf.geom_n;
    let coat_n = surf.coat_n;
    let v = surf.v;
    let occlusion = surf.occlusion;
    let emissive = surf.emissive;
    let baked = surf.baked;
    let has_bake = surf.has_bake;
    let obj_lighting = surf.obj_lighting;
    let transmission = surf.transmission;
    if (is_unlit) {
        return vec4<f32>(base_rgba.rgb*view.env_params.y,select(opaque_alpha,base_rgba.a,blend));
    }
    if (is_additive) {
        return vec4<f32>(emissive * view.env_params.y, base_rgba.a);
    }
    cloth_translucency=materials[cur_mat_idx].translucency;
    cloth_sheen=materials[cur_mat_idx].sheen;
    let glossy_coat = top_weight > 0.1 && top_rough < roughness;
    let ray_normal = select(n, coat_n, glossy_coat);
    let ray_roughness = select(roughness, top_rough, glossy_coat);
    let reflected = reflect(-v, ray_normal);
    // A thin coat contributes a narrow peak on top of a broader material.
    // Choose the angular variance of the combined lobe for the planar blur.
    let coat_weight = top_weight;
    let width = sqrt(mix(roughness*roughness,ray_roughness*ray_roughness,
                         coat_weight/(1.+coat_weight)));
    // Primary optics share the HDR binding with planar reflections.
    let mirror = sample_plane(planar_color, objects[cur_obj_idx].planar_receiver_transform,
        objects[cur_obj_idx].planar_receiver_plane, materials[cur_mat_idx].optics.x,
        input.world_position, geom_n, reflected, width);
    let excluded = u32(obj_lighting.z) | (u32(obj_lighting.w) << 16u);
    let lit=shade(input.world_position,input.clip_position.xy,base,metallic,roughness,
        n,geom_n,coat_n,v,occlusion,emissive,baked.rgb,obj_lighting.x,baked.a,
        obj_lighting.y > 0.5,excluded,has_bake,capture,blend,false,mirror,reflected,ray_roughness);
    var radiance = lit * view.env_params.y;
    var coverage = select(opaque_alpha,base_rgba.a,blend);
    if (transmission > 0.) {
        radiance += transmission*through_glass(input,n,v,tint,roughness);
    } else if (capture && materials[cur_mat_idx].optics.x > 0.) {
        // The mirrored view cannot sample a primary-camera projection.
        coverage *= 1. - materials[cur_mat_idx].optics.x * dot(tint,vec3<f32>(0.2126,0.7152,0.0722));
    }
    return vec4<f32>(radiance,coverage);
}

fn store_surface(input: VertexOutput, m: EvaluatedSurface) -> GBufferOutputs {
    var surf: SurfaceGBufferInput;
    surf.base_color = m.base;
    surf.normal = m.n;
    surf.metallic = m.metallic;
    surf.roughness = m.roughness;
    surf.ao = m.occlusion;
    surf.ext_param = m.baked.a;
    surf.receive_shadow = m.obj_lighting.y > 0.5;
    surf.has_bake = m.has_bake;
    surf.mirror_or_field = 0u;
    surf.selective_flag = false;
    surf.custom_data = vec4<f32>(0.0);

    if (m.is_unlit) {
        surf.shading_model = SHADING_MODEL_UNLIT;
        surf.scene_color = vec4<f32>(max(m.base_rgba.rgb * view.env_params.y, vec3<f32>(0.0)), m.opaque_alpha);
        return pack_gbuffer(surf);
    }

    // Compute HDR Emissive + BakedDiffuse directly into MRT 0 SceneColor during BasePass.
    var base_radiance = m.emissive;
    if (m.has_bake) {
        var ao_sc = 1.0;
        if (!m.capture && textureDimensions(screen_ao).x > 1u) {
            let ao_dims = vec2<i32>(textureDimensions(screen_ao)) - 1;
            ao_sc = clamp(textureLoad(screen_ao, clamp(vec2<i32>(input.clip_position.xy), vec2<i32>(0), ao_dims), 0).r, 0.0, 1.0);
        }
        let visibility = min(m.occlusion, ao_sc);
        let n_dot_v = max(dot(m.n, m.v), 0.0001);
        let brdf = select(
            vec2<f32>(1.0, 0.0),
            textureSampleLevel(brdf_lut, ibl_sampler, vec2<f32>(n_dot_v, m.roughness), 0.0).rg,
            view.env_params.z > 0.0,
        );
        let f0 = surface_f0;
        let single = min(f0 * brdf.x + surface_f90 * brdf.y, vec3<f32>(1.0));
        let missing = max(0.0, 1.0 - brdf.x - brdf.y);
        let mean_f = f0 + (1.0 - f0) * (1.0 / 21.0);
        let multiple = single * mean_f * missing / max(vec3<f32>(1.0e-5), 1.0 - mean_f * missing);
        let k_d = max(vec3<f32>(0.0), 1.0 - single - multiple) * (1.0 - m.metallic);
        let response = m.base * k_d + multiple;
        var baked_diff = m.baked.rgb * m.baked.rgb * m.obj_lighting.x * response * mix(1.0, visibility, 0.32);
        if (top_weight > 0.0) {
            let coat_nv = max(dot(m.coat_n, m.v), 0.0);
            baked_diff *= (1.0 - top_weight * coat_fresnel(coat_nv));
        }
        base_radiance += baked_diff;
    }
    if (m.capture && view.reflection.w < 0.0 && view.probe_position.w > 0.0) {
        let tr = capture_fog_transmittance(input.world_position, m.v);
        base_radiance = mix(view.reflection.rgb, base_radiance, tr);
    }
    surf.scene_color = vec4<f32>(max(base_radiance * view.env_params.y, vec3<f32>(0.0)), m.opaque_alpha);

    // Gate planar mirror receiver slot using true vertex geom_n during BasePass.
    if (m.capture) {
        surf.mirror_or_field = select(0u, 1u, view.planar_transform.y < 0.0);
    } else {
        let tr = objects[cur_obj_idx].planar_receiver_transform;
        let plane = objects[cur_obj_idx].planar_receiver_plane;
        if (tr.x > 0.0) {
            let h = abs(dot(vec4<f32>(input.world_position, 1.0), plane));
            if (h <= 0.009 && dot(m.geom_n, plane.xyz) >= 0.95) {
                let slot = u32(objects[cur_obj_idx].flags.w);
                if (slot < 4u) {
                    surf.mirror_or_field = slot + 1u;
                }
            }
        }
    }

    let mat_translucency = materials[cur_mat_idx].translucency;
    let mat_sheen = materials[cur_mat_idx].sheen;
    let horizon = m.baked.a;
    let static_ao = min(m.occlusion, horizon);

    let d_max = max(m.dielectric_f0_rgb.r, max(m.dielectric_f0_rgb.g, m.dielectric_f0_rgb.b));
    let d_min = min(m.dielectric_f0_rgb.r, min(m.dielectric_f0_rgb.g, m.dielectric_f0_rgb.b));
    let scalar_f0 = dot(m.dielectric_f0_rgb, vec3<f32>(1.0 / 3.0));
    let scalar_spec = clamp(scalar_f0 / 0.08, 0.0, 1.0);
    let has_colored_spec = m.has_film
        || retro > 0.001
        || abs(surface_f90.x - 1.0) > 0.005
        || (d_max - d_min) > 0.004
        || d_max > 0.082;
    let has_aniso = anisotropy > 0.001;
    let has_silk = any(silk.rgb > vec3<f32>(0.0));
    let has_cloth = has_silk || mat_sheen > 0.001;
    let has_coat = top_weight > 0.001;
    let has_foliage = mat_translucency > 0.001;

    surf.specular = scalar_spec;

    if (has_aniso) {
        surf.shading_model = SHADING_MODEL_ANISOTROPIC;
        surf.ao = static_ao;
        surf.ext_param = anisotropy;
        surf.selective_flag = has_coat;
        surf.custom_data = vec4<f32>(
            encode_tangent_angle(m.n, fiber_axis),
            top_weight,
            top_rough,
            retro,
        );
    } else if (has_cloth) {
        surf.shading_model = SHADING_MODEL_CLOTH;
        surf.ao = static_ao;
        surf.ext_param = mat_translucency;
        if (has_silk) {
            surf.selective_flag = false;
            surf.custom_data = vec4<f32>(sqrt(clamp(silk.rgb, vec3<f32>(0.0), vec3<f32>(1.0))), silk.a);
        } else {
            surf.selective_flag = true;
            surf.custom_data = vec4<f32>(clamp(mat_sheen, 0.0, 1.0), 0.0, 0.0, 0.0);
        }
    } else if (has_coat && !has_colored_spec) {
        surf.shading_model = SHADING_MODEL_CLEAR_COAT;
        surf.ao = m.occlusion;
        surf.ext_param = top_weight;
        surf.selective_flag = true;
        surf.custom_data = vec4<f32>(top_rough, horizon, oct_pack_unorm(m.coat_n));
    } else if (has_colored_spec) {
        surf.shading_model = SHADING_MODEL_SPECULAR_TINT;
        surf.ao = static_ao;
        surf.specular = surface_f90.x;
        surf.ext_param = retro;
        surf.selective_flag = has_coat;
        surf.custom_data = vec4<f32>(sqrt(clamp(surface_f0, vec3<f32>(0.0), vec3<f32>(1.0))), top_weight);
    } else if (has_foliage) {
        surf.shading_model = SHADING_MODEL_FOLIAGE;
        surf.ao = static_ao;
        surf.ext_param = mat_translucency;
        surf.custom_data = vec4<f32>(horizon, 0.0, 0.0, 0.0);
    } else {
        surf.shading_model = SHADING_MODEL_DEFAULT_LIT;
        surf.ao = m.occlusion;
        surf.ext_param = horizon;
        surf.custom_data = vec4<f32>(0.0);
    }
    return pack_gbuffer(surf);
}

@fragment
fn deferred_main(input: VertexOutput) -> GBufferOutputs {
    return store_surface(input, evaluate_material(input));
}

@vertex
fn screen_main(@builtin(vertex_index) i:u32) -> @builtin(position) vec4<f32> {
    return vec4<f32>(f32((i<<1u)&2u)*2.-1.,f32(i&2u)*2.-1.,0.,1.);
}

@fragment
fn lighting_main(@builtin(position) pixel: vec4<f32>) -> @location(0) vec4<f32> {
    let coord = vec2<i32>(pixel.xy);
    let depth = textureLoad(reflection_depth, coord, 0);
    if (depth >= 1.0) { discard; }

    let c = unpack_gbuffer_c(textureLoad(gb_c, coord, 0));
    if (c.shading_model == SHADING_MODEL_UNLIT) { discard; }

    let capture = view.planar_transform.x < 0.0;
    let lens = capture && view.planar_transform.w > 0.5;
    if (lens && view.planar_transform.z < 0.0 && ((c.mirror_or_field & 1u) != 0u) != (view.planar_transform.y < 0.0)) {
        discard;
    }

    let ab = unpack_gbuffer_ab(textureLoad(gb_a, coord, 0), textureLoad(gb_b, coord, 0));
    let dims = vec2<i32>(textureDimensions(gb_a));
    let ndc = pixel.xy / vec2<f32>(dims) * vec2<f32>(2.0, -2.0) + vec2<f32>(-1.0, 1.0);
    let p = inverse_vp * vec4<f32>(ndc, depth, 1.0);
    let world = p.xyz / p.w;
    let rows = transpose(view.view_projection);
    let v = unit_vector(select(view.eye.xyz - world, -rows[2].xyz, all(rows[3].xyz == vec3<f32>(0.0))))
        * select(1.0, view.planar_transform.y, capture);

    let n = ab.normal;
    let geom_n = reconstruct_geom_normal(reflection_depth, coord, dims, inverse_vp, world, depth, v, n);

    var coat_n = n;
    var surface_ao = ab.ao;
    var horizon = ab.ao;
    let metallic = c.metallic;
    let dielectric_scalar = 0.08 * c.specular;
    surface_f0 = mix(vec3<f32>(dielectric_scalar), ab.base_color, metallic);
    surface_f90 = vec3<f32>(1.0);
    top_weight = 0.0;
    top_rough = 0.08;
    cloth_translucency = 0.0;
    cloth_sheen = 0.0;
    silk = vec4<f32>(0.0);
    fiber_axis = vec3<f32>(1.0, 0.0, 0.0);
    anisotropy = 0.0;
    retro = 0.0;

    if (c.shading_model == SHADING_MODEL_DEFAULT_LIT) {
        // DefaultLit skips GBuffer D entirely (12 B/px read).
        horizon = c.ext_param;
    } else {
        let d = unpack_gbuffer_d(textureLoad(gb_d, coord, 0));
        switch c.shading_model {
            case SHADING_MODEL_CLEAR_COAT: {
                top_weight = c.ext_param;
                top_rough = d.r;
                horizon = d.g;
                coat_n = select(unit_vector(mix(geom_n, n, 0.67)), oct_unpack_unorm(d.ba), c.selective_flag);
            }
            case SHADING_MODEL_CLOTH: {
                cloth_translucency = c.ext_param;
                if (c.selective_flag) {
                    cloth_sheen = d.r;
                } else {
                    silk = vec4<f32>(d.rgb * d.rgb, d.a);
                }
            }
            case SHADING_MODEL_ANISOTROPIC: {
                anisotropy = c.ext_param;
                fiber_axis = decode_tangent_angle(n, d.r);
                if (c.selective_flag) {
                    top_weight = d.g;
                    top_rough = d.b;
                    coat_n = geom_n;
                }
                retro = d.a;
            }
            case SHADING_MODEL_FOLIAGE: {
                cloth_translucency = c.ext_param;
                horizon = d.r;
            }
            case SHADING_MODEL_SPECULAR_TINT: {
                surface_f0 = d.rgb * d.rgb;
                surface_f90 = vec3<f32>(c.specular);
                retro = c.ext_param;
                if (c.selective_flag) {
                    top_weight = d.a;
                    coat_n = geom_n;
                }
            }
            default: {}
        }
    }

    let glossy = top_weight > 0.1 && top_rough < ab.roughness;
    let reflected = reflect(-v, select(n, coat_n, glossy));
    let ray_roughness = select(ab.roughness, top_rough, glossy);

    var mirror = PlanarHit(vec4<f32>(0.0), vec4<f32>(1.0), vec4<f32>(1.0));
    if (!capture && c.mirror_or_field > 0u && c.mirror_or_field <= 4u) {
        let width = sqrt(mix(ab.roughness * ab.roughness, ray_roughness * ray_roughness, top_weight / (1.0 + top_weight)));
        switch (c.mirror_or_field - 1u) {
            case 0u: {
                let rec = planar_receivers[0];
                let pn = select(geom_n, rec.plane.xyz, dot(geom_n, rec.plane.xyz) < 0.95);
                mirror = sample_plane(plane0, rec.transform, rec.plane, 0.0, world, pn, reflected, width);
            }
            case 1u: {
                let rec = planar_receivers[1];
                let pn = select(geom_n, rec.plane.xyz, dot(geom_n, rec.plane.xyz) < 0.95);
                mirror = sample_plane(plane1, rec.transform, rec.plane, 0.0, world, pn, reflected, width);
            }
            case 2u: {
                let rec = planar_receivers[2];
                let pn = select(geom_n, rec.plane.xyz, dot(geom_n, rec.plane.xyz) < 0.95);
                mirror = sample_plane(plane2, rec.transform, rec.plane, 0.0, world, pn, reflected, width);
            }
            default: {
                let rec = planar_receivers[3];
                let pn = select(geom_n, rec.plane.xyz, dot(geom_n, rec.plane.xyz) < 0.95);
                mirror = sample_plane(plane3, rec.transform, rec.plane, 0.0, world, pn, reflected, width);
            }
        }
    }

    let result = shade(
        world, pixel.xy, ab.base_color, metallic, ab.roughness,
        n, geom_n, coat_n, v, surface_ao,
        vec3<f32>(0.0), vec3<f32>(0.0), 0.0, horizon,
        ab.receive_shadow, 0u, ab.has_bake, capture, false, true,
        mirror, reflected, ray_roughness,
    );
    return vec4<f32>(max(result * view.env_params.y, vec3<f32>(0.0)), 0.0);
}
