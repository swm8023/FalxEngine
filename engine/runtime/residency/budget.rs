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
        Self::pc_default()
    }
}

impl AssetBudgetConfig {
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
