> 由 scope skill 于 2026-12-25 生成
> 状态：已批准 2026-12-25
> 读者：实施 Agent 与审阅者

# Shader 2.0 枚举开关反射扩展与 Deferred 3-bit Stencil 特化分发

## 目标

面向 FalxEngine Shader/材质 2.0 管线与延迟渲染管线，解决当前两大结构性问题并达成预期结果：

1. **静态开关膨胀、静默互斥与面板体验割裂**：当前内置 `StandardLit`（`lit.wesl`）暴露 15 个独立 `bool` `@keyword` 且全部沉底在「功能开关」分组，互斥的 ShadingModel / AO 开关可任意同时勾选导致 Deferred 下静默覆盖、Forward 与 Deferred 表现分裂。通过扩展 WESL 2.0 枚举型 `@keyword`（带可读标签）、`@surface_option` 置顶、`@keyword` 自身 `@hidden`/`@visible_if` 及 `@visible_if` 联动枚举名与 `render_state`，重构 `StandardLit` 开关体系并一次性扫描升级全工程材质资产。
2. **Deferred 单 Pass Uber-Shader 寄存器压力与分支发散**：当前 `deferred_lighting.wesl` 以单 Pass 全屏 `switch` 处理全部 7 种有光照模型，高 VGPR 占用拖累占画面主体的 `DefaultLit`。通过为 RHI/RenderGraph 引入 `Depth24PlusStencil8` 与 3-bit Stencil 状态，将 Deferred Lighting 升级为单 RenderPass 内按本帧活跃模型连续切换特化 PSO 的 Stencil Mask 分发，压低寄存器开销并保留移动端 TBDR 片上驻留优势。

## 决策基线

### 需求决策

- **纳入范围**：
  - 扩展 Shader 2.0 静态开关注解与反射 Schema（枚举选项标签、`@surface_option`、`@hidden`、`@visible_if` 支持关键字本身、枚举名与 `render_state`）；
  - 重构内置 `StandardLit`（`lit.wesl`）静态开关与面板排布，消除互斥开关与底部「功能开关」杂烩分组；
  - 一次性扫描升级仓库入库示例及本机 `examples/`（含 `college-office`、`starfall-front`）内所有 `.material.toml`，同步更新 glTF 导入器、发布包变体收集与 `falx migrate-materials`；
  - 为 RHI、RenderGraph 与 Deferred 渲染管线引入 `Depth24PlusStencil8` 和 3-bit Stencil Mask 单 RenderPass 特化分发；
  - 同步更新 `docs/wiki/engine/shader-and-material.md`。
- **`StandardLit` 开关收敛契约**：
  - 延迟着色模型收敛为严格纯单选枚举 `SHADING_MODEL`（`DefaultLit = 1` / `ClearCoat = 2` / `Cloth = 3` / `Anisotropic = 4` / `Foliage = 5` / `SpecularTint = 6` / `Subsurface = 7`）；
  - 彻底移除 `USE_CLEARCOAT` 与跨模型清漆叠加，`ClearCoat` 为清漆唯一入口（`Anisotropic` 与 `SpecularTint` 不再叠加清漆，Forward 与 Deferred 行为严格对称）；`Cloth` 下保留 `translucency` 滑条（默认 `0.0`）；
  - `USE_TRANSMISSION` 保留为独立光学折射开关（路由至 Forward，可与 `SHADING_MODEL = ClearCoat` 等正交共存）；
  - AO 来源收敛为单选枚举 `AO_SOURCE`（`None = 0` / `PackedORM = 1` / `SeparateMap = 2`）；
  - 6 个 `@bind_keyword` 贴图开关默认 `@hidden`，仅由贴图槽赋值/清空自动同步；
  - `DOUBLE_SIDED` 自动与 `render_state.cull == none` 联动，不再作为独立手动开关暴露。
- **编辑器面板排布契约**：
  - 标注 `@surface_option` 的核心开关（`SHADING_MODEL`、`USE_TRANSMISSION`）置入顶部「Surface Options · 表面与继承」卡片，紧邻 Shader / 混合模式 / 面剔除；
  - 其余非隐藏局部开关（如 `AO_SOURCE`）就地归入所属分组首行，移除底部「功能开关」杂烩分组；
  - 参数、贴图与关键字均支持 `@visible_if` 按枚举标签名、布尔宏与 `render_state`（如 `blend == mask` 控制 `alpha_cutoff`）显隐联动。
