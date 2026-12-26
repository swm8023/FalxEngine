> 由 scope skill 于 2026-12-26 生成
> 状态：已批准 2026-12-26
> 读者：实施 Agent 与审阅者

# 统一系统、计算与后处理 Shader 2.0 封装及契约校验

## 目标

当前 FalxEngine 的内置系统着色器、计算着色器与后处理着色器虽然在离线产物格式上已纳入 `FLXSHD02` v4，但编写前端、运行时管线封装与资源绑定仍与 Surface Shader 2.0 存在严重双轨制：`system/*.shader.toml` 沿用旧版 `[passes.*]` / `[variants.*]` 清单，`ShaderIndex` 充斥特例硬编码字段，`ComputePipeline`（`light_tiles` / `skinning`）游离于 `PipelineCache` 与反射之外，全屏/系统 Pass 并存 4 套绑定写法，且 `post.wesl`（1035 行、21 个 Pass）与 Rust 侧 720 字节手拼 UBO 高度耦合、缺乏跨语言布局与绑定校验。

本次迭代旨在完成引擎层的彻底收口：全引擎着色器统一为单文件 `.wesl` 编写范式；将 `ComputePipeline`、全屏/计算 Pass 提交与严格变体查表统一纳入 `PipelineCache`、`ShaderIndex` 与 `RenderGraph`；建立 Rust 声明与 Naga 反射之间的双向契约校验防线；并将 `post.wesl` 全量拆分为独立模块化的后处理着色器与强类型小 UBO，消除 720 字节手拼字节与封闭式 `PostSlot` 调度。

## 决策基线

### 需求决策

- **交付范围**：完整覆盖引擎层统一收口，包括统一单文件 `.wesl` 前端、`PipelineCache` 纳入 Compute、`ShaderIndex` 通用严格查表、`add_compute_pass` / `add_fullscreen_pass_with_state` 封装、`#[derive(GpuUniform)]` 与 `RgPassParams` 双向契约校验、全部内置 `System` / `Compute` / `Skybox` / `Ui` / `PostProcess` / `internal` 测试着色器迁移，以及 `post.wesl` 按效果全量拆分为独立着色器与小 UBO。
- **行为与兼容边界**：保持外部 `PostProcessSettings` TOML/API 语义及现有各样例工程的视觉输出与渲染顺序完全等价；`FLXSHD02` 保持 v4（复用 JSON 元数据块已持久化的 `Binding.minimum_size` 与 `Binding.fields`），无需升版。
- **旧格式退役**：仓库样例已无 `[passes.*]` 清单依赖，本次全面退役 `.shader.toml` 中的 `[passes.*]` 与 `[variants.*]` 表；遇到旧格式清单时编译前端直接给出结构化诊断错误，指引迁移至 `@shader(domain(...))` + `@pass(...)` 单文件语法。
- **明确不做**：不引入面向用户/美术的自定义后处理材质（`@shader(domain(post_process))` 的 `eval_post` 自动合成模板、相机/场景自定义后处理 `.material.toml` 挂载栈与编辑器 Auto-UI）；该能力留作下一独立迭代。

### 技术决策

