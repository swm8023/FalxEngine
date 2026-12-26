> 摘要：本页记录 FalxEngine Shader 与材质 2.0 架构，涵盖 `engine/assets/shaders/` 四分区与 `ShaderDomain`（`FLXSHD02` v4）、单文件 WESL 2.0 标注语法（Surface 与非 Surface `@pass` 全统一，含 `@enum_keyword` / `@surface_option` / `@hidden` / `@visible_if`）、收敛后的 `StandardLit` 与 3-bit Stencil 单 RenderPass 延迟着色分发（`Depth24PlusStencil8` + `DepthOnly` SRV）、系统/计算/后处理管线统一封装（`PipelineCache` 统一图形与计算管线、`#[derive(GpuUniform)]` + `RgPassParams` 双向契约校验、10 个模块化后处理着色器与 `PostChainState`）、自动 Keyword 作用域推算、几何 Pass 回退、按需匹配变体与创建 PSO、RHI 一等 `gpu::ShaderModule`、全局单缓冲 `MaterialHeap` 与 192 B `Object` 四级拆频 SRP Batcher 2.0、母材质/多层继承与零重编 `DynamicMaterial`、`FLXMAT02` 二进制协议、CLI 工具链与全反射驱动编辑器 Auto-UI。

# Shader 与材质 2.0

Shader 与材质 2.0 以「单文件 WESL 着色 + 引擎封装 PBR/ShadingModel + 编译器静态反射与双向契约驱动全链路」为核心，彻底移除 1.0 固定 816 B 材质缓冲、`layer_texels`、`FLXMAT01`、遗留 `[passes.*]`/`[variants.*]` 多 Pass 清单与 720 B 单体后处理缓冲。设计依据见 [Shader 与材质 2.0 Spec](../../scope/2026-12-25-shader-material-v2.md)、[Shader/材质与渲染运行时架构重构 Spec](../../scope/2026-12-25-shader-runtime-refactor.md)、[Shader 2.0 枚举关键字与 3-Bit Stencil 延迟着色 Spec](../../scope/2026-12-25-shader-enum-keywords-and-stencil-deferred.md) 与 [引擎层系统与后处理 Shader 统一封装 Spec](../../scope/2026-12-26-unified-system-and-post-shaders.md)，完整演练工程位于 [shader-material-v2-demo](../../../examples/shader-material-v2-demo/project.toml)。

## 内置 Shader 目录四分区与 `ShaderDomain`（`FLXSHD02` v4）

内置着色器源位于 `engine/assets/shaders/`，按职责拆分为四个目录，不再平铺混放：

| 目录 | 定位 | 典型内容 |
| --- | --- | --- |
| `engine/assets/shaders/include/` | 纯 WESL 公共头文件，由编译器挂载至 `falx::*` 根命名空间（所有 `import falx::*` 零破坏） | [scene_common.wesl](../../../engine/assets/shaders/include/scene_common.wesl)、[surface.wesl](../../../engine/assets/shaders/include/surface.wesl)、[gbuffer.wesl](../../../engine/assets/shaders/include/gbuffer.wesl)、[shading.wesl](../../../engine/assets/shaders/include/shading.wesl)、[lighting.wesl](../../../engine/assets/shaders/include/lighting.wesl)、[passes.wesl](../../../engine/assets/shaders/include/passes.wesl)、[post_common.wesl](../../../engine/assets/shaders/include/post_common.wesl) |
| `engine/assets/shaders/surface/` | 面向 3D 材质面板可选的内置 `Surface` 着色器（`ShaderDomain::Surface`，`hidden = false`） | [lit.wesl](../../../engine/assets/shaders/surface/lit.wesl)、[unlit.wesl](../../../engine/assets/shaders/surface/unlit.wesl) |
| `engine/assets/shaders/system/` | 引擎管线内部专用单文件着色器（`System` / `PostProcess` / `Ui` / `Skybox` / `Compute`，`hidden = true`，统一 `@pass(role(...))` + 2 行 `.shader.toml`） | 核心管线：[shadow.wesl](../../../engine/assets/shaders/system/shadow.wesl)、[velocity.wesl](../../../engine/assets/shaders/system/velocity.wesl)、[deferred_lighting.wesl](../../../engine/assets/shaders/system/deferred_lighting.wesl)、[light_tiles.wesl](../../../engine/assets/shaders/system/light_tiles.wesl)、[skinning.wesl](../../../engine/assets/shaders/system/skinning.wesl)、[skybox.wesl](../../../engine/assets/shaders/system/skybox.wesl)、[tone_map.wesl](../../../engine/assets/shaders/system/tone_map.wesl)、[ui.wesl](../../../engine/assets/shaders/system/ui.wesl)；模块化后处理（10 个）：`post_snapshot`、`post_ao`、`post_atmosphere`、`post_taa`、`post_exposure`、`post_dof`、`post_motion_blur`、`post_bloom`、`post_local_exposure`、`post_color` |
| `engine/assets/shaders/internal/` | 自检与回归验证着色器（不面向用户） | `clear_color.wesl`、`compute_check.wesl` |