- **明确不做**：
  - **不做**运行时或加载器层的旧关键字兼容归一化（不保留 `USE_CLEARCOAT`/`USE_PACKED_ORM` 等旧键回退代码），由一次性全工程扫描升级保证资产一致；
  - **不改变**阴影图 `ShadowAtlas` 的 `Depth32Float` 格式；
  - **不引入** `Depth32FloatStencil8` 双深度格式分支与 Reversed-Z 改造；
  - **不支持**单个延迟 DrawCall 在片元内动态切换 Stencil `ShadingModelID`（`lit.wesl` 不再把 `DefaultLit` 隐式升格为 `SpecularTint`）；
  - **不实现**使用高 5-bit Stencil 的描边、贴花屏蔽或 SSSS Pass（本阶段仅预留位域与 RHI 掩码接口）。

### 技术决策

- **WESL 2.0 枚举关键字语法与 `FLXSHD02` 升级**：
  - 整型 `@keyword` 通过 `@enum_keyword(LabelA = valA, LabelB = valB, ...)`（或无显式赋值时从 `0` 顺序编号）同时声明合法值列表与有序 UI 标签；兼容已有 `@allowed(...)` 语法；
  - `UiKeywordSchema` 新增 `option_labels`、`hidden`、`visible_if`、`surface_option` 字段，`FLXSHD02` 协议版本递增至 `v4`（同步更新解码校验与 `COOKER_VERSION` 避免旧缓存混读）；
  - `DOUBLE_SIDED` 改为基于材质 `render_state.cull == MaterialCullMode::None` 在变体编译键解析与编辑器修改 `cull` 时自动派生，不再作为手工编辑的独立静态开关。
- **RHI 深度-模板格式与 3-bit Stencil 协议**：
  - 主场景与平面反射深度缓冲四端（WebGPU、DX12、Vulkan、Android）统一采用 `gfx::Format::Depth24PlusStencil8`（4 B/px，零带宽膨胀）；
  - Stencil 位域协议固定为：低 **3 bit（`bits [2:0]`，`read_mask = 0x07`，`write_mask = 0x07`）** 编码 8 个延迟 `ShadingModelID`（`0 = Unlit` ~ `7 = Subsurface`），`CustomForward`（255）不进入 Deferred 且不占 Stencil 位；高 **5 bit（`bits [7:3]`，`mask = 0xF8`）** 完整预留；
  - `gfx::DepthState` 扩展 `stencil: Option<StencilState>`，`gpu::DepthAttachment` 扩展模板 `stencil_ops` 与只读模式，`gpu::RenderCommand` / `RasterPass` 扩展 `set_stencil_reference(u32)`；
  - Lighting Pass 绑定只读 `Depth24PlusStencil8` 附件（`depth_read_only = true`、`stencil_read_only = true`），同时将同一纹理的 `TextureAspect::Depth` 视图绑定为 `reflection_depth` SRV 供世界坐标重建、几何法线重建与 SSR 采样。
- **Deferred Lighting 单 RenderPass 特化分发**：
  - `deferred_lighting.wesl` 新增编译期特化关键字 `override DEFERRED_SHADING_MODEL: i32 = 0;`（`0` 为 Debug View 通用模式，`1..=7` 为 7 个延迟模型独立特化变体）；
  - 每个特化变体仅编译自身对应的 `GBufferD` 解包与 BRDF 路径：`1 = DefaultLit` 彻底剥离 `GBufferD` 读取及 ClearCoat/Cloth/Aniso/Foliage/SSS/Retro 分支；`4 = Anisotropic` 与 `6 = SpecularTint` 彻底剥离清漆分支；
  - BasePass 按材质静态有效 `ShadingModelID` 写入 Stencil（`write_mask = 0x07`，`Replace`）并按视图收集 `active_shading_models: u8` 位掩码；
  - Lighting 阶段在**单个 RenderPass** 内完成全部分发：Debug 模式（`debug_mode != 0`）使用 `DEFERRED_SHADING_MODEL = 0` 全屏绘制；正常模式按 `active_shading_models` 依次遍历置位模型 `1..=7`，切换对应特化 PSO（`Compare::Equal`，`read_mask = 0x07`）+ `set_stencil_reference(id)` + `draw(0..3, 0..1)`，全程零中间 RenderPass 切换。

