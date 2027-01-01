//! Core scene and UI persistent components registered into the `FalxComponent` authoring registry.

use super::columns::StringField;
use crate::ecs::Component;
pub use crate::fileloader::cooked::{MaterialOverride, SlotId};
use crate::fileloader::{
    cooked::{
        LightKind, ReflectionProbe, UiBorderDef, UiHitTestMode, UiImageDef, UiOutlineDef,
        UiStyleDef, UiTextDef, UiWidgetDef,
    },
    ecs_asset::FalxComponent,
    uid::AssetUid,
    world_format::column_install::ColumnAdapter,
};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

fn default_true() -> bool {
    true
}
fn default_one() -> f32 {
    1.0
}
fn default_scale() -> [f32; 3] {
    [1.; 3]
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Binding {
    pub key: u32,
    pub behavior: AssetUid,
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(default)]
    pub overrides: BTreeMap<String, serde_json::Value>,
}

#[derive(FalxComponent, Clone, Debug, Serialize, Deserialize, PartialEq)]
#[falx(component = crate::scene::Name, key = "falx.name", column_with = DisplayName::UTF8_COLUMN)]
pub struct DisplayName {
    pub value: String,
}

impl StringField for DisplayName {
    fn text(&self) -> &str {
        &self.value
    }
    fn from_text(value: String) -> Self::Component {
        crate::scene::Name(value)
    }
}

#[derive(Component, FalxComponent, Clone, Debug, Serialize, Deserialize, PartialEq)]
#[falx(key = "falx.hierarchy")]
pub struct Hierarchy {
    #[serde(default)]
    pub parent: Option<u32>,
    #[serde(default)]
    pub order: u32,
}

/// 控制实体的局部空间位置、欧拉旋转与缩放
#[repr(C)]
#[derive(Component, FalxComponent, Clone, Copy, Debug, Serialize, Deserialize, PartialEq)]
#[component(summary_tick)]
#[falx(
    validate_binding = crate::scene::components::volume_bindings::validate_transform,
    key = "falx.transform",
    column(check = Pose::valid),
    label = "Transform",
    category = "核心",
    icon = "move",
    order = 0
)]
pub struct Pose {
    /// 局部空间平移坐标 (X, Y, Z)
    #[serde(default)]
    #[falx(label = "位置", order = 10, speed = 0.1, unit = "m")]
    pub translation: [f32; 3],
    /// 绕固定 X、Y、Z 轴依次旋转，存储弧度，界面以角度 ° 显示
    #[serde(default)]
    #[falx(label = "旋转", order = 20, widget = "angle", speed = 1.0, unit = "°")]
    #[falx(target = crate::foundation::math::Quat, semantic = "rotation", binding_unit = "rad", operations = crate::binding::ROTATION)]
    pub rotation: [f32; 3],
    /// 局部空间各轴缩放倍数，支持等比锁定
    #[serde(default = "default_scale")]
    #[falx(label = "缩放", order = 30, speed = 0.05)]
    pub scale: [f32; 3],
}

const _: () = assert!(std::mem::size_of::<Pose>() == 36);

impl Default for Pose {
    fn default() -> Self {
        Self {
            translation: [0.; 3],
            rotation: [0.; 3],
            scale: default_scale(),
        }
    }
}

/// 控制实体在场景中的渲染可见性
#[derive(FalxComponent, Clone, Debug, Serialize, Deserialize, PartialEq)]
#[falx(component = crate::scene::Visibility,
    key = "falx.visibility",
    column,
    label = "可见性",
    category = "核心",
    icon = "eye",
    order = 5
)]
pub struct Visible {
    /// 关闭后实体及其子树不再参与场景绘制
    #[serde(default = "default_true")]
    #[falx(label = "显示实体")]
    pub value: bool,
}

/// 标记仅在编辑器中保留的辅助实体，Play 与导出构建时自动剔除及其子树
#[derive(
    Component, FalxComponent, Clone, Copy, Default, Debug, Serialize, Deserialize, PartialEq,
)]
#[falx(
    key = "falx.editor_only",
    column_with = ColumnAdapter::marker::<Self>(),
    addable,
    label = "仅编辑器",
    category = "工具",
    icon = "eyeOff",
    order = 90
)]
pub struct EditorOnly {}