编译器将 `ShaderDomain`（`surface` / `system` / `post_process` / `ui` / `skybox` / `compute`）、`hidden`、`category` 以及扩展后的 `UiKeywordSchema`（`options` 枚举名/显示标签、`surface_option`、`hidden`、`visible_if`）持久化到 `FLXSHD02` v4（[shader_v2.rs](../../../engine/runtime/fileloader/shader_v2.rs)）：全部内置与工程着色器统一采用单文件 `.wesl` + 极简 `.shader.toml`（仅 `uid`/`name`/`source`），旧 `[passes.*]` / `[variants.*]` 清单语法已在编译器中废止并直接报错提示迁移。编辑器材质面板 `#mat-shader` 仅展示 `domain === "surface" && !hidden` 的着色器（按内置 / 工程自定义分类分组），[asset_ops.rs](../../../engine/editor/asset_ops.rs) 在后端同步拦截非 `Surface` 着色器写入 3D 材质。

## 单文件 WESL 2.0 编写与自动 Pass 合成

美术或技术美术只需编写单个 `.wesl` 文件与极简 `.shader.toml`（仅声明 `uid`、`name`、`source`），无需手写 `@group(0)`/`@group(1)`/`@group(2)` 绑定槽位、结构体字节对齐或各个几何 Pass 的顶点/片元入口：

- **声明注解**（由 [frontend.rs](../../../engine/tools/shader-build/frontend.rs) 解析）：
  - `@shader(shading_model(...), domain(...), hidden, category("..."), blend(...), cull(...), depth_write(...), depth_test(...))` 与可选 `@lock_static_switches`：声明渲染域、面板分类、默认着色模型、渲染状态与是否锁定子材质静态开关。
  - `@material_params struct MaterialParams { ... }`：自由声明材质标量/向量/矩阵参数，支持 `@default(...)`、`@range(min, max)`、`@color`、`@hdr`、`@toggle`、`@enum(...)`、`@mixvec(...)`、`@visible_if(...)` 及 `/// 中文显示名 | group: ... | order: ... | tip: ...` 文档注释；编译器按 WGSL 对齐规则自动紧凑打包并生成 [MaterialLayout](../../../engine/runtime/fileloader/shader_v2.rs)。
  - `@material_texture`（搭配 `@srgb`/`@linear`、`@default_tex(white|black|flat_normal|gray)`、`@bind_keyword(...)`、`@sampler(...)`、`@visible_if(...)`）支持 `texture_2d<f32>` 与 `texture_2d_array<f32>`，可选 `@material_sampler` 声明自定义采样器。单阶段严格校验 `<= 16` 采样纹理（Forward 最多 6 张材质贴图，Deferred 最多 10 张材质贴图）以契合 WebGPU 基线。
  - `@keyword override NAME: bool = false;` 与 `@enum_keyword(DefaultLit(1), ClearCoat(2), ...)` 声明布尔或整型单选静态编译变体开关；支持在 `///` 文档注释中通过 `| labels: Key=显示名, ...` 自定义各枚举项显示标签，并支持组合 `@surface_option`（归入编辑器顶部 `Surface Options` 卡片）、`@hidden`（默认隐藏，仅“显示未激活参数”可见）与 `@visible_if(...)`（支持按枚举选项名如 `SHADING_MODEL == ClearCoat`、`AO_SOURCE == SeparateMap` 以及渲染状态如 `blend == mask`、`cull == none` 控制参数、贴图与开关显隐）。
  - `@extra_pass(name = "...", blend = "...", cull = "...", depth_write = ..., queue_offset = ...)` 可附加多 Pass 效果（例如双 Pass 描边、外发光、毛发壳层），在 `Opaque` / `Transparent` 之后按 `queue_offset` 自动合批提交。
- **用户逻辑入口**：
  - `fn eval_surface(in_f: FragmentIn, mat: MaterialParams) -> SurfaceData`（必需）：填写与管线无关的物理表面参数。
  - `fn eval_vertex(in_v: VertexIn, mat: MaterialParams) -> VertexOut`（可选）：声明顶点世界空间位移（WPO），自动接入所有几何与阴影/速度 Pass。
  - `fn eval_alpha_clip(in_f: FragmentIn, mat: MaterialParams) -> f32`（可选）：轻量化镂空判定，供 `ShadowDepth`/`PreDepth`/`Velocity` 的 AlphaTest 变体复用。
  - `fn eval_lighting(in_f: FragmentIn, surface: SurfaceData, ctx: LightingContext) -> vec4<f32>`（`CustomForward` 可选）：接管自定义风格化或非物理前向光照。