## 设计视图

### 功能设计

1. **Shader 作者编写体验（WESL 2.0 标注）**：
   - 作者可在 `.wesl` 中声明枚举型 `@keyword`（支持中文/英文显示标签），可选附加 `@surface_option`、`@hidden`、`@visible_if(...)`；
   - 参数、贴图与关键字上的 `@visible_if(...)` 均支持布尔宏（`USE_DETAIL_MAP`、`!USE_TRANSMISSION`）、枚举标签或数值比对（`SHADING_MODEL == ClearCoat`、`AO_SOURCE == SeparateMap`）以及渲染状态比对（`blend == mask`、`cull == none`）；
   - `eval_surface` 在延迟路径下直接遵循静态 `SHADING_MODEL` 对应的 `ShadingModelID` 打包 GBuffer，取消隐式跨模型升格。
2. **`StandardLit` 材质检查器交互（Auto-UI）**：
   - 顶部「Surface Options · 表面与继承」卡片按序展示：Shader、继承链、锁定子材质开关、`着色模型 (SHADING_MODEL)` 下拉框、`光学折射/玻璃 (USE_TRANSMISSION)` 开关、混合模式、面剔除、深度写入、深度测试、渲染队列偏移；
   - 切换 `SHADING_MODEL` 时，面板仅显示该模型相关的属性分组与参数（例如选中 `ClearCoat` 仅展开清漆参数，选中 `Anisotropic` 仅展开各向异性参数而不显示清漆，选中 `Cloth` 展开绒面/丝绸与薄片透光参数，选中 `SpecularTint` 展开彩色高光/薄膜干涉/逆反射参数）；
   - 切换混合模式为 `Mask` 时自动显现 `alpha_cutoff`，切回 `Opaque`/`Blend` 时自动隐藏；切换面剔除为 `双面 (none)` 时自动启用 `DOUBLE_SIDED` 双面法线翻转；
   - 「贴图」分组顶部提供 `AO 来源 (AO_SOURCE)` 分段选择（无 / 打包 ORM / 独立 AO 贴图），仅在选 `独立 AO 贴图` 时显示独立 `occlusion_map` 槽位；6 个 `@bind_keyword` 贴图开关默认隐藏，拖入/清除贴图自动切换对应宏；开启「显示非活跃项」仍可检视全部隐藏/非活跃字段用于排障；
   - 继承链与锁定开关规则保持一致：子材质在母材质或 Shader 锁定静态开关时，顶部 `@surface_option` 枚举与分组内局部开关均只读禁改并显示锁态提示；未锁定时支持单字段覆写与重置回父材质。
3. **全工程材质升级与工具链联动**：
   - 升级工具/脚本扫描 `examples/` 下全部入库与本地 `.material.toml`，按原延迟有效优先级（`Subsurface > Anisotropic > Cloth > ClearCoat > SpecularTint(含 Iridescence) > Foliage > DefaultLit`）将旧布尔模型开关转换为 `SHADING_MODEL = <id>`，将 `USE_PACKED_ORM` / `USE_OCCLUSION_MAP` 转换为 `AO_SOURCE = <1|2>`，并同步清理已移除的旧关键字与冗余 `DOUBLE_SIDED`；
   - `falx migrate-materials`、glTF/GLB 导入器以及发布包变体裁剪统一产出新的枚举关键字与静态 `ShadingModelID` 集合。
4. **Deferred 渲染与调试视图**：
   - 正常渲染下，仅本帧可见不透明物体实际使用的延迟模型会触发对应特化 Lighting Draw；无任何延迟不透明物体时（仅天空/透明）跳过 Lighting Draw；
   - 视口 GBuffer Debug 模式（`BaseColor` / `Normal` / `Roughness` / `Metallic` / `AO` / `Emissive` / `ShadingModel` / `Velocity`）继续完整可用，不受 Stencil 过滤影响；
   - 异常与边界处理：若自定义 Surface Shader 声明无效枚举值或未知 `@visible_if` 标签名，编译前端返回带精确 `.wesl` 行列号的诊断错误并保留上一可用管线。

### 技术设计

#### 整体方案

系统分为两条高内聚链路，通过 `FLXSHD02` v4 的静态元数据（`ShadingModelId` + `ShaderCapabilities` + `UiKeywordSchema`）衔接：

