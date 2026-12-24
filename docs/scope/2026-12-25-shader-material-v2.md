> 由 scope skill 于 2026-12-25 生成
> 状态：已批准 2026-12-25
> 读者：实施 Agent 与审阅者

# Shader 与材质系统 2.0

## 目标

当前 FalxEngine 1.0 的着色器与材质体系存在六类结构性瓶颈：内置 [lit.wesl](../../../engine/assets/shaders/lit.wesl) 为 1723 行单片着色器且依赖大量 `var<private>` 全局状态，自定义 Shader 无法复用标准 PBR 与多 Pass 管线；[shadow.wesl](../../../engine/assets/shaders/shadow.wesl) 与 [velocity.wesl](../../../engine/assets/shaders/velocity.wesl) 割裂，导致含顶点动画的自定义 Shader 必须手工多份维护，且未声明 `deferred`/`velocity` 的自定义不透明材质会触发 [queue.rs](../../../engine/runtime/render/features/forward/queue.rs) 整帧从 Deferred 降级回 Forward；`MaterialAsset` 写死单一 PBR 字段与 816 B 固定 GPU 布局（堆叠 7 个历史版本分支）及 6 张固定名纹理槽 + `layer_texels` CPU 软纹理滤波，未识别纹理名会静默回落到 `views[0]`；编译校验与 [pso.rs](../../../engine/runtime/render/features/pso.rs) 仅支持 3 个硬编码布尔变体且无母子材质继承；[InspectorPanel.tsx](../../../engine/editor/ui/src/panels/InspectorPanel.tsx) 为 100% 硬编码 PBR 表单，完全无视自定义 Shader 反射信息；GPU 蒙皮缺少上一帧顶点缓冲导致动态角色 TAA 运动矢量缺失。

本次改造一次性建立 **Shader & Material 2.0** 体系并彻底移除 1.0 路径：外部作者只需编写**单文件 `.wesl` Surface 逻辑与注解**，编译期自动合成 Forward / Deferred / Shadow / PreDepth / Velocity / Planar 与自定义扩展 Pass、自动推算每 Pass 关键字作用域并安全门控 Default 几何 Pass 回落；建立贯通编译期、资产 Cook、SRP Batcher 2.0 运行时与编辑器的零硬编码反射系统；支持母材质、多级稀疏继承材质与运行时动态实例及四层参数契约；上线 100% 反射驱动的编辑器自动 UI、单 Shader 增量热重载与诊断视图。

## 决策基线

### 需求决策

- **一步到位与彻底切换 2.0**：以本 spec 一次性完整交付 Shader & Material 2.0 全套能力，彻底移除 1.0 硬编码 PBR 渲染路径、816 B 固定 `MaterialStorageBuffer`、`FLXMAT01` 历史 7 版本分支、Legacy 静默回落与 `layer_texels` CPU 软纹理滤波；提供一次性 CLI 迁移工具升级既有工程资产。
- **单文件 `.wesl` 注解主导声明**：Shader 参数、贴图、采样器、静态关键字、UI 元数据及默认渲染状态统一声明在单个 `.wesl` 源码中，作者无需手写 `@group(1) @binding(n)` 与字节对齐填充；`.shader.toml` 退化为极简资产头（仅保留 `uid`、`name`、`source` 及可选 `[stripper]` 覆盖规则）。
- **Shading Model 与内置母材质范围**：
  - Deferred 4×32-bit GBuffer 原生支持 8 种模型并与 Forward 共用同一套 BRDF：`Unlit`、`DefaultLit`、`ClearCoat`、`Cloth`、`Anisotropic`、`Foliage`、`SpecularTint`、`Subsurface`（SSS）。
  - Forward 完整支持半透明、透射/玻璃与透镜折射、虹彩、逆反射，以及 `CustomForward`（业务实现 `eval_custom_lighting` 适配卡通 NPR / 水体 / 特效，自动分流混合前向且永不触发整帧 Deferred 降级）。
  - 内置 `StandardLit`（按静态开关按需裁切 glTF 扩展与贴图）与 `Unlit` 两套 2.0 母材质。
