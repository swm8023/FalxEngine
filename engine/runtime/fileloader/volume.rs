//! Stable, sparse Volume payloads shared by authoring, Cook and streaming.
//! Runtime slots, program addresses and table generations never cross the wire.
use super::uid::{AssetUid, ResourceKind};
use crate::{
    foundation::{Error, Result, ensure},
    scene::components::VolumeProfileBinding,
    volume::{CompiledTable, Definition, FieldSource, Profile, ProfileGroup, TypeKey, Value},
};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

mod residency;
pub use residency::*;

#[cfg(test)]
mod tests;

impl VolumeProfileBinding {
    /// Complete packaging set. A World prefetches only the active subset.
    pub fn profile_uids(&self) -> impl Iterator<Item = AssetUid> + '_ {
        self.default_profile
            .into_iter()
            .chain(self.weather.values().copied())
    }
}

pub(super) const TYPE_MAGIC: &[u8; 8] = b"FLXVTD01";
pub(super) const PROFILE_MAGIC: &[u8; 8] = b"FLXVPR01";

/// Inject the same native descriptions and baseline groups at Cook and at mount.
/// Dynamic definitions come from assets, never from a process-global registry.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct VolumeRegistry {
    pub definitions: Vec<Definition>,
    pub groups: Vec<(String, TypeKey, u32)>,
}

impl VolumeRegistry {
    /// The common native definitions for authoring, Cook and playback.
    /// Append project-specific descriptors before compiling the asset set.
    pub fn builtins() -> Self {
        use crate::{environment::render_params, scene::components::volume_bindings};

        let mut definitions = volume_bindings::definitions();
        definitions.extend_from_slice(render_params::definitions());
        let groups = volume_bindings::groups()
            .into_iter()
            .chain(render_params::required_groups())
            .map(|(name, key, version)| (name.to_owned(), key.clone(), version))
            .collect();
        Self {
            definitions,
            groups,
        }
    }

    pub fn is_empty(&self) -> bool {
        self.definitions.is_empty() && self.groups.is_empty()
    }

    /// Appends the project's `settings/shader_globals.toml` named parameter set as the
    /// `shader_globals` Volume group (no-op when `config.fields` is empty).
    pub fn register_shader_globals(
        &mut self,
        config: &crate::environment::ShaderGlobalsConfig,
    ) -> Result<()> {
        if config.fields.is_empty() {
            return Ok(());
        }
        let def = config.to_volume_definition()?;
        let group = (
            crate::environment::SHADER_GLOBALS_GROUP.to_owned(),
            def.key.clone(),
            def.version,
        );
        self.definitions.retain(|d| d.key != def.key);
        self.definitions.push(def);
        self.groups.retain(|(id, _, _)| id != &group.0);
        self.groups.push(group);
        Ok(())
    }

