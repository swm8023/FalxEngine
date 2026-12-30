//! Cold-path scene validation. Read the source directory instead of asking a
//! running World for mounted entities. A soft address adds no asset edge.
use super::*;
use crate::project::SceneToml;
use falx_runtime::{
    binding::{self, ActiveBinding, VolumeBinding},
    fileloader::{
        ecs_asset::{Document, FalxComponent, Record},
        world_format::cell_codec::Purpose,
    },
    scene::components::{
        self, CellBox, EditorOnly, Hierarchy, LevelRefSpec, SoftEntityRef, VolumeListener,
        VolumeProfileBinding, VolumeSampleMode,
    },
};
use std::collections::BTreeSet;

#[derive(Clone, Debug, Default, serde::Serialize, serde::Deserialize)]
pub struct SceneLinks {
    levels: BTreeSet<AssetUid>,
    editor_levels: BTreeSet<AssetUid>,
    profiles: BTreeSet<AssetUid>,
    has_bindings: bool,
}

impl AssetRegistry {
    /// Refresh the source index after replacing a document in an editor snapshot.
    pub fn index_volume_scene(&mut self, scene: &Document) -> Result<()> {
        let mut links = SceneLinks::default();
        let mut omitted = BTreeSet::new();
        for row in &scene.entities {
            if row.components.contains_key(EditorOnly::KEY)
                || (!omitted.is_empty()
                    && row
                        .require::<Hierarchy>()?
                        .parent
                        .is_some_and(|p| omitted.contains(&p)))
            {
                omitted.insert(row.id);
                if let Some(level) = row.read::<LevelRefSpec>()? {
                    links.editor_levels.insert(level.scene);
                }
                continue;
            }
            if let Some(level) = row.read::<LevelRefSpec>()? {
                links.levels.insert(level.scene);
            }
            if let Some(binding) = row.read::<VolumeProfileBinding>()? {
                links.profiles.extend(binding.profile_uids());
            }
            links.has_bindings |= row.components.contains_key(VolumeBinding::KEY)
                || row.components.contains_key(VolumeListener::KEY);
        }
        if links.levels.is_empty()
            && links.editor_levels.is_empty()
            && links.profiles.is_empty()
            && !links.has_bindings
        {
            self.volume_scenes.remove(&scene.uid);
        } else {
            self.volume_scenes.insert(scene.uid, links);
        }
        Ok(())
    }
}

// Validate a shared source in each containing World, with that World's groups
// and absolute paths. A child may bind a group provided only by its parent.
fn roots(
    registry: &AssetRegistry,
    source: AssetUid,
    purpose: Purpose,
) -> Result<BTreeSet<AssetUid>> {
    let mut parents = BTreeMap::<_, Vec<_>>::new();
    for (&uid, links) in &registry.volume_scenes {
        for id in links.levels.iter().chain(
            links
                .editor_levels
                .iter()
                .filter(|_| purpose == Purpose::Edit),
        ) {
            parents.entry(*id).or_default().push(uid);
        }
    }
    let mut roots = BTreeSet::new();
    let mut visited = BTreeSet::new();
    let mut queue = vec![source];
    while let Some(id) = queue.pop() {
        if visited.insert(id) {
            if let Some(ancestors) = parents.get(&id) {
                queue.extend(ancestors);
            } else {
                roots.insert(id);
            }
        }
    }
    ensure(
        !roots.is_empty(),
        &format!("cyclic level placement at {source}"),
    )?;
    Ok(roots)
}

