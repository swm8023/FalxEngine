use super::{
    Component,
    document::{FalxComponent, Registry},
};
use crate::fileloader::{
    cooked::{
        LightKind, Lightmap, ReflectionProbe, UiBorderDef, UiImageDef, UiOutlineDef, UiStyleDef,
        UiTextDef, UiWidgetDef,
    },
    uid::AssetUid,
    world_streaming::LodMetric,
};
use crate::foundation::{Result as FalxResult, ensure};
use crate::scene::lifecycle::AssetLoadMode;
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
#[derive(Component, FalxComponent, Clone, Debug, Serialize, Deserialize, PartialEq)]
#[falx(key = "falx.name")]
pub struct DisplayName {
    pub value: String,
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
#[derive(Component, FalxComponent, Clone, Debug, Serialize, Deserialize, PartialEq)]
#[falx(key = "falx.transform", label = "Transform", category = "核心", icon = "move", order = 0)]
pub struct Pose {
    /// 局部空间平移坐标 (X, Y, Z)
    #[serde(default)]
    #[falx(label = "位置", order = 10, speed = 0.1, unit = "m")]
    pub translation: [f32; 3],
    /// 局部空间欧拉角旋转（界面以角度 ° 显示）
    #[serde(default)]
    #[falx(label = "旋转", order = 20, widget = "angle", speed = 1.0, unit = "°")]
    pub rotation: [f32; 3],
    /// 局部空间各轴缩放倍数，支持等比锁定
    #[serde(default = "default_scale")]
    #[falx(label = "缩放", order = 30, speed = 0.05)]
    pub scale: [f32; 3],
}
/// 控制实体在场景中的渲染可见性
#[derive(Component, FalxComponent, Clone, Debug, Serialize, Deserialize, PartialEq)]
#[falx(key = "falx.visibility", label = "可见性", category = "核心", icon = "eye", order = 5)]
pub struct Visible {
    /// 关闭后实体及其子树不再参与场景绘制
    #[serde(default = "default_true")]
    #[falx(label = "显示实体")]
    pub value: bool,
}
/// 标记仅在编辑器中保留的辅助实体，Play 与导出构建时自动剔除及其子树
#[derive(Component, FalxComponent, Clone, Debug, Serialize, Deserialize, PartialEq)]
#[falx(key = "falx.editor_only", addable, label = "仅编辑器", category = "工具", icon = "eyeOff", order = 90)]
pub struct EditorOnly {}
/// 在当前实体挂载一份屏幕空间 ECS-UI 文档（.ui.toml）
#[derive(Component, FalxComponent, Clone, Debug, Serialize, Deserialize, PartialEq)]
#[falx(key = "falx.ui_document", addable, label = "UiDocument", category = "脚本与界面", icon = "layout", order = 60)]
pub struct UiDocument {
    /// 指向要加载的 .ui.toml 布局资产
    #[falx(kind = "asset:UiLayout", label = "UI 布局资产", group = "界面", order = 10)]
    pub asset: AssetUid,
}
/// 为实体挂载一个或多个 Rust Gameplay 行为脚本及其参数覆盖
#[derive(Component, FalxComponent, Clone, Debug, Serialize, Deserialize, PartialEq)]
#[falx(key = "falx.behaviors", addable, label = "Rust 行为", category = "脚本与界面", icon = "code", order = 70)]
pub struct Behaviors {
    #[serde(default)]
    pub bindings: Vec<Binding>,
}
#[derive(Component, FalxComponent, Clone, Debug, Serialize, Deserialize, PartialEq)]
#[falx(key = "falx.layout")]
pub struct Layout {
    #[serde(default)]
    pub value: UiStyleDef,
}
#[derive(Component, FalxComponent, Clone, Debug, Serialize, Deserialize, PartialEq)]
#[falx(key = "falx.widget")]
pub struct Widget {
    pub value: UiWidgetDef,
}
#[derive(Component, FalxComponent, Clone, Debug, Serialize, Deserialize, PartialEq)]
#[falx(key = "falx.text")]
pub struct Text {
    pub value: UiTextDef,
}
#[derive(Component, FalxComponent, Clone, Debug, Serialize, Deserialize, PartialEq)]
#[falx(key = "falx.border")]
pub struct Border {
    #[serde(default)]
    pub value: UiBorderDef,
}
#[derive(Component, FalxComponent, Clone, Debug, Serialize, Deserialize, PartialEq)]
#[falx(key = "falx.outline")]
pub struct Outline {
    #[serde(default)]
    pub value: UiOutlineDef,
}
#[derive(Component, FalxComponent, Clone, Debug, Serialize, Deserialize, PartialEq)]
#[falx(key = "falx.background")]
pub struct Background {
    pub value: [f32; 4],
}
#[derive(Component, FalxComponent, Clone, Debug, Serialize, Deserialize, PartialEq)]
#[falx(key = "falx.image")]
pub struct Image {
    pub value: UiImageDef,
}
#[derive(Component, FalxComponent, Clone, Debug, Serialize, Deserialize, PartialEq)]
#[falx(key = "falx.stacking")]
pub struct Stacking {
    #[serde(default)]
    pub z_index: i32,
    #[serde(default)]
    pub global_z_index: Option<i32>,
}
/// 绑定 3D 网格与多材质槽位，控制阴影、光照贴图、平面反射与渲染分层
#[derive(Component, FalxComponent, Clone, Debug, Serialize, Deserialize, PartialEq)]
#[falx(key = "falx.mesh_renderer", addable, label = "MeshRenderer", category = "渲染", icon = "cube", order = 10)]
pub struct MeshRendererSpec {
    /// 实体绘制所引用的网格资产，可点击定位或从资源浏览器拖入替换
    #[falx(kind = "asset:Mesh", label = "网格资产", group = "网格与材质", group_order = 10, order = 10)]
    pub mesh: AssetUid,
    /// 按子网格槽位覆写模型默认材质，独立材质可就地展开实时微调
    #[serde(default, with = "material_slots")]
    #[falx(kind = "asset:Material", label = "材质槽位", group = "网格与材质", group_order = 10, order = 20)]
    pub materials: Vec<Option<AssetUid>>,
    /// 开启后该网格会写入阴影贴图并向其他表面投射阴影
    #[serde(default = "default_true")]
    #[falx(label = "投射阴影", group = "阴影与光照", group_order = 20, order = 10)]
    pub cast_shadow: bool,
    /// 开启后该网格表面接收来自方向光与其他光源的实时阴影
    #[serde(default = "default_true")]
    #[falx(label = "接收阴影", group = "阴影与光照", group_order = 20, order = 20)]
    pub receive_shadow: bool,
    /// 静态烘焙光照图（UV1）；移动、旋转或缩放后临时回退实时环境光，恢复烘焙姿态自动重启用
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[falx(kind = "asset:Texture", label = "静态光照图", group = "阴影与光照", group_order = 20, order = 30, read_only)]
    pub lightmap: Option<Lightmap>,
    /// 在指定局部平面上绘制实时镜面反射，表面越粗糙倒影越模糊
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[falx(label = "平面反射", group = "反射与分层", group_order = 30, order = 10, nullable)]
    pub reflection_plane: Option<[f32; 4]>,
    /// 控制该网格参与哪些渲染层掩码过滤（默认启用第 0 层）
    #[serde(
        default = "default_render_layer_mask",
        skip_serializing_if = "is_default_render_layer_mask"
    )]
    #[falx(
        label = "渲染层掩码",
        group = "反射与分层",
        group_order = 30,
        order = 20,
        widget = "bitflags",
        flags = "默认层,角色,场景道具,特效,透明,UI,反射专用,调试"
    )]
    pub render_layer_mask: u32,
}

