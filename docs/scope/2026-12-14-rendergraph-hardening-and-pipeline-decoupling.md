> 由 scope skill 于 2026-12-14 生成
> 状态：已批准 2026-12-14
> 读者：实施 Agent 与审阅者

# RenderGraph 核心硬化与管线解耦改造

## 目标

- **受影响对象**：`falx-runtime` 的 RHI 资源标识层、RenderGraph v2 内核（编译、执行、池分配、跨帧绑定缓存、历史注册表与快照）以及上层渲染特性与 PBR 管线编排（`Shadow`、`Planar`、`Forward`、`Skybox`、`Post`、`ToneMap`、`PbrRenderer`）。
- **当前问题**：
  1. RenderGraph 内核存在 2 处真实缺陷（Aliasing Barrier 写入 `exec_order` 但快照按原始 `pass.id` 分桶导致挂错 Pass；`wasm32` 下忽略 `caps.load_op_dont_care == false`）、`PassContext` 借用冲突逼迫各 Pass 在执行期临时 `.clone()` `TextureView` 与 Pipeline 元数据、`FrameBindGroupCache` 每帧清空且哈希缺失 layout/资源身份导致 0% 跨帧命中、wgpu 下每帧空跑 Barrier 合成且 `PassBuilder` 声明期未校验陈旧句柄。
  2. 上层管线存在多处耦合与绕过：`ViewBuildContext` 平铺 28 个字段且 `PrePassFeature::prepare` 暗调 `prepare_post`、`ForwardOpaqueFeature::prepare` 反向写入排在前面的 `Shadow`/`Planar` 数据；`HistoryRegistry` 在 `PbrRenderer` 中被硬编码为 `(TAA, Adapt)` 二元组；`ShadowAtlas` 在 Forward/Planar 中丢弃 RG token 裸绑 `view.shadow_view`；`post` 栈走 `DrawResources::bindings` 且内部用弱类型字符串 `HashMap` 传递句柄与回退色；`PbrRenderer::draw` 错误路径会丢弃 `FrameSlot` 缓存；`FrameGlobals` 与 `features/common/common.rs` 处于零调用闲置状态；`ForwardOpaque` 与 `Transparent` 存在大段重复绑定样板。
- **预期结果**：基于最新 `main`（`6ea08f2`）一次收口上述 RenderGraph 核心短板与管线耦合/绕过问题，保持 `RenderFeature` 与 `FeatureExtensions` 公共接口兼容、性能不退化、四端渲染与 RenderGraph 可视化快照语义完全准确。

## 决策基线

### 需求决策

1. **整体范围与基线**：P0（RenderGraph 核心硬化）与 P1（Features/Pipeline 解耦与绕过收口）合并为一次完整改造，基于干净 `main`（`6ea08f2`）在独立分支与 `.worktree/` 下推进。
2. **RenderGraph 核心硬化（P0）**：
   - Aliasing Barrier 必须关联到原始 `PassNode::id`，确保前面有 Pass 被裁剪时调试快照仍挂载到正确 Pass。
   - 当设备能力 `caps.load_op_dont_care == false`（如 `wasm32`）时，编译期不得输出 `LoadOp::DontCare`（回退为安全的 `LoadOp::Load`）。
   - `wgpu` 等隐式同步后端在 `RgCaptureMode::Off` 且未显式要求生成 Barrier 元数据时跳过 `synthesize_barriers`；开启捕获或显式校验模式时保持完整 Barrier 合成。
   - `PassBuilder` 所有资源声明接口（纹理读写、附件、输入附件、Buffer 读写）均校验 `generation` 与句柄索引有效性，捕获到跨帧陈旧句柄时记录在图级声明错误中并在 `compile_and_execute` 入口立即拒绝，不改变 `PassBuilder` 流畅签名、也不拖延至执行期或遗漏纯附件 Pass。
   - `PassContext` 必须支持无借用冲突的只读资源解析与 `RenderPass`/`Env` 同时借用，消除执行闭包中对 `TextureView` 和 `Pipeline` 反射表的临时克隆。
   - `FrameBindGroupCache` 必须跨帧复用并随帧提交做闲置淘汰（切设备清空），且哈希包含 `BindGroupLayout`、所有绑定名称、底层资源对象身份与 Buffer 切片偏移/长度。
   - `HistoryRegistry` 必须提供按 `(view_key, slot_key)` 泛化的按需申请与离场视图回收机制，消除 `PbrRenderer` 对 `(TAA, Adapt)` 固定二元组的硬编码，并允许任意内建 Feature 或扩展按需托管跨帧历史。
