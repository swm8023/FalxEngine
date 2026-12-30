//! Volume commands shared by the project service and both editor hosts.
//! The service only prepares a revision. The client checks its snapshot again
//! before installing it in the editor's undo history and live asset store.
use super::{editor_changes::Fields, *};
use falx_build::{
    registry::source_to_package_path,
    volume::{self as build, VolumeAsset, VolumeSource},
};
use falx_runtime::{
    binding::BindingDeclaration,
    fileloader::world_format::cell_codec::Purpose,
    filesystem::validate_path,
    volume::{Definition, TypeKey},
};
use serde::Deserialize;
use std::collections::{BTreeMap, BTreeSet};

pub mod debug;
#[cfg(test)]
mod tests;
mod transaction;

pub type Files = BTreeMap<String, String>;

#[derive(Clone, Default, Serialize, Deserialize)]
pub struct Pending {
    pub files: Files,
    #[serde(default)]
    pub deleted: BTreeSet<String>,
}

impl Pending {
    pub fn is_empty(&self) -> bool {
        self.files.is_empty() && self.deleted.is_empty()
    }

    pub fn overlay<'a>(
        &self,
        base: &'a AssetRegistry,
    ) -> Result<std::borrow::Cow<'a, AssetRegistry>> {
        use std::borrow::Cow;
        if self.is_empty() {
            return Ok(Cow::Borrowed(base));
        }
        let mut index = base.clone();
        if !self.deleted.is_empty() {
            let mut removed = BTreeSet::new();
            index.records.retain(|id, r| {
                if r.kind.is_volume() && self.deleted.contains(&r.source_file) {
                    removed.insert(*id);
                    false
                } else {
                    true
                }
            });
            index.path_to_uid.retain(|_, uid| !removed.contains(uid));
        }
        for (path, text) in &self.files {
            ensure(
                !self.deleted.contains(path),
                "cannot write and delete the same Volume asset",
            )?;
            index.insert(record(path, text.as_bytes())?)?;
        }
        Ok(Cow::Owned(index))
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Revision {
    pub text: String,
    pub asset: VolumeAsset,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Change {
    pub path: String,
    pub before: Option<Revision>,
    pub after: Revision,
}

#[derive(Deserialize)]
pub struct Edit {
    path: String,
    source: VolumeSource,
    #[serde(default)]
    create: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SceneEdit {
    pub path: Vec<u32>,
    pub components: Fields,
}

#[derive(Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum Command {
    Catalog,
    Read {
        uid: AssetUid,
    },
    Impact {
        key: TypeKey,
        field: Option<String>,
    },
    Match {
        key: TypeKey,
        component: String,
        declaration: BindingDeclaration,
    },
    Write {
        #[serde(default)]
        edits: Vec<Edit>,
        scene: Option<SceneEdit>,
        #[serde(default)]
        repair: bool,
        #[serde(default)]
        validate_only: bool,
    },
}

pub fn is_volume(path: &str) -> bool {
    build::kind(&path.to_ascii_lowercase()).is_some()
}

pub fn record(path: &str, bytes: &[u8]) -> Result<AssetRecord> {
    validate_path(path)?;
    ensure(
        path.starts_with("assets/") && !path.split('/').any(|s| s.starts_with('.')),
        "Volume asset must be under assets/",
    )?;
    let source = build::parse_source(path, bytes)?;
    let ext = match source {
        VolumeSource::Definition(_) => build::TYPE_EXT,
        VolumeSource::Profile(_) => build::PROFILE_EXT,
    };
    Ok(AssetRecord {
        uid: source.uid()?,
        kind: source.kind(),
        package_path: source_to_package_path(path, &path[path.len() - ext.len()..])?,
        source_file: path.into(),
        source_hash: hex_encode(&sha256(bytes)[..16]),
        meta_file: None,
        sub_name: None,
        sub_index: None,
        is_builtin: false,
    })
}

pub fn read_file(
    path: &str,
    files: &Files,
    read: impl FnOnce(&str) -> Result<Vec<u8>>,
) -> Result<Vec<u8>> {
    match files.get(path) {
        Some(text) => Ok(text.as_bytes().to_vec()),
        None => read(path),
    }
}

fn roots(registry: &AssetRegistry) -> Vec<AssetUid> {
    registry
        .records
        .values()
        .filter(|r| r.kind.is_volume())
        .map(|r| r.uid)
        .collect()
}

fn check_scenes(registry: &AssetRegistry, read: impl Fn(&str) -> Result<Vec<u8>>) -> Result<()> {
    for &uid in registry.volume_scenes.keys() {
        let path = &registry
            .get(uid)
            .ok_or_else(|| Error(format!("missing scene {uid}")))?
            .source_file;
        let doc = SceneToml::parse(path, &read(path)?)?;
        build::validate_scene(&doc, registry, Purpose::Edit, &read)
            .map_err(|e| Error(format!("{path}: {e}")))?;
    }
    Ok(())
}

pub fn validate_project(
    registry: &AssetRegistry,
    read: impl Fn(&str) -> Result<Vec<u8>>,
) -> Result<()> {
    build::compile_sources(registry, &roots(registry), &read)?;
    check_scenes(registry, read)
}

fn definitions(registry: &AssetRegistry, read: impl Fn(&str) -> Result<Vec<u8>>) -> Result<Value> {
    let mut definitions = build::native_registry(registry);
    let engine = build::VolumeRegistry::builtins();
    let mut assets = vec![];
    for r in registry.records.values().filter(|r| r.kind.is_volume()) {
        let path = &r.source_file;
        let source = build::parse_source(path, &read(path)?)?;
        match source {
            VolumeSource::Definition(d) => definitions.definitions.push(d),
            VolumeSource::Profile(p) => {
                for group in p.groups {
                    let key = (group.id, group.type_key, group.version);
                    if !definitions.groups.contains(&key) {
                        definitions.groups.push(key);
                    }
                }
            }
        }
        assets.push(json!({"uid":r.uid,"path":path,"kind":r.kind}));
    }
    let targets: BTreeMap<_, _> = super::registry()
        .0
        .values()
        .filter(|d| !d.targets.is_empty())
        .map(|d| (d.key, d.targets))
        .collect();
    Ok(
        json!({"assets":assets,"definitions":definitions.definitions,
        "engine_keys":engine.definitions.iter().map(|d| &d.key).collect::<Vec<_>>(),
        "groups":definitions.groups,"targets":targets}),
    )
}

fn breaking_fields<'a>(old: &'a Definition, new: &Definition) -> Vec<&'a str> {
    old.fields
        .iter()
        .filter(|f| {
            !new.fields.iter().any(|n| {
                n.key == f.key
                    && n.kind() == f.kind()
                    && n.unit == f.unit
                    && n.semantic == f.semantic
            })
        })
        .map(|f| f.key.as_str())
        .collect()
}

