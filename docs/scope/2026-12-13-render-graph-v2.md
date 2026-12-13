> 由 scope skill 于 2026-12-13 生成
> 状态：已批准 2026-12-13
> 读者：引擎、渲染、编辑器开发者与验收人员

# Falx RenderGraph v2 与三层渲染架构

## 目标

当前 [graph.rs](../../engine/runtime/render/graph.rs) 仅实现 158 行严格 SSA 拓扑排序，不管理资源生命周期、不裁剪无用通道、不合并 RenderPass、不校验状态访问，且每次仅作用于单个视图。这导致 [pbr_renderer.rs](../../engine/runtime/render/pbr_renderer.rs) 不得不为同一物理纹理虚构多个伪逻辑名并多次开关 RenderPass，[post.rs](../../engine/runtime/render/post.rs) 必须靠手工硬编码 `Step::slot()` 与 256 组合穷举单测维持纹理复用，且编辑器缺少渲染图与资源生命周期的可视化诊断手段。

本次迭代参考 UE RDG 的核心流程并针对 Rust 与跨端 `wgpu` 架构进行精简重构，达成三个结果：

1. 在 `falx-runtime` 中建成 Rust-native、每帧零碎片重建、带严格编译期/运行期校验与自动优化的 RenderGraph 内核。
2. 将 `engine/runtime/render/` 重构为 `graph` ← `features` ← `pipeline` 单向三层架构，全量迁移现有 PBR 与后处理管线，同时支持按场景组合不同渲染管线（主相机与轻量预览/缩略图）。
3. 打通自包含紧凑二进制调试快照与浏览器 React 编辑器可视化工作台，提供节点依赖图、Pass × Resource 生命周期序列图与物理资源槽位复用视图及双向点击联动。

## 决策基线

### 需求决策

- **全栈端到端一次交付**：本期同时交付新 RenderGraph 内核、`#[derive(RgPassParams)]` 轻量 proc-macro crate、RHI `BufferSlice` 扩展、`render/{graph, features, pipeline}` 三层架构与现有 PBR/后处理全量迁移（落地 `MainPbrPipeline` 与 `PreviewPipeline`），以及编辑器 Wasm 二进制桥接与 Web 三视图可视化面板。
- **核心优化基线**：单队列（Graphics）主干；自动死 Pass 与死资源裁剪；资源 Usage Flags 自动推导；**面向移动端的全自动 Attachment `LoadOp`（含 `DontCare`）/ `StoreOp`（含末用与 MSAA Resolve 后自动 `Discard`）推导**；**Memoryless（片上暂态纹理）自动推导**；**相邻同 RT 合并与单套流程多 Subpass 建模/自动降级**；**生命周期驱动的瞬态物理资源池复用与 Buffer 切片池**（直接取代 `post.rs` 手工 `Step::slot()` 与 `pbr_renderer.rs` 伪 SSA 命名）。
- **多 View 与托管 History**：单帧所有 View 共用同一张 RenderGraph，支持嵌套 Scope 隔离与跨 View 裁剪/资源复用；跨帧 History 由 Graph 托管状态接力与旧纹理自动退池，支持首帧/Resize Fallback 与动态分辨率复用模式。
- **渲染管线与特性拆分粒度**：建立 `common`、`shadow`、`planar`、`forward`、`skybox`、`tonemap`、`post` 特性目录；`post/` 按逻辑模块适度拆分并沿用现有成熟后处理算法，不强行将 18 个后处理步骤拆成 18 个孤立文件。
- **可视化调试交互要求**：支持 `Off`（零开销）、`CaptureNextFrame`（单帧抓取定格）与 `Live`（低频刷新）；在编辑器 Web 面板内提供可切换的 **DAG 节点依赖图**、**Pass × Resource 生命周期序列图** 与 **物理资源槽位复用 2D 视图**；点击资源高亮所有读写它的 Pass（区分读写），点击 Pass 高亮它读写的全部资源并展示自动生成的 Pre-Barriers，切换视图保持同一选中焦点。
- **四端兼容与视觉一致性**：WebGPU、Windows DX12、Windows PC Vulkan 与 Android Vulkan 四端功能与渲染画质与迁移前保持一致（Android 仍保留不启用重型后处理路径的行为）。
- **明确不做**：一期不做 Async Compute / Copy 多队列调度与 Split Barrier（仅在数据结构预留字段）；不做绕开 `wgpu` 的原生 `ash`/DX12 Placed Heap 或原生 `vkCmdNextSubpass` 逃生口，也不在本期扩展 `falx-shader-build` 的 `subpassLoad` 编译路径（当前 `wgpu` 端通过单套流程自动降级为顺序 RenderPass）；不做单逻辑 Buffer 动态字节区间分裂树；不强制开启硬件 `TIMESTAMP_QUERY`（仅在快照协议预留 `gpu_time_ms: Option<f32>`）；不引入第三方外部二进制序列化 crate 或外部 Graphviz 依赖。

### 技术决策

