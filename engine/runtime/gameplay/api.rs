//! Convenience methods for common binding lookups. The underlying World and ECS stay public.
use crate::{
    ecs::{EcsWorldExt, Entity},
    fileloader::{material_v2::ResolvedMaterialV2, uid::AssetUid},
    foundation::Result,
    gameplay::{DeferredGameplayCmd, GameplayContext},
    input::InputState,
    render::material::DynamicMaterial,
    scene::{AssetHandle, MeshRenderer, Name, RenderCustomData},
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
}
