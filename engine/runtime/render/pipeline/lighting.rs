use super::LightingPath;
use smallvec::SmallVec;
use std::collections::{HashMap, HashSet};

/// First reason the queue did not select the requested path for this view.
/// Device limits carry the reported capacity. Shadow depth affects post effects
/// separately and is not a gate for the opaque path.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LightingFallback {
    Preview,
    SceneDepthNotSampleable,
    MissingBuiltin(&'static str),
    /// Requires at least 5 color attachments.
    ColorAttachments(u32),
    /// Requires at least 40 B/sample under WebGPU accounting.
    ColorBytesPerSample(u32),
    /// Requires at least 16 sampled textures in one shader stage.
    SampledTexturesPerStage(u32),
    NoDeferredMaterial,
}

/// Primary camera grid scheduling, independent of planar and lens grids.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LightGridStatus {
    Disabled,
    DepthNotReused,
    NoLocalLights,
    /// A grid was scheduled. A Forward-Lite draw can still omit its binding.
    Scheduled,
}

/// Opaque drawing in the primary camera. Both deferred policies use GBuffer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OpaqueLightingPath {
    Forward,
    /// At least one primary ForwardOpaque draw bound this view's light grid.
    /// This does not establish whether the shader sampled it.
    TiledForward,
    Deferred,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LightingDiagnostics {
    pub requested: LightingPath,
    /// Queue selection after device, shader and material checks.
    pub planned: LightingPath,
    pub fallback: Option<LightingFallback>,
    /// None when the primary list had no draws, including pending material PSOs.
    /// Forward draws with only Lite groups or the empty tile buffer stay Forward.
    pub actual: Option<OpaqueLightingPath>,
    pub grid: LightGridStatus,
    /// Draws in ForwardOpaqueExtras are independent of the main GBuffer list.
    pub forward_opaque_extras: bool,
}

/// Queue decisions are available before graph execution. Only the primary
/// opaque callbacks can fill in the grid and successfully recorded draws.
#[derive(Default)]
pub(crate) struct PendingLighting {
    pub key: u64,
    pub planned: LightingPath,
    pub fallback: Option<LightingFallback>,
    pub grid: Option<LightGridStatus>,
    pub actual: Option<OpaqueLightingPath>,
    pub forward_opaque_extras: bool,
}

#[derive(Default)]
pub(super) struct LightingHistory {
    pub pending: SmallVec<[PendingLighting; 4]>,
    pub submitted: HashMap<u64, LightingDiagnostics>,
}

impl LightingHistory {
    pub fn publish(&mut self, requested: LightingPath, active: &HashSet<u64>) {
        self.submitted.retain(|key, _| active.contains(key));
        for view in self.pending.drain(..) {
            let Some(grid) = view.grid else {
                self.submitted.remove(&view.key);
                continue;
            };
            let report = LightingDiagnostics {
                requested,
                planned: view.planned,
                fallback: view.fallback,
                actual: view.actual,
                grid,
                forward_opaque_extras: view.forward_opaque_extras,
            };
            if self.submitted.insert(view.key, report) != Some(report) {
                let actual = match view.actual {
                    Some(OpaqueLightingPath::Forward) => "forward",
                    Some(OpaqueLightingPath::TiledForward) => "tiled_forward",
                    Some(OpaqueLightingPath::Deferred) => "deferred",
                    None => "no_draws",
                };
                log::info!(
                    target: "falx::render",
                    "lighting view_key={} requested={} planned={} actual={} fallback={:?} grid={:?} forward_opaque_extras={}",
                    view.key, requested.as_str(), view.planned.as_str(), actual, view.fallback,
                    grid, report.forward_opaque_extras,
                );
            }
        }
    }
}
