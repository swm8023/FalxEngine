use super::MAX_ENTRY;
use crate::foundation::{Error, Result, binary::content_version, ensure};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashSet};

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[serde(untagged)]
pub enum VariantValue {
    Bool(bool),
    Int(i32),
    Enum(String),
}

#[derive(Clone, Debug)]
pub struct ShaderRequest {
    pub shader: String,
    pub material: BTreeMap<String, VariantValue>,
}

impl ShaderRequest {
    pub fn new(shader: impl Into<String>) -> Self {
        Self {
            shader: shader.into(),
            material: BTreeMap::new(),
        }
    }
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq, Hash)]
#[serde(rename_all = "snake_case")]
pub enum Stage {
    Vertex,
    Fragment,
    Compute,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq, Hash)]
#[serde(rename_all = "snake_case")]
pub enum BindingKind {
    Uniform,
    Storage { read_only: bool },
    Texture2D,
    Texture3D,
    TextureCube,
    DepthTexture2D,
    Sampler,
    ComparisonSampler,
}

/// Canonical geometry pass family governing `@group(0)` layout and storage ABI defaults.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum CanonicalPassKind {
    Forward,
    Deferred,
    Shadow,
    PrePass,
}

/// Depth-producing passes specialize Alpha Test by entry point. This also keeps
/// masked resources out of the WebGPU opaque interface before specialization.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DepthRoles {
    pub opaque: &'static str,
    pub mask: &'static str,
}

impl DepthRoles {
    pub const SHADOW: Self = Self {
        opaque: "shadow_depth",
        mask: "shadow_mask",
    };
    pub const PRE_DEPTH: Self = Self {
        opaque: "pre_depth_opaque",
        mask: "pre_depth_mask",
    };
    pub const PLANAR: Self = Self {
        opaque: "pre_depth_planar_opaque",
        mask: "pre_depth_planar_mask",
    };
    pub const VELOCITY: Self = Self {
        opaque: "velocity_opaque",
        mask: "velocity_mask",
    };

    pub fn select(self, alpha_test: bool) -> &'static str {
        if alpha_test { self.mask } else { self.opaque }
    }

    pub fn classify(role: &str) -> Option<(Self, bool)> {
        [Self::SHADOW, Self::PRE_DEPTH, Self::PLANAR, Self::VELOCITY]
            .into_iter()
            .find(|pair| pair.opaque == role || pair.mask == role)
            .map(|pair| (pair, role == pair.mask))
    }
}

/// Material binding protocol detected from a geometry shader variant's reflected `@group(1)`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum MaterialAbi {
    /// No `@group(1)` bindings used (e.g. `shadow_depth`, `pre_depth_opaque`, `velocity_opaque`).
    None,
    /// Persistent `MaterialStorageBuffer` + canonical Forward PBR textures/sampler/`layer_texels`.
    StorageForward,
    /// Persistent `MaterialStorageBuffer` + canonical cutout albedo/sampler.
    StorageCutout,
    /// External custom shader using legacy per-material `@group(1) var<uniform> material`.
    LegacyUniform,
}

