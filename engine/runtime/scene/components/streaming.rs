//! Streaming, explicit hierarchy domain, level reference, and unified LOD/HLOD authoring components.

use crate::ecs::Component;
pub use crate::fileloader::world_format::{
    DataLayerDef, LodMetric, SpatialAxes, StreamingBucketConfig, WorldPartitionSettings,
};
use crate::fileloader::{ecs_asset::FalxComponent, uid::AssetUid};
use crate::foundation::{Result as FalxResult, ensure};
use crate::residency::AssetLoadMode;
use serde::{Deserialize, Serialize};

fn default_distance_scale() -> f32 {
    1.0
}
fn default_hysteresis_ratio() -> f32 {
    0.1
}
fn default_preload_margin_ratio() -> f32 {
    0.15
}

/// Only the threshold belongs in a serialized tier. Geometry lives on the model.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct LodLevelSpec {
    pub threshold: f32,
}

/// 统一 LOD / 多级 HLOD 组件：同时表达实体可视与分桶距离（lod_range）、
/// 可选单体多级模型（levels）以及任意多级 1→N HLOD 组关系（represents_group / parent_group）。
#[derive(Component, FalxComponent, Clone, Debug, Serialize, Deserialize, PartialEq)]
#[falx(
    key = "falx.lod",
    addable,
    label = "LOD / HLOD",
    category = "流送与 LOD",
    icon = "layers",
    order = 80
)]
pub struct LodSpec {
    /// 实体的最大可见与自动分桶距离（单位：米）
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[falx(
        label = "可视与分桶距离",
        group = "基础距离",
        group_order = 10,
        order = 10,
        min = 1.0,
        unit = "m"
    )]
    pub lod_range: Option<f32>,
    /// 缩放本实例的距离选档阈值，保留模型共享规则
    #[serde(default = "default_distance_scale")]
    #[falx(
        label = "距离倍率",
        group = "基础距离",
        group_order = 10,
        order = 15,
        min = 0.0
    )]
    pub distance_scale: f32,
    /// LOD / HLOD 切分阈值评估方式（世界距离或屏幕占比）
    #[serde(default)]
    #[falx(
        label = "评估度量",
        group = "基础距离",
        group_order = 10,
        order = 20,
        widget = "segmented",
        choices = "distance,screen_size"
    )]
    pub metric: LodMetric,
    /// 切回粗级时的滞回比例，用于抑制边界抖动闪烁
    #[serde(default = "default_hysteresis_ratio")]
    #[falx(
        label = "滞回比例",
        group = "基础距离",
        group_order = 10,
        order = 30,
        min = 0.0,
        max = 1.0
    )]
    pub hysteresis_ratio: f32,
    /// 预加载裕度比例，用于在切换阈值外提前流式预取并上传 GPU
    #[serde(default = "default_preload_margin_ratio")]
    #[falx(
        label = "预加载裕度",
        group = "基础距离",
        group_order = 10,
        order = 40,
        min = 0.0,
        max = 2.0
    )]
    pub preload_margin_ratio: f32,
    /// LOD 切换阈值（按从精细到粗糙顺序排列）
    #[serde(default)]
    #[falx(label = "档位阈值", group = "基础距离", group_order = 10, order = 50)]
    pub levels: Vec<LodLevelSpec>,
    /// 进入显示与原子切分时优先等待就绪的初始 LOD 档位索引
    #[serde(default)]
    #[falx(
        label = "入口档位",
        group = "基础距离",
        group_order = 10,
        order = 60,
        min = 0.0
    )]
    pub entry_lod: u8,
    /// 若该实体充当某组多级 HLOD 的粗级代表，填写所代表的组 ID
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[falx(
        label = "代表 HLOD 组",
        group = "多级 HLOD",
        group_order = 20,
        order = 10,
        nullable
    )]
    pub represents_group: Option<u32>,
    /// 若该实体归属于某个更粗一级 HLOD 组，填写父级组 ID（支持 HLOD0 -> HLOD1 多级链）
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[falx(
        label = "所属父级 HLOD 组",
        group = "多级 HLOD",
        group_order = 20,
        order = 20,
        nullable
    )]
    pub parent_group: Option<u32>,
    /// 当 represents_group 生效时，从当前粗级 HLOD 展开为子成员的切换阈值
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[falx(
        label = "切分阈值",
        group = "多级 HLOD",
        group_order = 20,
        order = 30,
        min = 0.0,
        nullable
    )]
    pub split_threshold: Option<f32>,
    /// 可选 HLOD 组评估包围球覆写（中心与半径），留空则按子成员或自身位置自动推导
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[falx(
        label = "包围球覆写",
        group = "多级 HLOD",
        group_order = 20,
        order = 40,
        nullable
    )]
    pub bounds_override: Option<([f32; 3], f32)>,
}

