//! Only authoring data is persisted. Handles, motion and contact history belong to one world.
use crate::{
    ecs::{Component, Resource, WorldInstanceId},
    fileloader::ecs_asset::FalxComponent,
    scene::Pose,
};
use serde::{Deserialize, Serialize};

#[derive(Resource, Clone, Copy, Debug)]
pub(crate) struct PhysicsInstance(pub WorldInstanceId);

#[derive(Default, Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BodyKind {
    Static,
    #[default]
    Dynamic,
    Kinematic,
}

/// 动态刚体由模拟更新，运动学刚体跟随场景目标。仅有碰撞体时默认为静态。
#[derive(Component, FalxComponent, Clone, Copy, Debug, Serialize, Deserialize, PartialEq)]
#[falx(key = "falx.rigid_body", column(check = RigidBody::valid), addable, label = "刚体", category = "物理", icon = "box", order = 61)]
#[serde(default)]
pub struct RigidBody {
    #[falx(
        label = "类型",
        choices = "static,dynamic,kinematic",
        widget = "segmented",
        order = 10
    )]
    pub kind: BodyKind,
    #[falx(label = "质量", min = 0.0001, unit = "kg", order = 20)]
    pub mass: f32,
    #[falx(label = "重力倍率", order = 30)]
    pub gravity_scale: f32,
    #[falx(label = "线性阻尼", min = 0, order = 40)]
    pub linear_damping: f32,
    #[falx(label = "角阻尼", min = 0, order = 50)]
    pub angular_damping: f32,
    #[falx(label = "连续碰撞检测", order = 60)]
    pub ccd: bool,
    #[falx(label = "锁定旋转", order = 70)]
    pub lock_rotation: bool,
}

impl RigidBody {
    pub fn valid(&self) -> bool {
        self.mass.is_finite()
            && self.mass > 0.
            && self.gravity_scale.is_finite()
            && [self.linear_damping, self.angular_damping]
                .iter()
                .all(|v| v.is_finite() && *v >= 0.)
    }
}

impl Default for RigidBody {
    fn default() -> Self {
        Self {
            kind: BodyKind::Dynamic,
            mass: 1.,
            gravity_scale: 1.,
            linear_damping: 0.,
            angular_damping: 0.,
            ccd: false,
            lock_rotation: false,
        }
    }
}

#[derive(Default, Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ColliderShape {
    #[default]
    Box,
    Sphere,
    Capsule,
    Cylinder,
    ConvexHull,
    TriMesh,
}

fn box_size<'de, D: serde::Deserializer<'de>>(de: D) -> Result<[f32; 3], D::Error> {
    let v = <[f32; 3]>::deserialize(de)?;
    if v.iter().any(|x| !x.is_finite() || *x <= 0.) {
        return Err(serde::de::Error::custom(
            "collider dimensions must be positive and finite",
        ));
    }
    Ok(v)
}

/// 局部空间碰撞形状。碰撞层和掩码是 32 位位集，双方都匹配时才接触。
#[derive(Component, FalxComponent, Clone, Copy, Debug, Serialize, Deserialize, PartialEq)]
#[falx(key = "falx.collider", column(check = Collider::valid), addable, label = "碰撞体", category = "物理", icon = "box", order = 62)]
#[serde(default)]
pub struct Collider {
    #[falx(
        label = "形状",
        choices = "box,sphere,capsule,cylinder,convex_hull,tri_mesh",
        order = 10
    )]
    pub shape: ColliderShape,
    /// 盒体在三轴方向的完整长度
    #[serde(deserialize_with = "box_size")]
    #[falx(label = "尺寸", unit = "m", speed = 0.01, order = 20)]
    pub size: [f32; 3],
    #[falx(label = "半径", unit = "m", min = 0.0001, speed = 0.01, order = 30)]
    pub radius: f32,
    /// 胶囊两端球心之间距离的一半，或圆柱高度的一半
    #[falx(label = "直段半高", unit = "m", min = 0.0001, speed = 0.01, order = 40)]
    pub half_height: f32,
    #[falx(label = "中心偏移", unit = "m", speed = 0.01, order = 50)]
    pub offset: [f32; 3],
    #[falx(label = "触发器", order = 60)]
    pub sensor: bool,
    #[falx(label = "所属层", order = 70)]
    pub layer: u32,
    #[falx(label = "碰撞掩码", order = 80)]
    pub mask: u32,
    #[falx(label = "摩擦系数", min = 0, speed = 0.01, order = 90)]
    pub friction: f32,
    #[falx(label = "恢复系数", min = 0, max = 1, speed = 0.01, order = 100)]
    pub restitution: f32,
}

impl Collider {
    pub fn valid(&self) -> bool {
        self.size
            .iter()
            .chain([&self.radius, &self.half_height])
            .all(|v| v.is_finite() && *v > 0.)
            && self.offset.iter().all(|v| v.is_finite())
            && self.friction.is_finite()
            && self.friction >= 0.
            && (0.0..=1.0).contains(&self.restitution)
    }
}