3. **绑定分层收口（P1）**：
   - **Pass 级绑定**（`ToneMap`、`OpaqueSnapshot`、`Skybox` 及整个 `post` 后处理栈含 `post_dust` / `post_exterior`）统一使用 RenderGraph 跨帧 `BindGroupCache`（静态参数块走 `#[derive(RgPassParams)]`，数据驱动步骤走动态 `NameBindCollector` + RG 跨帧缓存），`post` 不再占用 `DrawResources::bindings`。
   - **Per-Draw 材质绑定**（`ForwardOpaque`、`Transparent`、`Planar`、`Shadow`）继续保留在 `DrawResources`，但所有 RenderGraph 托管纹理（含 `ShadowAtlas`）一律通过 RG `RgRead` token 解析 view，彻底消除 `let _shadow` 裸绑与 `ViewBuildContext::shadow_view` 冗余字段。
4. **管线解耦与遗留收口（P1）**：
   - 保持 `RenderFeature`（`name` / `prepare` / `add_passes`）和 `FeatureExtensions`（`AfterOpaque` / `BeforePost` / `AfterOutput`）公共签名与行为向后兼容。
   - 将跨 Feature 的视图前置准备（`post` 计划与 TAA 抖动、阴影脏检测、平面反射剔除及前向/阴影/反射统一 draw 收集）显式提升到 `Recipe::build_view` 之前的独立 `ViewPrepare` 阶段，彻底消除 `PrePassFeature` 暗调 `prepare_post` 和 `ForwardOpaqueFeature` 反向喂给上游 Feature 的隐式顺序耦合。
   - `ViewBuildContext` 从 28 个平铺字段重组为结构化子模块，移除裸 `shadow_view`、硬编码 `history_slots` 与重复全局字段。
   - `ShadowAtlas` 通过 `RgPersistentTexture` + `import_persistent_texture` 纳入 RG 状态跟踪，同时保留光源/投射体不变时 0 Pass 跨帧复用行为。
   - `post` 内部逻辑资源表由弱类型 `&'static str` `HashMap` 改为强类型 `PostSlot` 枚举及显式回退策略（Black/White/Required）。
   - 真正启用 `features/common/common.rs` 全屏 Pass 辅助函数（供 `ToneMap`、`OpaqueSnapshot` 等复用）与 root `Blackboard` 上的 `FrameGlobals` 单一真相源（消除重复字段）。
   - 修复 `PbrRenderer::draw` 在录制、编译或提交出错时丢失 `FrameSlot` 缓存（`resources` / `shadow_resources` / `offscreen_outputs`）的隐患，合并 `ForwardOpaque` 与 `Transparent` 重复的 RG 绑定与绘制记录逻辑。
5. **明确不做**：
   - 不将 Per-Draw 网格材质绑定迁入 RenderGraph `BindGroupCache`。
   - 不实现原生 Subpass、Async Compute 多队列、Placed-Heap 跨格式显存别名、拓扑 Pass 重排或 GPU Timestamp Query（`gpu_time_ms`）。
   - 不修改 `FLXRG001` 二进制快照线格式版本与前端调试面板 UI。

### 技术决策

