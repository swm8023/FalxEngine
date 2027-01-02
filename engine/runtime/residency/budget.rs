//! Platform CPU/VRAM residency budget configuration and validation.

use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct AssetBudgetConfig {
    pub soft_vram_bytes: u64,
    pub hard_vram_bytes: u64,
    pub soft_cpu_bytes: u64,
    pub hard_cpu_bytes: u64,
    pub grace_ttl_frames: u64,
    pub max_evictions_per_frame: usize,
}

impl Default for AssetBudgetConfig {
    fn default() -> Self {
        // Empty settings and legacy boot manifests omit streaming_budget.
        // An explicit budget replaces this initial value when the entry starts.
        Self::target_default(std::env::consts::OS, std::env::consts::ARCH)
    }
}

impl AssetBudgetConfig {
    fn target_default(os: &str, arch: &str) -> Self {
        match (os, arch) {
            ("android", _) => Self::android_default(),
            (_, "wasm32") => Self::web_default(),
            _ => Self::pc_default(),
        }
    }

    pub const fn pc_default() -> Self {
        Self {
            soft_vram_bytes: 1536 * 1024 * 1024,
            hard_vram_bytes: 2048 * 1024 * 1024,
            soft_cpu_bytes: 1024 * 1024 * 1024,
            hard_cpu_bytes: 1536 * 1024 * 1024,
            grace_ttl_frames: 300,
            max_evictions_per_frame: 8,
        }
    }

    pub const fn web_default() -> Self {
        Self {
            soft_vram_bytes: 512 * 1024 * 1024,
            hard_vram_bytes: 768 * 1024 * 1024,
            soft_cpu_bytes: 256 * 1024 * 1024,
            hard_cpu_bytes: 384 * 1024 * 1024,
            grace_ttl_frames: 300,
            max_evictions_per_frame: 8,
        }
    }

    pub const fn android_default() -> Self {
        Self {
            soft_vram_bytes: 384 * 1024 * 1024,
            hard_vram_bytes: 512 * 1024 * 1024,
            soft_cpu_bytes: 256 * 1024 * 1024,
            hard_cpu_bytes: 384 * 1024 * 1024,
            grace_ttl_frames: 180,
            max_evictions_per_frame: 6,
        }
    }

    pub fn validate(&self) -> crate::foundation::Result<()> {
        crate::foundation::ensure(
            self.soft_vram_bytes <= self.hard_vram_bytes,
            "soft_vram_bytes must not exceed hard_vram_bytes",
        )?;
        crate::foundation::ensure(
            self.soft_cpu_bytes <= self.hard_cpu_bytes,
            "soft_cpu_bytes must not exceed hard_cpu_bytes",
        )?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::AssetBudgetConfig as Budget;
    use crate::application::Application;

    #[test]
    fn empty_residency_budget_uses_the_runtime_target() {
        for (os, arch, expected) in [
            ("windows", "x86_64", Budget::pc_default()),
            ("unknown", "wasm32", Budget::web_default()),
            ("android", "aarch64", Budget::android_default()),
        ] {
            let budget = Budget::target_default(os, arch);
            budget.validate().unwrap();
            assert_eq!(budget, expected, "{arch}-{os}");
        }
        let expected = if cfg!(target_os = "android") {
            Budget::android_default()
        } else if cfg!(target_arch = "wasm32") {
            Budget::web_default()
        } else {
            Budget::pc_default()
        };
        assert_eq!(serde_json::from_str::<Budget>("{}").unwrap(), expected);
        let mut app = Application::default();
        assert_eq!(app.lifecycle.budget, expected);
        let explicit = Budget {
            grace_ttl_frames: 17,
            max_evictions_per_frame: 1,
            ..Budget::web_default()
        };
        app.set_asset_budget(explicit);
        assert_eq!(app.lifecycle.budget, explicit);
    }
}
