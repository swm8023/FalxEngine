> 摘要：本页记录 FalxEngine Shader 与材质 2.0 架构，涵盖单文件 WESL 2.0 标注语法、Surface/ShadingModel 封装、自动 Keyword 作用域推算与默认几何 Pass 回退门控、四级拆频 SRP Batcher 2.0、母材质/多层继承与零重编 `DynamicMaterial`、`FLXSHD02`/`FLXMAT02` 二进制协议、CLI 工具链与全反射驱动编辑器 Auto-UI。

# Shader 与材质 2.0

Shader 与材质 2.0 以「单文件 Surface 着色 + 引擎封装 PBR/ShadingModel + 编译器静态反射驱动全链路」为核心，彻底移除 1.0 固定 816 B 材质缓冲、`layer_texels`、`FLXMAT01` 与遗留 Uniform 着色器回退。设计依据见 [Shader 与材质 2.0 Spec](../../scope/2026-12-25-shader-material-v2.md)，完整演练工程位于 [shader-material-v2-demo](../../../examples/shader-material-v2-demo/project.toml)。

## 单文件 WESL 2.0 编写与自动 Pass 合成

美术或技术美术只需编写单个 `.wesl` 文件与极简 `.shader.toml`（仅声明 `uid`、`name`、`source`），无需手写 `@group(0)`/`@group(1)`/`@group(2)` 绑定槽位、结构体字节对齐或各个几何 Pass 的顶点/片元入口：

- **声明注解**（由 [frontend.rs](../../../engine/tools/shader-build/frontend.rs) 解析）：
  - `@shader(shading_model(...), blend(...), cull(...), depth_write(...), depth_test(...))` 与可选 `@lock_static_switches`：声明默认着色模型、渲染状态与是否锁定子材质静态开关。
  - `@material_params struct MaterialParams { ... }`：自由声明材质标量/向量/矩阵参数，支持 `@default(...)`、`@range(min, max)`、`@color`、`@hdr`、`@toggle`、`@enum(...)`、`@mixvec(...)`、`@visible_if(...)` 及 `/// 中文显示名 | group: ... | order: ... | tip: ...` 文档注释；编译器按 WGSL 对齐规则自动紧凑打包并生成 [MaterialLayout](../../../engine/runtime/fileloader/shader_v2.rs)。
  - `@material_texture`（搭配 `@srgb`/`@linear`、`@default_tex(white|black|flat_normal|gray)`、`@bind_keyword(...)`、`@sampler(...)`、`@visible_if(...)`）支持 `texture_2d<f32>` 与 `texture_2d_array<f32>`，可选 `@material_sampler` 声明自定义采样器。单阶段严格校验 `<= 16` 采样纹理（Forward 最多 6 张材质贴图，Deferred 最多 10 张材质贴图）以契合 WebGPU 基线。
  - `@keyword override NAME: bool = false;`（同时支持 `i32` / `@enum`）声明静态编译变体开关。
  - `@extra_pass(name = "...", blend = "...", cull = "...", depth_write = ..., queue_offset = ...)` 可附加多 Pass 效果（例如双 Pass 描边、外发光、毛发壳层），在 `Opaque` / `Transparent` 之后按 `queue_offset` 自动合批提交。
- **用户逻辑入口**：
  - `fn eval_surface(in_f: FragmentIn, mat: MaterialParams) -> SurfaceData`（必需）：填写与管线无关的物理表面参数。
  - `fn eval_vertex(in_v: VertexIn, mat: MaterialParams) -> VertexOut`（可选）：声明顶点世界空间位移（WPO），自动接入所有几何与阴影/速度 Pass。
  - `fn eval_alpha_clip(in_f: FragmentIn, mat: MaterialParams) -> f32`（可选）：轻量化镂空判定，供 `ShadowDepth`/`PreDepth`/`Velocity` 的 AlphaTest 变体复用。
  - `fn eval_lighting(in_f: FragmentIn, surface: SurfaceData, ctx: LightingContext) -> vec4<f32>`（`CustomForward` 可选）：接管自定义风格化或非物理前向光照。
