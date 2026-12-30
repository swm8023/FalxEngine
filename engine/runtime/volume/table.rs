use super::{
    CompiledTrack, Definition, FieldDefinition, FieldSource, Profile, ProfileGroup, SlotValue,
    TypeKey, Value, schema::valid_key, value::Sample,
};
use crate::{
    fileloader::uid::AssetUid,
    foundation::{Error, Result, ensure},
};
use std::{
    collections::{BTreeMap, BTreeSet},
    hash::{Hash, Hasher},
    marker::PhantomData,
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
};

/// Local to one immutable table generation. Persist the group string instead.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct GroupId {
    pub(super) generation: u64,
    pub(super) index: usize,
}

impl GroupId {
    pub fn generation(self) -> u64 {
        self.generation
    }
}

/// Resolved once when binding. Slot<Value> is the checked dynamic equivalent.
#[derive(Debug)]
pub struct Slot<T> {
    pub(super) group: GroupId,
    pub(super) index: usize,
    marker: PhantomData<fn() -> T>,
}

// Equality and hashing identify addresses, including slots for floats and
// other value types which cannot themselves implement Eq and Hash.
impl<T> PartialEq for Slot<T> {
    fn eq(&self, other: &Self) -> bool {
        self.group == other.group && self.index == other.index
    }
}
impl<T> Eq for Slot<T> {}
impl<T> Hash for Slot<T> {
    fn hash<H: Hasher>(&self, state: &mut H) {
        (self.group, self.index).hash(state)
    }
}
impl<T> Copy for Slot<T> {}
impl<T> Clone for Slot<T> {
    fn clone(&self) -> Self {
        *self
    }
}

impl<T> Slot<T> {
    pub fn group(self) -> GroupId {
        self.group
    }
    pub fn generation(self) -> u64 {
        self.group.generation
    }
    pub fn untyped(self) -> Slot<Value> {
        Slot {
            group: self.group,
            index: self.index,
            marker: PhantomData,
        }
    }
}

#[derive(Debug)]
pub(super) struct Layout {
    pub generation: u64,
    pub groups: Vec<(String, Arc<Definition>)>,
}

impl Layout {
    pub fn field<T>(&self, slot: Slot<T>) -> Result<&FieldDefinition> {
        ensure(slot.generation() == self.generation, "stale volume slot")?;
        Ok(&self.groups[slot.group.index].1.fields[slot.index])
    }
}

#[derive(Debug)]
pub(super) enum Input {
    Disabled,
    Constant(Sample),
    Animated(usize),
}

impl Input {
    pub fn enabled(&self) -> bool {
        !matches!(self, Self::Disabled)
    }
}

#[derive(Debug)]
pub(super) struct CompiledProfile {
    version: u32,
    pub groups: BTreeMap<usize, Vec<Option<Input>>>,
}

/// Built atomically from the currently ready asset set. Share with Arc. Every
/// successful compilation creates a new runtime generation, even at the same
/// authoring version. Old slots work only against snapshots of the old table.
#[derive(Debug)]
pub struct CompiledTable {
    pub(super) layout: Arc<Layout>,
    definitions: BTreeMap<TypeKey, Arc<Definition>>,
    group_by_name: BTreeMap<String, usize>,
    pub(super) profiles: BTreeMap<AssetUid, CompiledProfile>,
    pub(super) tracks: Vec<CompiledTrack>,
}

impl CompiledTable {
    pub fn compile(definitions: &[Definition], profiles: &[Profile]) -> Result<Self> {
        Self::compile_with_groups(definitions, profiles, &[])
    }

    /// Consumers can declare groups with no Profile yet, e.g. a project baseline.
    /// Each tuple is (stable group name, definition key, required version).
    pub fn compile_with_groups(
        definitions: &[Definition],
        profiles: &[Profile],
        groups: &[(&str, &TypeKey, u32)],
    ) -> Result<Self> {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        let mut registry = BTreeMap::new();
        for def in definitions {
            def.validate()?;
            if registry
                .insert(def.key.clone(), Arc::new(def.clone()))
                .is_some()
            {
                return Err(Error(format!("duplicate volume definition {:?}", def.key)));
            }
        }
        let mut layouts = Vec::new();
        let mut group_by_name = BTreeMap::new();
        let mut declare = |name: &str, key: &TypeKey, version: u32| -> Result<usize> {
            ensure(valid_key(name), "invalid group key")?;
            let def = registry
                .get(key)
                .ok_or_else(|| Error(format!("unknown definition {key:?}")))?;
            if def.version != version {
                return Err(Error(format!(
                    "definition {key:?} version {version} required, found {}",
                    def.version
                )));
            }
            let index = *group_by_name.entry(name.to_owned()).or_insert_with(|| {
                layouts.push((name.to_owned(), def.clone()));
                layouts.len() - 1
            });
            if layouts[index].1.key != *key {
                return Err(Error(format!(
                    "group type conflict: {:?} and {key:?}",
                    layouts[index].1.key
                )));
            }
            Ok(index)
        };
        for &(id, key, version) in groups {
            declare(id, key, version).map_err(|e| Error(format!("group '{id}': {e}")))?;
        }
        let mut compiled = BTreeMap::new();
        let mut tracks = Vec::new();
        for profile in profiles {
            let uid = profile.uid;
            if uid.is_nil() || profile.version == 0 || compiled.contains_key(&uid) {
                return Err(Error(format!(
                    "invalid or duplicate profile {uid} version {}",
                    profile.version
                )));
            }
            let mut groups = BTreeMap::new();
            for group in &profile.groups {
                let context = |e: Error| {
                    Error(format!(
                        "profile {uid} version {} group '{}': {e}",
                        profile.version, group.id
                    ))
                };
                let index = declare(&group.id, &group.type_key, group.version).map_err(context)?;
                ensure(!groups.contains_key(&index), "duplicate group").map_err(context)?;
                let inputs = compile_fields(&registry[&group.type_key], group, &mut tracks)
                    .map_err(context)?;
                groups.insert(index, inputs);
            }
            compiled.insert(
                uid,
                CompiledProfile {
                    version: profile.version,
                    groups,
                },
            );
        }
        Ok(Self {
            layout: Arc::new(Layout {
                generation: NEXT.fetch_add(1, Ordering::Relaxed),
                groups: layouts,
            }),
            definitions: registry,
            group_by_name,
            profiles: compiled,
            tracks,
        })
    }