- **RHI 资源对象身份键**：在 `rhi::gfx` 的 `resource!` 宏为全部句柄类型提供 O(1) 的 `resource_key(&self) -> usize`（基于 `Shared::as_ptr` 数据地址），作为 `FrameBindGroupCache` 的哈希输入，并在桶命中时继续用 `same_resource()` 做精确指针校验，防止跨类型/ABA 误命中。
- **跨帧 `BindGroupCache` 生命周期**：缓存驻留在 `RenderGraphCache` 上而非每帧 `clear()`；每个缓存项记录 `last_used_frame`（或 `idle_frames`），在 `commit_frame_submission(max_idle_frames)` 中与纹理/Buffer 池同步推进闲置淘汰，并在设备变更或 `clear_device` 时整表清空，避免持有退役纹理的强引用造成显存滞留。
- **`PassContext` 只读资源拆分**：将只读的 `textures` / `buffers` / `subresource_views` / `pass_texture_redirects` / `pass_id` / `generation` / `strict_validation` 封装为轻量 `Copy` 结构 `RgPassResources<'ctx>`，在 `PassContext` 上提供 `resources(&self)`、`split_raster_resources_and_env(&mut self)`（及 Compute/Copy 对称方法）与 `build_named_bind_group(&mut self, ...)`；同时支持直接传回调或只读闭包访问 `Env` 中的 `Pipeline` layout/reflection，避免在 `add_passes` 阶段克隆 `Vec<Binding>`。
- **按需 Barrier 合成开关**：在 `RenderGraphCache` 上提供隐式/显式 Barrier 合成策略（默认在 `capture_mode != RgCaptureMode::Off || force_barrier_synthesis` 时运行），生产 `wgpu` 关闭快照捕获时零合成开销，单元测试可通过配置或捕获模式照常验证 Barrier 规则。
- **泛化按 Key 托管的历史槽位**：在 `HistoryRegistry` 维护 `keyed_slots: HashMap<(u64, &'static str), RgHistorySlot>`（兼容现有匿名 `allocate_slot`），在 `RenderGraphCache` 与 `RenderGraph` 上暴露 `history_slot(view_key, slot_name, mode)`（按需分配或复用）与 `retire_missing_view_histories(&active_view_keys)`（仅在提交成功后调用，回收已离开视图的全部命名历史纹理回池）。
- **`FrameSlot` 错误安全**：`PbrRenderer::draw` 通过直接可变借用（或带 `Drop` 守卫的槽位借出封装）使用 `self.frames[slot_idx]` 的 `resources` / `shadow_resources` / `offscreen_outputs`，保证任意 `?` 提前返回后缓存完好保留、不丢离屏输出或 uniform 池。

## 设计视图

### 功能设计

- **渲染输出与行为等价**：主 PBR 管线（`MainPbrPipeline`）与预览管线（`PreviewPipeline`）的所有视觉效果（阴影、预深度/速度、GTAO、平面镜面/透镜反射、前向不透明、天空盒、折射快照、透明、全套后处理、TAA/自动曝光历史、ToneMap）及 `FeatureExtensions` 扩展点保持与改造前完全等价。
- **错误与边界行为**：
  - `wasm32` 或 `load_op_dont_care == false` 设备上不再触发 `LoadOp::DontCare`，安全回退为 `LoadOp::Load`（`WriteClear` 不受影响）。
  - 传入跨帧陈旧 `RgHandle` 到任何 `PassBuilder` 声明接口（含仅作为附件使用而未在回调中读取 token 的情况）均在 `PassBuilder` 记入声明错误并在 `compile_and_execute` 入口返回带资源类别信息的 `Error`，不进入编译或 GPU 分配。
  - 帧构建、编译或队列提交任一步骤失败时，回滚 staged 历史更新且保留 `FrameSlot` 已分配的离屏纹理与缓冲槽位，下一帧可无泄漏恢复渲染。
  - 切视角/销毁视图且新帧提交成功后，该视图关联的所有命名历史槽位（无论内建或扩展创建）自动退回历史纹理池复用；提交失败则不提前回收。
  - RenderGraph 调试快照在存在已裁剪 Pass 时，Aliasing Barrier 准确归属到其真实执行 Pass 的 `id`。

### 技术设计

#### 整体方案

改造严格遵守项目既有的单向依赖分层 `rhi` ← `render/graph` ← `render/features` ← `render/pipeline`：`rhi` 层仅暴露零成本句柄身份键供缓存哈希使用；`render/graph` 拥有编译、资源池、按需 Barrier 合成、跨帧 BindGroup 缓存、只读执行资源视图与按 `(view_key, slot_key)` 托管的历史注册表；`render/pipeline` 在每帧视图构图前完成显式 `ViewPrepare`（统一场景剔除、阴影脏更新、后处理抖动计划与绘制列表生成）并管理 `FrameSlot` 错误安全与根 `FrameGlobals`；`render/features` 专注无隐式反向耦合的资源声明与 Pass 注册，Pass 级绑定统一收口至 RG 跨帧缓存，Per-Draw 材质绑定留在 `DrawResources` 但所有 RG 纹理一律通过类型安全 token 解析。