- **自动多 Pass 合成**（[synthesize.rs](../../../engine/tools/shader-build/synthesize.rs)）：编译器自动将上述函数合成为 `GBuffer`（Deferred）、`Forward`（前向/透明/折射）、`ShadowDepth`、`PreDepth`、`PlanarDepth`、`Velocity`（含上一帧 `prev_time` WPO 差分）以及用户声明的 `@extra_pass` 入口。

## Surface 2.0 协议与 8 种延迟 ShadingModel

引擎在 `engine/assets/shaders/` 中封装统一的表面与 BRDF 公共库，确保同一套 `eval_surface` 在 Deferred、TiledForward 与 Forward 路径下获得一致光照：

| 模块 | 职责 |
| --- | --- |
| [surface.wesl](../../../engine/assets/shaders/surface.wesl) | 定义 `VertexIn`、`VertexOut`、`FragmentIn`、`SurfaceData`、`LightingContext` 与法线/细节/UV 辅助函数 |
| [gbuffer.wesl](../../../engine/assets/shaders/gbuffer.wesl) | 固定 5-MRT 紧凑 GBuffer 协议（`SceneColor` + 4×32-bit `GBufferA..D`，物理 20/24 B/px，WebGPU 计费 40 B/sample），编码 8 种 `ShadingModelID`（`0..7`）与轮廓保护几何法线重建 |
| [shading.wesl](../../../engine/assets/shaders/shading.wesl) 与 [lighting.wesl](../../../engine/assets/shaders/lighting.wesl) | 无 `var<private>` 全局状态的统一多散射 GGX BRDF、方向性 Specular Occlusion、局部光分块与玻璃折射求值，前向与延迟共用 |
| [passes.wesl](../../../engine/assets/shaders/passes.wesl) | 统一声明几何 Pass 规范 `@group(0)` / `@group(2)`，实现 `evaluate_forward_surface` 与 `pack_surface_gbuffer` |
| [deferred_lighting.wesl](../../../engine/assets/shaders/deferred_lighting.wesl) | 按 `GBufferC.a[3:0]` 分发 8 种延迟 ShadingModel，并对 `DefaultLit` 跳过 `GBufferD` 采样（仅读 12 B/px）；同时支持 GBuffer/材质调试视图（`BaseColor`/`Normal`/`Roughness`/`Metallic`/`AO`/`ShadingModel`/`Overdraw`） |
| [lit.wesl](../../../engine/assets/shaders/lit.wesl) 与 [unlit.wesl](../../../engine/assets/shaders/unlit.wesl) | 内置 2.0 `StandardLit` 与 `Unlit` 单文件 Surface 着色器 |

8 种内置延迟 `ShadingModelID` 分配如下：`0 = Unlit`、`1 = DefaultLit`、`2 = ClearCoat`、`3 = Cloth`、`4 = Anisotropic`、`5 = Foliage`、`6 = SpecularTint`、`7 = Subsurface`；光学玻璃折射（`USE_TRANSMISSION`）与自定义前向光照（`CustomForward = 255`）自动路由至前向通道。

## 自动 Keyword 作用域推算、默认几何 Pass 回退与变体裁剪

[scope.rs](../../../engine/tools/shader-build/scope.rs) 与 [stripper.rs](../../../engine/tools/shader-build/stripper.rs) 通过编译器 IR 静态分析消除人工维护 keyword 作用域与变体爆炸的负担：