/// A cached scene is valid only against the same placement, profile, definition
/// and native descriptions. A hit never needs to compile binding programs.
pub(crate) fn scene_rule_hash(
    registry: &AssetRegistry,
    uid: AssetUid,
    mut read: impl FnMut(&str) -> Result<Vec<u8>>,
) -> Result<String> {
    if !registry
        .volume_scenes
        .values()
        .any(|s| s.has_bindings || !s.profiles.is_empty())
    {
        return Ok("native".into());
    }
    let mut queue: Vec<_> = roots(registry, uid, Purpose::Release)?
        .into_iter()
        .collect();
    let mut scenes = BTreeMap::new();
    let mut profiles = BTreeSet::new();
    let mut bindings = false;
    while let Some(id) = queue.pop() {
        if scenes.contains_key(&id) {
            continue;
        }
        scenes.insert(id, registry.get(id).map(|r| &r.source_hash));
        if let Some(links) = registry.volume_scenes.get(&id) {
            queue.extend(&links.levels);
            profiles.extend(links.profiles.iter().copied());
            bindings |= links.has_bindings;
        }
    }
    if !bindings && profiles.is_empty() {
        return Ok("native".into());
    }
    let native = native_registry(registry);
    let roots = profiles.into_iter().collect::<Vec<_>>();
    let assets = collect_sources(registry, &native, &roots, &mut read)?;
    let bytes = serde_json::to_vec(&(scenes, native, assets)).map_err(|e| Error(e.to_string()))?;
    Ok(format!(
        "volume-scene1:{}",
        hex_encode(&sha256(&bytes)[..16])
    ))
}

pub(crate) fn cook_scene(
    registry: &AssetRegistry,
    record: &AssetRecord,
    mut read: impl FnMut(&str) -> Result<Vec<u8>>,
) -> Result<CookedAsset> {
    let scene = SceneToml::parse(&record.source_file, &read(&record.source_file)?)?;
    ensure(
        record.uid == scene.uid,
        &format!("{}: expected scene {}", record.source_file, record.uid),
    )?;
    if needs_validation(&scene, registry) {
        validate_scene(&scene, registry, Purpose::Release, read)?;
    }
    Ok(CookedAsset::Scene(scene.to_cooked()?))
}

pub(crate) fn needs_validation(scene: &Document, registry: &AssetRegistry) -> bool {
    scene.entities.iter().any(|r| {
        r.components.contains_key(VolumeBinding::KEY)
            || r.components.contains_key(VolumeListener::KEY)
            || r.components.contains_key(VolumeProfileBinding::KEY)
    }) || (registry
        .volume_scenes
        .values()
        .any(|s| s.has_bindings || !s.profiles.is_empty())
        && scene
            .entities
            .iter()
            .any(|r| r.components.contains_key(LevelRefSpec::KEY)))
}

struct File<'a> {
    rows: BTreeMap<u32, &'a Record>,
    levels: BTreeMap<u32, AssetUid>,
    listeners: BTreeMap<u32, VolumeListener>,
    bindings: BTreeMap<u32, VolumeBinding>,
}

impl<'a> File<'a> {
    fn new(doc: &'a Document) -> Result<Self> {
        let mut file = Self {
            rows: BTreeMap::new(),
            levels: BTreeMap::new(),
            listeners: BTreeMap::new(),
            bindings: BTreeMap::new(),
        };
        for row in &doc.entities {
            file.rows.insert(row.id, row);
            if let Some(level) = row.read::<LevelRefSpec>()? {
                file.levels.insert(row.id, level.scene);
            }
            if let Some(listener) = row.read::<VolumeListener>()? {
                file.listeners.insert(row.id, listener);
            }
            if let Some(binding) = row.read::<VolumeBinding>()? {
                file.bindings.insert(row.id, binding);
            }
        }
        // Domain-only markers can have transforms in the source hierarchy
        // but disappear from the cooked directory. They cannot be anchors.
        if doc
            .entities
            .iter()
            .any(|r| r.components.contains_key(CellBox::KEY))
        {
            let ids = crate::partition::collect::collect_normalized(doc)?
                .into_iter()
                .flat_map(|u| u.records)
                .map(|r| r.id)
                .collect::<BTreeSet<_>>();
            file.rows.retain(|id, _| ids.contains(id));
        }
        Ok(file)
    }
}

type Path = Vec<u32>;

fn absolute(address: &SoftEntityRef, owner: &[u32], target: &[u32]) -> Path {
    match address {
        SoftEntityRef::SelfEntity => target.to_vec(),
        SoftEntityRef::Local { source_id } => {
            let mut path = owner.to_vec();
            *path.last_mut().unwrap() = *source_id;
            path
        }
        SoftEntityRef::InstancePath { path, .. } => path.clone(),
    }
}

