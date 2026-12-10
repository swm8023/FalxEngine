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

#[derive(Clone, Default)]
pub struct Frame {
    pub number: u64,
    pub pbr_passes: Vec<PbrPass>,
}

impl Frame {
    pub fn first_target(&self) -> Option<RenderTarget> {
        self.pbr_passes.first().map(|pass| pass.target)
    }

    pub fn validate(&self) -> Result<()> {
        ensure(self.pbr_passes.len() <= 64, "too many render passes")?;
        for pass in &self.pbr_passes {
            pass.validate()?;
        }
        Ok(())
    }
}