/// 在当前实体挂载一份屏幕空间 ECS-UI 文档（.ui.toml）
#[derive(Component, FalxComponent, Clone, Debug, Serialize, Deserialize, PartialEq)]
#[falx(
    key = "falx.ui_document",
    addable,
    label = "UiDocument",
    category = "脚本与界面",
    icon = "layout",
    order = 60
)]
pub struct UiDocument {
    /// 指向要加载的 .ui.toml 布局资产
    #[falx(
        kind = "asset:UiLayout",
        label = "UI 布局资产",
        group = "界面",
        order = 10
    )]
    pub asset: AssetUid,
}

/// 为实体挂载一个或多个 Rust Gameplay 行为脚本及其参数覆盖
#[derive(Component, FalxComponent, Clone, Debug, Serialize, Deserialize, PartialEq)]
#[falx(
    key = "falx.behaviors",
    addable,
    label = "Rust 行为",
    category = "脚本与界面",
    icon = "code",
    order = 70
)]
pub struct Behaviors {
    #[serde(default)]
    pub bindings: Vec<Binding>,
}

#[derive(Component, FalxComponent, Clone, Debug, Serialize, Deserialize, PartialEq)]
#[falx(key = "falx.layout", column_with = super::columns::owned::<Self>())]
pub struct Layout {
    #[serde(default)]
    pub value: UiStyleDef,
}

#[derive(Component, FalxComponent, Clone, Debug, Serialize, Deserialize, PartialEq)]
#[falx(key = "falx.widget", column_with = super::columns::owned::<Self>())]
pub struct Widget {
    pub value: UiWidgetDef,
}

#[derive(Component, FalxComponent, Clone, Debug, Serialize, Deserialize, PartialEq)]
#[falx(key = "falx.text")]
pub struct Text {
    pub value: UiTextDef,
}

#[derive(Component, FalxComponent, Clone, Debug, Serialize, Deserialize, PartialEq)]
#[falx(key = "falx.border", column)]
pub struct Border {
    #[serde(default)]
    pub value: UiBorderDef,
}

#[derive(Component, FalxComponent, Clone, Debug, Serialize, Deserialize, PartialEq)]
#[falx(key = "falx.outline", column)]
pub struct Outline {
    #[serde(default)]
    pub value: UiOutlineDef,
}

#[derive(Component, FalxComponent, Clone, Debug, Serialize, Deserialize, PartialEq)]
#[falx(key = "falx.background", column)]
pub struct Background {
    pub value: [f32; 4],
}

#[derive(Component, FalxComponent, Clone, Debug, Serialize, Deserialize, PartialEq)]
#[falx(key = "falx.image")]
pub struct Image {
    pub value: UiImageDef,
}

#[derive(Component, FalxComponent, Clone, Debug, Serialize, Deserialize, PartialEq)]
#[falx(key = "falx.stacking", column)]
pub struct Stacking {
    #[serde(default)]
    pub z_index: i32,
    #[serde(default)]
    pub global_z_index: Option<i32>,
}

/// Controls whether a UI node blocks, passes through, or ignores pointer hit-testing.
#[derive(
    Component, FalxComponent, Clone, Copy, Debug, Default, Serialize, Deserialize, PartialEq, Eq,
)]
#[falx(key = "falx.hit_test", column)]
pub struct HitTest {
    #[serde(default)]
    pub mode: UiHitTestMode,
}

