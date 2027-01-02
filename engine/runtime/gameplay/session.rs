//! UE-style centralized `GameInstance`, `GameplayHost` trait, deferred gameplay commands,
//! and `PlaySession` managing active Play simulation and cross-map transitions.

use crate::fileloader::{ecs_asset::PersistentId, uid::AssetUid};
use crate::foundation::{Result, WorldId};
use crate::gameplay::components::GameplayValue;
use crate::residency::AssetLifecycleManager;
use crate::scene::{
    AssetStore, World,
    components::{Behaviors, Binding, UiDocument, registry},
    streaming::{active, demand::PlayDemands},
};
use crate::ui::{UiDrawList, UiEvent, mount_ui_layout, unmount_ui_layout};
use crate::volume::VolumeHolder;
use std::collections::BTreeMap;
use std::sync::Arc;

/// Standard isolated `WorldId` used by both Web and Native editors for Play-In-Editor (PIE).
pub const WORLD_PLAY: WorldId = WorldId(4);

/// Cross-map persistent key-value store that survives `game.load_scene(...)` transitions
/// and resets cleanly when a Play session stops.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct GameInstance {
    values: BTreeMap<String, GameplayValue>,
}

impl GameInstance {
    pub fn get(&self, key: &str) -> Option<&GameplayValue> {
        self.values.get(key)
    }

    pub fn set(&mut self, key: impl Into<String>, value: GameplayValue) {
        self.values.insert(key.into(), value);
    }

    pub fn remove(&mut self, key: &str) -> Option<GameplayValue> {
        self.values.remove(key)
    }

    pub fn clear(&mut self) {
        self.values.clear();
    }

    pub fn is_empty(&self) -> bool {
        self.values.is_empty()
    }
}

/// Lifecycle state of an active `PlaySession`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PlayStatus {
    Running,
    Paused,
    Faulted(String),
}

/// Deferred structural commands queued by entity behaviors and flushed safely after hook exit.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DeferredGameplayCmd {
    LoadScene(String),
    MountUi(String),
    UnmountUi(String),
    StopPlay,
    Window(crate::window::WindowCommand),
}

/// Mutable runtime context passed into the running instance's gameplay hooks.
pub struct GameplayContext<'a> {
    /// Set only during the two fixed-step hooks. Starts at one per world.
    pub fixed_tick: Option<u64>,
    pub(super) tick_input: Option<&'a crate::input::InputState>,
    pub owner: Option<Entity>,
    pub page: Option<AssetUid>,
    pub properties: &'a Values,
    pub world: &'a mut World,
    pub assets: &'a AssetStore,
    pub lifecycle: &'a mut AssetLifecycleManager,
    pub instance: &'a mut GameInstance,
    pub deferred: &'a mut Vec<DeferredGameplayCmd>,
    pub logs: &'a mut Vec<String>,
    pub scenes: &'a BTreeMap<String, AssetUid>,
    pub ui_layouts: &'a BTreeMap<String, AssetUid>,
    pub(super) volume_holder: VolumeHolder,
    pub(super) module: Option<&'a super::bridge::Module>,
    propagation_stopped: &'a mut bool,
}

impl GameplayContext<'_> {
    pub fn log(&mut self, msg: impl Into<String>) {
        let text = msg.into();
        log::info!(target: "falx::gameplay", "{text}");
        self.logs.push(text);
    }

    /// Halts further bubbling of the current `UiEvent` to ancestor UI nodes, page controllers,
    /// and global hosts.
    pub fn stop_propagation(&mut self) {
        *self.propagation_stopped = true;
    }

    pub fn is_propagation_stopped(&self) -> bool {
        *self.propagation_stopped
    }
}

