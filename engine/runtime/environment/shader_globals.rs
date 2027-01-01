//! Project-configurable named global shader parameters (`settings/shader_globals.toml`).
//!
//! Maps user-defined named parameters (`f32 | vec2 | vec3 | vec4 | color`) onto the 8 `vec4<f32>`
//! slots of `falx::scene_common::UserGlobals.custom[0..8]` (128 bytes, zero new GPU bindings).
//! Generates the virtual WESL module `falx::globals` and an auto-registered Volume `Definition`
//! (`engine.shader_globals`) for smooth `VolumeTarget::View` spatial/weather/TOD blending.

use crate::foundation::{Error, Result, ensure};
use crate::volume::{Definition, FieldDefinition, Operation, TypeKey, Value};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

/// Project-relative path of the optional shader globals configuration file.
pub const SHADER_GLOBALS_PATH: &str = "settings/shader_globals.toml";
/// Auto-registered Volume group identifier when `settings/shader_globals.toml` defines fields.
pub const SHADER_GLOBALS_GROUP: &str = "shader_globals";
/// Stable native Volume `TypeKey` for project shader globals.
pub const SHADER_GLOBALS_TYPE_KEY: &str = "engine.shader_globals";
/// Prefix used in `FieldDefinition.semantic` to encode packing metadata inside `CompiledTable`.
pub const SHADER_GLOBAL_SEMANTIC_PREFIX: &str = "shader_global:";

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ShaderGlobalType {
    F32,
    Vec2,
    Vec3,
    Vec4,
    Color,
}

impl ShaderGlobalType {
    pub const fn lane_count(self) -> usize {
        match self {
            Self::F32 => 1,
            Self::Vec2 => 2,
            Self::Vec3 | Self::Color => 3,
            Self::Vec4 => 4,
        }
    }

