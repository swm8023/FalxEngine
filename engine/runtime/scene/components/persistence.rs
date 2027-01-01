//! Persist named fields, stable UIDs and logical slots. The editor
//! stores the same ECS types as Play, without resolving slots in a live store.
use super::*;
use crate::{
    ecs::Component,
    fileloader::{
        cooked::CameraData,
        ecs_asset::{ComponentFields, encode},
    },
    foundation::{CameraPose, PipelineId, TargetId},
    residency::AssetLoadMode,
    scene::{AssetHandle, MeshDescriptors},
};

pub(super) mod clip_uid {
    use crate::{
        fileloader::{cooked::AnimationClipAsset, uid::AssetUid},
        scene::AssetHandle,
    };
    use serde::{Deserialize, Deserializer, Serialize, Serializer};
    pub fn serialize<S: Serializer>(
        clip: &AssetHandle<AnimationClipAsset>,
        s: S,
    ) -> Result<S::Ok, S::Error> {
        clip.uid.serialize(s)
    }
    pub fn deserialize<'de, D: Deserializer<'de>>(
        d: D,
    ) -> Result<AssetHandle<AnimationClipAsset>, D::Error> {
        AssetUid::deserialize(d).map(AssetHandle::unresolved)
    }
}

// Direct conversions are also used by Record::read for the corresponding
// tuple components. No compatibility type can be queried or registered.
macro_rules! fields {
    ($form:ty => $ty:ty, |$v:ident| $to_component:expr, |$c:ident| $to_fields:expr) => {
        impl From<$form> for $ty {
            fn from($v: $form) -> Self {
                $to_component
            }
        }
        impl From<$ty> for $form {
            fn from($c: $ty) -> Self {
                $to_fields
            }
        }
        impl ComponentFields for $form {
            type Component = $ty;
            fn install(self, world: &mut EcsWorld, entity: Entity) -> Result<()> {
                world.entity_mut(entity).insert(<$ty>::from(self));
                Ok(())
            }
            fn capture(world: &EcsWorld, entity: Entity) -> Result<Option<Value>> {
                world
                    .get::<$ty>(entity)
                    .map(|v| encode(&Self::from(v.clone())))
                    .transpose()
            }
        }
    };
}

fields!(DisplayName => Name, |v| Name(v.value), |c| Self{ value: c.0 });
fields!(Visible => Visibility, |v| Visibility(v.value), |c| Self{ value: c.0 });
fields!(
    RenderCustomDataSpec => RenderCustomData,
    |v| RenderCustomData([v.slot0, v.slot1]),
    |c| Self { slot0: c.0[0], slot1: c.0[1] }
);
fields!(LightSpec => Light, |v| Light(v), |c| c.0);
fields!(LoadModeSpec => AssetLoadMode, |v| v.mode, |c| Self { mode:c });
fields!(AnimatorSpec => TransformAnimator, |v| TransformAnimator {
    clip: AssetHandle::unresolved(v.clip), time: 0.,
    speed:v.speed, playing:v.playing, looping:v.looping,
}, |c| Self { clip:c.clip.uid, speed:c.speed, playing:c.playing, looping:c.looping });
fields!(EnvironmentSpec => Environment, |v| Environment {
    ibl: v.ibl.map(AssetHandle::unresolved), skybox_intensity:v.skybox_intensity,
    ibl_intensity:v.ibl_intensity, ambient_color:v.ambient_color,
    ambient_intensity:v.ambient_intensity, probe:v.probe,
}, |c| Self {
    ibl:c.ibl.map(|ref_|ref_.uid), skybox_intensity:c.skybox_intensity,
    ibl_intensity:c.ibl_intensity, ambient_color:c.ambient_color,
    ambient_intensity:c.ambient_intensity, probe:c.probe,
});

/// The editor stores camera selection separately from the session's output target.
#[derive(Component, Clone, Copy, Default)]
pub(super) struct MainCamera;

impl From<CameraSpec> for Camera {
    fn from(spec: CameraSpec) -> Self {
        Self {
            pose: spec.camera_pose(),
            exposure: spec.exposure,
            pipeline: PipelineId(2),
            target: TargetId(0),
        }
    }
}

impl CameraSpec {
    pub(super) fn camera_pose(&self) -> CameraPose {
        CameraPose {
            eye: self.eye,
            look_at: self.look_at,
            fov_y: self.fov_y,
            near: self.near,
            far: self.far,
        }
    }

    pub(in crate::scene) fn install_for_target(
        self,
        world: &mut EcsWorld,
        entity: Entity,
        target: TargetId,
    ) {
        let mut e = world.entity_mut(entity);
        let main = self.is_main;
        e.insert(Camera {
            target,
            ..self.into()
        });
        if main {
            e.insert(MainCamera);
        } else {
            e.remove::<MainCamera>();
        }
    }
}

impl ComponentFields for CameraSpec {
    type Component = Camera;
    fn install(self, world: &mut EcsWorld, entity: Entity) -> Result<()> {
        let target = world
            .get::<Camera>(entity)
            .map_or(TargetId(0), |camera| camera.target);
        self.install_for_target(world, entity, target);
        Ok(())
    }
    fn remove(world: &mut EcsWorld, entity: Entity) {
        world.entity_mut(entity).remove::<(Camera, MainCamera)>();
    }
    fn capture(world: &EcsWorld, entity: Entity) -> Result<Option<Value>> {
        world
            .get::<Camera>(entity)
            .map(|c| {
                encode(&Self::from(CameraData {
                    pose: c.pose,
                    exposure: c.exposure,
                    is_main: world.get::<MainCamera>(entity).is_some(),
                }))
            })
            .transpose()
    }
}

impl ComponentFields for MeshRendererSpec {
    type Component = MeshRenderer;
    fn install(self, world: &mut EcsWorld, entity: Entity) -> Result<()> {
        MeshRenderer::install_geometry(world, entity, self)
    }
    fn remove(world: &mut EcsWorld, entity: Entity) {
        MeshRenderer::remove(world, entity);
    }
    fn capture(world: &EcsWorld, entity: Entity) -> Result<Option<Value>> {
        let Some(renderer) = world.get::<MeshRenderer>(entity) else {
            return Ok(None);
        };
        let table = world
            .get_resource::<MeshDescriptors>()
            .ok_or_else(|| Error("missing MeshDescriptors during capture".into()))?;
        encode(&renderer.project(table)?).map(Some)
    }
}
