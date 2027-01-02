//! Convenience methods for common binding lookups. The underlying World and ECS stay public.
use crate::{
    ecs::{EcsWorldExt, Entity},
    fileloader::{
        material_v2::ResolvedMaterialV2,
        uid::{AssetUid, ResourceKind},
        world_format::CellId,
    },
    foundation::Result,
    gameplay::{DeferredGameplayCmd, GameplayContext},
    input::InputState,
    render::material::DynamicMaterial,
    residency::AssetGroupProgress,
    scene::{
        AssetHandle, GlobalRenderParams, MeshRenderer, Name, PRIORITY_HIGH, RenderCustomData,
        StreamRequest, StreamingSource, WorldStreamingState,
    },
    ui::{UiIdIndex, UiProgressBar, UiText, UiVisible},
    window::{PresentMode, WindowCommand, WindowMode, WindowState},
};

impl GameplayContext<'_> {
    /// Ready after the graph and all referenced tracks have bound successfully.
    pub fn animator(
        &mut self,
        entity: Entity,
    ) -> Option<crate::ecs::Mut<'_, crate::animation::RuntimeAnimator>> {
        self.world
            .ecs
            .get_mut::<crate::animation::RuntimeAnimator>(entity)
    }

    pub fn animation_socket(
        &self,
        entity: Entity,
        name: &str,
    ) -> Option<crate::foundation::math::Mat4> {
        let actor = self
            .world
            .ecs
            .get::<crate::animation::RuntimeAnimator>(entity)?;
        let transform = self.world.ecs.get::<crate::scene::WorldTransform>(entity)?;
        Some(transform.model * actor.player.socket(name)?)
    }

    pub fn animation_curve(&self, entity: Entity, name: &str) -> Option<f32> {
        self.world
            .ecs
            .get::<crate::animation::RuntimeAnimator>(entity)?
            .player
            .curve(name)
    }

    pub fn play_animation_with_rate(
        &mut self,
        entity: Entity,
        name: &str,
        rate: f32,
    ) -> Result<u64> {
        let mut actor = self.animator(entity).ok_or_else(|| {
            crate::foundation::Error("entity has no bound RuntimeAnimator".into())
        })?;
        actor.player.play_with_rate(name, rate)
    }

    pub fn update_warp_target(
        &mut self,
        entity: Entity,
        token: u64,
        target: crate::animation::Motion,
    ) -> Result<()> {
        let mut actor = self.animator(entity).ok_or_else(|| {
            crate::foundation::Error("entity has no bound RuntimeAnimator".into())
        })?;
        actor.player.update_warp_target(token, target)
    }

    pub fn set_bone_override(
        &mut self,
        entity: Entity,
        override_op: crate::animation::BoneOverride,
    ) -> Result<()> {
        let mut actor = self.animator(entity).ok_or_else(|| {
            crate::foundation::Error("entity has no bound RuntimeAnimator".into())
        })?;
        actor.player.set_bone_override(override_op)
    }

    pub fn clear_bone_overrides(&mut self, entity: Entity) {
        if let Some(mut actor) = self.animator(entity) {
            actor.player.clear_bone_overrides();
        }
    }

    pub fn bound_entity(&self, property: &str) -> Option<Entity> {
        let id = u32::try_from(self.properties.get(property)?.get("entity")?.as_u64()?).ok()?;
        super::session::local_entity(self.world, self.owner, id)
    }
    pub fn find_entity(&mut self, name: &str) -> Option<Entity> {
        self.world
            .ecs
            .query::<(Entity, &Name)>()
            .iter(&self.world.ecs)
            .find(|(_, n)| n.0 == name)
            .map(|(e, _)| e)
    }
    pub fn ui_entity(&self, id: &str) -> Option<Entity> {
        self.world
            .ecs
            .get_resource::<UiIdIndex>()?
            .lookup(self.page, id)
    }
    pub fn set_text(&mut self, id: &str, text: impl Into<String>) {
        if let Some(e) = self.ui_entity(id)
            && let Some(mut t) = self.world.ecs.get_mut::<UiText>(e)
        {
            t.content = text.into();
        }
    }
    pub fn set_visible(&mut self, id: &str, visible: bool) {
        if let Some(e) = self.ui_entity(id)
            && let Some(mut v) = self.world.ecs.get_mut::<UiVisible>(e)
            && v.0 != visible
        {
            v.0 = visible;
        }
    }
    pub fn set_progress(&mut self, id: &str, value: f32) {
        if let Some(e) = self.ui_entity(id)
            && let Some(mut bar) = self.world.ecs.get_mut::<UiProgressBar>(e)
        {
            bar.value = value.clamp(0., 1.);
        }
    }
    pub fn set_ui_focus(&mut self, entity: Entity) {
        crate::ui::set_ui_focus(&mut self.world.ecs, Some(entity));
    }
    pub fn clear_ui_focus(&mut self) {
        crate::ui::set_ui_focus(&mut self.world.ecs, None);
    }
    pub fn input(&self) -> &InputState {
        self.tick_input
            .unwrap_or_else(|| self.world.ecs.resource::<InputState>())
    }
    pub fn window(&self) -> &WindowState {
        self.world.ecs.resource::<WindowState>()
    }
    pub fn load_scene(&mut self, name: impl Into<String>) {
        self.deferred
            .push(DeferredGameplayCmd::LoadScene(name.into()))
    }
    pub fn mount_ui(&mut self, target: impl Into<String>) {
        self.deferred
            .push(DeferredGameplayCmd::MountUi(target.into()))
    }
    pub fn unmount_ui(&mut self, target: impl Into<String>) {
        self.deferred
            .push(DeferredGameplayCmd::UnmountUi(target.into()))
    }
    pub fn set_window_mode(&mut self, mode: WindowMode) {
        self.deferred
            .push(DeferredGameplayCmd::Window(WindowCommand::SetMode { mode }));
    }
    pub fn toggle_fullscreen(&mut self) {
        self.deferred
            .push(DeferredGameplayCmd::Window(WindowCommand::ToggleFullscreen));
    }
    pub fn set_window_size(&mut self, width: u32, height: u32) {
        self.deferred
            .push(DeferredGameplayCmd::Window(WindowCommand::SetSize {
                width: width.clamp(1, 8192),
                height: height.clamp(1, 8192),
            }));
    }
    pub fn set_window_title(&mut self, title: impl Into<String>) {
        self.deferred
            .push(DeferredGameplayCmd::Window(WindowCommand::SetTitle {
                title: title.into(),
            }));
    }
    pub fn set_cursor_visible(&mut self, visible: bool) {
        self.deferred.push(DeferredGameplayCmd::Window(
            WindowCommand::SetCursorVisible { visible },
        ));
    }
    pub fn set_cursor_locked(&mut self, locked: bool) {
        self.deferred.push(DeferredGameplayCmd::Window(
            WindowCommand::SetCursorLocked { locked },
        ));
    }
    pub fn set_present_mode(&mut self, mode: PresentMode) {
        self.deferred
            .push(DeferredGameplayCmd::Window(WindowCommand::SetPresentMode {
                mode,
            }));
    }
    pub fn set_frame_rate_limit(&mut self, max_fps: u32, unfocused_fps: u32) {
        self.deferred.push(DeferredGameplayCmd::Window(
            WindowCommand::SetFrameRateLimit {
                max_fps: max_fps.min(1000),
                unfocused_fps: unfocused_fps.min(1000),
            },
        ));
    }
    pub fn request_exit(&mut self) {
        self.deferred
            .push(DeferredGameplayCmd::Window(WindowCommand::RequestExit));
    }

    /// Updates `@group(0) @binding(12) user_globals.wind` (`dir.xyz, strength`).
    pub fn set_global_wind(&mut self, wind: [f32; 4]) {
        self.world.global_params.wind = wind;
    }

    /// Updates `@group(0) @binding(12) user_globals.custom[slot]` (`slot` in `0..8`).
    pub fn set_global_param(&mut self, slot: usize, value: [f32; 4]) {
        if let Some(dst) = self.world.global_params.custom.get_mut(slot) {
            *dst = value;
        }
    }

    /// Cross-fade dual-state lightmaps, irradiance and local reflections in
    /// this world. 0 selects the primary bake and 1 the alternate. Non-finite
    /// values reset to 0. Animate live lights separately with the same curve.
    pub fn set_baked_lighting_blend(&mut self, blend: f32) {
        self.world.global_params.baked_lighting_blend =
            GlobalRenderParams::bounded_lighting_blend(blend);
    }

    /// Sets per-entity `Object.custom_data` without breaking material batching.
    pub fn set_entity_custom_data(&mut self, entity: Entity, data: [[f32; 4]; 2]) -> Result<()> {
        self.world
            .ecs
            .try_insert_component(entity, RenderCustomData(data))
    }

    /// Clones a loaded material into a zero-compile runtime `DynamicMaterial`.
    pub fn create_dynamic_material(&self, source_uid: AssetUid) -> Result<DynamicMaterial> {
        DynamicMaterial::from_asset(self.assets, source_uid)
    }

    /// Assigns a material handle to `slot` on `entity`'s `MeshRenderer`.
    pub fn set_entity_material(
        &mut self,
        entity: Entity,
        slot: usize,
        material: AssetHandle<ResolvedMaterialV2>,
    ) {
        // A position names a draw range of the authored base mesh, even if
        // only a coarser tier is resident or its ranges are reordered.
        let Some(renderer) = self.world.ecs.get::<MeshRenderer>(entity) else {
            return;
        };
        let Some(table) = self
            .world
            .ecs
            .get_resource::<crate::scene::MeshDescriptors>()
        else {
            return;
        };
        let Some(model) = table.get(renderer.handle()) else {
            return;
        };
        let Some(level) = model.levels.first() else {
            return;
        };
        let name = level.ranges.get(slot).cloned().or_else(|| {
            let (_, geometry) = self.assets.get_mesh_by_uid(level.geometry)?;
            Some(geometry.submeshes.get(slot)?.slot_id.clone())
        });
        if let Some(name) = name {
            self.set_entity_slot_material(entity, &name, None, Some(material));
        }
    }

    /// Assign a logical slot for one LOD or all LODs. Pass no material to
    /// restore inheritance. The streaming step prepares and commits the change.
    pub fn set_entity_slot_material(
        &mut self,
        entity: Entity,
        slot: &str,
        lod: Option<u8>,
        material: Option<AssetHandle<ResolvedMaterialV2>>,
    ) {
        use crate::fileloader::cooked::MaterialOverride;
        use crate::scene::streaming::lod_cut::InstanceMaterialOverrides;
        if slot.trim().is_empty() || slot.len() > 256 {
            return;
        }
        let mut values = self
            .world
            .ecs
            .get::<InstanceMaterialOverrides>(entity)
            .cloned()
            .unwrap_or_default();
        values.0.retain(|v| v.slot != slot || v.lod != lod);
        if let Some(handle) = material.filter(|m| !m.uid.is_nil()) {
            values.0.push(MaterialOverride {
                slot: slot.to_owned(),
                lod,
                material: handle.uid,
            });
        }
        if values.0.is_empty() {
            self.world
                .ecs
                .try_remove_component::<InstanceMaterialOverrides>(entity);
        } else {
            let _ = self.world.ecs.try_insert_component(entity, values);
        }
    }

    /// Declares the source of a CPU pose sample for this frame. Hidden rigs don't
    /// inherit the renderer's material or upload requirements.
    pub fn prepare_pose(&mut self, source: Entity, mesh: AssetUid, clip: AssetUid) {
        let ecs = &mut self.world.ecs;
        ecs.init_resource::<crate::scene::streaming::demand::PlayDemands>();
        let mut play = ecs.resource_mut::<crate::scene::streaming::demand::PlayDemands>();
        play.sampling.insert((source, mesh, ResourceKind::Mesh));
        play.sampling
            .insert((source, clip, ResourceKind::AnimationClip));
    }

    pub fn scene_progress(&self) -> AssetGroupProgress {
        crate::scene::streaming::demand::scene_progress(&self.world.ecs, self.lifecycle)
    }

    pub fn retry_scene_assets(&mut self) {
        crate::scene::streaming::demand::retry_scene(&self.world.ecs, self.lifecycle);
    }

    pub fn retry_asset(&mut self, uid: AssetUid, kind: ResourceKind) {
        self.lifecycle.retry_failed(uid, kind);
    }

    fn scoped_group(&self, name: &str) -> String {
        format!(
            "{}:{:?}:{}",
            self.world.instance_id.0,
            self.owner.map(Entity::to_bits),
            name
        )
    }

    /// Preloads a named batch of assets via deterministic ref-counted leases.
    pub fn preload_group(
        &mut self,
        name: impl Into<String>,
        assets: &[(AssetUid, ResourceKind)],
        required: bool,
    ) {
        let key = self.scoped_group(&name.into());
        let ecs = &mut self.world.ecs;
        ecs.init_resource::<crate::scene::streaming::demand::PlayDemands>();
        ecs.resource_mut::<crate::scene::streaming::demand::PlayDemands>()
            .groups
            .insert(key.clone(), self.owner);
        self.lifecycle
            .preload_group(key, assets, PRIORITY_HIGH, required);
    }

    pub fn preload_cpu_group(
        &mut self,
        name: &str,
        assets: &[(AssetUid, ResourceKind)],
        required: bool,
    ) {
        let key = self.scoped_group(name);
        let ecs = &mut self.world.ecs;
        ecs.init_resource::<crate::scene::streaming::demand::PlayDemands>();
        ecs.resource_mut::<crate::scene::streaming::demand::PlayDemands>()
            .groups
            .insert(key.clone(), self.owner);
        self.lifecycle
            .preload_cpu_group(key, assets, PRIORITY_HIGH, required);
    }

    /// Releases a previously preloaded `AssetGroup`, allowing Grace TTL / LRU eviction.
    pub fn release_group(&mut self, name: &str) {
        let key = self.scoped_group(name);
        if let Some(mut play) = self
            .world
            .ecs
            .get_resource_mut::<crate::scene::streaming::demand::PlayDemands>()
        {
            play.groups.remove(&key);
        }
        self.lifecycle.release_group(&key);
    }

    /// Queries multi-stage CPU/GPU readiness and failure status for a named `AssetGroup`.
    pub fn group_progress(&self, name: &str) -> AssetGroupProgress {
        self.lifecycle.group_progress(&self.scoped_group(name))
    }

    /// Returns `true` iff every asset in `name` is `GpuReady` with zero required failures.
    pub fn is_group_gpu_ready(&self, name: &str) -> bool {
        self.lifecycle.is_group_gpu_ready(&self.scoped_group(name))
    }

    /// Toggles a world `DataLayer` by name (activating or unloading its boxes/groups).
    pub fn set_data_layer(&mut self, layer: &str, active: bool) -> bool {
        self.world
            .ecs
            .get_resource_mut::<WorldStreamingState>()
            .is_some_and(|mut state| state.set_data_layer(layer, active))
    }

    /// Hold the placement's entry. Inner Cells continue to stream normally.
    pub fn load_level(&mut self, placement: Entity) -> bool {
        self.world
            .request_streaming(self.owner, StreamRequest::LoadLevel(placement), true)
    }

    pub fn unload_level(&mut self, placement: Entity) -> bool {
        self.world
            .request_streaming(self.owner, StreamRequest::LoadLevel(placement), false)
    }

    /// Hold all Cells of this placement, leaving external soft references on demand.
    pub fn pin_level(&mut self, placement: Entity) -> bool {
        self.world
            .request_streaming(self.owner, StreamRequest::PinLevel(placement), true)
    }

    pub fn unpin_level(&mut self, placement: Entity) -> bool {
        self.world
            .request_streaming(self.owner, StreamRequest::PinLevel(placement), false)
    }

    pub fn pin_entity(&mut self, entity: Entity) -> bool {
        self.world
            .request_streaming(self.owner, StreamRequest::PinEntity(entity), true)
    }

    pub fn unpin_entity(&mut self, entity: Entity) -> bool {
        self.world
            .request_streaming(self.owner, StreamRequest::PinEntity(entity), false)
    }

    pub fn pin_cell(&mut self, id: CellId) -> bool {
        self.world
            .request_streaming(self.owner, StreamRequest::PinCell(id), true)
    }

    pub fn unpin_cell(&mut self, id: CellId) -> bool {
        self.world
            .request_streaming(self.owner, StreamRequest::PinCell(id), false)
    }

    pub fn pin_cell_by_label(&mut self, label: &str) -> bool {
        self.world
            .streaming_state()
            .and_then(|s| s.find_cell_by_label(label))
            .is_some_and(|id| self.pin_cell(id))
    }

    pub fn unpin_cell_by_label(&mut self, label: &str) -> bool {
        self.world
            .streaming_state()
            .and_then(|s| s.find_cell_by_label(label))
            .is_some_and(|id| self.unpin_cell(id))
    }

    /// Registers or updates an entity as an active world `StreamingSource`.
    pub fn set_streaming_source(&mut self, entity: Entity, radius_scale: f32) -> Result<()> {
        self.world.ecs.try_insert_component(
            entity,
            StreamingSource {
                radius_scale: if radius_scale.is_finite() && radius_scale > 0.0 {
                    radius_scale
                } else {
                    1.0
                },
                priority: 1,
                enabled: true,
            },
        )
    }

    /// Immediately reclaims all zero-reference, unpinned CPU assets and queues GPU evictions.
    pub fn evict_unused_now(&mut self) -> Vec<(AssetUid, ResourceKind)> {
        let frame = self.lifecycle.current_frame();
        let evicted = self.lifecycle.evict_unused_now(frame);
        for &(uid, kind) in &evicted {
            self.assets.evict_uid(kind, uid);
        }
        evicted
    }
}