1. **自动 Pass 级作用域推算**：在 WESL AST + Naga IR 层面从每个 Pass 入口点反向追踪可达依赖，自动求出该 Pass 实际引用的最小 Keyword 集合（例如着色期开关 `USE_TIP_TINT` / `USE_CLEARCOAT` 自动排除出 `ShadowDepth`/`PreDepth`/`Velocity`），并将其持久化到 `ShaderEntry.inferred_pass_keywords`。
2. **Naga `process_overrides` + `compact` + Blake3 级联去重**：按每个材质实际生效的 `(shader_uid, EffectiveCompileKey)` 特化编译并裁剪死代码与嵌套死分支，再按 Stage 产物 Blake3 摘要去重到 `ShaderLibraryV2.blobs`；未被引用的贴图、采样器与参数自动从 `bindings` 剥离。
3. **严格 Default 几何 Pass 回退门控**（[pso.rs](../../../engine/runtime/render/features/pso.rs)）：
   - 仅当编译器 IR 静态反射证明当前生效变体满足 `!has_wpo && !has_alpha_clip && !has_pdo && !is_transparent` 时，`ShadowDepth` / `PreDepth` / `PlanarDepth` / `Velocity` 才回退复用引擎共享默认管线（[shadow.wesl](../../../engine/assets/shaders/shadow.wesl) 与 [velocity.wesl](../../../engine/assets/shaders/velocity.wesl)），零重复编译且最大化 PSO 合批。
   - 一旦某变体激活 WPO（如 `USE_WIND = true`）、AlphaClip（`Mask`）或 PDO，引擎自动路由至该 Shader 自身合成的对应几何 Pass，保证阴影、深度与运动向量与真实变形/镂空一致。
   - 蒙皮网格速度通道通过双缓冲（`current_skinned_vb` Slot 0 + `prev_skinned_vb` Slot 2 `@location(8)`）由 `velocity_skinned_opaque` 产出准确蒙皮运动向量。
4. **Release 变体收集与剥离**：`falx export` / `falx cook` 通过 [project_assets.rs](../../../engine/tools/cli/project_assets.rs) 扫描全部 2.0 `.material.toml` 与嵌入式 `.glb`/`.gltf` 子材质的实际生效变体（同时支持工程配置白名单/黑名单规则），并调用 `strip_ui_schemas()` 将编辑器 `ShaderUiSchema` 从 Release 包彻底剥离。

## 四级拆频与 SRP Batcher 2.0

所有 2.0 几何 Pass 共用统一的三组绑定契约（[shader_v2.rs](../../../engine/runtime/fileloader/shader_v2.rs) `effective_layout_groups_v2`），`@group(3)` 预留扩展：

- **`@group(0)`（Global / View / Pass 级，每 Pass 仅绑一次）**：沿用 Canonical Pass 绑定（`0..11`），固定追加 `@binding(12) user_globals`（每帧/每视图共享全局参数，供风场、全局湿滑度、时间等脚本写入）与 `@binding(13..16)` 4 个引擎静态采样器（`sampler_linear_repeat`、`sampler_linear_clamp`、`sampler_point_clamp`、`sampler_aniso_repeat`）。
- **`@group(1)`（Material 级，100% 反射驱动）**：`@binding(0)` 为该 Shader 布局对应的持久化动态步长 `MaterialStorageBuffer`（由 [cache.rs](../../../engine/runtime/render/cache.rs) 按 `MaterialLayout` 分池管理，仅上传脏区间，支持 `Texture2D` 与 `Texture2DArray` 绑定）；后续槽位按当前变体实际存活贴图与自定义采样器紧凑排布，贴图集一致的材质共享同一 `@group(1)` `BindGroup`，通过 Slot 1 `draw_ids.y` 索引各自参数槽。纯静态不透明预深度/阴影回退通道绑定共享空 `@group(1)`。
- **`@group(2)`（Object 级）**：按 `view_key` 持久化的 `PersistentObjectStorage`（[storage.rs](../../../engine/runtime/render/scene_draw/storage.rs)），每对象 **304 字节**（在原 272 字节基础上新增 `custom_data: vec4<f32>` 与 `custom_data_1: vec4<f32>`，支持逐实体 `RenderCustomData` 驱动材质变化而不破坏材质合批），配合 Vertex Buffer Slot 1（`VertexStepMode::Instance`，`@location(7) draw_ids: vec2<u32>`）在四端一致传递 `(object_index, material_index)`。

## 材质 2.0 继承模型、动态实例化与二进制格式