/// 绑定 3D 网格与多材质槽位，控制阴影与渲染分层
#[derive(FalxComponent, Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
#[falx(component = crate::scene::MeshRenderer,
    key = "falx.mesh_renderer",
    addable,
    label = "MeshRenderer",
    category = "渲染",
    icon = "cube",
    order = 10
)]
pub struct MeshRendererSpec {
    /// 实体绘制所引用的网格资产，可点击定位或从资源浏览器拖入替换
    #[falx(
        kind = "asset:Mesh",
        label = "网格资产",
        group = "网格与材质",
        group_order = 10,
        order = 10
    )]
    pub mesh: AssetUid,
    /// 按模型的稳定槽名设置共享材质或指定 LOD 的覆盖
    #[serde(default)]
    #[falx(
        kind = "asset:Material",
        label = "材质槽位",
        group = "网格与材质",
        group_order = 10,
        order = 20
    )]
    pub material_overrides: Vec<MaterialOverride>,
    /// 开启后该网格会写入阴影贴图并向其他表面投射阴影
    #[serde(default = "default_true")]
    #[falx(label = "投射阴影", group = "阴影与光照", group_order = 20, order = 10)]
    pub cast_shadow: bool,
    /// 开启后该网格表面接收来自方向光与其他光源的实时阴影
    #[serde(default = "default_true")]
    #[falx(label = "接收阴影", group = "阴影与光照", group_order = 20, order = 20)]
    pub receive_shadow: bool,
    /// 控制该网格参与哪些渲染层掩码过滤（默认启用第 0 层）
    #[serde(
        default = "default_render_layer_mask",
        skip_serializing_if = "is_default_render_layer_mask"
    )]
    #[falx(
        label = "渲染层掩码",
        group = "渲染分层",
        group_order = 30,
        order = 20,
        widget = "bitflags",
        flags = "默认层,角色,场景道具,特效,透明,UI,反射专用,调试"
    )]
    pub render_layer_mask: u32,
}

impl MeshRendererSpec {
    pub fn new(mesh: AssetUid) -> Self {
        Self {
            mesh,
            material_overrides: Vec::new(),
            cast_shadow: true,
            receive_shadow: true,
            render_layer_mask: default_render_layer_mask(),
        }
    }

    /// Check source keys before canonicalization can discard explicit empty arrays.
    pub fn validate_source(data: &serde_json::Value) -> crate::foundation::Result<()> {
        for field in ["materials", "lod_meshes"] {
            if data.get(field).is_some() {
                return Err(crate::foundation::Error(format!(
                    "{}.{field} is unsupported, use a model and material_overrides",
                    Self::KEY
                )));
            }
        }
        Ok(())
    }

    /// Removing the assignment restores inheritance at this layer only.
    pub fn set_material(&mut self, slot: &str, lod: Option<u8>, material: Option<AssetUid>) {
        self.material_overrides
            .retain(|item| item.slot != slot || item.lod != lod);
        if let Some(material) = material {
            self.material_overrides.push(MaterialOverride {
                slot: slot.into(),
                material,
                lod,
            });
        }
    }

    pub fn validate(&self) -> crate::foundation::Result<()> {
        use crate::foundation::ensure;
        let mut seen = std::collections::BTreeSet::new();
        for assignment in &self.material_overrides {
            ensure(
                !assignment.slot.trim().is_empty()
                    && assignment.slot.len() <= 256
                    && !assignment.material.is_nil()
                    && seen.insert((&assignment.slot, assignment.lod)),
                "invalid or duplicate material override",
            )?;
        }
        Ok(())
    }
}

fn default_render_layer_mask() -> u32 {
    crate::fileloader::cooked::DEFAULT_RENDER_LAYER_MASK
}

fn is_default_render_layer_mask(mask: &u32) -> bool {
    *mask == crate::fileloader::cooked::DEFAULT_RENDER_LAYER_MASK
}

/// 使用 UV1 采样静态光照图。物体离开烘焙姿态时回退到实时环境光。
#[derive(Component, FalxComponent, Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[falx(
    key = "falx.lightmap",
    addable,
    label = "静态光照图",
    category = "渲染",
    icon = "light",
    order = 11
)]
#[serde(deny_unknown_fields)]
pub struct Lightmap {
    /// 线性纹理的 RGB 保存烘焙辐照度除以倍率后的平方根
    #[falx(kind = "asset:Texture", label = "光照图纹理", order = 10)]
    pub texture: AssetUid,
    /// UV1 的缩放和偏移，双态时相对于单页
    #[falx(label = "UV 变换", order = 20, speed = 0.005)]
    pub uv_transform: [f32; 4],
    #[falx(label = "解码倍率", order = 30, min = 0.0, max = 65504.0, speed = 0.05)]
    pub scale: f32,
    /// 左右两页等宽，共用 UV、解码倍率和 AO
    #[falx(label = "双态静态光照图", order = 40)]
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub dual_state: bool,
    /// 烘焙时的列主序世界矩阵
    #[falx(label = "烘焙姿态", order = 50, read_only)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub baked_model: Option<[f32; 16]>,
}

