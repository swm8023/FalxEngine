//! Compare only touched components. The source is always read by its owner,
//! never reconstructed from a client's currently installed Cells.
use super::*;
use falx_editor::service::editor_changes::component_matches;
use falx_runtime::fileloader::{ecs_asset::collect_uids, world_format::cell_codec::MapEntry};

pub(in crate::project_server) fn merge(
    rows: &mut BTreeMap<u32, Record>,
    next_id: &mut u32,
    patches: &[Patch],
) -> Result<()> {
    let mut seen = BTreeSet::new();
    for p in patches {
        if p.path.len() != 1 {
            return Err("edit a nested entity through the map that owns it".into());
        }
        let id = p.id()?;
        if !seen.insert(id) || p.before == p.after {
            return Err(format!("duplicate placement or empty edit {:?}", p.path).into());
        }
        if let Some(old) = &p.before {
            let row = rows
                .get(&id)
                .ok_or_else(|| format!("missing entity {id}"))?;
            for (k, v) in old {
                if !component_matches(row.components.get(k), v.as_ref()) {
                    return Err(format!("conflict {:?} {k}", p.path).into());
                }
            }
            if let Some(new) = &p.after {
                if !new.keys().eq(old.keys()) {
                    return Err(format!("unverified component {id}").into());
                }
            } else if old.len() != row.components.len() || old.values().any(Option::is_none) {
                return Err(format!("incomplete delete {id}").into());
            }
        } else if rows.contains_key(&id) {
            return Err(format!("entity {id} already exists").into());
        }
        if let Some(fields) = &p.after {
            let row = rows.entry(id).or_insert_with(|| Record::new(id));
            for (k, v) in fields {
                if let Some(v) = v {
                    row.components.insert(k.clone(), v.clone());
                } else {
                    row.components.remove(k);
                }
            }
            *next_id = (*next_id).max(id + 1);
        } else {
            rows.remove(&id);
        }
    }
    Ok(())
}

impl ProjectServer {
    pub(in crate::project_server) fn api_save_map(&self, body: &[u8]) -> HttpResponse {
        if self.read_only {
            return HttpResponse::text(403, "read-only map");
        }
        let Ok(edit) = serde_json::from_slice::<MapRequest>(body) else {
            return HttpResponse::text(400, "invalid map edit");
        };
        if edit.purpose != Purpose::Edit || edit.patches.is_empty() {
            return HttpResponse::text(400, "expected edit patches");
        }
        let _lock = self.import_lock.lock().unwrap();
        let ticket = match edit.ticket() {
            Ok(t) => t,
            Err(e) => return HttpResponse::text(400, e.to_string()),
        };
        let map = edit.map;
        let mut state = self.state.write().unwrap();
        if edit.project_id != crate::native_project::project_id(&self.project_root) {
            return HttpResponse::text(409, "wrong project");
        }
        let Some(source) = state
            .registry
            .get(map)
            .filter(|r| r.kind == ResourceKind::Scene && !r.is_builtin)
            .cloned()
        else {
            return HttpResponse::text(404, "unknown map");
        };
        let path = &source.source_file;
        let journal = format!("{}/saves/{ticket}", self.maps.root());
        let conflict = || HttpResponse::text(409, format!("map revision conflict {map} {path}"));
        if self.store.file_hash_prefix(path).ok().as_ref() != Some(&source.source_hash) {
            return conflict();
        }
        let mut req = Request {
            volumes: Default::default(),
            volume_root: None,
            project_id: edit.project_id.clone(),
            revision: state.revision.clone(),
            map,
            platform: edit.platform,
            purpose: Purpose::Edit,
            upsert: vec![],
            delete: BTreeSet::new(),
            patches: vec![],
        };
        // A lost HTTP reply and a failed Cook both retry against the exact written
        // project revision. A different client cannot replay over a newer edit.
        if edit.revision != state.revision {
            if self.store.read_file(&journal).ok().as_deref() != Some(state.revision.as_bytes()) {
                return conflict();
            }
        } else {
            let mut index = state.registry.clone();
            let mut prepare = || -> Result<Vec<u8>> {
                let bytes = self.store.read_file(path)?;
                if digest(&bytes)[..32] != source.source_hash {
                    return Err("stale source".into());
                }
                let mut scene = SceneToml::parse(path, &bytes)?;
                if scene.uid != map {
                    return Err("wrong source".into());
                }
                let mut refs = BTreeSet::new();
                for p in &edit.patches {
                    for v in p.after.iter().flat_map(|f| f.values().flatten()) {
                        collect_uids(v, &mut refs);
                    }
                }
                for uid in refs {
                    if state.registry.get(uid).is_none() && state.registry.model(uid).is_none() {
                        return Err(format!("missing reference {uid}").into());
                    }
                }
                req.patches.clone_from(&edit.patches);
                req.apply(&mut scene)?;
                scene.check_refs()?;
                req.patches.clear();
                index.index_volume_scene(&scene)?;
                Ok(scene.to_toml_bytes_with_registry(&index, |p| self.store.read_file(p))?)
            };
            let bytes = match prepare() {
                Ok(bytes) => bytes,
                Err(e) => return HttpResponse::text(409, format!("merge {path}: {e}")),
            };
            let mut record = source.clone();
            record.source_hash = digest(&bytes)[..32].to_string();
            let version = key(&(&record, Option::<String>::None)).unwrap()[..32].to_string();
            let mut versions = state.versions.clone();
            versions.insert(map, version);
            let revision = match Self::revision(
                &self.store,
                &state.manifest,
                &state.settings,
                &versions,
                &state.registry.model_hashes,
                &state.gameplay_files,
            ) {
                Ok(r) => r,
                Err(e) => return HttpResponse::text(500, e.to_string()),
            };
            if self.store.file_hash_prefix(path).ok().as_ref() != Some(&source.source_hash) {
                return conflict();
            }
            if let Err(e) = self
                .store
                .write_file_atomic(&journal, revision.as_bytes())
                .and_then(|_| self.store.write_file_atomic(path, &bytes))
            {
                return HttpResponse::text(500, format!("write {path}: {e}"));
            }
            state.registry.records.insert(map, record);
            state.registry.volume_scenes = index.volume_scenes;
            state.versions = versions;
            state.revision = revision.clone();
            req.revision = revision;
        }
        drop(state);
        let state = self.state.read().unwrap();
        let cook = || -> Result<Publication> {
            if state.revision != req.revision {
                return Err("revision changed before Cook".into());
            }
            let receipt = self.cook_map(&state, &req, None)?;
            let index = self.version_index(&receipt.version)?;
            let bytes = self.object(&index.hashes[&receipt.entry])?;
            let entry = MapEntry::decode(&bytes)?;
            let mut cells = BTreeMap::new();
            for p in &edit.patches {
                cells.insert(p.id()?, None);
            }
            let hierarchy = self.object(&index.hashes[&entry.hierarchy_uid])?;
            let rows = entry.decode_hierarchy(&hierarchy)?;
            for row in rows {
                if let Some(cell) = cells.get_mut(&row.id) {
                    *cell = row.cell;
                }
            }
            Ok(Publication {
                entry_hash: receipt.entry_hash,
                version: receipt.version,
                entry: receipt.entry,
                cells,
            })
        };
        let (published, build_error) = match cook() {
            Ok(p) => (Some(p), None),
            Err(e) => (None, Some(format!("Cook {map}: {e}"))),
        };
        let reply = SaveReply {
            project_id: edit.project_id,
            map,
            revision: req.revision,
            ticket,
            published,
            build_error,
        };
        HttpResponse::json(200, serde_json::to_vec(&reply).unwrap())
    }
}
