//! Static metadata is serializable. Native accessors never leave the process.
use super::{BindingRule, BindingTarget, TargetKey};
use crate::{
    foundation::{Error, Result, ensure},
    volume::{
        CompiledTable, Definition, FieldDefinition, FieldSource, LinearColor, Operation,
        ProfileField, ProfileGroup, Slot, SlotValue, TypeKey, Value, ValueKind,
    },
};
use glam::{EulerRot, Quat};
use serde::Serialize;

pub const NUMERIC: &[Operation] = &[
    Operation::Override,
    Operation::Add,
    Operation::Multiply,
    Operation::Lerp,
];
pub const ROTATION: &[Operation] = &[Operation::Override, Operation::Lerp];

#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
pub struct FieldMeta {
    pub key: &'static str,
    pub kind: ValueKind,
    pub semantic: &'static str,
    pub unit: &'static str,
    pub min: Option<f64>,
    pub max: Option<f64>,
    pub operations: &'static [Operation],
}

impl FieldMeta {
    /// Both ends must authorize the operation. A multiplier is a unitless
    /// scale, or a compatible linear RGB tint applied component-wise.
    pub fn check(&self, field: &FieldDefinition, op: Operation) -> Result<()> {
        ensure(self.kind == field.kind(), "incompatible value types")?;
        ensure(
            self.operations.contains(&op) && field.operations.contains(&op),
            "operation not permitted",
        )?;
        if op == Operation::Multiply {
            ensure(
                field.unit.is_empty()
                    && (field.semantic == "scale"
                        || (self.kind == ValueKind::Color && self.semantic == field.semantic)),
                "expected a dimensionless scale",
            )
        } else {
            ensure(field.unit == self.unit, "incompatible units")?;
            ensure(field.semantic == self.semantic, "incompatible semantics")
        }
    }
}

/// A Rust profile has no ECS identity. Only explicitly selected fields are exported.
pub trait NativeProfile: Default {
    const KEY: &'static str;
    const VERSION: u32;
    fn definition() -> Definition;
    fn fields(&self) -> Vec<ProfileField>;

    fn type_key() -> TypeKey {
        TypeKey::Native(Self::KEY.into())
    }
    fn group(&self, id: impl Into<String>) -> ProfileGroup {
        ProfileGroup {
            id: id.into(),
            type_key: Self::type_key(),
            version: Self::VERSION,
            fields: self.fields(),
        }
    }
}

pub struct SourceField<P, T> {
    pub meta: FieldMeta,
    pub read: fn(&P) -> T,
}

impl<P: NativeProfile, T: SlotValue> SourceField<P, T> {
    /// Rust enforces the shared value type. The same semantic and operation
    /// checks as for data-defined rules still apply.
    pub fn bind<C: BindingTarget>(
        &self,
        target: TargetField<C, T>,
        operation: Operation,
        weight: f32,
    ) -> Result<BindingRule> {
        ensure(weight.is_finite(), "non-finite binding weight")?;
        target
            .meta
            .check(&self.definition(&P::default()), operation)?;
        Ok(BindingRule {
            source: self.meta.key.into(),
            target: TargetKey::new(C::KEY, target.meta.key),
            operation,
            weight,
        })
    }

    pub fn slot(&self, table: &CompiledTable, group: &str) -> Result<Slot<T>> {
        let definition = table.group_definition(group)?;
        ensure(
            definition.key == P::type_key() && definition.version == P::VERSION,
            "wrong native profile or version",
        )?;
        table.slot(group, self.meta.key)
    }

    pub fn definition(&self, defaults: &P) -> FieldDefinition {
        let mut field = FieldDefinition::new(self.meta.key, (self.read)(defaults).into_value());
        field.semantic = self.meta.semantic.into();
        field.unit = self.meta.unit.into();
        field.min = self.meta.min;
        field.max = self.meta.max;
        field.operations = self.meta.operations.to_vec();
        field
    }

    pub fn constant(&self, profile: &P) -> ProfileField {
        ProfileField {
            key: self.meta.key.into(),
            enabled: true,
            source: FieldSource::Constant((self.read)(profile).into_value()),
        }
    }
}

/// Conversion at the component boundary only. A color never occupies a Vec3 slot.
pub trait FieldStorage<T> {
    fn load(self) -> T;
    fn store(value: T) -> Self;
}

impl<T> FieldStorage<T> for T {
    fn load(self) -> T {
        self
    }
    fn store(value: T) -> Self {
        value
    }
}

impl FieldStorage<LinearColor> for [f32; 3] {
    fn load(self) -> LinearColor {
        LinearColor(self)
    }
    fn store(value: LinearColor) -> Self {
        value.0
    }
}

/// Transform::rotation uses fixed X, Y, Z axes, in radians.
impl FieldStorage<Quat> for [f32; 3] {
    fn load(self) -> Quat {
        Quat::from_euler(EulerRot::XYZEx, self[0], self[1], self[2])
    }
    fn store(value: Quat) -> Self {
        let (x, y, z) = value.normalize().to_euler(EulerRot::XYZEx);
        [x, y, z]
    }
}

pub struct TargetField<C, T> {
    pub meta: FieldMeta,
    pub read: fn(&C) -> T,
    pub write: fn(&mut C, T),
}

impl<C, T: SlotValue> TargetField<C, T> {
    pub fn validate(&self, component: &C) -> Result<()> {
        let value = (self.read)(component).into_value();
        let inside =
            |n: f64| self.meta.min.is_none_or(|x| n >= x) && self.meta.max.is_none_or(|x| n <= x);
        let in_range = match &value {
            Value::Float(x) | Value::Angle(x) => inside(f64::from(*x)),
            Value::Int(x) => inside(f64::from(*x)),
            Value::Color(v) | Value::Vec3(v) => v.iter().all(|x| inside(f64::from(*x))),
            Value::Vec2(v) => v.iter().all(|x| inside(f64::from(*x))),
            Value::Vec4(v) => v.iter().all(|x| inside(f64::from(*x))),
            _ => true,
        };
        value
            .validate()
            .and_then(|()| ensure(in_range, "outside target range"))
            .map_err(|e| Error(format!("field '{}': {e}", self.meta.key)))
    }
}
