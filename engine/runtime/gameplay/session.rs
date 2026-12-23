//! UE-style centralized `GameInstance`, `GameplayHost` trait, deferred gameplay commands,
//! and `PlaySession` managing active Play simulation and cross-map transitions.

use crate::fileloader::cooked::SceneAsset;
use crate::fileloader::uid::AssetUid;
use crate::foundation::{Result, WorldId};
use crate::gameplay::components::GameplayValue;
use crate::gameplay::rhai_host::RhaiGameplayHost;
use crate::scene::{AssetStore, World};
use crate::ui::{UiDrawList, UiEvent, mount_ui_layout, unmount_ui_layout};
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

/// Deferred structural commands queued by `GameMode` scripts and flushed safely after hook exit.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DeferredGameplayCmd {
    LoadScene(String),
    MountUi(String),
    UnmountUi(String),
    StopPlay,
}

/// Mutable runtime context passed into `GameplayHost` hooks (`on_start`, `on_ui_event`,
/// `on_update`, `on_stop`).
pub struct GameplayContext<'a> {
    pub world: &'a mut World,
    pub assets: &'a AssetStore,
    pub instance: &'a mut GameInstance,
    pub deferred: &'a mut Vec<DeferredGameplayCmd>,
    pub logs: &'a mut Vec<String>,
    pub scenes: &'a BTreeMap<String, AssetUid>,
    pub ui_layouts: &'a BTreeMap<String, AssetUid>,
}

impl GameplayContext<'_> {
    pub fn log(&mut self, msg: impl Into<String>) {
        let text = msg.into();
        log::info!(target: "falx::gameplay", "{text}");
        self.logs.push(text);
    }
}