- **自动多 Pass 合成与非 Surface 显式 `@pass` 前端**：
  - `Surface` 域（[synthesize.rs](../../../engine/tools/shader-build/synthesize.rs)）：编译器自动将 `eval_surface` / `eval_vertex` / `eval_alpha_clip` / `eval_lighting` 合成为 `GBuffer`、`Forward`、`ShadowDepth`、`PreDepth`、`PlanarDepth`、`Velocity` 及 `@extra_pass` 入口。
  - 非 `Surface` 域（`System` / `Compute` / `PostProcess` / `Skybox` / `Ui`，[frontend.rs](../../../engine/tools/shader-build/frontend.rs) + [v2.rs](../../../engine/tools/shader-build/v2.rs) `compile_non_surface_shader_v2`）：在 `@fragment` / `@vertex` / `@compute` 入口函数上使用 `@pass(role(...), vertex(...), cull(...), blend(...), depth_write(...))` 显式声明 Pass，配合 `@keyword` / `@enum_keyword` 自动推算每个 Pass 实际引用的最小 Keyword 作用域（如 `post_bloom` 的 `ENABLE_FLARE` 仅作用于 `post_bright`，`post_color` 的 `FILMIC` / `OUTPUT_SRGB` 分别作用于 `post_color` / `post_final`），跳过材质 `@group(1)` ABI 注入并产出带完整 `minimum_size` 与字段偏移反射的 `FLXSHD02` 变体。

## 系统、计算与后处理 Shader 统一封装与双向契约

引擎层非 Surface Pass 全部收敛至统一接口，消除各模块手工打包字节、私有 `ComputePipeline` 缓存与静默查表回退：

- **统一 `PipelineCache` 与严格 O(1) `ShaderIndex` 查表**（[pipeline_cache.rs](../../../engine/runtime/render/shader/pipeline_cache.rs)、[index.rs](../../../engine/runtime/render/shader/index.rs)）：`PipelineCache` 通过 `ComputePipelineKey` 统一托管全部 `ComputePipeline`（`skinning`、`build_light_tiles`）与图形管线；`ShaderIndex` 移除旧 `post_key` 魔术状态表及各 Pass 散落缓存字段，统一提供严格 `fullscreen_key` / `system_key` / `compute_key`（未知 `role`、未声明 Keyword 或类型不匹配直接返回 `Err`，绝不静默回退）。
- **`#[derive(GpuUniform)]` + `#[derive(RgPassParams)]` 双向契约校验**（[lib.rs](../../../engine/macros/render-graph/lib.rs)、[params.rs](../../../engine/runtime/render/graph/params.rs)）：
  - `#[derive(GpuUniform)]` 零外部依赖强制 `#[repr(C)]`、禁止裸 `[f32; 3]` 与非 32-bit/bool 标量、编译期断言 16 字节对齐且零隐式填充，生成 `as_bytes()` 与 `UniformLayout` 字段偏移表。
  - `#[derive(RgPassParams)]` 支持 `#[rg(uniform_pod = T)]`、`#[rg(read_ps_or_external)]`、`#[rg(external_storage_read|external_storage_rw)]`、`#[rg(optional)]` 并生成 `collect_schema`，配合 `common::add_fullscreen_pass` / `add_fullscreen_pass_with_state` / `add_compute_pass` 复用跨帧 `FrameBindGroupCache`。
  - `validate_pass_contract` 执行双向集合校验（逐变体完整性 $R_v \subseteq D$ + 跨变体死/拼写错误防线 $D_{\text{required}} \subseteq \bigcup_v R_v$ + UBO `minimum_size` 与逐字段 `(name, offset)` 精确比对）。运行时在 `ShaderIndex::validate_present_contracts`（加载/热替换着色器库时）自动校验；零 GPU 集成测试 [system_contracts.rs](../../../engine/tools/shader-build/tests/system_contracts.rs) 编译全部 18 份内置系统清单并全量校验 27 个内建角色（7 核心系统/计算/UI/天空盒 + 20 模块化后处理 Pass）。
- **模块化后处理管线与 `PostChainState`**（[post.rs](../../../engine/runtime/render/features/post/post.rs)、[params.rs](../../../engine/runtime/render/features/post/params.rs)、[effects.rs](../../../engine/runtime/render/features/post/effects.rs)）：移除单体 `post.wesl`、720 B `build_uniforms` 与封闭 `PostSlot` 枚举；10 个独立后处理着色器共用 [post_common.wesl](../../../engine/assets/shaders/include/post_common.wesl)，每个启用的 `RenderFeature` 按需上传自身小体积 `GpuUniform` 与创建瞬态纹理，仅通过发布在 RenderGraph `Blackboard` 上的 `PostChainState` 衔接色彩链与可选辅助纹理（`auto_exposure`、`bloom_glow`、`local_guided`）。

## Surface 2.0 协议与 8 种延迟 ShadingModel