- **Shadow / Depth Default 回落安全门控**：仅当某个 `(Shader, 生效变体)` 经编译器静态反射确认 `!has_wpo && !has_alpha_clip && !has_pdo && !is_transparent` 时，其 Shadow / PreDepth（及非蒙皮 Velocity）才允许路由到引擎唯一 `DefaultMaterial` 几何 Pass；启用 WPO、AlphaClip 或 PDO 的变体必须执行自身自动派生的几何 Pass，严禁盲目回落 Default。
- **自动 Keyword 作用域推算**：编译器按每个 Pass 入口静态可达性分析自动推算该 Pass 实际引用的关键字集合，自动折叠嵌套死分支依赖并按编译后 IR 内容哈希去重，开发者无需手写 `validPassNames`；人工 Stripper 规则仅作为非法业务组合排除与平台/画质主动裁剪的可选兜底。
- **母材质、继承材质、四层参数与运行时修改边界**：
  - 确立 `Global / View` 扩展参数集合 → `Material`（母材质 / 多级稀疏继承材质 / `DynamicMaterial`）→ `Per-Entity`（`Object.custom_data`）四层参数契约。
  - 母材质可配置锁定子材质静态开关（防止变体失控）；多级继承材质仅稀疏保存覆写项，母材质变更实时级联热更新到所有未覆写子材质。
  - 运行时 `DynamicMaterial` 严禁触发 Shader 编译：支持 O(1) 原地修改 Uniform 参数、替换贴图以及切换纯 PSO 光栅态（`cull`、`blend`、`depth_write`、`depth_test`、`queue_offset`）；涉及 Shader 字节码分支的状态切换（如平时 Opaque 保 Early-Z、事件时临时切 AlphaTest/Mask 溶解或切静态开关）通过轻量继承材质资产槽位切换（提供一键复制当前动态参数值接口）实现。
- **编辑器自动 UI 与增量热重载**：彻底移除硬编码材质表单，所有内置与自定义 Shader 的 Inspector 面板全部由反射与 UI 元数据自动生成；支持编译器存活参数集驱动的条件显隐与隐藏分支死贴图引用清理；支持单 `.wesl` 增量热编译、报错精准定位原 `.wesl` 行号及编译失败 DefaultMaterial 回退。
- **迁移与验收边界**：通过 CLI 迁移工具全量迁移并回归仓库内 5 个 Git 跟踪样例（`small-scene`、`pbr`、`gameplay-ui-demo`、`tiengen-demo`、`college-office`），新增独立的 2.0 全特性验收样例覆盖四端（WebGPU / Windows DX12 / Windows PC Vulkan / Android APK）；未入库的 `examples/starfall-front` 不纳入本轮改造。
- **明确不做**：本轮不做可视化节点 ShaderGraph 编辑器（但 2.0 反射与单文件 `.wesl` 契约保留其未来编译输出接入能力）；不做 UE Substrate 变长 UAV GBuffer；不内置 `Hair` 与 `Eye` 专项角色 Shading Model。

### 技术决策

- **单文件 `.wesl` 注解解析方案**：基于仓库现有 `wesl = "=0.6.0"` 的原生 `CustomAttribute`（解析标识符、数值与向量字面量）并按源码 Span 绑定紧邻声明上方的结构化 `///` 文档注释（承载 UTF-8/中文显示名、分组名、Tooltip 与贴图 `R/G/B/A` 通道说明），前端解析提取后剥离全部非标准自定义注解再交由 `wesl::Compiler` 与 `naga = "=30.0.0"`，保留 `BasicSourceMap` 精准行号映射。
- **Surface 解耦与公共着色库**：拆解 `lit.wesl` 为零模块级 `var<private>` 全局态的公共模块 `falx::surface`、`falx::shading`、`falx::lighting`、`falx::gbuffer` 与标准 Pass 模板 `falx::passes::*`；Forward 与 Deferred 照明 Pass 调用同一套 `falx::shading` BRDF 积分函数。
- **4×32-bit GBuffer 扩展 `Subsurface`**：沿用既有 5-MRT BasePass（`MRT 0 SceneColor` + `GBuffer A/B/C/D` 16 B/px），启用预留的 `SHADING_MODEL_SUBSURFACE = 7u` 编码曲率、次表面散射色与透射权重，满足 WebGPU 基线 `≤ 8` 附件与 `≤ 32 B/sample` 约束。
- **自动关键字推算与能力反射管线**：对每个合成 Pass 入口分别运行 WESL `keep`/`strip`/`Feature::Keep` AST 可达性扫描（收集 `@if` 特性）与 Naga `compact(..., KeepUnused::No)`（收集 `override` 常量）确定 Pass 关键字作用域；每个变体执行 `condcomp` + `process_overrides` + `prune_constant_branches()` + `compact`，按规范化 IR/WGSL 的 Blake3 哈希去重，并直接从裁剪后 IR 提取 `has_wpo`、`has_alpha_clip`、`has_pdo`、`vertex_streams`、`active_params` 与 `active_textures`。
- **SRP Batcher 2.0（Per-Shader-Layout Storage Buffer）与采样器策略**：
  - 保留 `@group(0)` Pass/View、`@group(1)` Material、`@group(2)` Object 三频分离。
  - `@group(0)` 新增 `UserGlobals` / `ViewParams` 扩展 Uniform 块与 4 个引擎共享静态采样器（`linear_repeat`、`linear_clamp`、`nearest_clamp`、`aniso_repeat`），减少常规纹理对采样器槽位的消耗。
  - 编译器按字节对齐降序自动重排每个 Shader 的 `MaterialParams` 字段并生成固定紧凑 stride，同时按反射顺序自动分配 `@group(1)` 的纹理（支持 `Texture2D`、`TextureCube`、`Texture2DArray`、`Texture3D`）与可选自定义 `@material_sampler` 槽位，静态校验 WebGPU 16 采样纹理与 16 采样器上限。
  - `GpuResourceCache` 按 `MaterialLayoutHash` 维护独立的持久化 SSBO 池（`array<MaterialParams>` + 脏槽合并增量上传），同母材质及全部子实例共享 `PipelineLayout` 与连续合批；移除所有硬编码参数名打包与 `views[0]` 静默回落。
