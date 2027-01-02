use super::RenderTarget;
use super::sync::EnvironmentProxyDesc;
use crate::fileloader::cooked::{LightData, Lightmap, MeshAsset, ResolvedMaterialV2};
use crate::foundation::math::Mat4;
use crate::foundation::{CameraPose, Result, ensure};
use crate::scene::{AssetHandle, AssetStore, GlobalRenderParams};

pub use crate::render::features::tiles::LightingPath;
pub use crate::render::features::{MAX_PUNCTUAL_LIGHTS, PbrShaders, VIEW_UNIFORM_BYTES};
pub use crate::render::pipeline::{MainPbrPipeline, PbrRenderer, PipelineKind, PreviewPipeline};

#[derive(Clone)]
pub struct PbrDrawItem {
    pub source: super::driven::lod::Source,
    pub skin: Option<super::skinning::SkinPose>,
    pub skin_mode: super::skinning::SkinMode,
    pub morph: Option<crate::animation::MorphWeights>,
    /// Entity index and generation within the world identified by view_key.
    pub object_key: u64,
    pub model: Mat4,
    pub normal_to_world: Mat4,
    pub mesh: AssetHandle<MeshAsset>,
    pub materials: Vec<Option<AssetHandle<ResolvedMaterialV2>>>,
    pub cast_shadow: bool,
    pub receive_shadow: bool,
    pub lightmap: Option<Lightmap>,
    /// Local plane (normal.xyz, signed offset). Only coplanar fragments receive the reflection.
    pub reflection_plane: Option<[f32; 4]>,
    pub render_layer_mask: u32,
    pub custom_data: [[f32; 4]; 2],
    pub world_center: [f32; 3],
    pub world_extent: [f32; 3],
    pub bounds_valid: bool,
}

/// A new snapshot can retain topology when the only edits are direct
/// instances' poses. Static membership, LOD limits, resource handles and
/// fields consumed by pass preparation must all match. Callers handling
/// shadows keep their own caster invalidation policy.
pub(super) fn direct_pose_changes(
    old: &[PbrDrawItem],
    current: &[PbrDrawItem],
) -> Option<Vec<usize>> {
    if old.len() != current.len() {
        return None;
    }
    let mut changed = Vec::new();
    for (i, (a, b)) in old.iter().zip(current).enumerate() {
        if a.object_key != b.object_key
            || a.source.cell != b.source.cell
            || a.source.model != b.source.model
            || a.source.cluster_disabled != b.source.cluster_disabled
            || a.source.committed != b.source.committed
            || a.source.selection != b.source.selection
            || match (&a.source.payload, &b.source.payload) {
                (Some(x), Some(y)) => !std::sync::Arc::ptr_eq(x, y) && x != y,
                (None, None) => false,
                _ => true,
            }
            || a.skin.is_some()
            || b.skin.is_some()
            || a.morph.is_some()
            || b.morph.is_some()
            || a.skin_mode != b.skin_mode
            || a.mesh != b.mesh
            || a.materials != b.materials
            || a.cast_shadow != b.cast_shadow
            || a.receive_shadow != b.receive_shadow
            || a.lightmap != b.lightmap
            || a.reflection_plane.is_some()
            || b.reflection_plane.is_some()
            || a.render_layer_mask != b.render_layer_mask
            || a.custom_data != b.custom_data
        {
            return None;
        }
        if a.model != b.model
            || a.normal_to_world != b.normal_to_world
            || a.world_center != b.world_center
            || a.world_extent != b.world_extent
            || a.bounds_valid != b.bounds_valid
            || a.source.center != b.source.center
        {
            if b.source.cell.is_some() {
                return None;
            }
            changed.push(i);
        }
    }
    Some(changed)
}

#[derive(Clone, Copy)]
pub struct PbrLight {
    pub model: Mat4,
    pub data: LightData,
}

