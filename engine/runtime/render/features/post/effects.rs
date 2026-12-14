//! Screen-space features share one ordered declaration for PSO warmup and graph construction.
//! Each feature describes its own inputs and outputs. Only color transforms advance `src`;
//! branches such as exposure, bloom, and local luminance leave the source untouched.
use super::{
    DEPTH_NAME, ExposureMode, Name, PipelineExecEnv, Plan, RenderFeature, RenderGraph, Result,
    RgTextureDesc, SCENE_COLOR, SceneTextures, Settings, Size, Step, VELOCITY, ViewBuildContext,
    schedule_feature,
};
use std::ops::Range;

const DEPTH: (Name, Name) = (DEPTH_NAME, DEPTH_NAME);
const SPEED: (Name, Name) = (VELOCITY, VELOCITY);
const GAIN: (Name, Name) = ("auto_tex", "adapt");

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Target {
    Transient,
    ScreenAo,
    TaaHistory,
    ExposureHistory,
    Output,
}

struct Builder<'a> {
    plan: &'a mut Plan,
    settings: &'a Settings,
    size: Size,
    src: Name,
}

impl Builder<'_> {
    fn depth(&mut self) {
        self.plan.geometry.get_or_insert("pre_depth");
    }

    fn velocity(&mut self) {
        self.plan.geometry = Some(VELOCITY);
    }

    fn add(&mut self, role: Name, dst: Name, size: Size, inputs: &[(Name, Name)]) -> &mut Step {
        self.plan.steps.push(Step {
            role,
            dst,
            size,
            inputs: inputs.to_vec(),
            target: Target::Transient,
            draw_dust: false,
        });
        self.plan.steps.last_mut().unwrap()
    }

    fn record(&mut self, declare: fn(&mut Self)) -> Range<usize> {
        let start = self.plan.steps.len();
        declare(self);
        start..self.plan.steps.len()
    }
}

// Register a feature once. Its range indexes the very same Steps used for warmup.
// AO is scheduled before opaque draws, the remaining features after transparency.
macro_rules! post_chain {
    ($($field:ident : $ty:ident => $label:literal),+ $(,)?) => {
        #[derive(Default, Clone, Debug)]
        pub(super) struct Ranges {
            ao: Range<usize>,
            $(pub(super) $field: Range<usize>,)+
        }

        pub const POST_FEATURES: &[&(dyn RenderFeature + Sync)] = &[$(&$ty),+];

        pub(super) fn build(settings: &Settings, size: Size) -> Plan {
            let mut plan = Plan::default();
            if settings.enabled() {
                let mut builder = Builder { plan: &mut plan, settings, size, src: "scene" };
                plan.ranges = Ranges {
                    ao: builder.record(PostPreAoFeature::declare),
                    $($field: builder.record($ty::declare),)+
                };
            }
            plan
        }

        $(post_chain!(@impl $field, $ty, $label);)+
    };

    (@impl $field:ident, $ty:ident, $label:literal) => {
        pub struct $ty;
        impl RenderFeature for $ty {
            fn name(&self) -> &'static str { stringify!($ty) }

            fn add_passes<'g, 'e, 'v>(
                &self,
                graph: &mut RenderGraph<'g, PipelineExecEnv<'e>>,
                view: &mut ViewBuildContext<'v>,
            ) -> Result<()> {
                let Some(post) = view.post_prepared.as_mut() else { return Ok(()) };
                let range = post.plan.ranges.$field.clone();
                if range.is_empty() { return Ok(()) }
                graph.with_scope($label, |g| {
                    schedule_feature(g, view.shaders, post, range)
                })
            }
        }
    };
}

post_chain! {
    fog: FogFeature => "Fog",
    temporal: TemporalFeature => "Temporal",
    exposure: AutoExposureFeature => "AutoExposure",
    dof: DepthOfFieldFeature => "DepthOfField",
    motion: MotionBlurFeature => "MotionBlur",
    bloom: BloomFeature => "Bloom",
    local: LocalExposureFeature => "LocalExposure",
    color: ColorFeature => "Color",
    final_output: FinalFeature => "Final",
}

fn half(size: Size) -> Size {
    size.map(|x| x.div_ceil(2))
}

pub struct PostPreAoFeature;

impl RenderFeature for PostPreAoFeature {
    fn name(&self) -> &'static str {
        "PostPreAoFeature"
    }

    fn prepare(
        &self,
        graph: &mut RenderGraph<'_, PipelineExecEnv<'_>>,
        view: &mut ViewBuildContext<'_>,
        scene: &mut SceneTextures,
    ) -> Result<()> {
        if view
            .post_prepared
            .as_ref()
            .is_some_and(|post| !post.plan.ranges.ao.is_empty())
        {
            scene.screen_ao = Some(graph.create_texture(
                "ScreenAO",
                RgTextureDesc::d2(view.size[0], view.size[1], SCENE_COLOR),
            ));
        }
        Ok(())
    }

    fn add_passes<'g, 'e, 'v>(
        &self,
        graph: &mut RenderGraph<'g, PipelineExecEnv<'e>>,
        view: &mut ViewBuildContext<'v>,
    ) -> Result<()> {
        let Some(post) = view.post_prepared.as_mut() else {
            return Ok(());
        };
        let range = post.plan.ranges.ao.clone();
        if range.is_empty() {
            return Ok(());
        }
        graph.with_scope("PostAO", |g| schedule_feature(g, view.shaders, post, range))
    }
}

