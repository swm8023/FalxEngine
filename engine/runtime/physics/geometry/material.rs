use super::*;
use crate::fileloader::{
    ecs_asset::PersistentId,
    world_format::{
        column_install::{ColumnAdapter, PreparedColumn, source_values},
        columns::{ColumnSchema, Encoding, pack_fixed},
    },
};
use crate::scene::CellMembership;

/// 在材质实体上设置一次，同一 Cell 的碰撞体通过“物理材质引用”共享。
#[derive(Component, FalxComponent, Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[falx(key = "falx.physics_material", addable, column(check = PhysicsMaterial::valid),
    label = "物理材质", category = "物理", icon = "box", order = 65)]
#[serde(default)]
pub struct PhysicsMaterial {
    #[falx(label = "摩擦系数", min = 0, speed = 0.01, order = 10)]
    pub friction: f32,
    #[falx(label = "恢复系数", min = 0, max = 1, speed = 0.01, order = 20)]
    pub restitution: f32,
}

impl Default for PhysicsMaterial {
    fn default() -> Self {
        let collider = Collider::default();
        Self {
            friction: collider.friction,
            restitution: collider.restitution,
        }
    }
}

impl PhysicsMaterial {
    fn valid(&self) -> bool {
        self.friction.is_finite() && self.friction >= 0. && (0.0..=1.).contains(&self.restitution)
    }
}

/// 引用同一 Cell 内的物理材质实体。清空后使用碰撞体自身的系数。
#[derive(Component, FalxComponent, Clone, Copy, Default, Debug, Serialize, Deserialize)]
#[falx(key = "falx.physics_material_ref", addable, column_with = MATERIAL_REF,
    label = "物理材质引用", category = "物理", icon = "box", order = 66)]
pub struct PhysicsMaterialRef {
    #[serde(default)]
    #[falx(label = "材质实体 ID", min = 1)]
    pub entity: Option<u32>,
    // The persistent ID alone is ambiguous between two placements of the same level.
    #[serde(skip)]
    #[falx(transient)]
    resolved: Option<(Option<u32>, u64)>,
}

impl PhysicsMaterialRef {
    pub fn new(entity: u32) -> Self {
        Self {
            entity: Some(entity),
            resolved: None,
        }
    }

    /// Direct link for procedurally spawned entities. Runtime IDs never enter files.
    pub fn runtime(target: Entity) -> Self {
        Self {
            entity: None,
            resolved: Some((None, target.to_bits())),
        }
    }

    fn target(self, ecs: &EcsWorld, owner: Entity) -> Option<Entity> {
        if let Some((source, bits)) = self.resolved
            && self.entity == source
            && let Some(entity) = Entity::try_from_bits(bits)
            && (source.is_none() || ecs.get::<PersistentId>(entity).map(|p| p.0) == source)
        {
            return Some(entity);
        }
        // Record::install and live inspector edits have no column reservation.
        let id = self.entity?;
        let cell = ecs.get::<CellMembership>(owner);
        ecs.try_query_filtered::<(Entity, &PersistentId), crate::ecs::With<PhysicsMaterial>>()?
            .iter(ecs)
            .find(|(e, key)| key.0 == id && ecs.get::<CellMembership>(*e) == cell)
            .map(|(target, _)| target)
    }
}

const MATERIAL_REF: ColumnAdapter = ColumnAdapter {
    schema: ColumnSchema::new(Encoding::Fixed {
        width: 4,
        validate: |bytes, refs| {
            let id = u32::from_le_bytes(bytes.try_into().unwrap());
            if id != 0 {
                refs.entity(id)?;
            }
            Ok(())
        },
    }),
    encode: |rows| {
        let ids = source_values::<PhysicsMaterialRef>(rows)?
            .into_iter()
            .map(|item| item.entity.unwrap_or_default())
            .collect::<Vec<_>>();
        pack_fixed(&ids)
    },
    prepare: |column, _| {
        let ids: Vec<_> = column
            .data
            .as_chunks::<4>()
            .0
            .iter()
            .copied()
            .map(u32::from_le_bytes)
            .collect();
        Ok(PreparedColumn::new(move |batch, entities| {
            let mut bindings = Vec::with_capacity(ids.len());
            for id in ids {
                let mut binding = PhysicsMaterialRef::default();
                if id != 0 {
                    binding.entity = Some(id);
                    binding.resolved = Some((Some(id), entities.resolve(id)?.to_bits()));
                }
                bindings.push(binding);
            }
            batch.push(bindings);
            Ok(())
        }))
    },
};

/// Resolve coefficients on a copy. Capturing an edited scene must preserve the
/// local fallback even while a material is bound.
pub fn effective_collider(ecs: &EcsWorld, entity: Entity, mut collider: Collider) -> Collider {
    let source = match ecs.get::<PhysicsMaterialRef>(entity) {
        Some(link) => link.target(ecs, entity),
        None => Some(entity),
    };
    if let Some(material) = source
        .and_then(|e| ecs.get::<PhysicsMaterial>(e))
        .filter(|v| v.valid())
    {
        collider.friction = material.friction;
        collider.restitution = material.restitution;
    }
    collider
}