引擎在 `engine/assets/shaders/include/` 与 `surface/` 中封装统一的表面与 BRDF 公共库，确保同一套 `eval_surface` 在 Deferred、TiledForward 与 Forward 路径下获得一致光照：

| 模块 | 职责 |
| --- | --- |
| [scene_common.wesl](../../../engine/assets/shaders/include/scene_common.wesl) | 定义 3136 B `View`（含 `planar_receivers: array<PlanarReceiver, 8>`）、160 B `UserGlobals`、192 B `Object`（3×4 `model_rows`/`prev_model_rows` + 3×3 `normal_meta` 位域压缩）及统一变换/位域读取辅助函数 |
| [surface.wesl](../../../engine/assets/shaders/include/surface.wesl) | 定义 `VertexIn`、`VertexOut`、`FragmentIn`、`SurfaceData`、`LightingContext` 与法线/细节/UV 辅助函数 |
| [gbuffer.wesl](../../../engine/assets/shaders/include/gbuffer.wesl) | 固定 5-MRT 紧凑 GBuffer 协议（`SceneColor` + 4×32-bit `GBufferA..D`，物理 20/24 B/px，WebGPU 计费 40 B/sample），编码 8 种 `ShadingModelID`（`0..7`）与轮廓保护几何法线重建 |
| [shading.wesl](../../../engine/assets/shaders/include/shading.wesl) 与 [lighting.wesl](../../../engine/assets/shaders/include/lighting.wesl) | 无 `var<private>` 全局状态的统一多散射 GGX BRDF、方向性 Specular Occlusion、局部光分块与玻璃折射求值，前向与延迟共用 |
| [passes.wesl](../../../engine/assets/shaders/include/passes.wesl) | 统一声明几何 Pass 规范 `@group(0)` / `@group(2)`，实现 `evaluate_forward_surface` 与 `pack_surface_gbuffer` |
| [deferred_lighting.wesl](../../../engine/assets/shaders/system/deferred_lighting.wesl) | 通过 `override DEFERRED_SHADING_MODEL: i32 = 0` 编译 8 个变体（`0` = DebugView / 通用回退，`1..=7` = 单模型特化变体，其中 `1 = DefaultLit` 在编译期彻底剥离 `gb_d` 绑定）；单 RenderPass 内按 3-bit 硬件 Stencil 模板测试只遍历当前视图活跃着色模型；同时支持 GBuffer/材质调试视图（`BaseColor`/`Normal`/`Roughness`/`Metallic`/`AO`/`ShadingModel`/`Velocity`） |
| [lit.wesl](../../../engine/assets/shaders/surface/lit.wesl) 与 [unlit.wesl](../../../engine/assets/shaders/surface/unlit.wesl) | 内置 2.0 `StandardLit`（已收敛为单选 `@surface_option @enum_keyword SHADING_MODEL`、`@surface_option USE_TRANSMISSION`、`@enum_keyword AO_SOURCE`、隐藏的 `@bind_keyword` 贴图开关与随 `cull == none` 自动推导的 `DOUBLE_SIDED`）与 `Unlit` 单文件 Surface 着色器 |

8 种内置延迟 `ShadingModelID` 分配如下：`0 = Unlit`、`1 = DefaultLit`、`2 = ClearCoat`、`3 = Cloth`（保留 `translucency` 透光滑条）、`4 = Anisotropic`、`5 = Foliage`、`6 = SpecularTint`、`7 = Subsurface`；所有延迟模型严格单选（移除 `USE_CLEARCOAT` 与跨模型清漆叠加，前向与延迟 100% 一致，也不再隐式将 `DefaultLit` 提升为 `SpecularTint`）；光学玻璃折射（`USE_TRANSMISSION`）与自定义前向光照（`CustomForward = 255`）自动路由至前向通道且不占用 Stencil 位。

### 3-Bit Stencil 单 RenderPass 延迟分发与 `Depth24PlusStencil8`

主视图与平面反射深度缓冲四端统一采用 4 B/px `gfx::Format::Depth24PlusStencil8`（[features.rs](../../../engine/runtime/render/features/features.rs)，阴影图 `SHADOW_DEPTH` 保持 `Depth32Float`）：

