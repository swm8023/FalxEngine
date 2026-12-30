use super::PostProcessSlots;
use crate::{
    foundation::Result,
    render::{ExposureMode, PostProcessSettings},
    volume::Snapshot,
};
use smallvec::SmallVec;
use std::borrow::Cow;

/// All restrictions apply to a copy after weather and temporary overrides.
/// The render device can apply its depth restriction later, when known.
#[derive(Clone, Copy, Debug)]
pub struct ViewLimits {
    pub android: bool,
    pub bypass: bool,
    pub orthographic: bool,
    pub sampled_depth: bool,
}

impl Default for ViewLimits {
    fn default() -> Self {
        Self {
            android: cfg!(target_os = "android"),
            bypass: false,
            orthographic: false,
            sampled_depth: true,
        }
    }
}

#[derive(Clone, Debug)]
pub struct PostProcessAdjustment {
    /// Resolve these stable keys against the original snapshot for provenance.
    pub fields: &'static [&'static str],
    pub reason: Cow<'static, str>,
}

#[derive(Clone, Debug)]
pub struct ViewPostProcess {
    pub settings: PostProcessSettings,
    /// Keep a platform or projection restriction inline in the common case.
    pub adjustments: SmallVec<[PostProcessAdjustment; 1]>,
}

impl PostProcessSlots {
    /// Use the same World settings that seeded this sample. A failure of one
    /// relationship restores only its two inputs, including inherited values.
    pub fn extract(
        &self,
        baseline: &PostProcessSettings,
        sample: &Snapshot,
        limits: ViewLimits,
    ) -> Result<ViewPostProcess> {
        let mut settings = self.unpack(sample)?;
        let mut adjustments = SmallVec::new();
        macro_rules! restore_pair {
            ($check:ident, $a:ident, $b:ident) => {
                if let Err(error) = settings.$check() {
                    settings.$a = baseline.$a;
                    settings.$b = baseline.$b;
                    adjustments.push(PostProcessAdjustment {
                        fields: &[stringify!($a), stringify!($b)],
                        reason: error.0.into(),
                    });
                }
            };
        }
        restore_pair!(validate_percentiles, low_percent, high_percent);
        restore_pair!(validate_ev_range, min_ev, max_ev);
        restore_pair!(validate_focus, focal_length, focus_distance);
        settings.validate()?;
        let mut view = ViewPostProcess {
            settings,
            adjustments,
        };
        view.apply_limits(limits);
        Ok(view)
    }
}

impl ViewPostProcess {
    /// A view without a published sample and a device applying a late
    /// restriction both start from an existing settings value.
    pub(crate) fn limited(settings: PostProcessSettings, limits: ViewLimits) -> Self {
        let mut view = Self {
            settings,
            adjustments: SmallVec::new(),
        };
        view.apply_limits(limits);
        view
    }

    pub fn apply_limits(&mut self, limits: ViewLimits) {
        let s = &mut self.settings;
        if limits.android || limits.bypass {
            *s = PostProcessSettings::default();
            self.adjustments.push(PostProcessAdjustment {
                fields: PostProcessSlots::KEYS,
                reason: if limits.android {
                    "Android compatibility mode"
                } else {
                    "Post-processing bypassed"
                }
                .into(),
            });
            return;
        }
        if limits.orthographic || !limits.sampled_depth {
            s.taa = false;
            s.ssr = false;
            s.fog = false;
            s.dof = false;
            s.motion_blur = false;
        }
        if limits.orthographic {
            s.dust_intensity = 0.;
            s.exterior_density = 0.;
            self.adjustments.push(PostProcessAdjustment {
                fields: &[
                    "taa",
                    "ssr",
                    "fog",
                    "dof",
                    "motion_blur",
                    "dust_intensity",
                    "exterior_density",
                ],
                reason: "Orthographic projection".into(),
            });
        }
        if !limits.sampled_depth {
            s.ao = false;
            self.adjustments.push(PostProcessAdjustment {
                fields: &["taa", "ssr", "fog", "dof", "motion_blur", "ao"],
                reason: "Sampled depth unavailable".into(),
            });
        }
    }
}

/// Settings gate only. The renderer also checks view identity, dimensions,
/// camera continuity and whether the preceding frame actually wrote a slot.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HistoryCompatibility {
    pub temporal: bool,
    pub adaptation: bool,
}

impl HistoryCompatibility {
    pub fn between(previous: &PostProcessSettings, current: &PostProcessSettings) -> Self {
        Self {
            // TAA and SSR share the temporal color history. AO has no
            // persistent buffer, so its resolution affects only the plan.
            temporal: (current.taa || current.ssr)
                && previous.taa == current.taa
                && previous.ssr == current.ssr,
            adaptation: previous.exposure_mode == ExposureMode::Auto
                && current.exposure_mode == ExposureMode::Auto,
        }
    }
}
