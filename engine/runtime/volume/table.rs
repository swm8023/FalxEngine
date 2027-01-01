use super::{
    CompiledTrack, Definition, FieldDefinition, FieldSource, Profile, ProfileGroup, SlotValue,
    TypeKey, Value, schema::valid_key, value::Sample,
};
use crate::{
    fileloader::uid::AssetUid,
    foundation::{Error, Result, ensure, hash::FixedHasher},
};
use std::{
    collections::{BTreeMap, BTreeSet, HashMap},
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
    pub(crate) fn index(self) -> usize {
        self.index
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

#[derive(Clone, Copy, Debug)]
pub(super) enum EnabledInput {
    Constant(Sample),
    Animated(usize),
}

#[derive(Debug)]
pub(super) struct CompiledGroup {
    pub enabled: Vec<(u16, EnabledInput)>,
    pub disabled: Vec<u16>,
    pub has_tracks: bool,
}

impl CompiledGroup {
    pub fn enabled_input(&self, field: usize) -> Option<EnabledInput> {
        let key = field as u16;
        self.enabled
            .binary_search_by_key(&key, |&(index, _)| index)
            .ok()
            .map(|pos| self.enabled[pos].1)
    }

    pub fn is_disabled(&self, field: usize) -> bool {
        self.disabled.binary_search(&(field as u16)).is_ok()
    }
}

#[derive(Debug)]
pub(super) struct CompiledProfile {
    version: u32,
    pub groups: Box<[Option<CompiledGroup>]>,
}

impl CompiledProfile {
    #[inline]
    pub fn group(&self, index: usize) -> Option<&CompiledGroup> {
        self.groups.get(index).and_then(Option::as_ref)
    }
}

/// Built atomically from the currently ready asset set. Share with Arc.
/// `layout_generation` changes only when the group list or any group's
/// `Definition` changes (when compiled via `compile_with_previous`), while
/// `data_revision` increments on every compilation so profile/track caches
/// always observe profile swaps without forcing binding rebinds.
#[derive(Debug)]
pub struct CompiledTable {
    pub(super) layout: Arc<Layout>,
    data_revision: u64,
    definitions: BTreeMap<TypeKey, Arc<Definition>>,
    group_by_name: BTreeMap<String, usize>,
    group_has_tracks: Vec<bool>,
    pub(super) profiles: HashMap<AssetUid, CompiledProfile, FixedHasher>,
    pub(super) tracks: Vec<CompiledTrack>,
}

impl CompiledTable {
    pub fn compile(definitions: &[Definition], profiles: &[Profile]) -> Result<Self> {
        Self::compile_with_previous(definitions, profiles, &[], None)
    }

    /// Consumers can declare groups with no Profile yet, e.g. a project baseline.
    /// Each tuple is (stable group name, definition key, required version).
    pub fn compile_with_groups(
        definitions: &[Definition],
        profiles: &[Profile],
        groups: &[(&str, &TypeKey, u32)],
    ) -> Result<Self> {
        Self::compile_with_previous(definitions, profiles, groups, None)
    }

    /// Like `compile_with_groups`, but preserves `previous`'s `layout_generation`
    /// and group indices when the set of group names and every group `Definition`
    /// are identical. Always allocates a fresh `data_revision`.
    pub fn compile_with_previous(
        definitions: &[Definition],
        profiles: &[Profile],
        groups: &[(&str, &TypeKey, u32)],
        previous: Option<&Self>,
    ) -> Result<Self> {
        static NEXT_LAYOUT: AtomicU64 = AtomicU64::new(1);
        static NEXT_DATA: AtomicU64 = AtomicU64::new(1);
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
        let mut seen_profiles = BTreeSet::new();
        for profile in profiles {
            let uid = profile.uid;
            if uid.is_nil() || profile.version == 0 || !seen_profiles.insert(uid) {
                return Err(Error(format!(
                    "invalid or duplicate profile {uid} version {}",
                    profile.version
                )));
            }
            let mut seen_groups = BTreeSet::new();
            for group in &profile.groups {
                let context = |e: Error| {
                    Error(format!(
                        "profile {uid} version {} group '{}': {e}",
                        profile.version, group.id
                    ))
                };
                let index = declare(&group.id, &group.type_key, group.version).map_err(context)?;
                ensure(seen_groups.insert(index), "duplicate group").map_err(context)?;
            }
        }
        let layout = if let Some(prev) = previous
            && prev.layout.groups.len() == layouts.len()
            && prev.layout.groups.iter().all(|(name, prev_def)| {
                group_by_name
                    .get(name)
                    .is_some_and(|&i| layouts[i].1.as_ref() == prev_def.as_ref())
            }) {
            group_by_name.clear();
            for (index, (name, _)) in prev.layout.groups.iter().enumerate() {
                group_by_name.insert(name.clone(), index);
            }
            prev.layout.clone()
        } else {
            Arc::new(Layout {
                generation: NEXT_LAYOUT.fetch_add(1, Ordering::Relaxed),
                groups: layouts,
            })
        };
        let mut compiled = HashMap::with_capacity_and_hasher(profiles.len(), FixedHasher);
        let mut tracks = Vec::new();
        let mut group_has_tracks = vec![false; layout.groups.len()];
        for profile in profiles {
            let uid = profile.uid;
            let mut profile_groups: Vec<Option<CompiledGroup>> =
                (0..layout.groups.len()).map(|_| None).collect();
            for group in &profile.groups {
                let context = |e: Error| {
                    Error(format!(
                        "profile {uid} version {} group '{}': {e}",
                        profile.version, group.id
                    ))
                };
                let index = group_by_name[&group.id];
                let inputs = compile_fields(&layout.groups[index].1, group, &mut tracks)
                    .map_err(context)?;
                group_has_tracks[index] |= inputs.has_tracks;
                profile_groups[index] = Some(inputs);
            }
            compiled.insert(
                uid,
                CompiledProfile {
                    version: profile.version,
                    groups: profile_groups.into_boxed_slice(),
                },
            );
        }
        Ok(Self {
            layout,
            data_revision: NEXT_DATA.fetch_add(1, Ordering::Relaxed),
            definitions: registry,
            group_by_name,
            group_has_tracks,
            profiles: compiled,
            tracks,
        })
    }

    pub fn generation(&self) -> u64 {
        self.layout.generation
    }
    pub fn layout_generation(&self) -> u64 {
        self.layout.generation
    }
    pub fn data_revision(&self) -> u64 {
        self.data_revision
    }
    pub fn layout_matches(&self, other: &Self) -> bool {
        self.layout.groups.len() == other.layout.groups.len()
            && self.layout.groups.iter().all(|(name, def)| {
                other
                    .group_by_name
                    .get(name)
                    .is_some_and(|&i| other.layout.groups[i].1.as_ref() == def.as_ref())
            })
    }
    pub fn group_count(&self) -> usize {
        self.layout.groups.len()
    }
    pub fn animated_groups(&self) -> &[bool] {
        &self.group_has_tracks
    }
    pub fn group_has_tracks(&self, group: GroupId) -> bool {
        group.generation == self.layout.generation
            && self.group_has_tracks.get(group.index).copied().unwrap_or(false)
    }
    /// Computes per-group whether any active Volume's weather variant profiles
    /// can produce different values across weather branches.
    pub fn group_weather_variants<I>(
        &self,
        volumes: impl IntoIterator<Item = (Option<AssetUid>, I)>,
    ) -> Vec<bool>
    where
        I: IntoIterator<Item = AssetUid>,
    {
        let mut flags = vec![false; self.layout.groups.len()];
        for (default_uid, variants) in volumes {
            let mut has_pending = false;
            for variant_uid in variants {
                if let Some(profile) = self.profiles.get(&variant_uid) {
                    for (group_index, group) in profile.groups.iter().enumerate() {
                        if group.as_ref().is_some_and(|g| !g.enabled.is_empty()) {
                            flags[group_index] = true;
                        }
                    }
                } else {
                    has_pending = true;
                }
            }
            if has_pending
                && let Some(default_uid) = default_uid
                && let Some(profile) = self.profiles.get(&default_uid)
            {
                for (group_index, group) in profile.groups.iter().enumerate() {
                    if group.as_ref().is_some_and(|g| !g.enabled.is_empty()) {
                        flags[group_index] = true;
                    }
                }
            }
        }
        flags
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
        Ok(profile.group(slot.group.index).and_then(|group| {
            if group.enabled_input(slot.index).is_some() {
                Some(true)
            } else if group.is_disabled(slot.index) {
                Some(false)
            } else {
                None
            }
        }))
    }
    pub fn group_id(&self, name: &str) -> Result<GroupId> {
        let &index = self
            .group_by_name
            .get(name)
            .ok_or_else(|| Error(format!("unknown volume group '{name}'")))?;
        Ok(GroupId {
            generation: self.layout.generation,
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
        let samples = definition
            .fields
            .iter()
            .map(|f| Sample::from_validated(f, &f.default))
            .collect();
        Ok(Baseline {
            group: id,
            definition,
            samples,
        })
    }
}

fn compile_fields(
    def: &Definition,
    group: &ProfileGroup,
    tracks: &mut Vec<CompiledTrack>,
) -> Result<CompiledGroup> {
    let mut seen = BTreeSet::new();
    let mut enabled = Vec::new();
    let mut disabled = Vec::new();
    let mut has_tracks = false;
    for field in &group.fields {
        let context = |e: Error| Error(format!("field '{}': {e}", field.key));
        ensure(seen.insert(&field.key), "duplicate field").map_err(context)?;
        let Some(index) = def.fields.iter().position(|f| f.key == field.key) else {
            return Err(context(Error("unknown field".into())));
        };
        let meta = &def.fields[index];
        let slot_index = index as u16;
        if !field.enabled {
            disabled.push(slot_index);
        }
        match &field.source {
            FieldSource::Constant(value) => {
                meta.validate_value(value).map_err(context)?;
                if field.enabled {
                    enabled.push((
                        slot_index,
                        EnabledInput::Constant(Sample::from_validated(meta, value)),
                    ));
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
                let input = if let Some(value) = compiled.constant() {
                    EnabledInput::Constant(value)
                } else {
                    tracks.push(compiled);
                    has_tracks = true;
                    EnabledInput::Animated(tracks.len() - 1)
                };
                enabled.push((slot_index, input));
            }
        }
    }
    enabled.sort_unstable_by_key(|&(index, _)| index);
    disabled.sort_unstable();
    Ok(CompiledGroup {
        enabled,
        disabled,
        has_tracks,
    })
}

/// Starts at definition defaults. Replace individual slots with effective
/// consumer values (or binding operation identities) before evaluating.
#[derive(Clone, Debug)]
pub struct Baseline {
    pub(super) group: GroupId,
    definition: Arc<Definition>,
    pub(super) samples: Vec<Sample>,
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
        self.samples[slot.index] = Sample::from_validated(field, &value);
        Ok(())
    }
    pub(super) fn value<T>(&self, slot: Slot<T>) -> Result<Value> {
        ensure(
            self.group == slot.group,
            "stale slot or wrong baseline group",
        )?;
        Ok(self.samples[slot.index].finish(&self.definition.fields[slot.index]))
    }
}