// Empty slots still occupy an index. TOML has no null literal, and an empty
// string is never a valid asset UID.
mod material_slots {
    use super::*;
    pub fn serialize<S: serde::Serializer>(
        slots: &[Option<AssetUid>],
        serializer: S,
    ) -> Result<S::Ok, S::Error> {
        serializer.collect_seq(
            slots
                .iter()
                .map(|id| id.map(|uid| uid.to_canonical()).unwrap_or_default()),
        )
    }
    pub fn deserialize<'de, D: serde::Deserializer<'de>>(
        deserializer: D,
    ) -> Result<Vec<Option<AssetUid>>, D::Error> {
        Vec::<Option<String>>::deserialize(deserializer)?
            .into_iter()
            .map(|s| {
                s.filter(|id| !id.is_empty())
                    .map(|id| AssetUid::parse(&id).map_err(serde::de::Error::custom))
                    .transpose()
            })
            .collect()
    }
}

fn default_render_layer_mask() -> u32 {
    crate::fileloader::cooked::DEFAULT_RENDER_LAYER_MASK
}

fn is_default_render_layer_mask(mask: &u32) -> bool {
    *mask == crate::fileloader::cooked::DEFAULT_RENDER_LAYER_MASK
}

/// 场景实时光源（支持方向光、点光源、聚光灯与矩形面光源）
#[derive(Component, FalxComponent, Clone, Copy, Debug, Serialize, Deserialize, PartialEq)]
#[falx(key = "falx.light", addable, label = "Light", category = "灯光与环境", icon = "light", order = 20)]
pub struct LightSpec {
    /// 切换光源发射几何形态与衰减模型
    #[falx(label = "光源类型", group = "基础发射", group_order = 10, order = 10, widget = "segmented", choices = "directional,point,spot,rect")]
    pub kind: LightKind,
    /// 线性 RGB 光源辐射色温颜色
    #[falx(label = "光照颜色", group = "基础发射", group_order = 10, order = 20, color)]
    #[serde(default = "default_light_color")]
    pub color: [f32; 3],
    /// 光源辐射强度倍率，支持拖动标签或数值框连续调节
    #[falx(label = "光照强度", group = "基础发射", group_order = 10, order = 30, widget = "drag", min = 0.0, speed = 0.1)]
    #[serde(default = "default_light_intensity")]
    pub intensity: f32,
    /// 局部光源的最大有效光照距离，超出该半径平滑归零
    #[falx(label = "影响范围", group = "几何与衰减", group_order = 20, order = 10, widget = "drag", min = 0.001, speed = 0.2, unit = "m", visible_if = "kind != directional")]
    #[serde(default = "default_light_range")]
    pub range: f32,
    /// 聚光灯中心全亮区域的内锥半角（界面以角度 ° 编辑）
    #[falx(label = "内锥半角", group = "聚光锥角", group_order = 25, order = 10, widget = "angle", min = 0.0, max = 1.5707964, unit = "°", visible_if = "kind == spot")]
    #[serde(default = "default_inner_cone")]
    pub inner_cone: f32,
    /// 聚光灯光束衰减至零的外锥半角，始终大于等于内锥半角
    #[falx(label = "外锥半角", group = "聚光锥角", group_order = 25, order = 20, widget = "angle", min = 0.0, max = 1.5707964, unit = "°", visible_if = "kind == spot")]
    #[serde(default = "default_outer_cone")]
    pub outer_cone: f32,
    /// 是否为该光源生成实时阴影贴图（矩形面光源暂不支持阴影）
    #[falx(label = "投射阴影", group = "阴影与烘焙", group_order = 30, order = 10, visible_if = "kind != rect")]
    #[serde(default = "default_true")]
    pub cast_shadow: bool,
    /// 阴影深度偏移，用于消除表面自阴影摩尔纹（Shadow Acne）
    #[falx(label = "阴影偏移", group = "阴影与烘焙", group_order = 30, order = 20, widget = "drag", min = 0.0, step = 0.0005, speed = 0.0002, visible_if = "cast_shadow && kind != rect")]
    #[serde(default = "default_shadow_bias")]
    pub shadow_bias: f32,
    /// 方向光对应太阳角直径，矩形光对应边缘柔化距离，点/聚光对应球形光源半径
    #[falx(label = "光源尺寸", group = "几何与衰减", group_order = 20, order = 20, widget = "drag", min = 0.0, speed = 0.01, unit = "m")]
    #[serde(default)]
    pub source_radius: f32,
    /// 矩形面光源的宽与高（单位：米）
    #[falx(label = "矩形尺寸", group = "几何与衰减", group_order = 20, order = 15, unit = "m", visible_if = "kind == rect")]
    #[serde(default = "default_rect_size")]
    pub rect_size: [f32; 2],
    /// 有有效静态光照贴图时抑制该比例的实时漫反射，避免与烘焙光重复累加
    #[falx(label = "已烘焙漫反射", group = "阴影与烘焙", group_order = 30, order = 30, widget = "slider", min = 0.0, max = 1.0, step = 0.01)]
    #[serde(default)]
    pub baked_diffuse: f32,
    /// 局部光源随时间轻微明暗闪烁的幅度（适合火光、烛光等氛围灯）
    #[falx(label = "闪烁幅度", group = "动态效果", group_order = 40, order = 10, widget = "slider", min = 0.0, max = 1.0, step = 0.01, visible_if = "kind != directional")]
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
#[derive(Component, FalxComponent, Clone, Debug, Serialize, Deserialize, PartialEq)]
#[falx(key = "falx.camera", addable, label = "Camera", category = "相机", icon = "camera", order = 30)]
pub struct CameraSpec {
    /// 世界空间相机观察原点
    #[falx(label = "眼位", group = "观察姿态", group_order = 10, order = 10, speed = 0.1, unit = "m")]
    pub eye: [f32; 3],
    /// 世界空间相机注视目标点，需与眼位保持非零距离
    #[falx(label = "目标点", group = "观察姿态", group_order = 10, order = 20, speed = 0.1, unit = "m")]
    pub look_at: [f32; 3],
    /// 垂直视场角（界面以角度 ° 编辑）
    #[falx(label = "垂直视野", group = "镜头参数", group_order = 20, order = 10, widget = "angle", min = 0.05, max = 3.0, unit = "°")]
    #[serde(default = "default_fov")]
    pub fov_y: f32,
    /// 最近可见距离，须严格小于远裁剪面
    #[falx(label = "近裁剪面", group = "镜头参数", group_order = 20, order = 20, widget = "drag", min = 0.0001, speed = 0.01, unit = "m")]
    #[serde(default = "default_near")]
    pub near: f32,
    /// 最远可见距离，须严格大于近裁剪面
    #[falx(label = "远裁剪面", group = "镜头参数", group_order = 20, order = 30, widget = "drag", min = 0.001, speed = 0.5, unit = "m")]
    #[serde(default = "default_far")]
    pub far: f32,
    /// 指定当前相机为场景默认主相机（同一场景仅保留一个主相机）
    #[falx(label = "主相机", group = "基础", group_order = 5, order = 10)]
    #[serde(default = "default_true")]
    pub is_main: bool,
    /// 相机线性曝光乘数（大于 0）
    #[falx(label = "曝光", group = "镜头参数", group_order = 20, order = 40, widget = "drag", min = 0.0001, speed = 0.05)]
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
#[derive(Component, FalxComponent, Clone, Copy, Debug, Serialize, Deserialize, PartialEq)]
#[falx(key = "falx.environment", addable, label = "Environment & IBL", category = "灯光与环境", icon = "globe", order = 40)]
pub struct EnvironmentSpec {
    /// 场景天空与基于图像光照（IBL）引用的 HDRI 资产，留空则仅使用纯色环境光
    #[serde(default)]
    #[falx(kind = "asset:Ibl", label = "HDRI / IBL", group = "天空与 IBL", group_order = 10, order = 10, nullable)]
    pub ibl: Option<AssetUid>,
    /// 背景天空盒可见亮度缩放倍率
    #[serde(default = "default_one")]
    #[falx(label = "天空盒亮度", group = "天空与 IBL", group_order = 10, order = 30, widget = "drag", min = 0.0, speed = 0.05)]
    pub skybox_intensity: f32,
    /// IBL 漫反射与镜面环境光照强度倍率
    #[serde(default = "default_one")]
    #[falx(label = "IBL 强度", group = "天空与 IBL", group_order = 10, order = 20, widget = "drag", min = 0.0, speed = 0.05)]
    pub ibl_intensity: f32,
    /// 无 IBL 或室外回退时使用的基础环境光颜色
    #[serde(default = "default_ambient_color")]
    #[falx(label = "环境光颜色", group = "基础环境光", group_order = 20, order = 10, color)]
    pub ambient_color: [f32; 3],
    /// 基础环境光强度系数
    #[serde(default = "default_ambient_intensity")]
    #[falx(label = "环境光强度", group = "基础环境光", group_order = 20, order = 20, widget = "drag", min = 0.0, speed = 0.05)]
    pub ambient_intensity: f32,
    /// 使用室内世界坐标包围盒校正 HDR 反射视差，室外背景改用环境色
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[falx(label = "局部反射探针", group = "反射探针", group_order = 30, order = 10, nullable)]
    pub probe: Option<ReflectionProbe>,
}

fn default_ambient_color() -> [f32; 3] {
    [0.15, 0.18, 0.24]
}
fn default_ambient_intensity() -> f32 {
    0.25
}

/// 播放绑定在实体上的关键帧或骨骼动画片段
#[derive(Component, FalxComponent, Clone, Copy, Debug, Serialize, Deserialize, PartialEq)]
#[falx(key = "falx.animator", addable, label = "Animator", category = "动画", icon = "film", order = 50)]
pub struct AnimatorSpec {
    /// 要播放的动画片段资产（AnimationClip）
    #[falx(kind = "asset:AnimationClip", label = "动画片段", group = "播放控制", group_order = 10, order = 10)]
    pub clip: AssetUid,
    /// 动画播放速率倍率（负数倒放，0 暂停）
    #[serde(default = "default_one")]
    #[falx(label = "播放速率", group = "播放控制", group_order = 10, order = 20, widget = "slider", min = -4.0, max = 4.0, step = 0.05, unit = "×")]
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

fn default_sublevel_max_range() -> f32 {
    256.0
}
fn default_lod_max_range() -> f32 {
    256.0
}
fn default_proxy_max_range() -> f32 {
    1024.0
}
fn default_hysteresis_ratio() -> f32 {
    0.1
}
fn default_preload_margin_ratio() -> f32 {
    0.15
}

#[derive(Component, FalxComponent, Clone, Debug, Serialize, Deserialize, PartialEq)]
#[falx(key = "falx.sub_level", addable)]
pub struct SubLevelSpec {
    #[falx(kind = "asset:Scene", label = "子场景")]
    pub scene: AssetUid,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bounds_override: Option<([f32; 3], [f32; 3])>,
    #[serde(default = "default_sublevel_max_range")]
    #[falx(min = 1)]
    pub max_range: f32,
    #[serde(default)]
    pub data_layers: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[falx(kind = "asset:Mesh")]
    pub proxy_mesh: Option<AssetUid>,
    #[serde(default, with = "material_slots")]
    #[falx(kind = "asset:Material")]
    pub proxy_materials: Vec<Option<AssetUid>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[falx(kind = "asset:Scene")]
    pub proxy_scene: Option<AssetUid>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[falx(min = 1)]
    pub proxy_max_range: Option<f32>,
    #[serde(default = "default_true")]
    pub partition_buckets: bool,
}

impl SubLevelSpec {
    pub fn validate(&self) -> FalxResult<()> {
        ensure(!self.scene.is_nil(), "sub_level scene uid cannot be nil")?;
        ensure(
            self.max_range.is_finite() && self.max_range > 0.0,
            "sub_level max_range must be finite and > 0",
        )?;
        if let Some((min, max)) = self.bounds_override {
            ensure(
                min.into_iter().chain(max).all(f32::is_finite)
                    && (0..3).all(|i| min[i] <= max[i]),
                "sub_level bounds_override is invalid",
            )?;
        }
        if let Some(proxy_range) = self.proxy_max_range {
            ensure(
                proxy_range.is_finite() && proxy_range > 0.0,
                "sub_level proxy_max_range must be finite and > 0",
            )?;
        }
        Ok(())
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct LodLevelSpec {
    pub mesh: AssetUid,
    #[serde(default, with = "material_slots")]
    pub materials: Vec<Option<AssetUid>>,
    pub threshold: f32,
}

#[derive(Component, FalxComponent, Clone, Debug, Serialize, Deserialize, PartialEq)]
#[falx(key = "falx.lod_group", addable)]
pub struct LodGroupSpec {
    #[serde(default)]
    pub metric: LodMetric,
    #[serde(default = "default_lod_max_range")]
    #[falx(min = 1)]
    pub max_range: f32,
    #[serde(default = "default_hysteresis_ratio")]
    #[falx(min = 0, max = 1)]
    pub hysteresis_ratio: f32,
    #[serde(default = "default_preload_margin_ratio")]
    #[falx(min = 0, max = 2)]
    pub preload_margin_ratio: f32,
    #[serde(default)]
    pub levels: Vec<LodLevelSpec>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub replaces_group: Option<u32>,
    #[serde(default)]
    pub entry_lod: u8,
}

impl LodGroupSpec {
    pub fn validate(&self) -> FalxResult<()> {
        ensure(
            self.max_range.is_finite() && self.max_range > 0.0,
            "lod_group max_range must be finite and > 0",
        )?;
        ensure(
            self.hysteresis_ratio.is_finite() && (0.0..=1.0).contains(&self.hysteresis_ratio),
            "lod_group hysteresis_ratio must be in [0, 1]",
        )?;
        ensure(
            self.preload_margin_ratio.is_finite()
                && (0.0..=2.0).contains(&self.preload_margin_ratio),
            "lod_group preload_margin_ratio must be in [0, 2]",
        )?;
        if !self.levels.is_empty() {
            ensure(
                (self.entry_lod as usize) < self.levels.len(),
                "lod_group entry_lod out of range",
            )?;
            for level in &self.levels {
                ensure(!level.mesh.is_nil(), "lod_group level mesh cannot be nil")?;
                ensure(
                    level.threshold.is_finite() && level.threshold >= 0.0,
                    "lod_group level threshold must be finite and >= 0",
                )?;
            }
        }
        Ok(())
    }
}

#[derive(Component, FalxComponent, Clone, Debug, Serialize, Deserialize, PartialEq)]
#[falx(key = "falx.hlod_proxy", addable)]
pub struct HlodProxySpec {
    pub group_id: u32,
    pub own_bounds: ([f32; 3], f32),
    pub split_threshold: f32,
    #[serde(default = "default_proxy_max_range")]
    #[falx(min = 1)]
    pub max_range: f32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next_group_id: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next_bounds: Option<([f32; 3], f32)>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next_threshold: Option<f32>,
}

impl HlodProxySpec {
    pub fn validate(&self) -> FalxResult<()> {
        ensure(
            self.own_bounds.0.into_iter().all(f32::is_finite)
                && self.own_bounds.1.is_finite()
                && self.own_bounds.1 >= 0.0,
            "hlod_proxy own_bounds is invalid",
        )?;
        ensure(
            self.split_threshold.is_finite() && self.split_threshold >= 0.0,
            "hlod_proxy split_threshold must be finite and >= 0",
        )?;
        ensure(
            self.max_range.is_finite() && self.max_range > 0.0,
            "hlod_proxy max_range must be finite and > 0",
        )?;
        if let Some((center, radius)) = self.next_bounds {
            ensure(
                center.into_iter().all(f32::is_finite) && radius.is_finite() && radius >= 0.0,
                "hlod_proxy next_bounds is invalid",
            )?;
        }
        if let Some(t) = self.next_threshold {
            ensure(
                t.is_finite() && t >= 0.0,
                "hlod_proxy next_threshold must be finite and >= 0",
            )?;
        }
        ensure(
            self.next_group_id != Some(self.group_id),
            "hlod_proxy cannot chain to its own group_id",
        )?;
        Ok(())
    }
}

#[derive(Component, FalxComponent, Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[falx(key = "falx.data_layers", addable)]
pub struct DataLayersSpec {
    #[serde(default)]
    pub layers: Vec<String>,
}

#[derive(Component, FalxComponent, Clone, Copy, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[falx(key = "falx.load_mode", addable)]
pub struct LoadModeSpec {
    #[serde(default)]
    pub mode: AssetLoadMode,
}

pub(super) fn register(r: &mut Registry) -> crate::foundation::Result<()> {
    r.register::<DisplayName>()?;
    r.register::<Hierarchy>()?;
    r.register::<Pose>()?;
    r.register::<Visible>()?;
    r.register::<EditorOnly>()?;
    r.register::<UiDocument>()?;
    r.register::<Behaviors>()?;
    r.register::<Layout>()?;
    r.register::<Widget>()?;
    r.register::<Text>()?;
    r.register::<Border>()?;
    r.register::<Outline>()?;
    r.register::<Background>()?;
    r.register::<Image>()?;
    r.register::<Stacking>()?;
    r.register::<MeshRendererSpec>()?;
    r.register::<LightSpec>()?;
    r.register::<EnvironmentSpec>()?;
    r.register::<AnimatorSpec>()?;
    r.register::<CameraSpec>()?;
    r.register::<SubLevelSpec>()?;
    r.register::<LodGroupSpec>()?;
    r.register::<HlodProxySpec>()?;
    r.register::<DataLayersSpec>()?;
    r.register::<LoadModeSpec>()?;
    Ok(())
}