- **目录与单向分层**：核心内核留在 `engine/runtime/render/graph/`，确立 `rhi` ← `render/graph` ← `render/features` ← `render/pipeline` 严格单向依赖，`graph` 严禁引用上层渲染业务；proc-macro 独立置于 workspace 成员 `engine/macros/render-graph/`（`falx-rg-macros`，`proc-macro = true`）并由 `render::graph` 重导出，零运行时体积。
- **零碎片 Safe Rust 内存模型**：跨帧 `RenderGraphCache` 持有全部平坦 `Vec<T>` 存储与物理资源池，每帧 `.clear()` 复用容量、节点间使用 `u32` 索引与 `Range<u32>` 切片，避免指针图与 `unsafe` 分配器；单帧构建器 `RenderGraph<'a, Env>` 结合 `PassContext::split_cmd_and_env()` 彻底规避跨 Pass 闭包 `&mut` 借用冲突。
- **Pass 范式与便捷绑定边界**：内核唯一入口为 **Builder + 消费式 `FnOnce` 闭包**，收敛为 `Raster` / `Compute` / `Copy` 三类一等 Pass；上层提供极薄 `RgRasterPass` / `RgComputePass` / `RgCopyPass` Trait 适配器。内核与 Shader 绑定完全解耦，上层通过 `#[derive(RgPassParams)]` + `RgFromBlackboard` + `RgParamBinder` 对接项目现成的离线 Naga 反射 `bind_by_name` 与帧内 BindGroup 缓存（并预留 Bindless 适配）。
- **适配 `wgpu 30.0.1` 的资源复用、状态机与移动端 TBDR 策略**：
  - `wgpu` 不暴露 Placed Heap、显式 Barrier 与原生多 Subpass；Compile 阶段仍完整执行状态机、Barrier 推导、多 Subpass 分组与 Memoryless 判定（用于严格校验、合并优化、可视化诊断，并为未来原生 Vulkan/Metal 后端保留零上层改动的扩展骨架）。
  - RHI 层在 [gpu.rs](../../engine/runtime/rhi/api/gpu.rs) 扩展 `Binding::BufferSlice`、`LoadOp::DontCare`、`TextureUsage::TRANSIENT` 以及 `Capabilities` 移动端能力探测位（`load_op_dont_care`、`transient_attachments`、`native_subpasses`、`framebuffer_fetch`）；`WgpuDevice` 映射 `wgpu 30.0.1` 的 `LoadOp::DontCare` 与 `TextureUsages::TRANSIENT`，在标准 WebGPU 等不支持平台透明安全降级。
  - **Subpass 与 Framebuffer Fetch（片上既读又写）自动回退契约**：
    - 区分三类片上局部读语义：① **只读 `InputAttachment`（读 A 写 B）**：在 `native_subpasses == false` 时 100% 单套流程自动拆为顺序 RenderPass，A 自动恢复 `Store + SAMPLED`；② **单层全屏 Fetch 读写（`FetchKind::SingleLayer`，对同一附件 A 既读又写且无同 Pass 重叠图元自叠加依赖）**：状态机放行为合法读写特例，在 `framebuffer_fetch == false` 时由 Compile 自动执行 **Ping-Pong 回退**（原 `A` 降级为 `SHADER_READ_PS` 输入，自动从瞬态池分配同规格 `A'` 作为新写入目标并在 Pass 结束后把逻辑句柄 `A` 重定向至 `A'`，零额外拷贝）；③ **多图元重叠可编程混合 Fetch（`FetchKind::OrderedOverlap`，依赖栅格化顺序自叠加）**：无法在非 Fetch 硬件上等价自动回退，`framebuffer_fetch == false` 时由校验器明确拒绝，业务 Feature 据 `Capabilities.framebuffer_fetch` 切换硬件固定混合或替代分支。
    - Shader 层当前 `wgpu` 后端走 `textureLoad` / 普通采样；未来接入原生 Subpass / Framebuffer Fetch 后端时借助既有 `falx-shader-build` WESL 编译期抽象按目标展开为 `subpassLoad` / `framebufferFetch` 或 `textureLoad`。
  - 后端通过 `RgTransientAllocator` 抽象在 `wgpu` 上落 `PooledResourceAllocator`（Texture 按 `(Desc, deduced_usage, is_memoryless)` 桶复用 + 大 Buffer Pool 切片复用），预留未来原生 `AliasedHeapAllocator` 替换位。
- **状态机精细边界**：Texture 支持 `Mip × ArrayLayer` 与复合格式 `Depth / Stencil` 双 Aspect 懒展开、Barrier 邻接合并、整图自动折叠、跨 Pass Look-Ahead 连续只读合并，以及默认强制 UAV Barrier + 显式 `AllowUavOverlap` 豁免；Buffer 统一走逻辑 Whole Buffer + 物理 `RgBufferSlice { buffer, offset, size }`，提供 `import_buffer_slice` 覆盖外部大 Buffer 分段导入。
- **紧凑二进制快照通道**：复写项目既有 [binary.rs](../../engine/runtime/foundation/binary.rs) 编码自定义小端二进制格式 `FLXRG001`（魔数/版本头 + 字符串去重表 + 扁平定长记录），经现有 Wasm 线性内存 `output` 通道零 JSON 解析直传前端 React 编辑器以 `ArrayBuffer`/`DataView` 解码。

## 设计视图

### 功能设计