- **GPU 蒙皮双缓冲与 WPO 上一帧运动矢量**：`SkinCache` 为每个蒙皮实例维护当前帧与上一帧双输出顶点缓冲；支持 `eval_vertex` 的 Surface Shader 在 Velocity Pass 同时求值当前帧与上一帧位移（传入 `prev_time` / `prev_globals` / `prev_mat`），统一输出精准屏幕空间 Motion Vector 供 TAA 使用。
- **紧凑二进制 `ShaderLibrary` v2 与元信息分离**：以二进制格式 `FLXSHD02` 替代 `serde_json` 存储 Blake3 去重的阶段字节码表、反射布局与 `ShaderIndex` 通用键值查找表；编辑器专属 `ShaderUiSchema` 独立分块，发布态 Cook 自动剥离。材质二进制同步升级为无历史包袱的 `FLXMAT02`。

## 设计视图

### 功能设计

1. **单文件 `.wesl` Surface Shader 编写体验**
   - 开发者新建一对 `foo.shader.toml`（仅 3 行 `uid`/`name`/`source`）与 `foo.wesl`，在 `.wesl` 内声明 `@shader(...)`、`@material_params struct MaterialParams { ... }`、`@material_texture var ...`、可选 `@material_sampler var ...`、`@keyword override ...` 及 `eval_surface`（必要）与可选的 `eval_vertex`、`eval_alpha_clip`、`eval_custom_lighting`、`@extra_pass`。
   - 同一份 `.wesl` 自动获得 Forward、Deferred（若 ShadingModel 支持）、Shadow、PreDepth、Velocity、Planar 与声明的额外 Pass 能力，无需编写任何 `@group`/`@binding` 编号或重复多套 Pass 入口。
   - 若材质未声明任何 UI 注解，编辑器仍根据类型与默认值自动生成基础控件；补充注解与 `///` 文档注释后自动呈现分组、滑条、颜色/HDR、枚举、`MIXVEC` 向量拆包、贴图 R/G/B/A 通道说明、`BIND` 拖图联动关键字与 sRGB 色彩校验。
2. **母材质、多级继承材质与动态材质流转**
   - **母材质**：绑定 2.0 Shader，定义默认渲染状态、静态特性开关与基准参数/贴图；可勾选 `lock_static_switches` 禁止子材质改写静态开关。
   - **继承材质**：指定 `parent = <AssetUid>`（支持多级链式继承，保存/加载期校验无环），文件仅持久化被显式覆写的参数、贴图、采样器、渲染状态或静态开关；修改母材质后，所有未覆写对应字段的子材质实时级联更新。
   - **编译产物复用**：沿继承链解析 `EffectiveCompileKey`，仅修改 Uniform 参数、贴图或纯 PSO 光栅态的子实例不触发任何新 Shader 编译，直接共享父材质编译产物与 `PipelineLayout`。
   - **运行时动态材质与四层参数**：Gameplay 通过 `Global/View` 参数集合更新全局/每视图变量（风向、湿度、关卡色调等），通过 ECS `RenderCustomData` 更新逐实体 8-float 参数，通过 `DynamicMaterial` 句柄 O(1) 修改单材质 Uniform、替换贴图或切换纯光栅态；需要运行时从 Opaque 切到 AlphaTest/Mask 溶解时，通过引擎提供的材质槽位切换接口切到预制子材质并自动拷贝兼容动态参数。
3. **变体治理与构建诊断**
   - 离线打包/Cook 仅收集场景与材质资产实际引用到的有效静态变体，结合自动推算的每 Pass 关键字作用域、Default 几何 Pass 替代（严格校验 `!has_wpo && !has_alpha_clip && !has_pdo && !is_transparent`）与平台/画质 Stripper 规则裁剪冗余变体。
   - CLI 提供 `shader-audit` 审计命令输出每个 Shader / Pass 自动推算的关键字集、变体总数、Default 回落判定结果与 Blake3 去重率，以及 `migrate-materials` 一次性迁移命令将 1.0 资产升级为 2.0。