/// One instance per enabled binding. Systems may also be registered on ctx.world.systems.
pub trait GameplayHost: Send + Sync {
    fn on_start(&mut self, _ctx: &mut GameplayContext<'_>) -> Result<()> {
        Ok(())
    }
    fn on_ui_event(&mut self, _ctx: &mut GameplayContext<'_>, _event: &UiEvent) -> Result<()> {
        Ok(())
    }
    fn on_update(&mut self, _ctx: &mut GameplayContext<'_>, _dt: f32) -> Result<()> {
        Ok(())
    }
    /// Before each simulation step. Submit motion and forces here. Read input
    /// through ctx.input() so a pressed edge survives a frame without a tick.
    fn on_fixed_update(&mut self, _ctx: &mut GameplayContext<'_>, _dt: f32) -> Result<()> {
        Ok(())
    }
    /// After pose write-back. Read contacts and animation notifications here.
    fn on_after_physics(&mut self, _ctx: &mut GameplayContext<'_>, _dt: f32) -> Result<()> {
        Ok(())
    }
    fn on_stop(&mut self, _ctx: &mut GameplayContext<'_>) -> Result<()> {
        Ok(())
    }
}

/// The factory is captured at Play start. Map switches retain that exact version.
pub type GameplayFactory = fn(&str) -> Option<Box<dyn GameplayHost>>;

/// Project-level configuration bound to a `PlaySession`.
#[derive(Clone, Debug)]
pub struct PlayConfig {
    pub world_id: WorldId,
    pub default_font: Option<AssetUid>,
    pub scenes: BTreeMap<String, AssetUid>,
    pub ui_layouts: BTreeMap<String, AssetUid>,
    pub factory: Option<GameplayFactory>,
    /// Captured alongside the factory so a delayed mount cannot revive a retired module.
    pub module: Option<super::bridge::Module>,
}

impl Default for PlayConfig {
    fn default() -> Self {
        Self {
            world_id: WorldId(1),
            default_font: None,
            scenes: BTreeMap::new(),
            ui_layouts: BTreeMap::new(),
            factory: super::bridge::factory(),
            module: super::bridge::selection(),
        }
    }
}

impl PlayConfig {
    pub fn resolve_scene(&self, target: &str) -> Option<AssetUid> {
        resolve_asset_ref(&self.scenes, target, ".scene.toml")
    }

    pub fn resolve_ui(&self, target: &str) -> Option<AssetUid> {
        resolve_asset_ref(&self.ui_layouts, target, ".ui.toml")
    }
}

fn resolve_asset_ref(
    table: &BTreeMap<String, AssetUid>,
    target: &str,
    suffix: &str,
) -> Option<AssetUid> {
    let trimmed = target.trim();
    if let Ok(uid) = AssetUid::parse(trimmed) {
        return Some(uid);
    }
    let normalized = trimmed.trim_end_matches(suffix);
    if let Some(&uid) = table.get(normalized) {
        return Some(uid);
    }
    let with_slash = if normalized.starts_with('/') {
        normalized.to_owned()
    } else {
        format!("/{normalized}")
    };
    if let Some(&uid) = table.get(&with_slash) {
        return Some(uid);
    }
    table
        .iter()
        .find(|(path, _)| {
            path.rsplit('/')
                .next()
                .is_some_and(|stem| stem.eq_ignore_ascii_case(normalized))
        })
        .map(|(_, &uid)| uid)
}

use crate::ecs::{Entity, WorldInstanceId, query::QueryState};
use crate::gameplay::properties::{self, Values};
use crate::ui::UiInstance;
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct Mount {
    asset: AssetUid,
    instance: AssetUid,
}
pub(super) fn local_entity(w: &World, owner: Option<Entity>, id: u32) -> Option<Entity> {
    if let Some(page) = owner.and_then(|e| w.ecs.get::<UiInstance>(e)) {
        return w
            .ecs
            .get_resource::<crate::ui::UiIdIndex>()?
            .by_persistent
            .get(&(page.0, id))
            .copied();
    }
    if let Some(e) = owner {
        return w.resolve_file_entity(e, id);
    }
    w.source_id_to_entity.get(&id).copied()
}
struct Instance {
    volume_id: u64,
    owner: Option<Entity>,
    binding: Option<Binding>,
    properties: Values,
    page: Option<AssetUid>,
    started: bool,
    label: String,
    host: Box<dyn GameplayHost>,
}