#### 开发者构图与管线组合体验
- **统一构图入口**：渲染循环每帧调用 `cache.begin_frame::<RenderEnv>()` 获取单帧 `RenderGraph`，按 View 调用 `graph.with_scope(scope_name, |g| pipeline.build(g, view_ctx))` 将多视图装配进同一张图。
- **分层 `Blackboard` 与深度免手拿**：
  - 根层存放帧级共享资源（如 `FrameGlobals`），各 View Scope 压入局部 `Blackboard` 存放该视图独有的 `SceneTextures`（含 `depth`、`scene_color`、`velocity`、`shadow_atlas`），查找时自底向上回溯，退出 Scope 自动弹出。
  - Raster Pass 声明 Attachment 时表达语义意图（`AttachmentAccess::WriteClear(v)` / `WriteOverwrite` 全屏覆写 / `ReadModifyWrite` 续写），无需手填易错的 `LoadOp::DontCare` 或 `StoreOp::Discard`——由编译器自动推导最优片上加载/写回与 Memoryless 标记；通过 `pass.use_depth_stencil_from_blackboard(...)` / `use_depth_readonly_from_blackboard()` 直接挂载当前 View 深度，执行体无需接触深度句柄。
  - 需要逐像素片上读取前序 RT 的 Raster Pass 使用 `pass.read_input_attachment(handle)` 声明只读同像素输入（读 A 写 B）；需要在同一目标附件上片上**既读又写**（Framebuffer Fetch）的 Pass 使用 `pass.use_color_target_fetch(slot, handle, FetchKind::SingleLayer | OrderedOverlap)`：`SingleLayer`（如全屏原地光照/合成）在无硬件 Fetch 时自动走瞬态 Ping-Pong 回退，只需维护一套流程；`OrderedOverlap`（多图元重叠可编程混合）受硬件栅格化顺序限制，无 `framebuffer_fetch` 能力时由校验器明确报错提示走替代 Feature。
  - 采样读取深度或公共场景纹理的 Pass 可通过 `#[derive(RgPassParams)]` 配合 `#[rg(from_blackboard)]` 一键完成“拉取句柄 + 声明 Read 依赖 + 自动准备 BindGroup 绑定”，特殊 Pass 也可退回底层裸 Token API。
- **跨帧 History 透明接力**：深层特性直接调用 `graph.import_history(&view_state.taa_history, desc, HistoryFallback::Black)` 读取上帧纹理（首帧或尺寸不匹配时自动回退 1×1 Fallback 纹理并返回 `is_valid = false`），随后调用 `graph.extract_history(curr, &view_state.taa_history, final_state)` 注册帧末接力；执行完毕自动更新物理句柄与状态并归还旧纹理入池，无需层层返回 Receipt。一次性自定义导出仍可使用 `export_texture` / `outputs.take(receipt)`。
- **可组合管线**：
  - `MainPbrPipeline`：组合 `Shadow` → `Planar` → `Forward`（含 PreDepth/Velocity/Opaque/Snapshot/Transparent）→ `Skybox` → `Post`（或未启用后处理时的 `ToneMap`）。
  - `PreviewPipeline`：精简组合轻量 `Shadow`（按需）→ `Forward` → `Skybox` → `ToneMap`，服务于编辑器模型/材质预览（`WORLD_MODEL_PREVIEW` / `WORLD_MATERIAL_PREVIEW`）、缩略图与无后处理精简场景。
- **开发期错误防护与调试直通**：
  - 编译期：`ctx.texture_srv` 仅接受 `RgRead<TextureTag>`、`ctx.texture_uav` 仅接受 `RgWrite<TextureTag>`，读写权限错配无法通过编译。
  - 运行期 Strict Validation（Debug/Dev 及单测开启）：捕获跨 Pass 混用 Token、跨帧残留句柄、同 Pass 重叠 Subresource 读写冲突、读取未初始化 Transient 资源、依赖环等错误，返回携带 Pass 名称与资源名称的明确 `Error`。
  - `ImmediateMode` 开关：开启后跳过延迟重排与池复用，按 `AddPass` 原地立即分配与录制，用于快速隔离 Pass 逻辑问题与图调度问题。

#### 编辑器可视化面板交互
- 在浏览器编辑器通过 `PanelRegistry` 注册 **RenderGraph** 调试面板，默认捕获模式为 `Off`（不采集任何快照数据）。
- **顶部工具栏**：提供「抓单帧（定格）」「实时跟随（低频）」「停止」模式切换，View/Tab 切换（**节点图 / 序列图 / 资源池复用**），「显示已裁剪项」勾选框，Scope 折叠控制与资源/Pass 名称搜索框。
- **视图 1（DAG 节点依赖图）**：按拓扑深度从左到右排布；按 `Raster / Compute / Copy` 配色；合并为同一物理 `BeginRenderPass` 的相邻 Raster Pass 用外框分组；被裁剪 Pass 以半透明虚线展示；支持缩放、拖拽与 Scope 折叠。点击 Pass 高亮直接上下游边与节点；点击边展示传递的资源与状态转换。
- **视图 2（Pass × Resource 生命周期序列图）**：X 轴顶部固定表头按执行序显示 Pass（顶条标出合并 `RenderPassGroup`），Y 轴左侧固定表头列出资源（支持按 `Transient / External / Extracted` 分组与按字节大小排序）。每行绘制 `[first_use..=last_use]` 生命周期横条，读写格点以 `W` / `R` / `RW` 徽章区分，格点左缘标示 Barrier 触发点（悬停显示 `old_state → new_state`）。
  - 点击资源行：高亮整行与 X 轴上所有读写它的 Pass 列（写列与读列异色区分）。
  - 点击 Pass 列：高亮整列与 Y 轴上它读写的全部资源行（读行与写行异色区分）。