4. **编辑器自动 UI、增量热重载与失败处理**
   - 选中任意 2.0 材质时，Inspector 自动呈现三段式面板：**Surface Options**（ShadingModel、AlphaMode/Blend、Cull、Depth、QueueOffset 与静态关键字，标注会触发变体的项与锁定状态）、**Surface Inputs**（反射分组折叠控件、继承 Override 复选框、差异高亮与 Reset-to-Parent，由编译器存活反射集驱动条件显隐，支持一键清理隐藏分支残留贴图引用）、**Diagnostics**（当前 `EffectiveCompileKey`、Shadow/Depth 回落模式、贴图真实尺寸/压缩格式/色彩空间与回退态、WebGPU 纹理槽占用）。
   - 修改单个 `.wesl` 或在编辑器切换继承材质静态开关时，本地工程服务仅增量编译受影响的单个 Shader/变体：编译期间或发生语法/校验/WebGPU 导数一致性/纹理超限错误时，受影响材质安全回退到 `DefaultMaterial`（缺失贴图按反射声明回退白/黑/平法线/诊断粉），并在编辑器展示回溯到原 `.wesl` 文件与精确行列号的错误面板，不阻塞视口渲染与其他材质。
   - 编辑器视口新增 GBuffer 与材质调试视图切换（`BaseColor`、`Normal`、`Roughness`、`Metallic`、`AO`、`Emissive`、`ShadingModel`、`Velocity`）。

### 技术设计

#### 整体方案

系统沿既有单向依赖边界 `falx-shader-build`（离线与编辑期编译）→ `falx-runtime::fileloader`（单一布局与二进制协议）→ `falx-runtime::{scene, gameplay, render}`（资产继承解析、SRP Batcher 2.0、PSO/RenderGraph 调度）→ `falx-editor`（增量热编与反射自动 UI）贯通，全链路共享同一份编译期产出的反射元数据结构，彻底消除跨层参数名硬编码：

```mermaid
flowchart TB
    subgraph Build["编译与构建层 (falx-shader-build / falx-build / falx-cli)"]
        WESL[".wesl 单文件 + 极简 .shader.toml"] --> FE["AST 注解抽取 & /// 元数据解析\n对齐降序重排 MaterialParams & 自动编号 @group(1)"]
        FE --> SYNTH["标准 Pass 合成\nForward / GBuffer / Shadow / PreDepth / Velocity / Planar / Extra"]
        SYNTH --> SCOPE["自动作用域推算\nWESL keep/Feature::Keep + Naga compact"]
        SCOPE --> EXPAND["按材质资产/画质展开 + Stripper\ncondcomp + process_overrides + prune_constant_branches"]
        EXPAND --> DEDUP["Blake3 IR 去重 & 反射产出\nCapabilities + ActiveParams + MaterialLayout + ShaderUiSchema"]
        DEDUP --> PACK["二进制 FLXSHD02 (WGSL / DXIL / SPIR-V)\n& FLXMAT02 继承解析"]
    end

    subgraph Runtime["运行时层 (falx-runtime)"]
        PACK --> IDX["通用 ShaderIndex (VariantKeyHash -> VariantId)\nDefault 几何 Pass 门控 (!wpo && !clip && !pdo)"]
        PACK --> POOL["MaterialLayoutPool (Per-Shader-Layout 持久化 SSBO)\n反射字节打包器 + Dynamic BindGroup 缓存"]
        IDX --> RG["RenderGraph & PipelineCache\n@group(0) View+Globals+4静态采样器\n@group(1) Material | @group(2) Object+CustomData"]
        POOL --> RG
        SKIN["SkinCache 双缓冲 (Curr/Prev 顶点)"] --> RG
    end

    subgraph Editor["编辑器层 (falx-editor / React UI)"]
        PACK --> UI["三段式反射自动 Inspector\n存活参数显隐 / Override&Reset / 幽灵贴图清理"]
        WESL -. "文件监听 / 静态开关切换" .-> HOT["单 Shader 增量热编 API\nBasicSourceMap 报错定位 / Default回退"]
        HOT --> POOL
        HOT --> UI
    end
```

#### 关键结构

##### 1. 单文件 `.wesl` 注解与回调契约

| 语法位置 | 注解与 `///` 文档元数据 | 编译期处理 |
|---|---|---|
| `@material_params struct MaterialParams` | 结构体级：`@shader(shading_model(...), blend(...), cull(...), depth_write(...), depth_test(...))`、`@lock_static_switches`；字段级：`@default(...)`、`@range(min, max)`、`@color`、`@hdr`、`@enum_ui(...)`、`@mixvec(...)`、`@channel_mask`、`@ui_group(...)`、`@ui_order(...)`、`@hidden`、`@visible_if(...)`；上方 `/// 显示名 \| group: 分组 \| tip: 说明` | 按对齐降序（`mat4/vec4` → `vec3` → `vec2` → `f32/u32/i32`）自动重排成员消除空洞，生成 GPU 布局表 `(name, ty, byte_offset, default_bytes)` 与 `@group(1) @binding(0) var<storage, read> materials: array<MaterialParams>` |
| `@material_texture var <name>: texture_*` | `@default_tex(white\|black\|flat_normal\|orm\|error)`、`@srgb` / `@linear`、`@sampler(<static_or_custom>)`、`@bind_keyword(<KW>)`、`@ui_group(...)`、`@ui_order(...)`；上方 `/// 显示名 \| channels: R=..., G=...` | 自动分配 `@group(1) @binding(k)`，记录纹理维度（2D / Cube / 2DArray / 3D）、默认回退策略与绑定的采样器，校验目标 Pass 采样纹理 ≤ 16 |
| `@material_sampler var <name>: sampler` | `@sampler_desc(filter(...), address(...), aniso(...))`、`@ui_group(...)` | 自动分配 `@group(1) @binding(k)`；未声明自定义采样器时直接复用 `@group(0)` 的 4 个引擎静态采样器 |
| `@keyword override <NAME>: bool\|u32 = ...` | `@ui_group(...)`、`@ui_order(...)`、`@lock_child`；代码中可结合 `@if(<FLAG>)` | 自动推算各 Pass 可达作用域，纳入 `VariantKey` 与编辑器静态开关区 |
| 标准回调与扩展 Pass | `eval_surface(in: FragmentIn, mat: MaterialParams) -> SurfaceData`；可选 `eval_vertex(in: VertexIn, mat: MaterialParams) -> VertexOutput`、`eval_alpha_clip(in: FragmentIn, mat: MaterialParams) -> f32`、`eval_custom_lighting(...) -> vec4<f32>`、`@extra_pass(...)` | 自动注入各标准 Pass 包装入口；`eval_vertex` 在 Velocity Pass 以当前帧与上一帧上下文各求值一次以输出精准 WPO 运动矢量 |

