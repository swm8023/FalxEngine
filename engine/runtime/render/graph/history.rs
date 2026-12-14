use super::handle::{HistoryFallback, HistoryReuseMode, RgHistorySlot};
use super::resource::{ResourceStateFlags, RgTextureDesc};
use crate::foundation::Result;
use crate::rhi::{gfx, gpu};
use std::collections::{HashMap, HashSet};

/// Persistent external texture wrapper that remembers its last known GPU synchronization state.
#[derive(Clone)]
pub struct RgPersistentTexture {
    pub texture: gfx::Texture,
    pub view: gfx::TextureView,
    pub desc: RgTextureDesc,
    pub last_state: ResourceStateFlags,
}

impl RgPersistentTexture {
    pub fn new(
        texture: gfx::Texture,
        view: gfx::TextureView,
        desc: RgTextureDesc,
        initial_state: ResourceStateFlags,
    ) -> Self {
        Self {
            texture,
            view,
            desc,
            last_state: initial_state,
        }
    }

    pub fn matches_expected(&self, expected: RgTextureDesc, mode: HistoryReuseMode) -> bool {
        if self.desc.format != expected.format
            || self.desc.dimension != expected.dimension
            || self.desc.mip_levels != expected.mip_levels
            || self.desc.samples != expected.samples
            || self.desc.size[2] != expected.size[2]
        {
            return false;
        }
        match mode {
            HistoryReuseMode::ExactMatch => {
                self.desc.size[0] == expected.size[0] && self.desc.size[1] == expected.size[1]
            }
            HistoryReuseMode::OversizedReuse => {
                self.desc.size[0] >= expected.size[0] && self.desc.size[1] >= expected.size[1]
            }
        }
    }
}

struct HistoryEntry {
    current: Option<RgPersistentTexture>,
    usage: gpu::TextureUsage,
    _mode: HistoryReuseMode,
}

struct FallbackTextures {
    device: gfx::DeviceId,
    black: (gfx::Texture, gfx::TextureView),
    white: (gfx::Texture, gfx::TextureView),
    zero: (gfx::Texture, gfx::TextureView),
}

/// Cross-frame history registry managed inside `RenderGraphCache`.
/// Supports atomic commit after GPU submission and zero-lock rollback on failure.
#[derive(Default)]
pub struct HistoryRegistry {
    next_id: u32,
    entries: HashMap<u32, HistoryEntry>,
    keyed: HashMap<(u64, &'static str), RgHistorySlot>,
    staged: Vec<(u32, RgPersistentTexture, gpu::TextureUsage)>,
    staged_states: Vec<(u32, ResourceStateFlags)>,
    fallbacks: Option<FallbackTextures>,
}

impl HistoryRegistry {
    pub fn allocate_slot(&mut self, mode: HistoryReuseMode) -> RgHistorySlot {
        let slot_id = self.next_id;
        self.next_id += 1;
        self.entries.insert(
            slot_id,
            HistoryEntry {
                current: None,
                usage: gpu::TextureUsage::empty(),
                _mode: mode,
            },
        );
        RgHistorySlot { slot_id, mode }
    }

    /// Returns an existing per-view named history slot or allocates a new one on demand.
    /// Allows any built-in feature or third-party `RenderFeature` extension to manage
    /// cross-frame temporal textures without hardcoding slot tuples in `PbrRenderer`.
    pub fn get_or_allocate_keyed(
        &mut self,
        view_key: u64,
        slot_name: &'static str,
        mode: HistoryReuseMode,
    ) -> RgHistorySlot {
        if let Some(&slot) = self.keyed.get(&(view_key, slot_name)) {
            return slot;
        }
        let slot = self.allocate_slot(mode);
        self.keyed.insert((view_key, slot_name), slot);
        slot
    }

    pub fn keyed_slot_count(&self) -> usize {
        self.keyed.len()
    }