- **视图 3（物理资源槽位复用 2D 视图）**：展示每个物理 Texture 槽位与 Buffer 切片池按时间轴复用的逻辑资源矩形块，并在顶部统计「逻辑总需求显存 vs 实际峰值显存与节省比例」。
- **共享联动与右侧 Inspector**：三视图共享 `SelectionState`；右侧 Inspector 随焦点展示 Pass 读写清单、Attachment 最终推导的 `LoadOp`（标注自动 `DontCare`）与 `StoreOp`（标注自动 `Discard`）、所属逻辑 Subpass 分组及是否降级展开、自动生成的 Pre-Barriers（Transition / UAV / Aliasing）与预留 GPU 耗时，或展示 Resource 规格、`deduced_usage`、`Memoryless` 命中状态、完整状态变迁链与同槽复用前后任；点击清单条目可直接跳焦。`?mock=1` 模式下由 `MockEngineBridge` 提供代表性二进制快照支撑无 Wasm 前端开发。

### 技术设计

#### 整体方案

```mermaid
flowchart LR
    subgraph Macros["engine/macros/render-graph"]
        PM["falx-rg-macros: #[derive(RgPassParams)]"]
    end

    subgraph Runtime["engine/runtime (falx-runtime)"]
        RHI["rhi (gpu::Device + BufferSlice + wgpu)"]
        RG["render/graph (纯图内核 + FLXRG001 二进制快照)"]
        Feat["render/features (RenderFeature + common/shadow/planar/forward/skybox/tonemap/post)"]
        Pipe["render/pipeline (MainPbrPipeline / PreviewPipeline)"]
        App["application/browser.rs (输出线性内存)"]
        PM --> RG
        RHI --> RG
        RG --> Feat
        Feat --> Pipe
        Pipe --> App
    end

    subgraph Editor["engine/editor"]
        Wasm["web/editor_web.rs (editor_rg_*)"]
        Bin["ui/src/core/renderGraphBinary.ts (DataView 解码)"]
        UI["ui/src/panels/renderGraph/ (DAG / Timeline / Pool / Inspector)"]
        App --> Wasm
        Wasm -->|"Wasm 线性内存 FLXRG001"| Bin
        Bin --> UI
    end
```

模块职责与所有权：
- **`engine/macros/render-graph/`**：独立 `proc-macro = true` crate，解析结构体字段与 `#[rg(...)]` 属性，仅生成 `RgPassParams::declare` 与 `RgPassParams::write_bindings` 实现，不耦合任何运行时内部实现细节。
- **`engine/runtime/rhi/`**：[gpu.rs](../../engine/runtime/rhi/api/gpu.rs) 新增 `Binding::BufferSlice { buffer: &'a Buffer, offset: u64, size: Option<u64> }`（保留原 `Binding::Buffer` 兼容）、`LoadOp::DontCare`、`TextureUsage::TRANSIENT` 及 `Capabilities` 移动端能力探测位（`load_op_dont_care`、`transient_attachments`、`native_subpasses`、`framebuffer_fetch`）；[gpu_device.rs](../../engine/runtime/rhi/wgpu/gpu_device.rs) 映射到 `wgpu 30.0.1` 对应原语（在不支持 `DontCare` 或 `TRANSIENT` 的平台透明安全降级），并在创建 `Buffer`/`Texture`/`BindGroup` 时透传调试 `label`（如有）。
- **`engine/runtime/render/graph/`**：拥有虚拟资源与 Pass 元数据、编译产物、`HistoryRegistry`、`PooledResourceAllocator` 与 `RgDebugSnapshot` 采集编码器；严禁依赖 `features/`、`pipeline/` 或任何 UI 类型。
- **`engine/runtime/render/features/`**：定义 `RenderFeature` 与场景公共 Blackboard/参数块（如 `SceneTextures`、`SceneDepthRead`），将现有阴影图集、平面反射/薄透镜、前向几何、天空盒、基础 ToneMap 与后处理解耦为独立特性；`features/common/` 存放可复用的 `Blit` / `Fullscreen` / `Clear` 通用 Pass。
- **`engine/runtime/render/pipeline/`**：持有 `RenderGraphCache` 与跨帧 `ViewHistoryState`；将同一帧的多个 `PbrPass`/预览视图按各自 `PipelineKind` 编排进同一张单帧 `RenderGraph`，统一编译并提交单个 `gpu::CommandBuffer`。
- **`engine/editor/`**：[editor_web.rs](../../engine/editor/web/editor_web.rs) 暴露捕获模式设置与二进制快照拉取函数，复用 `BrowserState.output`；前端 `WasmEngineBridge` 拷贝 `Uint8Array` 后交由 `renderGraphBinary.ts` 直接解码为不可变视图模型。

#### 关键结构

1. **核心句柄与编译期令牌（`render/graph/handle.rs`）**
   - `RgHandle<T>`：`{ index: u16, generation: u16, _marker: PhantomData<fn() -> T> }`（`TextureTag` / `BufferTag`）。
   - `RgRead<T>` / `RgWrite<T>`：`{ handle: RgHandle<T>, pass_id: u16, subresource: SubresourceRange }`，在编译期隔离读/写权限并在 Debug 下核对 `pass_id` 与 `generation`。
   - `RgExported<T>`：`{ export_index: u16, generation: u16 }`（一次性收据导出）；`RgHistorySlot`：`{ slot_id: u32, mode: HistoryReuseMode }`（指向 `HistoryRegistry` 中的持久化槽位）。
   - `SubresourceRange`：`{ base_mip: u16, mip_count: u16, base_layer: u16, layer_count: u16, aspect: RgTextureAspect }`，默认覆盖整张资源。

