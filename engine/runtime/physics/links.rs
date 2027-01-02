//! Editable joint on one endpoint, referencing the other by file-local ID.
//! The generated PhysicsJoint is transient and never owns the source definition.
use super::{JointKind, PhysicsJoint};
use crate::{
    ecs::{Component, EcsWorld, Entity, Resource},
    fileloader::{
        ecs_asset::{FalxComponent, PersistentId},
        world_format::columns::{Encoding, FixedRow},
    },
    foundation::{Result, binary::Reader, ensure},
    scene::CellMembership,
};
use glam::Vec3;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;

#[derive(Clone, Copy, Default, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum JointType {
    #[default]
    Fixed,
    Spherical,
    Revolute,
    Prismatic,
    Rope,
    Spring,
}

/// 连接当前刚体和同一分区文件中的目标刚体。目标 ID 为 0 时不启用。
#[derive(Component, FalxComponent, Clone, Copy, Debug, Serialize, Deserialize, PartialEq)]
#[falx(key="falx.joint", addable, column(check=Joint::valid), label="物理关节", category="物理", icon="move", order=67)]
#[serde(default)]
pub struct Joint {
    #[falx(label = "目标实体 ID", order = 10)]
    pub target: u32,
    #[falx(
        label = "类型",
        choices = "fixed,spherical,revolute,prismatic,rope,spring",
        order = 20
    )]
    pub kind: JointType,
    #[falx(label = "本地锚点", unit = "m", order = 30)]
    pub anchor: [f32; 3],
    #[falx(label = "目标锚点", unit = "m", order = 40)]
    pub target_anchor: [f32; 3],
    #[falx(label = "关节轴", order = 50)]
    pub axis: [f32; 3],
    #[falx(label = "限制范围", order = 60)]
    pub limited: bool,
    /// 铰链使用弧度，滑轨使用米
    #[falx(label = "下限", order = 70)]
    pub lower: f32,
    #[falx(label = "上限", order = 80)]
    pub upper: f32,
    #[falx(label = "绳长 / 弹簧原长", min = 0.0001, unit = "m", order = 90)]
    pub length: f32,
    #[falx(label = "弹簧刚度", min = 0, order = 100)]
    pub stiffness: f32,
    #[falx(label = "弹簧阻尼", min = 0, order = 110)]
    pub damping: f32,
    #[falx(label = "端点互相碰撞", order = 120)]
    pub contacts: bool,
}

impl Default for Joint {
    fn default() -> Self {
        Self {
            target: 0,
            kind: JointType::Fixed,
            anchor: [0.; 3],
            target_anchor: [0.; 3],
            axis: [0., 1., 0.],
            limited: false,
            lower: -1.,
            upper: 1.,
            length: 1.,
            stiffness: 100.,
            damping: 10.,
            contacts: false,
        }
    }
}

impl Joint {
    pub fn valid(&self) -> bool {
        Vec3::from(self.anchor).is_finite()
            && Vec3::from(self.target_anchor).is_finite()
            && (!matches!(self.kind, JointType::Revolute | JointType::Prismatic)
                || Vec3::from(self.axis).try_normalize().is_some()
                    && (!self.limited || self.lower <= self.upper))
            && [
                self.lower,
                self.upper,
                self.length,
                self.stiffness,
                self.damping,
            ]
            .iter()
            .all(|n| n.is_finite())
            && self.length > 0.
            && self.stiffness >= 0.
            && self.damping >= 0.
    }

    /// The fixed-row codec additionally checks that the target belongs to this file.
    pub(crate) const ENCODING: Encoding = Encoding::Fixed {
        width: Self::WIDTH,
        validate: |row, refs| {
            let link = Joint::read(&mut Reader::new(row))?;
            ensure(link.valid(), "invalid joint parameters")?;
            if link.target != 0 {
                refs.entity(link.target)?;
            }
            Ok(())
        },
    };

    pub(crate) fn validate_owner(&self, owner: u32) -> Result<()> {
        ensure(
            self.valid() && (self.target == 0 || self.target != owner),
            "invalid joint parameters or self reference",
        )
    }

