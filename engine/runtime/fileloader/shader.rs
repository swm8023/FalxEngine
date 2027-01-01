//! Shared shader reflection and binding layout types used by Shader 2.0 (`FLXSHD02`).

use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[serde(untagged)]
pub enum VariantValue {
    Bool(bool),
    Int(i32),
    Enum(String),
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
    Texture2DArray,
    Texture3D,
    TextureCube,
    DepthTexture2D,
    Sampler,
    ComparisonSampler,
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