impl Default for Collider {
    fn default() -> Self {
        Self {
            shape: ColliderShape::Box,
            size: [1.; 3],
            radius: 0.5,
            half_height: 0.5,
            offset: [0.; 3],
            sensor: false,
            layer: 1,
            mask: u32::MAX,
            friction: 0.5,
            restitution: 0.,
        }
    }
}

/// 以角色根为胶囊中心，沿本地 Y 轴站立。
#[derive(Component, FalxComponent, Clone, Copy, Debug, Serialize, Deserialize, PartialEq)]
#[falx(key = "falx.character_motor", column(check = CharacterMotor::valid), addable, label = "角色控制器", category = "物理", icon = "move", order = 63)]
#[serde(default)]
pub struct CharacterMotor {
    #[falx(label = "胶囊半径", min = 0.0001, unit = "m", order = 10)]
    pub radius: f32,
    #[falx(label = "直段半高", min = 0, unit = "m", order = 20)]
    pub half_height: f32,
    #[falx(label = "最大坡度", min = 0, max = 1.570797, unit = "rad", order = 30)]
    pub max_slope: f32,
    #[falx(label = "台阶高度", min = 0, unit = "m", order = 40)]
    pub step_height: f32,
    #[falx(label = "贴地距离", min = 0, unit = "m", order = 50)]
    pub snap_distance: f32,
    #[falx(label = "重力加速度", min = 0, unit = "m/s²", order = 60)]
    pub gravity: f32,
    #[falx(label = "起跳速度", min = 0, unit = "m/s", order = 70)]
    pub jump_speed: f32,
}

impl CharacterMotor {
    pub fn valid(&self) -> bool {
        self.radius.is_finite()
            && self.radius > 0.
            && (0.0..=std::f32::consts::FRAC_PI_2).contains(&self.max_slope)
            && [
                self.half_height,
                self.step_height,
                self.snap_distance,
                self.gravity,
                self.jump_speed,
            ]
            .iter()
            .all(|v| v.is_finite() && *v >= 0.)
    }
}

impl Default for CharacterMotor {
    fn default() -> Self {
        Self {
            radius: 0.35,
            half_height: 0.55,
            max_slope: std::f32::consts::FRAC_PI_4,
            step_height: 0.3,
            snap_distance: 0.15,
            gravity: 9.81,
            jump_speed: 5.,
        }
    }
}

#[derive(Component, Clone, Copy, Default, Debug, PartialEq)]
pub struct Velocity {
    pub linear: [f32; 3],
    pub angular: [f32; 3],
}

#[derive(Component, Clone, Copy, Default, Debug, PartialEq)]
pub struct ExternalForce(pub [f32; 3]);
#[derive(Component, Clone, Copy, Default, Debug, PartialEq)]
pub struct ExternalImpulse(pub [f32; 3]);

#[derive(Component, Clone, Copy, Default, Debug, PartialEq)]
pub struct MotorInput {
    pub velocity: [f32; 3],
    pub jump: bool,
}
#[derive(Component, Clone, Copy, Default, Debug, PartialEq)]
pub struct MotorState {
    pub grounded: bool,
    pub vertical_speed: f32,
    pub displacement: [f32; 3],
}
#[derive(Component, Clone, Copy, Default, Debug, PartialEq)]
pub struct PhysicsPose {
    pub previous: Pose,
    pub current: Pose,
}

impl crate::fileloader::ecs_asset::Record {
    pub(crate) fn validate_physics_components(&self, ui: bool) -> crate::foundation::Result<()> {
        use super::{CollisionSource, Joint, PhysicsMaterial, PhysicsMaterialRef};
        use crate::foundation::ensure;
        if ui {
            return ensure(
                [
                    RigidBody::KEY,
                    Collider::KEY,
                    CharacterMotor::KEY,
                    Joint::KEY,
                    CollisionSource::KEY,
                    PhysicsMaterial::KEY,
                    PhysicsMaterialRef::KEY,
                ]
                .iter()
                .all(|k| !self.components.contains_key(*k)),
                "physics components require a scene entity",
            );
        }
        let motor = self.read::<CharacterMotor>()?;
        let body = self.read::<RigidBody>()?;
        if let Some(motor) = motor {
            ensure(motor.valid(), "invalid character motor")?;
        }
        if let Some(body) = body {
            ensure(body.valid(), "invalid rigid body")?;
            if body.kind == BodyKind::Dynamic && motor.is_none() {
                ensure(
                    !self
                        .read::<crate::animation::CharacterAnimator>()?
                        .is_some_and(|a| a.root_motion),
                    "root motion requires a character motor or a non-dynamic body",
                )?;
                ensure(
                    !self
                        .components
                        .contains_key(crate::scene::TransformAnimator::KEY),
                    "use a kinematic body with a transform animation",
                )?;
            }
        }
        if let Some(shape) = self.read::<Collider>()? {
            ensure(shape.valid(), "invalid collider")?;
            ensure(
                shape.shape != ColliderShape::TriMesh
                    || !body.is_some_and(|b| b.kind == BodyKind::Dynamic),
                "use convex hulls for dynamic mesh colliders",
            )?;
        }
        if let Some(joint) = self.read::<Joint>()? {
            joint.validate_owner(self.id)?;
        }
        Ok(())
    }
}
