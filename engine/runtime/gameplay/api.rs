//! Convenience methods for common binding lookups. The underlying World and ECS stay public.
use crate::{
    ecs::{EcsWorldExt, Entity},
    fileloader::{
        material_v2::ResolvedMaterialV2,
        uid::{AssetUid, ResourceKind},
        world_format::SectionId,
    },
    foundation::Result,
    gameplay::{DeferredGameplayCmd, GameplayContext},
    input::InputState,
    render::material::DynamicMaterial,
    residency::AssetGroupProgress,
    scene::{
        AssetHandle, MeshRenderer, Name, PRIORITY_HIGH, RenderCustomData, StreamingSource,
        WorldStreamingState,
    },
    ui::{UiIdIndex, UiProgressBar, UiText, UiVisible},
};

impl GameplayContext<'_> {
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
    pub fn input(&self) -> &InputState {
        self.world.ecs.resource::<InputState>()
    }
    pub fn load_scene(&mut self, name: impl Into<String>) {
        self.deferred
            .push(DeferredGameplayCmd::LoadScene(name.into()))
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
        if let Some(mut mr) = self.world.ecs.get_mut::<MeshRenderer>(entity) {
            if mr.materials.len() <= slot {
                mr.materials.resize(slot + 1, None);
            }
            mr.materials[slot] = Some(material);
        }
    }

    /// Preloads a named batch of assets via deterministic ref-counted leases.
    pub fn preload_group(
        &mut self,
        name: impl Into<String>,
        assets: &[(AssetUid, ResourceKind)],
        required: bool,
    ) {
        self.lifecycle
            .preload_group(name, assets, PRIORITY_HIGH, required);
    }

    /// Releases a previously preloaded `AssetGroup`, allowing Grace TTL / LRU eviction.
    pub fn release_group(&mut self, name: &str) {
        self.lifecycle.release_group(name);
    }

    /// Queries multi-stage CPU/GPU readiness and failure status for a named `AssetGroup`.
    pub fn group_progress(&self, name: &str) -> AssetGroupProgress {
        self.lifecycle.group_progress(name)
    }

    /// Returns `true` iff every asset in `name` is `GpuReady` with zero required failures.
    pub fn is_group_gpu_ready(&self, name: &str) -> bool {
        self.lifecycle.is_group_gpu_ready(name)
    }

    /// Toggles a world `DataLayer` by name (activating or unloading its boxes/groups).
    pub fn set_data_layer(&mut self, layer: &str, active: bool) -> bool {
        self.world
            .ecs
            .get_resource_mut::<WorldStreamingState>()
            .is_some_and(|mut state| state.set_data_layer(layer, active))
    }

    /// Manually pins a `Section Box` so it loads and any distant HLOD covering it yields.
    pub fn pin_section(&mut self, section_id: SectionId) -> bool {
        self.world
            .ecs
            .get_resource_mut::<WorldStreamingState>()
            .is_some_and(|mut state| state.pin_section(section_id))
    }

    /// Releases a manual pin on a `Section Box`.
    pub fn unpin_section(&mut self, section_id: SectionId) -> bool {
        self.world
            .ecs
            .get_resource_mut::<WorldStreamingState>()
            .is_some_and(|mut state| state.unpin_section(section_id))
    }

    /// Manually pins a `Section Box` looked up by label.
    pub fn pin_section_by_label(&mut self, label: &str) -> bool {
        self.world
            .ecs
            .get_resource_mut::<WorldStreamingState>()
            .is_some_and(|mut state| {
                state
                    .find_section_by_label(label)
                    .is_some_and(|sid| state.pin_section(sid))
            })
    }

    /// Releases a manual pin on a `Section Box` looked up by label.
    pub fn unpin_section_by_label(&mut self, label: &str) -> bool {
        self.world
            .ecs
            .get_resource_mut::<WorldStreamingState>()
            .is_some_and(|mut state| {
                state
                    .find_section_by_label(label)
                    .is_some_and(|sid| state.unpin_section(sid))
            })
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