/// Object binding protocol detected from a geometry shader variant's reflected `@group(2)`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ObjectAbi {
    /// Persistent per-view `SceneObjectBuffer` + `lightmap` + `planar_color` (Vertex Slot 1 indexing).
    StorageForward,
    /// Persistent per-view `SceneObjectBuffer` + `lightmap` (GBuffer BasePass; no mirror read).
    StorageDeferred,
    /// Persistent per-view `SceneObjectBuffer` only (Vertex Slot 1 indexing).
    StorageMinimal,
    /// External custom shader using legacy dynamic-offset `@group(2) var<uniform> object`.
    LegacyUniform,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct CanonicalBindingSpec {
    pub binding: u32,
    pub name: &'static str,
    pub kind: BindingKind,
    pub vertex: bool,
    pub fragment: bool,
    pub has_dynamic_offset: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct EffectiveBinding {
    pub binding: u32,
    pub name: String,
    pub kind: BindingKind,
    pub vertex: bool,
    pub fragment: bool,
    pub compute: bool,
    pub has_dynamic_offset: bool,
}

impl From<CanonicalBindingSpec> for EffectiveBinding {
    fn from(spec: CanonicalBindingSpec) -> Self {
        Self {
            binding: spec.binding,
            name: spec.name.to_owned(),
            kind: spec.kind,
            vertex: spec.vertex,
            fragment: spec.fragment,
            compute: false,
            has_dynamic_offset: spec.has_dynamic_offset,
        }
    }
}

pub const CANONICAL_FORWARD_GROUP0: &[CanonicalBindingSpec] = &[
    CanonicalBindingSpec {
        binding: 0,
        name: "view",
        kind: BindingKind::Uniform,
        vertex: true,
        fragment: true,
        has_dynamic_offset: false,
    },
    CanonicalBindingSpec {
        binding: 1,
        name: "shadow_map",
        kind: BindingKind::DepthTexture2D,
        vertex: false,
        fragment: true,
        has_dynamic_offset: false,
    },
    CanonicalBindingSpec {
        binding: 2,
        name: "shadow_sampler",
        kind: BindingKind::ComparisonSampler,
        vertex: false,
        fragment: true,
        has_dynamic_offset: false,
    },
    CanonicalBindingSpec {
        binding: 3,
        name: "irradiance_map",
        kind: BindingKind::TextureCube,
        vertex: false,
        fragment: true,
        has_dynamic_offset: false,
    },
    CanonicalBindingSpec {
        binding: 4,
        name: "prefilter_map",
        kind: BindingKind::TextureCube,
        vertex: false,
        fragment: true,
        has_dynamic_offset: false,
    },
    CanonicalBindingSpec {
        binding: 5,
        name: "brdf_lut",
        kind: BindingKind::Texture2D,
        vertex: false,
        fragment: true,
        has_dynamic_offset: false,
    },
    CanonicalBindingSpec {
        binding: 6,
        name: "ibl_sampler",
        kind: BindingKind::Sampler,
        vertex: false,
        fragment: true,
        has_dynamic_offset: false,
    },
    CanonicalBindingSpec {
        binding: 7,
        name: "screen_ao",
        kind: BindingKind::Texture2D,
        vertex: false,
        fragment: true,
        has_dynamic_offset: false,
    },
    CanonicalBindingSpec {
        binding: 8,
        name: "reflection_depth",
        kind: BindingKind::DepthTexture2D,
        vertex: false,
        fragment: true,
        has_dynamic_offset: false,
    },
    CanonicalBindingSpec {
        binding: 9,
        name: "reflection_velocity",
        kind: BindingKind::Texture2D,
        vertex: false,
        fragment: true,
        has_dynamic_offset: false,
    },
    CanonicalBindingSpec {
        binding: 10,
        name: "reflection_history",
        kind: BindingKind::Texture2D,
        vertex: false,
        fragment: true,
        has_dynamic_offset: false,
    },
    CanonicalBindingSpec {
        binding: 11,
        name: "light_tiles",
        kind: BindingKind::Storage { read_only: true },
        vertex: false,
        fragment: true,
        has_dynamic_offset: false,
    },
];

/// Canonical Deferred BasePass `@group(0)` uses the exact same sparse binding indices as
/// `CANONICAL_FORWARD_GROUP0` (`0, 5, 6, 7`) so any shader module declaring both forward and
/// deferred entry points shares one conflict-free `@group(0)` declaration set.
pub const CANONICAL_DEFERRED_GROUP0: &[CanonicalBindingSpec] = &[
    CanonicalBindingSpec {
        binding: 0,
        name: "view",
        kind: BindingKind::Uniform,
        vertex: true,
        fragment: true,
        has_dynamic_offset: false,
    },
    CanonicalBindingSpec {
        binding: 5,
        name: "brdf_lut",
        kind: BindingKind::Texture2D,
        vertex: false,
        fragment: true,
        has_dynamic_offset: false,
    },
    CanonicalBindingSpec {
        binding: 6,
        name: "ibl_sampler",
        kind: BindingKind::Sampler,
        vertex: false,
        fragment: true,
        has_dynamic_offset: false,
    },
    CanonicalBindingSpec {
        binding: 7,
        name: "screen_ao",
        kind: BindingKind::Texture2D,
        vertex: false,
        fragment: true,
        has_dynamic_offset: false,
    },
];

pub const CANONICAL_SHADOW_GROUP0: &[CanonicalBindingSpec] = &[CanonicalBindingSpec {
    binding: 0,
    name: "shadow",
    kind: BindingKind::Uniform,
    vertex: true,
    fragment: true,
    has_dynamic_offset: false,
}];

pub const CANONICAL_PREPASS_GROUP0: &[CanonicalBindingSpec] = &[CanonicalBindingSpec {
    binding: 0,
    name: "geometry",
    kind: BindingKind::Uniform,
    vertex: true,
    fragment: true,
    has_dynamic_offset: false,
}];

pub const CANONICAL_FORWARD_MATERIAL_STORAGE_GROUP1: &[CanonicalBindingSpec] = &[
    CanonicalBindingSpec {
        binding: 0,
        name: "materials",
        kind: BindingKind::Storage { read_only: true },
        vertex: true,
        fragment: true,
        has_dynamic_offset: false,
    },
    CanonicalBindingSpec {
        binding: 1,
        name: "base_color_texture",
        kind: BindingKind::Texture2D,
        vertex: false,
        fragment: true,
        has_dynamic_offset: false,
    },
    CanonicalBindingSpec {
        binding: 2,
        name: "normal_texture",
        kind: BindingKind::Texture2D,
        vertex: false,
        fragment: true,
        has_dynamic_offset: false,
    },
    CanonicalBindingSpec {
        binding: 3,
        name: "mr_texture",
        kind: BindingKind::Texture2D,
        vertex: false,
        fragment: true,
        has_dynamic_offset: false,
    },
    CanonicalBindingSpec {
        binding: 4,
        name: "occlusion_texture",
        kind: BindingKind::Texture2D,
        vertex: false,
        fragment: true,
        has_dynamic_offset: false,
    },
    CanonicalBindingSpec {
        binding: 5,
        name: "emissive_texture",
        kind: BindingKind::Texture2D,
        vertex: false,
        fragment: true,
        has_dynamic_offset: false,
    },
    CanonicalBindingSpec {
        binding: 6,
        name: "detail_texture",
        kind: BindingKind::Texture2D,
        vertex: false,
        fragment: true,
        has_dynamic_offset: false,
    },
    CanonicalBindingSpec {
        binding: 7,
        name: "base_color_sampler",
        kind: BindingKind::Sampler,
        vertex: false,
        fragment: true,
        has_dynamic_offset: false,
    },
    CanonicalBindingSpec {
        binding: 8,
        name: "layer_texels",
        kind: BindingKind::Storage { read_only: true },
        vertex: false,
        fragment: true,
        has_dynamic_offset: false,
    },
];

pub const CANONICAL_CUTOUT_MATERIAL_STORAGE_GROUP1: &[CanonicalBindingSpec] = &[
    CanonicalBindingSpec {
        binding: 0,
        name: "materials",
        kind: BindingKind::Storage { read_only: true },
        vertex: true,
        fragment: true,
        has_dynamic_offset: false,
    },
    CanonicalBindingSpec {
        binding: 1,
        name: "albedo",
        kind: BindingKind::Texture2D,
        vertex: false,
        fragment: true,
        has_dynamic_offset: false,
    },
    CanonicalBindingSpec {
        binding: 2,
        name: "linear_sampler",
        kind: BindingKind::Sampler,
        vertex: false,
        fragment: true,
        has_dynamic_offset: false,
    },
];

pub const CANONICAL_FORWARD_OBJECT_STORAGE_GROUP2: &[CanonicalBindingSpec] = &[
    CanonicalBindingSpec {
        binding: 0,
        name: "objects",
        kind: BindingKind::Storage { read_only: true },
        vertex: true,
        fragment: true,
        has_dynamic_offset: false,
    },
    CanonicalBindingSpec {
        binding: 1,
        name: "lightmap",
        kind: BindingKind::Texture2D,
        vertex: false,
        fragment: true,
        has_dynamic_offset: false,
    },
    CanonicalBindingSpec {
        binding: 2,
        name: "planar_color",
        kind: BindingKind::Texture2D,
        vertex: false,
        fragment: true,
        has_dynamic_offset: false,
    },
];

pub const CANONICAL_DEFERRED_OBJECT_STORAGE_GROUP2: &[CanonicalBindingSpec] = &[
    CanonicalBindingSpec {
        binding: 0,
        name: "objects",
        kind: BindingKind::Storage { read_only: true },
        vertex: true,
        fragment: true,
        has_dynamic_offset: false,
    },
    CanonicalBindingSpec {
        binding: 1,
        name: "lightmap",
        kind: BindingKind::Texture2D,
        vertex: false,
        fragment: true,
        has_dynamic_offset: false,
    },
];

pub const CANONICAL_MINIMAL_OBJECT_STORAGE_GROUP2: &[CanonicalBindingSpec] = &[
    CanonicalBindingSpec {
        binding: 0,
        name: "objects",
        kind: BindingKind::Storage { read_only: true },
        vertex: true,
        fragment: true,
        has_dynamic_offset: false,
    },
];

impl CanonicalPassKind {
    pub fn group0_spec(self) -> &'static [CanonicalBindingSpec] {
        match self {
            Self::Forward => CANONICAL_FORWARD_GROUP0,
            Self::Deferred => CANONICAL_DEFERRED_GROUP0,
            Self::Shadow => CANONICAL_SHADOW_GROUP0,
            Self::PrePass => CANONICAL_PREPASS_GROUP0,
        }
    }
}

