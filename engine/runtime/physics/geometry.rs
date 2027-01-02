//! 碰撞网格和物理材质的制作流程
//!
//! 1. 给有 MeshRenderer 的实体添加碰撞体。静态表面选 tri_mesh，实体凸包选
//!    convex_hull。Cook 固定读取模型的 LOD 0 原始姿态，渲染可见性和 LOD
//!    切换不影响碰撞。网格的世界缩放和碰撞体偏移在实例化时分别处理。
//! 2. 要复用低模或制作不可见的碰撞体，可在“碰撞网格来源”里指定导入的几何
//!    UID。组合凸包要求每个子网格单独围成三维体积。
//! 3. 同一 Cell 内可建一个材质实体，其他碰撞体通过持久化实体 ID 引用它。
//!    删除引用即可恢复碰撞体自己的系数。以下片段分别放在各自的组件表中。
//!
//! ```toml
//! # 材质实体 7
//! "falx.physics_material" = { friction = 0.3, restitution = 0.8 }
//! # 使用该材质的模型实体
//! "falx.collider" = { shape = "convex_hull" }
//! "falx.collision_source" = { split_submeshes = true }
//! "falx.physics_material_ref" = { entity = 7 }
//! ```
//!
//! Edit、Play、Release 均在 Cell 中保存局部碰撞几何，不回写源文件。
//! 程序生成实体可直接挂载 [CollisionMesh::cook] 的结果，或使用
//! [PhysicsMaterialRef::runtime] 绑定当前 World 中的材质实体。

use super::{Collider, ColliderShape};
use crate::{
    ecs::{Component, EcsWorld, Entity, Resource},
    fileloader::{cooked::MeshAsset, ecs_asset::FalxComponent, uid::AssetUid},
    scene::{AssetStore, MeshDescriptors, MeshRenderer, hierarchy, streaming},
};
use glam::Vec3;
use rapier3d::prelude::SharedShape;
use serde::{Deserialize, Serialize};
use std::{
    collections::HashMap,
    hash::{DefaultHasher, Hash, Hasher},
    sync::{Arc, Weak},
};

mod column;
mod material;
mod mesh;
#[cfg(test)]
mod tests;

pub use column::{CollisionSource, CookedCollision, encode_batch};
pub use material::{PhysicsMaterial, PhysicsMaterialRef, effective_collider};

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[repr(u8)]
pub enum Mode {
    Triangles = 0,
    Hull = 1,
    Compound = 2,
}

impl Mode {
    pub fn for_shape(shape: ColliderShape, split: bool) -> Option<Self> {
        match shape {
            ColliderShape::TriMesh => Some(Self::Triangles),
            ColliderShape::ConvexHull if split => Some(Self::Compound),
            ColliderShape::ConvexHull => Some(Self::Hull),
            _ => None,
        }
    }
}

/// Unscaled and immutable. Clones share the collision payload independently
/// of render mesh residency. Also usable directly on procedural entities.
#[derive(Component, Clone)]
pub struct CollisionMesh(Arc<mesh::Geometry>);

#[derive(Clone, Copy, Hash, PartialEq, Eq)]
struct ShapeKey {
    version: u64,
    scale: [u32; 3],
}

struct LiveMesh {
    source: Weak<MeshAsset>,
    revision: u64,
    cooked: Option<CollisionMesh>,
    used: bool,
}

struct CachedShape {
    version: u64,
    shape: Option<SharedShape>,
    used: bool,
}

#[derive(Default, Resource)]
struct GeometryCache {
    // Include the baked revision so remounting a Cell cannot inherit a
    // previous placement's hot replacement after its render mesh is evicted.
    live: HashMap<(AssetUid, Mode, Option<u64>), LiveMesh>,
    shapes: HashMap<ShapeKey, CachedShape>,
    bindings: HashMap<Entity, ShapeKey>,
}

fn source_uid(ecs: &EcsWorld, entity: Entity) -> Option<AssetUid> {
    let renderer = ecs.get::<MeshRenderer>(entity)?;
    let model = ecs
        .get_resource::<MeshDescriptors>()?
        .get(renderer.handle())?;
    Some(model.levels.first()?.geometry)
}

