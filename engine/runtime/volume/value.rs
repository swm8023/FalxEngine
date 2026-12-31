use super::FieldDefinition;
use crate::{
    fileloader::uid::AssetUid,
    foundation::{Result, ensure},
};
use glam::Quat;
use serde::{Deserialize, Serialize};
use std::convert::identity;

/// Radians. Distinct from Float even for native consumers.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Angle(pub f32);

/// Linear RGB. Values above 1 are preserved throughout sampling.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LinearColor(pub [f32; 3]);

/// Value is the checked dynamic form. Native slots distinguish even layout-compatible kinds.
pub trait SlotValue: Sized {
    const KIND: Option<ValueKind>;
    fn read(value: &Value) -> Option<Self>;
    fn into_value(self) -> Value;
}

macro_rules! value_types {
    ($($kind:ident($storage:ty) => $ty:ty, $read:path);+ $(;)?) => {
        #[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
        #[serde(rename_all = "snake_case")]
        pub enum Value { $($kind($storage)),+ }

        #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
        #[serde(rename_all = "snake_case")]
        pub enum ValueKind { $($kind),+ }

        impl Value {
            pub fn kind(&self) -> ValueKind {
                match self { $(Self::$kind(_) => ValueKind::$kind),+ }
            }
        }
        $(
            impl SlotValue for $ty {
                const KIND: Option<ValueKind> = Some(ValueKind::$kind);
                fn read(value: &Value) -> Option<Self> {
                    if let Value::$kind(x) = value { Some($read(x.clone())) } else { None }
                }
                fn into_value(self) -> Value { Value::$kind(self.into()) }
            }
        )+
    };
}

value_types! {
    Float(f32) => f32, identity;
    Int(i32) => i32, identity;
    Vec2([f32; 2]) => [f32; 2], identity;
    Vec3([f32; 3]) => [f32; 3], identity;
    Vec4([f32; 4]) => [f32; 4], identity;
    Color([f32; 3]) => LinearColor, LinearColor;
    Angle(f32) => Angle, Angle;
    Quaternion([f32; 4]) => Quat, Quat::from_array;
    Bool(bool) => bool, identity;
    Enum(String) => String, identity;
    Resource(AssetUid) => AssetUid, identity;
}

impl From<Angle> for f32 {
    fn from(x: Angle) -> Self {
        x.0
    }
}
impl From<LinearColor> for [f32; 3] {
    fn from(x: LinearColor) -> Self {
        x.0
    }
}

impl SlotValue for Value {
    const KIND: Option<ValueKind> = None;
    fn read(value: &Value) -> Option<Self> {
        Some(value.clone())
    }
    fn into_value(self) -> Value {
        self
    }
}

impl ValueKind {
    pub fn discrete(self) -> bool {
        matches!(self, Self::Bool | Self::Enum | Self::Resource)
    }

    pub fn linear(self) -> bool {
        matches!(
            self,
            Self::Float | Self::Int | Self::Vec2 | Self::Vec3 | Self::Vec4 | Self::Color
        )
    }
}

impl Value {
    pub fn validate(&self) -> Result<()> {
        match self {
            Self::Quaternion(q) => {
                let length = Quat::from_array(*q).length();
                ensure(length.is_finite() && length > 0., "invalid quaternion")
            }
            Self::Resource(uid) => ensure(!uid.is_nil(), "nil resource UID"),
            Self::Enum(key) => ensure(!key.trim().is_empty(), "empty enum key"),
            _ => ensure(self.components_in_range(None, None), "non-finite component"),
        }
    }

    pub(super) fn components_in_range(&self, min: Option<f64>, max: Option<f64>) -> bool {
        let inside =
            |n: f64| n.is_finite() && min.is_none_or(|lo| n >= lo) && max.is_none_or(|hi| n <= hi);
        let valid = |&x: &f32| inside(f64::from(x));
        match self {
            Self::Float(x) | Self::Angle(x) => valid(x),
            Self::Int(x) => inside(f64::from(*x)),
            Self::Vec2(v) => v.iter().all(valid),
            Self::Vec3(v) | Self::Color(v) => v.iter().all(valid),
            Self::Vec4(v) => v.iter().all(valid),
            _ => true,
        }
    }