pub fn canonical_pass_kind(role: &str, bindings: &[Binding]) -> Option<CanonicalPassKind> {
    if let Some((pair, _)) = DepthRoles::classify(role) {
        return Some(if pair == DepthRoles::SHADOW {
            CanonicalPassKind::Shadow
        } else {
            CanonicalPassKind::PrePass
        });
    }
    match role {
        "forward_opaque" => Some(CanonicalPassKind::Forward),
        "deferred" => Some(CanonicalPassKind::Deferred),
        "deferred_layered" => None,
        "pre_depth" | "velocity" => Some(CanonicalPassKind::PrePass),
        _ => {
            // Support PassTag::Custom geometry shaders whose @group(2) binds objects/object
            // and whose @group(0) bindings are a strict subset of a canonical pass family.
            let has_geometry_obj = bindings.iter().any(|b| {
                b.group == 2
                    && b.binding == 0
                    && ((b.name == "objects" && b.kind == BindingKind::Storage { read_only: true })
                        || (matches!(b.name.as_str(), "object" | "instance")
                            && b.kind == BindingKind::Uniform))
            });
            if !has_geometry_obj {
                return None;
            }
            let g0: Vec<_> = bindings.iter().filter(|b| b.group == 0).collect();
            if g0.is_empty() {
                return None;
            }
            let matches_spec = |spec: &[CanonicalBindingSpec]| {
                g0.iter().all(|b| {
                    spec.iter()
                        .any(|s| s.binding == b.binding && s.name == b.name && s.kind == b.kind)
                })
            };
            if matches_spec(CANONICAL_FORWARD_GROUP0) {
                Some(CanonicalPassKind::Forward)
            } else if matches_spec(CANONICAL_SHADOW_GROUP0) {
                Some(CanonicalPassKind::Shadow)
            } else if matches_spec(CANONICAL_PREPASS_GROUP0) {
                Some(CanonicalPassKind::PrePass)
            } else {
                None
            }
        }
    }
}