##### 2. 反射元数据与二进制资产协议

- **`ShaderCapabilities`（按 `(Shader, Pass, Variant)` 自动反射）**：
  - `shading_model: ShadingModelId`（`0=Unlit .. 7=Subsurface`，`255=CustomForward`）
  - `supports_deferred: bool`（由 `shading_model` 与 `blend == Opaque | Mask` 自动推导）
  - `has_wpo: bool`、`has_alpha_clip: bool`、`has_pdo: bool`、`needs_prev_frame: bool`
  - `can_fallback_default_shadow_depth: bool`（`!has_wpo && !has_alpha_clip && !has_pdo && !is_transparent`）
  - `can_fallback_default_velocity: bool`（`can_fallback_default_shadow_depth && !is_skinned`）
  - `vertex_streams: VertexStreamMask`、`active_params: Vec<u16>`、`active_textures: Vec<u16>`
- **`MaterialLayout`（Runtime 布局真相源）**：
  - `layout_hash: u64`（`MaterialParams` 字节布局 + `@group(1)` 绑定签名的 Blake3 截断摘要）
  - `stride_bytes: u32`（16 字节对齐）
  - `params: Vec<ReflectedParam { name, ty, offset, size, default_bytes }>`
  - `textures: Vec<ReflectedTexture { name, binding, dim, default_fallback, expected_srgb, sampler_ref }>`
  - `samplers: Vec<ReflectedSampler { name, binding, default_desc }>`
- **`ShaderUiSchema`（Editor 专属元数据块，发布 Cook 剥离）**：
  - 按 `group_order` / `order` 组织的控件描述（`WidgetKind`：`Float`/`Int`/`Slider`/`Color`/`HdrColor`/`Enum`/`ChannelMask`/`MixVec`/`Texture`/`Sampler`/`Keyword`）、UTF-8 显示名/Tooltip、贴图通道说明、`bind_keyword` 映射、`visible_if` 附加表达式与 `lock_static_switches` 标记。
- **`FLXSHD02`（二进制 Shader 库）**：
  - `blobs: Vec<StageBlob>`（按 Blake3 去重的 WGSL / DXIL / SPIR-V 载荷表）
  - `shaders: Vec<ShaderEntry>`（含 `uid`、`layout: MaterialLayout`、`inferred_pass_keywords`、`variants: Vec<CompiledVariant>`，每个 `CompiledVariant` 存 `pass_role`、`variant_key_hash`、`stage_blob_ids`、`capabilities`）
  - `ui_schemas: Option<Vec<ShaderUiSchema>>`（编辑器模式携带，导出包剔除）
- **`.material.toml` v2 与 `FLXMAT02`**：
  - 文本源格式支持 `format_version = 2`：母材质写 `shader = "<uid>"` + 基准值；继承材质写 `parent = "<uid>"` + 稀疏 `render_state_overrides`、`keyword_overrides`、`param_overrides`、`texture_overrides`、`sampler_overrides`。
  - 内存中维护继承链解析后的 `ResolvedMaterial` 与 `EffectiveCompileKey = blake3(root_shader_uid, sorted_effective_keywords, effective_compile_state)`；Cook 产物 `FLXMAT02` 直接持久化解析结果与依赖 UID 列表。

##### 3. BindGroup 频分 ABI 与 GBuffer 扩展

