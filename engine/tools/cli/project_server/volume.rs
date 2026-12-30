//! The editor owns unsaved documents. Resolve their dependencies against
//! the server index without shipping every source scene to either host.
use super::*;
use falx_build::project::SceneToml;
use falx_editor::service::{editor_changes::Patch, volume as commands};
use serde_json::json;

#[derive(Clone, Deserialize, serde::Serialize)]
pub(super) struct MapSnapshot {
    map: AssetUid,
    patches: Vec<Patch>,
}

#[derive(Deserialize)]
struct Request {
    project_id: String,
    revision: String,
    #[serde(flatten)]
    active: MapSnapshot,
    #[serde(flatten)]
    pending: commands::Pending,
    command: commands::Command,
}

impl ProjectServer {
    pub(super) fn volume_scene(
        &self,
        registry: &AssetRegistry,
        snapshot: &MapSnapshot,
    ) -> Result<(String, SceneToml)> {
        let path = &registry
            .get(snapshot.map)
            .filter(|r| r.kind == ResourceKind::Scene)
            .ok_or("unknown edit map")?
            .source_file;
        let mut doc = SceneToml::parse(path, &self.store.read_file(path)?)?;
        if doc.uid != snapshot.map {
            return Err("scene UID mismatch".into());
        }
        let mut rows = doc.entities.drain(..).map(|row| (row.id, row)).collect();
        map_cache::save::merge(&mut rows, &mut doc.next_id, &snapshot.patches)?;
        doc.entities = rows.into_values().collect();
        doc.normalize()?;
        Ok((path.clone(), doc))
    }

    pub(super) fn check_volume_revision(
        &self,
        base: &AssetRegistry,
        active: Option<&MapSnapshot>,
    ) -> Result<()> {
        if base.volume_scenes.is_empty()
            && base.volume.is_empty()
            && !base.records.values().any(|r| r.kind.is_volume())
        {
            return Ok(());
        }
        let mut files = commands::Files::new();
        let mut index = base.clone();
        if let Some(snapshot) = active {
            let (path, doc) = self.volume_scene(base, snapshot)?;
            index.index_volume_scene(&doc)?;
            files.insert(path, String::from_utf8(doc.to_toml_bytes()?)?);
        }
        commands::validate_project(&index, |path| {
            commands::read_file(path, &files, |p| self.store.read_file(p))
        })?;
        Ok(())
    }

    pub(super) fn api_volume(&self, body: &[u8]) -> HttpResponse {
        let req: Request = match serde_json::from_slice(body) {
            Ok(r) => r,
            Err(e) => return HttpResponse::text(400, format!("invalid Volume request: {e}")),
        };
        let _guard = self.import_lock.lock().unwrap();
        let state = self.state.read().unwrap();
        if req.project_id != crate::native_project::project_id(&self.project_root)
            || req.revision != state.revision
        {
            return HttpResponse::text(409, "Volume base revision changed");
        }
        let prepare = || -> Result<_> {
            let scene = match &req.command {
                commands::Command::Impact { .. } | commands::Command::Write { .. } => {
                    Some(self.volume_scene(&state.registry, &req.active)?.1)
                }
                _ => None,
            };
            let response =
                commands::execute(&state.registry, req.pending, scene, req.command, |p| {
                    self.store.read_file(p)
                })?;
            let mut file_hashes = BTreeMap::new();
            if let Some(changes) = response["changes"].as_array() {
                for change in changes {
                    let path = change["path"].as_str().ok_or("missing Volume path")?;
                    if self.store.exists(path) {
                        if change["before"].is_null() {
                            return Err(format!("{path} already exists").into());
                        }
                        file_hashes.insert(path, hex_encode(&sha256(&self.store.read_file(path)?)));
                    }
                }
            }
            Ok(serde_json::to_vec(
                &json!({"result":response,"file_hashes":file_hashes}),
            )?)
        };
        match prepare() {
            Ok(bytes) => HttpResponse::json(200, bytes).with_header("Cache-Control", "no-store"),
            Err(e) => HttpResponse::text(400, e.to_string()),
        }
    }
}