pub fn detect_geometry_abi(
    role: &str,
    bindings: &[Binding],
) -> (Option<CanonicalPassKind>, MaterialAbi, ObjectAbi) {
    let pass_kind = canonical_pass_kind(role, bindings);
    let g1_any = bindings.iter().any(|b| b.group == 1);
    let mat_abi = if !g1_any {
        MaterialAbi::None
    } else if bindings.iter().any(|b| {
        b.group == 1
            && b.binding == 0
            && b.name == "materials"
            && b.kind == BindingKind::Storage { read_only: true }
    }) {
        if matches!(
            pass_kind,
            Some(CanonicalPassKind::Forward | CanonicalPassKind::Deferred)
        ) || bindings.iter().any(|b| {
            b.group == 1
                && (b.binding > 2
                    || matches!(b.name.as_str(), "base_color_texture" | "layer_texels"))
        }) {
            MaterialAbi::StorageForward
        } else {
            MaterialAbi::StorageCutout
        }
    } else {
        MaterialAbi::LegacyUniform
    };

    let obj_abi = if bindings.iter().any(|b| {
        b.group == 2
            && b.binding == 0
            && b.name == "objects"
            && b.kind == BindingKind::Storage { read_only: true }
    }) {
        if pass_kind == Some(CanonicalPassKind::Deferred) {
            ObjectAbi::StorageDeferred
        } else if pass_kind == Some(CanonicalPassKind::Forward)
            || bindings
                .iter()
                .any(|b| b.group == 2 && matches!(b.name.as_str(), "lightmap" | "planar_color"))
        {
            ObjectAbi::StorageForward
        } else {
            ObjectAbi::StorageMinimal
        }
    } else {
        ObjectAbi::LegacyUniform
    };

    (pass_kind, mat_abi, obj_abi)
}

