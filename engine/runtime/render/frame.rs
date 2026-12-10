use super::pbr::PbrPass;
use crate::foundation::{Result, TargetId, ensure};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TargetKind {
    Present,
    Texture,
}
#[derive(Debug, Clone, Copy)]
pub struct RenderTarget {
    pub id: TargetId,
    pub width: u32,
    pub height: u32,
    pub kind: TargetKind,
}
#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct Vertex {
    pub clip: [f32; 4],
    pub color: [f32; 4],
}
#[derive(Debug, Clone)]
pub struct RenderPass {
    pub target: RenderTarget,
    pub clear: [f32; 4],
    pub vertices: Vec<Vertex>,
}
#[derive(Debug, Clone, Default)]
pub struct Frame {
    pub number: u64,
    pub passes: Vec<RenderPass>,
    pub pbr_passes: Vec<PbrPass>,
}
impl Frame {
    pub fn first_target(&self) -> Option<RenderTarget> {
        self.pbr_passes
            .first()
            .map(|pass| pass.target)
            .or_else(|| self.passes.first().map(|pass| pass.target))
    }

    pub fn validate(&self) -> Result<()> {
        ensure(
            self.passes.len() + self.pbr_passes.len() <= 64,
            "too many render passes",
        )?;
        ensure(
            self.passes.is_empty() || self.pbr_passes.is_empty(),
            "frame mixes legacy and PBR passes",
        )?;
        for pass in &self.pbr_passes {
            pass.validate()?;
        }
        for p in &self.passes {
            ensure(
                p.target.width > 0
                    && p.target.height > 0
                    && p.target.width <= 8192
                    && p.target.height <= 8192,
                "invalid target size",
            )?;
            ensure(
                p.vertices.len() <= 1_000_000 && p.vertices.len().is_multiple_of(3),
                "invalid triangle stream",
            )?;
            ensure(p.clear.iter().all(|v| v.is_finite()), "invalid clear color")?;
            ensure(
                p.vertices
                    .iter()
                    .all(|v| v.clip.iter().chain(&v.color).all(|f| f.is_finite())),
                "nonfinite vertex",
            )?;
        }
        Ok(())
    }
}