#[derive(Clone)]
pub struct PbrPass {
    pub source_scale: f32,
    pub ranges: Option<std::sync::Arc<super::driven::ranges::Ranges>>,
    pub view_layers: crate::scene::streaming::lod_cut::RenderViewLayers,
    pub orthographic_height: Option<f32>,
    pub post_process: super::PostProcessSettings,
    pub view_key: u64,
    pub dt: f32,
    pub target: RenderTarget,
    pub clear: [f32; 4],
    pub camera: CameraPose,
    pub exposure: f32,
    pub shadow_map_size: u32,
    pub environment: EnvironmentProxyDesc,
    pub global_params: GlobalRenderParams,
    pub custom_post_passes: Vec<crate::environment::render_params::CustomPostEntry>,
    pub baked_light_occlusion: super::BakedLightOcclusion,
    pub lights: Vec<PbrLight>,
    pub objects: std::sync::Arc<[PbrDrawItem]>,
    pub assets: AssetStore,
}

impl PbrPass {
    pub(crate) fn validate(&self) -> Result<()> {
        self.post_process.validate()?;
        ensure(
            self.dt.is_finite() && self.dt >= 0.,
            "invalid PBR delta time",
        )?;
        ensure(self.camera.valid(), "invalid PBR camera")?;
        ensure(
            (1..=8192).contains(&self.target.width) && (1..=8192).contains(&self.target.height),
            "invalid PBR target size",
        )?;
        ensure(
            self.clear.iter().all(|value| value.is_finite()),
            "invalid PBR clear color",
        )?;
        ensure(
            self.exposure.is_finite() && self.exposure > 0.0,
            "invalid camera exposure",
        )?;
        ensure(u32::try_from(self.objects.len()).is_ok(), "PBR object index overflow")?;
        ensure(self.source_scale.is_finite() && self.source_scale > 0., "invalid LOD source scale")?;
        Ok(())
    }
}

pub(crate) fn matrix_bytes(matrix: Mat4) -> [u8; 64] {
    let cols = matrix.to_cols_array();
    let mut out = [0_u8; 64];
    for (i, f) in cols.into_iter().enumerate() {
        out[i * 4..i * 4 + 4].copy_from_slice(&f.to_le_bytes());
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::foundation::Transform;

    fn mul_uploaded_matrix(matrix: Mat4, vector: [f32; 4]) -> [f32; 4] {
        let bytes = matrix_bytes(matrix);
        let (words, tail) = bytes.as_chunks::<4>();
        assert_eq!(words.len(), 16);
        assert!(tail.is_empty());
        std::array::from_fn(|row| {
            (0..4)
                .map(|col| f32::from_le_bytes(words[col * 4 + row]) * vector[col])
                .sum()
        })
    }

    fn near(actual: [f32; 4], expected: [f32; 4]) {
        for (a, b) in actual.into_iter().zip(expected) {
            assert!((a - b).abs() < 0.00005, "{a} differs from {b}");
        }
    }

    #[test]
    fn gpu_projection_maps_near_and_far_planes_to_zero_and_one() {
        let diagonal = std::f32::consts::FRAC_1_SQRT_2;
        let camera = CameraPose {
            eye: [2., 3., 4.],
            look_at: [3., 3., 3.],
            fov_y: std::f32::consts::FRAC_PI_2,
            near: 1.,
            far: 11.,
        };
        let projection = camera.projection(2.).view_projection();
        near(
            mul_uploaded_matrix(projection, [2. + 9. * diagonal, 5., 4. - diagonal, 1.]),
            [2., 2., 4.4, 5.],
        );
        near(
            mul_uploaded_matrix(projection, [2. + diagonal, 3., 4. - diagonal, 1.]),
            [0., 0., 0., 1.],
        );
        let t = Transform {
            translation: [1.0, 2.0, 3.0],
            ..Default::default()
        };
        let (m, _) = t.matrices();
        near(
            mul_uploaded_matrix(m, [0.0, 0.0, 0.0, 1.0]),
            [1.0, 2.0, 3.0, 1.0],
        );
    }
}