- **Stencil 位宽规划**：低 3 位（`bits [2:0]`，`read_mask = 0x07`、`write_mask = 0x07`）存储 `ShadingModelID`（`0..=7`）；高 5 位（`bits [7:3]`，`mask = 0xF8`）预留给未来描边、Decal、SSSS 等模板特性。
- **DepthOnly SRV 自动适配**：`RenderGraph`（[execute.rs](../../../engine/runtime/render/graph/execute.rs)）对所有 `has_stencil()` 深度纹理的着色器读取自动缓存并返回 `TextureAspect::Depth`（`wgpu::TextureAspect::DepthOnly`）视图，而深度附件保持 `TextureAspect::All`，全面满足 WebGPU / Vulkan / DX12 校验规则。
- **三阶段单 Pass 流程**：
  1. `PrePass` 通过 `use_depth_stencil(..., WriteClear(1.0))` 同时清零 Depth = `1.0` 与 Stencil = `0`（天空与未绘制区域天然为 `0`）。
  2. `GBuffer` BasePass（[forward.rs](../../../engine/runtime/render/features/forward/forward.rs)、[planar.rs](../../../engine/runtime/render/features/planar/planar.rs)）以 `use_depth_readonly_stencil_write` 复用 PrePass 深度做 Early-Z，启用 `StencilMode::BasePassWrite3Bit` 并由 `IndexedDrawSubmitter` 下发静态 `set_stencil_reference(sm_id)`，同时在 `CompiledRendererList.active_shading_models`（`u8` 位图）中统计裁剪后实际存活的模型集合。
  3. `TiledLighting` 在**单个物理 RenderPass** 内以 `use_depth_readonly` 绑定只读深度模板附件并同时采样 `DepthOnly` SRV（且可与紧随其后的 `ForwardOpaqueExtras`、`Skybox` 自动合批留在移动端 TBDR 片上内存）：`Lit` 模式下仅循环 `active_shading_models` 置位的模型 `1..=7`，切换对应 `DEFERRED_SHADING_MODEL` 特化 PSO（`StencilMode::LightingTest3Bit`、`Compare::Equal`、`read_mask = 0x07`、`write_mask = 0x00`）+ `set_stencil_reference(id)` 全屏绘制；`DebugViewMode != Lit` 时走无模板测试的变体 `0`（`Blend::Replace`）直接可视化诊断通道。

## 自动 Keyword 作用域推算、默认几何 Pass 回退与变体裁剪

[scope.rs](../../../engine/tools/shader-build/scope.rs) 与 [stripper.rs](../../../engine/tools/shader-build/stripper.rs) 通过编译器 IR 静态分析消除人工维护 keyword 作用域与变体爆炸的负担：

1. **自动 Pass 级作用域推算**：在 WESL AST + Naga IR 层面从每个 Pass 入口点反向追踪可达依赖，自动求出该 Pass 实际引用的最小 Keyword 集合（例如着色期开关 `USE_TIP_TINT` / `SHADING_MODEL` / `AO_SOURCE` 自动排除出 `ShadowDepth`/`PreDepth`/`Velocity`），并将其持久化到 `ShaderEntry.inferred_pass_keywords`。
2. **Naga `process_overrides` + `compact` + Blake3 级联去重**：按每个材质实际生效的 `(shader_uid, EffectiveCompileKey)` 特化编译并裁剪死代码与嵌套死分支，再按 Stage 产物 Blake3 摘要去重到 `ShaderLibraryV2.blobs`；未被引用的贴图、采样器与参数自动从 `bindings` 剥离。
3. **严格 Default 几何 Pass 回退门控**（[index.rs](../../../engine/runtime/render/shader/index.rs)）：
   - 仅当编译器 IR 静态反射证明当前生效变体满足 `!has_wpo && !has_alpha_clip && !has_pdo && !is_transparent` 时，`ShadowDepth` / `PreDepth` / `PlanarDepth` / `Velocity` 才回退复用引擎共享默认管线（[shadow.wesl](../../../engine/assets/shaders/system/shadow.wesl) 与 [velocity.wesl](../../../engine/assets/shaders/system/velocity.wesl)），零重复编译且最大化 PSO 合批。
   - 一旦某变体激活 WPO（如 `USE_WIND = true`）、AlphaClip（`Mask`）或 PDO，引擎自动路由至该 Shader 自身合成的对应几何 Pass，保证阴影、深度与运动向量与真实变形/镂空一致。
   - 蒙皮网格速度通道通过双缓冲（`current_skinned_vb` Slot 0 + `prev_skinned_vb` Slot 2 `@location(8)`）由 `velocity_skinned_opaque` 产出准确蒙皮运动向量。
4. **发布包裁剪**。[本地打包](../../../engine/tools/cli/project_assets.rs)和[云发布](../../../engine/tools/cli/release.rs)从 `.material.toml` 继承链和 glTF/GLB 子材质收集实际关键词，发布时省去编辑器 UI Schema。选择 `deferred` 时，内置 Lit 和 Unlit 的普通不透明及 Mask 材质在平面捕获的深度阶段完成裁剪，因此无需额外请求 `USE_PLANAR_CLIP=true` 的 Forward。透明、透射和自定义材质仍保留裁剪组合。多个材质使用相同关键词时取需求并集。
   - 保留常规 Forward，用于设备回退、原生播放器 `--lighting-path` 覆写和超出延迟光照支持数量的反射面等情况。编辑器、`shader-audit` 和其他光照路径保留完整请求集。裁剪按编译请求执行，最终字节码数量还受各 Pass 的关键词作用域和 Stage 去重影响。