2. **资源与状态机模型（`render/graph/resource.rs`, `barrier.rs`）**
   - `ResourceBacking<Desc, RhiHandle>` 枚举严格区分 `Transient { desc, deduced_usage }`、`External { rhi, initial_state, final_state }`、`Extracted { desc, deduced_usage, final_state, target: ExtractTarget }`（`Receipt(u16)` 或 `History(RgHistorySlot)`）。
   - `ResourceStateFlags`（Bitflags）：区分只读位（`VERTEX` / `INDEX` / `INDIRECT` / `UNIFORM` / `SHADER_READ_VS/PS/CS` / `INPUT_ATTACHMENT` / `DEPTH_STENCIL_READ` / `COPY_SRC` / `PRESENT`）、排他写位（`COLOR_ATTACHMENT_WRITE` / `COLOR_ATTACHMENT_FETCH_RW` / `DEPTH_STENCIL_WRITE` / `STORAGE_WRITE_*` / `STORAGE_READ_WRITE_*` / `COPY_DST`）与 `UNDEFINED`，辅以 `TextureLayoutGroup` 合法性映射（支持 `DEPTH_STENCIL_READ | SHADER_READ_*` 合并到只读深度布局；`COLOR_ATTACHMENT_FETCH_RW` 作为显式合法读写特例允许同 Pass 对同一 Color Attachment 片上既读又写）。
   - `TextureNode` 记录编译推导结果 `memoryless_eligible: bool`（是否满足逻辑片上瞬态条件）与 `is_memoryless: bool`（结合后端 `Capabilities.transient_attachments` 且未被 Subpass 降级拆开后的最终结果）；命中 `is_memoryless` 时自动向 `deduced_usage` 写入 `TextureUsage::TRANSIENT`。
   - `ResourceStateTracker`：`Whole(ResourceStateFlags)` 走 O(1) Fast Path；局部 Mip/Layer 或复合格式单 Aspect 访问时惰性展开为 `Split(Range<u32>)` 指向平坦 `subresource_states` 池，整图统一转换后自动折叠回 `Whole`。
   - `RgBufferSlice`：`{ buffer: gfx::Buffer, offset: u64, size: u64 }`，统一屏蔽独立 Buffer 与切片池差异。

3. **跨帧容器、Pass 与绑定契约（`render/graph/graph.rs`, `pass.rs`, `params.rs`）**
   - `RenderGraphCache`：跨帧保留平坦 `Vec`（`textures`、`buffers`、`accesses`、`color_targets`、`barriers`、`subresource_states`、`scopes`）、`HistoryRegistry`、`PooledResourceAllocator`、`FrameBindGroupCache` 与 `generation` 计数器。
   - `PassKind`：`Raster { color_targets: Range<u32>, input_attachments: Range<u32>, depth_target: Option<DepthStencilBinding> }` / `Compute` / `Copy`；`AttachmentAccess` 区分 `WriteClear(v)` / `WriteOverwrite` / `ReadModifyWrite` / `FetchReadWrite(FetchKind)`（`FetchKind::{SingleLayer, OrderedOverlap}`）；`RenderPassGroup` 建模为 `{ attachments, subpasses: Range<u32>, lowered_to_sequential: bool }`，`SubpassNode` 记录 `{ color_indices, input_indices, has_depth, passes: Range<u32> }`；`PassNode<'a, Env>` 预留 `queue: QueueType`、`flags: PassFlags`（含 `NeverCull` / `AllowUavOverlap` / 预留 `AsyncCompute`）、`scope_id: u16`、`rp_group_id: Option<u32>` 与 `subpass_index: u16`。
   - `RgPassParams`：`declare(self, pass) -> Self::Bound` + `write_bindings(bound, ctx, binder)`；`#[derive(RgPassParams)]` 支持 `#[rg(read_vs|read_ps|read_cs|uav_cs|uav_rw_cs|uniform|sampler, name = "...")]` 与 `#[rg(from_blackboard)]`；`RgParamBinder` 对接现有 Naga 反射 `bind_by_name` 与帧内哈希缓存。

4. **物理资源复用接口（`render/graph/allocator.rs`）**
   - `trait RgTransientAllocator`：`plan_allocations(lifetimes, descs)`、`acquire_texture`、`acquire_buffer_slice`、`end_frame_gc(max_idle_frames)`、`debug_slot_records()`。
   - 一期默认实现 `PooledResourceAllocator`：Texture 按 `(TextureDesc, deduced_usage, is_memoryless)` 桶与 `[first_use, last_use]` 区间不重叠复用（Memoryless 纹理独立归桶且带 `TextureUsage::TRANSIENT`，含 `ViewCache` 按 `ViewDesc` 缓存 `TextureView`）；Buffer 按对齐桶与大物理 `gfx::Buffer` 线性/区间切片复用，返回 `RgBufferSlice`；超 N 帧未用自动 GC 释放。

