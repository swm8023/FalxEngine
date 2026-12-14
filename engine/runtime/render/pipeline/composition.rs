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
        .flat_map(|r| r.stages)
        .any(|stage| matches!(stage, Stage::Builtin(f) if f.name() == name))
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
}

pub(super) enum Stage {
    Builtin(&'static (dyn RenderFeature + Sync)),
    Extensions(FeaturePoint),
    Output,
}

pub(super) struct Recipe {
    pub kind: PipelineKind,
    pub stages: &'static [Stage],
}

impl Recipe {
    pub fn has_feature(&self, name: &str) -> bool {
        self.stages
            .iter()
            .any(|stage| matches!(stage, Stage::Builtin(f) if f.name() == name))
    }

    fn visit(
        &self,
        extras: &FeatureExtensions,
        post_enabled: bool,
        mut visit: impl FnMut(&[&(dyn RenderFeature + Sync)], Option<&'static str>) -> Result<()>,
    ) -> Result<()> {
        for stage in self.stages {
            match stage {
                Stage::Builtin(feature) => visit(&[*feature], None)?,
                Stage::Extensions(slot) => {
                    for (kind, point, feature) in &extras.entries {
                        if *kind == self.kind && point == slot {
                            visit(&[feature.as_ref()], Some(feature.name()))?;
                        }
                    }
                }
                Stage::Output if !post_enabled => visit(&[&ToneMapFeature], None)?,
                Stage::Output => visit(post::POST_FEATURES, Some("PostProcess"))?,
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
        let post_enabled = view.prepared.post.is_some();
        // Let each feature declare its own transient resources into `scene` (e.g. ScreenAO,
        // OpaqueSnapshot, or extension targets) before publishing `SceneTextures` to Blackboard.
        self.visit(extras, post_enabled, |group, _| {
            for feature in group {
                feature.prepare(graph, view, &mut scene)?;
            }
            Ok(())
        })?;
        graph.blackboard_mut().insert(scene);
        self.visit(extras, post_enabled, |group, scope| {
            let mut register = |g: &mut RenderGraph<'_, PipelineExecEnv<'_>>| {
                for feature in group {
                    feature.add_passes(g, view)?;
                }
                Ok(())
            };
            match scope {
                Some(name) => graph.with_scope(name, register),
                None => register(graph),
            }
        })
    }
}
