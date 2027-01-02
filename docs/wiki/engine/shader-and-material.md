> 摘要：本页记录 FalxEngine Shader 与材质 2.0 架构，涵盖 `engine/assets/shaders/` 四分区与 `ShaderDomain`（`FLXSHD02` v7、`COOKER_VERSION` 16 与 `internal/` 全量 V2 化）、单文件 WESL 2.0 标注语法（Surface、自定义后处理 `eval_post` 与非 Surface `@pass` 全统一，含 `@enum_keyword` / `@surface_option` / `@hidden` / `@visible_if` / `@ui_meta` / `@custom_data`）、`StandardLit` 的纹理过滤、玻璃透射与烘焙光照权重、3-bit Stencil 单 RenderPass 延迟着色分发、独立 `SsrFeature` Pass 与 Forward 8 槽 / Forward-Lite 14–16 槽纹理预算、连续 Draw GPU 实例合批、系统/计算/后处理 2A 多 Group 统一封装（`#[derive(GpuUniform)]` WGSL 对齐校验 + `#[rg(group = N)]` `RgPassParams` 双向契约校验）、命名化全局参数集（`settings/shader_globals.toml` → `falx::globals`）、持久化 32 B `RenderCustomData`、RAII 强校验 `DynamicMaterial`/`MaterialInstanceHandle`、`FLXMAT02` 二进制协议、CLI 工具链与全反射驱动编辑器工作台。

# Shader 与材质 2.0

Shader 与材质 2.0 以「单文件 WESL 着色 + 引擎封装 PBR/ShadingModel + 编译器静态反射与双向契约驱动全链路」为核心，彻底移除 1.0 固定 816 B 材质缓冲、`layer_texels`、`FLXMAT01`、遗留 `[passes.*]`/`[variants.*]` 多 Pass 清单与 720 B 单体后处理缓冲。设计依据见 [Shader 与材质 2.0 Spec](../../scope/2026-12-25-shader-material-v2.md)、[Shader/材质与渲染运行时架构重构 Spec](../../scope/2026-12-25-shader-runtime-refactor.md)、[Shader 2.0 枚举关键字与 3-Bit Stencil 延迟着色 Spec](../../scope/2026-12-25-shader-enum-keywords-and-stencil-deferred.md) 与 [引擎层系统与后处理 Shader 统一封装 Spec](../../scope/2026-12-26-unified-system-and-post-shaders.md)，完整演练工程位于 本机的 `examples/shader-material-v2-demo/`。

## 内置 Shader 目录四分区与 `ShaderDomain`