fn reflected_group_entries(
    bindings: &[Binding],
    group: u32,
    normalize_legacy_object: bool,
) -> Vec<EffectiveBinding> {
    let mut entries: Vec<EffectiveBinding> = bindings
        .iter()
        .filter(|b| b.group == group)
        .map(|b| {
            let is_legacy_obj = normalize_legacy_object
                && group == 2
                && b.binding == 0
                && b.kind == BindingKind::Uniform
                && matches!(b.name.as_str(), "object" | "instance");
            EffectiveBinding {
                binding: b.binding,
                name: b.name.clone(),
                kind: b.kind,
                vertex: is_legacy_obj || b.stages.contains(&Stage::Vertex),
                fragment: is_legacy_obj || b.stages.contains(&Stage::Fragment),
                compute: b.stages.contains(&Stage::Compute),
                has_dynamic_offset: is_legacy_obj,
            }
        })
        .collect();
    entries.sort_unstable_by_key(|e| e.binding);
    entries
}

/// Computes the exact per-group `PipelineLayout` binding sequence shared by both
/// `falx-shader-build` (DX12 HLSL / Vulkan SPIR-V register mapping) and `falx-runtime`
/// (`PipelineCache` BindGroupLayout construction).
pub fn effective_layout_groups(role: &str, bindings: &[Binding]) -> Vec<Vec<EffectiveBinding>> {
    let (pass_kind, mat_abi, obj_abi) = detect_geometry_abi(role, bindings);
    let Some(pass_kind) = pass_kind else {
        let Some(max_group) = bindings.iter().map(|b| b.group).max() else {
            return Vec::new();
        };
        let is_geometry_custom = bindings.iter().any(|b| b.group == 2 && b.binding == 0);
        return (0..=max_group)
            .map(|g| {
                if is_geometry_custom && g == 1 {
                    match mat_abi {
                        MaterialAbi::None => Vec::new(),
                        MaterialAbi::StorageForward => CANONICAL_FORWARD_MATERIAL_STORAGE_GROUP1
                            .iter()
                            .copied()
                            .map(EffectiveBinding::from)
                            .collect(),
                        MaterialAbi::StorageCutout => CANONICAL_CUTOUT_MATERIAL_STORAGE_GROUP1
                            .iter()
                            .copied()
                            .map(EffectiveBinding::from)
                            .collect(),
                        MaterialAbi::LegacyUniform => reflected_group_entries(bindings, 1, false),
                    }
                } else if is_geometry_custom
                    && g == 2
                    && matches!(role, "deferred" | "deferred_layered")
                {
                    // The resolve samples visible mirrors. The GBuffer only needs objects + lightmap.
                    reflected_group_entries(bindings, 2, false)
                } else if is_geometry_custom && g == 2 {
                    match obj_abi {
                        ObjectAbi::StorageForward => CANONICAL_FORWARD_OBJECT_STORAGE_GROUP2
                            .iter()
                            .copied()
                            .map(EffectiveBinding::from)
                            .collect(),
                        ObjectAbi::StorageDeferred => CANONICAL_DEFERRED_OBJECT_STORAGE_GROUP2
                            .iter()
                            .copied()
                            .map(EffectiveBinding::from)
                            .collect(),
                        ObjectAbi::StorageMinimal => CANONICAL_MINIMAL_OBJECT_STORAGE_GROUP2
                            .iter()
                            .copied()
                            .map(EffectiveBinding::from)
                            .collect(),
                        ObjectAbi::LegacyUniform => reflected_group_entries(bindings, 2, true),
                    }
                } else {
                    reflected_group_entries(bindings, g, is_geometry_custom)
                }
            })
            .collect();
    };

    let max_group = bindings.iter().map(|b| b.group).max().unwrap_or(0).max(2);
    let mut groups = Vec::with_capacity(max_group as usize + 1);
    groups.push(
        pass_kind
            .group0_spec()
            .iter()
            .copied()
            .map(EffectiveBinding::from)
            .collect(),
    );
    groups.push(match mat_abi {
        MaterialAbi::None => Vec::new(),
        MaterialAbi::StorageForward => CANONICAL_FORWARD_MATERIAL_STORAGE_GROUP1
            .iter()
            .copied()
            .map(EffectiveBinding::from)
            .collect(),
        MaterialAbi::StorageCutout => CANONICAL_CUTOUT_MATERIAL_STORAGE_GROUP1
            .iter()
            .copied()
            .map(EffectiveBinding::from)
            .collect(),
        MaterialAbi::LegacyUniform => reflected_group_entries(bindings, 1, false),
    });
    groups.push(match obj_abi {
        ObjectAbi::StorageForward => CANONICAL_FORWARD_OBJECT_STORAGE_GROUP2
            .iter()
            .copied()
            .map(EffectiveBinding::from)
            .collect(),
        ObjectAbi::StorageDeferred => CANONICAL_DEFERRED_OBJECT_STORAGE_GROUP2
            .iter()
            .copied()
            .map(EffectiveBinding::from)
            .collect(),
        ObjectAbi::StorageMinimal => CANONICAL_MINIMAL_OBJECT_STORAGE_GROUP2
            .iter()
            .copied()
            .map(EffectiveBinding::from)
            .collect(),
        ObjectAbi::LegacyUniform => reflected_group_entries(bindings, 2, true),
    });
    for g in 3..=max_group {
        groups.push(reflected_group_entries(bindings, g, false));
    }
    groups
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct Binding {
    pub group: u32,
    pub binding: u32,
    pub name: String,
    pub kind: BindingKind,
    pub stages: Vec<Stage>,
    pub minimum_size: Option<u32>,
    pub fields: Vec<BufferField>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct BufferField {
    pub name: String,
    pub offset: u32,
    pub ty: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct EntryInput {
    pub location: u32,
    pub ty: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ShaderArtifact {
    Wgsl(String),
    Dxil(Vec<u8>),
    Spirv(Vec<u32>),
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ShaderStage {
    pub kind: Stage,
    pub entry: String,
    pub artifact: ShaderArtifact,
    pub constants: Vec<(String, f64)>,
    pub inputs: Vec<EntryInput>,
    pub workgroup_size: [u32; 3],
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ShaderVariant {
    pub shader: String,
    pub pass: String,
    pub role: String,
    pub values: BTreeMap<String, VariantValue>,
    #[serde(default)]
    pub property_bindings: BTreeMap<String, String>,
    pub bindings: Vec<Binding>,
    pub stages: Vec<ShaderStage>,
    pub cull: String,
    pub depth_write: bool,
    pub blend: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct ShaderDependency {
    pub path: String,
    pub content_version: String,
}

impl ShaderDependency {
    pub fn new(path: &str, bytes: &[u8]) -> Self {
        Self {
            path: path.into(),
            content_version: content_version(bytes),
        }
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct ShaderLibrary {
    pub sources: BTreeMap<String, String>,
    #[serde(default)]
    pub dependencies: BTreeMap<String, Vec<ShaderDependency>>,
    #[serde(default)]
    pub shader_uids: BTreeMap<String, String>,
    pub variants: Vec<ShaderVariant>,
}

impl ShaderLibrary {
    pub fn encode(&self) -> Result<Vec<u8>> {
        let bytes = serde_json::to_vec(&(1_u32, self)).map_err(|error| Error(error.to_string()))?;
        ensure(
            bytes.len() as u64 <= MAX_ENTRY,
            "shader library exceeds resource limit",
        )?;
        Ok(bytes)
    }

    pub fn decode(bytes: &[u8]) -> Result<Self> {
        ensure(
            bytes.len() as u64 <= MAX_ENTRY,
            "shader library exceeds resource limit",
        )?;
        let (version, library): (u32, Self) = serde_json::from_slice(bytes)
            .map_err(|error| Error(format!("invalid shader library: {error}")))?;
        ensure(version == 1, "unsupported shader library version")?;
        let mut keys = HashSet::new();
        for variant in &library.variants {
            ensure(
                keys.insert((&variant.shader, &variant.pass, &variant.values)),
                "duplicate shader variant",
            )?;
            for stage in &variant.stages {
                if let ShaderArtifact::Wgsl(source) = &stage.artifact {
                    ensure(library.sources.contains_key(source), "missing WGSL module")?;
                }
            }
        }
        Ok(library)
    }

    pub fn find(
        &self,
        shader: &str,
        pass: &str,
        values: &BTreeMap<String, VariantValue>,
    ) -> Result<&ShaderVariant> {
        self.variants
            .iter()
            .find(|variant| {
                variant.shader == shader && variant.pass == pass && variant.values == *values
            })
            .ok_or_else(|| {
                Error(format!(
                    "shader {shader} pass {pass} has no variant {values:?}"
                ))
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mk_binding(group: u32, binding: u32, name: &str, kind: BindingKind) -> Binding {
        Binding {
            group,
            binding,
            name: name.into(),
            kind,
            stages: vec![Stage::Vertex, Stage::Fragment],
            minimum_size: None,
            fields: Vec::new(),
        }
    }

    #[test]
    fn canonical_deferred_layout_matches_group0_and_group2_protocol() {
        let minimal_custom = vec![
            mk_binding(0, 0, "view", BindingKind::Uniform),
            mk_binding(1, 0, "materials", BindingKind::Storage { read_only: true }),
            mk_binding(2, 0, "objects", BindingKind::Storage { read_only: true }),
        ];
        let (kind, mat_abi, obj_abi) = detect_geometry_abi("deferred", &minimal_custom);
        assert_eq!(kind, Some(CanonicalPassKind::Deferred));
        assert_eq!(mat_abi, MaterialAbi::StorageForward);
        assert_eq!(obj_abi, ObjectAbi::StorageDeferred);

        let groups = effective_layout_groups("deferred", &minimal_custom);
        assert_eq!(groups.len(), 3);
        let g0: Vec<(u32, &str)> = groups[0]
            .iter()
            .map(|b| (b.binding, b.name.as_str()))
            .collect();
        assert_eq!(
            g0,
            vec![
                (0, "view"),
                (5, "brdf_lut"),
                (6, "ibl_sampler"),
                (7, "screen_ao"),
            ]
        );
        let g2: Vec<(u32, &str)> = groups[2]
            .iter()
            .map(|b| (b.binding, b.name.as_str()))
            .collect();
        assert_eq!(g2, vec![(0, "objects"), (1, "lightmap")]);
    }
}
