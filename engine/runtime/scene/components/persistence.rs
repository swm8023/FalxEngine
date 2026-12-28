//! Old files contain named fields, stable UIDs and logical slots. The editor
//! stores the same ECS types as Play, without resolving slots in a live store.
use super::*;
use crate::{
    ecs::Component,
    fileloader::{
        cooked::CameraData,
        ecs_asset::{ComponentFields, encode},
    },
    foundation::{CameraPose, PipelineId, TargetId, Transform},
    residency::AssetLoadMode,
    scene::{
        AssetHandle, AssetStore, AuthoredMaterialOverrides, CompactMeshRenderer, MeshDescriptors,
        MeshExtras,
    },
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
            fn install(self, world: &mut EcsWorld, entity: Entity) {
                world.entity_mut(entity).insert(<$ty>::from(self));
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
fields!(Pose => LocalTransform, |v| LocalTransform(Transform {
    translation: v.translation, rotation: v.rotation, scale: v.scale,
}), |c| Self { translation:c.0.translation, rotation:c.0.rotation, scale:c.0.scale });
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
#[derive(Component)]
struct MainCamera;

impl ComponentFields for CameraSpec {
    type Component = Camera;
    fn install(self, world: &mut EcsWorld, entity: Entity) {
        let mut e = world.entity_mut(entity);
        e.insert(Camera {
            pose: CameraPose {
                eye: self.eye,
                look_at: self.look_at,
                fov_y: self.fov_y,
                near: self.near,
                far: self.far,
            },
            exposure: self.exposure,
            pipeline: PipelineId(2),
            target: TargetId(0),
        });
        if self.is_main {
            e.insert(MainCamera);
        } else {
            e.remove::<MainCamera>();
        }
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

/// Additional authored meshes have no selected LOD or render binding in the
/// editing World. Play consumes these references in its LOD tiers instead.
#[derive(Component)]
struct ExtraMeshes(Box<[LodMeshRef]>);

impl MeshRendererSpec {
    pub(crate) fn renderer(&self, store: Option<&AssetStore>) -> MeshRenderer {
        MeshRenderer {
            mesh: store.map_or_else(
                || AssetHandle::unresolved(self.mesh),
                |s| s.mesh_handle(self.mesh),
            ),
            materials: self
                .materials
                .iter()
                .map(|v| {
                    v.map(|uid| {
                        store.map_or_else(
                            || AssetHandle::unresolved(uid),
                            |s| s.material_handle(uid),
                        )
                    })
                })
                .collect(),
            cast_shadow: self.cast_shadow,
            receive_shadow: self.receive_shadow,
            lightmap: self.lightmap,
            reflection_plane: self.reflection_plane,
            render_layer_mask: self.render_layer_mask,
        }
    }
}

impl ComponentFields for MeshRendererSpec {
    type Component = MeshRenderer;
    fn install(self, world: &mut EcsWorld, entity: Entity) {
        let mut e = world.entity_mut(entity);
        e.remove::<(CompactMeshRenderer, MeshExtras)>();
        e.insert(self.renderer(None));
        if self.lod_meshes.is_empty() {
            e.remove::<ExtraMeshes>();
        } else {
            e.insert(ExtraMeshes(self.lod_meshes.into_boxed_slice()));
        }
        if self.material_overrides.is_empty() {
            e.remove::<AuthoredMaterialOverrides>();
        } else {
            e.insert(AuthoredMaterialOverrides(self.material_overrides.into()));
        }
    }
    fn remove(world: &mut EcsWorld, entity: Entity) {
        world.entity_mut(entity).remove::<(
            MeshRenderer, ExtraMeshes, AuthoredMaterialOverrides, CompactMeshRenderer, MeshExtras,
        )>();
    }
    fn capture(world: &EcsWorld, entity: Entity) -> Result<Option<Value>> {
        if let Some(renderer) = world.get::<CompactMeshRenderer>(entity) {
            let table = world.get_resource::<MeshDescriptors>()
                .ok_or_else(|| Error("missing MeshDescriptors during capture".into()))?;
            return encode(&renderer.project(table, world.get::<MeshExtras>(entity))?).map(Some);
        }
        world
            .get::<MeshRenderer>(entity)
            .map(|r| {
                encode(&Self {
                    mesh: r.mesh.uid,
                    materials: r.materials.iter().map(|v| v.map(|h| h.uid)).collect(),
                    lod_meshes: world
                        .get::<ExtraMeshes>(entity)
                        .map_or_else(Vec::new, |x| x.0.to_vec()),
                    material_overrides: world
                        .get::<AuthoredMaterialOverrides>(entity)
                        .map_or_else(Vec::new, |x| x.0.to_vec()),
                    cast_shadow: r.cast_shadow,
                    receive_shadow: r.receive_shadow,
                    lightmap: r.lightmap,
                    reflection_plane: r.reflection_plane,
                    render_layer_mask: r.render_layer_mask,
                })
            })
            .transpose()
    }
}