- **编译与反射链路**：`falx-shader-build` 解析 WESL 2.0 新注解，将枚举选项、UI 布局标记写入 `FLXSHD02` v4，并在变体特化阶段依据 `SHADING_MODEL` 常量精确推导每个变体的静态 `ShaderCapabilities.shading_model`（如 `StandardLit` 的 `SHADING_MODEL = 2` 变体直接反射出 `ShadingModelId::ClearCoat`）；`falx-editor` 前端（`materialSchema` / `propertySchema` / `MaterialInspector2`）完全由反射 Schema 驱动顶部 `Surface Options` 扩展槽与条件显隐。
- **渲染与 RHI 链路**：`falx-runtime::rhi` 补齐 `Depth24PlusStencil8`、`StencilState`、只读 Depth-Stencil 附件与 `set_stencil_reference`；`RenderGraph` 利用现有双 Aspect 机制维护 Depth 与 Stencil 资源状态；`render/view` 在构建几何渲染列表时按材质变体反射的静态 `ShadingModelId` 记录每项 `stencil_ref` 并按视图聚合 `active_shading_models` 掩码；`render/features` 的 GBuffer Pass 写低 3-bit Stencil，Lighting Pass 在单 RenderPass 内按掩码依次派发特化版 `deferred_lighting.wesl` PSO。

#### 关键结构

```rust
// 1. FLXSHD02 v4 关键字 UI Schema（engine/runtime/fileloader/shader_v2.rs）
pub struct UiKeywordOption {
    pub value: VariantValue,
    pub label: String,
}

pub struct UiKeywordSchema {
    pub name: String,
    pub display_name: String,
    pub group: String,
    pub order: i32,
    pub tooltip: String,
    pub locked_for_children: bool,
    pub default_value: VariantValue,
    pub allowed_values: Vec<VariantValue>,
    pub options: Vec<UiKeywordOption>, // 枚举型关键字的有序 (value, label) 列表
    pub hidden: bool,
    pub visible_if: Option<String>,
    pub surface_option: bool,          // true 时置入编辑器顶部 Surface Options 卡片
}

// 2. RHI 模板状态与深度格式（engine/runtime/rhi/api/{gfx,gpu}.rs）
pub enum Format {
    // ...
    Depth24PlusStencil8, // 4 B/px，全平台主场景与平面反射深度-模板格式
}

pub enum StencilOp { Keep, Zero, Replace }

pub struct StencilFaceState {
    pub compare: DepthCompare,
    pub fail_op: StencilOp,
    pub depth_fail_op: StencilOp,
    pub pass_op: StencilOp,
}

pub struct StencilState {
    pub read_mask: u32,  // Deferred 固定 0x07
    pub write_mask: u32, // Deferred 固定 0x07
    pub front: StencilFaceState,
    pub back: StencilFaceState,
}

pub struct DepthState {
    pub format: Format,
    pub write: bool,
    pub compare: DepthCompare,
    pub bias: DepthBias,
    pub stencil: Option<StencilState>,
}

pub struct DepthAttachment<'a> {
    pub view: &'a TextureView,
    pub ops: Option<(LoadOp<f32>, StoreOp)>,
    pub stencil_ops: Option<(LoadOp<u32>, StoreOp)>, // None 表示模板只读
}
```

```wgsl
// 3. StandardLit 2.0 枚举关键字标注形态（engine/assets/shaders/surface/lit.wesl）
/// 着色模型 | order: 10 | tip: 选择延迟/前向物理着色模型（单选互斥）
@keyword
@surface_option
@enum_keyword(
    DefaultLit = 1,
    ClearCoat = 2,
    Cloth = 3,
    Anisotropic = 4,
    Foliage = 5,
    SpecularTint = 6,
    Subsurface = 7,
)
override SHADING_MODEL: i32 = 1;

/// AO 来源 | group: 贴图 | order: 5 | tip: 选择环境光遮蔽贴图通道来源
@keyword
@enum_keyword(None = 0, PackedORM = 1, SeparateMap = 2)
override AO_SOURCE: i32 = 0;
```

#### 实现流程