impl Lightmap {
    pub fn validate(&self) -> crate::foundation::Result<()> {
        let [x, y, u, v] = self.uv_transform;
        crate::foundation::ensure(
            !self.texture.is_nil()
                && x > 0.
                && y > 0.
                && u >= 0.
                && v >= 0.
                && u + x <= 1.00001
                && v + y <= 1.00001
                && (0.0..=65504.).contains(&self.scale)
                && (!self.dual_state || self.scale > 0.)
                && self
                    .baked_model
                    .is_none_or(|m| m.into_iter().all(f32::is_finite)),
            "invalid lightmap",
        )
    }

    /// Both streaming and drawing must fall back at the same displacement.
    pub(crate) fn applies_to(&self, model: crate::foundation::math::Mat4) -> bool {
        self.scale > 0.
            && self.baked_model.is_none_or(|m| {
                model.abs_diff_eq(crate::foundation::math::Mat4::from_cols_array(&m), 0.0001)
            })
    }
}

/// 在网格的局部平面上绘制实时镜面倒影
#[derive(Component, FalxComponent, Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
#[falx(
    key = "falx.planar_reflection",
    column(check = PlanarReflection::valid_column),
    addable,
    label = "平面反射",
    category = "渲染",
    icon = "globe",
    order = 12
)]
pub struct PlanarReflection {
    /// 局部平面方程 n · p + d = 0，前三项是单位法线
    #[falx(label = "局部平面")]
    pub plane: [f32; 4],
}

impl PlanarReflection {
    pub fn validate(&self) -> crate::foundation::Result<()> {
        let [x, y, z, d] = self.plane;
        crate::foundation::ensure(
            d.is_finite() && (x * x + y * y + z * z - 1.0).abs() < 0.001,
            "reflection plane needs a unit normal and a finite offset",
        )
    }
}