    /// Retires all keyed history slots whose `view_key` is absent from `active_views`,
    /// returning their textures for pool reuse. Anonymous slots allocated via `allocate_slot`
    /// are left untouched.
    pub(super) fn retire_missing_views(
        &mut self,
        active_views: &HashSet<u64>,
    ) -> Vec<(RgPersistentTexture, gpu::TextureUsage)> {
        let departed: Vec<(u64, &'static str)> = self
            .keyed
            .keys()
            .copied()
            .filter(|(vk, _)| !active_views.contains(vk))
            .collect();
        let mut retired = Vec::new();
        for key in departed {
            if let Some(slot) = self.keyed.remove(&key)
                && let Some(item) = self.remove_slot_with_usage(slot)
            {
                retired.push(item);
            }
        }
        retired
    }

    pub fn get(&self, slot: RgHistorySlot) -> Option<&RgPersistentTexture> {
        self.entries.get(&slot.slot_id)?.current.as_ref()
    }

    pub fn invalidate(&mut self, slot: RgHistorySlot) -> Option<RgPersistentTexture> {
        self.entries.get_mut(&slot.slot_id)?.current.take()
    }

    pub fn remove_slot(&mut self, slot: RgHistorySlot) -> Option<RgPersistentTexture> {
        self.remove_slot_with_usage(slot).map(|(tex, _)| tex)
    }

    pub(super) fn remove_slot_with_usage(
        &mut self,
        slot: RgHistorySlot,
    ) -> Option<(RgPersistentTexture, gpu::TextureUsage)> {
        let entry = self.entries.remove(&slot.slot_id)?;
        Some((entry.current?, entry.usage))
    }

    pub fn clear_all_textures(&mut self) {
        for entry in self.entries.values_mut() {
            entry.current = None;
        }
        self.discard_staged();
        self.fallbacks = None;
    }

    pub(crate) fn stage_update(
        &mut self,
        slot_id: u32,
        next: RgPersistentTexture,
        usage: gpu::TextureUsage,
    ) {
        self.staged.push((slot_id, next, usage));
    }

    pub(crate) fn update_state_only(&mut self, slot_id: u32, final_state: ResourceStateFlags) {
        self.staged_states.push((slot_id, final_state));
    }

    /// Atomically applies all staged history extractions, returning replaced textures for pool reuse.
    pub(crate) fn commit_staged(&mut self) -> Vec<(RgPersistentTexture, gpu::TextureUsage)> {
        let mut retired = Vec::new();
        for (slot_id, state) in self.staged_states.drain(..) {
            if let Some(entry) = self.entries.get_mut(&slot_id)
                && let Some(tex) = entry.current.as_mut()
            {
                tex.last_state = state;
            }
        }
        for (slot_id, next, usage) in self.staged.drain(..) {
            let entry = self.entries.entry(slot_id).or_insert(HistoryEntry {
                current: None,
                usage: gpu::TextureUsage::empty(),
                _mode: HistoryReuseMode::ExactMatch,
            });
            if let Some(old) = entry.current.replace(next) {
                retired.push((old, entry.usage));
            }
            entry.usage = usage;
        }
        retired
    }

    /// Discards staged updates if frame recording or GPU submission fails.
    pub(crate) fn discard_staged(&mut self) {
        self.staged.clear();
        self.staged_states.clear();
    }

    pub(crate) fn fallback_texture(
        &mut self,
        device: &dyn gpu::Device,
        kind: HistoryFallback,
    ) -> Result<(gfx::Texture, gfx::TextureView)> {
        let needs_init = self
            .fallbacks
            .as_ref()
            .is_none_or(|fb| fb.device != device.id());
        if needs_init {
            let make = |label: &str, rgba: [u8; 4]| -> Result<(gfx::Texture, gfx::TextureView)> {
                let tex = device.labeled_texture(
                    label,
                    gpu::TextureDesc {
                        size: [1, 1, 1],
                        dimension: gfx::Dimension::D2,
                        format: gfx::Format::Rgba8,
                        usage: gpu::TextureUsage::SAMPLED | gpu::TextureUsage::COPY_DST,
                        mip_levels: 1,
                        samples: 1,
                    },
                )?;
                device.upload_texture(&tex, &rgba)?;
                let view = device.view(&tex)?;
                Ok((tex, view))
            };
            self.fallbacks = Some(FallbackTextures {
                device: device.id(),
                black: make("RG_Fallback_Black", [0, 0, 0, 255])?,
                white: make("RG_Fallback_White", [255, 255, 255, 255])?,
                zero: make("RG_Fallback_Zero", [0, 0, 0, 0])?,
            });
        }
        let fb = self.fallbacks.as_ref().unwrap();
        Ok(match kind {
            HistoryFallback::Black => fb.black.clone(),
            HistoryFallback::White => fb.white.clone(),
            HistoryFallback::Zero => fb.zero.clone(),
        })
    }

    pub fn live_bytes(&self) -> u64 {
        self.entries
            .values()
            .filter_map(|e| e.current.as_ref())
            .map(|t| t.desc.estimated_bytes())
            .sum()
    }
}