- **`@group(0)` Pass/View**：沿用既有 Canonical Forward/Deferred 布局，扩展绑定 `user_globals: UserGlobals`（全局与每视图扩展参数块）以及 4 个引擎静态共享采样器（`sampler_linear_repeat`、`sampler_linear_clamp`、`sampler_nearest_clamp`、`sampler_aniso_repeat`）。
- **`@group(1)` Material**：`@binding(0) materials: array<MaterialParams>`（按 `MaterialLayoutHash` 分池的持久化 SSBO）+ `@binding(1..N)` 反射生成的动态纹理与可选自定义采样器；所有 Pass 共享同一份 `@binding(0)` 结构布局保证 SRP Batcher 2.0 跨 Pass 一致性。
- **`@group(2)` Object**：`objects: array<Object>`（在既有 272 B 末尾扩展 `custom_data: array<vec4<f32>, 2>` 共 304 B）+ `lightmap` + `planar_color`。
- **`GBuffer` 协议增量**：保持 4×32-bit（16 B/px）+ `MRT 0 SceneColor` 不变，新增 `SHADING_MODEL_SUBSURFACE = 7u`（`B.rgb=BaseColor`、`B.a=StaticAO`、`C.r=Curvature`、`C.g=Specular`、`C.b=SubsurfaceOpacity`、`D.rgb=sqrt(SubsurfaceColor)`、`D.a=BackScatter`），Lighting Pass 与 Forward Pass 调用同一套次表面散射 BRDF。

#### 实现流程

1. **Shader 离线与编辑期编译流程**
   - 前端读取极简 `.shader.toml` 与 `.wesl` 源码 → 用 `wesl 0.6.0` 解析 AST 抽取注解与邻近 `///` 文档注释 → 校验无未知注解/类型冲突 → 对齐降序重排 `MaterialParams` 并自动填充 `@group(1)` 绑定与内置共享采样器导入 → 剥离自定义注解并合成 6 类标准 Pass 与 `@extra_pass` 包装模块。
   - 作用域推算器对每个合成 Pass 执行 WESL 可达性剥离 + Naga `compact`，自动生成 `inferred_pass_keywords`；若存在 WebGPU 导数一致性违规或单 Pass 活跃纹理超 16 槽，借助 `BasicSourceMap` 直接返回原 `.wesl` 文件行列错误。
   - 变体展开器合并项目所有材质资产的 `EffectiveCompileKey`、管线/画质维度与可选 Stripper 规则，逐个特化并执行 `prune_constant_branches()` + `compact` → 抽取 `ShaderCapabilities` 与 `active_params`/`active_textures` → 按 Blake3 哈希去重后端编译（Web WGSL / DX12 DXIL / Vulkan SPIR-V）→ 写入 `FLXSHD02`（带磁盘 Blake3 内容缓存）。
2. **材质加载、继承热更新与运行时提交流程**
   - 加载/编辑 `.material.toml` v2 时沿 `parent` 链检测循环依赖并校验 `lock_static_switches` 约束 → 合并得到 `ResolvedMaterial` 与 `EffectiveCompileKey` → 通过反向依赖索引在母材质改动时 O(k) 级联刷新所有子材质版本号。
   - `GpuResourceCache` 按 `ShaderEntry.layout` 分配或复用 `MaterialLayoutPool` 槽位，依据 `ReflectedParam` 偏移表自动打包字节流，仅对脏槽执行连续区间 `upload_buffer`；按 `ReflectedTexture` / `ReflectedSampler` 动态组装并按资产单调版本号跨帧缓存 `@group(1)` BindGroup，未赋值贴图按 `default_fallback` 绑定并标记诊断状态。
   - `DynamicMaterial` 修改 Uniform 时仅重写其 SSBO 槽位字节并置脏（零 BindGroup/PSO 重建）；修改贴图时更新槽位引用并重建对应 BindGroup；修改纯光栅态时更新 Draw 状态键走 `PipelineCache` 复用同 Shader；跨状态切换材质槽时可复制同类型同名动态参数到目标继承材质实例。
3. **RenderGraph 渲染分流与 TAA Velocity 流程**
   - `queue.rs` 移除 `is_builtin_lit` 与 `view.custom_vertices` 整帧降级逻辑，全部改查 `ShaderIndex` 返回的 `ShaderCapabilities`：
     - `Shadow` / `PreDepth` / `PlanarDepth`：`can_fallback_default_shadow_depth == true` 的 Draw 直接路由到引擎唯一 `DefaultMaterial` 几何 Shader；否则绑定该材质自身自动派生的对应 Pass（保留 WPO / AlphaClip / PDO 一致性）。
     - `Velocity`：先执行 `SkinCache` 双缓冲蒙皮（保留上一帧与当前帧输出顶点），非蒙皮且 `can_fallback_default_velocity == true` 走 Default Velocity；蒙皮网格走双顶点缓冲 Velocity；`has_wpo == true` 走材质自动派生的 WPO Velocity Pass。
     - `BasePass (GBuffer)` vs `ForwardOpaqueExtras` vs `Transparent`：直接依据 `capabilities.supports_deferred` 与 `blend` 自动分流，支持 Deferred 的自定义 Surface Shader 与内置 `StandardLit` 同 Pass 合批，不支持 Deferred 或 `CustomForward` 的不透明物体仅按 Draw 分流至等深度 `ForwardOpaqueExtras`。