/// 场景实时光源（支持方向光、点光源、聚光灯与矩形面光源）
#[derive(FalxComponent, Clone, Copy, Debug, Serialize, Deserialize, PartialEq)]
#[falx(component = crate::scene::Light,
    wrapped,
    validate_binding = crate::scene::components::volume_bindings::validate_light,
    default_sample_mode = crate::scene::components::volume_bindings::light_default_sample_mode,
    key = "falx.light",
    column(check = LightSpec::valid_column),
    addable,
    label = "Light",
    category = "灯光与环境",
    icon = "light",
    order = 20
)]
pub struct LightSpec {
    /// 切换光源发射几何形态与衰减模型
    #[falx(
        label = "光源类型",
        group = "基础发射",
        group_order = 10,
        order = 10,
        widget = "segmented",
        choices = "directional,point,spot,rect"
    )]
    pub kind: LightKind,
    /// 线性 RGB 光源辐射色温颜色
    #[falx(
        label = "光照颜色",
        group = "基础发射",
        group_order = 10,
        order = 20,
        color
    )]
    #[serde(default = "default_light_color")]
    #[falx(target = crate::volume::LinearColor, semantic = "linear_rgb", operations = crate::binding::NUMERIC)]
    pub color: [f32; 3],
    /// 光源辐射强度倍率，支持拖动标签或数值框连续调节
    #[falx(
        label = "光照强度",
        group = "基础发射",
        group_order = 10,
        order = 30,
        widget = "drag",
        min = 0.0,
        speed = 0.1
    )]
    #[serde(default = "default_light_intensity")]
    #[falx(target, semantic = "intensity", operations = crate::binding::NUMERIC)]
    pub intensity: f32,
    /// 局部光源的最大有效光照距离，超出该半径平滑归零
    #[falx(
        label = "影响范围",
        group = "几何与衰减",
        group_order = 20,
        order = 10,
        widget = "drag",
        min = 0.001,
        speed = 0.2,
        unit = "m",
        visible_if = "kind != directional"
    )]
    #[serde(default = "default_light_range")]
    pub range: f32,
    /// 聚光灯中心全亮区域的内锥半角（界面以角度 ° 编辑）
    #[falx(
        label = "内锥半角",
        group = "聚光锥角",
        group_order = 25,
        order = 10,
        widget = "angle",
        min = 0.0,
        max = 1.5707964,
        unit = "°",
        visible_if = "kind == spot"
    )]
    #[serde(default = "default_inner_cone")]
    pub inner_cone: f32,
    /// 聚光灯光束衰减至零的外锥半角，始终大于等于内锥半角
    #[falx(
        label = "外锥半角",
        group = "聚光锥角",
        group_order = 25,
        order = 20,
        widget = "angle",
        min = 0.0,
        max = 1.5707964,
        unit = "°",
        visible_if = "kind == spot"
    )]
    #[serde(default = "default_outer_cone")]
    pub outer_cone: f32,
    /// 是否为该光源生成实时阴影贴图（矩形面光源暂不支持阴影）
    #[falx(
        label = "投射阴影",
        group = "阴影与烘焙",
        group_order = 30,
        order = 10,
        visible_if = "kind != rect"
    )]
    #[serde(default = "default_true")]
    pub cast_shadow: bool,
    /// 阴影深度偏移，用于消除表面自阴影摩尔纹（Shadow Acne）
    #[falx(
        label = "阴影偏移",
        group = "阴影与烘焙",
        group_order = 30,
        order = 20,
        widget = "drag",
        min = 0.0,
        step = 0.0005,
        speed = 0.0002,
        visible_if = "cast_shadow && kind != rect"
    )]
    #[serde(default = "default_shadow_bias")]
    pub shadow_bias: f32,
    /// 方向光对应太阳角直径，矩形光对应边缘柔化距离，点/聚光对应球形光源半径
    #[falx(
        label = "光源尺寸",
        group = "几何与衰减",
        group_order = 20,
        order = 20,
        widget = "drag",
        min = 0.0,
        speed = 0.01,
        unit = "m"
    )]
    #[serde(default)]
    pub source_radius: f32,
    /// 矩形面光源的宽与高（单位：米）
    #[falx(
        label = "矩形尺寸",
        group = "几何与衰减",
        group_order = 20,
        order = 15,
        unit = "m",
        visible_if = "kind == rect"
    )]
    #[serde(default = "default_rect_size")]
    pub rect_size: [f32; 2],
    /// 有有效静态光照贴图时抑制该比例的实时漫反射，避免与烘焙光重复累加
    #[falx(
        label = "已烘焙漫反射",
        group = "阴影与烘焙",
        group_order = 30,
        order = 30,
        widget = "slider",
        min = 0.0,
        max = 1.0,
        step = 0.01
    )]
    #[serde(default)]
    pub baked_diffuse: f32,
    /// 局部光源随时间轻微明暗闪烁的幅度（适合火光、烛光等氛围灯）
    #[falx(
        label = "闪烁幅度",
        group = "动态效果",
        group_order = 40,
        order = 10,
        widget = "slider",
        min = 0.0,
        max = 1.0,
        step = 0.01,
        visible_if = "kind != directional"
    )]
    #[serde(default)]
    pub flicker: f32,
}

fn default_rect_size() -> [f32; 2] {
    [1., 1.]
}
fn default_light_color() -> [f32; 3] {
    [1.0, 0.96, 0.9]
}
fn default_light_intensity() -> f32 {
    3.0
}
fn default_light_range() -> f32 {
    20.0
}
fn default_inner_cone() -> f32 {
    0.4
}
fn default_outer_cone() -> f32 {
    0.6
}
fn default_shadow_bias() -> f32 {
    0.002
}

