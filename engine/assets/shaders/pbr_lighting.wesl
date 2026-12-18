const PI: f32 = 3.14159265;

public fn unit_vector(v: vec3<f32>) -> vec3<f32> {
    return v * inverseSqrt(max(dot(v, v), 0.00000001));
}

public fn schlick_weight(cosine: f32) -> f32 {
    let x = 1.0 - clamp(cosine, 0.0, 1.0);
    let x2 = x * x;
    return x2 * x2 * x;
}

public fn fresnel_schlick_roughness(cos_theta: f32, f0: vec3<f32>, roughness: f32) -> vec3<f32> {
    return f0 + (max(vec3<f32>(1.0 - roughness), f0) - f0) * schlick_weight(cos_theta);
}

public fn direct_lighting(
    base: vec3<f32>, metallic: f32, roughness: f32,
    normal: vec3<f32>, view_dir: vec3<f32>, light_dir: vec3<f32>,
    light: vec3<f32>,
) -> vec3<f32> {
    return direct_weighted(base, metallic, roughness, normal, view_dir, light_dir, light, 1.0);
}

public fn direct_weighted(
    base: vec3<f32>, metallic: f32, roughness: f32,
    normal: vec3<f32>, view_dir: vec3<f32>, light_dir: vec3<f32>,
    light: vec3<f32>, diffuse_weight: f32,
) -> vec3<f32> {
    return direct_dielectric(base, metallic, roughness, normal, view_dir, light_dir, light, diffuse_weight, 0.04);
}

public fn direct_dielectric(
    base: vec3<f32>, metallic: f32, roughness: f32,
    normal: vec3<f32>, view_dir: vec3<f32>, light_dir: vec3<f32>,
    light: vec3<f32>, diffuse_weight: f32, reflectance: f32,
) -> vec3<f32> {
    let half_dir = unit_vector(view_dir + light_dir);
    let f0 = mix(vec3<f32>(reflectance), base, metallic);
    let fresnel = f0 + (1.0 - f0) * schlick_weight(dot(view_dir, half_dir));
    let alpha = max(roughness, 0.045) * max(roughness, 0.045);
    return direct_ggx(base, metallic, alpha * alpha, normal, view_dir, light_dir, half_dir,
                      light, diffuse_weight, fresnel);
}

// Finite emitters broaden alpha^2 directly. Coated surfaces also share
// the half vector and the angular term of Schlick across both layers.
public fn direct_ggx(
    base: vec3<f32>, metallic: f32, alpha_squared: f32, normal: vec3<f32>,
    view_dir: vec3<f32>, light_dir: vec3<f32>, half_dir: vec3<f32>,
    light: vec3<f32>, diffuse_weight: f32, fresnel: vec3<f32>,
) -> vec3<f32> {
    let no_l = max(dot(normal, light_dir), 0.0);
    let no_v = max(dot(normal, view_dir), 0.0001);
    let no_h = max(dot(normal, half_dir), 0.0);

    let d = no_h * no_h * (alpha_squared - 1.0) + 1.0;
    let distribution = alpha_squared / max(PI * d * d, 0.00000001);
    let visibility_v = no_l * sqrt(no_v * no_v * (1.0 - alpha_squared) + alpha_squared);
    let visibility_l = no_v * sqrt(no_l * no_l * (1.0 - alpha_squared) + alpha_squared);
    let visibility = 0.5 / max(visibility_v + visibility_l, 0.0001);

    let diffuse = (1.0 - fresnel) * (1.0 - metallic) * base / PI;
    let specular = distribution * visibility * fresnel;
    return (diffuse * diffuse_weight + specular) * light * no_l;
}

public fn aces_filmic(x: vec3<f32>) -> vec3<f32> {
    let a = 2.51;
    let b = 0.03;
    let c = 2.43;
    let d = 0.59;
    let e = 0.14;
    return clamp((x * (a * x + b)) / (x * (c * x + d) + e), vec3<f32>(0.0), vec3<f32>(1.0));
}

