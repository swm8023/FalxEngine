//! Generic gameplay entity components (`GameplayTags`, `GameplayProps`, `GameplayValue`).

use crate::ecs::Component;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

/// Dynamic value stored in entity `GameplayProps` and cross-map `GameInstance`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", content = "value", rename_all = "snake_case")]
pub enum GameplayValue {
    Bool(bool),
    Int(i64),
    Float(f64),
    String(String),
    Vec3([f32; 3]),
}

impl GameplayValue {
    pub fn as_bool(&self) -> Option<bool> {
        match self {
            Self::Bool(b) => Some(*b),
            _ => None,
        }
    }

    pub fn as_int(&self) -> Option<i64> {
        match self {
            Self::Int(i) => Some(*i),
            Self::Float(f) => Some(*f as i64),
            _ => None,
        }
    }

    pub fn as_float(&self) -> Option<f64> {
        match self {
            Self::Float(f) => Some(*f),
            Self::Int(i) => Some(*i as f64),
            _ => None,
        }
    }

    pub fn as_str(&self) -> Option<&str> {
        match self {
            Self::String(s) => Some(s.as_str()),
            _ => None,
        }
    }

    pub fn as_vec3(&self) -> Option<[f32; 3]> {
        match self {
            Self::Vec3(v) => Some(*v),
            _ => None,
        }
    }
}

/// Set of string gameplay tags attached to any entity for `world.find_by_tag(...)` queries.
#[derive(Component, Clone, Debug, Default, PartialEq, Eq)]
pub struct GameplayTags(pub BTreeSet<String>);

impl GameplayTags {
    pub fn add(&mut self, tag: impl Into<String>) -> bool {
        self.0.insert(tag.into())
    }

    pub fn remove(&mut self, tag: &str) -> bool {
        self.0.remove(tag)
    }

    pub fn has(&self, tag: &str) -> bool {
        self.0.contains(tag)
    }
}

/// Generic key-value properties attached to any entity (e.g. HP, score, patrol speed).
#[derive(Component, Clone, Debug, Default, PartialEq)]
pub struct GameplayProps(pub BTreeMap<String, GameplayValue>);

impl GameplayProps {
    pub fn set(&mut self, key: impl Into<String>, value: GameplayValue) {
        self.0.insert(key.into(), value);
    }

    pub fn get(&self, key: &str) -> Option<&GameplayValue> {
        self.0.get(key)
    }

    pub fn remove(&mut self, key: &str) -> Option<GameplayValue> {
        self.0.remove(key)
    }
}