/// 透视相机视角、裁剪面与基础曝光参数
#[derive(FalxComponent, Clone, Debug, Serialize, Deserialize, PartialEq)]
#[falx(component = crate::scene::Camera,
    key = "falx.camera",
    column(check = CameraSpec::valid_column),
    addable,
    label = "Camera",
    category = "相机",
    icon = "camera",
    order = 30
)]
pub struct CameraSpec {
    /// 世界空间相机观察原点
    #[falx(
        label = "眼位",
        group = "观察姿态",
        group_order = 10,
        order = 10,
        speed = 0.1,
        unit = "m"
    )]
    pub eye: [f32; 3],
    /// 世界空间相机注视目标点，需与眼位保持非零距离
    #[falx(
        label = "目标点",
        group = "观察姿态",
        group_order = 10,
        order = 20,
        speed = 0.1,
        unit = "m"
    )]
    pub look_at: [f32; 3],
    /// 垂直视场角（界面以角度 ° 编辑）
    #[falx(
        label = "垂直视野",
        group = "镜头参数",
        group_order = 20,
        order = 10,
        widget = "angle",
        min = 0.05,
        max = 3.0,
        unit = "°"
    )]
    #[serde(default = "default_fov")]
    pub fov_y: f32,
    /// 最近可见距离，须严格小于远裁剪面
    #[falx(
        label = "近裁剪面",
        group = "镜头参数",
        group_order = 20,
        order = 20,
        widget = "drag",
        min = 0.0001,
        speed = 0.01,
        unit = "m"
    )]
    #[serde(default = "default_near")]
    pub near: f32,
    /// 最远可见距离，须严格大于近裁剪面
    #[falx(
        label = "远裁剪面",
        group = "镜头参数",
        group_order = 20,
        order = 30,
        widget = "drag",
        min = 0.001,
        speed = 0.5,
        unit = "m"
    )]
    #[serde(default = "default_far")]
    pub far: f32,
    /// 指定当前相机为场景默认主相机（同一场景仅保留一个主相机）
    #[falx(label = "主相机", group = "基础", group_order = 5, order = 10)]
    #[serde(default = "default_true")]
    pub is_main: bool,
    /// 相机线性曝光乘数（大于 0）
    #[falx(
        label = "曝光",
        group = "镜头参数",
        group_order = 20,
        order = 40,
        widget = "drag",
        min = 0.0001,
        speed = 0.05
    )]
    #[serde(default = "default_one")]
    pub exposure: f32,
}

fn default_fov() -> f32 {
    std::f32::consts::FRAC_PI_4
}
fn default_near() -> f32 {
    0.1
}
fn default_far() -> f32 {
    200.0
}

/// 控制天空盒 HDRI/IBL 环境照明、基础环境光与局部盒式反射探针
#[derive(FalxComponent, Clone, Copy, Debug, Serialize, Deserialize, PartialEq)]
#[falx(component = crate::scene::Environment,
    validate_binding = crate::scene::components::volume_bindings::validate_environment,
    key = "falx.environment",
    addable,
    label = "Environment & IBL",
    category = "灯光与环境",
    icon = "globe",
    order = 40
)]
pub struct EnvironmentSpec {
    /// 场景天空与基于图像光照（IBL）引用的 HDRI 资产，留空则仅使用纯色环境光
    #[serde(default)]
    #[falx(
        kind = "asset:Ibl",
        label = "HDRI / IBL",
        group = "天空与 IBL",
        group_order = 10,
        order = 10,
        nullable
    )]
    pub ibl: Option<AssetUid>,
    /// 背景天空盒可见亮度缩放倍率
    #[serde(default = "default_one")]
    #[falx(
        label = "天空盒亮度",
        group = "天空与 IBL",
        group_order = 10,
        order = 30,
        widget = "drag",
        min = 0.0,
        speed = 0.05
    )]
    #[falx(target, semantic = "intensity", operations = crate::binding::NUMERIC)]
    pub skybox_intensity: f32,
    /// IBL 漫反射与镜面环境光照强度倍率
    #[serde(default = "default_one")]
    #[falx(
        label = "IBL 强度",
        group = "天空与 IBL",
        group_order = 10,
        order = 20,
        widget = "drag",
        min = 0.0,
        speed = 0.05
    )]
    #[falx(target, semantic = "intensity", operations = crate::binding::NUMERIC)]
    pub ibl_intensity: f32,
    /// 无 IBL 或室外回退时使用的基础环境光颜色
    #[serde(default = "default_ambient_color")]
    #[falx(
        label = "环境光颜色",
        group = "基础环境光",
        group_order = 20,
        order = 10,
        color
    )]
    #[falx(target = crate::volume::LinearColor, semantic = "linear_rgb", operations = crate::binding::NUMERIC)]
    pub ambient_color: [f32; 3],
    /// 基础环境光强度系数
    #[serde(default = "default_ambient_intensity")]
    #[falx(
        label = "环境光强度",
        group = "基础环境光",
        group_order = 20,
        order = 20,
        widget = "drag",
        min = 0.0,
        speed = 0.05
    )]
    #[falx(target, semantic = "intensity", operations = crate::binding::NUMERIC)]
    pub ambient_intensity: f32,
    /// 使用室内世界坐标包围盒校正 HDR 反射视差，室外背景改用环境色
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[falx(
        label = "局部反射探针",
        group = "反射探针",
        group_order = 30,
        order = 10,
        nullable
    )]
    pub probe: Option<ReflectionProbe>,
}

