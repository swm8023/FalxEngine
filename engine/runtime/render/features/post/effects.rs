//! Screen-space features share one ordered declaration for PSO warmup and graph construction.
//! Each feature describes its own inputs and outputs. Only color transforms advance `src`;
//! branches such as exposure, bloom, and local luminance leave the source untouched.
use super::{
    DEPTH_NAME, ExposureMode, Name, PipelineExecEnv, Plan, PostSlot, RenderFeature, RenderGraph,
    Result, RgTextureDesc, SCENE_COLOR, SceneTextures, Settings, Size, Step, VELOCITY,
    ViewBuildContext, schedule_feature,
};
use std::ops::Range;

const DEPTH: (Name, PostSlot) = (DEPTH_NAME, PostSlot::Depth);
const SPEED: (Name, PostSlot) = (VELOCITY, PostSlot::Velocity);
const GAIN: (Name, PostSlot) = ("auto_tex", PostSlot::Adapt);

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
    src: PostSlot,
}

impl Builder<'_> {
    fn depth(&mut self) {
        self.plan.geometry.get_or_insert("pre_depth");
    }

    fn velocity(&mut self) {
        self.plan.geometry = Some(VELOCITY);
    }

    fn add(
        &mut self,
        pass_name: Name,
        role: Name,
        dst: PostSlot,
        size: Size,
        inputs: &[(Name, PostSlot)],
    ) -> &mut Step {
        self.plan.steps.push(Step {
            pass_name,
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
                let mut builder = Builder {
                    plan: &mut plan,
                    settings,
                    size,
                    src: PostSlot::Scene,
                };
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
                let Some(post) = view.prepared.post.as_mut() else { return Ok(()) };
                let range = post.plan.ranges.$field.clone();
                if range.is_empty() { return Ok(()) }
                let mut scoped = graph.scope($label);
                schedule_feature(&mut scoped, view.shader_index, post, range)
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
            .prepared
            .post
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
        let Some(post) = view.prepared.post.as_mut() else {
            return Ok(());
        };
        let range = post.plan.ranges.ao.clone();
        if range.is_empty() {
            return Ok(());
        }
        let mut scoped = graph.scope("PostAO");
        schedule_feature(&mut scoped, view.shader_index, post, range)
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
        b.add("PostAO", "post_ao", PostSlot::Visibility, size, &[DEPTH]);
        b.add(
            "PostAODenoise",
            "post_denoise",
            PostSlot::ScreenAo,
            b.size,
            &[("src", PostSlot::Visibility), DEPTH],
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
            "FogScatter",
            "post_scatter",
            PostSlot::Scatter,
            half(b.size),
            &[DEPTH, ("sun_depth", PostSlot::Shadow)],
        );
        b.plan.exterior = s.exterior_density > 0.;
        let dust = s.dust_intensity > 0. && s.fog_sun > 0.;
        b.plan.dust = dust;
        let step = b.add(
            "FogComposite",
            "post_fog",
            PostSlot::Fog,
            b.size,
            &[("src", b.src), ("aux", PostSlot::Scatter), DEPTH],
        );
        if dust {
            step.inputs.push(("sun_depth", PostSlot::Shadow));
            step.draw_dust = true;
        }
        b.src = PostSlot::Fog;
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
            "TemporalAA",
            "post_taa",
            PostSlot::Taa,
            b.size,
            &[("src", b.src), SPEED, DEPTH, ("history", PostSlot::OldTaa)],
        )
        .target = Target::TaaHistory;
        b.src = PostSlot::Taa;
    }
}

impl AutoExposureFeature {
    fn declare(b: &mut Builder<'_>) {
        if b.settings.exposure_mode != ExposureMode::Auto {
            return;
        }
        b.add(
            "ExposureHistogram",
            "post_histogram",
            PostSlot::Bins,
            [64, 1],
            &[("src", b.src)],
        );
        b.add(
            "ExposureAdapt",
            "post_adapt",
            PostSlot::Adapt,
            [1, 1],
            &[("src", PostSlot::Bins), ("aux", PostSlot::OldAdapt)],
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
        b.add(
            "DofLens",
            "post_lens",
            PostSlot::Lens,
            half(b.size),
            &[("src", b.src), DEPTH],
        );
        b.add(
            "DofBokeh",
            "post_bokeh",
            PostSlot::Bokeh,
            half(b.size),
            &[("src", PostSlot::Lens)],
        );
        b.add(
            "DofComposite",
            "post_dof",
            PostSlot::Focused,
            b.size,
            &[("src", b.src), ("aux", PostSlot::Bokeh), DEPTH],
        );
        b.src = PostSlot::Focused;
    }
}

impl MotionBlurFeature {
    fn declare(b: &mut Builder<'_>) {
        if !b.settings.motion_blur {
            return;
        }
        b.velocity();
        b.add(
            "MotionBlur",
            "post_motion",
            PostSlot::Motion,
            b.size,
            &[("src", b.src), SPEED, DEPTH],
        );
        b.src = PostSlot::Motion;
    }
}

impl BloomFeature {
    fn declare(b: &mut Builder<'_>) {
        if !b.settings.bloom && !b.settings.flare {
            return;
        }
        let h = half(b.size);
        let q = half(h);
        b.add(
            "BloomBright",
            "post_bright",
            PostSlot::Bright,
            h,
            &[("src", b.src), GAIN],
        );
        b.add(
            "BloomDownQuarter",
            "post_down",
            PostSlot::Quarter,
            q,
            &[("src", PostSlot::Bright)],
        );
        b.add(
            "BloomDownEighth",
            "post_down",
            PostSlot::Eighth,
            half(q),
            &[("src", PostSlot::Quarter)],
        );
        b.add(
            "BloomUpQuarter",
            "post_up",
            PostSlot::Up,
            q,
            &[("src", PostSlot::Eighth), ("aux", PostSlot::Quarter)],
        );
        b.add(
            "BloomUpHalf",
            "post_up",
            PostSlot::Glow,
            h,
            &[("src", PostSlot::Up), ("aux", PostSlot::Bright)],
        );
    }
}

impl LocalExposureFeature {
    fn declare(b: &mut Builder<'_>) {
        if !b.settings.local_exposure {
            return;
        }
        let q = half(half(b.size));
        b.add(
            "LocalExposureMoments",
            "post_moments",
            PostSlot::Moments,
            q,
            &[("src", b.src), GAIN],
        );
        b.add(
            "LocalExposureGuided",
            "post_guided",
            PostSlot::Guided,
            half(q),
            &[("src", PostSlot::Moments)],
        );
    }
}

impl ColorFeature {
    fn declare(b: &mut Builder<'_>) {
        b.add(
            "ColorGrading",
            "post_color",
            PostSlot::Display,
            b.size,
            &[
                ("src", b.src),
                GAIN,
                ("glow", PostSlot::Glow),
                ("aux", PostSlot::Guided),
            ],
        );
        b.src = PostSlot::Display;
    }
}

impl FinalFeature {
    fn declare(b: &mut Builder<'_>) {
        b.add(
            "PostFinal",
            "post_final",
            PostSlot::Output,
            b.size,
            &[("src", b.src)],
        )
        .target = Target::Output;
    }
}