- **统一单文件 `.wesl` 作者语法**：全引擎所有 `.shader.toml` 统一收口为 2~3 行薄头（`ShaderHeaderV2`：`name` / `source` / 可选 `uid`）。非 Surface 着色器在 `.wesl` 内部通过 `@shader(domain(system | post_process | compute | skybox | ui), hidden)` 声明所属域，使用与 Surface 相同的 `@keyword` / `@enum_keyword` 声明管线变体，并在入口函数上使用 `@pass(role(...), ...)` 声明 Pass 入口与默认光栅化元数据。
- **管线缓存与严格查表**：`PipelineCache` 同时托管图形管线与计算管线（新增 `ComputePipelineKey`）；`ShaderIndex` 移除 `tone_map_linear/srgb`、`ui_linear/srgb`、`tiled_lighting_variants` 等硬编码特例字段与 `post_key` 内的状态分支，提供通用 `fullscreen_key` / `system_key` / `compute_key`；对非 Surface 角色采用严格查表（未知 `role`、未声明关键字或类型不匹配一律返回 `Err`，禁止静默回退至 `default_by_pass`）。
- **双向契约校验（UE `FGlobalShader` 路线，不做 `build.rs` 代码生成）**：不引入 `build.rs` 自动代码生成，避免修改 `.wesl` 触发 `falx-runtime` 全量重编与破坏热重载。改为在 `falx-rg-macros` 扩展 `#[derive(GpuUniform)]`（强制 `#[repr(C)]`、编译期拦截 WGSL 对齐陷阱、生成零外部依赖字节视图与 `const LAYOUT: UniformLayout`）及 `#[derive(RgPassParams)]` 的 `const BINDING_SCHEMA`，在测试期与 PSO 预热/热重载期对照 `FLXSHD02` Naga 反射执行严格交叉校验。
- **声明与反射的子集语义**：为兼容 Naga 按入口与变体执行的死代码裁剪，契约校验采用两项互补条件：逐变体满足“反射活跃绑定 $\subseteq$ Rust 声明且类型/UBO 布局精确一致”；跨全部变体并集满足“Rust 声明的非可选字段 $\subseteq$ 该 Pass 全变体反射并集”，既放行合法死代码裁剪又拦截拼写死绑定。
- **后处理模块化拆分**：抽离 `engine/assets/shaders/include/post_common.wesl`，将原 `post.wesl` 21 个 Pass 按职责拆分为 10 个独立后处理着色器（`post_snapshot`、`post_ao`、`post_atmosphere`、`post_taa`、`post_exposure`、`post_dof`、`post_motion_blur`、`post_bloom`、`post_local_exposure`、`post_color`），以 RenderGraph `Blackboard` 上的 `PostChainState` 取代封闭的 `PostSlot` 枚举，各效果独立管理自身小 UBO、临时 RT 与静态变体（如 `ENABLE_FLARE`）。

## 设计视图

### 功能设计

- **统一着色器编译与审计**：
  - 开发者编写任意系统、计算、天空、UI 或后处理着色器时，仅需 2 行 `.shader.toml` 与单个 `.wesl` 文件，即可通过 `falx-cli shader-audit` 与构建管线自动编译出三端（Web WGSL / DX12 DXIL / Vulkan SPIR-V）Blake3 去重变体库。
  - 若工程中残留包含 `[passes.` 或 `[variants.` 的旧 `.shader.toml`，编译器返回带行号的明确错误，提示改用单文件 `.wesl` 标注语法。
  - 编辑器材质面板仅展示 `domain == surface && !hidden` 的着色器，所有内置系统与拆分后的后处理着色器均保持 `hidden = true`，不在材质下拉列表中泄露。
- **统一运行时渲染与后处理体验**：
  - `MainPbrPipeline` 与 `PreviewPipeline` 保持与现有完全一致的 Pass 执行顺序、RenderGraph 死节点裁剪、空列表裁剪、`HistoryRegistry` 时序复用（TAA / AutoExposure / SSR）与三端表现。
  - 未启用的后处理效果不分配自身 UBO 与临时纹理，不产生冗余变体分支；开启光晕（Flare）、胶片色调等可选子功能时按静态 `@keyword` 切换精简变体。
- **失败与诊断体验**：
  - Rust 侧 UBO 结构体包含非法对齐类型（如裸 `[f32; 3]`）或缺少 `#[repr(C)]` 时，`rustc` 编译期直接报错。
  - 若 `.wesl` 与 Rust 侧发生绑定名拼写错误、资源种类不匹配、UBO 字节数或字段偏移不一致、或传错 `role`/关键字名：离线 `cargo test` 契约门禁立即定位具体 `role`、字段名与 Rust/WGSL 差异值；运行时 PSO 预热或热重载返回结构化 `Err` 诊断，不触发 panic 也不静默错绑。