/// Native Rust extensibility contract implemented by `RhaiGameplayHost` and optional Rust modes.
pub trait GameplayHost: Send + Sync {
    fn on_start(&mut self, ctx: &mut GameplayContext<'_>) -> Result<()>;
    fn on_ui_event(&mut self, ctx: &mut GameplayContext<'_>, event: &UiEvent) -> Result<()>;
    fn on_update(&mut self, ctx: &mut GameplayContext<'_>, dt: f32) -> Result<()>;
    fn on_stop(&mut self, ctx: &mut GameplayContext<'_>) -> Result<()>;
}

/// Project-level configuration bound to a `PlaySession`.
#[derive(Clone, Debug)]
pub struct PlayConfig {
    pub world_id: WorldId,
    pub default_game_mode: Option<AssetUid>,
    pub default_ui: Option<AssetUid>,
    pub default_font: Option<AssetUid>,
    pub scenes: BTreeMap<String, AssetUid>,
    pub ui_layouts: BTreeMap<String, AssetUid>,
    pub max_operations_per_frame: u64,
}

impl Default for PlayConfig {
    fn default() -> Self {
        Self {
            world_id: WorldId(1),
            default_game_mode: None,
            default_ui: None,
            default_font: None,
            scenes: BTreeMap::new(),
            ui_layouts: BTreeMap::new(),
            max_operations_per_frame: crate::gameplay::rhai_host::DEFAULT_MAX_OPERATIONS_PER_FRAME,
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

/// Active Play simulation session managing `GameInstance`, current `GameMode` host,
/// asynchronous script/UI readiness, error containment, and deferred multi-map transitions.
pub struct PlaySession {
    pub config: PlayConfig,
    pub status: PlayStatus,
    pub instance: GameInstance,
    pub active_scene_uid: Option<AssetUid>,
    pending_game_mode_uid: Option<AssetUid>,
    pending_initial_ui_uid: Option<AssetUid>,
    initial_ui_mounted: bool,
    started: bool,
    host: Option<Box<dyn GameplayHost>>,
    pending_scene_switch: Option<AssetUid>,
    scene_stream_requested: Option<AssetUid>,
    stop_requested: bool,
    pub logs: Vec<String>,
    pub errors: Vec<String>,
    pub last_ui_draw_list: Option<Arc<UiDrawList>>,
}

impl PlaySession {
    pub fn new(config: PlayConfig) -> Self {
        Self {
            config,
            status: PlayStatus::Running,
            instance: GameInstance::default(),
            active_scene_uid: None,
            pending_game_mode_uid: None,
            pending_initial_ui_uid: None,
            initial_ui_mounted: false,
            started: false,
            host: None,
            pending_scene_switch: None,
            scene_stream_requested: None,
            stop_requested: false,
            logs: Vec::new(),
            errors: Vec::new(),
            last_ui_draw_list: None,
        }
    }

    /// Configures the active map's `GameMode` script & `initial_ui` overrides (falling back to
    /// `PlayConfig` defaults) without clearing `GameInstance`.
    pub fn bind_scene(&mut self, scene_uid: Option<AssetUid>, scene: &SceneAsset) {
        self.active_scene_uid = scene_uid;
        self.pending_game_mode_uid = scene.entities.iter().find_map(|e|e.read::<crate::ecs::fields::Scripts>().ok()??.bindings.first().map(|b|b.script)).or(self.config.default_game_mode);
        self.pending_initial_ui_uid = scene.entities.iter().find_map(|e|Some(e.read::<crate::ecs::fields::UiDocument>().ok()??.asset)).or(self.config.default_ui);
        self.initial_ui_mounted = false;
        self.started = false;
        self.host = None;
        self.pending_scene_switch = None;
        self.scene_stream_requested = None;
    }

    /// Installs a native Rust `GameplayHost` directly (used for Rust gameplay modes and tests).
    pub fn set_rust_host(&mut self, host: Box<dyn GameplayHost>) {
        self.host = Some(host);
        self.pending_game_mode_uid = None;
        self.started = false;
    }

    pub fn set_paused(&mut self, paused: bool) {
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

    pub fn has_game_mode(&self) -> bool {
        self.host.is_some() || self.pending_game_mode_uid.is_some()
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

    /// Returns a scene UID that needs async streaming into `AssetStore` before switching maps.
    pub fn take_scene_stream_request(&mut self) -> Option<AssetUid> {
        self.scene_stream_requested.take()
    }

    pub fn drain_logs(&mut self) -> Vec<String> {
        std::mem::take(&mut self.logs)
    }

    pub fn drain_errors(&mut self) -> Vec<String> {
        std::mem::take(&mut self.errors)
    }

    pub(crate) fn mount_initial_ui_if_ready(&mut self, world: &mut World, assets: &AssetStore) {
        if self.initial_ui_mounted {
            return;
        }
        let Some(ui_uid) = self.pending_initial_ui_uid else {
            self.initial_ui_mounted = true;
            return;
        };
        let Some((_, layout)) = assets.get_ui_layout_by_uid(ui_uid) else {
            return;
        };
        let mut effective_layout = (*layout).clone();
        if effective_layout.default_font.is_none() {
            effective_layout.default_font = self.config.default_font;
        }
        if let Err(err) = mount_ui_layout(&mut world.ecs, ui_uid, &effective_layout) {
            self.record_error("ui_mount", err.0);
        }
        self.initial_ui_mounted = true;
    }

    pub(crate) fn step_gameplay(
        &mut self,
        world: &mut World,
        assets: &AssetStore,
        ui_events: &[UiEvent],
        dt: f32,
    ) {
        if !self.is_running() {
            return;
        }

        // Compile pending Rhai script once it arrives in AssetStore.
        if self.host.is_none()
            && let Some(script_uid) = self.pending_game_mode_uid
            && let Some((_, script)) = assets.get_script_by_uid(script_uid)
        {
            match RhaiGameplayHost::compile(
                &script.name,
                &script.source,
                self.config.max_operations_per_frame,
            ) {
                Ok(host) => {
                    self.host = Some(Box::new(host));
                    self.started = false;
                }
                Err(err) => {
                    self.fault("script_compile", err.0);
                    return;
                }
            }
        }

        let mut hook_error: Option<(&'static str, String)> = None;
        let mut exit_early = false;

        if let Some(mut host) = self.host.take() {
            if !self.started {
                self.started = true;
                let mut deferred = Vec::new();
                let mut logs = Vec::new();
                {
                    let mut ctx = GameplayContext {
                        world,
                        assets,
                        instance: &mut self.instance,
                        deferred: &mut deferred,
                        logs: &mut logs,
                        scenes: &self.config.scenes,
                        ui_layouts: &self.config.ui_layouts,
                    };
                    if let Err(err) = host.on_start(&mut ctx) {
                        hook_error = Some(("on_start", err.0));
                    }
                }
                self.logs.extend(logs);
                if hook_error.is_none() {
                    self.flush_deferred(world, assets, deferred);
                    exit_early = self.pending_scene_switch.is_some() || self.stop_requested;
                }
            }

            if hook_error.is_none() && !exit_early {
                for ev in ui_events {
                    let mut deferred = Vec::new();
                    let mut logs = Vec::new();
                    {
                        let mut ctx = GameplayContext {
                            world,
                            assets,
                            instance: &mut self.instance,
                            deferred: &mut deferred,
                            logs: &mut logs,
                            scenes: &self.config.scenes,
                            ui_layouts: &self.config.ui_layouts,
                        };
                        if let Err(err) = host.on_ui_event(&mut ctx, ev) {
                            hook_error = Some(("on_ui_event", err.0));
                        }
                    }
                    self.logs.extend(logs);
                    if hook_error.is_some() {
                        break;
                    }
                    self.flush_deferred(world, assets, deferred);
                    if self.pending_scene_switch.is_some() || self.stop_requested {
                        exit_early = true;
                        break;
                    }
                }
            }

            if hook_error.is_none() && !exit_early {
                let mut deferred = Vec::new();
                let mut logs = Vec::new();
                {
                    let mut ctx = GameplayContext {
                        world,
                        assets,
                        instance: &mut self.instance,
                        deferred: &mut deferred,
                        logs: &mut logs,
                        scenes: &self.config.scenes,
                        ui_layouts: &self.config.ui_layouts,
                    };
                    if let Err(err) = host.on_update(&mut ctx, dt) {
                        hook_error = Some(("on_update", err.0));
                    }
                }
                self.logs.extend(logs);
                if hook_error.is_none() {
                    self.flush_deferred(world, assets, deferred);
                }
            }

            self.host = Some(host);
        }

        if let Some((phase, msg)) = hook_error {
            self.fault(phase, msg);
        }
    }

    pub(crate) fn stop_host(&mut self, world: &mut World, assets: &AssetStore) {
        let mut deferred = Vec::new();
        let mut logs = Vec::new();
        if let Some(mut host) = self.host.take()
            && self.started
        {
            let mut ctx = GameplayContext {
                world,
                assets,
                instance: &mut self.instance,
                deferred: &mut deferred,
                logs: &mut logs,
                scenes: &self.config.scenes,
                ui_layouts: &self.config.ui_layouts,
            };
            if let Err(err) = host.on_stop(&mut ctx) {
                self.record_error("on_stop", err.0);
            }
        }
        self.logs.extend(logs);
        self.started = false;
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
                        if let Some((_, layout)) = assets.get_ui_layout_by_uid(uid) {
                            let mut effective = (*layout).clone();
                            if effective.default_font.is_none() {
                                effective.default_font = self.config.default_font;
                            }
                            if let Err(err) = mount_ui_layout(&mut world.ecs, uid, &effective) {
                                self.record_error("ui_mount", err.0);
                            }
                        } else {
                            self.record_error(
                                "ui_mount",
                                format!("UI layout '{target}' ({uid}) is not loaded in AssetStore"),
                            );
                        }
                    } else {
                        self.record_error("ui_mount", format!("unknown UI layout '{target}'"));
                    }
                }
                DeferredGameplayCmd::UnmountUi(target) => {
                    if let Some(uid) = self.config.resolve_ui(&target) {
                        unmount_ui_layout(&mut world.ecs, uid);
                    }
                }
                DeferredGameplayCmd::LoadScene(target) => {
                    if let Some(uid) = self.config.resolve_scene(&target) {
                        self.pending_scene_switch = Some(uid);
                        if assets.get_scene_by_uid(uid).is_none() {
                            self.scene_stream_requested = Some(uid);
                        }
                    } else {
                        self.record_error("load_scene", format!("unknown scene '{target}'"));
                    }
                }
                DeferredGameplayCmd::StopPlay => {
                    self.stop_requested = true;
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