struct Directory<'a> {
    root: AssetUid,
    files: BTreeMap<AssetUid, File<'a>>,
    // With only a source document, check every known segment and leave
    // external placements to the registry-aware save/Cook pass.
    partial: bool,
}

impl Directory<'_> {
    fn lookup(
        &self,
        address: &SoftEntityRef,
        path: &[u32],
        context: &str,
    ) -> Result<Option<&Record>> {
        address.validate()?;
        if let SoftEntityRef::InstancePath { root, .. } = address
            && *root != self.root
        {
            if self.partial {
                return Ok(None);
            }
            return Err(Error(format!(
                "{context}: wrong root {root} for {:?}, expected {}",
                path, self.root
            )));
        }
        let (&id, placements) = path.split_last().unwrap();
        let mut uid = self.root;
        for step in placements {
            let Some(file) = self.files.get(&uid) else {
                ensure(
                    self.partial,
                    &format!("{context}: missing placed scene {uid}"),
                )?;
                return Ok(None);
            };
            uid = *file.levels.get(step).ok_or_else(|| {
                Error(format!(
                    "{context}: invalid placement {step} in {uid}, path {path:?}"
                ))
            })?;
        }
        let Some(file) = self.files.get(&uid) else {
            ensure(
                self.partial,
                &format!("{context}: missing placed scene {uid}"),
            )?;
            return Ok(None);
        };
        file.rows.get(&id).copied().map(Some).ok_or_else(|| {
            Error(format!(
                "{context}: missing entity {id} in {uid}, path {path:?}"
            ))
        })
    }

    fn sample(
        &self,
        listener: &VolumeListener,
        owner: &[u32],
        target: &[u32],
        context: &str,
    ) -> Result<(Option<Path>, u32)> {
        let mut source = target.to_vec();
        if let Some(address) = &listener.anchor {
            let path = absolute(address, owner, target);
            self.lookup(address, &path, &format!("{context} anchor"))?;
            if listener.mode == VolumeSampleMode::Anchor {
                source = path;
            }
        }
        Ok((
            (listener.mode != VolumeSampleMode::World).then_some(source),
            listener.layer_mask,
        ))
    }

    fn check(&self, table: Option<&CompiledTable>) -> Result<()> {
        let mut writers = BTreeMap::<Path, Vec<_>>::new();
        let mut pending = vec![(Vec::new(), vec![self.root])];
        while let Some((placement, ancestry)) = pending.pop() {
            let uid = *ancestry.last().unwrap();
            let file = &self.files[&uid];
            for (&id, listener) in &file.listeners {
                let mut owner = placement.clone();
                owner.push(id);
                self.sample(
                    listener,
                    &owner,
                    &owner,
                    &format!("{uid} entity {id} listener"),
                )?;
            }
            for (&id, binding) in &file.bindings {
                let mut owner = placement.clone();
                owner.push(id);
                for (i, declaration) in binding.declarations.iter().enumerate() {
                    let context = format!("{uid} entity {id} path {owner:?} declaration {i}");
                    let target = absolute(&declaration.target, &owner, &owner);
                    let row = self.lookup(&declaration.target, &target, &context)?;
                    let sample = if let Some(listener) = &declaration.sampling {
                        self.sample(listener, &owner, &target, &context)?
                    } else if let Some(listener) = row
                        .map(|r| r.read::<VolumeListener>())
                        .transpose()?
                        .flatten()
                    {
                        self.sample(&listener, &target, &target, &context)?
                    } else {
                        (Some(target.clone()), u32::MAX)
                    };
                    if let Some(row) = row {
                        for key in declaration
                            .accepted
                            .iter()
                            .chain(&declaration.disabled)
                            .chain(declaration.rules.iter().map(|r| &r.target))
                        {
                            if !row.components.contains_key(&key.component) {
                                return Err(Error(format!(
                                    "{context}: target {target:?} missing component {} for field {}",
                                    key.component, key.field
                                )));
                            }
                        }
                    }
                    writers.entry(target).or_default().push(ActiveBinding {
                        owner: context,
                        sample,
                        declaration,
                    });
                }
            }
            if !self.partial {
                for (&id, &child) in &file.levels {
                    let mut path = placement.clone();
                    path.push(id);
                    if ancestry.contains(&child) {
                        return Err(Error(format!("cyclic level placement {child} at {path:?}")));
                    }
                    let mut chain = ancestry.clone();
                    chain.push(child);
                    pending.push((path, chain));
                }
            }
        }
        if writers.is_empty() {
            return Ok(());
        }
        // Detached serialization can still check engine groups. Never guess
        // the layout of an external definition or an unloaded target listener.
        let native;
        let table = if let Some(table) = table {
            table
        } else {
            native = VolumeRegistry::builtins().compile([])?;
            &native
        };
        for (path, mut declarations) in writers {
            if self.partial {
                declarations.retain(|d| table.group_id(&d.declaration.group).is_ok());
            }
            let result = binding::resolve(table, components::registry(), declarations)
                .map_err(|e| Error(format!("root {} target {path:?}: {e}", self.root)))?;
            if !self.partial || path.len() == 1 {
                result
                    .check_conflicts()
                    .map_err(|e| Error(format!("root {} target {path:?}: {e}", self.root)))?;
            }
        }
        Ok(())
    }
}

