//! Persistent declarations and cold-path matching shared by Cook, editors and runtime.
use crate::{
    ecs::Component,
    fileloader::ecs_asset::{FalxComponent, Registry},
    foundation::{Error, Result, ensure},
    scene::{SoftEntityRef, VolumeListener},
    volume::{CompiledTable, Definition, Operation, Slot, Value},
};
use serde::{Deserialize, Serialize};
use std::{collections::BTreeMap, fmt::Debug};

#[derive(Component, FalxComponent, Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[component(summary_tick)]
#[falx(
    key = "falx.volume_binding",
    column_with = crate::scene::components::columns::owned::<Self>(),
    addable,
    label = "Volume Binding",
    category = "环境"
)]
#[serde(default, deny_unknown_fields)]
pub struct VolumeBinding {
    pub declarations: Vec<BindingDeclaration>,
}

impl VolumeBinding {
    /// Structural checks do not require a mounted target or a ready table.
    pub fn validate(&self) -> Result<()> {
        for (i, declaration) in self.declarations.iter().enumerate() {
            declaration
                .validate()
                .map_err(|e| Error(format!("declaration {i}: {e}")))?;
        }
        Ok(())
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BindingDeclaration {
    pub group: String,
    #[serde(default)]
    pub target: SoftEntityRef,
    /// None follows the target listener. Local addresses here belong to the declaration.
    pub sampling: Option<VolumeListener>,
    /// Each accepted key implies a same-name Override. Never populated during loading.
    #[serde(default)]
    pub accepted: Vec<TargetKey>,
    /// Disable a destination without discarding an accepted or manual rule.
    #[serde(default)]
    pub disabled: Vec<TargetKey>,
    /// A manual rule supersedes this declaration's automatic mapping to the same key.
    #[serde(default)]
    pub rules: Vec<BindingRule>,
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TargetKey {
    pub component: String,
    pub field: String,
}

impl TargetKey {
    pub fn new(component: &str, field: &str) -> Self {
        Self {
            component: component.into(),
            field: field.into(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BindingRule {
    pub source: String,
    pub target: TargetKey,
    pub operation: Operation,
    #[serde(default = "one")]
    pub weight: f32,
}

fn one() -> f32 {
    1.
}

impl BindingDeclaration {
    pub fn validate(&self) -> Result<()> {
        self.target.validate()?;
        if let Some(anchor) = self.sampling.as_ref().and_then(|s| s.anchor.as_ref()) {
            anchor.validate()?;
        }
        let valid = |k: &str| {
            !k.is_empty() && !k.contains(char::is_whitespace) && !k.contains(char::is_control)
        };
        ensure(valid(&self.group), "invalid group key")?;
        for key in self
            .accepted
            .iter()
            .chain(&self.disabled)
            .chain(self.rules.iter().map(|r| &r.target))
        {
            ensure(
                valid(&key.component) && valid(&key.field),
                "invalid binding target key",
            )?;
        }
        for rule in &self.rules {
            ensure(
                valid(&rule.source) && rule.weight.is_finite(),
                "invalid binding source or weight",
            )?;
        }
        Ok(())
    }

    /// Only new, enabled, unclaimed candidates. Display labels have no bearing on identity.
    pub fn preview(
        &self,
        definition: &Definition,
        registry: &Registry,
        component: &str,
    ) -> Result<Vec<TargetKey>> {
        let mut result = Vec::new();
        for target in registry.get(component)?.targets {
            let key = TargetKey::new(component, target.key);
            if !self.accepted.contains(&key)
                && !self.disabled.contains(&key)
                && !self.rules.iter().any(|r| r.target == key)
                && definition.fields.iter().any(|field| {
                    field.key == key.field && target.check(field, Operation::Override).is_ok()
                })
            {
                result.push(key);
            }
        }
        Ok(result)
    }

    pub fn accept(
        &mut self,
        definition: &Definition,
        registry: &Registry,
        key: TargetKey,
    ) -> Result<()> {
        ensure(
            self.preview(definition, registry, &key.component)?
                .contains(&key),
            "not an available automatic mapping",
        )?;
        self.accepted.push(key);
        Ok(())
    }

    pub(super) fn mappings(
        &self,
        table: &CompiledTable,
        registry: &Registry,
    ) -> Result<Vec<Mapping>> {
        self.validate()?;
        table.group_id(&self.group)?;
        for key in &self.disabled {
            registry.target(&key.component, &key.field)?;
        }
        let automatic = self
            .accepted
            .iter()
            .filter(|target| !self.rules.iter().any(|r| &r.target == *target))
            .map(|target| BindingRule {
                source: target.field.clone(),
                target: target.clone(),
                operation: Operation::Override,
                weight: 1.,
            });
        let mut mappings = Vec::new();
        for (explicit, mut rule) in automatic
            .map(|r| (false, r))
            .chain(self.rules.iter().cloned().map(|r| (true, r)))
        {
            let key = &rule.target;
            let target = registry.target(&key.component, &key.field)?;
            let slot = table.slot::<Value>(&self.group, &rule.source)?;
            target
                .check(table.field(slot)?, rule.operation)
                .map_err(|e| {
                    Error(format!(
                        "{}.{} -> {}.{} {:?}: {e}",
                        self.group, rule.source, key.component, key.field, rule.operation
                    ))
                })?;
            if self.disabled.contains(key) {
                continue;
            }
            rule.weight = if rule.operation == Operation::Lerp {
                rule.weight.clamp(0., 1.)
            } else {
                1.
            };
            mappings.push(Mapping {
                group: self.group.clone(),
                rule,
                slot,
                explicit,
            });
        }
        Ok(mappings)
    }
}

/// Resolve all declarations for ONE concrete target. The caller canonicalizes
/// sampling identities (including placement-relative anchors and layer masks).
/// Cook can pass source paths as owners. Runtime uses world-local entity handles.
pub struct ActiveBinding<'a, O, S> {
    pub owner: O,
    pub sample: S,
    pub declaration: &'a BindingDeclaration,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Mapping {
    pub group: String,
    pub rule: BindingRule,
    pub slot: Slot<Value>,
    pub explicit: bool,
}

#[derive(Debug)]
pub struct Selection<O, S> {
    pub mapping: Mapping,
    pub owners: Vec<O>,
    pub sample: S,
}

#[derive(Debug)]
pub struct Resolution<O, S> {
    /// At most one winner per field. Ambiguous fields are absent from this list.
    pub fields: Vec<Selection<O, S>>,
    pub conflicts: BTreeMap<TargetKey, Vec<Selection<O, S>>>,
}

impl<O: Debug, S> Resolution<O, S> {
    /// Authoring and Cook reject ambiguity. Runtime can still use unaffected fields.
    pub fn check_conflicts(&self) -> Result<()> {
        if let Some((key, writers)) = self.conflicts.first_key_value() {
            let owners: Vec<_> = writers.iter().flat_map(|writer| &writer.owners).collect();
            return Err(Error(format!(
                "conflicting bindings for {}.{} from {owners:?}",
                key.component, key.field
            )));
        }
        Ok(())
    }
}

pub fn resolve<'a, O: Debug + Eq + Clone, S: Eq + Clone>(
    table: &CompiledTable,
    registry: &Registry,
    declarations: impl IntoIterator<Item = ActiveBinding<'a, O, S>>,
) -> Result<Resolution<O, S>> {
    let mut candidates = BTreeMap::<TargetKey, Vec<Selection<O, S>>>::new();
    for ActiveBinding {
        owner,
        sample,
        declaration,
    } in declarations
    {
        let mappings = declaration.mappings(table, registry).map_err(|e| {
            Error(format!(
                "owner {owner:?} group '{}': {e}",
                declaration.group
            ))
        })?;
        for mapping in mappings {
            let writers = candidates.entry(mapping.rule.target.clone()).or_default();
            // Priority belongs to a mapping, not its identity. An identical
            // auto/explicit pair must keep both owners regardless of arrival order.
            if let Some(same) = writers.iter_mut().find(|w| {
                w.sample == sample
                    && w.mapping.slot == mapping.slot
                    && w.mapping.rule == mapping.rule
            }) {
                same.mapping.explicit |= mapping.explicit;
                if !same.owners.contains(&owner) {
                    same.owners.push(owner.clone());
                }
            } else {
                writers.push(Selection {
                    mapping,
                    owners: vec![owner.clone()],
                    sample: sample.clone(),
                });
            }
        }
    }
    let mut result = Resolution {
        fields: Vec::new(),
        conflicts: BTreeMap::new(),
    };
    for (key, mut writers) in candidates {
        if writers.iter().any(|writer| writer.mapping.explicit) {
            writers.retain(|writer| writer.mapping.explicit);
        }
        if writers.len() == 1 {
            result.fields.push(writers.pop().unwrap());
        } else {
            result.conflicts.insert(key, writers);
        }
    }
    Ok(result)
}