impl Default for LodSpec {
    fn default() -> Self {
        Self {
            lod_range: None,
            distance_scale: default_distance_scale(),
            metric: LodMetric::Distance,
            hysteresis_ratio: default_hysteresis_ratio(),
            preload_margin_ratio: default_preload_margin_ratio(),
            levels: Vec::new(),
            entry_lod: 0,
            represents_group: None,
            parent_group: None,
            split_threshold: None,
            bounds_override: None,
        }
    }
}

impl LodSpec {
    pub fn effective_range(&self, model: Option<f32>) -> f32 {
        self.lod_range.or(model).unwrap_or(128.)
    }

    pub fn validate(&self) -> FalxResult<()> {
        ensure(
            self.lod_range.is_none_or(|r| r.is_finite() && r > 0.0),
            "falx.lod lod_range must be finite and > 0",
        )?;
        ensure(
            self.distance_scale.is_finite() && self.distance_scale > 0.,
            "invalid LOD distance_scale",
        )?;
        ensure(
            self.hysteresis_ratio.is_finite() && (0.0..=1.0).contains(&self.hysteresis_ratio),
            "falx.lod hysteresis_ratio must be in [0, 1]",
        )?;
        ensure(
            self.preload_margin_ratio.is_finite()
                && (0.0..=2.0).contains(&self.preload_margin_ratio),
            "falx.lod preload_margin_ratio must be in [0, 2]",
        )?;
        if !self.levels.is_empty() {
            ensure(
                self.levels.len() <= u8::MAX as usize + 1
                    && (self.entry_lod as usize) < self.levels.len(),
                "falx.lod entry_lod out of range",
            )?;
            for level in &self.levels {
                ensure(
                    level.threshold.is_finite() && level.threshold >= 0.0,
                    "falx.lod level threshold must be finite and >= 0",
                )?;
            }
        }
        if let (Some(rep), Some(parent)) = (self.represents_group, self.parent_group) {
            ensure(
                rep != parent,
                "falx.lod cannot chain represents_group to itself as parent_group",
            )?;
        }
        if let Some(split) = self.split_threshold {
            ensure(
                split.is_finite() && split >= 0.0,
                "falx.lod split_threshold must be finite and >= 0",
            )?;
        }
        if let Some((center, radius)) = self.bounds_override {
            ensure(
                center.into_iter().all(f32::is_finite) && radius.is_finite() && radius >= 0.0,
                "falx.lod bounds_override is invalid",
            )?;
        }
        Ok(())
    }
}

/// 显式场景层级域模式，用于在 Hierarchy 中划分常驻域、自动分桶流送域与手动 CellBox。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CellBoxMode {
    /// 常驻域（Persistent Cell）：子树内所有实体默认进入 Cell 0 常驻加载
    Persistent,
    /// 自动空间分桶流送域（Streaming）：子树内所有实体按位置与 lod_range 自动划入距离桶 CellBox
    #[default]
    AutoPartition,
    /// 手动聚合盒（Manual CellBox）：将整棵子树显式聚为一个独立 CellBox
    Manual,
}