```mermaid
sequenceDiagram
    participant Comp as falx-shader-build
    participant Queue as RenderQueue / Setup
    participant Base as GBuffer BasePass
    participant Light as Single Lighting RenderPass

    Comp->>Comp: 解析 @enum_keyword / @surface_option / @hidden / @visible_if
    Comp->>Comp: 特化编译 lit.wesl 变体并反射静态 ShadingModelId
    Comp->>Comp: 特化编译 deferred_lighting.wesl (DEFERRED_SHADING_MODEL = 0..7)

    Queue->>Queue: 按材质 EffectiveCompileKey 查反射得到静态 shading_model_id (0..7)
    Queue->>Base: 记录 DrawItem.stencil_ref 与视图 active_shading_models 掩码

    Note over Base: PrePass 清空 Depth=1.0, Stencil=0
    Base->>Base: 绑定 Depth24PlusStencil8 (Depth=Load/ReadOnly, Stencil=Load/Store, write_mask=0x07)
    Base->>Base: 按 DrawItem 调 set_stencil_reference(sm_id)，写入低 3-bit Stencil 与 GBufferA..D

    Note over Light: 单个 RenderPass（不拆 Pass，保留移动端 TBDR 片上驻留）
    Light->>Light: 绑定 SceneColor (AdditiveRgb) + 只读 Depth24PlusStencil8 + DepthOnly SRV
    alt debug_mode != 0
        Light->>Light: 绑定特化变体 0（无 Stencil 剔除），全屏 draw(0..3)
    else 正常光照
        loop id in 1..=7 where (active_shading_models & (1 << id)) != 0
            Light->>Light: set_pipeline(lighting_pso[id]) [read_mask=0x07, Equal]
            Light->>Light: set_stencil_reference(id) + draw(0..3, 0..1)
        end
    end
```

关键衔接细节：
- **PrePass 与 BasePass 的 Stencil 生命周期**：PrePass 清空 `Depth = 1.0` 且 `Stencil = 0`（不写模型 ID，保留背景为 `0`）；Opaque GBuffer BasePass 以 `DepthCompare::LessEqual`、`depth_write = false`、`StencilOp::Replace`（`write_mask = 0x07`）写入每个几何体的静态 `ShadingModelID`（`Unlit = 0` 写入 `0`，与背景一致在 Lighting 阶段被硬件跳过）。未走 PrePass 回退路径时，由 GBuffer Pass 负责初始化清零 Stencil 并写入深度与模板。
- **动态/反射静态 `ShadingModelId` 推导**：对 `StandardLit` 等通过整型 `@keyword`（如 `SHADING_MODEL`）切换延迟模型的 Shader，编译器在 `stripper` / IR 反射阶段从已特化后的常量或 GBuffer 写入值提取该变体唯一的静态 `ShadingModelId`，存入 `ShaderCapabilities.shading_model`；普通固定模型自定义 Shader 直接沿用 `@shader(shading_model(...))`。
- **只读 Depth-Stencil 与 `DepthOnly` SRV 绑定**：`RenderGraph` 对同一 `Depth24PlusStencil8` 纹理在 Lighting Pass 中以只读方式附加到 `DepthStencil` 槽位（`ops = None, stencil_ops = None`），同时通过 `TextureAspect::Depth` 视图供着色器 `textureLoad(reflection_depth, ...)` 读取，满足 WebGPU / Vulkan / DX12 验证规则。
- **平面反射视图一致复用**：`planar` 延迟路径同步切至 `Depth24PlusStencil8` 并复用同一 `schedule_lighting` Stencil 单 RenderPass 分发逻辑。

### 预估改动面