pub fn is_component(key: &str) -> bool {
    matches!(
        key,
        "falx.volume"
            | "falx.volume_shape"
            | "falx.volume_profile_binding"
            | "falx.volume_listener"
            | "falx.volume_binding"
            | "falx.environment_settings"
    )
}

impl SceneEdit {
    pub fn canonicalize(&mut self) -> Result<()> {
        ensure(
            self.path.len() == 1 && self.path[0] != 0 && !self.components.is_empty(),
            "edit the owning Level of the Volume component",
        )?;
        for (key, value) in &mut self.components {
            ensure(is_component(key), "not a Volume component")?;
            if let Some(v) = value {
                *v = (registry().get(key)?.canonicalize)(v)
                    .map_err(|e| Error(format!("entity {} {key}: {e}", self.path[0])))?;
            }
        }
        Ok(())
    }

    fn apply(&self, scene: &mut SceneToml) -> Result<()> {
        let row = row_mut(scene, self.path[0])?;
        for (key, value) in &self.components {
            if let Some(v) = value {
                row.components.insert(key.clone(), v.clone());
            } else {
                row.components.remove(key);
            }
        }
        scene.normalize()
    }
}

fn utf8(bytes: Vec<u8>) -> Result<String> {
    String::from_utf8(bytes).map_err(|e| Error(e.to_string()))
}