impl PostPreAoFeature {
    fn declare(b: &mut Builder<'_>) {
        if !b.settings.ao {
            return;
        }
        b.depth();
        let size = if b.settings.ao_full_res {
            b.size
        } else {
            half(b.size)
        };
        b.add("post_ao", "visibility", size, &[DEPTH]);
        b.add(
            "post_denoise",
            "screen_ao",
            b.size,
            &[("src", "visibility"), DEPTH],
        )
        .target = Target::ScreenAo;
    }
}

impl FogFeature {
    fn declare(b: &mut Builder<'_>) {
        let s = b.settings;
        if !s.fog {
            return;
        }
        b.depth();
        b.add(
            "post_scatter",
            "scatter",
            half(b.size),
            &[DEPTH, ("sun_depth", "shadow")],
        );
        b.plan.exterior = s.exterior_density > 0.;
        let dust = s.dust_intensity > 0. && s.fog_sun > 0.;
        b.plan.dust = dust;
        let step = b.add(
            "post_fog",
            "fog",
            b.size,
            &[("src", b.src), ("aux", "scatter"), DEPTH],
        );
        if dust {
            step.inputs.push(("sun_depth", "shadow"));
            step.draw_dust = true;
        }
        b.src = "fog";
    }
}

impl TemporalFeature {
    fn declare(b: &mut Builder<'_>) {
        // SSR samples the previous frame even when anti-aliasing itself is off.
        if !b.settings.taa && !b.settings.ssr {
            return;
        }
        b.velocity();
        b.add(
            "post_taa",
            "taa",
            b.size,
            &[("src", b.src), SPEED, DEPTH, ("history", "old_taa")],
        )
        .target = Target::TaaHistory;
        b.src = "taa";
    }
}

impl AutoExposureFeature {
    fn declare(b: &mut Builder<'_>) {
        if b.settings.exposure_mode != ExposureMode::Auto {
            return;
        }
        b.add("post_histogram", "bins", [64, 1], &[("src", b.src)]);
        b.add(
            "post_adapt",
            "adapt",
            [1, 1],
            &[("src", "bins"), ("aux", "old_adapt")],
        )
        .target = Target::ExposureHistory;
    }
}

impl DepthOfFieldFeature {
    fn declare(b: &mut Builder<'_>) {
        if !b.settings.dof {
            return;
        }
        b.depth();
        b.add("post_lens", "lens", half(b.size), &[("src", b.src), DEPTH]);
        b.add("post_bokeh", "bokeh", half(b.size), &[("src", "lens")]);
        b.add(
            "post_dof",
            "focused",
            b.size,
            &[("src", b.src), ("aux", "bokeh"), DEPTH],
        );
        b.src = "focused";
    }
}

impl MotionBlurFeature {
    fn declare(b: &mut Builder<'_>) {
        if !b.settings.motion_blur {
            return;
        }
        b.velocity();
        b.add(
            "post_motion",
            "motion",
            b.size,
            &[("src", b.src), SPEED, DEPTH],
        );
        b.src = "motion";
    }
}

impl BloomFeature {
    fn declare(b: &mut Builder<'_>) {
        if !b.settings.bloom && !b.settings.flare {
            return;
        }
        let h = half(b.size);
        let q = half(h);
        b.add("post_bright", "bright", h, &[("src", b.src), GAIN]);
        b.add("post_down", "quarter", q, &[("src", "bright")]);
        b.add("post_down", "eighth", half(q), &[("src", "quarter")]);
        b.add("post_up", "up", q, &[("src", "eighth"), ("aux", "quarter")]);
        b.add("post_up", "glow", h, &[("src", "up"), ("aux", "bright")]);
    }
}

impl LocalExposureFeature {
    fn declare(b: &mut Builder<'_>) {
        if !b.settings.local_exposure {
            return;
        }
        let q = half(half(b.size));
        b.add("post_moments", "moments", q, &[("src", b.src), GAIN]);
        b.add("post_guided", "guided", half(q), &[("src", "moments")]);
    }
}

impl ColorFeature {
    fn declare(b: &mut Builder<'_>) {
        b.add(
            "post_color",
            "display",
            b.size,
            &[("src", b.src), GAIN, ("glow", "glow"), ("aux", "guided")],
        );
        b.src = "display";
    }
}

impl FinalFeature {
    fn declare(b: &mut Builder<'_>) {
        b.add("post_final", "output", b.size, &[("src", b.src)])
            .target = Target::Output;
    }
}