5. **自定义紧凑二进制快照格式 `FLXRG001`（`render/graph/snapshot.rs` & `renderGraphBinary.ts`）**
   - 全部小端字节序，编码复写 `foundation::binary::Writer`，前端用 `DataView` 顺序读取：
     - **Header（固定 56 B，8 字节对齐）**：`magic: [u8; 8]` (`b"FLXRG001"`)、`version: u16` (`1`)、`flags: u16`（含后端 `native_subpasses` / `transient_attachments` 能力位）、`frame_index: u64`、`logical_memory_bytes: u64`、`physical_memory_bytes: u64`、10 个段计数（`string_count` / `scope_count` / `pass_count` / `rp_group_count` / `subpass_count` / `resource_count` / `access_count` / `barrier_count` / `edge_count` / `pool_slot_count`，均 `u16`）。
     - **String Table**：去重 UTF-8 字符串表（`byte_len: u16` + 字节），其余所有名称统一存 `u16` 字符串索引。
     - **Flat Tables**：依次写入 `Scopes`（`name_id, parent_scope`）、`RpGroups`（`first_pass, pass_count, subpass_start, subpass_count, color_count, has_depth, lowered_from_subpass`）、`Subpasses`（`rp_group_id, subpass_index, first_pass, pass_count, input_attachment_count`）、`Passes`（`name_id, scope_id, kind, queue, flags, is_culled, rp_group_id, subpass_index, gpu_time_ms: f32 (NaN 表 None), reads_range, writes_range, barriers_range`）、`Resources`（`name_id, kind, backing, flags (含 is_culled / memoryless_eligible / is_memoryless), format, width, height, depth_or_layers, mip_levels, size_bytes, deduced_usage, first_use, last_use, pool_slot_id, pool_offset`）、`Accesses`（`pass_id, resource_id, state_flags, mode, subresource, load_op, store_op, opt_flags (含 load_dont_care / store_discard)`）、`Barriers`（`pass_id, resource_id, barrier_kind, old_state, new_state, subresource, alias_prev_resource`）、`Edges`（`from_pass, to_pass, resource_id, dep_kind`）与 `PoolSlots`（`slot_id, kind, is_memoryless, capacity_bytes, desc_summary_id`）。

#### 实现流程

1. **Build 阶段**：
   - `RenderGraphCache::begin_frame` 递增 `generation` 并 `.clear()` 平坦存储；
   - Pipeline 调度器按帧内各 View 依次开启 `graph.with_scope(view_label, |g| ...)`，在局部 `Blackboard` 写入基础目标/深度句柄并执行对应 `Pipeline` 的有序 `RenderFeature` 列表；
   - 各 Feature 调用 Builder 闭包或 Trait 节点注册 Pass 与资源读写依赖（支持 `#[derive(RgPassParams)]` 与 `import_history` / `extract_history`）。
2. **Compile 阶段（纯数据线性管线）**：
   - **依赖构建**：按声明序追踪各资源（或其活跃 Subresource）的 `last_writer` 与 `readers`，建立 RAW/WAR/WAW 边并执行同 Pass 读写冲突校验；
   - **死节点裁剪**：从 `NeverCull` Pass 以及写入 `External` / `Extracted` 资源的最终贡献者反向 Flood-Fill 标记存活 Pass 与资源；
   - **同 RT 合并与多 Subpass 编排 + 自动降级**：
     - 首先合并同一 Subpass 内共享完全相同 Attachment 的相邻存活 `Raster` Pass（满足 5 项条件：同为 `Raster`、Color/Depth Attachment 与 Subresource 完全一致、后者访问不为 `WriteClear`、两者间无当前 Attachment 的非 Attachment 访问、后者外部资源依赖不指向前者写入从而支持 Barrier Hoist 到组首）；
     - 其次，当相邻 `Raster` Pass 通过 `read_input_attachment` 消费前序同尺寸 Attachment（且无跨像素采样与 Barrier Hoist 冲突）时，将其编排进同一 `RenderPassGroup` 的下一个 `Subpass`；
     - **后端能力降级（Single-Pipeline Lowering）**：
       - 当 `Capabilities.native_subpasses == false`（当前 `wgpu` 后端）时，在保留逻辑 Subpass 元数据供可视化展示的同时，自动将多 Subpass 组展开为顺序物理 RenderPass，并将跨拆开组的 `INPUT_ATTACHMENT` 访问降级为 `SHADER_READ_PS`（使中间纹理恢复 `SAMPLED` Usage 与 `StoreOp::Store`）；
       - 当 `Capabilities.framebuffer_fetch == false` 时，对 `FetchReadWrite(SingleLayer)` 自动执行 **Ping-Pong 降级**：保留旧物理版本作为 `SHADER_READ_PS` 只读输入，在池中自动分配同规格新虚拟写入节点 `A'` 并于该 Pass 后将逻辑句柄 `A` 重定向至 `A'`（零额外拷贝）；对 `FetchReadWrite(OrderedOverlap)` 则在校验期明确返回 `Error` 拒绝静默错误渲染；
   - **生命周期、自动 Load/Store 与 Memoryless 推导**：
     - 计算存活 Transient 资源的 `[first_use, last_use]` 与物理 `RenderPassGroup` 区间 `[first_rp_group, last_rp_group]`，聚合 `deduced_usage`；
     - **自动 `LoadOp`**：组首 Pass 声明 `WriteClear(v)` 保持 `Clear(v)`；声明 `WriteOverwrite` 或对无前序写入的 Transient 首用自动推导为 `LoadOp::DontCare`；存在有效前序写入且为 `ReadModifyWrite` 才用 `LoadOp::Load`；
     - **自动 `StoreOp`**：Attachment 在当前物理 `RenderPassGroup` 后无后续存活消费者且非 `External`/`Extracted` 时自动推导为 `StoreOp::Discard`；MSAA Color Attachment 配置了 `resolve_target` 且 MSAA 自身后续无消费者时，MSAA 附件自动 `StoreOp::Discard`、仅写回 `resolve_target`；只读深度保持 `ops: None`；
     - **自动 `Memoryless`**：对同时满足 5 项条件（`Transient`、生命周期封闭于单物理 `RenderPassGroup`、`deduced_usage` 仅含片上附件用途、`LoadOp != Load && StoreOp == Discard`、`Capabilities.transient_attachments == true`）的纹理自动置 `is_memoryless = true` 并附加 `TextureUsage::TRANSIENT`；前 4 项满足但后端不支持时记录 `memoryless_eligible = true` 并透明回退为普通池化纹理；
   - **状态机与 Barrier 合成**：运行 Whole+Lazy Split 追踪、邻接 Subresource Barrier 合并、整图重折叠、跨 Pass Look-Ahead 连续只读合并、默认 UAV Barrier（尊重 `AllowUavOverlap`）以及帧末 `External`/`Extracted` 的 Epilogue 状态转换。
