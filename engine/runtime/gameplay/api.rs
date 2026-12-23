//! Convenience methods for common binding lookups. The underlying World and ECS stay public.
use crate::{
    ecs::Entity,
    gameplay::{DeferredGameplayCmd, GameplayContext},
    input::InputState,
    scene::Name,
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
}