fn next_volume_id() -> u64 {
    use std::sync::atomic::{AtomicU64, Ordering};
    static NEXT: AtomicU64 = AtomicU64::new(1);
    NEXT.fetch_add(1, Ordering::Relaxed)
}
#[derive(Clone, Copy)]
enum Hook<'a> {
    Start,
    Event(&'a UiEvent),
    Update(f32),
    Fixed(u64, f32),
    AfterPhysics(u64, f32),
    Stop,
}
impl Instance {
    fn matches(&self, owner: Entity, binding: &Binding) -> bool {
        self.owner == Some(owner) && self.binding.as_ref() == Some(binding)
    }
    fn accepts(&self, w: &World, event: &UiEvent) -> bool {
        self.owner.is_none()
            || self.page.is_some_and(|p| {
                w.ecs
                    .get::<UiInstance>(event.entity())
                    .is_some_and(|i| p == i.0)
            })
    }
}

/// Query state belongs to one ECS instance. A scene switch may reuse the
/// logical slot, but never the allocator or the cached archetype IDs.
struct PlayQueries {
    world: WorldInstanceId,
    pages: QueryState<(Entity, &'static UiDocument)>,
    bindings: QueryState<(Entity, &'static Behaviors, Option<&'static UiInstance>)>,
}
impl PlayQueries {
    fn for_world<'a>(slot: &'a mut Option<Self>, w: &mut World) -> &'a mut Self {
        if slot.as_ref().is_some_and(|q| q.world != w.instance_id) {
            *slot = None;
        }
        slot.get_or_insert_with(|| Self {
            world: w.instance_id,
            pages: w.ecs.query(),
            bindings: w.ecs.query(),
        })
    }
}

/// Active Play simulation session managing behavior instances,
/// asynchronous behavior/UI readiness, error containment, and deferred multi-map transitions.
pub struct PlaySession {
    fixed_input: super::fixed_input::FixedInput,
    volume_generation: u64,
    volume_world: Option<WorldInstanceId>,
    pub config: PlayConfig,
    pub status: PlayStatus,
    pub instance: GameInstance,
    pub active_scene_uid: Option<AssetUid>,
    explicit_pages: std::collections::BTreeSet<AssetUid>,
    instances: Vec<Instance>,
    queries: Option<PlayQueries>,
    mounts: BTreeMap<Entity, Mount>,
    has_bindings: bool,
    pending_scene_switch: Option<AssetUid>,

    stop_requested: bool,
    pending_window_commands: Vec<crate::window::WindowCommand>,
    pub logs: Vec<String>,
    pub errors: Vec<String>,
    pub last_ui_draw_list: Option<Arc<UiDrawList>>,
}

impl PlaySession {
    pub fn new(mut config: PlayConfig) -> Self {
        // An explicitly supplied, independent host factory takes precedence.
        if config.module.as_ref().is_some_and(|m| {
            config
                .factory
                .is_none_or(|f| !std::ptr::fn_addr_eq(f, m.factory))
        }) {
            config.module = None;
        }
        Self {
            fixed_input: Default::default(),
            volume_generation: next_volume_id(),
            volume_world: None,
            config,
            status: PlayStatus::Running,
            instance: GameInstance::default(),
            active_scene_uid: None,
            explicit_pages: Default::default(),
            instances: vec![],
            queries: None,
            mounts: BTreeMap::new(),
            has_bindings: false,
            pending_scene_switch: None,

            stop_requested: false,
            pending_window_commands: Vec::new(),
            logs: Vec::new(),
            errors: Vec::new(),
            last_ui_draw_list: None,
        }
    }

    pub fn take_window_commands(&mut self) -> Vec<crate::window::WindowCommand> {
        std::mem::take(&mut self.pending_window_commands)
    }

    pub fn request_stop(&mut self) {
        self.stop_requested = true;
    }

    /// Input can ask about scripts before the first tick. Only inspect the
    /// mounted components here. Host creation and callbacks stay in the schedule.
    pub(crate) fn bind_world(&mut self, scene_uid: Option<AssetUid>, world: &mut World) {
        let enabled = PlayQueries::for_world(&mut self.queries, world)
            .bindings
            .iter(&world.ecs)
            .any(|(_, behaviors, _)| behaviors.bindings.iter().any(|b| b.enabled));
        self.reset_bindings(scene_uid, enabled);
    }