### 技术设计

#### 整体方案

整体分为四个解耦层次：

1. **过程宏与静态契约层（`falx-rg-macros` + `render/graph/params`）**：
   - 新增 `#[derive(GpuUniform)]`：校验 `#[repr(C)]` 与字段对齐安全性，为结构体实现 `GpuUniform` trait（提供 `as_bytes(&self) -> &[u8]` 与 `const LAYOUT: UniformLayout`），零第三方 crate 依赖。
   - 扩展 `#[derive(RgPassParams)]`：新增 `#[rg(uniform_pod = Type, name = "...")]` 与可选标记 `#[rg(optional)]`，自动生成 `const BINDING_SCHEMA: &'static [ParamSlotSchema]`，记录每个声明槽位的名称、预期 `BindingKind` 类别、是否允许条件缺失以及关联的 `UniformLayout`。
   - 提供纯函数校验器 `validate_pass_contract(role, schema, declared_keywords, variants)`，同时服务于零 GPU 单元测试与运行时 PSO 预热校验。
2. **着色器编译前端层（`falx-shader-build`）**：
   - `frontend.rs` 统一解析所有单文件 `.wesl`：读取 `@shader(domain(...), hidden)`、`@keyword` / `@enum_keyword` 与入口函数上的 `@pass(...)` 标注。
   - `v2.rs` 取消按 `[passes.` 分流的旧分支：当解析结果为 `ShaderDomain::Surface` 时走现有的自动几何 Pass 合成路径；当解析结果为 `System` / `PostProcess` / `Compute` / `Skybox` / `Ui` 时走统一的直编多入口路径——按每个 `@pass(...)` 声明的入口自动执行 Scoped Keyword 依赖分析、变体展开、Naga 反射（保留 `minimum_size` 与 `fields`）及 WGSL / DXIL / SPIR-V 发射。
   - 校验 `@pass` 引用的顶点/片元/计算函数存在性、stage 合法性及 `role` 唯一性，并在同一着色器内复用共享全屏顶点函数（来自 `falx::post_common`）。
3. **运行时管线与 Pass 封装层（`render/shader` + `render/features`）**：
   - `PipelineCache` 新增 `compute_pipelines: HashMap<ComputePipelineKey, ComputePipelineEntry>`（包含 `gpu::ComputePipeline`、反射生成的 `@group(0)` `BindGroupLayout` 与 `Vec<Binding>`），按 `workgroup_size` 与 Blake3 `ShaderModule` 缓存复用。
   - `ShaderIndex` 统一索引所有非 Surface 变体：通过 `(role, scoped_variant_hash)` 实现 O(1) 严格查找，对外暴露 `fullscreen_key(role, color_format, variants)`、`system_key(role, state, variants)` 与 `compute_key(role, variants)`；按需提供 PSO 预热列表与全量契约核查入口。
   - `render/features/common` 在现有 `add_fullscreen_pass` 基础上补齐 `add_fullscreen_pass_with_state`（支持显式指定 `Blend`、`DepthCompare`、`depth_readonly`、`StencilMode` 与实例数/顶点数）和 `add_compute_pass<P: RgPassParams>`，统一经 `FrameBindGroupCache` 完成命名绑定与缓存。
   - 全部内置系统与计算 Pass（`ToneMap`、`DeferredLighting`、`LightTiles`、`Skinning`、`Skybox`、`Ui`、`OpaqueSnapshot`）统一迁至 `RgPassParams` + `PipelineCache` + `FrameBindGroupCache`（`Skinning` 与 `LightTiles` 移除手写管线与手写 Layout；`Ui` 移除按数字槽位匹配的 `match` 逻辑并接入命名绑定缓存）。
