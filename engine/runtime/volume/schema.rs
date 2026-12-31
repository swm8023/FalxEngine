//! Persistent descriptions only. A field's tagged default also declares its value kind.
use super::value::{Value, ValueKind};
use crate::{
    fileloader::uid::AssetUid,
    foundation::{Error, Result, ensure},
};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TypeKey {
    /// Engine and gameplay descriptors both use qualified names, e.g. engine.light.
    Native(String),
    Dynamic(AssetUid),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Operation {
    Override,
    Multiply,
    Add,
    Lerp,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TargetHint {
    pub component: String,
    pub field: String,
    /// None advertises a candidate without a suggested default mapping.
    pub operation: Option<Operation>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Definition {
    pub key: TypeKey,
    pub version: u32,
    #[serde(default)]
    pub display_name: String,
    pub fields: Vec<FieldDefinition>,
}

impl Definition {
    pub fn new(key: TypeKey, version: u32, fields: Vec<FieldDefinition>) -> Self {
        Self {
            key,
            version,
            display_name: String::new(),
            fields,
        }
    }

    pub fn validate(&self) -> Result<()> {
        let valid = match &self.key {
            TypeKey::Native(key) => {
                let path = key.replace("::", ".");
                path.contains('.') && path.split('.').all(valid_key)
            }
            TypeKey::Dynamic(uid) => !uid.is_nil(),
        };
        if !valid || self.version == 0 {
            return Err(Error(format!(
                "invalid volume type {:?} or version {}",
                self.key, self.version
            )));
        }
        ensure(self.fields.len() <= u16::MAX as usize, "too many volume fields")?;
        let mut keys = BTreeSet::new();
        for field in &self.fields {
            let result =
                ensure(keys.insert(&field.key), "duplicate field").and_then(|_| field.validate());
            result.map_err(|e| {
                Error(format!(
                    "type {:?} version {} field '{}': {e}",
                    self.key, self.version, field.key
                ))
            })?;
        }
        Ok(())
    }
}

pub(super) fn valid_key(s: &str) -> bool {
    !s.is_empty() && !s.contains(char::is_whitespace) && !s.contains(char::is_control)
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FieldDefinition {
    pub key: String,
    pub default: Value,
    #[serde(default)]
    pub display_name: String,
    #[serde(default)]
    pub semantic: String,
    #[serde(default)]
    pub unit: String,
    pub min: Option<f64>,
    pub max: Option<f64>,
    #[serde(default)]
    pub choices: Vec<String>,
    #[serde(default = "default_operations")]
    pub operations: Vec<Operation>,
    #[serde(default)]
    pub targets: Vec<TargetHint>,
}

fn default_operations() -> Vec<Operation> {
    vec![Operation::Override]
}

impl FieldDefinition {
    pub fn new(key: impl Into<String>, default: Value) -> Self {
        Self {
            key: key.into(),
            unit: if matches!(default, Value::Angle(_)) {
                "rad".into()
            } else {
                String::new()
            },
            default,
            display_name: String::new(),
            semantic: String::new(),
            min: None,
            max: None,
            choices: Vec::new(),
            operations: default_operations(),
            targets: Vec::new(),
        }
    }

    pub fn kind(&self) -> ValueKind {
        self.default.kind()
    }

    pub fn validate(&self) -> Result<()> {
        ensure(valid_key(&self.key), "invalid field key")?;
        ensure(
            self.min.is_none_or(f64::is_finite)
                && self.max.is_none_or(f64::is_finite)
                && self.min.zip(self.max).is_none_or(|(lo, hi)| lo <= hi),
            "invalid range",
        )?;
        if self.min.is_some() || self.max.is_some() {
            ensure(
                self.kind().linear() || self.kind() == ValueKind::Angle,
                "range on non-numeric field",
            )?;
        }
        if self.kind() == ValueKind::Angle {
            ensure(
                self.unit.is_empty() || self.unit == "rad",
                "angle requires radians",
            )?;
        }
        let mut unique = BTreeSet::new();
        ensure(
            self.choices.len() <= u16::MAX as usize
                && (self.kind() == ValueKind::Enum) != self.choices.is_empty()
                && self
                    .choices
                    .iter()
                    .all(|c| valid_key(c) && unique.insert(c)),
            "invalid enum choices",
        )?;
        for op in &self.operations {
            match op {
                Operation::Multiply => ensure(self.kind().linear(), "invalid multiply operation")?,
                Operation::Add => ensure(
                    self.kind().linear() || self.kind() == ValueKind::Angle,
                    "invalid add operation",
                )?,
                Operation::Override | Operation::Lerp => {}
            }
        }
        for target in &self.targets {
            ensure(
                valid_key(&target.component)
                    && valid_key(&target.field)
                    && target
                        .operation
                        .is_none_or(|op| self.operations.contains(&op)),
                "invalid target hint",
            )?;
        }
        self.validate_value(&self.default)
    }

    pub fn validate_value(&self, value: &Value) -> Result<()> {
        if self.kind() != value.kind() {
            return Err(Error(format!(
                "expected {:?}, got {:?}",
                self.kind(),
                value.kind()
            )));
        }
        value.validate()?;
        if let Value::Enum(key) = value {
            ensure(self.choices.contains(key), "unknown enum choice")?;
        }
        if self.min.is_some() || self.max.is_some() {
            ensure(
                value.components_in_range(self.min, self.max),
                "value outside field range",
            )?;
        }
        Ok(())
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Profile {
    pub uid: AssetUid,
    /// Asset revision. Each group separately pins its definition version.
    pub version: u32,
    pub groups: Vec<ProfileGroup>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProfileGroup {
    pub id: String,
    pub type_key: TypeKey,
    pub version: u32,
    #[serde(default)]
    pub fields: Vec<ProfileField>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProfileField {
    pub key: String,
    pub enabled: bool,
    pub source: FieldSource,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FieldSource {
    Constant(Value),
    Track(Track),
}

#[derive(Clone, Copy, Default, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Interpolation {
    #[default]
    Linear,
    Smoothstep,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Track {
    /// Applied to continuous segments. Discrete values always hold the previous key.
    #[serde(default)]
    pub interpolation: Interpolation,
    pub keys: Vec<Keyframe>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Keyframe {
    pub hour: f64,
    pub value: Value,
}