## 独立 Shader Cook 与发布合并

[Shader Cook](../../../engine/tools/cli/shader_cook.rs) 以 Shader 为单位生成单条目 `FLXSHD02` 文件。内置 Surface 和 System 使用引擎的 `build/shader-cache/<platform>/`，工程 Shader 使用工程的 `.falx/cache/shaders/<platform>/`。索引按 UID 与请求的变体组合查找对象。命中时验证编译器版本、平台与质量、清单和源文件内容、[WESL 解析器实际读取的模块](../../../engine/tools/shader-build/v2/inputs.rs)及产物摘要。修改公共模块会使依赖它的条目失效。只有材质关键字组合变化时，Surface 可复用相同 Pass 及关键字取值的编译结果。

[Web 编辑器](../../../engine/editor/ui/src/core/shaderDelivery.ts) 启动时使用随应用构建的内置库。工程请求 `GET /api/shaders/manifest?base=1` 取得 System、Lit 和 Unlit 的项目变体清单。[编辑器流送队列](../../../engine/editor/web/asset_stream.rs) 按各世界实际持有的材质租约汇总 Surface UID。网格准备系统持有已解析材质的 CPU 租约，几何和纹理另持有 GPU 租约。材质从缓存重新启用时同样更新需求。需要新的自定义程序时按 `?uid=<uid>` 补取。热更新与整批重试用 `include` 指定仍在使用的程序。材质面板查询候选列表，只有当前检查的材质额外持有需求。Windows 编辑器通过原生宿主获取签名基础库和单程序补丁。

浏览器对比当前 Wasm 中已装入的条目，仅对缺失或有变化的对象发起 GET。服务端协商 Brotli 或 gzip。浏览器按解压后的 SHA-256 核对文件。基础清单整批提交，单个程序可独立更新。Web 客户端使用 `no-store`，批量下载失败时暂时保留本批已验证的部分以便重试。成功装入后释放这些下载数据。

[发布打包](../../../engine/tools/cli/project_assets.rs) 按目标平台、光照路径和材质关键字筛选变体，复用对应的 Cook 文件，去掉编辑器 UI Schema，按 Stage Blob 摘要去重并重映射索引，生成一个发布库。Web、Windows 和 Android 沿用各自的打包方式。客户端仍按设备与可见绘制列表创建 GPU 管线。

## 网格档位与材质槽

`MeshRenderer` 保存基础网格、后续档位的 `lod_meshes` 和 `material_overrides`。单档模型不要求额外的 LOD 组件。LOD 决定当前目标档，几何文件描述绘制段及各段使用的稳定 `slot_id`。同一网格可以使用多个材质，多个绘制段也可以共享一个槽。

例如 LOD0 有 Body、Weapon 两个槽，LOD1 的绘制段顺序相反。为 Weapon 配置一次材质即可跨档复用。若只有 LOD1 需要低成本的身体材质，给 Body 增加 `lod = 1` 的覆盖。目标几何没有的槽不会产生读取，清除例外后恢复继承。

[槽位解析](../../../engine/runtime/fileloader/cooked.rs)按玩法覆盖、组件覆盖、旧版位置数组、网格默认材质的顺序取值。在同一层内优先查询指定档位的覆盖。旧数组中的空位仍保留原索引。网格成品用版本 5 保存槽位，旧模型按兼容路径读取。

[渲染准备](../../../engine/runtime/scene/streaming/lod_cut.rs)先读所选几何，再解析实际命中的材质。需要的贴图来自已解析材质的纹理绑定。材质继承关系用于构建，父材质 UID 不会作为贴图下载。切档时保留上一份可用的绑定，目标几何、材质和纹理满足各自阶段后再提交。只做 CPU 骨骼采样不触发这条绘制链。

## 从材质到绘制管线

| 时机 | 工作和缓存范围 |
| --- | --- |
| 加载或替换 Shader 库 | [ShaderIndex](../../../engine/runtime/render/shader/index.rs) 建立程序索引和独立的表面能力索引。优先读取 GBuffer 反射，缺少对应记录时读取普通 Forward 反射。替换库后重建索引并清理旧的管线缓存。 |
| 收集材质 | [FrameQueue](../../../engine/runtime/render/view/queue.rs) 按 `effective_compile_key` 共享静态配置。这个键包含 Shader UID、静态关键词和 Mask、透明分类。反射信息用于分队列和判断默认几何 Pass 能否复用。 |
| 首次需要某个 Pass | [FrameRendererLists](../../../engine/runtime/render/view/setup.rs) 只处理裁剪后存活的列表。材质自有程序在首次使用该 Pass 时匹配并缓存变体索引，带平面裁剪的 Forward 单独缓存。列表从已就绪的实际管线取得 `@group(0)` 布局。 |
| 提交绘制 | [PipelineCache](../../../engine/runtime/render/shader/pipeline_cache.rs) 用程序索引、颜色与深度格式、采样数、剔除、混合和深度状态等组成的 `PipelineKey` 查表。切换剔除模式可复用程序，材质参数和贴图内容更新无需重新匹配变体。 |