    fn reset_bindings(&mut self, scene_uid: Option<AssetUid>, enabled: bool) {
        self.fixed_input = Default::default();
        self.active_scene_uid = scene_uid;
        self.mounts.clear();
        self.instances.clear();
        self.explicit_pages.clear();
        self.has_bindings = enabled;
        self.pending_scene_switch = None;
    }

    pub fn set_rust_host(&mut self, host: Box<dyn GameplayHost>) {
        self.instances.push(Instance {
            volume_id: next_volume_id(),
            host,
            label: "native".into(),
            properties: Values::new(),
            owner: None,
            page: None,
            binding: None,
            started: false,
        });
    }
    pub fn set_paused(&mut self, paused: bool) {
        if paused {
            self.fixed_input = Default::default();
        }
        match (&self.status, paused) {
            (PlayStatus::Running, true) => self.status = PlayStatus::Paused,
            (PlayStatus::Paused, false) => self.status = PlayStatus::Running,
            _ => {}
        }
    }

    pub fn is_running(&self) -> bool {
        matches!(self.status, PlayStatus::Running)
    }

    pub fn is_paused(&self) -> bool {
        matches!(self.status, PlayStatus::Paused)
    }

    pub fn has_behaviors(&self) -> bool {
        self.has_bindings || !self.instances.is_empty()
    }

    pub fn fault_message(&self) -> Option<&str> {
        match &self.status {
            PlayStatus::Faulted(msg) => Some(msg.as_str()),
            _ => None,
        }
    }

    pub fn stop_requested(&self) -> bool {
        self.stop_requested
    }

    pub fn take_stop_requested(&mut self) -> bool {
        std::mem::take(&mut self.stop_requested)
    }

    pub fn pending_scene_switch(&self) -> Option<AssetUid> {
        self.pending_scene_switch
    }

    pub fn drain_logs(&mut self) -> Vec<String> {
        std::mem::take(&mut self.logs)
    }

    pub fn drain_errors(&mut self) -> Vec<String> {
        std::mem::take(&mut self.errors)
    }