    pub fn generation(&self) -> u64 {
        self.layout.generation
    }
    pub fn definition(&self, key: &TypeKey) -> Option<&Definition> {
        self.definitions.get(key).map(Arc::as_ref)
    }
    pub fn profile_version(&self, uid: AssetUid) -> Option<u32> {
        self.profiles.get(&uid).map(|p| p.version)
    }

    /// None is omitted, Some(false) is an authored but disabled field.
    pub fn field_enabled<T>(&self, uid: AssetUid, slot: Slot<T>) -> Result<Option<bool>> {
        self.layout.field(slot)?;
        let profile = self
            .profiles
            .get(&uid)
            .ok_or_else(|| Error(format!("unknown profile {uid}")))?;
        Ok(profile
            .groups
            .get(&slot.group.index)
            .and_then(|fields| fields[slot.index].as_ref())
            .map(Input::enabled))
    }
    pub fn group_id(&self, name: &str) -> Result<GroupId> {
        let &index = self
            .group_by_name
            .get(name)
            .ok_or_else(|| Error(format!("unknown volume group '{name}'")))?;
        Ok(GroupId {
            generation: self.generation(),
            index,
        })
    }
    pub fn group_definition(&self, name: &str) -> Result<&Definition> {
        Ok(&self.layout.groups[self.group_id(name)?.index].1)
    }
    pub fn field<T>(&self, slot: Slot<T>) -> Result<&FieldDefinition> {
        self.layout.field(slot)
    }
    pub fn slot<T: SlotValue>(&self, group: &str, key: &str) -> Result<Slot<T>> {
        let id = self.group_id(group)?;
        let fields = &self.layout.groups[id.index].1.fields;
        let index = fields
            .iter()
            .position(|field| field.key == key)
            .ok_or_else(|| Error(format!("group '{group}' missing field '{key}'")))?;
        let kind = fields[index].kind();
        if let Some(required) = T::KIND
            && required != kind
        {
            return Err(Error(format!(
                "group '{group}' field '{key}': expected {required:?}, found {kind:?}"
            )));
        }
        Ok(Slot {
            group: id,
            index,
            marker: PhantomData,
        })
    }
    pub fn baseline(&self, group: &str) -> Result<Baseline> {
        let id = self.group_id(group)?;
        let definition = self.layout.groups[id.index].1.clone();
        let values = definition
            .fields
            .iter()
            .map(|f| f.default.clone())
            .collect();
        Ok(Baseline {
            group: id,
            definition,
            values,
        })
    }
}

fn compile_fields(
    def: &Definition,
    group: &ProfileGroup,
    tracks: &mut Vec<CompiledTrack>,
) -> Result<Vec<Option<Input>>> {
    let mut seen = BTreeSet::new();
    let mut inputs: Vec<_> = (0..def.fields.len()).map(|_| None).collect();
    for field in &group.fields {
        let context = |e: Error| Error(format!("field '{}': {e}", field.key));
        ensure(seen.insert(&field.key), "duplicate field").map_err(context)?;
        let Some(index) = def.fields.iter().position(|f| f.key == field.key) else {
            return Err(context(Error("unknown field".into())));
        };
        let meta = &def.fields[index];
        if !field.enabled {
            inputs[index] = Some(Input::Disabled);
        }
        match &field.source {
            FieldSource::Constant(value) => {
                meta.validate_value(value).map_err(context)?;
                if field.enabled {
                    inputs[index] = Some(Input::Constant(Sample::from(value)))
                }
            }
            FieldSource::Track(track) => {
                if !field.enabled && track.keys.is_empty() {
                    continue;
                }
                let compiled = track.compile(meta).map_err(context)?;
                if !field.enabled {
                    continue;
                }
                inputs[index] = Some(if let Some(value) = compiled.constant() {
                    Input::Constant(value.clone())
                } else {
                    tracks.push(compiled);
                    Input::Animated(tracks.len() - 1)
                });
            }
        }
    }
    Ok(inputs)
}

/// Starts at definition defaults. Replace individual slots with effective
/// consumer values (or binding operation identities) before evaluating.
#[derive(Clone, Debug)]
pub struct Baseline {
    pub(super) group: GroupId,
    definition: Arc<Definition>,
    pub(super) values: Vec<Value>,
}

impl Baseline {
    pub fn group(&self) -> GroupId {
        self.group
    }
    pub fn set<T: SlotValue>(&mut self, slot: Slot<T>, value: T) -> Result<()> {
        ensure(
            self.group == slot.group,
            "stale slot or wrong baseline group",
        )?;
        let field = &self.definition.fields[slot.index];
        let value = value.into_value();
        field
            .validate_value(&value)
            .map_err(|e| Error(format!("baseline field '{}': {e}", field.key)))?;
        self.values[slot.index] = value;
        Ok(())
    }
}
