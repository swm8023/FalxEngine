//! Built-in feature recipes and optional per-renderer extensions. Registration order
//! determines declaration order. The graph still owns liveness, grouping and execution.
use super::PipelineKind;
use crate::foundation::{Result, ensure};
use crate::render::features::{
    PipelineExecEnv, RenderFeature, SceneTextures, ViewBuildContext, post, tonemap::ToneMapFeature,
};
use crate::render::graph::RenderGraph;

/// Injection points have the same meaning in the full and preview pipelines.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum FeaturePoint {
    /// After opaque geometry and sky, before the refraction snapshot.
    AfterOpaque,
    /// After transparency, before HDR processing or tone mapping.
    BeforePost,
    /// After the display transform, before presentation.
    AfterOutput,
}

type Extension = Box<dyn RenderFeature + Send + Sync>;

#[derive(Default)]
pub struct FeatureExtensions {
    entries: Vec<(PipelineKind, FeaturePoint, Extension)>,
}

impl FeatureExtensions {
    /// Names are unique within a pipeline. Features at the same point run in insertion order.
    pub fn insert(
        &mut self,
        kind: PipelineKind,
        point: FeaturePoint,
        feature: impl RenderFeature + Send + Sync + 'static,
    ) -> Result<()> {
        let name = feature.name();
        ensure(!name.trim().is_empty(), "empty render feature name")?;
        let reserved = [
            super::MainPbrPipeline::RECIPE,
            super::PreviewPipeline::RECIPE,
        ]
        .iter()
        .any(|r| r.has_feature(name))
            || post::POST_FEATURES.iter().any(|f| f.name() == name)
            || ToneMapFeature.name() == name;
        ensure(
            !reserved,
            "built-in render feature cannot be registered as an extension",
        )?;
        ensure(
            !self
                .entries
                .iter()
                .any(|(k, _, f)| *k == kind && f.name() == name),
            "duplicate render feature name in pipeline",
        )?;
        self.entries.push((kind, point, Box::new(feature)));
        Ok(())
    }

    pub fn remove(&mut self, kind: PipelineKind, name: &str) -> bool {
        let before = self.entries.len();
        self.entries
            .retain(|(k, _, f)| *k != kind || f.name() != name);
        self.entries.len() != before
    }

    /// Invokes every registered extension's `prewarm` hook for `kind` before surface acquire.
    pub fn prewarm(
        &self,
        kind: PipelineKind,
        pass: &crate::render::pbr::PbrPass,
        shader_index: &crate::render::shader::ShaderIndex,
        output_format: crate::rhi::gfx::Format,
        scene_color_format: crate::rhi::gfx::Format,
        keys: &mut std::collections::HashSet<crate::render::shader::PipelineKey>,
    ) -> Result<()> {
        for (entry_kind, _, feature) in &self.entries {
            if *entry_kind == kind {
                feature.prewarm(pass, shader_index, output_format, scene_color_format, keys)?;
            }
        }
        Ok(())
    }
}

pub(super) enum Stage {
    Builtin(&'static (dyn RenderFeature + Sync)),
    Scoped(&'static str, &'static [Stage]),
    Extensions(FeaturePoint),
    Output,
}

pub(super) struct Recipe {
    pub kind: PipelineKind,
    pub stages: &'static [Stage],
}

fn stages_contain_builtin(stages: &[Stage], name: &str) -> bool {
    stages.iter().any(|stage| match stage {
        Stage::Builtin(f) => f.name() == name,
        Stage::Scoped(_, inner) => stages_contain_builtin(inner, name),
        Stage::Extensions(_) | Stage::Output => false,
    })
}

impl Recipe {
    pub fn has_feature(&self, name: &str) -> bool {
        stages_contain_builtin(self.stages, name)
    }

    fn prepare_stages(
        &self,
        stages: &[Stage],
        extras: &FeatureExtensions,
        post_enabled: bool,
        graph: &mut RenderGraph<'_, PipelineExecEnv<'_>>,
        view: &mut ViewBuildContext<'_>,
        scene: &mut SceneTextures,
    ) -> Result<()> {
        for stage in stages {
            match stage {
                Stage::Builtin(feature) => feature.prepare(graph, view, scene)?,
                Stage::Scoped(_, inner) => {
                    self.prepare_stages(inner, extras, post_enabled, graph, view, scene)?;
                }
                Stage::Extensions(slot) => {
                    for (kind, point, feature) in &extras.entries {
                        if *kind == self.kind && point == slot {
                            feature.prepare(graph, view, scene)?;
                        }
                    }
                }
                Stage::Output if !post_enabled => {
                    post::CUSTOM_POST_BEFORE_TONEMAP.prepare(graph, view, scene)?;
                    ToneMapFeature.prepare(graph, view, scene)?;
                    post::CUSTOM_POST_AFTER_TONEMAP.prepare(graph, view, scene)?;
                }
                Stage::Output => {
                    for feature in post::POST_FEATURES {
                        feature.prepare(graph, view, scene)?;
                    }
                }
            }
        }
        Ok(())
    }

    fn add_stage_passes(
        &self,
        stages: &[Stage],
        extras: &FeatureExtensions,
        post_enabled: bool,
        graph: &mut RenderGraph<'_, PipelineExecEnv<'_>>,
        view: &mut ViewBuildContext<'_>,
    ) -> Result<()> {
        for stage in stages {
            match stage {
                Stage::Builtin(feature) => feature.add_passes(graph, view)?,
                Stage::Scoped(name, inner) => {
                    let mut scoped = graph.scope(*name);
                    self.add_stage_passes(inner, extras, post_enabled, &mut scoped, view)?;
                }
                Stage::Extensions(slot) => {
                    for (kind, point, feature) in &extras.entries {
                        if *kind == self.kind && point == slot {
                            let mut scoped = graph.scope(feature.name());
                            feature.add_passes(&mut scoped, view)?;
                        }
                    }
                }
                Stage::Output if !post_enabled => {
                    post::CUSTOM_POST_BEFORE_TONEMAP.add_passes(graph, view)?;
                    ToneMapFeature.add_passes(graph, view)?;
                    post::CUSTOM_POST_AFTER_TONEMAP.add_passes(graph, view)?;
                }
                Stage::Output => {
                    let mut scoped = graph.scope("PostProcess");
                    for feature in post::POST_FEATURES {
                        feature.add_passes(&mut scoped, view)?;
                    }
                }
            }
        }
        Ok(())
    }

    pub fn build_view(
        &self,
        graph: &mut RenderGraph<'_, PipelineExecEnv<'_>>,
        view: &mut ViewBuildContext<'_>,
        mut scene: SceneTextures,
        extras: &FeatureExtensions,
    ) -> Result<()> {
        // A depth/velocity-only plan still needs the regular tone-map output.
        let post_enabled = view.prepared.post.is_some() && view.pass.post_process.enabled();
        // Let each feature declare its own transient resources into `scene` (e.g. ScreenAO,
        // OpaqueSnapshot, or extension targets) before publishing `SceneTextures` to Blackboard.
        self.prepare_stages(self.stages, extras, post_enabled, graph, view, &mut scene)?;
        if let Some(post_plan) = view.prepared.post.as_ref() {
            post::seed_chain_state(graph, &scene, post_plan);
        }
        graph.blackboard_mut().insert(scene);
        self.add_stage_passes(self.stages, extras, post_enabled, graph, view)
    }
}