- **Shader 编译与协议层**：`engine/tools/shader-build/`（前端注解解析、枚举标签与 UI Schema 生成、变体静态 `ShadingModelId` 反射）、`engine/runtime/fileloader/`（`FLXSHD02` v4 序列化、`UiKeywordSchema` 扩展、`material_v2` `DOUBLE_SIDED` 派生与 `COOKER_VERSION` 递增）。
- **内置着色器**：`engine/assets/shaders/surface/lit.wesl`、`engine/assets/shaders/include/passes.wesl`、`engine/assets/shaders/include/shading.wesl`、`engine/assets/shaders/system/deferred_lighting.wesl`、`engine/assets/shaders/system/deferred-lighting.shader.toml`。
- **RHI / RenderGraph / 渲染管线**：`engine/runtime/rhi/`（`Format::Depth24PlusStencil8`、`StencilState`、`DepthAttachment.stencil_ops`、`set_stencil_reference` 与 wgpu 后端映射）、`engine/runtime/render/`（`graph/` 双 Aspect 深度-模板只读视图与清理操作、`shader/` 特化 Lighting PSO 与 Stencil `PipelineKey`、`view/` 活跃模型掩码与 `stencil_ref` 记录、`features/` PrePass / GBuffer / Deferred Lighting / Planar 深度-模板接入）。
- **工具链与资产升级**：`engine/tools/resource-build/`（glTF 材质导入）、`engine/tools/cli/`（`migrate-materials`、发布包变体收集与 `shader-audit`）、`examples/`（入库基准示例与本地 `college-office` / `starfall-front` `.material.toml` 一次性升级）。
- **编辑器前端**：`engine/editor/`（Rust 桥接 Schema 序列化、`materialSchema.ts` 枚举名与 `render_state` 的 `evalVisibleIf`、`propertySchema.ts` 关键字隐藏/置顶/枚举渲染、`MaterialInspector2.tsx` 顶部 `Surface Options` 扩展槽与 `cull == none` 同步）。
- **测试与文档**：Rust 单元测试（`falx-shader-build`、`falx-runtime` RHI/RenderGraph/Deferred、`falx-build`）、Node/UI 单元测试（`materialSchema` / `propertySchema` / `post-processing.test.mjs`）、四端渲染回归校验及更新 `docs/wiki/engine/shader-and-material.md`。

## 验收

- WESL 2.0 枚举关键字与新注解反射 → `@enum_keyword`、`@surface_option`、`@hidden`、`@visible_if` 正确解析并无损往返序列化到 `FLXSHD02` v4，非法语法或非法枚举值返回精准 `.wesl` 行列号诊断；通过 `falx-shader-build` 与 `fileloader` Release 单元测试。
- 编辑器 Auto-UI 排布与条件联动 → `StandardLit` 顶部「Surface Options」展示 `SHADING_MODEL` 下拉框与 `USE_TRANSMISSION` 开关，底部不再出现「功能开关」分组，6 个贴图 `@bind_keyword` 默认隐藏且随贴图槽自动同步，`AO_SOURCE` 枚举、各模型专属参数、`blend == mask` → `alpha_cutoff` 及 `cull == none` → `DOUBLE_SIDED` 均准确联动，锁定子材质开关时同步禁改；通过 `editor/ui` Node 单元测试验证。
- `StandardLit` 互斥消除与 Forward/Deferred 对称 → `SHADING_MODEL` 严格单选、`USE_CLEARCOAT` 与跨模型清漆叠加彻底移除，`Anisotropic`/`SpecularTint` 不再含清漆分支且 `DefaultLit` 不再隐式升格为 `SpecularTint`，7 种延迟模型在 Forward 与 Deferred 下视觉行为对称；通过 `shader-build` 变体反射测试与 `shader-material-v2-demo` 渲染校验。
- Deferred 3-bit Stencil 单 RenderPass 特化分发 → 主场景与平面反射深度缓冲四端统一为 `Depth24PlusStencil8`（`ShadowAtlas` 保持 `Depth32Float`），BasePass 仅写低 3-bit Stencil（`write_mask = 0x07`）且高 5-bit（`0xF8`）保持清零，Lighting 阶段在单个 RenderPass 内仅对本帧 `active_shading_models` 置位模型依次切换特化 PSO（`DefaultLit` 变体不含 `GBufferD` 绑定与扩展 BRDF）并配合 `DepthOnly` SRV 正常采样深度，Debug View 8 种模式均正常显示；通过 RHI/RenderGraph/Deferred 单元测试与 `deferred_lighting` 变体绑定反射断言。
- 全工程材质升级与构建卫生 → 仓库入库示例及本地 `college-office`、`starfall-front` 所有 `.material.toml` 完成升级且无遗留旧 `USE_CLEARCOAT`/`USE_CLOTH`/`USE_PACKED_ORM` 等废弃开关，glTF 导入器与 `migrate-materials` 产出新格式；全量 `cargo test --workspace --release --locked`、`cargo clippy --workspace --all-targets --release --locked -- -D warnings`、`cargo clippy --target wasm32-unknown-unknown -p falx-web -p falx-editor --release --locked -- -D warnings` 及编辑器前端测试全部通过。
- 长期知识同步 → `docs/wiki/engine/shader-and-material.md` 准确更新枚举开关注解、Auto-UI 布局规则与 3-bit Stencil 单 RenderPass 延迟分发架构；审阅文档与代码一致。