**升级至 `FLXSHD02` v7 必须重编着色器库。** v7 在原有 3472 B [视图常量缓冲](../../../engine/assets/shaders/include/scene_common.wesl)（含 336 B [烘焙光遮挡数据](#烘焙光遮挡)）基础上扩展了编译期静态 `ShaderCapabilities` 标志、自定义后处理 `post_stage`/`post_order` 与编辑器 `ShaderUiSchema.custom_data`/`ui_meta` 字段。[解码器](../../../engine/runtime/fileloader/shader_v2.rs)在 Web、DX12 和 Vulkan 上均拒绝非 v7 版本，即使文件校验和正确也无法混用。用配套的编辑器和构建工具从源码重新生成内置库、工程变体与目标平台发布库，连同匹配的运行时一起更新。[Shader Cook](#独立-shader-cook-与发布合并)会检查缓存对象能否解码。

旧工程沿用 `schema_version = 2` 的材质和原有后处理设置。未指定的各向异性过滤与[局部灯散射](architecture.md#局部灯雾散射)保持关闭。已有的光照图和探针无需重烘。

内置着色器源位于 `engine/assets/shaders/`，按职责拆分为四个目录，不再平铺混放：

| 目录 | 定位 | 典型内容 |
| --- | --- | --- |
| `engine/assets/shaders/include/` | 纯 WESL 公共头文件，由编译器挂载至 `falx::*` 根命名空间（所有 `import falx::*` 零破坏），并自动挂载虚拟模块 `falx::globals` | [scene_common.wesl](../../../engine/assets/shaders/include/scene_common.wesl)、[surface.wesl](../../../engine/assets/shaders/include/surface.wesl)、[gbuffer.wesl](../../../engine/assets/shaders/include/gbuffer.wesl)、[shading.wesl](../../../engine/assets/shaders/include/shading.wesl)、[lighting.wesl](../../../engine/assets/shaders/include/lighting.wesl)、[passes.wesl](../../../engine/assets/shaders/include/passes.wesl)、[post_common.wesl](../../../engine/assets/shaders/include/post_common.wesl) |
| `engine/assets/shaders/surface/` | 面向 3D 材质面板可选的内置 `Surface` 着色器（`ShaderDomain::Surface`，`hidden = false`） | [lit.wesl](../../../engine/assets/shaders/surface/lit.wesl)、[unlit.wesl](../../../engine/assets/shaders/surface/unlit.wesl) |
| `engine/assets/shaders/system/` | 引擎管线内部专用单文件着色器（`System` / `PostProcess` / `Ui` / `Skybox` / `Compute`，`hidden = true`，统一 `@pass(role(...))` + 2 行 `.shader.toml`，共 20 份由 `build.rs` 自动发现并同步注册 `AssetRegistry`） | 核心管线（8 份）：[shadow.wesl](../../../engine/assets/shaders/system/shadow.wesl)、[velocity.wesl](../../../engine/assets/shaders/system/velocity.wesl)、[deferred_lighting.wesl](../../../engine/assets/shaders/system/deferred_lighting.wesl)、[light_tiles.wesl](../../../engine/assets/shaders/system/light_tiles.wesl)、[skinning.wesl](../../../engine/assets/shaders/system/skinning.wesl)、[skybox.wesl](../../../engine/assets/shaders/system/skybox.wesl)、[tone_map.wesl](../../../engine/assets/shaders/system/tone_map.wesl)、[ui.wesl](../../../engine/assets/shaders/system/ui.wesl)；模块化后处理与诊断（12 份）：`post_snapshot`、`post_ao`、[post_ssr.wesl](../../../engine/assets/shaders/system/post_ssr.wesl)、`post_debug_velocity`、`post_atmosphere`、`post_taa`、`post_exposure`、`post_dof`、`post_motion_blur`、`post_bloom`、`post_local_exposure`、`post_color` |
| `engine/assets/shaders/internal/` | 全量纳入 V2 `FLXSHD02` 与 `ShaderIndex`/`PipelineCache` 的自检与回归着色器（`domain(system), hidden`，已退役 `gfx::Shader` / `legacy_shaders` 旁路） | `compute_check.wesl`、`primitive.wesl`、`texture_check.wesl` |

编译器将 `ShaderDomain`（`surface` / `system` / `post_process` / `ui` / `skybox` / `compute`）、`hidden`、`category`、`post_stage`、`post_order`、静态 `ShaderCapabilities` 以及扩展后的 `UiKeywordSchema`/`UiParamSchema.ui_meta`/`UiCustomDataField` 持久化到 `FLXSHD02` v7（[shader_v2.rs](../../../engine/runtime/fileloader/shader_v2.rs)）。全部内置与工程着色器统一采用单文件 `.wesl` + 极简 `.shader.toml`（仅 `uid`/`name`/`source`），旧 `[passes.*]` / `[variants.*]` 清单语法已在编译器中废止。编辑器材质面板 `#mat-shader` 按域分组展示非隐藏 `Surface` 与自定义 `PostProcess`（`eval_post`）着色器，[asset_ops.rs](../../../engine/editor/asset_ops.rs) 允许 `.material.toml` 绑定这两种域，同时在 3D `MeshRenderer` 材质槽位侧严格限制必须为 `Surface` 域材质。

## 单文件 WESL 2.0 编写与自动 Pass 合成

美术或技术美术只需编写单个 `.wesl` 文件与极简 `.shader.toml`（仅声明 `uid`、`name`、`source`），无需手写 `@group(0)`/`@group(1)`/`@group(2)` 绑定槽位、结构体字节对齐或各个几何 Pass 的顶点/片元入口：

- **声明注解**（由 [frontend.rs](../../../engine/tools/shader-build/frontend.rs) 解析）：
  - `@shader(shading_model(...), domain(...), hidden, category("..."), post_stage(...), post_order(...), blend(...), cull(...), depth_write(...), depth_test(...))` 与可选 `@lock_static_switches`：声明渲染域、面板分类、自定义后处理注入阶段/顺序、默认着色模型、渲染状态与是否锁定子材质静态开关。
  - `@material_params struct MaterialParams { ... }`：自由声明材质标量/向量/矩阵参数，支持 `@default(...)`、`@range(min, max)`、`@color`、`@hdr`、`@toggle`、`@enum(...)`、`@mixvec(...)`、`@visible_if(...)`、`@ui_meta(unit(...), step(...), speed(...), log, read_only)` 及 `/// 中文显示名 | group: ... | order: ... | tip: ... | unit: ... | step: ... | speed: ... | log` 文档注释；编译器按 WGSL 对齐规则自动紧凑打包并生成 [MaterialLayout](../../../engine/runtime/fileloader/shader_v2.rs)。
  - `@custom_data struct CustomData { @slot(0 | 1[, swizzle]) ... }`（可选）：为实体上的 32 B `Object.custom_data` 声明命名语义、滑条/取色器/枚举控件与重叠校验；编译期剥离出 WGSL 仅写入编辑器 `ShaderUiSchema.custom_data`（发布包剔除，零运行时开销），供实体检查器直接把 `falx.render_custom_data` 呈现为中文业务参数。
  - `@material_texture`（搭配 `@srgb`/`@linear`、`@default_tex(white|black|flat_normal|gray)`、`@bind_keyword(...)`、`@sampler(...)`、`@visible_if(...)`）支持 `texture_2d<f32>` 与 `texture_2d_array<f32>`，可选 `@material_sampler` 声明自定义采样器。单阶段严格校验 `<= 16` 采样纹理以契合 WebGPU 基线：Deferred BasePass 最多 10 张，普通受光 Forward 最多 **8 张**（引擎占 8 槽），不依赖引擎光照贴图的 `Unlit` 与 `CustomForward` 自动选用 `CANONICAL_V2_FORWARD_LITE_GROUP0`（0 引擎纹理）上限达 **14–16 张**。
  - `@keyword override NAME: bool = false;` 与 `@enum_keyword(DefaultLit(1), ClearCoat(2), ...)` 声明布尔或整型单选静态编译变体开关；支持在 `///` 文档注释中通过 `| labels: Key=显示名, ...` 自定义各枚举项显示标签，并支持组合 `@surface_option`（归入编辑器顶部 `Surface Options` 卡片）、`@hidden`（默认隐藏，仅“显示未激活参数”可见）与 `@visible_if(...)`（支持按枚举选项名如 `SHADING_MODEL == ClearCoat`、`AO_SOURCE == SeparateMap` 以及渲染状态如 `blend == mask`、`cull == none` 控制参数、贴图与开关显隐）。
  - `@extra_pass(name = "...", blend = "...", cull = "...", depth_write = ..., queue_offset = ...)` 可附加多 Pass 效果（例如双 Pass 描边、外发光、毛发壳层，编译期校验同名冲突），在 `Opaque` / `Transparent` 之后按 `queue_offset` 自动合批提交。
- **用户逻辑入口**：
  - `fn eval_surface(in_f: FragmentIn, mat: MaterialParams) -> SurfaceData`（`Surface` 域必需）：填写与管线无关的物理表面参数。
  - `fn eval_vertex(in_v: VertexIn, mat: MaterialParams) -> VertexOut`（可选）：声明顶点世界空间位移（WPO），自动接入所有几何与阴影/速度 Pass。
  - `fn eval_alpha_clip(in_f: FragmentIn, mat: MaterialParams) -> f32`（可选）：轻量化镂空判定，供 `ShadowDepth`/`PreDepth`/`Velocity` 的 AlphaTest 变体复用；省略时自动读取对应参数或材质默认裁剪阈值，不再硬编码 `0.5`。
  - `fn eval_lighting(in_f: FragmentIn, surface: SurfaceData, ctx: LightingContext) -> vec4<f32>`（`CustomForward` 可选）：接管自定义风格化或非物理前向光照。
  - `fn eval_post(in_p: PostIn, mat: MaterialParams) -> vec4<f32>`（`PostProcess` 自定义后处理域必需）：通过 [post_common.wesl](../../../engine/assets/shaders/include/post_common.wesl) 提供的 `PostIn`（`uv`、`pixel`、`size`、`inv_size`、`scene_color`、`depth`、`linear_depth`、`world_pos`、`velocity`、`time`、`weight` 与按需采样辅助函数）编写单 Pass / 链式全屏后处理材质，按 `post_stage(before_transparency | before_tonemap | after_tonemap)` 与 `post_order` 挂载至 Camera `falx.post_process_stack` 或 Volume `custom_post` 栈。
- **自动多 Pass 合成、自定义后处理合成与非 Surface 显式 `@pass` 前端**：
  - `Surface` 域（[synthesize.rs](../../../engine/tools/shader-build/synthesize.rs)）：编译器自动将 `eval_surface` / `eval_vertex` / `eval_alpha_clip` / `eval_lighting` 合成为 `GBuffer`、`Forward`、`ShadowDepth`、`PreDepth`、`PlanarDepth`、`Velocity`（含 `velocity_skinned` `is_skinned=true` 与 Mask 角色）及 `@extra_pass` 入口。
  - `PostProcess` 自定义后处理域（`eval_post`）：合成器按 **2A 多 Group** 生成包装器——`@group(0)` 共享 `view` + `user_globals` + 4 静态采样器 + `post_dispatch`（含 `material_qword_offset`、`weight`、`size`/`inv_size`）+ 按需活跃输入纹理（`scene_color`/`depth_tex`/`velocity_tex`/`gb_a`，未引用项由 Naga 自动裁剪）；`@group(1)` **100% 复用 Surface 的全局 `MaterialHeap` + 反射贴图/采样器布局**。
  - 引擎非 `Surface` 域（`System` / `Compute` / 内置 `PostProcess` / `Skybox` / `Ui`，[frontend.rs](../../../engine/tools/shader-build/frontend.rs) + [v2.rs](../../../engine/tools/shader-build/v2.rs) `compile_non_surface_shader_v2`）：在 `@fragment` / `@vertex` / `@compute` 入口上使用 `@pass(role(...), ...)` 显式声明 Pass，自动推算最小 Keyword 作用域，接入 `[stripper]` 死代码裁剪与增量缓存复用，产出带完整 `minimum_size` 与逐字段偏移反射的 `FLXSHD02` 变体。
- **命名化全局参数集（`settings/shader_globals.toml` → `falx::globals`）**（[shader_globals.rs](../../../engine/runtime/environment/shader_globals.rs)、[inputs.rs](../../../engine/tools/shader-build/v2/inputs.rs)）：工程可在可选文件 `settings/shader_globals.toml` 中声明命名环境着色器参数（`f32`/`vec2`/`vec3`/`vec4`/`color`），打包映射进 `UserGlobals.custom[0..8]` 128 B 空间（零新增绑定槽）。`falx-shader-build` 自动生成虚拟模块 `falx::globals` 供 Surface 与 `eval_post` 通过 `import falx::globals::globals;` 按名读取，并在 Volume 系统中自动注册为 `shader_globals` 组（详见 [Volume 与 ECS 参数绑定](volume-and-binding.md)）。

## 系统、计算与后处理 Shader 统一封装与双向契约

[契约检查](../../../engine/runtime/render/graph/params.rs)逐变体验证深度程序的视图与对象缓冲。表面着色器合成的深度、阴影与速度程序可能与系统程序共用角色名。其额外的组 0 绑定须符合引擎预定布局，组 1 按当前材质布局验证。旧库中刚性深度程序的 `user_globals` 也需通过布局检查。系统程序仍使用自己的绑定声明。

引擎层非 Surface Pass 全部收敛至统一接口，消除各模块手工打包字节、私有 `ComputePipeline` 缓存与静默查表回退：

- **统一 `PipelineCache` 与严格 O(1) `ShaderIndex` 查表**（[pipeline_cache.rs](../../../engine/runtime/render/shader/pipeline_cache.rs)、[index.rs](../../../engine/runtime/render/shader/index.rs)）：`PipelineCache` 通过支持多 Group（`0..N`）的 `ComputePipelineEntry` / `ComputePipelineKey` 统一托管全部 `ComputePipeline`（`skinning`、`build_light_tiles`）与图形管线；`ShaderIndex` 以内容哈希 `signature()` 替代裸指针标识，统一提供严格 `fullscreen_key` / `system_key` / `compute_key` 以及按 `AssetUid` 路由自定义 `PostProcess`（`eval_post`）变体（未知 `role`、未声明 Keyword 或类型不匹配直接返回 `Err`，绝不静默回退）。
- **`#[derive(GpuUniform)]` + 2A 多 Group `#[derive(RgPassParams)]` 双向契约校验**（[lib.rs](../../../engine/macros/render-graph/lib.rs)、[params.rs](../../../engine/runtime/render/graph/params.rs)）：
  - `#[derive(GpuUniform)]` 零外部依赖强制 `#[repr(C)]`、禁止裸 `[f32; 3]` 与非 32-bit/bool 标量、编译期断言 16 字节总对齐与零隐式填充，并补全 WGSL 内部对齐校验（`[f32/u32/i32; 4]`、矩阵及嵌套结构偏移必须 16 B 对齐，`[T; 2]` 必须 8 B 对齐）；核心场景结构 `View`（3472 B）、`UserGlobals`（160 B）、`Object`（192 B）、`ShadowView`（80 B）、`PlanarDepthView`（80 B）与 `PlanarReceivers`（128 B）全部收编为强类型结构纳入字段偏移校验，消除手工字节拼装。
  - `#[derive(RgPassParams)]` 落地 **2A 渐进多 Group 绑定**：支持 `#[rg(group = N)]`（默认 `0`）、`#[rg(uniform_pod = T)]`、`#[rg(read_ps_or_external)]`、`#[rg(storage_read_ps)]`、`#[rg(buffer_or_external)]`、`#[rg(external_storage_read|external_storage_rw)]`、`#[rg(optional)]` 与 `BufferSlice` 子切片绑定；简单自包含滤波保留单 `@group(0)`，依赖 `View`/`UserGlobals` 的 Pass（如 `post_ssr`、`eval_post`）拆为 `@group(0)` 共享 View/Global + `@group(1)` Pass/材质私有；`DeferredLighting`、`Skybox`、`UI`、`Skinning` 均已直接由各自 `RgPassParams` 执行真实绑定，彻底消灭“声明与执行分裂”的幽灵代码；`DrawResources::uniform` 采用稳定池化 UBO 缓冲避免开关效果引发 `FrameBindGroupCache` 抖动。
  - `validate_pass_contract` 执行逐 Group 全量双向集合校验（$R_v \subseteq D$ + $D_{\text{required}} \subseteq \bigcup_v R_v$ + UBO `minimum_size` 与逐字段 `(name, offset)` 精确比对）。运行时在 `ShaderIndex::validate_present_contracts`（加载/热替换着色器库时）自动校验。零 GPU 集成测试 [system_contracts.rs](../../../engine/tools/shader-build/tests/system_contracts.rs) 编译全部 20 份内置系统清单，校验 **38 个角色契约**，含 13 个核心与几何系统角色（含 `shadow`/`velocity`/`pre_depth`/`shadow_clear`）和 25 个模块化后处理角色（含 `post_ssr_trace`、`post_ssr_denoise`、`post_debug_velocity` 与 `post_taa::TAA_REACTIVE`）。
  - [`post_atmosphere.wesl`](../../../engine/assets/shaders/system/post_atmosphere.wesl) 中的 `post_scatter` 和 `post_dust` 读取方向光级联参数，`post_fog` 负责合成。独立的 `post_local_scatter` 与 `post_fog_local` 分别读取主视图及灯表、局部散射纹理。精简库须同时保留这两个局部灯角色才能启用[局部灯雾散射](architecture.md#局部灯雾散射)。
- **独立 `SsrFeature`、模块化后处理与 `CustomPostFeature`**（[post.rs](../../../engine/runtime/render/features/post/post.rs)、[params.rs](../../../engine/runtime/render/features/post/params.rs)、[effects.rs](../../../engine/runtime/render/features/post/effects.rs)、[forward.rs](../../../engine/runtime/render/features/forward/forward.rs)）：
  - SSR 拆出为独立屏幕空间 Pass（[post_ssr.wesl](../../../engine/assets/shaders/system/post_ssr.wesl)，采用 2A 多 Group：`@group(0)` 共享 `View`，`@group(1)` `SsrParamsGpu` + `gb_a`/`gb_c`/`depth_tex`/`velocity`/`history`/`post_sampler`），含 `post_ssr_trace`（默认半分辨率，支持 `RenderQualitySettings::ssr_full_res` 切换全分辨率）与 `post_ssr_denoise`（深度/法线感知双边滤波与上采样，输出单张全分辨率 `ScreenSsr` `Rgba16Float`），在延迟路径插于 `GBuffer BasePass` 后、`TiledLighting` 前；关闭 SSR 或无有效历史帧时零 RT 分配、零 Pass 执行。`DebugViewMode::Velocity`（mode 8）同步迁出为独立极简 `post_debug_velocity` 角色，仅调试视图开启时执行。
  - 原生后处理与自定义 `eval_post` 材质共用 RenderGraph `Blackboard` 上的 `PostChainState`：`CustomPostFeature` 在 `BeforeTransparency` / `BeforeTonemap` / `AfterTonemap` 三个固定注入点按 `post_order` 链式执行，`weight <= 0` 的效果自动跳过零开销。

## Surface 2.0 协议与 8 种延迟 ShadingModel

引擎在 `engine/assets/shaders/include/` 与 `surface/` 中封装统一的表面与 BRDF 公共库，确保同一套 `eval_surface` 在 Deferred、TiledForward 与 Forward 路径下获得一致光照：

| 模块 | 职责 |
| --- | --- |
| [scene_common.wesl](../../../engine/assets/shaders/include/scene_common.wesl) | 定义 3472 B `View`（含 8 个 `planar_receivers` 和 4 个 `baked_occluders`）、160 B `UserGlobals`、192 B `Object`（3×4 `model_rows`/`prev_model_rows` + 3×3 `normal_meta` 位域压缩）及统一变换/位域读取辅助函数 |
| [surface.wesl](../../../engine/assets/shaders/include/surface.wesl) | 定义 `VertexIn`、`VertexOut`、`FragmentIn`、`SurfaceData`、`LightingContext` 与法线/细节/UV 辅助函数 |
| [gbuffer.wesl](../../../engine/assets/shaders/include/gbuffer.wesl) | 定义[固定 5-MRT 布局](architecture.md#主视图与平面捕获的光照路径)、8 种 `ShadingModelID`、两种几何法线编码和轮廓保护深度重建 |
| [shading.wesl](../../../engine/assets/shaders/include/shading.wesl) 与 [lighting.wesl](../../../engine/assets/shaders/include/lighting.wesl) | 无 `var<private>` 全局状态的统一多散射 GGX BRDF、方向性 Specular Occlusion、局部光分块与玻璃折射求值，前向与延迟共用 |
| [passes.wesl](../../../engine/assets/shaders/include/passes.wesl) | 统一声明几何 Pass 规范 `@group(0)` / `@group(2)`，实现 `evaluate_forward_surface` 与 `pack_surface_gbuffer` |
| [deferred_lighting.wesl](../../../engine/assets/shaders/system/deferred_lighting.wesl) | `DEFERRED_SHADING_MODEL` 有 8 个变体。`0` 负责调试视图与通用光照，`1..=7` 各自解码一个模型。Lit 模式在单个 RenderPass 内按 3 位 Stencil 分发活跃模型。`DefaultLit` 特化变体保留 `gb_d` 绑定 |
| [lit.wesl](../../../engine/assets/shaders/surface/lit.wesl) 与 [unlit.wesl](../../../engine/assets/shaders/surface/unlit.wesl) | 内置 2.0 `StandardLit`（已收敛为单选 `@surface_option @enum_keyword SHADING_MODEL`、`@surface_option USE_TRANSMISSION`、`@enum_keyword AO_SOURCE`、隐藏的 `@bind_keyword` 贴图开关与随 `cull == none` 自动推导的 `DOUBLE_SIDED`）与 `Unlit` 单文件 Surface 着色器 |

内置延迟 `ShadingModelID` 只能选一种。可选值为 `0 = Unlit`、`1 = DefaultLit`、`2 = ClearCoat`、`3 = Cloth`（保留 `translucency` 透光滑条）、`4 = Anisotropic`、`5 = Foliage`、`6 = SpecularTint`、`7 = Subsurface`。自定义前向光照（`CustomForward = 255`）与光学透射走 Forward，不占用延迟模型的 Stencil 位。

### 几何法线与着色法线

[前向与延迟几何入口](../../../engine/assets/shaders/include/passes.wesl)使用两条独立的世界空间法线。几何法线来自插值后的 `fin.world_normal`，归一化后，双面材质会将背向观察者的法线翻转。它参与阴影接收偏移、直射光的半球判断与方向性高光遮蔽。着色法线 `surface.normal_ws` 可以包含法线贴图和细节扰动，延迟路径把它写入 `GBufferA.rg`。调试视图 `Normal` 显示这条着色法线。

#### 写入几何法线

`pack_surface_gbuffer` 为 `DefaultLit` 和 `Foliage` 检查 `0.999 < dot(geom_n, geom_n) < 1.001`。通过时将 `GBufferC.a` 的 bit 7（`selective_flag`）置为 1，在已有 `GBufferD` 中保存八面体编码的两个坐标。该位独立于模板缓冲中的模型编号。

| 模型 | `GBufferD` 布局 | 其余通道 |
| --- | --- | --- |
| `DefaultLit`（1） | X、Y 各量化为 16 位。`D.rg` 分别存 X、Y 的高 8 位，`D.ba` 分别存低 8 位 | `C.b` 保存烘焙 `horizon`，`B.a` 保存材质 AO |
| `Foliage`（5） | `D.r` 保留烘焙 `horizon`。X、Y 各量化为 12 位，`D.gb` 分别存高 8 位，`D.a` 的低半字节存 X 的低 4 位，高半字节存 Y 的低 4 位 | `C.b` 保存透光量，`B.a` 保存 `min(surface.ao, horizon)` |

#### 延迟光照读取与回退

[通用变体与模型特化变体](../../../engine/assets/shaders/system/deferred_lighting.wesl)按相同规则检查模型编号和 bit 7。

- `DefaultLit` 的通用光照分支（`0`）和特化变体（`1`）仅在标记有效时读取 `gb_d`，调用 `unpack_geom_normal_16`。
- `Foliage` 的通用光照分支（`0`）和特化变体（`5`）都从 `D.r` 读取 `horizon`。标记有效时，`unpack_geom_normal_12` 使用同一次读取取得的 `D.gba`。

旧版或自定义 GBuffer 写入端未提供几何法线时，应为这两种模型保留 `selective_flag = false`。此时 `DefaultLit` 不依赖 D 的内容，`Foliage` 仍要写 `D.r`。旧版 v6 光照着色器只使用原有通道，无法利用新增的几何法线。几何法线退化或标记未置位时，`reconstruct_geom_normal` 分别沿 X、Y 选取深度最接近中心的有效邻点，重建受轮廓保护的面法线。邻点不足或叉积退化时使用着色法线。

其余受光模型继续使用深度重建，bit 7 仍由各模型解释。`ClearCoat` 用它标识 `D.ba` 中的独立清漆法线，`Cloth` 用它区分 `D.r` 中的光泽强度和 `D.rgba` 中的丝绸参数。`Anisotropic`、`SpecularTint`、`Subsurface` 沿用各自的 D 通道布局。

#### 着色法线与粗糙度

`evaluate_forward_surface` 和 `pack_surface_gbuffer` 在一致控制流中对 `surface.normal_ws` 调用 `dpdxFine`、`dpdyFine`。这样每个 2×2 像素组分别按行和列求差，避免部分后端将同一对梯度复用于整组。

设梯度为 `dx`、`dy`，输入粗糙度为 `r`，高光抗锯齿使用 `variance = min(0.015, 0.08 * (dot(dx, dx) + dot(dy, dy)))`，过滤后粗糙度为 `min(1, sqrt(sqrt(r * r * r * r + variance)))`。前向光照直接使用过滤结果，延迟路径将它写入 `GBufferA.b`。`StandardLit` 的纹理 UV 梯度仍用 `dpdx(uv)`、`dpdy(uv)`，各向异性过滤开关保持独立。

### StandardLit 的纹理过滤与玻璃透射

`USE_ANISOTROPIC_FILTER` 和 `USE_TRANSMISSION` 都是静态关键词，可在材质检查器或 `.material.toml` 的 `[keywords]` 中设置。若玩法只需连续调节透射量，保留玻璃变体，修改 `[params]` 中的 `transmission` 即可。

| 需求 | 设置 | 生效范围 |
| --- | --- | --- |
| 斜视地面、墙面时保留贴图细节 | `USE_ANISOTROPIC_FILTER = true`，默认关闭 | 基色、法线、细节、金属粗糙度、遮蔽与普通自发光贴图使用 `sampler_aniso_repeat`。Mask 的基色 Alpha 裁剪同步切换。自发光序列帧保持线性过滤 |
| 沿切线拉长高光 | `SHADING_MODEL` 选 `Anisotropic`，调整 `anisotropy` 和 `anisotropy_rotation` | 只改变着色模型。可与各向异性纹理过滤独立使用 |
| 让玻璃折射背景 | `USE_TRANSMISSION = true`，`transmission` 大于零 | [队列判定](../../../engine/runtime/fileloader/material_v2.rs)排除没有金属粗糙度贴图的纯金属。贴图可能含非金属像素，着色时逐像素乘以 `1 - metallic` |

[StandardLit](../../../engine/assets/shaders/surface/lit.wesl) 使用引擎的[共享采样器](../../../engine/runtime/render/resource/resource.rs)。各向异性采样器在 Android 上请求 4 倍，其余平台请求 8 倍。优先给掠射角下能看出差异的材质开启。[过滤测试](../../../engine/tools/shader-build/tests/standard_lit_filter.rs)检查默认变体、贴图与采样器配对、表面法线的细导数以及裁切材质的几何 Pass。

透射量描述光穿过表面的比例，Alpha 描述覆盖率。透射生效时，Opaque 像素及通过裁剪的 Mask 像素按完全覆盖处理，Blend 保留 Alpha。三者均进入透明队列，与其他透明物一起按深度排序，不写深度和 GBuffer，也不投实心阴影。透射量回到零时恢复原有队列分类。主视图与镜中玻璃的背景来源见[透射快照与镜中玻璃](architecture.md#透射快照与镜中玻璃)。

### glTF 清漆与透射贴图

[StandardLit](../../../engine/assets/shaders/surface/lit.wesl) 将线性贴图的指定通道乘到材质参数上。无贴图时沿用标量值。启用某层后，给该层任一槽赋图即可。

| 生效条件 | 贴图槽 | 通道 | 调节参数 |
| --- | --- | --- | --- |
| 着色模型为 ClearCoat | `coat_map` | R | 清漆权重 |
| 着色模型为 ClearCoat | `coat_roughness_map` | G | 清漆粗糙度 |
| 启用 `USE_TRANSMISSION` | `transmission_map` | R | 透射量 |
| 启用 `USE_TRANSMISSION` | `thickness_map` | G | 介质厚度 |

导入时使用 UV0，缩放和偏移与基础色一致，旋转为零，采样器使用线性过滤和重复寻址。请把线性遮罩与基础色、自发光、法线和细节图分开。[材质构建器](../../../engine/tools/resource-build/material_v2.rs)会检查这些限制。带贴图的清漆不能与布料或各向异性着色模型叠加。

四槽共用静态开关 `USE_EXTENSION_MAPS`。正常情况下，构建器在解析继承后按已启用层中的有效贴图推导该开关。开启后，每个已启用层都占两个槽，缺图的槽用白图补齐。Forward Full 最多绑定 8 张材质纹理，两层同时生效时至多再用 4 张基础贴图。若超出预算，可把 AO 合并到金属度与粗糙度贴图。

在[材质检查器](../../../engine/editor/ui/src/panels/MaterialInspector2.tsx)中选“清除引用”会让子材质显式解绑该槽，选“重置”或取消该槽的覆盖会恢复父图。[共享开关](../../../engine/editor/ui/src/core/materialSchema.ts)会计入仍在生效的父图，忽略已关闭层中保存的贴图。重新启用该层时，原贴图会再次参与计算。

子材质省略槽位时继承父图，显式解绑时会将全零 UID 写入 TOML，读取时恢复为空值。静态开关已锁定且贴图变体已启用时，清空最后一张图仍保留白图绑定。[运行时换图](../../../engine/runtime/render/material/dynamic.rs)不会开启新的静态变体。若需从纯标量材质切换到有图材质，应预先编译并切换到对应变体。

### 光照图与实时直射的权重

Mask 表面按原始 Alpha 执行裁剪。保留下来的非透射像素在[前向光照](../../../engine/assets/shaders/include/passes.wesl)中按完全覆盖处理，因此与延迟路径一样可接收光照图。[四路径回归](../../../engine/tools/shader-build/tests/dual_state_lightmap.rs)覆盖低于、等于和高于裁剪阈值的像素。

[网格组件](../../../engine/runtime/scene/components/core.rs)的 `lightmap` 按 UV1 取样。`uv_transform` 的前两项是缩放，后两项是偏移。`scale` 解码辐照度，填写正值。指定 `baked_model` 后，[运行时](../../../engine/runtime/render/view/setup.rs)核对烘焙时的世界变换。离开烘焙姿态或贴图尚未就绪时，回退到[辐照度网格与环境光](irradiance-volumes.md#选择每种光照的来源)。

- 每盏灯的 `baked_diffuse` 表示光照图已包含的漫反射直射比例。光照图生效时，[实时漫反射直射](../../../engine/assets/shaders/include/lighting.wesl)乘以 `1 - baked_diffuse`。仅烘反弹光时保留默认值 0，该灯的漫反射直射已全部烘入时设为 1。无有效光照图时保留全部实时直射。镜面高光仍由运行时求值。
- 世界的 [`baked_lighting_blend`](irradiance-volumes.md#让一组灯的反弹光随开关变化) 同步切换双态光照图、辐照度和[局部镜面反射](reflection-probes.md)。实时灯强与发光材质需由玩法同步修改。

设置 `dual_state = true` 时，一张线性二维纹理左半存 A，右半存 B。两半等宽且各自按压缩块对齐，共用页内 UV 变换、`scale` 和 Alpha 遮蔽值。设辐照度为 `E`，RGB 存 `sqrt(E / scale)`。[采样函数](../../../engine/assets/shaders/include/passes.wesl)将每个半页的采样边界内收半个纹素，固定读取零级 mip，先平方解码再混合，端点仅读取对应半页。[格式检查](../../../engine/runtime/fileloader/cooked.rs) · [Cook 校验](../../../engine/tools/resource-build/cook.rs) · [四条光照路径的校准用例](../../../engine/tools/shader-build/tests/dual_state_lightmap.rs)

[环境 Cook](../../../engine/tools/resource-build/ibl.rs)为 `sky.hdr` 查找同目录下可选的 `sky.hdr.irradiance.bin` 和 `sky.hdr.reflections.bin`。[缓存键](../../../engine/tools/resource-build/registry.rs)包含这两份二进制的内容摘要。旁边的 `.bin.json` 是[样例烘焙工具](../../../engine/tools/after_rain/common_bake.py)核对静态输入摘要、探针文件摘要与灯组的记录，通用 Cook 与运行时不要求这份文件。自建管线需自行验证场景是否过期及两态灯组是否一致。

### 烘焙光遮挡

在编辑器的层级树中选中带有“烘焙光遮挡”组件的可见实体，在场景工具栏的“视口显示”中开启“灯光辅助”。橙色实线框表示作用范围，青色虚线框表示达到设定遮挡强度的区域。全硬边或任意一对羽化带相接、重叠时，只显示外框。按 G 可隐藏辅助线，进入 Play 后自动隐藏。

给带变换的实体添加 [`BakedLightOccluder`](../../../engine/runtime/scene/components/core.rs)（`falx.baked_light_occluder`）。盒子随实体和父级变换，按受光点的位置衰减盒内所有相关表面的烘焙漫反射。要让门内一块固定区域随关门变暗，可像本机样例《雨后巷口》一样，给独立实体添加组件，由玩法改变 `weight`。同一区域内的地面和门框都会受影响，无法单独扣除某个光源。

`half_extents` 是沿实体局部轴的半长，默认各 1 米。`feather_min` 和 `feather_max` 分别控制从负轴面与正轴面向内的羽化距离，默认各 0.1 米。距离为零时包含边界，盒外保持原亮度。默认 `weight` 与 `lightmap_strength` 均为 1。若还要影响动态物体收到的烘焙光，将 `irradiance_strength` 从默认值 0 调高。

[运行时](../../../engine/runtime/render/baked_light_occlusion.rs)按各视图的视锥与裁切面筛选有效区域，每个视图最多保留 4 个。优先保留 `priority` 较高的区域，同优先级按分区和实体标识稳定排序。主相机与平面捕获各自选取。重叠区域的剩余亮度相乘。盒内无羽化处，若 `weight = 0.5`、`lightmap_strength = 0.75`，该区域保留 `1 - 0.5 × 0.75 = 62.5%` 的光照图亮度。

[着色器](../../../engine/assets/shaders/include/scene_common.wesl)读取 `View` 字节偏移 3136 处的 `baked_occlusion`。四个 `u32` 依次为区域数、通道位掩码和两个保留零值。位 0 控制光照图，位 1 控制辐照度体。偏移 3152 起的 `baked_occluders` 每槽 80 B，前三行把世界坐标变换至各轴范围为 `[-1, 1]` 的局部盒。后两行的 XYZ 为按半长归一化的负、正面羽化距离，W 分别为两通道强度乘以 `weight`。空槽清零，无有效区域时两通道保持原值。

遮挡作用于[光照图](../../../engine/assets/shaders/include/passes.wesl)解码并混合后的线性 RGB 和[辐照度体](../../../engine/assets/shaders/include/irradiance_volume.wesl)的正、背面照度。光照图 Alpha、探针置信度、环境光回退、实时直射与镜面项保持原值。平面捕获仍会反映画面中表面受光的变化。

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
   - 内置 StandardLit 的 [Forward 查找](../../../engine/runtime/render/shader/index.rs)优先命中精确变体。精简启动库缺少组合时，先尝试保留 `USE_TRANSMISSION`、`USE_ALPHA_MASK` 与 `USE_PLANAR_CLIP` 的基础玻璃变体，再走默认回退。依赖额外贴图或双面设置时，仍应随项目打包精确变体。

## 独立 Shader Cook 与发布合并

[Shader Cook](../../../engine/tools/cli/shader_cook.rs) 以 Shader 为单位生成单条目 `FLXSHD02` 文件。内置 Surface 和 System 使用引擎的 `build/shader-cache/<platform>/`，工程 Shader 使用工程的 `.falx/cache/shaders/<platform>/`。索引按 UID 与请求的变体组合查找对象。命中时验证编译器版本、平台与质量、清单和源文件内容、[WESL 解析器实际读取的模块](../../../engine/tools/shader-build/v2/inputs.rs)及产物摘要。修改公共模块会使依赖它的条目失效。只有材质关键字组合变化时，Surface 可复用相同 Pass 及关键字取值的编译结果。

[Web 编辑器](../../../engine/editor/ui/src/core/shaderDelivery.ts) 启动时使用随应用构建的内置库。工程请求 `GET /api/shaders/manifest?base=1` 取得 System、Lit 和 Unlit 的项目变体清单。[编辑器流送队列](../../../engine/editor/web/asset_stream.rs) 按各世界实际持有的材质租约汇总 Surface UID。网格准备系统持有已解析材质的 CPU 租约，几何和纹理另持有 GPU 租约。材质从缓存重新启用时同样更新需求。需要新的自定义程序时按 `?uid=<uid>` 补取。热更新与整批重试用 `include` 指定仍在使用的程序。材质面板查询候选列表，只有当前检查的材质额外持有需求。Windows 编辑器通过原生宿主获取签名基础库和单程序补丁。

浏览器对比当前 Wasm 中已装入的条目，仅对缺失或有变化的对象发起 GET。服务端协商 Brotli 或 gzip。浏览器按解压后的 SHA-256 核对文件。基础清单整批提交，单个程序可独立更新。Web 客户端使用 `no-store`，批量下载失败时暂时保留本批已验证的部分以便重试。成功装入后释放这些下载数据。

[发布打包](../../../engine/tools/cli/project_assets.rs) 按目标平台、光照路径和材质关键字筛选变体，复用对应的 Cook 文件，去掉编辑器 UI Schema，按 Stage Blob 摘要去重并重映射索引，生成一个发布库。Web、Windows 和 Android 沿用各自的打包方式。客户端仍按设备与可见绘制列表创建 GPU 管线。

## 网格档位与材质槽

[MeshDefinition](../../../engine/runtime/scene/components/mesh_definition.rs)保存逻辑模型 UID、局部包围盒、稳定材质槽、各档几何和默认 LOD 参数。每档的 `ranges` 按绘制次序列出槽 ID，允许重复、重排和省略。[模型源文件](../../../engine/tools/resource-build/mesh_source.rs)位于 `assets/meshes/<uid>.mesh.toml`。导入几何时生成，重导入按稳定槽保留名称、默认材质、单档例外和 LOD 参数。多档模型可独立编排，场景里的 `falx.mesh_renderer.mesh` 只指向这份逻辑模型。不同实例可分别指定 `material_overrides`、距离倍率和范围。

例如 LOD0 有 Body、Weapon 两个槽，LOD1 的绘制段顺序相反。为 Weapon 配置一次材质即可跨档复用。若只有 LOD1 需要低成本的身体材质，给 Body 增加 `lod = 1` 的覆盖。目标几何没有的槽不会产生读取，清除例外后恢复继承。

每份逻辑模型在 `[lod]` 中保存一组默认参数，`[[levels]]` 逐档保存几何 UID 和绘制段对应的槽位。实例可以复用同一份数值规则并单独覆盖材质。不同几何或材质的模型也能共享相同的选档规则。[检查器](../../../engine/editor/service/world_events.rs)通过模型描述符解析每档的槽位与来源，读取运行时规则的阈值、实例倍率、目标档、当前档与预取档。选中实体不会为浏览其他档位申请常驻资源。

在本机 `world-streaming-demo` 的中央塔模型源文件中，`[lod]` 的距离阈值为 40、100、200 米，`[[slots]]` 定义共享槽 `main`。`[[levels]]` 的出现顺序依次对应 LOD0、LOD1、LOD2。三档的 `ranges` 都是 `["main"]`。近档引用球体并继承默认材质，后两档引用同一份立方体，各自用 `exceptions` 指定不同材质。`world.scene.toml` 中 `CentralTower_Detail` 的渲染组件只存模型 UID。只改一座塔的某一档可参考 `sublevels/outpost_west.scene.toml` 对 `main` 的实例覆盖。

[槽位解析](../../../engine/runtime/scene/components/mesh_definition.rs)逐绘制段查找玩法覆盖、实例覆盖、模型单档例外和共享默认值。玩法与实例各自优先匹配具体档位。没有材质时走回退。缺少稳定槽的导入绘制段通过几何 UID 和段号区分。模型描述随地图文件中的局部表到达，目标档不使用的槽无需申请贴图。

[地图检查器](../../../engine/editor/ui/src/panels/inspector/MeshRendererInspector.tsx)在共享区按稳定槽列出材质。下方选择全部或单档查看阈值、几何、绘制段、有效材质和来源。目标、预取、当前档和已绑定几何分别展示。切换查看范围只改变界面。显式预览才打开资产，编辑实例覆盖、恢复继承与撤销通过地图事务提交。编辑模型默认值时单独读取源文件，保存时按文件哈希检查冲突。先保存地图上的待提交修改，刷新后所有引用该模型的实例使用新默认值。

[渲染准备](../../../engine/runtime/scene/streaming/lod_cut.rs)先读所选几何，再解析实际命中的材质。需要的贴图来自已解析材质的纹理绑定。材质继承关系用于构建，父材质 UID 不会作为贴图下载。切档时保留上一份可用的绑定，目标几何、材质和纹理满足各自阶段后再提交。只做 CPU 骨骼采样不触发这条绘制链。

### 烘焙光照和反射

[场景组件](../../../engine/runtime/scene/components/core.rs)把模型、光照贴图和平面反射分开保存。`MeshRenderer` 处理槽位、阴影与渲染层，`Lightmap` 对应 `falx.lightmap`，记录贴图 UID、UV 变换、强度、双状态标记和可选的烘焙矩阵。`PlanarReflection` 对应 `falx.planar_reflection`，记录平面方程。没有附件的实体不占用这两列。检查器可分别增删和撤销。脚本复制整套外观时需分别同步这两个组件，模板缺少的附件也要在目标上清除。

[渲染同步](../../../engine/runtime/render/sync.rs)保留世界仿射变换，提交绘制时才需要法线矩阵。只改平移时复用法线，线性部分改变后重新求逆转置，退化时回退单位矩阵。[绘制准备](../../../engine/runtime/render/view/setup.rs)检查光照贴图维度和双状态支持，缺少可用贴图时将烘焙权重设为零。

旧场景可用[组件迁移工具](../../../engine/tools/migrate_cell_components.py)检查。先在工程副本执行 `python -B engine/tools/migrate_cell_components.py --check --diff <工程目录>`，核对实体和字段。用 `--write` 替换 `--check --diff` 转换，随后复查。若源字段与独立组件冲突，先按报出的文件与实体解决冲突，再重新构建地图。

## 从材质到绘制管线

在[GPU 驱动路径](gpu-driven-rendering.md)中，兼容批次核对编译变体、完整管线、`StencilRef`、各组实际绑定及几何页。可索引材质参数允许按实例变化，更换材质纹理、采样器或灯图页仍会拆批。适用的原生程序另有[顶点拉取入口](../../../engine/tools/shader-build/v2/cluster.rs)，通过 Group 3 找回源顶点和实例引用。无法安全拉取的范围保留完整实例或原有绘制。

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
- **`@group(0)`（视图与 Pass 资源）**　[Surface](../../../engine/assets/shaders/include/passes.wesl) 与 [Deferred 光照](../../../engine/assets/shaders/system/deferred_lighting.wesl) 共用 3472 B `View` 布局（8 个 `planar_receivers` 变换槽从字节 2880 开始，尾部为[烘焙光遮挡](#烘焙光遮挡)）。独立 `SsrFeature` 落地后，`@group(0)` 纹理槽位大幅瘦身：
  - **Forward Full（`CANONICAL_V2_FORWARD_GROUP0`）**：移除原 `b8..b10` 三张 SSR 反射源纹理，合并为单张 `b8 screen_ssr`（延迟路径下透明/前向物体直接采样，前向回退路径绑定 `black_view` 回退 IBL/探针），引擎占用由 10 槽降至 **8 槽**，材质贴图上限提升至 **8 张**；`b12` 为 160 B `user_globals`，`b13..b16` 为 4 个静态采样器。
  - **Forward Lite（`CANONICAL_V2_FORWARD_LITE_GROUP0`）**：不依赖引擎光照贴图的 `Unlit` 与 `CustomForward` 自动选用精简组，仅包含 `view`、`user_globals` 与 4 个静态采样器（**0 引擎纹理**），材质可用槽位达 **14–16 张**。
  - **Deferred 光照**：`deferred_lighting.wesl` 移除 `reflection_velocity`、`reflection_history` 与重型光线步进循环，保留 `reflection_depth` 重建世界坐标并采样单张 `screen_ssr`，连同 `GBufferA..D` 与 `plane0..3` 总采样纹理降至 **15/16**；`b12` 为 `deferred_params`，`b17` 为 4 槽 `planar_receivers`。
  - **Forward 与 Deferred 光照**　可选的[辐照度网格](irradiance-volumes.md#数据与运行时)与[局部反射图集](reflection-probes.md#数据与运行时)共用 [`@group(0) @binding(22)`](../../../engine/assets/shaders/include/irradiance_volume.wesl) 的只读存储缓冲。缺少两类数据时[绑定全零占位缓冲](../../../engine/runtime/render/features/forward/forward.rs)。网格在前，图集在后，`View.probe_min.w` 是以 16 字节向量计的图集偏移，`View.probe_max.w` 是两态混合权重。[光照图](../../../engine/assets/shaders/include/passes.wesl)单独使用 `@group(2) @binding(1)` 的二维纹理。
  - [方向光级联](../../../engine/assets/shaders/include/scene_common.wesl)使用独立的 `@group(0) @binding(23)` uniform。只有[反射信息](../../../engine/runtime/fileloader/shader_v2.rs)中的组号、槽位、名称 `sun_cascades`、类型和最小尺寸 448 B 均匹配时才识别该绑定。Forward Full 按需追加它，沿用原有纹理预算。[原生着色器编译](../../../engine/tools/shader-build/assets/native.rs)和运行时共享布局计算，避免改变旧 DXIL 中后续组的常量缓冲寄存器编号。旧接收端的降级规则见[阴影图集与局部更新](architecture.md#阴影图集与局部更新)。
  - [共享光照循环](../../../engine/assets/shaders/include/lighting.wesl)直接索引 uniform 中的 `view.lights[i]` 和 `view.areas[i]`。将整个 `View` 按值传给动态索引循环可能导致后端复制整张灯表。[Vulkan 片元回归测试](../../../engine/tools/shader-build/tests/light_uniform_access.rs)检查 StandardLit 前向和系统延迟的 SPIR-V。
- **`@group(1)`（Material 级，全局单缓冲 `MaterialHeap` + 100% 反射驱动）**：引擎不再按每个 `MaterialLayout` 独占独立 SSBO，而是由 [heap.rs](../../../engine/runtime/render/material/heap.rs) 维护全局唯一的持久化 `MaterialHeap`（`@group(1) @binding(0) var<storage, read> material_heap: array<vec4<u32>>`，16 B 块粒度分段空闲链表回收，跨布局扩容与脏 qword 连续区间合并上传，稳态帧零上传）。编译器自动生成 `falx_load_material(base_qword: u32) -> MaterialParams`，运行时将材质在堆中的 `qword_offset` 写入 Slot 1 `DrawInstance.material_index`，使任意不同步长的 Surface 与 `eval_post` 着色器共享同一全局材质堆并收敛 `@group(1)` 绑定组（仅按 `(layout_key, heap_gen, active_textures, active_samplers)` 缓存）。
- **`@group(2)`（Object 级，192 B 精确 3×64 B Cache Line）与连续 Draw GPU 实例合批**：按 `view_key` 持久化的 `PersistentObjectStorage`（[object_storage.rs](../../../engine/runtime/render/scene_draw/object_storage.rs)）每槽位为 **192 字节**（3×4 仿射 `model_rows` 48 B + 3×3 `normal_meta` 含 `.w` 槽位的 `baked_scale`/`flags_bits: u32`/`excluded_lights: u32` 48 B + 3×4 `prev_model_rows` 48 B + `lightmap_uv` 16 B + 逐实体 `custom_data` 32 B，由独立可选持久化组件 [`RenderCustomData`](../../../engine/runtime/scene/scene.rs) `falx.render_custom_data` 与 `set_entity_custom_data` 同步；未挂载实体 0 字节场景开销、渲染侧填零）。配合 Vertex Buffer Slot 1（`VertexStepMode::Instance`，`@location(7) draw_ids: vec2<u32>`）传递 `(object_index, material_qword_offset)`；[setup.rs](../../../engine/runtime/render/view/setup.rs) 与 [draw.rs](../../../engine/runtime/render/scene_draw/draw.rs) 将相邻相同 `(pipeline_idx, stencil_ref, material_group_idx, object_group_idx, VB/PrevVB/IB/first_index/index_count/base_vertex)` 且 `instance_slot` 连续的 Draw 合并为单次 `draw_indexed(..., first..(first + count))`，因此修改标量 `MaterialHeap` 槽位或实体 `RenderCustomData` 均**不破坏** `@group(1)` 复用与连续实例合批。

## 材质 2.0 继承模型、动态实例化与二进制格式

- **稀疏多层继承**（[material_v2.rs](../../../engine/runtime/fileloader/material_v2.rs) 与 [resource-build/material_v2.rs](../../../engine/tools/resource-build/material_v2.rs)）：`.material.toml` 采用 `schema_version = 2`，支持任意深度 `parent = "<uid>"` 继承链（母材质 → 子材质 → 孙材质，最大深度 32，强制检测环依赖）。`MaterialInheritanceGraph::resolve` 全调用点接入真实 Shader `default_render_state` 与 `@lock_static_switches`，严格校验 3+ 层继承链的中间层锁；`MaterialRenderState::queue_offset` 接入 `FilterSubmeshMeta::queue_priority`。子材质仅记录稀疏覆写项；修改母材质时通过 `reverse_dependents` 自动增量重编全部后代材质。
- **RAII 强校验动态实例化（`DynamicMaterial` / `MaterialInstanceHandle`）**（[dynamic.rs](../../../engine/runtime/render/material/dynamic.rs) 与 [gameplay/api.rs](../../../engine/runtime/gameplay/api.rs)）：导出兼容别名 `pub type MaterialInstanceHandle = DynamicMaterial`，内部采用稀疏覆写层 + 惰性缓存，支持 `resolve_param` / `ParamId` 预解析与基于 `MaterialLayout` 的参数/贴图/采样器名称和类型强校验（错误字段名或类型返回明确 `Err`，不再静默丢弃）；提供批量事务修改 `edit(|m| ...)`（单次加锁合并标脏）与标量直写 `MaterialHeap` 快路径避免重复克隆参数表；修改 `cull == None` 时检测当前变体是否激活 `DOUBLE_SIDED` 并提示改用 `swap_material_copying_params`；实现 `Drop` 向 `AssetStore` 投递待回收队列，由帧末渲染同步自动释放 CPU 槽位与 GPU `MaterialHeap` 空闲块，消除动态材质泄漏。
- **二进制持久化协议与构建优化**：
  - `FLXSHD02` v7（[shader_v2.rs](../../../engine/runtime/fileloader/shader_v2.rs)）：紧凑二进制 Shader 库，包含 Blake3 去重后的裸 `WGSL`/`DXIL`/`SPIR-V` Stage Blob 表、含 `ShaderDomain`/`hidden`/`category`/`post_stage`/`post_order` 与静态 `ShaderCapabilities`（`material_v2.rs` 彻底去除对 `StandardLit` 参数/贴图名的硬编码）的 Shader 元数据/变体表、可选编辑器 `ShaderUiSchema`（含 `UiKeywordOption`、`surface_option`、关键字 `hidden`/`visible_if`、`ui_meta` 与 `custom_data`）与尾部 32 字节 Blake3 完整性校验。Android 目标的 `spirv-opt -O` 覆盖全部自定义 Surface 与 `deferred_lighting`；DXIL 编译缓存归口至 `build/shader-cache/dxil/`；Web 导出消除 `player/shaders.fshader` 与 `game.fpak` 双份冗余。
  - `FLXMAT02`（[material_v2.rs](../../../engine/runtime/fileloader/material_v2.rs)）：Cook 展平后的材质资产，携带 `shader_uid`、`parent_uid`、`MaterialRenderState`、`keywords`（含由 `cull == none` 自动推导的 `DOUBLE_SIDED`）、`params`、`textures`、`samplers` 与 `EffectiveCompileKey` 哈希。解码器拒绝遗留 `FLXMAT01`。[资源 Cook 版本](../../../engine/tools/resource-build/cook.rs)为 **16**（含 Cook 期 glTF 幽灵贴图自动清理）。
- **CLI 工具链**：
  - `falx migrate-materials --project <dir>`（[migrate_materials.rs](../../../engine/tools/cli/migrate_materials.rs)）：将 1.0 `.material.toml` 无损离线迁移为 2.0 `.material.toml`。
  - `falx shader-audit --project <dir>`（[shader_audit.rs](../../../engine/tools/cli/shader_audit.rs)）：输出全工程 Shader 变体数、Blake3 去重率、各 Pass 自动推算作用域、静态 Default 回退 vs 自定义 WPO/AlphaClip 路由清单，以及 `FLXSHD02` 体积统计。

## 全反射驱动编辑器工作台与单 Shader 增量热重载

- **零硬编码 Auto-UI 与工作台补全**：由 [MaterialInspector2.tsx](../../../engine/editor/ui/src/panels/MaterialInspector2.tsx)、[ShaderInspector.tsx](../../../engine/editor/ui/src/panels/ShaderInspector.tsx)、[MeshRendererInspector.tsx](../../../engine/editor/ui/src/panels/inspector/MeshRendererInspector.tsx)、[materialSchema.ts](../../../engine/editor/ui/src/core/materialSchema.ts) 与 [propertySchema.ts](../../../engine/editor/ui/src/core/propertySchema.ts) 读取 `FLXSHD02` v7 内嵌 `ShaderUiSchema` 动态渲染：
  - `MaterialInspector2`：顶部 `Surface Options` 渲染 `@surface_option` 枚举/开关与中文标签，支持 `@visible_if`、`@ui_meta` 单位/步长/对数滑条透传、`@material_sampler` 编辑、`DepthCompareOp::Equal` 深度测试、`Texture2DArray` 槽位筛选与维度不匹配诊断、母/子材质覆写高亮与单字段重置、继承链锁态禁用、非活跃幽灵贴图清理与 sRGB 不匹配修复、地图编辑器材质 Undo/Redo，以及加载自定义 Shader Schema 期间消除回退 `StandardLit` 的闪烁。
  - `MeshRendererInspector` 与 `RenderCustomData`：嵌入编辑共享材质时显示警示条并提供一键「为当前实体创建子材质实例」（自动生成稀疏子 `.material.toml`、挂载并支持 Undo）；实体检查器挂载 `falx.render_custom_data` 时自动按当前实体 Shader 的 `@custom_data` Schema 渲染中文控件（无注解时回退 `slot0`/`slot1` 双 `vec4` 拖拽）。
  - `ShaderInspector`：展示完整变体表、Default 回退 vs WPO/AlphaClip 审计明细、`MaterialHeap` 字节偏移与 `@group(1)` 绑定表、反向引用材质列表（可点击直达），以及支持多错误列表与源码定位片段的 `ShaderCompileDiagnostic`。
- **单 Shader 增量热重载闭环与防泄漏**：[工程服务](../../../engine/tools/cli/project_server.rs)提供 `GET /api/shaders/watch`（Windows 原生监视同步纳入 `engine/assets/shaders/` 内置变更）与 `GET /api/shaders/<uid>/inspect`；`ShaderInspector` 按当前宿主动态选择目标而非硬编码 `vulkan`；未保存切换静态 Keyword 时按需补编单变体；`browser.rs` 在 `prepare_replacement` 后直接接管预热缓存；`WgpuDevice::cache` 补全热重载代际清理；贴图热替换自动调用 `invalidate_texture_groups` 失效对应 `@group(1)` 绑定组。编译失败时保留当前库，诊断包含多条错误路径、行列号与源码片段。
- **视口 GBuffer / 材质调试模式**：主工具栏内置调试视图下拉框，可一键切换 `Lit` / `BaseColor` / `Normal` / `Roughness` / `Metallic` / `AO` / `ShadingModel` / `Velocity`（由独立 `post_debug_velocity` 呈现） / `Overdraw` 实时排查着色与 GBuffer 打包结果。