交互帧在获取交换链图像前检查必要的系统管线。材质 PSO 缺失时，[RHI](../../../engine/runtime/rhi/wgpu/pipeline_jobs.rs) 在原生任务池或 WebGPU 异步路径创建管线。同一帧每个等待中的键只请求一次。当前视图内对应子网格的深度和颜色一起等待，其他就绪物体继续绘制。缺少投影物时，[阴影图](../../../engine/runtime/render/features/shadow/shadow.rs)保留纹理并在下一帧重绘。纯离屏帧使用同步创建。

## 四级拆频、全局单缓冲 `MaterialHeap`、192 B `Object` 与 RHI `ShaderModule`

所有 2.0 几何 Pass 共用统一的三组绑定契约（[shader_v2.rs](../../../engine/runtime/fileloader/shader_v2.rs) `effective_layout_groups_v2`），`@group(3)` 预留扩展：

- **RHI 一等 `gpu::ShaderModule` 句柄**（[gpu.rs](../../../engine/runtime/rhi/api/gpu.rs) 与 [pipeline_cache.rs](../../../engine/runtime/render/shader/pipeline_cache.rs)）：`Device::create_shader_module` 返回一等 `gpu::ShaderModule` 句柄，`WgpuDevice` 以句柄 ID 键值化 PSO，彻底移除旧 `Vec<ShaderModule>` 线性源码/字节码扫描；`PipelineCache` 按 Stage 32 字节 Blake3 摘要 O(1) 复用 `gpu::ShaderModule`。
- **`@group(0)`（Global / View / Pass 级，每 Pass 仅绑一次）**：沿用 Canonical Pass 绑定（`0..11`，`View` UBO 现为 **3136 B**，尾部含 `planar_receivers: array<PlanarReceiver, 8>` 侧表），固定追加 `@binding(12) user_globals`（160 B，供风场、全局湿滑度、时间等脚本写入）与 `@binding(13..16)` 4 个引擎静态采样器（`sampler_linear_repeat`、`sampler_linear_clamp`、`sampler_nearest_clamp`、`sampler_aniso_repeat`）。
- **`@group(1)`（Material 级，全局单缓冲 `MaterialHeap` + 100% 反射驱动）**：引擎不再按每个 `MaterialLayout` 独占独立 SSBO，而是由 [heap.rs](../../../engine/runtime/render/material/heap.rs) 维护全局唯一的持久化 `MaterialHeap`（`@group(1) @binding(0) var<storage, read> material_heap: array<vec4<u32>>`，16 B 块粒度分段空闲链表回收，跨布局扩容与脏 qword 连续区间合并上传，稳态帧零上传）。编译器自动生成 `falx_load_material(base_qword: u32) -> MaterialParams`，运行时将材质在堆中的 `qword_offset` 写入 Slot 1 `DrawInstance.material_index`，使任意不同步长的 Surface Shader 共享同一全局材质堆并收敛 `@group(1)` 绑定组（仅按 `(layout_key, heap_gen, active_textures, active_samplers)` 缓存）。
- **`@group(2)`（Object 级，192 B 精确 3×64 B Cache Line）**：按 `view_key` 持久化的 `PersistentObjectStorage`（[object_storage.rs](../../../engine/runtime/render/scene_draw/object_storage.rs)）将对象结构从 304 B 精简为 **192 字节**（3×4 仿射 `model_rows` 48 B + 3×3 `normal_meta` 含 `.w` 槽位的 `baked_scale`/`flags_bits: u32`/`excluded_lights: u32` 48 B + 3×4 `prev_model_rows` 48 B + `lightmap_uv` 16 B + 逐实体 `custom_data` 32 B；平面反射接收器移至 `View.planar_receivers[8]`，仅在 `flags_bits[15:8]` 占 8-bit 索引），配合 Vertex Buffer Slot 1（`VertexStepMode::Instance`，`@location(7) draw_ids: vec2<u32>`）在四端一致传递 `(object_index, material_qword_offset)`。

## 材质 2.0 继承模型、动态实例化与二进制格式