fn default_ambient_color() -> [f32; 3] {
    [0.15, 0.18, 0.24]
}
fn default_ambient_intensity() -> f32 {
    0.25
}

/// 在跟随实体变换的盒子内衰减烘焙漫反射，保留实时光、镜面和环境光回退。
#[derive(Component, FalxComponent, Clone, Copy, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default)]
#[falx(
    key = "falx.baked_light_occluder",
    column(check = BakedLightOccluder::valid_column),
    addable,
    label = "烘焙光遮挡",
    category = "灯光与环境",
    icon = "cube",
    order = 45
)]
pub struct BakedLightOccluder {
    /// 以实体原点为中心，沿局部 X、Y、Z 轴量取的半长。
    #[falx(label = "半长", order = 10, speed = 0.01, unit = "m")]
    pub half_extents: [f32; 3],
    /// 从三个负轴面向盒内的过渡距离。零表示硬边。
    #[falx(label = "负轴面羽化", order = 20, speed = 0.01, unit = "m")]
    pub feather_min: [f32; 3],
    /// 从三个正轴面向盒内的过渡距离。两侧羽化重叠时相乘。
    #[falx(label = "正轴面羽化", order = 30, speed = 0.01, unit = "m")]
    pub feather_max: [f32; 3],
    /// 运行时可动画的总遮挡量。零关闭区域，一使用设定的衰减比例。
    #[falx(
        label = "遮挡权重",
        order = 40,
        widget = "slider",
        min = 0.0,
        max = 1.0,
        step = 0.01
    )]
    pub weight: f32,
    /// 从静态物体的线性灯图照度中减去的比例。
    #[falx(
        label = "灯图衰减",
        order = 50,
        widget = "slider",
        min = 0.0,
        max = 1.0,
        step = 0.01
    )]
    pub lightmap_strength: f32,
    /// 从辐照度体的正面和背面照度中减去的比例，不改变探针置信度。
    #[falx(
        label = "辐照度体衰减",
        order = 60,
        widget = "slider",
        min = 0.0,
        max = 1.0,
        step = 0.01
    )]
    pub irradiance_strength: f32,
    /// 每个视图最多启用四个可见区域，数值大的优先。重叠区域的剩余光照比例相乘。
    #[falx(label = "优先级", order = 70, step = 1)]
    pub priority: i32,
}

impl Default for BakedLightOccluder {
    fn default() -> Self {
        Self {
            half_extents: [1.; 3],
            feather_min: [0.1; 3],
            feather_max: [0.1; 3],
            weight: 1.,
            lightmap_strength: 1.,
            irradiance_strength: 0.,
            priority: 0,
        }
    }
}

impl BakedLightOccluder {
    pub(crate) fn valid_shape(&self) -> bool {
        self.half_extents.iter().all(|&v| v.is_finite() && v > 0.)
            && self
                .feather_min
                .iter()
                .chain(&self.feather_max)
                .all(|&v| v.is_finite() && v >= 0.)
    }
}