```text
rhi::gfx (resource_key)
   ▲
render/graph (P0 内核硬化)
   ├─ PassBuilder: 声明期 validate_generation
   ├─ compile.rs: 尊重 caps.load_op_dont_care
   ├─ allocator.rs: Aliasing Barrier 映射 alive_passes[first] -> orig pass_id
   ├─ execute.rs: RgPassResources 拆分借用 + 按需 Barrier 合成 + build_named_bind_group
   ├─ params.rs: 跨帧 FrameBindGroupCache (完整内容哈希 + 闲置帧 GC + 切设备清空)
   └─ history.rs / graph.rs: keyed (view_key, slot_key) 历史托管 + 离场视图统一回收
   ▲
render/features & render/pipeline (P1 管线解耦与收口)
   ├─ PbrRenderer::draw: FrameSlot 错误安全借用 → FrameGlobals 写入 root Blackboard
   ├─ ViewPrepare (显式前置阶段): post 计划/抖动 + ShadowAtlas 脏更新 + Planar 剔除 + 统一 draw 收集
   ├─ ShadowAtlas: RgPersistentTexture + import_persistent_texture，消费方全走 RG token
   ├─ ViewBuildContext: 结构化子模块，去掉 shadow_view / 硬编码 history_slots / 重复全局字段
   ├─ Pass 级绑定 (common::add_fullscreen_pass / ToneMap / OpaqueSnapshot / Skybox / Post): RG 跨帧 BindGroupCache
   ├─ Post 栈: 强类型 PostSlot 枚举 + 显式 Fallback 策略
   └─ ForwardOpaque & Transparent: 共用 RG 绑定与绘制记录辅助函数，保留 DrawResources Per-Draw 路径
```

#### 关键结构（按需）

- **`rhi::gfx` 资源身份方法**：在 `resource!` 宏内为 `Buffer`、`Texture`、`TextureView`、`Sampler`、`Bindings`、`GraphicsPipeline`、`gpu::BindGroupLayout` 增加 `pub fn resource_key(&self) -> usize`。
- **`RgPassResources<'ctx>`**：持有 `pass_id`、`generation`、`strict_validation`、`textures`、`buffers`、`subresource_views`、`pass_texture_redirects`，提供只读 `texture_srv` / `texture_uav` / `texture_raw_*` / `buffer_*` 方法；`PassContext` 委托给它并提供 `split_raster_resources_and_env(&mut self) -> Result<(&mut gpu::RenderPass<'ctx>, RgPassResources<'ctx>, &mut Env)>` 及 `build_named_bind_group` / `build_params_bind_group_with`（支持通过闭包从 `&Env` 取 `(&BindGroupLayout, &[Binding])`，无需预先克隆 `Pipeline` 反射数据）。
- **跨帧 `FrameBindGroupCache`**：记录 `device_id: Option<gfx::DeviceId>` 与 `frame_counter: u64`，每个 `CachedBindGroup` 带 `last_used_frame: u64`；`get_or_build` 先确保设备一致，命中即刷新 `last_used_frame`，未命中构建入桶；`advance_frame_and_gc(max_idle_frames)` 淘汰过期条目并删除空桶。
- **`HistoryRegistry` 命名槽位**：增加 `keyed: HashMap<(u64, &'static str), RgHistorySlot>`，提供 `get_or_allocate_keyed(view_key, slot_name, mode)` 与 `retire_missing_views(&HashSet<u64>) -> Vec<(RgPersistentTexture, gpu::TextureUsage)>`（兼容现有 `allocate_slot` / `retire_history_slot`）。
- **`ShadowAtlas` 持久化包装**：`shadow::Atlas` 持有 `persistent: RgPersistentTexture`（保存 `texture`/`view`/`desc`/`last_state`），通过 `graph.import_persistent_texture("ShadowAtlas", &atlas.persistent, ResourceStateFlags::SHADER_READ_PS)` 导入；阴影通道脏更新后由 RG 维护状态。
- **`ViewBuildContext<'a>` 结构化分组**：按职责分为公共只读/环境引用（`device`/`shaders`/`pipelines`/`cache`/`resources`/`pass`/`size`/`output_format`/`shadow_size`/`lights`/`view_proj`）与显式前置准备产物（`prepared: ViewPreparedData` 包含 `shadow_update`、`post`、`planar`、`forward` 子结构），不再平铺 28 个字段或携带 `shadow_view`、`history_slots`、`animation_seconds`。
- **`PostSlot` 枚举**：替代 `features/post` 中的字符串逻辑资源名（`Scene`、`Shadow`、`Depth`、`Velocity`、`ScreenAo`、`OldTaa`、`OldAdapt`、`Visibility`、`Scatter`、`Fog`、`Taa`、`Histogram`、`Adapt`、`Lens`、`Bokeh`、`Dof`、`Motion`、`Bright`、`Down1`、`Down2`、`Up1`、`Up2`、`Glow`、`Moments`、`Guided`、`Color`、`Output`），通过 `PostSlot::fallback()` 显式表达无上游时的 `Black`/`White`/`None` 回退语义。