4. **编辑器增量热重载与自动 UI 流程**
   - 编辑器后端监听 `.wesl`/`.shader.toml` 变更或响应静态开关编辑 → 调单 Shader 增量编译接口仅重编目标 Shader 与缺失变体 → 成功后热替换 `ShaderLibrary` 对应条目与 `ShaderUiSchema` 并增量失效相关 PSO/MaterialLayoutPool；失败时保留旧布局或回退 `DefaultMaterial`，并向前端推送 `BasicSourceMap` 精准诊断。
   - 前端 React Inspector 读取 `ShaderUiSchema`、材质继承差量与当前变体 `active_params`/`active_textures`，自动渲染三段式面板；用户关闭静态开关导致已覆盖贴图进入死分支时，面板提示并提供一键清理死贴图引用写回 `.material.toml`。

### 预估改动面

- **`engine/tools/shader-build/`**：新增 `.wesl` 注解与 `///` 文档解析前端、自动参数对齐打包与 `@group(1)` 合成器、标准 Pass 模板合成、自动关键字作用域推算与 `ShaderCapabilities`/存活参数反射、Blake3 IR 去重与 `FLXSHD02` 编码、WebGPU 导数与纹理预算静态校验；移除旧硬编码白名单校验。
- **`engine/assets/shaders/`**：将 `lit.wesl` 拆解为公共无全局态库 `falx::surface`/`shading`/`lighting`/`gbuffer`（扩 `Subsurface`）与标准 Pass 骨架；重写内置 `StandardLit`、`Unlit` 及几何 Default/Velocity/Shadow 2.0 模板，补齐 `skinning.wesl` 双缓冲支持。
- **`engine/runtime/fileloader/`**：升级 `shader.rs` 为 `FLXSHD02` 协议、`MaterialLayout`、`ShaderCapabilities`、`ShaderUiSchema` 与通用 `VariantKey`；升级 `cooked.rs` 为 `FLXMAT02`（支持 `parent` 继承与稀疏覆写）并清理 `FLXMAT01` 历史版本与 `pbr.rs` 单片硬编码结构。
- **`engine/runtime/render/` & `engine/runtime/scene/` & `engine/runtime/gameplay/`**：重构 `cache.rs` 为按 `MaterialLayoutHash` 分池的 `MaterialLayoutPool` 与反射驱动通用打包/动态 BindGroup 缓存（删除 `material_maps.rs` 软纹理滤波与 816 B 固定打包）；升级 `pso.rs` `ShaderIndex` 为通用键值查找并支持运行时纯光栅态切 PSO；重构 `queue.rs` 与各 Feature Pass 接入 `ShaderCapabilities` 分流、Default 几何 Pass 门控、`@group(0)` `UserGlobals` + 4 静态采样器、`@group(2)` `Object.custom_data` 与 `skinning.rs` 双缓冲；新增 `DynamicMaterial`、`RenderCustomData` 与 `Global/View` 参数集合 Gameplay API。
- **`engine/tools/resource-build/` & `engine/tools/cli/`**：支持 `.material.toml` v2 继承链解析、循环与锁开关校验、反向依赖脏传播与发布态剥离 `ShaderUiSchema`；新增 `migrate-materials` 与 `shader-audit` 命令、单 Shader 增量编译 `/api/shaders/compile-one` 路由与多维 Stripper。
- **`engine/editor/`**：彻底替换硬编码 `InspectorPanel.tsx`/`SurfaceControls.tsx`/`PbrControls.tsx` 为反射驱动三段式自动材质面板与 Shader 诊断面板；接入单 Shader 增量热重载、精准行号报错展示、幽灵贴图一键清理与视口 GBuffer/材质调试视图切换。
- **`examples/`**：通过 CLI 迁移全部 5 个 Git 跟踪样例（`small-scene`、`pbr`、`gameplay-ui-demo`、`tiengen-demo`、`college-office`）至 2.0，并新增独立的 2.0 全特性验收样例。
- **测试范围**：编译器单测（注解抽取、对齐打包、自动 Pass 作用域推算、嵌套依赖折叠、WPO/Clip/PDO 门控、Blake3 去重、SourceMap 报错定位）、资产与继承单测（多级继承解析、环检测、锁静态开关、幽灵贴图清理、迁移工具幂等）、运行时渲染单测（Per-Shader-Layout SSBO 脏槽打包、动态 BindGroup 复用、Default 回落路由、DynamicMaterial 零编译改参/切光栅态、双缓冲蒙皮 Velocity）、以及 5 个既有样例 + 2.0 验收样例在 WebGPU / Windows DX12 / Windows PC Vulkan / Android APK 四端自动化构建与离屏/视觉回归。
- **wiki 目标**：新建 `docs/wiki/engine/shader-and-material.md`，并同步更新 `docs/wiki/engine/architecture.md` 与 `docs/wiki/engine/engine.md` 索引。

## 验收