    fn resolve(self, a: Entity, b: Entity) -> PhysicsJoint {
        let axis = Vec3::from(self.axis);
        let limits = self.limited.then_some([self.lower, self.upper]);
        let kind = match self.kind {
            JointType::Fixed => JointKind::Fixed,
            JointType::Spherical => JointKind::Spherical,
            JointType::Revolute => JointKind::Revolute { axis, limits },
            JointType::Prismatic => JointKind::Prismatic { axis, limits },
            JointType::Rope => JointKind::Rope {
                max_length: self.length,
            },
            JointType::Spring => JointKind::Spring {
                rest_length: self.length,
                stiffness: self.stiffness,
                damping: self.damping,
            },
        };
        PhysicsJoint {
            a,
            b,
            kind,
            anchor_a: self.anchor.into(),
            anchor_b: self.target_anchor.into(),
            contacts_enabled: self.contacts,
        }
    }
}

#[derive(Resource, Default)]
struct Links {
    installed: HashMap<Entity, PhysicsJoint>,
    sources: HashMap<(Option<CellMembership>, u32), Entity>,
}

pub(super) fn sync(ecs: &mut EcsWorld) {
    if ecs.component_id::<Joint>().is_none() {
        return;
    }
    ecs.init_resource::<Links>();
    ecs.resource_scope::<Links, _>(|ecs, mut links| {
        let links = &mut *links;
        // Only rebuild the ID index after a link change, an unload, or a new binding.
        links.installed.retain(|&e, installed| {
            let valid = ecs.get::<Joint>(e).is_some_and(|link| {
                link.target != 0
                    && link.valid()
                    && link.resolve(e, installed.b) == *installed
                    && ecs
                        .get::<PersistentId>(installed.b)
                        .is_some_and(|id| id.0 == link.target)
                    && ecs.get::<CellMembership>(installed.b) == ecs.get::<CellMembership>(e)
            });
            if !valid && ecs.get::<PhysicsJoint>(e) == Some(installed) {
                ecs.entity_mut(e).remove::<PhysicsJoint>();
            }
            valid
        });
        let pending = ecs
            .query::<(Entity, &Joint)>()
            .iter(ecs)
            .filter(|(e, j)| j.target != 0 && j.valid() && !links.installed.contains_key(e))
            .map(|(e, j)| (e, *j))
            .collect::<Vec<_>>();
        if pending.is_empty() {
            return;
        }
        links.sources.clear();
        for (e, id, cell) in ecs
            .query::<(Entity, &PersistentId, Option<&CellMembership>)>()
            .iter(ecs)
        {
            links.sources.insert((cell.copied(), id.0), e);
        }
        for (owner, joint) in pending {
            let key = (ecs.get::<CellMembership>(owner).copied(), joint.target);
            let Some(&target) = links.sources.get(&key) else {
                continue;
            };
            if target == owner {
                continue;
            }
            let runtime = joint.resolve(owner, target);
            ecs.entity_mut(owner).insert(runtime);
            links.installed.insert(owner, runtime);
        }
        links.sources.clear();
    });
}

#[test]
fn identical_source_ids_in_distinct_cells_rebind_only_their_own_endpoint() {
    use crate::fileloader::world_format::CellId;
    let mut ecs = EcsWorld::new();
    let first = CellMembership(CellId::PERSISTENT);
    let other = ecs.spawn(PersistentId(3)).id();
    let target = ecs.spawn((PersistentId(3), first)).id();
    let owner = ecs
        .spawn((
            first,
            Joint {
                target: 3,
                ..Default::default()
            },
        ))
        .id();
    sync(&mut ecs);
    assert_eq!(ecs.get::<PhysicsJoint>(owner).unwrap().b, target);
    ecs.despawn(target);
    sync(&mut ecs);
    assert!(ecs.get::<PhysicsJoint>(owner).is_none());
    ecs.entity_mut(other).insert(first);
    sync(&mut ecs);
    assert_eq!(ecs.get::<PhysicsJoint>(owner).unwrap().b, other);
    ecs.entity_mut(owner).remove::<Joint>();
    sync(&mut ecs);
    assert!(ecs.get::<PhysicsJoint>(owner).is_none());
}
