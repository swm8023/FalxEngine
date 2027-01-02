use super::pbr::PbrPass;
use crate::foundation::{Error, Result, TargetId, ensure};
use crate::ui::UiPass;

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
    /// Each pass needs a distinct `view_key` within this frame, even on a shared
    /// target. Keep each logical view's key stable across frames.
    pub pbr_passes: Vec<PbrPass>,
    pub ui_passes: Vec<UiPass>,
}

impl Frame {
    pub fn first_target(&self) -> Option<RenderTarget> {
        self.pbr_passes.first().map(|pass| pass.target)
    }

    pub fn ui_pass_for(&self, target: TargetId) -> Option<&UiPass> {
        self.ui_passes.iter().find(|pass| pass.target == target)
    }

    pub fn validate(&self) -> Result<()> {
        ensure(self.pbr_passes.len() <= 64, "too many render passes")?;
        for (index, pass) in self.pbr_passes.iter().enumerate() {
            pass.validate()?;
            // Shadow atlases, object slots and histories all use the view key.
            // The pass limit bounds this scan without a per-frame allocation.
            if let Some(first) = self.pbr_passes[..index]
                .iter()
                .position(|previous| previous.view_key == pass.view_key)
            {
                return Err(Error(format!(
                    "PBR passes {first} and {index} share view_key {}. Assign distinct keys within a frame and keep each view's key stable across frames.",
                    pass.view_key
                )));
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pass(view_key: u64, target: u32) -> PbrPass {
        PbrPass {
            source_scale: 1.,
            ranges: None,
            view_layers: Default::default(),
            orthographic_height: None,
            post_process: Default::default(),
            view_key,
            dt: 0.0,
            target: RenderTarget {
                id: TargetId(target),
                width: 1,
                height: 1,
                kind: TargetKind::Texture,
            },
            clear: [0.0; 4],
            camera: Default::default(),
            exposure: 1.0,
            shadow_map_size: 256,
            environment: Default::default(),
            global_params: Default::default(),
            custom_post_passes: Vec::new(),
            baked_light_occlusion: Default::default(),
            lights: Vec::new(),
            objects: Default::default(),
            assets: Default::default(),
        }
    }

    #[test]
    fn view_keys_must_be_unique_within_a_frame_regardless_of_target() {
        let mut frame = Frame {
            pbr_passes: vec![pass(42, 1), pass(0, 1)],
            ..Default::default()
        };
        frame.validate().unwrap();
        frame.number += 1;
        frame.validate().unwrap();

        for target in [1, 2] {
            frame.pbr_passes.push(pass(42, target));
            let error = frame.validate().unwrap_err();
            assert!(error.0.contains("passes 0 and 2 share view_key 42"));
            frame.pbr_passes.pop();
        }
    }
}