3. **Execute 与 Reset 阶段**：
   - 调用 `RgTransientAllocator::plan_allocations` 为所有存活 Transient 资源分配物理 Texture 槽位或 `RgBufferSlice`（并记录复用关系与内存统计）；
   - 按拓扑/合并后的 `RenderPassGroup` 顺序遍历执行：合并组仅调用一次 `encoder.render_pass(...)`，组内各逻辑 Pass 依次回调 `execute_fn(&mut PassContext)`；`Compute` / `Copy` Pass 对应录制 `compute_pass` / `copy_*`；
   - 命令提交成功后，原子提交 `HistoryRegistry` 新物理句柄与 `last_state`、将替换下来的旧 History 物理资源退池，并执行资源池闲置 GC；若提交失败则回滚历史状态不污染下帧；
   - 若本帧捕获开启，打包 `RgDebugSnapshot` 并编码为 `FLXRG001` 字节流存入快照槽；若为 `CaptureNextFrame` 模式则自动切回 `Off`。
4. **编辑器可视化渲染流程**：
   - 前端面板点击「抓帧」或开启「实时」时经 `WasmEngineBridge` 调用 `editor_rg_set_capture`，每帧按需调用 `editor_rg_snapshot` 从 Wasm 线性内存拷贝 `FLXRG001` 字节并经 `renderGraphBinary.ts` 解码；
   - 前端 `layout.ts` 根据拓扑深度 + Scope 分组 + Barycenter 排序计算 DAG 坐标；三视图共享 Zustand/局部 `SelectionState` 实现点击 Pass / 资源 / 复用槽位的全视图与 Inspector 同步高亮。

### 预估改动面

- **新增 Crate**：`engine/macros/render-graph/`（`falx-rg-macros`，加入根 `Cargo.toml` workspace members，`falx-runtime` 依赖它）。
- **RHI 扩展**：`engine/runtime/rhi/api/` 与 `engine/runtime/rhi/wgpu/` 扩展 `Binding::BufferSlice`、`LoadOp::DontCare`、`TextureUsage::TRANSIENT`、`Capabilities` 移动端能力探测位与调试 `label` 透传。
- **Render 三层重构**：
  - 删除旧单文件 `engine/runtime/render/graph.rs`，新增目录 `engine/runtime/render/graph/`（核心内核与紧凑二进制快照）；
  - 新增 `engine/runtime/render/features/`（`common/`、`shadow/`、`planar/`、`forward/`、`skybox`、`tonemap`、`post/`），迁入并解耦原 `pbr_renderer.rs`、`post.rs`、`shadow_atlas.rs`、`planar.rs`、`optics.rs`；
  - 新增 `engine/runtime/render/pipeline/`（`main_pbr`、`preview`），更新 `render.rs`、`draw_resources.rs` 与 `application/` 接入点。
- **编辑器桥接与 Web UI**：
  - `engine/runtime/application/browser.rs` 与 `engine/editor/web/editor_web.rs` 增加 RenderGraph 捕获与二进制输出 FFI；
  - `engine/editor/ui/src/core/` 新增二进制解码器与 Bridge 扩展（含 `MockEngineBridge`）；
  - `engine/editor/ui/src/panels/renderGraph/` 与 `styles/` 新增三视图可视化面板并在 `registerDefaultPanels.ts` 注册。
- **测试范围**：
  - Rust 单元测试（`render/graph/tests.rs` 覆盖裁剪、同 RT 合并、Subpass 合并与自动降级、自动 Load/Store 与 MSAA Resolve Discard、Memoryless 5 条件推导、状态机与 Mip/Aspect 拆分、池复用与 `FLXRG001` 编解码；`falx-rg-macros` 编译/展开测试；RHI `BufferSlice` / `LoadOp::DontCare` / `TRANSIENT` 单测；Pipeline 组合与迁移单测）；
  - 现有四端与后处理回归测试套件（`cargo test`、WebGPU / DX12 / PC Vulkan / Android 离屏与后处理回归脚本）；
  - 前端 TypeScript 类型检查、`renderGraphBinary.ts` 往返编解码单测及编辑器 UI 构建/面板验证。
- **Wiki 目标**：实施并验证通过后，更新 `docs/wiki/engine/architecture.md`（同步 `falx-rg-macros`、新 `render/{graph, features, pipeline}` 三层架构、RHI `BufferSlice` 与编辑器 RenderGraph 可视化面板）。

## 验收