impl GeometryCache {
    fn resolve(
        &mut self,
        ecs: &EcsWorld,
        entity: Entity,
        shape: ColliderShape,
    ) -> Option<CollisionMesh> {
        let config = ecs
            .get::<CollisionSource>(entity)
            .copied()
            .unwrap_or_default();
        let mode = Mode::for_shape(shape, config.split_submeshes)?;
        let baked = ecs
            .get::<CollisionMesh>(entity)
            .filter(|m| m.0.mode == mode);
        let uid = config
            .mesh
            .filter(|m| !m.is_nil())
            .or_else(|| source_uid(ecs, entity))
            .or_else(|| baked.map(CollisionMesh::uid))?;
        let baked = baked.filter(|m| m.uid() == uid);
        let key = (uid, mode, baked.map(CollisionMesh::version));
        if let Some(live) = self.live.get(&key).filter(|v| v.used) {
            return live.cooked.clone();
        }
        let current = ecs
            .get_resource::<AssetStore>()
            .and_then(|s| s.get_mesh_by_uid(uid));
        // The initial upload is already represented in the Cell. A later
        // replacement takes effect even when only the render mesh was edited.
        let Some((revision, mesh)) = current else {
            // Unloading a visual LOD must not roll back an active collider.
            if baked.is_some()
                && let Some(live) = self.live.get_mut(&key)
            {
                live.used = true;
                return live.cooked.clone();
            }
            return baked.cloned();
        };
        if revision == 1 && baked.is_some() {
            return baked.cloned();
        }
        let build = || LiveMesh {
            source: Arc::downgrade(&mesh),
            revision,
            cooked: CollisionMesh::cook(uid, &mesh, mode)
                .map_err(|e| {
                    log::warn!("collision mesh {uid} revision {revision}: {e}");
                })
                .ok(),
            used: true,
        };
        let entry = self.live.entry(key).or_insert_with(build);
        if entry.revision != revision || entry.source.as_ptr() != Arc::as_ptr(&mesh) {
            *entry = build();
        }
        entry.used = true;
        entry.cooked.clone()
    }

    fn bind(&mut self, ecs: &EcsWorld, entity: Entity, shape: ColliderShape) -> Option<()> {
        let mesh = self.resolve(ecs, entity, shape)?;
        let model = hierarchy::live_model(ecs, Some(entity)).ok()?;
        if !model.is_finite() || model.determinant() == 0. {
            return None;
        }
        let mut scale = model.to_scale_rotation_translation().0;
        // Match the backend's tolerance for a rotating TRS matrix.
        if let Some(old) = self.bindings.get(&entity) {
            let previous = Vec3::from(old.scale.map(f32::from_bits));
            if previous.abs_diff_eq(scale, 1.0e-5) {
                scale = previous;
            }
        }
        let key = ShapeKey {
            version: mesh.version(),
            scale: scale.to_array().map(f32::to_bits),
        };
        let entry = self.shapes.entry(key).or_insert_with(|| {
            let mut hash = DefaultHasher::new();
            key.hash(&mut hash);
            CachedShape {
                version: hash.finish(),
                shape: mesh.shape(scale),
                used: true,
            }
        });
        entry.used = true;
        self.bindings.insert(entity, key);
        Some(())
    }
}

/// Called before each simulation synchronization, including paused edits.
pub(crate) fn prepare(ecs: &mut EcsWorld) {
    ecs.init_resource::<GeometryCache>();
    ecs.resource_scope::<GeometryCache, _>(|ecs, mut cache| {
        for live in cache.live.values_mut() {
            live.used = false;
        }
        for shape in cache.shapes.values_mut() {
            shape.used = false;
        }
        for (entity, collider) in ecs.query::<(Entity, &Collider)>().iter(ecs) {
            if !matches!(
                collider.shape,
                ColliderShape::ConvexHull | ColliderShape::TriMesh
            ) || !streaming::active(ecs, entity)
                || cache.bind(ecs, entity, collider.shape).is_none()
            {
                cache.bindings.remove(&entity);
            }
        }
        cache.live.retain(|_, value| value.used);
        cache.shapes.retain(|_, value| value.used);
        cache
            .bindings
            .retain(|&entity, _| ecs.get::<Collider>(entity).is_some());
    });
}

pub(crate) fn mesh_shape(ecs: &EcsWorld, entity: Entity) -> Option<(u64, SharedShape)> {
    let cache = ecs.get_resource::<GeometryCache>()?;
    let cached = cache.shapes.get(cache.bindings.get(&entity)?)?;
    Some((cached.version, cached.shape.clone()?))
}