/// Validation possible even for a detached scene with no project filesystem.
pub(crate) fn check_local(doc: &Document) -> Result<()> {
    if !doc.entities.iter().any(|r| {
        r.components.contains_key(VolumeBinding::KEY)
            || r.components.contains_key(VolumeListener::KEY)
    }) {
        return Ok(());
    }
    Directory {
        root: doc.uid,
        files: BTreeMap::from([(doc.uid, File::new(doc)?)]),
        partial: true,
    }
    .check(None)
}

/// Validate the complete proposed snapshot. The caller supplies the edited
/// document directly and can overlay other unsaved files in `read`.
pub fn validate_scene(
    source: &Document,
    registry: &AssetRegistry,
    purpose: Purpose,
    mut read: impl FnMut(&str) -> Result<Vec<u8>>,
) -> Result<()> {
    let normalize = |mut scene: Document| {
        if purpose == Purpose::Edit {
            scene.normalize()?;
            scene.check_refs()?;
            crate::partition::check_save_cells(&scene, registry)?;
            Ok(scene)
        } else {
            scene.for_play()
        }
    };
    let mut docs = BTreeMap::from([(source.uid, normalize(source.clone())?)]);
    for root in roots(registry, source.uid, purpose)? {
        let mut queue = vec![root];
        let mut visited = BTreeSet::new();
        let mut profiles = BTreeSet::new();
        while let Some(uid) = queue.pop() {
            if !visited.insert(uid) {
                continue;
            }
            if let std::collections::btree_map::Entry::Vacant(slot) = docs.entry(uid) {
                let record = registry
                    .get(uid)
                    .filter(|r| r.kind == ResourceKind::Scene)
                    .ok_or_else(|| Error(format!("root {root}: missing placed scene {uid}")))?;
                let path = &record.source_file;
                let scene = SceneToml::parse(path, &read(path)?)?;
                ensure(scene.uid == uid, &format!("{path}: expected scene {uid}"))?;
                slot.insert(normalize(scene.0)?);
            }
            for row in &docs[&uid].entities {
                if let Some(level) = row.read::<LevelRefSpec>()? {
                    queue.push(level.scene);
                }
                if let Some(binding) = row.read::<VolumeProfileBinding>()? {
                    for profile in binding.profile_uids() {
                        if !registry
                            .get(profile)
                            .is_some_and(|r| r.kind == ResourceKind::VolumeProfile)
                        {
                            return Err(Error(format!(
                                "{uid} entity {}: expected VolumeProfile {profile}",
                                row.id
                            )));
                        }
                        profiles.insert(profile);
                    }
                }
            }
        }
        let profiles = profiles.into_iter().collect::<Vec<_>>();
        let volumes = compile_sources(registry, &profiles, &mut read)
            .map_err(|e| Error(format!("root {root}: {e}")))?;
        let files = visited
            .into_iter()
            .map(|uid| Ok((uid, File::new(&docs[&uid])?)))
            .collect::<Result<_>>()?;
        Directory {
            root,
            files,
            partial: false,
        }
        .check(Some(&volumes.table))?;
    }
    Ok(())
}