#### 实现流程

1. **帧启动与全局发布**：`PbrRenderer::draw` 获取可用 `FrameSlot`（通过借用/恢复守卫保护错误路径）→ `prewarm`（收集 `FrameQueue` 并预热 PSO）→ 获取 Swapchain Surface → `rg_cache.begin_frame()`（保留跨帧 `bind_cache`，仅清每帧暂存表）→ 向 root `Blackboard` 写入单一真相源 `FrameGlobals`。
2. **显式视图准备（`ViewPrepare`）**：对每个 View 先创建 `View_{idx}_{key}` 作用域，并在调用 `Recipe::build_view` 之前显式执行 `ViewPrepare`：
   - 若启用后处理，通过 `graph.history_slot(view_key, "post_taa" / "post_adapt", ExactMatch)` 按需获取并导入历史，计算 TAA 抖动矩阵与 `ViewPostPlan`；
   - 执行 `shadow::Atlas::prepare`（脏检测）并用 `import_persistent_texture` 导入 `ShadowAtlas`；
   - 执行 `planar::Captures` 视锥/背面剔除；
   - 基于最终 `view_proj` 一次性完成主视图、阴影瓦片与平面反射的 draw 收集，写入 `ViewBuildContext::prepared`。
3. **无反向耦合的两段式构图**：`Recipe::build_view` 顺序执行各 Feature（含 `FeatureExtensions`）的 `prepare`（仅声明各自瞬态纹理句柄并填充 `SceneTextures`）→ 发布 `SceneTextures` 到视图 `Blackboard` → 顺序执行各 Feature 的 `add_passes`（`ToneMap`/`OpaqueSnapshot` 复用 `common::add_fullscreen_pass`；`Post`/`Skybox` 走 RG 跨帧 `BindGroupCache`；`ForwardOpaque`/`Transparent` 共用辅助函数并通过 `RgPassResources` 解析所有 RG 纹理含 `ShadowAtlas`）。
4. **编译、执行与提交收尾**：`compile_and_execute` 按 `caps.load_op_dont_care` 推导 LoadOp、按需合成 Barrier、分配纹理池（Aliasing Barrier 使用 `alive_passes[first]` 映射回原始 `pass.id`）并执行回调 → 队列提交成功后，调用 `rg_cache.retire_missing_view_histories(&active_views)` 与 `rg_cache.commit_frame_submission(4)`（同步推进历史提交、纹理池 GC 与 `bind_cache` 闲置 GC）；若任何环节报错，执行 `rollback_frame_submission()` 且 `FrameSlot` 缓存原样保留。

### 预估改动面

- **RHI 层**：`engine/runtime/rhi/api/gfx.rs`、`engine/runtime/rhi/wgpu/gpu_device.rs`（增加 `resource_key` 及核对 `LoadOp::DontCare` 保护）。
- **RenderGraph 内核**：`engine/runtime/render/graph/`（`allocator.rs`、`compile.rs`、`execute.rs`、`graph.rs`、`history.rs`、`params.rs`、`pass.rs` 及单测模块）。
- **Features & Pipeline 层**：`engine/runtime/render/features/`（`features.rs`、`common/common.rs`、`tonemap.rs`、`skybox.rs`、`shadow/shadow.rs`、`planar/planar.rs`、`forward/{forward,setup,queue}.rs`、`post/{post,setup,effects,tests}.rs`）与 `engine/runtime/render/pipeline/`（`pipeline.rs`、`composition.rs`、`tests/`）。
- **测试范围**：`falx-runtime` 全量单测与集成测试（新增针对 P0/P1 每项约束的回归测试）、`wasm32-unknown-unknown` 编译检查、`falx-cli build` 与无头浏览器实景渲染/RenderGraph 快照验证。
- **Wiki 目标**：实施验证完成后更新 `docs/wiki/engine/architecture.md` 的 RenderGraph / Features / Pipeline 章节。