// UV transform rows are packed by material_maps::uniform. All silhouette passes
// must select the same raw UV channel before object lightmap scale/bias.
public fn map_coord(a:vec4<f32>, b:vec4<f32>, uv:vec2<f32>, uv1:vec2<f32>, extra:vec4<f32>) -> vec2<f32> {
    let st = select(select(uv,uv1,a.w==1.),select(extra.xy,extra.zw,a.w==3.),a.w>=2.);
    return vec2<f32>(dot(a.xy,st)+a.z,dot(b.xy,st)+b.z);
}

public fn wrap_coord(st:vec2<f32>, code:f32, size:vec2<f32>) -> vec2<f32> {
    if (code==0.) { return st; }
    let flags=vec2<u32>(u32(code)&3u,(u32(code)>>2u)&3u);
    let mirror=1.-abs(fract(st*0.5)*2.-1.);
    let edge=0.5/size;
    return select(st,clamp(select(st,mirror,flags==vec2<u32>(2u)),edge,1.-edge),flags!=vec2<u32>(0u));
}

// material_maps::uniform packs glTF sampler modes in the high bits of code.
// Compute gradients before wrapping. Return the chosen level and nearest flag.
public fn map_filter(st:vec2<f32>, code:u32, size:vec2<u32>) -> vec2<f32> {
    let pixel = st * vec2<f32>(size);
    let dx = dpdx(pixel);
    let dy = dpdy(pixel);
    let footprint = max(dot(dx,dx),dot(dy,dy));
    let nearest = (code & select(16u,32u,footprint>1.)) != 0u;
    let lod = select(0.5*log2(max(1.,footprint)),0.,(code&64u)!=0u);
    return vec2<f32>(select(lod,round(lod),(code&128u)!=0u),select(0.,1.,nearest));
}

public fn map_filter_grad(ddx:vec2<f32>, ddy:vec2<f32>, code:u32, size:vec2<u32>) -> vec2<f32> {
    let sz = vec2<f32>(size);
    let dx = ddx * sz;
    let dy = ddy * sz;
    let footprint = max(dot(dx,dx),dot(dy,dy));
    let nearest = (code & select(16u,32u,footprint>1.)) != 0u;
    let lod = select(0.5*log2(max(1.,footprint)),0.,(code&64u)!=0u);
    return vec2<f32>(select(lod,round(lod),(code&128u)!=0u),select(0.,1.,nearest));
}

fn map_level(tex:texture_2d<f32>, smp:sampler, st:vec2<f32>, code:f32, level:u32, point:bool) -> vec4<f32> {
    let size = vec2<f32>(textureDimensions(tex,level));
    let p = wrap_coord(st,code,size);
    if (point) { return textureLoad(tex,vec2<i32>(floor(fract(p)*size)),i32(level)); }
    return textureSampleLevel(tex,smp,p,f32(level));
}

public fn sample_map(tex:texture_2d<f32>, smp:sampler, st:vec2<f32>, code:f32) -> vec4<f32> {
    if (code==0.) { return textureSample(tex,smp,st); }
    let sampling = map_filter(st,u32(code),textureDimensions(tex));
    let lod = min(sampling.x,f32(textureNumLevels(tex)-1u));
    let value = map_level(tex,smp,st,code,u32(lod),sampling.y>0.);
    if (fract(lod)==0.) { return value; }
    return mix(value,map_level(tex,smp,st,code,u32(lod)+1u,sampling.y>0.),fract(lod));
}

public fn sample_map_grad(
    tex:texture_2d<f32>, smp:sampler, st:vec2<f32>, ddx:vec2<f32>, ddy:vec2<f32>, code:f32
) -> vec4<f32> {
    if (code==0.) { return textureSampleGrad(tex,smp,st,ddx,ddy); }
    let sampling = map_filter_grad(ddx,ddy,u32(code),textureDimensions(tex));
    let lod = min(sampling.x,f32(textureNumLevels(tex)-1u));
    let value = map_level(tex,smp,st,code,u32(lod),sampling.y>0.);
    if (fract(lod)==0.) { return value; }
    return mix(value,map_level(tex,smp,st,code,u32(lod)+1u,sampling.y>0.),fract(lod));
}