- **稀疏多层继承**（[material_v2.rs](../../../engine/runtime/fileloader/material_v2.rs) 与 [resource-build/material_v2.rs](../../../engine/tools/resource-build/material_v2.rs)）：`.material.toml` 采用 `schema_version = 2`，支持任意深度 `parent = "<uid>"` 继承链（母材质 → 子材质 → 孙材质，最大深度 32，强制检测环依赖）。子材质仅记录稀疏覆写项；修改母材质时通过 `MaterialInheritanceGraph::reverse_dependents` 自动增量重编全部后代材质。祖先或 Shader 声明 `lock_static_switches = true` 时禁止后代修改静态 Keyword。
- **零编译动态实例化（`DynamicMaterial`）**（[gameplay/api.rs](../../../engine/runtime/gameplay/api.rs)）：Rust 玩法脚本可在运行时通过 `create_dynamic_material` 创建轻量化材质实例，直接修改任意 Uniform 参数、贴图槽或安全渲染状态（`cull` / `depth_write` / `depth_test` / `queue_offset` / `blend` 组内切换）且零 Shader 编译；需要切换静态 Keyword（如从不透明切换为溶解 AlphaMask）时，调用 `swap_material_copying_params` 自动切换至预编译目标材质并按同名字段自动拷贝当前参数值。
- **二进制持久化协议**：
  - `FLXSHD02`（[shader_v2.rs](../../../engine/runtime/fileloader/shader_v2.rs)）：紧凑二进制 Shader 库，包含 Blake3 去重后的裸 `WGSL`/`DXIL`/`SPIR-V` Stage Blob 表、Shader 元数据/变体表、可选编辑器 `ShaderUiSchema` 与尾部 32 字节 Blake3 完整性校验。
  - `FLXMAT02`（[material_v2.rs](../../../engine/runtime/fileloader/material_v2.rs)）：Cook 展平后的材质资产，携带 `shader_uid`、`parent_uid`、`MaterialRenderState`、`keywords`、`params`、`textures`、`samplers` 与 `EffectiveCompileKey` 哈希，`COOKER_VERSION = 10`；解码器显式拒绝遗留 `FLXMAT01`。
- **CLI 工具链**：
  - `falx migrate-materials --project <dir>`（[migrate_materials.rs](../../../engine/tools/cli/migrate_materials.rs)）：将 1.0 `.material.toml` 无损离线迁移为 2.0 `.material.toml`。
  - `falx shader-audit --project <dir>`（[shader_audit.rs](../../../engine/tools/cli/shader_audit.rs)）：输出全工程 Shader 变体数、Blake3 去重率、各 Pass 自动推算作用域、静态 Default 回退 vs 自定义 WPO/AlphaClip 路由清单，以及 `FLXSHD02` 体积统计。

## 全反射驱动编辑器工作台与单 Shader 增量热重载

- **零硬编码 Auto-UI**：编辑器彻底删除旧 `SurfaceControls` 与 `PbrControls`，改由 [MaterialInspector2.tsx](../../../engine/editor/ui/src/panels/MaterialInspector2.tsx)、[ShaderInspector.tsx](../../../engine/editor/ui/src/panels/ShaderInspector.tsx) 与 [materialSchema.ts](../../../engine/editor/ui/src/core/materialSchema.ts) 读取 `FLXSHD02` 内嵌的 `ShaderUiSchema` 动态渲染参数分组、中文名称与提示、控件类型、条件显隐（`@visible_if`）、母/子材质覆写高亮与单字段重置、继承链锁态禁用、`RenderState` 覆写面板、非活跃幽灵贴图一键清理以及贴图 sRGB/Linear 色彩空间不匹配一键修复。
- **单 Shader 增量热重载与精准报错**（[project_server.rs](../../../engine/tools/cli/project_server.rs)）：服务端提供 `POST /api/shaders/compile-one?uid=<uid>&target=web|dx12|vulkan`、`GET /api/shaders/watch` 与 `GET /api/shaders/<uid>/inspect`。编辑任意 `.wesl` 保存后仅增量重编该 Shader 并通过 `ShaderLibraryV2::upsert_shader` 热替换运行时与编辑器 UI Schema；编译失败时保留上一版可用管线，并返回精确 `.wesl` 文件路径与行列号诊断展示在工具栏与检查器中。
- **视口 GBuffer / 材质调试模式**：主工具栏内置调试视图下拉框，可一键切换 `Lit` / `BaseColor` / `Normal` / `Roughness` / `Metallic` / `AO` / `ShadingModel` / `Overdraw` 实时排查着色与 GBuffer 打包结果。