/// The caller has already merged pending map patches with the source file.
/// Reads see pending documents first, even for references in another scene.
pub fn execute(
    base: &AssetRegistry,
    pending: Pending,
    mut active: Option<SceneToml>,
    command: Command,
    read: impl Fn(&str) -> Result<Vec<u8>>,
) -> Result<Value> {
    let mut registry = pending.overlay(base)?;
    let mut files = pending.files;
    let scene_path = if let Some(scene) = &active {
        registry.to_mut().index_volume_scene(scene)?;
        let path = registry
            .get(scene.uid)
            .ok_or_else(|| Error("missing edit scene".into()))?
            .source_file
            .clone();
        files.insert(path.clone(), utf8(scene.to_toml_bytes()?)?);
        Some(path)
    } else {
        None
    };
    let current = |path: &str| read_file(path, &files, &read);
    let (edits, mut scene, repair, validate_only) = match command {
        Command::Catalog => return definitions(&registry, current),
        Command::Read { uid } => {
            let r = registry
                .get(uid)
                .filter(|r| r.kind.is_volume())
                .ok_or_else(|| Error(format!("unknown Volume asset {uid}")))?;
            let source = build::parse_source(&r.source_file, &current(&r.source_file)?)?;
            return Ok(json!({"path":r.source_file,"source":source}));
        }
        Command::Impact { key, field } => {
            return Ok(json!(build::affected_references(
                &registry,
                &key,
                field.as_deref(),
                current
            )?));
        }
        Command::Match {
            key,
            component,
            declaration,
        } => {
            let table = build::compile_sources(&registry, &roots(&registry), current)?.table;
            let definition = table
                .definition(&key)
                .ok_or_else(|| Error("missing Volume definition".into()))?;
            return Ok(json!(declaration.preview(
                definition,
                super::registry(),
                &component
            )?));
        }
        Command::Write {
            edits,
            scene,
            repair,
            validate_only,
        } => (edits, scene, repair, validate_only),
    };

    let mut next = registry.as_ref().clone();
    let mut writes = Files::new();
    let mut before = BTreeMap::new();
    let mut impacts = Vec::new();
    let mut seen = BTreeSet::new();
    for Edit {
        path,
        source,
        create,
    } in edits
    {
        let uid = source.uid()?;
        ensure(
            seen.insert(uid) && !writes.contains_key(&path),
            "duplicate Volume edit",
        )?;
        let text = utf8(build::to_toml_bytes(&source)?)?;
        let r = record(&path, text.as_bytes())?;
        ensure(
            r.kind == source.kind() && r.uid == uid,
            "wrong Volume extension",
        )?;
        if create {
            ensure(registry.get(uid).is_none(), "Volume UID already exists")?;
        } else {
            ensure(
                registry
                    .get(uid)
                    .is_some_and(|old| old.source_file == path && old.kind == r.kind),
                &format!("{path}: expected existing Volume {uid}"),
            )?;
            let original = current(&path)?;
            let old = build::parse_source(&path, &original)?;
            if let (VolumeSource::Definition(a), VolumeSource::Definition(b)) = (&old, &source) {
                for field in breaking_fields(a, b) {
                    impacts.extend(build::affected_references(
                        &registry,
                        &a.key,
                        Some(field),
                        current,
                    )?);
                }
            }
            if original == text.as_bytes() {
                continue;
            }
            let native = build::native_registry(&registry);
            let dependencies =
                old.resolve_dependencies(&native, |id| registry.get(id).map(|r| r.kind))?;
            before.insert(
                uid,
                Revision {
                    text: utf8(original)?,
                    asset: VolumeAsset {
                        source: old,
                        dependencies,
                    },
                },
            );
        }
        next.insert(r)?;
        writes.insert(path, text);
    }
    if !impacts.is_empty() && !repair {
        return Ok(json!({"needs_repair":true,"references":impacts}));
    }
    if let Some(edit) = &mut scene {
        edit.canonicalize()?;
        let doc = active
            .as_mut()
            .ok_or_else(|| Error("missing edit scene".into()))?;
        edit.apply(doc)?;
        next.index_volume_scene(doc)?;
        files.insert(scene_path.unwrap(), utf8(doc.to_toml_bytes()?)?);
    }
    let candidate = |p: &str| read_file(p, &writes, |path| read_file(path, &files, &read));
    if let Some(doc) = &active {
        build::validate_scene(doc, &next, Purpose::Edit, candidate)?;
    }
    let mut changes = vec![];
    if !writes.is_empty() {
        let mut compiled = build::compile_sources(&next, &roots(&next), candidate)?;
        check_scenes(&next, candidate)?;
        for (path, text) in writes {
            let uid = build::parse_source(&path, text.as_bytes())?.uid()?;
            changes.push(Change {
                before: before.remove(&uid),
                path,
                after: Revision {
                    text,
                    asset: compiled.assets.remove(&uid).unwrap(),
                },
            });
        }
    }
    Ok(
        json!({"needs_repair":false,"references":impacts,"changes":changes,
        "scene":scene,"validate_only":validate_only}),
    )
}