4. **模块化后处理栈（`engine/assets/shaders/include/post_common.wesl` + 10 个独立后处理着色器 + `render/features/post/`）**：
   - 公共工具（全屏三角形 `fullscreen_vertex`、`Screen`、深度线性化、`unproject`、`oct_encode`/`oct_decode`、`linear_to_srgb`、`extract_light`、`tent_9tap`、`luminance` 等）收敛到 `include/post_common.wesl`。
   - 10 个独立后处理着色器与对应 `RenderFeature` 子模块各自持有强类型 `#[derive(GpuUniform)]` 小 UBO 与 `#[derive(RgPassParams)]` 结构体，通过 `Blackboard` 中的 `PostChainState` 传递当前颜色图、历史帧句柄（TAA / Exposure）、中间产品（`screen_ao`、`bloom_glow`、`local_guided`、`auto_exposure`）与共享视口元信息，彻底删除旧 720 字节手拼函数 `build_uniforms` 与 `PostSlot` 枚举。

#### 关键结构

- **非 Surface 单文件 `.wesl` `@pass` 标注语法**：
  ```wgsl
  @shader(domain(post_process), hidden)
  @keyword
  override ENABLE_FLARE: bool = false;

  // 图形 Pass：标注在 @fragment（或纯深度 Pass 的 @vertex）入口函数上
  // 支持同一入口函数叠加多个 @pass(...) 以复用不同 vertex 入口（如 velocity 普通/蒙皮双路径）
  @pass(role(bloom_bright), vertex(vertex_main))
  @fragment
  fn bloom_bright(in_s: Screen) -> @location(0) vec4<f32> { ... }

  // 计算 Pass：标注在 @compute 入口函数上
  @pass(role(build_light_tiles))
  @compute @workgroup_size(16, 16, 1)
  fn tile_main(...) { ... }
  ```
- **强类型 UBO 与参数契约结构**：
  - `UniformFieldLayout { name: &'static str, offset: usize, size: usize }`
  - `UniformLayout { type_name: &'static str, size: usize, fields: &'static [UniformFieldLayout] }`
  - `ParamSlotSchema { name: &'static str, kind: ParamSlotKind, optional: bool, uniform_layout: Option<&'static UniformLayout> }`
  - `SystemShaderContract { role: &'static str, bindings: &'static [ParamSlotSchema], keywords: &'static [&'static str] }`
- **后处理 10 模块拆分映射**：
  - `post_snapshot.wesl`：`opaque_snapshot`（透射抓屏）
  - `post_ao.wesl`：`post_ao`、`post_denoise`
  - `post_atmosphere.wesl`：`post_exterior`、`post_scatter`、`post_fog`、`post_dust`
  - `post_taa.wesl`：`post_taa`
  - `post_exposure.wesl`：`post_histogram`、`post_adapt`
  - `post_dof.wesl`：`post_lens`、`post_bokeh`、`post_dof`
  - `post_motion_blur.wesl`：`post_motion`
  - `post_bloom.wesl`：`bloom_bright`（含 `@keyword override ENABLE_FLARE`）、`bloom_down`、`bloom_up`
  - `post_local_exposure.wesl`：`post_moments`、`post_guided`
  - `post_color.wesl`：`post_color`、`post_final`（含 `@keyword override OUTPUT_SRGB`、`FILMIC` 等静态特化）
- **RenderGraph 黑板状态 `PostChainState`**：
  - 存放当前链式推进的 `color: RgHandle<TextureTag>`、已就绪的辅助贴图句柄（`depth`、`velocity`、`shadow_atlas`、`auto_exposure`、`bloom_glow`、`local_guided`、`old_taa`、`old_adapt`）以及本帧视图公共元信息（`size`、`vp`、`inv_vp`、`prev_vp`、`jitter`、`dt`、`frame_number`、`valid_taa`、`valid_adapt`）。

#### 实现流程

1. **离线编译流**：
   - `falx-cli` 收集内置 `engine/surface/*.shader.toml`、`engine/system/*.shader.toml` 与工程自定义着色器 → `falx-shader-build::compile_single_shader_v2` 统一解析 `ShaderHeaderV2`（遇 `[passes.` / `[variants.` 直接报迁移错误）→ `frontend.rs` 解析 `@shader`、`@keyword`/`@enum_keyword` 与 `@pass` → 非 Surface 域对每个 `@pass` 做入口级关键字依赖裁剪（Scoped Pruning）并展开有效变体组合 → Naga 常量特化、死代码裁剪、反射（含 `minimum_size` 与 `fields`）与三端产物发射 → Blake3 去重写入 `FLXSHD02` v4。
