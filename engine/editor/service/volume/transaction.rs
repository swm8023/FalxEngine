use super::*;
use falx_runtime::application::{Application, AssetCommand};

impl Editor {
    pub fn pending_volumes(&self) -> Result<Pending> {
        let pending = self.pending_file_sync();
        let files = pending
            .writes
            .into_iter()
            .filter(|p| is_volume(p))
            .map(|p| Ok((p.clone(), utf8(self.project.files[&p].clone())?)))
            .collect::<Result<_>>()?;
        let deleted = pending
            .deletes
            .into_iter()
            .filter(|p| is_volume(p))
            .collect();
        Ok(Pending { files, deleted })
    }

    /// In-flight downloads and later remounts must respect the local revision.
    pub fn dirty_volume(&self, uid: AssetUid) -> Option<&VolumeAsset> {
        let path = &self.project.registry.get(uid)?.source_file;
        let saved = self.saved_hashes.get(path).map(String::as_str);
        self.volume_assets
            .get(&uid)
            .filter(|_| self.project.file_hash(path) != saved)
    }

    pub(crate) fn prepare_volumes(
        &self,
        changes: &[Change],
        forward: bool,
    ) -> Result<AssetRegistry> {
        let mut index = self.project.registry.clone();
        for change in changes {
            let path = &change.path;
            let uid = change.after.asset.source.uid()?;
            let old = if forward {
                change.before.as_ref()
            } else {
                Some(&change.after)
            };
            if let Some(bytes) = self.project.files.get(path) {
                ensure(
                    old.is_some_and(|r| r.text.as_bytes() == bytes),
                    &format!("stale Volume edit {path}"),
                )?;
            }
            for revision in change.before.iter().chain([&change.after]) {
                revision.asset.validate()?;
                ensure(
                    revision.asset.source.uid()? == uid
                        && build::parse_source(path, revision.text.as_bytes())?
                            == revision.asset.source,
                    "Volume revision mismatch",
                )?;
            }
            if let Some(rev) = if forward {
                Some(&change.after)
            } else {
                change.before.as_ref()
            } {
                index.insert(record(path, rev.text.as_bytes())?)?;
            } else if let Some(r) = index.records.remove(&uid) {
                ensure(
                    r.kind.is_volume() && r.source_file == *path,
                    "stale Volume deletion",
                )?;
                index.path_to_uid.remove(r.package_path.as_str());
            }
        }
        Ok(index)
    }

    // Called only after every file and scene patch has been checked. Publication
    // of new slots and binding programs stays at the runtime's frame boundary.
    pub(crate) fn install_volumes(
        &mut self,
        app: &mut Application,
        index: AssetRegistry,
        changes: &[Change],
        forward: bool,
    ) {
        self.project.registry = index;
        for change in changes {
            let uid = change.after.asset.source.uid().unwrap();
            let path = &change.path;
            if forward
                && !self.project.files.contains_key(path)
                && let Some(old) = &change.before
            {
                self.saved_hashes
                    .insert(path.clone(), hex_encode(&sha256(old.text.as_bytes())[..16]));
            }
            if let Some(rev) = if forward {
                Some(&change.after)
            } else {
                change.before.as_ref()
            } {
                self.project
                    .set_file(path.clone(), rev.text.as_bytes().to_vec());
                self.volume_assets.insert(uid, rev.asset.clone());
                app.install_streamed_asset(uid, CookedAsset::Volume(rev.asset.clone()));
            } else {
                self.volume_assets.remove(&uid);
                self.project.remove_file(path);
                app.dispatch(AssetCommand::Remove(uid, change.after.asset.source.kind()));
            }
        }
        let _ = self.project.refresh_registry_file();
    }
}