    pub fn compile<'a>(
        &self,
        sources: impl IntoIterator<Item = &'a VolumeSource>,
    ) -> Result<CompiledTable> {
        self.compile_with_previous(sources, None)
    }

    pub fn compile_with_previous<'a>(
        &self,
        sources: impl IntoIterator<Item = &'a VolumeSource>,
        previous: Option<&CompiledTable>,
    ) -> Result<CompiledTable> {
        let mut definitions = self.definitions.clone();
        let mut profiles = Vec::new();
        for source in sources {
            source.uid()?;
            match source {
                VolumeSource::Definition(d) => definitions.push(d.clone()),
                VolumeSource::Profile(p) => profiles.push(p.clone()),
            }
        }
        let groups = self
            .groups
            .iter()
            .map(|(id, key, version)| (id.as_str(), key, *version))
            .collect::<Vec<_>>();
        CompiledTable::compile_with_previous(&definitions, &profiles, &groups, previous)
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VolumeSource {
    Definition(Definition),
    Profile(Profile),
}

impl VolumeSource {
    pub fn uid(&self) -> Result<AssetUid> {
        let uid = match self {
            Self::Definition(d) => {
                let TypeKey::Dynamic(uid) = d.key else {
                    return Err(Error(format!(
                        "volume-type requires a dynamic UID, got {:?}",
                        d.key
                    )));
                };
                uid
            }
            Self::Profile(p) => p.uid,
        };
        if uid.is_nil() || self.version() == 0 {
            return Err(Error(format!(
                "invalid {:?} UID {uid} or version {}",
                self.kind(),
                self.version()
            )));
        }
        Ok(uid)
    }

    pub fn version(&self) -> u32 {
        match self {
            Self::Definition(d) => d.version,
            Self::Profile(p) => p.version,
        }
    }

    pub fn kind(&self) -> ResourceKind {
        match self {
            Self::Definition(_) => ResourceKind::VolumeType,
            Self::Profile(_) => ResourceKind::VolumeProfile,
        }
    }

    /// Includes disabled fields and every keyframe so re-enabling an authored
    /// value doesn't silently lose its resource. Native defaults have no file.
    pub fn references(&self, registry: &VolumeRegistry) -> BTreeSet<AssetUid> {
        let mut ids = BTreeSet::new();
        self.visit(registry, |id, _, _| {
            ids.insert(id);
        });
        ids
    }

    fn visit(
        &self,
        registry: &VolumeRegistry,
        mut add: impl FnMut(AssetUid, Option<&ProfileGroup>, Option<&str>),
    ) {
        let mut defaults = |group: Option<&ProfileGroup>, def: &Definition| {
            for field in &def.fields {
                if let Value::Resource(id) = field.default {
                    add(id, group, Some(&field.key));
                }
            }
        };
        match self {
            Self::Definition(def) => defaults(None, def),
            Self::Profile(profile) => {
                for group in &profile.groups {
                    if let TypeKey::Native(_) = group.type_key
                        && let Some(d) = registry
                            .definitions
                            .iter()
                            .find(|d| d.key == group.type_key)
                    {
                        defaults(Some(group), d);
                    }
                }
                for group in &profile.groups {
                    if let TypeKey::Dynamic(id) = group.type_key {
                        add(id, Some(group), None);
                    }
                    for field in &group.fields {
                        let mut resource = |value: &Value| {
                            if let Value::Resource(id) = value {
                                add(*id, Some(group), Some(&field.key));
                            }
                        };
                        match &field.source {
                            FieldSource::Constant(value) => resource(value),
                            FieldSource::Track(track) => {
                                for key in &track.keys {
                                    resource(&key.value);
                                }
                            }
                        }
                    }
                }
            }
        }
    }

    pub fn resolve_dependencies(
        &self,
        registry: &VolumeRegistry,
        lookup: impl Fn(AssetUid) -> Option<ResourceKind>,
    ) -> Result<BTreeMap<AssetUid, ResourceKind>> {
        let uid = self.uid()?;
        let mut deps = BTreeMap::new();
        let mut error = None;
        self.visit(registry, |id, group, field| {
            if error.is_some() {
                return;
            }
            let kind = lookup(id);
            if let Some(kind) = kind
                && !id.is_nil()
                && id != uid
                && (field.is_some() || kind == ResourceKind::VolumeType)
            {
                deps.insert(id, kind);
                return;
            }
            let location = group.map_or_else(String::new, |g| {
                format!(" group '{}' version {}", g.id, g.version)
            });
            let reason = field.map_or_else(
                || format!("missing definition {id}"),
                |key| format!("field '{key}': invalid or missing resource {id}"),
            );
            error = Some(Error(format!(
                "{:?} {uid} version {}{location}: {reason}",
                self.kind(),
                self.version()
            )));
        });
        error.map_or(Ok(deps), Err)
    }
}

/// Store direct edges with their kinds. Cloud clients have no project index.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct VolumeAsset {
    pub source: VolumeSource,
    pub dependencies: BTreeMap<AssetUid, ResourceKind>,
}

impl VolumeAsset {
    pub fn validate(&self) -> Result<()> {
        let uid = self.source.uid()?;
        if let VolumeSource::Definition(d) = &self.source {
            d.validate()?;
        }
        self.source
            .resolve_dependencies(&VolumeRegistry::default(), |id| {
                self.dependencies.get(&id).copied()
            })?;
        ensure(
            !self.dependencies.contains_key(&uid)
                && !self.dependencies.contains_key(&AssetUid::NIL),
            &format!("volume {uid}: nil or self dependency"),
        )
    }

    pub(super) fn encode(&self) -> Result<Vec<u8>> {
        self.validate()?;
        let mut data = match self.source {
            VolumeSource::Definition(_) => TYPE_MAGIC,
            VolumeSource::Profile(_) => PROFILE_MAGIC,
        }
        .to_vec();
        serde_json::to_writer(&mut data, self).map_err(|e| Error(e.to_string()))?;
        Ok(data)
    }

    pub(super) fn decode(kind: ResourceKind, bytes: &[u8]) -> Result<Self> {
        let magic = if kind == ResourceKind::VolumeType {
            TYPE_MAGIC
        } else {
            PROFILE_MAGIC
        };
        let bytes = bytes
            .strip_prefix(magic)
            .ok_or_else(|| Error(format!("invalid {kind:?} signature or version")))?;
        let asset: Self =
            serde_json::from_slice(bytes).map_err(|e| Error(format!("invalid {kind:?}: {e}")))?;
        ensure(asset.source.kind() == kind, "volume payload kind mismatch")?;
        asset.validate()?;
        Ok(asset)
    }
}