2. **编译期与测试期契约流**：
   - `rustc` 编译 `falx-runtime` 时通过 `#[derive(GpuUniform)]` 与 `#[derive(RgPassParams)]` 完成对齐检查、RenderGraph 句柄读写安全检查，并产出 `const LAYOUT` 与 `const BINDING_SCHEMA`。
   - 零 GPU `cargo test` 编译内置系统/计算/后处理着色器为内存 `ShaderLibraryV2`，遍历全部内置 `RenderFeature` 登记的 `SystemShaderContract`，逐一核对：
     1. `role` 与声明关键字均存在于库中；
     2. 每个编译变体的反射活跃绑定 $R_v$ 均为 Rust 声明 $D$ 的子集且 `BindingKind` 兼容；
     3. 反射 UBO 的 `minimum_size` 与各字段 `(name, offset, size)` 与 `UniformLayout` 逐项一致；
     4. Rust 声明中所有非可选槽位均出现在 $\bigcup_v R_v$ 中（拦截拼写死绑定）。
3. **运行时帧执行与热重载流**：
   - 帧准备阶段：`ShaderIndex::ensure_library` 建好 O(1) 严格角色/变体索引；PSO 预热期对涉及的系统/计算/后处理 Pass 通过 `PipelineCache` 创建图形/计算管线，并在开发/热重载加载新库时执行一次契约校验（不匹配直接返回 `Err` 诊断）。
   - RenderGraph 构建与执行阶段：各 `RenderFeature` 按 `PostProcessSettings` 按需向 `RenderGraph` 注册 Pass（未开启效果跳过创建 UBO 与 RT），通过 `common::add_fullscreen_pass` / `add_fullscreen_pass_with_state` / `add_compute_pass` 提交，底层自动经 `RgPassParams` + `FrameBindGroupCache` 绑定 `@group(0)` 并复用跨帧 BindGroup。

### 预估改动面

- **过程宏模块（`engine/macros/render-graph/`）**：新增 `#[derive(GpuUniform)]`，扩展 `#[derive(RgPassParams)]` 生成 `BINDING_SCHEMA` 并支持 `uniform_pod` / `optional`。
- **着色器编译与工具链（`engine/tools/shader-build/`、`engine/tools/cli/`）**：统一单文件 `.wesl` 非 Surface 解析（`@pass` + `@keyword`/`@enum_keyword`）、移除 `[passes.*]` / `[variants.*]` 旧编译分支、更新内置系统着色器清单列表与审计测试。
- **内置着色器资产（`engine/assets/shaders/`）**：新增 `include/post_common.wesl`；迁移 `system/` 下全部现有系统/计算/天空/UI 着色器及 `internal/compute-check` 至单文件 `.wesl`；删除巨石 `post.wesl` / `post.shader.toml`，新增 10 个独立后处理 `.wesl` 与 2 行 `.shader.toml`。
- **运行时渲染器（`engine/runtime/render/`）**：扩展 `graph/params` 契约校验数据结构与验证器；扩展 `shader/pipeline_cache` 托管 `ComputePipeline`；重构 `shader/index` 通用严格查表；扩展 `features/common` 补齐 `add_compute_pass` 与 `add_fullscreen_pass_with_state`；迁移 `tiles`、`skinning`、`tonemap`、`skybox`、`ui`、`forward`（DeferredLighting / OpaqueSnapshot）以及重构拆分 `features/post/` 为按效果自治的子模块并移除 720 B 手拼 UBO 与 `PostSlot`。
- **自动化测试（`engine/tools/shader-build/`、`engine/runtime/render/`、`engine/runtime/tests/`）**：新增 `GpuUniform` / `RgPassParams` 宏单测、全量系统/计算/后处理双向契约测试、严格变体查表失败测试、旧 `[passes.*]` 清单拒绝诊断测试，并更新现有 RenderGraph / 后处理栈 / 蒙皮 / 延迟光照单测。
- **长期知识库（`docs/wiki/`）**：更新 `docs/wiki/engine/shader-and-material.md` 与 `docs/wiki/engine/architecture.md`，同步单文件非 Surface `.wesl` 标注语法、Compute 管线缓存、`GpuUniform` / 契约校验防线与模块化后处理架构。