    pub const fn default_components(self) -> &'static str {
        match self {
            Self::F32 => "x",
            Self::Vec2 => "xy",
            Self::Vec3 | Self::Color => "xyz",
            Self::Vec4 => "xyzw",
        }
    }

    pub const fn wgsl_type(self) -> &'static str {
        match self {
            Self::F32 => "f32",
            Self::Vec2 => "vec2<f32>",
            Self::Vec3 | Self::Color => "vec3<f32>",
            Self::Vec4 => "vec4<f32>",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum ShaderGlobalDefault {
    Scalar(f32),
    Array(Vec<f32>),
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ShaderGlobalField {
    pub name: String,
    #[serde(rename = "type")]
    pub ty: ShaderGlobalType,
    pub slot: u8,
    #[serde(default)]
    pub components: Option<String>,
    #[serde(default)]
    pub default: Option<ShaderGlobalDefault>,
    #[serde(default)]
    pub min: Option<f32>,
    #[serde(default)]
    pub max: Option<f32>,
    #[serde(default)]
    pub display_name: Option<String>,
}

impl ShaderGlobalField {
    /// Returns the canonical WGSL xyzw swizzle string (e.g. `"x"`, `"yz"`, `"xyz"`, `"xyzw"`).
    pub fn canonical_components(&self) -> Result<String> {
        let raw = self
            .components
            .as_deref()
            .unwrap_or_else(|| self.ty.default_components())
            .trim()
            .to_ascii_lowercase();
        let expected = self.ty.lane_count();
        ensure(
            raw.len() == expected,
            &format!(
                "shader_globals field '{}' ({:?}) expects {} component(s), got '{}'",
                self.name, self.ty, expected, raw
            ),
        )?;
        let mut out = String::with_capacity(expected);
        let mut seen = [false; 4];
        for ch in raw.chars() {
            let (lane, canon) = match ch {
                'x' | 'r' => (0usize, 'x'),
                'y' | 'g' => (1usize, 'y'),
                'z' | 'b' => (2usize, 'z'),
                'w' | 'a' => (3usize, 'w'),
                _ => {
                    return Err(Error(format!(
                        "shader_globals field '{}' has invalid component '{ch}' in '{raw}'",
                        self.name
                    )));
                }
            };
            if seen[lane] {
                return Err(Error(format!(
                    "shader_globals field '{}' repeats component '{canon}' in '{raw}'",
                    self.name
                )));
            }
            seen[lane] = true;
            out.push(canon);
        }
        Ok(out)
    }

    pub fn lane_indices(&self) -> Result<Vec<usize>> {
        let canon = self.canonical_components()?;
        Ok(canon
            .chars()
            .map(|c| match c {
                'x' => 0,
                'y' => 1,
                'z' => 2,
                _ => 3,
            })
            .collect())
    }

    pub fn resolved_default_value(&self) -> Result<Value> {
        let expected = self.ty.lane_count();
        let vals: Vec<f32> = match &self.default {
            None => vec![0.0; expected],
            Some(ShaderGlobalDefault::Scalar(v)) => {
                ensure(
                    v.is_finite(),
                    &format!("shader_globals field '{}' default must be finite", self.name),
                )?;
                vec![*v; expected]
            }
            Some(ShaderGlobalDefault::Array(arr)) => {
                ensure(
                    arr.len() == expected,
                    &format!(
                        "shader_globals field '{}' default expects {} element(s), got {}",
                        self.name,
                        expected,
                        arr.len()
                    ),
                )?;
                ensure(
                    arr.iter().all(|v| v.is_finite()),
                    &format!("shader_globals field '{}' default must be finite", self.name),
                )?;
                arr.clone()
            }
        };
        Ok(match self.ty {
            ShaderGlobalType::F32 => Value::Float(vals[0]),
            ShaderGlobalType::Vec2 => Value::Vec2([vals[0], vals[1]]),
            ShaderGlobalType::Vec3 => Value::Vec3([vals[0], vals[1], vals[2]]),
            ShaderGlobalType::Vec4 => Value::Vec4([vals[0], vals[1], vals[2], vals[3]]),
            ShaderGlobalType::Color => Value::Color([vals[0], vals[1], vals[2]]),
        })
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ShaderGlobalsConfig {
    #[serde(default)]
    pub fields: Vec<ShaderGlobalField>,
}

fn is_valid_wgsl_ident(name: &str) -> bool {
    let mut chars = name.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    if !(first.is_ascii_alphabetic() || first == '_') {
        return false;
    }
    if !chars.all(|c| c.is_ascii_alphanumeric() || c == '_') {
        return false;
    }
    !matches!(
        name,
        "fn" | "let"
            | "var"
            | "const"
            | "override"
            | "struct"
            | "return"
            | "if"
            | "else"
            | "for"
            | "while"
            | "loop"
            | "switch"
            | "case"
            | "default"
            | "true"
            | "false"
            | "import"
            | "public"
            | "private"
            | "uniform"
            | "storage"
            | "workgroup"
            | "function"
    )
}

impl ShaderGlobalsConfig {
    pub fn validate(&self) -> Result<()> {
        let mut names = BTreeSet::new();
        let mut occupied: [[Option<&str>; 4]; 8] = [[None; 4]; 8];
        for field in &self.fields {
            ensure(
                is_valid_wgsl_ident(&field.name),
                &format!("shader_globals field '{}' is not a valid WGSL identifier", field.name),
            )?;
            ensure(
                names.insert(field.name.as_str()),
                &format!("duplicate shader_globals field '{}'", field.name),
            )?;
            ensure(
                field.slot < 8,
                &format!(
                    "shader_globals field '{}' slot {} out of range (must be 0..=7)",
                    field.name, field.slot
                ),
            )?;
            if let (Some(min), Some(max)) = (field.min, field.max) {
                ensure(
                    min.is_finite() && max.is_finite() && min <= max,
                    &format!("shader_globals field '{}' has invalid min/max range", field.name),
                )?;
            }
            let _ = field.resolved_default_value()?;
            let lanes = field.lane_indices()?;
            for lane in lanes {
                if let Some(prev) = occupied[field.slot as usize][lane] {
                    return Err(Error(format!(
                        "shader_globals slot {} lane {} overlaps between '{}' and '{}'",
                        field.slot, lane, prev, field.name
                    )));
                }
                occupied[field.slot as usize][lane] = Some(field.name.as_str());
            }
        }
        Ok(())
    }

    /// Generates the virtual WESL module `falx::globals` mapping named fields onto
    /// `falx::scene_common::user_globals.custom[0..8]`.
    pub fn generate_wesl_module(&self) -> String {
        if self.fields.is_empty() {
            return "// Auto-generated falx::globals placeholder (no settings/shader_globals.toml configured).\n\
                    public struct FalxGlobals {\n\
                        _unused: u32,\n\
                    };\n\
                    public fn globals() -> FalxGlobals {\n\
                        return FalxGlobals(0u);\n\
                    }\n"
                .to_owned();
        }
        let mut out = String::from(
            "// Auto-generated from settings/shader_globals.toml -> UserGlobals.custom[0..8].\n\
             import super::scene_common::user_globals;\n\n\
             public struct FalxGlobals {\n",
        );
        for f in &self.fields {
            out.push_str(&format!("    {}: {},\n", f.name, f.ty.wgsl_type()));
        }
        out.push_str("};\n\npublic fn globals() -> FalxGlobals {\n    return FalxGlobals(\n");
        for f in &self.fields {
            let swiz = f
                .canonical_components()
                .unwrap_or_else(|_| f.ty.default_components().to_owned());
            if swiz == "xyzw" {
                out.push_str(&format!("        user_globals.custom[{}u],\n", f.slot));
            } else {
                out.push_str(&format!(
                    "        user_globals.custom[{}u].{swiz},\n",
                    f.slot
                ));
            }
        }
        out.push_str("    );\n}\n");
        out
    }

    /// Converts validated project fields into a Volume `Definition` whose `semantic` encodes
    /// `shader_global:<slot>:<swizzle>` so runtime `RenderParamsConsumer` can pack snapshots
    /// without needing out-of-band files.
    pub fn to_volume_definition(&self) -> Result<Definition> {
        self.validate()?;
        let mut fields = Vec::with_capacity(self.fields.len());
        for f in &self.fields {
            let default = f.resolved_default_value()?;
            let swiz = f.canonical_components()?;
            let mut def = FieldDefinition::new(f.name.clone(), default);
            def.display_name = f
                .display_name
                .clone()
                .unwrap_or_else(|| f.name.replace('_', " "));
            def.semantic = format!("{SHADER_GLOBAL_SEMANTIC_PREFIX}{}:{swiz}", f.slot);
            def.min = f.min.map(f64::from);
            def.max = f.max.map(f64::from);
            if def.kind().linear() {
                def.operations.push(Operation::Lerp);
            }
            fields.push(def);
        }
        Ok(Definition {
            key: TypeKey::Native(SHADER_GLOBALS_TYPE_KEY.into()),
            version: 1,
            display_name: "Shader Globals".into(),
            fields,
        })
    }
}

/// Parses packing metadata encoded by `ShaderGlobalsConfig::to_volume_definition` into
/// `(slot, lanes[0..count], count)`.
pub fn parse_shader_global_semantic(semantic: &str) -> Option<(usize, [usize; 4], usize)> {
    let rest = semantic.strip_prefix(SHADER_GLOBAL_SEMANTIC_PREFIX)?;
    let (slot_str, swiz) = rest.split_once(':')?;
    let slot = slot_str.parse::<usize>().ok()?;
    if slot >= 8 || swiz.is_empty() || swiz.len() > 4 {
        return None;
    }
    let mut lanes = [0usize; 4];
    for (i, ch) in swiz.chars().enumerate() {
        lanes[i] = match ch {
            'x' => 0,
            'y' => 1,
            'z' => 2,
            'w' => 3,
            _ => return None,
        };
    }
    Some((slot, lanes, swiz.len()))
}
