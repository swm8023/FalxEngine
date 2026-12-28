pub(crate) mod native;
mod reflection;
mod source;
#[cfg(test)]
mod tests;

use self::{
    reflection::{override_key, specialize},
    source::{LinkedShader, normalize, read_source, resolve},
};
use crate::Result;
use falx_runtime::fileloader::{
    assets::MaterialData,
    shader::{
        Binding, BindingKind, DepthRoles, ShaderDependency, ShaderLibrary, ShaderRequest,
        ShaderVariant, Stage, VariantValue,
    },
};
use naga::ScalarKind;
use serde::Deserialize;
use std::{
    collections::{BTreeMap, BTreeSet},
    path::Path,
};

type Sources = BTreeMap<String, Vec<u8>>;
type Values = BTreeMap<String, VariantValue>;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ShaderTarget {
    Web,
    Dx12,
    Vulkan,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Manifest {
    #[serde(default, rename = "uid")]
    _uid: Option<String>,
    name: String,
    source: String,
    #[serde(default)]
    properties: BTreeMap<String, Property>,
    #[serde(default)]
    variants: BTreeMap<String, Dimension>,
    passes: BTreeMap<String, Pass>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Property {
    #[serde(rename = "type")]
    ty: PropertyType,
    binding: String,
    default: Option<toml::Value>,
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
enum PropertyType {
    Color,
    Float,
    Texture2d,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Dimension {
    source: DimensionSource,
    values: Vec<VariantValue>,
    default: VariantValue,
}

#[derive(Clone, Copy, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
enum DimensionSource {
    Material,
    RenderPipeline,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Pass {
    role: String,
    vertex: Option<String>,
    fragment: Option<String>,
    compute: Option<String>,
    cull: Option<String>,
    #[serde(default)]
    depth_write: bool,
    blend: Option<String>,
    #[serde(default)]
    variants: Vec<String>,
    #[serde(default)]
    pipeline_values: BTreeMap<String, Vec<VariantValue>>,
    #[serde(default)]
    keep: Vec<Values>,
}

pub fn material_request(
    root: &Path,
    sources: &Sources,
    material: &MaterialData,
) -> Result<ShaderRequest> {
    let (_, manifest, _) = read_manifest(root, sources, &material.shader)?;
    for (name, expected) in [
        ("base_color", PropertyType::Color),
        ("metallic", PropertyType::Float),
        ("roughness", PropertyType::Float),
    ] {
        if !manifest
            .properties
            .get(name)
            .is_some_and(|property| property.ty == expected)
        {
            return Err(format!(
                "{}: properties.{name} must declare {expected:?} for a PBR material",
                material.shader
            )
            .into());
        }
    }
    if material.base_color_texture.is_some()
        && !manifest
            .properties
            .get("base_color_texture")
            .is_some_and(|property| property.ty == PropertyType::Texture2d)
    {
        return Err(format!(
            "{}: properties.base_color_texture must declare texture2d for this material",
            material.shader
        )
        .into());
    }
    let mut forward = manifest
        .passes
        .values()
        .filter(|pass| pass.role == "forward_opaque");
    let pass = forward.next().ok_or_else(|| {
        format!(
            "{}: material shader requires a forward_opaque pass",
            material.shader
        )
    })?;
    if forward.next().is_some() {
        return Err(format!(
            "{}: material shader has multiple forward_opaque passes",
            material.shader
        )
        .into());
    }
    let _ = pass;
    let mut request = ShaderRequest::new(&material.shader);
    if let Some(dimension) = manifest.variants.get("USE_BASE_COLOR_TEXTURE") {
        let value = VariantValue::Bool(material.base_color_texture.is_some());
        if dimension.source != DimensionSource::Material || !dimension.values.contains(&value) {
            return Err(format!(
                "{}: variants.USE_BASE_COLOR_TEXTURE must allow the material texture state",
                material.shader
            )
            .into());
        }
        request
            .material
            .insert("USE_BASE_COLOR_TEXTURE".into(), value);
    }
    Ok(request)
}

pub fn material_defaults(root: &Path, sources: &Sources, shader: &str) -> Result<MaterialData> {
    let (path, manifest, _) = read_manifest(root, sources, shader)?;
    let property = |name: &str, ty| {
        manifest
            .properties
            .get(name)
            .filter(|property| property.ty == ty)
            .and_then(|property| property.default.as_ref())
            .ok_or_else(|| format!("{path}: properties.{name} requires a default of type {ty:?}"))
    };
    let base_color = property("base_color", PropertyType::Color)?
        .as_array()
        .expect("checked default type");
    let number = |value: &toml::Value| {
        value
            .as_float()
            .or_else(|| value.as_integer().map(|n| n as f64))
            .expect("checked default type") as f32
    };
    Ok(MaterialData {
        shader: shader.into(),
        base_color: std::array::from_fn(|index| number(&base_color[index])),
        metallic: number(property("metallic", PropertyType::Float)?),
        roughness: number(property("roughness", PropertyType::Float)?),
        base_color_texture: None,
    })
}

pub(super) fn builtin_wgsl(root: &Path, stem: &str) -> Result<String> {
    let path = format!("engine/{}", super::builtin_source_file(stem));
    Ok(LinkedShader::load(root, &Sources::new(), &path)?.text)
}

pub fn build_assets(
    root: &Path,
    sources: &Sources,
    requests: &[ShaderRequest],
    target: ShaderTarget,
) -> Result<ShaderLibrary> {
    let mut library = ShaderLibrary::default();
    let mut requests_by_shader = BTreeMap::<&str, Vec<&Values>>::new();
    for request in requests {
        requests_by_shader
            .entry(&request.shader)
            .or_default()
            .push(&request.material);
    }
    for (shader, materials) in requests_by_shader {
        let (path, manifest, manifest_dependency) = read_manifest(root, sources, shader)?;
        let source_path = resolve(&path, &manifest.source)?;
        let linked = LinkedShader::load(root, sources, &source_path)?;
        let (module, _) = linked.validate()?;
        library.dependencies.insert(
            shader.into(),
            std::iter::once(manifest_dependency)
                .chain(linked.dependencies)
                .collect(),
        );
        validate_dimensions(&path, &manifest, &module)?;
        for material in &materials {
            for (name, value) in *material {
                if !manifest.variants.get(name).is_some_and(|dim| {
                    dim.source == DimensionSource::Material && dim.values.contains(value)
                }) {
                    return Err(format!("{path}: invalid material variant {name}={value:?}").into());
                }
            }
        }
        if target == ShaderTarget::Web {
            library.sources.insert(source_path.clone(), linked.text);
        }
        let property_bindings: BTreeMap<_, _> = manifest
            .properties
            .iter()
            .map(|(name, property)| (name.clone(), property.binding.clone()))
            .collect();
        let mut exposed_bindings = BTreeMap::new();
        for (pass_name, pass) in &manifest.passes {
            let pass_path = format!("{path}: passes.{pass_name}");
            let entries = pass.entries(&pass_path)?;
            let variants = pass.values(&pass_path, &manifest.variants, &materials)?;
            for values in variants {
                let constants = pipeline_constants(&manifest.variants, &module, &values);
                let mut reflected = Vec::new();
                let mut bindings = BTreeMap::<(u32, u32), Binding>::new();
                for &(stage, entry) in &entries {
                    let specialized = specialize(&pass_path, &module, stage, entry, &constants)?;
                    for binding in specialized.bindings(&pass_path)? {
                        let key = (binding.group, binding.binding);
                        if let Some(previous) = bindings.get_mut(&key) {
                            if previous.kind != binding.kind
                                || previous.minimum_size != binding.minimum_size
                                || previous.fields != binding.fields
                            {
                                return Err(format!(
                                    "{pass_path}: incompatible binding {}:{} between stages",
                                    binding.group, binding.binding
                                )
                                .into());
                            }
                            previous.stages.extend(binding.stages);
                        } else {
                            bindings.insert(key, binding);
                        }
                    }
                    reflected.push(specialized);
                }
                let bindings: Vec<_> = bindings.into_values().collect();
                for binding in &bindings {
                    exposed_bindings.insert(binding.name.clone(), binding.clone());
                }
                let stages = reflected
                    .into_iter()
                    .map(|stage| {
                        stage.emit(root, &pass_path, &pass.role, &source_path, &bindings, target)
                    })
                    .collect::<Result<Vec<_>>>()?;
                let variant = ShaderVariant {
                    shader: shader.into(),
                    pass: pass_name.clone(),
                    role: pass.role.clone(),
                    values,
                    property_bindings: property_bindings.clone(),
                    bindings,
                    stages,
                    cull: pass.cull.clone().unwrap_or_else(|| "none".into()),
                    depth_write: pass.depth_write,
                    blend: pass.blend.clone().unwrap_or_else(|| "replace".into()),
                };
                if variant.role == "forward_opaque" {
                    validate_forward(&pass_path, &variant)?;
                } else if DepthRoles::classify(&variant.role).is_some()
                    || matches!(variant.role.as_str(), "pre_depth" | "velocity")
                {
                    validate_geometry_pass(&pass_path, &variant)?;
                }
                library.variants.push(variant);
            }
        }
        for (name, property) in &manifest.properties {
            property.validate_binding(&format!("{path}: properties.{name}"), &exposed_bindings)?;
        }
    }
    Ok(library)
}

fn validate_forward(path: &str, variant: &ShaderVariant) -> Result<()> {
    let error = |why| format!("{path}: ForwardPbr {why}");
    if variant.blend != "replace"
        || variant.values.iter().any(|(name, value)| {
            !matches!(
                name.as_str(),
                "USE_BASE_COLOR_TEXTURE" | "USE_ALPHA_MASK" | "USE_PLANAR_CLIP"
            ) || !matches!(value, VariantValue::Bool(_))
        })
    {
        return Err(error(
            "requires opaque blending and supports only USE_BASE_COLOR_TEXTURE / USE_ALPHA_MASK / USE_PLANAR_CLIP boolean variants",
        )
        .into());
    }
    let vertex = variant
        .stages
        .iter()
        .find(|stage| stage.kind == Stage::Vertex)
        .ok_or_else(|| error("requires a vertex stage"))?;
    if !variant
        .stages
        .iter()
        .any(|stage| stage.kind == Stage::Fragment)
    {
        return Err(error("requires a fragment stage").into());
    }
    let mesh_types_v2 = [
        "vec3<f32>",
        "vec3<f32>",
        "vec4<f32>",
        "vec2<f32>",
        "vec2<f32>",
        "vec4<f32>",
        "vec4<f32>",
    ];
    let mesh_types_legacy = ["vec3<f32>", "vec3<f32>", "vec2<f32>"];
    let matches_input = |table: &[&str], input: &falx_runtime::fileloader::shader::EntryInput| {
        if input.location == 7 {
            input.ty == "vec2<u32>"
        } else {
            table.get(input.location as usize).copied() == Some(input.ty.as_str())
        }
    };
    let matches_v2 = vertex.inputs.iter().all(|input| matches_input(&mesh_types_v2, input));
    let matches_legacy = vertex
        .inputs
        .iter()
        .all(|input| matches_input(&mesh_types_legacy, input));
    if !matches_v2 && !matches_legacy {
        return Err(format!("{path}: ForwardPbr has unsupported vertex inputs").into());
    }
    let uses_storage_materials = variant.bindings.iter().any(|b| {
        b.group == 1
            && b.name == "materials"
            && b.kind == BindingKind::Storage { read_only: true }
    });
    let uses_storage_objects = variant.bindings.iter().any(|b| {
        b.group == 2
            && b.name == "objects"
            && b.kind == BindingKind::Storage { read_only: true }
    });
    let has_draw_ids = vertex
        .inputs
        .iter()
        .any(|input| input.location == 7 && input.ty == "vec2<u32>");
    if (uses_storage_materials || uses_storage_objects) && !has_draw_ids {
        return Err(format!(
            "{path}: ForwardPbr storage ABI requires @location(7) draw_ids: vec2<u32> vertex input"
        )
        .into());
    }
    if uses_storage_materials != uses_storage_objects
        && variant.bindings.iter().any(|b| b.group == 1)
        && variant.bindings.iter().any(|b| b.group == 2)
    {
        return Err(format!(
            "{path}: ForwardPbr cannot mix storage @group(1)/@group(2) with legacy uniform @group(1)/@group(2)"
        )
        .into());
    }
    for binding in &variant.bindings {
        let invalid = || {
            format!(
                "{path}: unsupported ForwardPbr binding {}:{} {}",
                binding.group, binding.binding, binding.name
            )
        };
        let expected_group = match binding.name.as_str() {
            "view"
            | "shadow_map"
            | "shadow_sampler"
            | "irradiance_map"
            | "prefilter_map"
            | "brdf_lut"
            | "ibl_sampler"
            | "screen_ao"
            | "reflection_depth"
            | "reflection_velocity"
            | "reflection_history" | "light_tiles" | "irradiance_volume" => 0,
            "material"
            | "materials"
            | "base_color_texture"
            | "normal_texture"
            | "mr_texture"
            | "occlusion_texture"
            | "emissive_texture"
            | "detail_texture"
            | "base_color_sampler" => 1,
            name if variant.property_bindings.get("base_color_texture").map(String::as_str)
                == Some(name) =>
            {
                1
            }
            "object" | "objects" | "lightmap" | "planar_color" => 2,
            _ if matches!(binding.kind, BindingKind::Uniform) => 1,
            _ => return Err(invalid().into()),
        };
        if binding.group != expected_group {
            return Err(format!(
                "{path}: binding '{}' is in @group({}) but ForwardPbr requires @group({expected_group}) \
                 (legacy single-@group(0) layout is unsupported; place Pass/View in @group(0), Material in @group(1), Object/lightmap/planar_color in @group(2))",
                binding.name, binding.group
            )
            .into());
        }
        if binding.group == 0 {
            let expected_binding = falx_runtime::fileloader::shader::CANONICAL_FORWARD_GROUP0
                .iter()
                .find(|s| s.name == binding.name)
                .map(|s| s.binding);
            if expected_binding != Some(binding.binding) {
                return Err(format!(
                    "{path}: ForwardPbr @group(0) binding '{}' must use canonical @binding({})",
                    binding.name,
                    expected_binding.unwrap_or(0)
                )
                .into());
            }
        }
        if matches!(binding.name.as_str(), "object" | "objects") && binding.binding != 0 {
            return Err(format!(
                "{path}: {} must be at @group(2) @binding(0)",
                binding.name
            )
            .into());
        }
        if binding.name == "materials" && binding.binding != 0 {
            return Err(format!("{path}: materials storage buffer must be at @group(1) @binding(0)").into());
        }
        match binding.kind {
            BindingKind::Storage { read_only: true }
                if matches!(binding.name.as_str(), "light_tiles" | "irradiance_volume") => {}
            BindingKind::Storage { read_only: true }
                if matches!(binding.name.as_str(), "materials" | "objects") =>
            {
                if !binding
                    .minimum_size
                    .is_some_and(|size| (1..=2048).contains(&size))
                {
                    return Err(invalid().into());
                }
                validate_forward_buffer_fields(path, variant, binding)?;
            }
            BindingKind::Sampler | BindingKind::ComparisonSampler => {}
            BindingKind::DepthTexture2D
                if matches!(binding.name.as_str(), "shadow_map" | "reflection_depth") => {}
            BindingKind::TextureCube
                if matches!(binding.name.as_str(), "irradiance_map" | "prefilter_map") => {}
            BindingKind::Texture2D
                if variant.property_bindings.get("base_color_texture") == Some(&binding.name)
                    || matches!(
                        binding.name.as_str(),
                        "base_color_texture"
                            | "normal_texture"
                            | "mr_texture"
                            | "occlusion_texture"
                            | "emissive_texture"
                            | "detail_texture"
                            | "reflection_history"
                            | "planar_color"
                            | "reflection_velocity"
                            | "screen_ao"
                            | "lightmap"
                            | "brdf_lut"
                    ) => {}
            BindingKind::Uniform => {
                let limit = if binding.name == "view" {
                    falx_runtime::render::pbr::VIEW_UNIFORM_BYTES as u32
                } else {
                    2048
                };
                if !binding
                    .minimum_size
                    .is_some_and(|size| (1..=limit).contains(&size))
                {
                    return Err(invalid().into());
                }
                validate_forward_buffer_fields(path, variant, binding)?;
            }
            _ => return Err(invalid().into()),
        }
    }
    Ok(())
}

fn validate_forward_buffer_fields(
    path: &str,
    variant: &ShaderVariant,
    binding: &Binding,
) -> Result<()> {
    for field in &binding.fields {
        let ok = match binding.name.as_str() {
            "view" if field.name == "baked_occlusion" => {
                field.offset == 3136 && field.ty == "vec4<u32>"
            }
            "view" if field.name == "baked_occluders" => {
                field.offset == 3152 && field.ty == "array<BakedLightOccluder, 4>"
            }
            "view" => {
                matches!(
                    (field.name.as_str(), field.ty.as_str()),
                    ("view_projection", "mat4x4<f32>")
                        | ("shadow_view_projection", "mat4x4<f32>")
                        | ("eye", "vec4<f32>")
                        | ("light_direction", "vec4<f32>")
                        | ("light_color", "vec4<f32>")
                        | ("shadow_params", "vec4<f32>")
                        | ("ibl_ambient", "vec4<f32>")
                        | ("env_params", "vec4<f32>")
                        | (
                            "probe_position" | "probe_min" | "probe_max" | "reflection",
                            "vec4<f32>"
                        )
                        | ("planar_plane" | "planar_transform", "vec4<f32>")
                ) || matches!(field.name.as_str(), "lights" | "areas" | "planar_receivers")
            }
            "object" | "objects" => {
                matches!(
                    (field.name.as_str(), field.ty.as_str()),
                    ("model" | "normal_to_world" | "previous_model", "mat4x4<f32>")
                        | ("model_rows" | "normal_meta" | "prev_model_rows", "array<vec4<f32>, 3>")
                        | ("custom_data", "array<vec4<f32>, 2>")
                        | (
                            "lightmap_uv"
                                | "lighting"
                                | "flags"
                                | "planar_receiver_plane"
                                | "planar_receiver_transform",
                            "vec4<f32>"
                        )
                )
            }
            name => {
                let reflected = format!("{name}.{}", field.name);
                matches!(
                    (field.name.as_str(), field.ty.as_str()),
                    ("pbr_data", "array<vec4<f32>, 6>")
                        | ("map_uv", "array<vec4<f32>, 36>")
                        | ("base_color", "vec4<f32>")
                        | ("emissive_factor", "vec4<f32>")
                        | ("metallic", "f32")
                        | ("roughness", "f32")
                        | ("normal_scale", "f32")
                        | ("occlusion_strength", "f32")
                        | ("alpha_cutoff", "f32")
                        | ("texture_flags", "u32")
                        | ("pad0", "f32")
                        | ("pad1", "f32")
                        | ("sheen", "f32")
                        | ("translucency", "f32")
                        | (
                            "uv_transform" | "layers" | "detail" | "optics" | "lens",
                            "vec4<f32>"
                        )
                ) || [
                    ("base_color", "vec4<f32>"),
                    ("metallic", "f32"),
                    ("roughness", "f32"),
                ]
                .into_iter()
                .any(|(property, ty)| {
                    variant.property_bindings.get(property) == Some(&reflected) && field.ty == ty
                })
            }
        };
        if !ok {
            return Err(format!(
                "{path}: ForwardPbr does not supply buffer field {}.{} of type {}",
                binding.name, field.name, field.ty
            )
            .into());
        }
    }
    Ok(())
}

fn validate_geometry_pass(path: &str, variant: &ShaderVariant) -> Result<()> {
    let depth_role = DepthRoles::classify(&variant.role);
    let disallow_group1 = matches!(depth_role, Some((_, false)));
    let mut uses_storage = false;
    for binding in &variant.bindings {
        let expected_group = match binding.name.as_str() {
            "shadow" | "geometry" | "view" => 0,
            "planar_geometry" if matches!(depth_role, Some((DepthRoles::PLANAR, _))) => 0,
            "surface" | "material" | "materials" | "albedo" | "base_color_texture"
            | "linear_sampler" | "base_color_sampler" => 1,
            "object" | "objects" | "instance" => 2,
            _ => {
                return Err(format!(
                    "{path}: unsupported {} binding {}:{} {}",
                    variant.role, binding.group, binding.binding, binding.name
                )
                .into());
            }
        };
        if binding.group != expected_group {
            return Err(format!(
                "{path}: {} binding '{}' is in @group({}) but requires @group({expected_group})",
                variant.role, binding.name, binding.group
            )
            .into());
        }
        if disallow_group1 && binding.group == 1 {
            return Err(format!(
                "{path}: opaque role '{}' must not declare @group(1) bindings ('{}')",
                variant.role, binding.name
            )
            .into());
        }
        if matches!(binding.name.as_str(), "object" | "objects" | "instance")
            && binding.binding != 0
        {
            return Err(format!(
                "{path}: {} object buffer must be at @group(2) @binding(0)",
                variant.role
            )
            .into());
        }
        if binding.name == "materials" {
            if binding.binding != 0 || binding.kind != (BindingKind::Storage { read_only: true }) {
                return Err(format!(
                    "{path}: {} materials must be read-only storage at @group(1) @binding(0)",
                    variant.role
                )
                .into());
            }
            uses_storage = true;
        }
        if binding.name == "objects" {
            if binding.kind != (BindingKind::Storage { read_only: true }) {
                return Err(format!(
                    "{path}: {} objects must be read-only storage at @group(2) @binding(0)",
                    variant.role
                )
                .into());
            }
            uses_storage = true;
        }
    }
    if uses_storage {
        let vertex = variant
            .stages
            .iter()
            .find(|stage| stage.kind == Stage::Vertex)
            .ok_or_else(|| format!("{path}: {} requires a vertex stage", variant.role))?;
        if !vertex
            .inputs
            .iter()
            .any(|input| input.location == 7 && input.ty == "vec2<u32>")
        {
            return Err(format!(
                "{path}: {} storage ABI requires @location(7) draw_ids: vec2<u32> vertex input",
                variant.role
            )
            .into());
        }
    }
    Ok(())
}

fn read_manifest(
    root: &Path,
    sources: &Sources,
    shader: &str,
) -> Result<(String, Manifest, ShaderDependency)> {
    let logical = normalize(shader.trim_start_matches('/'))?;
    let path = if sources.contains_key(&logical) || logical.starts_with("engine/") {
        logical
    } else {
        format!("engine/{logical}")
    };
    let text = read_source(root, sources, &path)?;
    let manifest: Manifest = toml::from_str(&text).map_err(|error| format!("{path}: {error}"))?;
    if manifest.name.trim().is_empty() || manifest.passes.is_empty() {
        return Err(format!("{path}: shader name and at least one pass are required").into());
    }
    for (name, property) in &manifest.properties {
        property.validate_default(&format!("{path}: properties.{name}"))?;
    }
    let dependency = ShaderDependency::new(&path, text.as_bytes());
    Ok((path, manifest, dependency))
}

impl Property {
    fn validate_default(&self, path: &str) -> Result<()> {
        let number = |value: &toml::Value| {
            value
                .as_float()
                .or_else(|| value.as_integer().map(|n| n as f64))
                .is_some_and(|value| value.is_finite())
        };
        let valid = match (self.ty, &self.default) {
            (PropertyType::Color, Some(value)) => value
                .as_array()
                .is_some_and(|values| values.len() == 4 && values.iter().all(number)),
            (PropertyType::Float, Some(value)) => number(value),
            (PropertyType::Texture2d, None) => true,
            _ => false,
        };
        if !valid || self.binding.trim().is_empty() {
            return Err(format!(
                "{path}: invalid default or missing binding for {:?}",
                self.ty
            )
            .into());
        }
        Ok(())
    }

    fn validate_binding(&self, path: &str, bindings: &BTreeMap<String, Binding>) -> Result<()> {
        let valid = match self.ty {
            PropertyType::Texture2d => bindings
                .get(&self.binding)
                .is_some_and(|b| b.kind == BindingKind::Texture2D),
            PropertyType::Color | PropertyType::Float => {
                let expected = if self.ty == PropertyType::Color {
                    "vec4<f32>"
                } else {
                    "f32"
                };
                self.binding
                    .split_once('.')
                    .and_then(|(variable, member)| {
                        bindings
                            .get(variable)
                            .filter(|b| {
                                matches!(
                                    b.kind,
                                    BindingKind::Uniform | BindingKind::Storage { read_only: true }
                                )
                            })
                            .map(|binding| (binding, member))
                    })
                    .is_some_and(|(binding, member)| {
                        binding
                            .fields
                            .iter()
                            .any(|f| f.name == member && f.ty == expected)
                    })
            }
        };
        if !valid {
            return Err(format!(
                "{path}: reflected binding {} is missing or incompatible with {:?}",
                self.binding, self.ty
            )
            .into());
        }
        Ok(())
    }
}

impl Pass {
    fn entries(&self, path: &str) -> Result<Vec<(Stage, &str)>> {
        if self.role.trim().is_empty()
            || !matches!(
                self.cull.as_deref().unwrap_or("none"),
                "none" | "back" | "front"
            )
            || !matches!(
                self.blend.as_deref().unwrap_or("replace"),
                "replace" | "alpha"
            )
        {
            return Err(format!("{path}: invalid role, cull mode, or blending mode").into());
        }
        match (&self.vertex, &self.fragment, &self.compute) {
            (Some(vertex), Some(fragment), None) => {
                Ok(vec![(Stage::Vertex, vertex), (Stage::Fragment, fragment)])
            }
            (Some(vertex), None, None) => Ok(vec![(Stage::Vertex, vertex)]),
            (None, None, Some(compute)) => Ok(vec![(Stage::Compute, compute)]),
            _ => Err(
                format!("{path}: declare vertex(+optional fragment) or one compute entry").into(),
            ),
        }
    }

    fn values(
        &self,
        path: &str,
        dimensions: &BTreeMap<String, Dimension>,
        materials: &[&Values],
    ) -> Result<BTreeSet<Values>> {
        let names: BTreeSet<_> = self.variants.iter().collect();
        if names.len() != self.variants.len()
            || names.iter().any(|name| !dimensions.contains_key(*name))
        {
            return Err(format!("{path}: unknown or duplicate variant dimension").into());
        }
        for (name, allowed) in &self.pipeline_values {
            if !names.contains(name)
                || allowed.is_empty()
                || !dimensions.get(name).is_some_and(|dim| {
                    dim.source == DimensionSource::RenderPipeline
                        && allowed.iter().all(|value| dim.values.contains(value))
                })
            {
                return Err(format!("{path}: invalid pipeline_values.{name}").into());
            }
        }
        let mut values: BTreeSet<_> = materials
            .iter()
            .map(|material| {
                self.variants
                    .iter()
                    .filter(|&name| dimensions[name].source == DimensionSource::Material)
                    .map(|name| {
                        (
                            name.clone(),
                            material
                                .get(name)
                                .unwrap_or(&dimensions[name].default)
                                .clone(),
                        )
                    })
                    .collect::<Values>()
            })
            .collect();
        for name in &self.variants {
            let dimension = &dimensions[name];
            if dimension.source == DimensionSource::RenderPipeline {
                let allowed = self.pipeline_values.get(name).unwrap_or(&dimension.values);
                if values.len().saturating_mul(allowed.len()) > 1024 {
                    return Err(format!("{path}: more than 1024 shader variants").into());
                }
                values = values
                    .into_iter()
                    .flat_map(|base| {
                        allowed.iter().map(move |value| {
                            let mut next = base.clone();
                            next.insert(name.clone(), value.clone());
                            next
                        })
                    })
                    .collect();
            }
        }
        for required in &self.keep {
            if required.len() != names.len()
                || names.iter().any(|name| {
                    !required.get(*name).is_some_and(|value| {
                        self.pipeline_values
                            .get(*name)
                            .unwrap_or(&dimensions[*name].values)
                            .contains(value)
                    })
                })
            {
                return Err(format!(
                    "{path}: keep must name one legal value for every pass dimension"
                )
                .into());
            }
            values.insert(required.clone());
        }
        if values.len() > 1024 {
            return Err(format!("{path}: more than 1024 shader variants").into());
        }
        Ok(values)
    }
}

fn validate_dimensions(path: &str, manifest: &Manifest, module: &naga::Module) -> Result<()> {
    for (name, dim) in &manifest.variants {
        let shader = module
            .overrides
            .iter()
            .map(|(_, value)| value)
            .find(|value| value.name.as_ref() == Some(name))
            .ok_or_else(|| format!("{path}: variants.{name}: WGSL override is missing"))?;
        let naga::TypeInner::Scalar(scalar) = module.types[shader.ty].inner else {
            return Err(format!("{path}: variants.{name}: WGSL override must be scalar").into());
        };
        let value_matches = |value: &VariantValue| match value {
            VariantValue::Bool(_) => scalar.kind == ScalarKind::Bool,
            VariantValue::Int(value) => {
                scalar.kind == ScalarKind::Sint || scalar.kind == ScalarKind::Uint && *value >= 0
            }
            VariantValue::Enum(value) => {
                !value.is_empty() && matches!(scalar.kind, ScalarKind::Sint | ScalarKind::Uint)
            }
        };
        let unique: BTreeSet<_> = dim.values.iter().collect();
        if !dim.values.contains(&dim.default)
            || unique.len() != dim.values.len()
            || !dim.values.iter().all(value_matches)
            || dim
                .values
                .iter()
                .any(|value| std::mem::discriminant(value) != std::mem::discriminant(&dim.default))
        {
            return Err(format!(
                "{path}: variants.{name}: invalid, repeated or mismatched values for WGSL override"
            )
            .into());
        }
    }
    Ok(())
}

fn pipeline_constants(
    dimensions: &BTreeMap<String, Dimension>,
    module: &naga::Module,
    values: &Values,
) -> BTreeMap<String, f64> {
    module
        .overrides
        .iter()
        .filter_map(|(_, shader)| {
            let name = shader.name.as_ref()?;
            let dim = dimensions.get(name)?;
            let value = values.get(name).unwrap_or(&dim.default);
            let value = match value {
                VariantValue::Bool(value) => f64::from(u8::from(*value)),
                VariantValue::Int(value) => f64::from(*value),
                VariantValue::Enum(_) => dim
                    .values
                    .iter()
                    .position(|item| item == value)
                    .expect("validated enum value") as f64,
            };
            Some((override_key(shader), value))
        })
        .collect()
}