## 验收

- 全引擎内置系统、计算、天空、UI、内部测试与拆分后的 10 个后处理着色器全部采用单文件 `.wesl` + 2 行 `.shader.toml` → 仓库中零残留 `[passes.` / `[variants.` 清单（迁移诊断单测夹具除外），且三端（Web WGSL / DX12 DXIL / Vulkan SPIR-V）均可无错误编译并完成 Blake3 去重；验证证据：`rg "\[passes\.|\[variants\." engine/assets/shaders` 为空，`cargo test --workspace --release --locked` 中 `falx-shader-build` 三端编译测试与 `falx-cli shader-audit` 全部通过。
- 传入含 `[passes.` 或 `[variants.` 的旧格式 `.shader.toml` 给编译器 → 返回带文件路径与迁移指引的结构化编译诊断错误，不再走隐式双轨编译；验证证据：`falx-shader-build` 单元测试断言错误信息并验证通过。
- `ComputePipeline`（`light_tiles`、`skinning`）与全部内置图形系统 Pass（`ToneMap`、`DeferredLighting`、`Skybox`、`Ui`、`OpaqueSnapshot` 与 10 个后处理模块）收口至统一 `PipelineCache`、`ShaderIndex` 严格查表与 `RgPassParams` / `FrameBindGroupCache` → `tiles` 与 `skinning` 不再手工遍历 `ShaderLibraryV2` 或手写 `BindGroupLayout`，`ui` 不再按数字槽位硬编码匹配且复用 `FrameBindGroupCache`，`ShaderIndex` 移除特例变体字段，传入未知 `role` 或非法关键字返回 `Err`；验证证据：代码核查与 `falx-runtime` 渲染管线及 `ShaderIndex` 严格查表单元测试通过。
- Rust 声明与 Naga 反射双向契约校验覆盖全部内置系统、计算与后处理 Pass → 正常配置下全量契约测试零失败；人为注入缺失绑定、种类不匹配、拼写死绑定、UBO 字节大小或字段偏移错位、或 UBO 裸 `[f32; 3]` 对齐错误时均能被编译期或契约校验精确拦截并指出差异字段；验证证据：`falx-rg-macros` 与 `falx-runtime` 契约正/反例单元测试全部通过。
- 原 1035 行 `post.wesl` 与 720 字节手拼 UBO、封闭 `PostSlot` 枚举彻底移除，10 个独立后处理模块接入 `PostChainState` 并保持 `PostProcessSettings` 行为兼容 → 现有后处理栈、延迟光照、蒙皮运动矢量、RenderGraph 裁剪与样例工程构建全部通过且未启用效果不产生冗余 UBO/RT 分配；验证证据：`cargo test --workspace --release --locked`、`cargo clippy --workspace --all-targets --release --locked -- -D warnings`、`cargo clippy --target wasm32-unknown-unknown -p falx-web -p falx-editor --release --locked -- -D warnings` 与至少 2 个样例工程的 `falx-cli shader-audit` 全部通过。
- 长期知识库同步 → `docs/wiki/engine/shader-and-material.md` 与 `docs/wiki/engine/architecture.md` 准确反映统一单文件非 Surface 着色器、Compute 管线缓存、双向契约校验与模块化后处理架构，无过时 `post.wesl` / `[passes.*]` 描述；验证证据：核查修改后的 wiki 文档内容与链接均有效。