- **稀疏多层继承**（[material_v2.rs](../../../engine/runtime/fileloader/material_v2.rs) 与 [resource-build/material_v2.rs](../../../engine/tools/resource-build/material_v2.rs)）：`.material.toml` 采用 `schema_version = 2`，支持任意深度 `parent = "<uid>"` 继承链（母材质 → 子材质 → 孙材质，最大深度 32，强制检测环依赖）。子材质仅记录稀疏覆写项；修改母材质时通过 `MaterialInheritanceGraph::reverse_dependents` 自动增量重编全部后代材质。祖先或 Shader 声明 `lock_static_switches = true` 时禁止后代修改静态 Keyword。
- **零编译动态实例化（`DynamicMaterial`）**（[dynamic.rs](../../../engine/runtime/render/material/dynamic.rs) 与 [gameplay/api.rs](../../../engine/runtime/gameplay/api.rs)）：`DynamicMaterial` 归属 `render/material/`，Rust 玩法脚本可在运行时通过 `create_dynamic_material` 创建轻量化材质实例，直接修改任意 Uniform 参数、贴图槽或安全渲染状态（`cull` / `depth_write` / `depth_test` / `queue_offset` / `blend` 组内切换）且零 Shader 编译；需要切换静态 Keyword（如从不透明切换为溶解 AlphaMask）时，调用 `swap_material_copying_params` 自动切换至预编译目标材质并按同名字段自动拷贝当前参数值。
- **二进制持久化协议**：
  - `FLXSHD02` v4（[shader_v2.rs](../../../engine/runtime/fileloader/shader_v2.rs)）：紧凑二进制 Shader 库，包含 Blake3 去重后的裸 `WGSL`/`DXIL`/`SPIR-V` Stage Blob 表、含 `ShaderDomain`/`hidden`/`category` 的 Shader 元数据/变体表（含逐变体静态 `ShaderCapabilities.shading_model`）、可选编辑器 `ShaderUiSchema`（含 `UiKeywordOption`、`surface_option`、关键字 `hidden`/`visible_if`）与尾部 32 字节 Blake3 完整性校验。
  - `FLXMAT02`（[material_v2.rs](../../../engine/runtime/fileloader/material_v2.rs)）：Cook 展平后的材质资产，携带 `shader_uid`、`parent_uid`、`MaterialRenderState`、`keywords`（含由 `cull == none` 自动推导的 `DOUBLE_SIDED`）、`params`、`textures`、`samplers` 与 `EffectiveCompileKey` 哈希，`COOKER_VERSION = 11`；解码器显式拒绝遗留 `FLXMAT01`。
- **CLI 工具链**：
  - `falx migrate-materials --project <dir>`（[migrate_materials.rs](../../../engine/tools/cli/migrate_materials.rs)）：将 1.0 `.material.toml` 无损离线迁移为 2.0 `.material.toml`。
  - `falx shader-audit --project <dir>`（[shader_audit.rs](../../../engine/tools/cli/shader_audit.rs)）：输出全工程 Shader 变体数、Blake3 去重率、各 Pass 自动推算作用域、静态 Default 回退 vs 自定义 WPO/AlphaClip 路由清单，以及 `FLXSHD02` 体积统计。

## 全反射驱动编辑器工作台与单 Shader 增量热重载

- **零硬编码 Auto-UI**：编辑器彻底删除旧 `SurfaceControls`、`PbrControls` 与底部杂烩“功能开关”卡片，改由 [MaterialInspector2.tsx](../../../engine/editor/ui/src/panels/MaterialInspector2.tsx)、[ShaderInspector.tsx](../../../engine/editor/ui/src/panels/ShaderInspector.tsx)、[materialSchema.ts](../../../engine/editor/ui/src/core/materialSchema.ts) 与 [propertySchema.ts](../../../engine/editor/ui/src/core/propertySchema.ts) 读取 `FLXSHD02` v4 内嵌的 `ShaderUiSchema` 动态渲染：标注 `@surface_option` 的核心枚举/开关（如 `SHADING_MODEL`、`USE_TRANSMISSION`）自动归入顶部 `Surface Options` 卡片并以中文枚举标签渲染；`@hidden` 贴图开关与自动派生的 `DOUBLE_SIDED` 默认隐藏并由贴图绑定/`cull == none` 自动联动；支持按枚举选项名与渲染状态（`blend == mask`、`cull == none`）求值的 `@visible_if` 条件显隐、母/子材质覆写高亮与单字段重置、继承链锁态禁用、非活跃幽灵贴图一键清理以及贴图 sRGB/Linear 色彩空间不匹配一键修复。
- **单 Shader 增量热重载与精准报错**。[工程服务](../../../engine/tools/cli/project_server.rs)提供 `GET /api/shaders/watch` 和 `GET /api/shaders/<uid>/inspect`。Web 端使用下述清单。原生编辑器和兼容调用仍可使用 `POST /api/shaders/compile` 与 `POST /api/shaders/compile-one?uid=<uid>&target=web|dx12|vulkan`。编译失败时保留当前库，诊断包含源码路径与行列号。
- **视口 GBuffer / 材质调试模式**：主工具栏内置调试视图下拉框，可一键切换 `Lit` / `BaseColor` / `Normal` / `Roughness` / `Metallic` / `AO` / `ShadingModel` / `Overdraw` 实时排查着色与 GBuffer 打包结果。
