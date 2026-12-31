use super::*;
use falx_runtime::{
    fileloader::cooked::AnimationClipAsset,
    residency::AssetLifecycleManager,
    scene::{AssetStore, EntityAssetLeases, PRIORITY_HIGH},
};
use std::collections::HashSet;

impl RigPreview {
    pub fn install(
        mut self,
        ecs: &mut EcsWorld,
        store: &AssetStore,
        lifecycle: &mut AssetLifecycleManager,
    ) {
        Self::reset(ecs, lifecycle);
        self.hold(
            ecs,
            store,
            lifecycle,
            std::iter::once((self.skeleton, ResourceKind::Mesh)),
        );
        ecs.insert_resource(self);
    }

    // A separate owner keeps sampling independent of visibility and renderer
    // LOD changes. World::release_all_leases also drains it on slot replacement.
    fn hold(
        &mut self,
        ecs: &mut EcsWorld,
        store: &AssetStore,
        lifecycle: &mut AssetLifecycleManager,
        assets: impl Iterator<Item = (AssetUid, ResourceKind)>,
    ) {
        let mut seen = HashSet::new();
        let leases = assets
            .filter(|key| seen.insert(*key))
            .map(|(uid, kind)| {
                if !lifecycle.is_cpu_or_gpu_ready(uid, kind)
                    && let Some(version) = store.resident_version(kind, uid)
                {
                    lifecycle.on_cpu_ready(uid, kind, version, store.cpu_bytes_of(kind, uid));
                }
                lifecycle.acquire_cpu_lease(uid, kind, PRIORITY_HIGH, false)
            })
            .collect();
        // Acquire before releasing so an in-flight read shared by both
        // documents never drops to zero references.
        if let Some(mut owner) = self
            .lease_owner
            .and_then(|id| ecs.get_mut::<EntityAssetLeases>(id))
        {
            for old in std::mem::replace(&mut owner.leases, leases) {
                lifecycle.release_lease(old);
            }
        } else {
            self.lease_owner = Some(ecs.spawn(EntityAssetLeases { leases }).id());
        }
    }

    pub fn reset(ecs: &mut EcsWorld, lifecycle: &mut AssetLifecycleManager) {
        let Some(preview) = ecs.remove_resource::<Self>() else {
            return;
        };
        if let Some(terrain_entity) = preview.terrain_entity {
            ecs.despawn(terrain_entity);
        }
        let Some(id) = preview.lease_owner else {
            return;
        };
        if let Some(mut owner) = ecs.get_mut::<EntityAssetLeases>(id) {
            for lease in owner.leases.drain(..) {
                lifecycle.release_lease(lease);
            }
        }
        ecs.despawn(id);
    }

    // The preview entities, skin indices and projected joint tree belong to
    // the installed rig. A different hierarchy needs a new editor_rig_open.
    fn check_rig(
        &mut self,
        store: &AssetStore,
        lifecycle: &mut AssetLifecycleManager,
    ) -> Result<()> {
        let uid = self.skeleton;
        let (version, mesh) = store.get_mesh_by_uid(uid).ok_or_else(|| {
            lifecycle.request_reload(uid, ResourceKind::Mesh, PRIORITY_HIGH);
            Error(format!("waiting for skeleton {uid} · 模型尚未加载"))
        })?;
        if self.rig_version != Some(version) {
            if mesh.binding.as_ref().is_none_or(|b| b.rig != self.rig) {
                return Err(Error(format!(
                    "waiting for skeleton {uid} · 模型骨架已更新"
                )));
            }
            self.rig_version = Some(version);
        }
        Ok(())
    }

    pub(super) fn bind_graph(
        &mut self,
        ecs: &mut EcsWorld,
        store: &AssetStore,
        lifecycle: &mut AssetLifecycleManager,
        program: &Arc<Program>,
    ) -> Result<Player> {
        ensure(
            self.skeleton == program.source.skeleton,
            "请打开与动画图匹配的模型骨架",
        )?;
        if self
            .program
            .as_ref()
            .is_none_or(|p| !Arc::ptr_eq(p, program))
        {
            self.hold(ecs, store, lifecycle, program.assets());
            self.program = Some(Arc::clone(program));
            self.clip = None;
            self.requested_clip = None;
            self.path.clear();
        }
        self.check_rig(store, lifecycle)?;
        // Fetch current revisions even on a plan hit. Explicit host unloads
        // retire the payload without invalidating our lease receipts.
        Player::from_store(Arc::clone(program), store).inspect_err(|_| {
            for (uid, kind) in program.assets() {
                if !store.is_resident(kind, uid) {
                    lifecycle.request_reload(uid, kind, PRIORITY_HIGH);
                }
            }
        })
    }

    pub fn bind_clip(
        &mut self,
        ecs: &mut EcsWorld,
        store: &AssetStore,
        lifecycle: &mut AssetLifecycleManager,
        clip: Option<AssetUid>,
    ) -> Result<Option<(u64, Arc<AnimationClipAsset>)>> {
        // The previous sample may still be on screen during a pending read.
        if self.lease_owner.is_none() || self.program.is_some() || self.requested_clip != clip {
            let assets = std::iter::once((self.skeleton, ResourceKind::Mesh))
                .chain(clip.map(|uid| (uid, ResourceKind::AnimationClip)));
            self.hold(ecs, store, lifecycle, assets);
            self.program = None;
            self.requested_clip = clip;
        }
        self.check_rig(store, lifecycle)?;
        clip.map(|uid| {
            store.get_animation_by_uid(uid).ok_or_else(|| {
                lifecycle.request_reload(uid, ResourceKind::AnimationClip, PRIORITY_HIGH);
                Error("片段尚未加载".into())
            })
        })
        .transpose()
    }
}