/// 播放绑定在实体上的关键帧或骨骼动画片段
#[derive(Component, FalxComponent, Clone, Copy, Debug, Serialize, Deserialize, PartialEq)]
#[falx(
    key = "falx.animator",
    addable,
    label = "Animator",
    category = "动画",
    icon = "film",
    order = 50
)]
pub struct TransformAnimator {
    /// 要播放的动画片段资产（AnimationClip）
    #[falx(
        kind = "asset:AnimationClip",
        label = "动画片段",
        group = "播放控制",
        group_order = 10,
        order = 10
    )]
    #[serde(with = "super::persistence::clip_uid")]
    pub clip: crate::scene::AssetHandle<crate::fileloader::cooked::AnimationClipAsset>,
    #[falx(transient)]
    pub time: f32,
    /// 动画播放速率倍率（负数倒放，0 暂停）
    #[serde(default = "default_one")]
    #[falx(
        label = "播放速率",
        group = "播放控制",
        group_order = 10,
        order = 20,
        widget = "slider",
        min = -4.0,
        max = 4.0,
        step = 0.05,
        unit = "×"
    )]
    pub speed: f32,
    /// 启动或运行时是否自动推进动画时间
    #[serde(default = "default_true")]
    #[falx(label = "正在播放", group = "播放控制", group_order = 10, order = 30)]
    pub playing: bool,
    /// 到达结尾时是否从头循环播放
    #[serde(default = "default_true")]
    #[falx(label = "循环播放", group = "播放控制", group_order = 10, order = 40)]
    pub looping: bool,
}

/// Cook-time animation fields for building a Record without an AssetStore.
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq)]
pub struct AnimatorSpec {
    pub clip: AssetUid,
    #[serde(default = "default_one")]
    pub speed: f32,
    #[serde(default = "default_true")]
    pub playing: bool,
    #[serde(default = "default_true")]
    pub looping: bool,
}

/// Single entry inside a camera/view `PostProcessStack` referencing a `domain(post_process)` material.
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct PostProcessStackEntry {
    pub material: AssetUid,
    #[serde(default = "default_one")]
    pub weight: f32,
    #[serde(default = "default_true")]
    pub enabled: bool,
}

impl Default for PostProcessStackEntry {
    fn default() -> Self {
        Self {
            material: AssetUid::NIL,
            weight: 1.0,
            enabled: true,
        }
    }
}

/// 挂载在相机或视图实体上的自定义后处理材质栈（按 `post_order` 与栈序链式执行）
#[derive(Component, FalxComponent, Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[falx(
    key = "falx.post_process_stack",
    column_with = super::columns::owned::<Self>(),
    addable,
    label = "自定义后处理栈",
    category = "渲染",
    icon = "sparkles",
    order = 45
)]
#[serde(default, deny_unknown_fields)]
pub struct PostProcessStack {
    #[serde(default)]
    pub entries: Vec<PostProcessStackEntry>,
}

impl PostProcessStack {
    pub fn validate(&self) -> crate::foundation::Result<()> {
        for (i, entry) in self.entries.iter().enumerate() {
            crate::foundation::ensure(
                entry.weight.is_finite() && entry.weight >= 0.0,
                &format!(
                    "post_process_stack entry #{i} weight must be finite and nonnegative"
                ),
            )?;
        }
        Ok(())
    }
}

/// 逐实体自定义着色器参数（固定 32 B = `Object.custom_data[2]`），不破坏材质合批；
/// 仅挂载在需要的实体上，未挂载实体在场景与 v8 Cell 中 0 字节开销。
#[repr(C)]
#[derive(FalxComponent, Clone, Copy, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(default, deny_unknown_fields)]
#[falx(
    component = crate::scene::RenderCustomData,
    key = "falx.render_custom_data",
    column(check = RenderCustomDataSpec::valid),
    addable,
    label = "材质自定义数据",
    category = "渲染",
    icon = "sliders",
    order = 18
)]
pub struct RenderCustomDataSpec {
    /// 槽位 0（映射到 `Object.custom_data[0]`，`vec4<f32>`）
    #[serde(default)]
    #[falx(label = "Slot 0", order = 10, speed = 0.02)]
    pub slot0: [f32; 4],
    /// 槽位 1（映射到 `Object.custom_data[1]`，`vec4<f32>`）
    #[serde(default)]
    #[falx(label = "Slot 1", order = 20, speed = 0.02)]
    pub slot1: [f32; 4],
}

const _: () = assert!(std::mem::size_of::<RenderCustomDataSpec>() == 32);

impl RenderCustomDataSpec {
    pub fn valid(&self) -> bool {
        self.slot0.iter().all(|v| v.is_finite()) && self.slot1.iter().all(|v| v.is_finite())
    }

    pub fn validate(&self) -> crate::foundation::Result<()> {
        crate::foundation::ensure(
            self.valid(),
            "render_custom_data slots must contain only finite f32 values",
        )
    }
}