## 验收

- Aliasing Barrier 归属准确：构造含前置被裁剪 Pass 与区间复用瞬态纹理的 RenderGraph 并解码 `FLXRG001` 快照 → Aliasing Barrier 的 `pass_id` 等于复用槽位 Pass 的原始声明 `id`（而非压缩后的 `exec_order`）；验证证据：`cargo test -p falx-runtime` 新增单测通过。
- 尊重 `caps.load_op_dont_care`：在 `load_op_dont_care == false` 的 `FakeDevice` 下编译带 `WriteOverwrite` 附件的 Pass → 推导出的 `LoadOp` 回退为 `Load`（而 `load_op_dont_care == true` 时仍推导为 `DontCare`）；验证证据：`cargo test -p falx-runtime` 新增单测与 `cargo check --target wasm32-unknown-unknown -p falx-editor` 通过。
- 跨帧 `BindGroupCache` 命中、完整哈希与闲置 GC：连续多帧执行使用 `RgPassParams` 与 `build_named_bind_group` 的 Pass → 第 2 帧起 `device.bind_group` 零新增调用，任一纹理/Buffer/Layout 变化后必重建不误命中，闲置超过 `max_idle_frames` 后淘汰且切换设备清空；验证证据：`cargo test -p falx-runtime` 新增计数单测通过。
- `PassContext` 无克隆借用与声明期校验：向 `PassBuilder` 传入跨帧陈旧纹理/Buffer 句柄（包括仅作附件绑定）并执行 `compile_and_execute` → 校验阶段立即返回陈旧句柄错误，且 `ForwardOpaque`/`Transparent`/`Skybox`/`Post`/`ToneMap`/`OpaqueSnapshot` 执行回调内消除为绕开借用冲突所做的 `TextureView::clone()` 与 `pipe.bindings.clone()`；验证证据：`cargo test -p falx-runtime` 声明期报错单测与代码核查。
- 按需 Barrier 合成：在 `capture_mode == RgCaptureMode::Off` 且未开启显式 Barrier 合成时执行编译 → 跳过 `synthesize_barriers`（`cache.barriers` 为空），开启 `RgCaptureMode::Live` 或 `CaptureNextFrame` 后快照完整保留全部 Transition 与 Aliasing Barrier；验证证据：`cargo test -p falx-runtime` 新增单测通过。
- 泛化 History 与 `ShadowAtlas` 全 RG 化：扩展 Feature 通过通用 `(view_key, slot_name)` API 申请跨帧历史且视图离开提交后自动回收、`PbrRenderer` 移除硬编码 `(RgHistorySlot, RgHistorySlot)` 二元组、`ViewBuildContext` 移除 `shadow_view` 且全部阴影消费 Pass 走 RG `RgRead` token → 扩展历史跨帧生效与回收正常、光源与物体静止时 `ShadowMap` 仍保持 0 Pass 复用；验证证据：`cargo test -p falx-runtime` 新增单测通过。
- 显式 `ViewPrepare`、`PostSlot` 强类型化、`common.rs`/`FrameGlobals` 激活与 `FrameSlot` 错误安全：`PrePassFeature::prepare` 不再调用 `prepare_post`、`ForwardOpaqueFeature::prepare` 不再回写 `shadow_update`/`planar_pass_batches`、`features/post` 移除字符串逻辑资源 `HashMap`、`ToneMap`/`OpaqueSnapshot` 复用 `common::add_fullscreen_pass`、`FrameGlobals` 成为全局资源单一来源、模拟单帧失败后继续渲染下一帧 → 缓存离屏输出与缓冲槽位未丢失且历史未污染；验证证据：`cargo test -p falx-runtime` 全量回归（含错误恢复、`post_stack` 与 `extensions` 测试）通过。
- 端到端与实景视觉回归：执行全量单测、Wasm 检查、编辑器打包与无头浏览器实景检查 → `cargo test -p falx-runtime`、`cargo check --target wasm32-unknown-unknown -p falx-editor`、`falx-cli build` 全部通过，`college-office` 渲染零报错且 RenderGraph 调试面板序列图/DAG/物理资源池正常，`docs/wiki/engine/architecture.md` 同步更新；验证证据：命令退出码 0 与无头浏览器 DOM/截图检查结果。