- 单文件 `.wesl` Surface 与多 Pass 自动派生：新增一份含自定义参数、自定义命名贴图及 `eval_surface` 的单 `.wesl` Shader（不手写 `@group(1) @binding` 与多 Pass 入口） → 自动生成 Forward / Deferred / Shadow / PreDepth / Velocity / Planar 变体并在前向与延迟管线一致出图且不触发整帧 Deferred 降级；以 `falx-shader-build` 单测与 2.0 验收样例四端离屏帧校验为证据。
- WPO / AlphaClip / PDO 严格门控 Shadow/Depth Default 回落：同一份支持 `@keyword override USE_WIND: bool` 的 WPO 材质分别实例化 `USE_WIND = false` 与 `USE_WIND = true` → 关闭风摆的变体在 Shadow/PreDepth/Velocity 自动路由到 `DefaultMaterial` 几何 Shader（0 额外几何变体），开启风摆的变体自动走自身 WPO 几何 Pass 使阴影轮廓与变形网格一致且 TAA 无拖影；以 `shader-audit` 报表、渲染管线路由单测与 2.0 验收样例连续帧对比为证据。
- 自动 Keyword 作用域推算与嵌套依赖折叠：在 `.wesl` 中同时声明仅用于着色的关键字（如 `USE_NORMAL_MAP`）、嵌套依赖关键字（`USE_DETAIL_NORMAL` 仅在 `USE_DETAIL` 内）与顶点关键字（`USE_WIND`） → 编译器自动推算 `shadow`/`pre_depth`/`velocity` 不包含 `USE_NORMAL_MAP`，且 `USE_DETAIL = false` 时 `USE_DETAIL_NORMAL` 折叠去重为单份 IR 产物；以编译器单测与 `shader-audit` 输出断言为证据。
- 全链路反射、自由贴图/采样器与零静默回落：自定义 Shader 声明 `Texture2D`、`TextureCube`、`Texture2DArray`、自定义 `@material_sampler` 与非固定名自定义字段 → 运行时通过 `MaterialLayoutPool` 按反射偏移打包、绑定正确硬件纹理与采样器且无 `layer_texels` 软滤波，未绑定贴图按反射声明回退默认占位图并输出诊断而非静默绑定 `views[0]`，超 WebGPU 16 纹理预算在编译期明确报错并给出 `.wesl` 行号；以编译/运行时单测与 2.0 验收样例验证为证据。
- 8 种 Deferred ShadingModel 与 `CustomForward` 完整覆盖：在 2.0 验收样例中同屏放置 `Unlit`、`DefaultLit`、`ClearCoat`、`Cloth`、`Anisotropic`、`Foliage`、`SpecularTint`、`Subsurface`、`Transmission` 玻璃与 `CustomForward` 卡通/水体球体 → Deferred 8 模型在 4×32-bit GBuffer 正确编码并与 Forward 模式视觉一致，`CustomForward` 正确分流至 `ForwardOpaqueExtras` 且不降级主视图 Deferred；以四端渲染验证与 GBuffer 调试视图核查为证据。
- 母材质、多级稀疏继承与运行时 `DynamicMaterial` 边界：构造 3 级母子材质继承链，修改母材质基准参数与子材质静态开关，并在 Gameplay 中使用 `DynamicMaterial` 修改 Uniform、切换 `cull`/`blend`、复制参数切换预制 Mask 溶解子材质，同时写入 `Global/View` 与 `RenderCustomData` → 未覆写子材质实时级联更新，纯参数子材质 0 额外 Shader 编译且 0 BindGroup 重建，被 `lock_static_switches` 锁定的母材质拒绝子材质覆写静态开关，运行时切换光栅态与溶解子材质 0 Shader 编译且无卡顿；以资产/运行时集成测试与 PIE 交互验证为证据。
- 编辑器反射自动 UI、增量热重载与诊断闭环：在编辑器中打开任意内置与自定义 2.0 材质及继承材质、编辑 `.wesl` 并触发语法错误后修复、切换静态开关隐藏已覆写贴图 → Inspector 零硬编码自动生成三段式分组/滑条/`MIXVEC`/通道提示/Override 与 Reset-to-Parent 控件，死分支参数自动隐藏并提供一键清理残留贴图引用，单 `.wesl` 增量热编译实时刷新视口且错误定位到原 `.wesl` 行号并回退 `DefaultMaterial`；以编辑器前后端集成测试与真实浏览器/Windows 原生编辑器操作检查为证据。
- 1.0 清理、存量样例迁移与四端回归：执行 `migrate-materials` 升级全部 5 个 Git 跟踪样例（`small-scene`、`pbr`、`gameplay-ui-demo`、`tiengen-demo`、`college-office`）并移除全部 1.0 路径代码 → 仓库内无 `FLXMAT01` / 816 B 固定打包 / `layer_texels` / 旧硬编码材质面板残留，全部 5 个既有样例与 2.0 验收样例在 WebGPU、Windows DX12、Windows PC Vulkan 与 Android ARM64 Vulkan APK 四端构建与验证全部通过；以 `cargo test`、CLI `export`、四端离屏/APK 校验结果与代码检索核查为证据。
