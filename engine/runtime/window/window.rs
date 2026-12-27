//! Cross-platform window configuration, runtime display state, and host window commands.

use crate::ecs::Resource;
use crate::foundation::{Result, ensure};
use serde::{Deserialize, Serialize};

pub const WINDOW_SETTINGS_PATH: &str = "settings/window.toml";

/// Presentation windowing mode for desktop and browser hosts.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WindowMode {
    #[default]
    Windowed,
    BorderlessFullscreen,
}

/// Swapchain presentation pacing mode.
/// Unsupported modes fall back deterministically (`Immediate -> Mailbox -> VSync`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PresentMode {
    #[default]
    #[serde(rename = "vsync")]
    VSync,
    Mailbox,
    Immediate,
}

impl PresentMode {
    /// Resolves `self` against `supported` adapter/platform modes using deterministic fallback:
    /// exact match -> (`Immediate` -> `Mailbox`) -> `VSync` -> first supported -> `VSync`.
    pub fn resolve_supported(self, supported: &[PresentMode]) -> PresentMode {
        if supported.contains(&self) {
            return self;
        }
        if self == Self::Immediate && supported.contains(&Self::Mailbox) {
            return Self::Mailbox;
        }
        if supported.contains(&Self::VSync) {
            return Self::VSync;
        }
        supported.first().copied().unwrap_or(Self::VSync)
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::VSync => "vsync",
            Self::Mailbox => "mailbox",
            Self::Immediate => "immediate",
        }
    }
}

/// Logical-pixel safe-area insets (notches, rounded corners, system bars).
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct SafeAreaInsets {
    pub top: f32,
    pub right: f32,
    pub bottom: f32,
    pub left: f32,
}

impl SafeAreaInsets {
    pub fn sanitized(top: f32, right: f32, bottom: f32, left: f32) -> Self {
        let clamp = |v: f32| if v.is_finite() && v > 0.0 { v } else { 0.0 };
        Self {
            top: clamp(top),
            right: clamp(right),
            bottom: clamp(bottom),
            left: clamp(left),
        }
    }
}

fn default_width() -> u32 {
    1280
}
fn default_height() -> u32 {
    720
}
fn default_min_width() -> u32 {
    320
}
fn default_min_height() -> u32 {
    240
}
fn default_true() -> bool {
    true
}
fn default_unfocused_fps() -> u32 {
    30
}

/// Project-level startup window & frame-pacing settings (`settings/window.toml` and `BootManifest.window`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct WindowConfig {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    pub mode: WindowMode,
    #[serde(default = "default_width")]
    pub width: u32,
    #[serde(default = "default_height")]
    pub height: u32,
    #[serde(default = "default_min_width")]
    pub min_width: u32,
    #[serde(default = "default_min_height")]
    pub min_height: u32,
    #[serde(default = "default_true")]
    pub resizable: bool,
    pub present_mode: PresentMode,
    pub max_fps: u32,
    #[serde(default = "default_unfocused_fps")]
    pub unfocused_fps: u32,
    #[serde(default = "default_true")]
    pub fullscreen_shortcuts: bool,
}

impl Default for WindowConfig {
    fn default() -> Self {
        Self {
            title: None,
            mode: WindowMode::Windowed,
            width: default_width(),
            height: default_height(),
            min_width: default_min_width(),
            min_height: default_min_height(),
            resizable: default_true(),
            present_mode: PresentMode::VSync,
            max_fps: 0,
            unfocused_fps: default_unfocused_fps(),
            fullscreen_shortcuts: default_true(),
        }
    }
}

impl WindowConfig {
    pub fn validate(&self) -> Result<()> {
        if let Some(title) = &self.title {
            ensure(
                title.len() <= 256 && !title.contains('\0'),
                "window title must be <= 256 bytes without NUL",
            )?;
        }
        ensure(
            (1..=8192).contains(&self.width) && (1..=8192).contains(&self.height),
            "window width and height must be in [1, 8192]",
        )?;
        ensure(
            (1..=8192).contains(&self.min_width) && (1..=8192).contains(&self.min_height),
            "window min_width and min_height must be in [1, 8192]",
        )?;
        ensure(
            self.min_width <= self.width && self.min_height <= self.height,
            "window min_width/min_height cannot exceed initial width/height",
        )?;
        ensure(self.max_fps <= 1000, "window max_fps must be in [0, 1000]")?;
        ensure(
            self.unfocused_fps <= 1000,
            "window unfocused_fps must be in [0, 1000]",
        )?;
        Ok(())
    }

    pub fn resolved_title<'a>(&'a self, fallback: &'a str) -> &'a str {
        self.title
            .as_deref()
            .filter(|t| !t.trim().is_empty())
            .unwrap_or(fallback)
    }

    pub fn is_default(&self) -> bool {
        *self == Self::default()
    }
}

/// Authoritative read-only display & window state mirrored into the active ECS `World` each frame.
#[derive(Resource, Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct WindowState {
    pub title: String,
    pub mode: WindowMode,
    pub logical_size: [f32; 2],
    pub physical_size: [u32; 2],
    pub dpi_scale: f32,
    pub safe_area_insets: SafeAreaInsets,
    pub focused: bool,
    pub minimized: bool,
    pub cursor_visible: bool,
    pub cursor_locked: bool,
    pub present_mode: PresentMode,
    pub supported_present_modes: Vec<PresentMode>,
    pub max_fps: u32,
    pub unfocused_fps: u32,
    pub fullscreen_shortcuts: bool,
    pub is_pie_embedded: bool,
}