    /// Reconcile mounts before layout and hit testing, preserving unaffected instances.
    pub(crate) fn reconcile_ui(
        &mut self,
        world: &mut World,
        assets: &AssetStore,
        lifecycle: &mut AssetLifecycleManager,
    ) {
        // Called before any callbacks, including on paused frames and map switches.
        if self.config.module.as_ref().is_some_and(|m| !m.is_live()) {
            self.stop_host(world, assets, lifecycle);
            self.config.factory = None;
            self.config.module = None;
            self.fault("module", "gameplay module retired".into());
            return;
        }
        if self.volume_world != Some(world.instance_id) {
            if let Some(module) = &self.config.module
                && !module.registry.is_empty()
            {
                if let Err(e) =
                    crate::volume::install_gameplay(world, assets, lifecycle, &module.registry)
                {
                    self.fault("volume", e.0);
                    return;
                }
                crate::scene::hierarchy::propagate_resolved_poses_now(&mut world.ecs);
            }
            self.volume_world = Some(world.instance_id);
        }
        if !self.is_running() {
            return;
        }
        world.ecs.init_resource::<PlayDemands>();
        for uid in self.explicit_pages.clone() {
            if let Some((_, layout)) = assets.get_ui_layout_by_uid(uid) {
                let mut page = (*layout).clone();
                page.default_font = page.default_font.or(self.config.default_font);
                if let Err(err) = mount_ui_layout(&mut world.ecs, uid, &page) {
                    self.record_error("ui_mount", err.0);
                }
                self.explicit_pages.remove(&uid);
            }
        }
        let mut stale = Vec::new();
        for (&e, m) in &self.mounts {
            if world
                .ecs
                .get::<UiDocument>(e)
                .is_none_or(|ui| ui.asset != m.asset)
                || !active(&world.ecs, e)
            {
                stale.push(e)
            }
        }
        for e in stale {
            let m = self.mounts.remove(&e).unwrap();
            self.stop_page(world, assets, lifecycle, m.instance);
            unmount_ui_layout(&mut world.ecs, m.instance);
        }
        let mut pages = PlayQueries::for_world(&mut self.queries, world)
            .pages
            .iter(&world.ecs)
            .filter(|(owner, _)| active(&world.ecs, *owner) && !self.mounts.contains_key(owner))
            .map(|(owner, doc)| (owner, doc.asset))
            .collect::<Vec<_>>();
        pages.sort_unstable_by_key(|(e, _)| *e);
        for (owner, asset) in pages {
            let Some((_, layout)) = assets.get_ui_layout_by_uid(asset) else {
                continue;
            };
            let id = owner.to_bits();
            let instance = AssetUid::deterministic(
                "falx.ui.instance",
                &format!("{}:{asset}:{id}", world.instance_id.0),
            );
            let mut page = (*layout).clone();
            page.default_font = page.default_font.or(self.config.default_font);
            if let Err(err) = mount_ui_layout(&mut world.ecs, instance, &page) {
                self.fault("ui_mount", format!("entity {id} layout {asset}: {err}"));
                return;
            }
            self.mounts.insert(owner, Mount { asset, instance });
        }
    }
    fn invoke(
        &mut self,
        item: &mut Instance,
        hook: Hook<'_>,
        world: &mut World,
        assets: &AssetStore,
        lifecycle: &mut AssetLifecycleManager,
        propagation_stopped: &mut bool,
    ) {
        let volume_holder = VolumeHolder {
            generation: Some(self.volume_generation),
            behavior: Some(item.volume_id),
            entity: item.owner.map(|entity| crate::scene::EntityHandle {
                instance: world.instance_id,
                entity,
            }),
        };
        let mut deferred = Vec::new();
        let fixed_tick = match hook {
            Hook::Fixed(tick, _) | Hook::AfterPhysics(tick, _) => Some(tick),
            _ => None,
        };
        let mut ctx = GameplayContext {
            fixed_tick,
            tick_input: fixed_tick.and_then(|_| self.fixed_input.get()),
            volume_holder,
            module: self.config.module.as_ref(),
            world,
            assets,
            lifecycle,
            instance: &mut self.instance,
            deferred: &mut deferred,
            logs: &mut self.logs,
            scenes: &self.config.scenes,
            ui_layouts: &self.config.ui_layouts,
            owner: item.owner,
            page: item.page,
            properties: &item.properties,
            propagation_stopped,
        };
        let (name, result) = match hook {
            Hook::Start => ("on_start", item.host.on_start(&mut ctx)),
            Hook::Event(ev) => ("on_ui_event", item.host.on_ui_event(&mut ctx, ev)),
            Hook::Update(dt) => ("on_update", item.host.on_update(&mut ctx, dt)),
            Hook::Fixed(_, dt) => ("on_fixed_update", item.host.on_fixed_update(&mut ctx, dt)),
            Hook::AfterPhysics(_, dt) => {
                ("on_after_physics", item.host.on_after_physics(&mut ctx, dt))
            }
            Hook::Stop => ("on_stop", item.host.on_stop(&mut ctx)),
        };
        if matches!(hook, Hook::Stop) || result.is_err() {
            world.volume_commands().release_behavior(volume_holder);
        }
        if let Err(err) = result {
            self.fault(name, format!("{}: {err}", item.label));
            return;
        }
        if matches!(hook, Hook::Start) {
            item.started = true;
        }
        if !matches!(hook, Hook::Stop) {
            self.flush_deferred(world, assets, deferred);
        }
    }
    fn stop_page(
        &mut self,
        w: &mut World,
        a: &AssetStore,
        lifecycle: &mut AssetLifecycleManager,
        page: AssetUid,
    ) {
        let old = std::mem::take(&mut self.instances);
        for mut item in old {
            if item.page == Some(page) {
                if item.started {
                    let mut stopped = false;
                    self.invoke(&mut item, Hook::Stop, w, a, lifecycle, &mut stopped);
                }
            } else {
                self.instances.push(item)
            }
        }
    }
    // Snapshot owned bindings only when callbacks actually have to be rebound.
    // Existing hosts keep their order and their property maps on a stable frame.
    fn desired(&mut self, w: &mut World) -> Option<Vec<(Entity, Binding)>> {
        let mut entities = PlayQueries::for_world(&mut self.queries, w)
            .bindings
            .iter(&w.ecs)
            .filter(|(e, _, _)| active(&w.ecs, *e))
            .collect::<Vec<_>>();
        entities.sort_by_key(|(e, _, ui)| (ui.map(|i| (i.1, i.2)), *e));
        let desired = || {
            entities.iter().flat_map(|&(e, b, _)| {
                b.bindings
                    .iter()
                    .filter(|binding| binding.enabled)
                    .map(move |binding| (e, binding))
            })
        };
        let mut existing = self.instances.iter().filter(|item| item.owner.is_some());
        if desired().all(|(e, b)| existing.next().is_some_and(|item| item.matches(e, b)))
            && existing.next().is_none()
        {
            self.has_bindings = self.instances.iter().any(|item| item.owner.is_some());
            return None;
        }
        Some(desired().map(|(e, b)| (e, b.clone())).collect())
    }
    fn prepare(
        &self,
        w: &World,
        asset: &crate::fileloader::cooked::BehaviorAsset,
        e: Entity,
        binding: Binding,
    ) -> Result<Instance> {
        let props = properties::resolve_fields(&asset.properties, &binding.overrides)?;
        let mut page = w
            .ecs
            .get::<UiInstance>(e)
            .map(|i| i.0)
            .or_else(|| self.mounts.get(&e).map(|m| m.instance));
        for (name, value) in &props {
            if let Some(id) = value["entity"].as_u64() {
                let target = local_entity(w, Some(e), id as u32)
                    .filter(|e| w.ecs.entities().contains(*e))
                    .ok_or_else(|| {
                        crate::foundation::Error(format!("{name}: missing entity {id}"))
                    })?;
                if let Some(key) = value["component"].as_str() {
                    let desc = registry().get(key)?;
                    if (desc.read)(&w.ecs, target)?.is_none() {
                        return Err(crate::foundation::Error(format!(
                            "{name}: entity {id} has no {key}"
                        )));
                    }
                    if key == "falx.ui_document" {
                        page = self.mounts.get(&target).map(|m| m.instance);
                    }
                }
            }
        }
        let host = self
            .config
            .factory
            .and_then(|create| create(&asset.name))
            .ok_or_else(|| {
                crate::foundation::Error(format!(
                    "Rust behavior '{}' is not registered in this gameplay module",
                    asset.name
                ))
            })?;
        let id = w.ecs.get::<PersistentId>(e).map(|p| p.0).unwrap_or(0);
        Ok(Instance {
            volume_id: next_volume_id(),
            label: format!("{} entity {id} binding {}", asset.name, binding.key),
            owner: Some(e),
            binding: Some(binding),
            page,
            properties: props,
            started: false,
            host,
        })
    }
    pub(crate) fn step_gameplay(
        &mut self,
        w: &mut World,
        a: &AssetStore,
        lifecycle: &mut AssetLifecycleManager,
        ui_events: &[UiEvent],
        dt: f32,
    ) {
        if !self.is_running() {
            return;
        }
        let mut old = Vec::new();
        let mut active = if let Some(desired) = self.desired(w) {
            let mut active = Vec::with_capacity(self.instances.len().max(desired.len()));
            for mut item in std::mem::take(&mut self.instances) {
                if item.owner.is_none() {
                    active.push(item);
                } else if desired.iter().any(|(e, b)| item.matches(*e, b)) {
                    old.push(item);
                } else if item.started {
                    let mut stopped = false;
                    self.invoke(&mut item, Hook::Stop, w, a, lifecycle, &mut stopped);
                }
            }
            // Each binding waits only on its own file and referenced pages.
            self.has_bindings = !desired.is_empty();
            for (e, b) in desired {
                if let Some(i) = old.iter().position(|x| x.matches(e, &b)) {
                    active.push(old.remove(i));
                    continue;
                }
                let Some((_, behavior)) = a.get_behavior_by_uid(b.behavior) else {
                    continue;
                };
                if w.ecs.get::<UiDocument>(e).is_some() && !self.mounts.contains_key(&e) {
                    continue;
                }
                if let Ok(props) = properties::resolve_fields(&behavior.properties, &b.overrides)
                    && props.values().any(|value| {
                        value["component"] == "falx.ui_document"
                            && value["entity"]
                                .as_u64()
                                .and_then(|id| local_entity(w, Some(e), id as u32))
                                .is_none_or(|target| !self.mounts.contains_key(&target))
                    })
                {
                    continue;
                }
                let key = b.key;
                match self.prepare(w, &behavior, e, b) {
                    Ok(item) => active.push(item),
                    Err(err) => {
                        let id = w.ecs.get::<PersistentId>(e).map(|p| p.0).unwrap_or(0);
                        self.fault(
                            "behavior_bind",
                            format!("{} entity {id} binding {key}: {err}", behavior.name),
                        );
                        break;
                    }
                }
            }
            active
        } else {
            std::mem::take(&mut self.instances)
        };
        // 1. Start newly active instances.
        for item in &mut active {
            if !self.is_running() || self.pending_scene_switch.is_some() || self.stop_requested {
                break;
            }
            if item.started || item.owner.is_some_and(|e| !w.ecs.entities().contains(e)) {
                continue;
            }
            let mut stopped = false;
            self.invoke(item, Hook::Start, w, a, lifecycle, &mut stopped);
        }

        // 2. Dispatch UI events in target -> ChildOf ancestor -> page controller -> native host order.
        for ev in ui_events {
            if !self.is_running() || self.pending_scene_switch.is_some() || self.stop_requested {
                break;
            }
            let mut chain = Vec::new();
            let mut cursor = Some(ev.entity());
            while let Some(e) = cursor {
                chain.push(e);
                cursor = crate::scene::hierarchy::parent(&w.ecs, e);
            }

            let mut order = Vec::with_capacity(active.len());
            for &anc in &chain {
                for (idx, item) in active.iter().enumerate() {
                    if item.started && item.owner == Some(anc) {
                        order.push(idx);
                    }
                }
            }
            for (idx, item) in active.iter().enumerate() {
                if item.started
                    && let Some(owner) = item.owner
                    && w.ecs.get::<UiInstance>(owner).is_none()
                    && item.accepts(w, ev)
                {
                    order.push(idx);
                }
            }
            for (idx, item) in active.iter().enumerate() {
                if item.started && item.owner.is_none() {
                    order.push(idx);
                }
            }

            let mut propagation_stopped = false;
            for idx in order {
                if !self.is_running()
                    || self.pending_scene_switch.is_some()
                    || self.stop_requested
                    || propagation_stopped
                {
                    break;
                }
                let item = &mut active[idx];
                if item.owner.is_some_and(|e| !w.ecs.entities().contains(e)) {
                    continue;
                }
                self.invoke(
                    item,
                    Hook::Event(ev),
                    w,
                    a,
                    lifecycle,
                    &mut propagation_stopped,
                );
            }
        }

        // 3. Per-frame updates.
        if !active.is_empty()
            && let Some(input) = w.ecs.get_resource::<crate::input::InputState>()
        {
            self.fixed_input.collect(input);
        }
        for item in &mut active {
            if !self.is_running() || self.pending_scene_switch.is_some() || self.stop_requested {
                break;
            }
            if !item.started || item.owner.is_some_and(|e| !w.ecs.entities().contains(e)) {
                continue;
            }
            let mut stopped = false;
            self.invoke(item, Hook::Update(dt), w, a, lifecycle, &mut stopped);
        }
        active.extend(old);
        self.instances = active;
    }
    pub(crate) fn fixed_update(
        &mut self,
        w: &mut World,
        assets: &AssetStore,
        lifecycle: &mut AssetLifecycleManager,
        tick: u64,
        dt: f32,
    ) {
        self.invoke_fixed(w, assets, lifecycle, Hook::Fixed(tick, dt));
    }

