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

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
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