impl Default for WindowState {
    fn default() -> Self {
        let cfg = WindowConfig::default();
        Self {
            title: "Falx Game".to_owned(),
            mode: cfg.mode,
            logical_size: [cfg.width as f32, cfg.height as f32],
            physical_size: [cfg.width, cfg.height],
            dpi_scale: 1.0,
            safe_area_insets: SafeAreaInsets::default(),
            focused: true,
            minimized: false,
            cursor_visible: true,
            cursor_locked: false,
            present_mode: cfg.present_mode,
            supported_present_modes: vec![PresentMode::VSync],
            max_fps: cfg.max_fps,
            unfocused_fps: cfg.unfocused_fps,
            fullscreen_shortcuts: cfg.fullscreen_shortcuts,
            is_pie_embedded: false,
        }
    }
}

impl WindowState {
    pub fn from_config(cfg: &WindowConfig, fallback_title: &str) -> Self {
        Self {
            title: cfg.resolved_title(fallback_title).to_owned(),
            mode: cfg.mode,
            logical_size: [cfg.width as f32, cfg.height as f32],
            physical_size: [cfg.width, cfg.height],
            present_mode: cfg.present_mode,
            max_fps: cfg.max_fps,
            unfocused_fps: cfg.unfocused_fps,
            fullscreen_shortcuts: cfg.fullscreen_shortcuts,
            ..Self::default()
        }
    }
}

/// Platform-agnostic window/display commands emitted by Gameplay and drained by each host per frame.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum WindowCommand {
    SetMode { mode: WindowMode },
    ToggleFullscreen,
    SetSize { width: u32, height: u32 },
    SetTitle { title: String },
    SetCursorVisible { visible: bool },
    SetCursorLocked { locked: bool },
    SetPresentMode { mode: PresentMode },
    SetFrameRateLimit { max_fps: u32, unfocused_fps: u32 },
    RequestExit,
}

impl WindowCommand {
    /// Returns whether this command is permitted inside an embedded Editor PIE viewport.
    pub fn allowed_in_pie(&self) -> bool {
        matches!(
            self,
            Self::SetCursorVisible { .. } | Self::SetCursorLocked { .. } | Self::RequestExit
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn present_mode_fallback_is_deterministic() {
        assert_eq!(
            PresentMode::Immediate.resolve_supported(&[PresentMode::VSync, PresentMode::Mailbox]),
            PresentMode::Mailbox
        );
        assert_eq!(
            PresentMode::Immediate.resolve_supported(&[PresentMode::VSync]),
            PresentMode::VSync
        );
        assert_eq!(
            PresentMode::Mailbox.resolve_supported(&[PresentMode::VSync, PresentMode::Immediate]),
            PresentMode::VSync
        );
        assert_eq!(
            PresentMode::Immediate.resolve_supported(&[
                PresentMode::VSync,
                PresentMode::Mailbox,
                PresentMode::Immediate
            ]),
            PresentMode::Immediate
        );
        assert_eq!(PresentMode::Mailbox.resolve_supported(&[]), PresentMode::VSync);
    }

    #[test]
    fn window_config_validation_and_title_resolution() {
        let mut cfg = WindowConfig::default();
        assert!(cfg.validate().is_ok());
        assert_eq!(cfg.resolved_title("My Game"), "My Game");

        cfg.title = Some("   ".into());
        assert_eq!(cfg.resolved_title("My Game"), "My Game");

        cfg.title = Some("Custom Title".into());
        assert_eq!(cfg.resolved_title("My Game"), "Custom Title");

        cfg.width = 0;
        assert!(cfg.validate().is_err());

        cfg.width = 640;
        cfg.min_width = 800;
        assert!(cfg.validate().is_err());

        cfg.min_width = 320;
        cfg.max_fps = 1001;
        assert!(cfg.validate().is_err());

        cfg.max_fps = 120;
        cfg.title = Some("bad\0title".into());
        assert!(cfg.validate().is_err());
    }

    #[test]
    fn pie_command_isolation_filter() {
        assert!(WindowCommand::SetCursorVisible { visible: false }.allowed_in_pie());
        assert!(WindowCommand::SetCursorLocked { locked: true }.allowed_in_pie());
        assert!(WindowCommand::RequestExit.allowed_in_pie());

        assert!(!WindowCommand::ToggleFullscreen.allowed_in_pie());
        assert!(
            !WindowCommand::SetMode {
                mode: WindowMode::BorderlessFullscreen
            }
            .allowed_in_pie()
        );
        assert!(
            !WindowCommand::SetSize {
                width: 800,
                height: 600
            }
            .allowed_in_pie()
        );
        assert!(
            !WindowCommand::SetTitle {
                title: "Hijack".into()
            }
            .allowed_in_pie()
        );
        assert!(
            !WindowCommand::SetPresentMode {
                mode: PresentMode::Immediate
            }
            .allowed_in_pie()
        );
        assert!(
            !WindowCommand::SetFrameRateLimit {
                max_fps: 60,
                unfocused_fps: 15
            }
            .allowed_in_pie()
        );
    }
}