    /// Final single blend for binding Lerp. Callers gate resource switches on residency.
    pub fn blend(&self, other: &Self, weight: f32) -> Result<Self> {
        ensure(self.kind() == other.kind(), "blend value kind mismatch")?;
        ensure(weight.is_finite(), "non-finite blend weight")?;
        self.validate()?;
        other.validate()?;
        let alpha = weight.clamp(0., 1.) as f64;
        if self.kind().discrete() {
            return Ok(if alpha >= 0.5 {
                other.clone()
            } else {
                self.clone()
            });
        }
        Ok(Sample::from_continuous(self)
            .blend(Sample::from_continuous(other), alpha)
            .finish_with(self.kind(), &[]))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum DiscreteSample {
    Bool(bool),
    Enum(u16),
    Resource(AssetUid),
}

/// All intermediate numeric values, including Int, keep their fractional parts.
/// Enum values store their choice index so `Sample` is `Copy` with zero heap
/// allocations during evaluation. The compiled field definition selects packing
/// only at compilation and publication boundaries.
#[derive(Clone, Copy, Debug)]
pub(super) enum Sample {
    Linear([f64; 4]),
    Angle(f64),
    Rotation(Quat),
    Discrete(DiscreteSample),
}

impl Sample {
    fn from_continuous(value: &Value) -> Self {
        match *value {
            Value::Float(x) => Self::Linear([x as f64, 0., 0., 0.]),
            Value::Int(x) => Self::Linear([x as f64, 0., 0., 0.]),
            Value::Vec2([x, y]) => Self::Linear([x as f64, y as f64, 0., 0.]),
            Value::Vec3([x, y, z]) | Value::Color([x, y, z]) => {
                Self::Linear([x as f64, y as f64, z as f64, 0.])
            }
            Value::Vec4(v) => Self::Linear(v.map(f64::from)),
            Value::Angle(x) => Self::Angle(x as f64),
            Value::Quaternion(q) => Self::Rotation(Quat::from_array(q).normalize()),
            _ => unreachable!("non-continuous volume value"),
        }
    }

    pub fn from_validated(field: &FieldDefinition, value: &Value) -> Self {
        match value {
            Value::Bool(b) => Self::Discrete(DiscreteSample::Bool(*b)),
            Value::Enum(key) => {
                let index = field
                    .choices
                    .iter()
                    .position(|choice| choice == key)
                    .expect("validated enum choice");
                Self::Discrete(DiscreteSample::Enum(index as u16))
            }
            Value::Resource(uid) => Self::Discrete(DiscreteSample::Resource(*uid)),
            _ => Self::from_continuous(value),
        }
    }

    pub fn finish(self, field: &FieldDefinition) -> Value {
        self.finish_with(field.kind(), &field.choices)
    }

    pub fn finish_with(self, kind: ValueKind, choices: &[String]) -> Value {
        match self {
            Self::Linear(v) => {
                let [x, y, z, w] = v.map(|x| x as f32);
                match kind {
                    ValueKind::Float => Value::Float(x),
                    // Convex combinations of validated i32 endpoints stay in the i32 range.
                    ValueKind::Int => Value::Int(v[0].round() as i32),
                    ValueKind::Vec2 => Value::Vec2([x, y]),
                    ValueKind::Vec3 => Value::Vec3([x, y, z]),
                    ValueKind::Vec4 => Value::Vec4([x, y, z, w]),
                    ValueKind::Color => Value::Color([x, y, z]),
                    _ => unreachable!("compiled numeric field"),
                }
            }
            Self::Angle(x) => Value::Angle(x as f32),
            Self::Rotation(q) => Value::Quaternion(q.to_array()),
            Self::Discrete(d) => match d {
                DiscreteSample::Bool(b) => Value::Bool(b),
                DiscreteSample::Enum(i) => Value::Enum(choices[i as usize].clone()),
                DiscreteSample::Resource(uid) => Value::Resource(uid),
            },
        }
    }

    pub fn blend(self, other: Self, alpha: f64) -> Self {
        if alpha <= 0. {
            return self;
        }
        if alpha >= 1. {
            return other;
        }
        match (self, other) {
            (Self::Linear(a), Self::Linear(b)) => {
                Self::Linear(std::array::from_fn(|i| a[i] * (1. - alpha) + b[i] * alpha))
            }
            (Self::Angle(a), Self::Angle(b)) => {
                use std::f64::consts::{PI, TAU};
                // Do not change the representation of an angle on a direct arc.
                if (b - a).abs() <= PI {
                    return Self::Angle(a + (b - a) * alpha);
                }
                let wrap = |x: f64| (x + PI).rem_euclid(TAU) - PI;
                Self::Angle(wrap(a + wrap(b - a) * alpha))
            }
            (Self::Rotation(a), Self::Rotation(b)) => {
                Self::Rotation(a.slerp(b, alpha as f32).normalize())
            }
            (Self::Discrete(_), Self::Discrete(_)) => {
                if alpha >= 0.5 {
                    other
                } else {
                    self
                }
            }
            _ => unreachable!("compiled field kind mismatch"),
        }
    }
}