    pub(crate) fn fixed_post_update(
        &mut self,
        w: &mut World,
        assets: &AssetStore,
        lifecycle: &mut AssetLifecycleManager,
        tick: u64,
        dt: f32,
    ) {
        self.invoke_fixed(w, assets, lifecycle, Hook::AfterPhysics(tick, dt));
        self.fixed_input.consume();
    }

    fn invoke_fixed(
        &mut self,
        w: &mut World,
        assets: &AssetStore,
        lifecycle: &mut AssetLifecycleManager,
        hook: Hook<'_>,
    ) {
        let mut instances = std::mem::take(&mut self.instances);
        for item in &mut instances {
            if !self.is_running() || self.pending_scene_switch.is_some() || self.stop_requested {
                break;
            }
            if !item.started || item.owner.is_some_and(|e| !active(&w.ecs, e)) {
                continue;
            }
            self.invoke(item, hook, w, assets, lifecycle, &mut false);
        }
        self.instances = instances;
    }
    pub(crate) fn stop_host(
        &mut self,
        w: &mut World,
        a: &AssetStore,
        lifecycle: &mut AssetLifecycleManager,
    ) {
        let live = self.config.module.as_ref().is_none_or(|m| m.is_live());
        for mut item in std::mem::take(&mut self.instances) {
            if live && item.started {
                let mut stopped = false;
                self.invoke(&mut item, Hook::Stop, w, a, lifecycle, &mut stopped);
            }
        }
        if self.volume_world.take() == Some(w.instance_id) {
            let custom = self
                .config
                .module
                .as_ref()
                .is_some_and(|m| !m.registry.is_empty());
            crate::volume::retire_gameplay(w, a, lifecycle, self.volume_generation, custom);
            crate::scene::hierarchy::propagate_resolved_poses_now(&mut w.ecs);
            if self.config.module.is_some() {
                // Extension schedules may own systems compiled in the retired module.
                w.systems = Default::default();
            }
        }
    }
    fn flush_deferred(
        &mut self,
        world: &mut World,
        assets: &AssetStore,
        commands: Vec<DeferredGameplayCmd>,
    ) {
        for cmd in commands {
            match cmd {
                DeferredGameplayCmd::MountUi(target) => {
                    if let Some(uid) = self.config.resolve_ui(&target) {
                        world.ecs.init_resource::<PlayDemands>();
                        if !world.ecs.resource_mut::<PlayDemands>().pages.insert(uid) {
                            continue;
                        }
                        if let Some((_, layout)) = assets.get_ui_layout_by_uid(uid) {
                            let mut effective = (*layout).clone();
                            if effective.default_font.is_none() {
                                effective.default_font = self.config.default_font;
                            }
                            if let Err(err) = mount_ui_layout(&mut world.ecs, uid, &effective) {
                                self.record_error("ui_mount", err.0);
                            }
                        } else {
                            self.explicit_pages.insert(uid);
                        }
                    } else {
                        self.record_error("ui_mount", format!("unknown UI layout '{target}'"));
                    }
                }
                DeferredGameplayCmd::UnmountUi(target) => {
                    if let Some(uid) = self.config.resolve_ui(&target) {
                        self.explicit_pages.remove(&uid);
                        if let Some(mut play) = world.ecs.get_resource_mut::<PlayDemands>() {
                            play.pages.remove(&uid);
                        }
                        unmount_ui_layout(&mut world.ecs, uid);
                    }
                }
                DeferredGameplayCmd::LoadScene(target) => {
                    if let Some(uid) = self.config.resolve_scene(&target) {
                        self.pending_scene_switch = Some(uid);
                    } else {
                        self.record_error("load_scene", format!("unknown scene '{target}'"));
                    }
                }
                DeferredGameplayCmd::StopPlay => {
                    self.stop_requested = true;
                }
                DeferredGameplayCmd::Window(window_cmd) => {
                    if matches!(window_cmd, crate::window::WindowCommand::RequestExit) {
                        self.stop_requested = true;
                    }
                    self.pending_window_commands.push(window_cmd);
                }
            }
        }
    }

    fn record_error(&mut self, phase: &str, msg: String) {
        let full = format!("[gameplay:{phase}] {msg}");
        log::error!(target: "falx::gameplay", "{full}");
        self.errors.push(full);
    }

    fn fault(&mut self, phase: &str, msg: String) {
        let full = format!("[gameplay:{phase}] {msg}");
        log::error!(target: "falx::gameplay", "{full}");
        self.errors.push(full.clone());
        self.status = PlayStatus::Faulted(full);
    }
}