/// 显式场景域与通用 CellBox 组件：彻底替代隐式组件类型猜测。
#[derive(Component, FalxComponent, Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[falx(
    key = "falx.cell_box",
    column_with = super::columns::owned::<Self>(),
    addable,
    label = "CellBox",
    category = "流送与 LOD",
    icon = "box",
    order = 81
)]
pub struct CellBox {
    /// 该节点及其子树的分区域归属模式
    #[serde(default)]
    #[falx(
        label = "域模式",
        group = "分区域",
        group_order = 10,
        order = 10,
        widget = "segmented",
        choices = "persistent,auto_partition,manual"
    )]
    pub mode: CellBoxMode,
    /// 勾选后即使不在 Persistent 域中，也会作为强制常驻 CellBox 随世界启动加载
    #[serde(default)]
    #[falx(label = "强制常驻", group = "分区域", group_order = 10, order = 20)]
    pub always_loaded: bool,
    /// 向下继承至子树的 DataLayer 名称列表
    #[serde(default)]
    pub data_layers: Vec<String>,
    /// Manual 模式下的可选局部/世界包围盒覆写（min, max）
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[falx(
        label = "包围盒覆写",
        group = "手动盒范围",
        group_order = 20,
        order = 10,
        nullable
    )]
    pub bounds_override: Option<([f32; 3], [f32; 3])>,
    /// Manual 模式下的可选显式加载距离（单位：米）
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[falx(
        label = "加载距离",
        group = "手动盒范围",
        group_order = 20,
        order = 20,
        min = 0.0,
        unit = "m",
        nullable
    )]
    pub load_range: Option<f32>,
    /// Manual 模式下的可选显式卸载距离（单位：米，须 >= 加载距离）
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[falx(
        label = "卸载距离",
        group = "手动盒范围",
        group_order = 20,
        order = 30,
        min = 0.0,
        unit = "m",
        nullable
    )]
    pub unload_range: Option<f32>,
}

impl CellBox {
    pub fn validate(&self) -> FalxResult<()> {
        if let Some((min, max)) = self.bounds_override {
            ensure(
                min.into_iter().chain(max).all(f32::is_finite) && (0..3).all(|i| min[i] <= max[i]),
                "falx.cell_box bounds_override is invalid",
            )?;
        }
        if let Some(load) = self.load_range {
            ensure(
                load.is_finite() && load >= 0.0,
                "falx.cell_box load_range must be finite and >= 0",
            )?;
        }
        if let Some(unload) = self.unload_range {
            ensure(
                unload.is_finite() && unload >= 0.0,
                "falx.cell_box unload_range must be finite and >= 0",
            )?;
        }
        if let (Some(load), Some(unload)) = (self.load_range, self.unload_range) {
            ensure(
                unload >= load,
                "falx.cell_box unload_range must be >= load_range",
            )?;
        }
        Ok(())
    }
}

/// 放置一个外部场景。LevelSystem 根据宿主的 LoadMode、LOD 和数据层申请文件。
#[derive(Component, FalxComponent, Clone, Debug, Serialize, Deserialize, PartialEq)]
#[falx(
    key = "falx.level",
    addable,
    label = "Level",
    category = "流送与 LOD",
    icon = "map",
    order = 82
)]
pub struct Level {
    /// 引用的子关卡 `.scene.toml` 资产
    #[falx(
        kind = "asset:Scene",
        label = "子关卡场景",
        group = "逻辑子关卡",
        group_order = 10,
        order = 10
    )]
    pub scene: AssetUid,
    /// 此放置实例的数据层，任一激活即可。
    #[serde(default)]
    pub data_layers: Vec<String>,
}

impl Level {
    pub fn validate(&self) -> FalxResult<()> {
        ensure(!self.scene.is_nil(), "falx.level scene uid cannot be nil")?;
        Ok(())
    }
}

/// 标记实体归属的世界流送数据层（DataLayer）
#[derive(
    Component, FalxComponent, Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq,
)]
#[falx(
    key = "falx.data_layers",
    column_with = super::columns::owned::<Self>(),
    addable,
    label = "Data Layers",
    category = "流送与 LOD",
    icon = "layers",
    order = 83
)]
pub struct DataLayers {
    #[serde(default)]
    pub layers: Vec<String>,
}

/// 控制实体的重型渲染资产驻留策略（Auto / AlwaysResident / OnDemand）
#[derive(FalxComponent, Clone, Copy, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[falx(
    component = AssetLoadMode,
    key = "falx.load_mode",
    column,
    addable,
    label = "Load Mode",
    category = "流送与 LOD",
    icon = "download",
    order = 84
)]
pub struct LoadModeSpec {
    #[serde(default)]
    #[falx(
        label = "加载模式",
        widget = "segmented",
        choices = "auto,always_resident,on_demand"
    )]
    pub mode: AssetLoadMode,
}

// Retain source compatibility for games built against the original component names.
pub use CellBox as CellBoxSpec;
pub use DataLayers as DataLayersSpec;
pub use Level as LevelSpec;
pub use Level as LevelRefSpec;