- 死 Pass 与死资源裁剪 → 未被任何 `External`、`Extracted` 或 `NeverCull` 节点消费的 Pass 及其独占 Transient 资源在 Compile 阶段标记为已裁剪，执行期零物理分配与零 RHI 录制；`render/graph/tests.rs` 单元测试通过。
- 相邻同 RT RenderPass 合并、多 Subpass 与 Framebuffer Fetch 自动降级 → 主相机管线中连续写同一 `scene_color` + `scene_depth` 且满足 5 项合并条件（含 Barrier Hoist 检查）的 `ForwardOpaque` / `Skybox` / `Transparent` 合并为更少的原生 `gpu::Command::Render`，不满足条件（如中间插入 `OpaqueSnapshot` 采样或 `WriteClear`）时正确断开；使用 `read_input_attachment` 的多 Subpass 链与 `FetchReadWrite` 在模拟 `native_subpasses = true` / `framebuffer_fetch = true` 下允许片上同像素读写并将封闭中间纹理推导为 `StoreOp::Discard` + `Memoryless`，在当前 `wgpu` 能力（两者均为 `false`）下：`read_input_attachment` 自动降级展开为顺序 RenderPass 并补齐 `Store + SAMPLED`，`FetchReadWrite(SingleLayer)` 自动走瞬态 Ping-Pong 重定向，而 `FetchReadWrite(OrderedOverlap)` 明确报错拒绝；`render/graph/tests.rs` 合并、Subpass、Fetch 降级与负例单测及 `MainPbrPipeline` 录制命令计数断言通过。
- 移动端自动 Load/Store 与 Memoryless 推导 → 组首全屏覆写（`WriteOverwrite`）或无前序写入的 Transient Attachment 自动推导为 `LoadOp::DontCare`（不支持的后端透明回退），末用无后续消费者及 MSAA Resolve 后原 MSAA 附件自动推导为 `StoreOp::Discard`；仅在单物理 `RenderPassGroup` 内存活、仅作片上附件且 `LoadOp != Load && StoreOp == Discard` 的 Transient 纹理（如不采样深度的精简/预览管线 `SceneDepth` 与 MSAA 附件）自动推导 `is_memoryless = true` 并附加 `TextureUsage::TRANSIENT`（不支持的后端透明回退为普通池化纹理）；`render/graph/tests.rs` 推导单测与 RHI 后端适配单测通过。
- 状态机、Subresource 懒展开与编译期/运行期校验 → MipChain 同纹理读 `mip i` 写 `mip i+1`、只读深度测试与深度采样共存、Look-Ahead 连续只读合并、默认 UAV Barrier 与 `AllowUavOverlap` 豁免均产出预期 Barrier 序列，跨 Pass Token 混用或同 Subresource 读写冲突在校验期明确报错，读写权限错配触发 Rust 编译失败；`render/graph/tests.rs` 状态机与负例测试通过。
- 瞬态资源池复用与 `BufferSlice` 切片池 → 生命周期区间 `[first_use, last_use]` 不重叠的同规格 Transient Texture 复用同一物理槽位，多个逻辑 Transient Buffer 从大物理 Buffer 按 `(offset, size)` 切片并正确经 `gpu::Binding::BufferSlice` 绑定，闲置超帧数后自动 GC，且已彻底移除 `post.rs` 手工 `Step::slot()` 映射；资源池单元测试与 RHI `BufferSlice` 集成测试通过。
- 多 View 共图、分层 `Blackboard` 与托管 History → 同帧多个 View（主相机 + 反射/预览）在单张 `RenderGraph` 内通过 `with_scope` 隔离各自的 `SceneTextures` 并共享全局资源；跨帧 `RgHistorySlot` 自动接力状态与退池旧纹理，首帧及 Resize 时触发 Fallback 而不报错，提交失败时历史不污染；多 View 与 History 单元测试及后处理切镜/Resize 验证通过。
- `#[derive(RgPassParams)]` 便捷绑定与 `render/{graph, features, pipeline}` 迁移 → 通过派生宏与 `#[rg(from_blackboard)]` 一键声明并按反射名绑定深度等场景资源且不耦合内核；`MainPbrPipeline` 与 `PreviewPipeline` 替代原 `PbrRenderer` 单体并删除旧 `render/graph.rs`，全关/开启后处理场景画面与迁移前一致；`cargo test --workspace` 与现有后处理/离屏渲染验证脚本通过。
- `ImmediateMode` 调试直通 → 开启 `ImmediateMode` 后渲染输出与默认编译模式一致且绕过延迟调度；单元测试与渲染对比测试通过。
- 自定义紧凑二进制快照 `FLXRG001` 编解码与零开销关闭 → `Off` 模式下零快照编码分配；`CaptureNextFrame` 模式下 Rust 编码出的二进制流经前端 `renderGraphBinary.ts` 无损解码，准确还原 Scope、Pass、合并 `RenderPassGroup`、Resource 生命周期、Pre-Barriers、依赖边与物理槽位复用统计；Rust 编码单测与前端 TypeScript 往返解码单测通过。
- 编辑器 Web 三视图可视化面板 → 在浏览器编辑器中可打开 RenderGraph 面板，支持单帧抓取定格/实时跟随、三视图（DAG 节点图、双轴固定 Pass × Resource 生命周期序列图、物理资源槽位复用 2D 视图）无缝切换、Scope 折叠与显示裁剪项；点击资源行高亮所有读写它的 Pass（区分读写），点击 Pass 高亮它读写的全部资源并在 Inspector 展示 Pre-Barriers；前端构建、`npm` 测试与编辑器真实/Mock 场景交互验收通过。
