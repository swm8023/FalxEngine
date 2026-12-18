> 由 scope skill 于 2026-12-18 生成
> 状态：已批准 2026-12-18
> 读者：实施 Agent 与审阅者

# RenderGraph 统一渲染 Marker 与层级 Scope 体系

## 目标

面向 FalxEngine 的渲染管线开发者与性能分析/抓帧工作流，解决当前抓帧与 Profiler 视图缺乏清晰层级结构的问题：

- RenderDoc（DX12 / Vulkan）中缺少 `CommandEncoder` 级外层 Scope 分组，导致所有 Pass 与 `wgpu` 内部 `(wgpu internal) Pre Pass` 平铺在顶层；且单 Pass 在内部重复推了带 64 位 `view_key` 哈希的扁平组名（如 `View_0_17761301067758868684/ShadowMap`），`ComputePass` 与 `Copy` Pass 完全缺失 Marker。
- Profiler CPU 轨道在 `RenderGraph::Execute` 内部未展开 Scope 与逐 Pass 录制区间。
- Profiler GPU 轨道仅平铺在 `depth = 0`，未利用 Scope 树展示多 Pass 效果（如 `PostProcess -> Bloom`）的包含关系。
- 内置渲染管线中部分 Pass 存在命名风格混杂及重名（如 Bloom 的两级 `post_down` 与两级 `post_up`）。

预期结果：以 RenderGraph 的 Pass 名称与 Scope 树作为单一事实来源，业务代码只需声明 Pass 名称并用自定义 Scope 类包裹逻辑阶段，即可在 **CPU Profiler**、**GPU Profiler** 与 **RenderDoc / 图形抓帧器**三处自动看到一致、清晰、可折叠的层级包含关系，且不破坏现有 RenderPass 合批与默认 Release 导出包的编译期零开销契约。

## 决策基线

### 需求决策

- **改造范围**：包含 RenderGraph / RHI / Profiler 统一 Marker 基础设施，以及现有内置渲染管线的 Scope 分层与 Pass 命名整理。
- **Scope Marker 对外 API**：提供 RAII 守卫结构体 `RgScope`（支持 `RgScope::new(graph, name)` 与 `graph.scope(name)` 两种入口），实现 `Deref<Target = RenderGraph>` 与 `DerefMut`，离开作用域自动闭合且支持任意嵌套；默认**仅做 Marker 分组、不隔离 Blackboard**，避免包裹产生 Blackboard 输出的阶段（如 `Skinning`）时吞掉数据。保留现有 `graph.with_scope`（同时隔离 Blackboard）不变，两者共用同一棵 `ScopeNode` 树。
- **编译门控**：CPU Profiler、GPU Profiler 与 GPU Debug Marker（RenderDoc / PIX / Vulkan Debug Utils）统一受 `profiler` feature 门控（`FalxEditor` / `native-editor` 已默认启用 `profiler`）。默认关闭 `profiler` 的发布包在编译期彻底剔除所有 Marker 录制与传输逻辑，保持零运行时开销且不暴露内部 Pass 名称。
- **明确不做**：
  - 不拆分 RenderGraph 的物理 RenderPass 合批，不在 RenderPass 内部逐 Draw 插入硬件 GPU Timestamp 查询。
  - 不修改 `FLXPF001` v1 二进制协议结构或升级协议版本号。
  - 不改动内置 Shader 资产的 `role` 匹配键（如 `"post_down"` / `"post_up"` 仅作为 Shader 变体查找键保留，与可读 Pass 名称分离）。

### 技术决策

- **单一事实来源与隐式根裁剪**：沿用 `RenderGraphCache.scopes: Vec<ScopeNode>` 与 `scope_stack` 维护帧内完整 Scope 树；隐式根 Scope `"Frame"`（`id = 0`）仅用于内部树根与快照兼容，不作为冗余顶层包装重复输出到 RenderDoc、CPU Profiler 与 GPU Profiler，三端均从一级业务 Scope（如 `MainView`）开始呈现。
- **LCA Diff 驱动三端同步**：在 `RenderGraph::Execute` 按编译后的活跃物理执行单元顺序遍历时，通过比较相邻执行单元的 Scope 祖先链最近公共祖先（LCA），动态关闭失效 Scope 并打开新 Scope，确保 RenderDoc 编码器组栈与 CPU Profiler `ScopeGuard` 栈始终严格成对平衡。
- **RenderDoc 去重与合批兼容**：
  - 在 `gpu::CommandEncoder` 暴露 `push_debug_group` / `pop_debug_group`（映射到底层 `wgpu::CommandEncoder` 同名接口），并在 `gpu::RenderPass` 与 `gpu::ComputePass` 统一受 `#[cfg(feature = "profiler")]` 门控提供 `push_debug_group` / `pop_debug_group`。
  - 物理 RenderPass 仅含 1 个逻辑 Pass 时，直接依赖 `wgpu` 为 `RenderPassDescriptor.label` 自动发出的分组，不再在 RenderPass 内部重复推一层同名组。
  - 物理 RenderPass 合并多个逻辑 Pass（`group_pids.len() > 1`）时：外层编码器级 Scope 打开到所有成员 Pass 的 **LCA Scope**；在 RenderPass 内部按成员顺序做相对子 Scope 路径的 LCA Diff 并为每个成员 Pass 推独立子分组（`pass.name`）。
  - `ComputePass` 外层纳入编码器级 Scope 树，本身由 `ComputePassDescriptor.label` 提供节点名称；`Copy` Pass（及无附件的 Raster 回调 Pass）纳入编码器级 Scope 树，并额外以一层编码器级 `push_debug_group(pass.name)` / `pop_debug_group()` 包裹其拷贝命令。
- **GPU Profiler 层级派生策略**：保持 `FLXPF001` v1 协议不变。后端在 `PassProfileMeta.group` 中写入物理 Pass 归属的完整 Scope 路径（以 `/` 连接，跨 Scope 合批取成员 LCA 路径，跳过根 `"Frame"`），经现有 `GpuScopeRecord.group_str` 传输。前端 `ProfilerStore` 在入库同帧同队列 `gpuScopes` 时，按执行顺序维护路径栈并自动派生父级 GPU Span（`startNs = min(child.startNs)`、`endNs = max(child.endNs)`，标记 `GPU_SCOPE_FLAG.DerivedSpan`，分配 `depth = 0..k-1`），物理 Pass 自身获得 `depth = k`。
- **内置管线命名与 View 命名规范**：
  - View 级 Scope 去掉 64 位 `view_key` 原始哈希：仅单个 `TargetKind::Present` 视口时命名为 `MainView`，多视口或离屏视口按可读短名区分（如 `MainView`、`OffscreenView_0` 或带序号 `View_0` / `View_1`），保留无哈希的稳定可读性。
  - 统一主渲染管线各阶段 Scope 与 Pass 名称为清晰的 PascalCase，消除重名 Pass（如 Bloom 5 步拆分为 `BloomBright`、`BloomDownQuarter`、`BloomDownEighth`、`BloomUpQuarter`、`BloomUpHalf`）。

## 设计视图

### 功能设计

1. **业务声明入口**：
   - 声明单个 Pass 时只需继续调用 `graph.add_raster_pass("...")` / `add_compute_pass("...")` / `add_copy_pass("...")`（或 `add_*_node`）。
   - 需要将多个 Pass 归入逻辑模块时，使用 `RgScope` RAII 守卫：
     ```rust
     let mut bloom = RgScope::new(graph, "Bloom"); // 或 let mut bloom = graph.scope("Bloom");
     bloom.add_raster_pass("BloomBright")...;
     bloom.add_raster_pass("BloomDownQuarter")...;
     // 离开作用域自动闭合 "Bloom"，支持任意多层嵌套与 `?` 提前返回
     ```
   - 需要同时隔离 View 级 `Blackboard` 资源时，继续使用 `graph.with_scope("MainView", |g| ...)`。
2. **三端呈现效果**：
   - **RenderDoc**：Event Browser 顶层按 `MainView -> Skinning / Shadow / PrePass / PostAO / PlanarCaptures / Forward / PostProcess -> Fog / Bloom / Color / Final` 折叠呈现；`wgpu` 拆出的 `(wgpu internal) Pre Pass` 与 Pass 本体收纳在对应 Scope 内；单 Pass 不再出现内外双层同名冗余；合批物理 RenderPass 展开后可见每个逻辑成员 Pass。
   - **Profiler CPU 轨道**：在 `RenderGraph::Execute` 内部展开与 RenderGraph 树一致的嵌套 Scope 条及逐逻辑 Pass 录制条；时间轴、Call Tree、Bottom-up、Hotspots 与搜索均支持按 Scope 和 Pass 名定位。
   - **Profiler GPU 轨道**：同一队列轨道按 `depth` 多行绘制，上层为派生的 Scope 容器条（视觉上与底层物理 Pass 区分，详情面板标注「合并/逻辑组派生跨度」），底层为带实测硬件时间戳的物理 RenderPass / ComputePass 条（合批组保留 `×N` 标记与 `member_passes` 列表）；Call Tree 与 Self Time 聚合自动体现父子包含关系。
3. **异常与边界处理**：
   - Scope 名称包含 `/` 时在拼接路径前做安全转义或规范化（避免破坏路径层级拆分）；空名称在开启 `profiler` 路径拼接时跳过不产生空层级。
   - 若某 Scope 下所有 Pass 均被 RenderGraph 裁剪（culled），执行期不会为其输出空的 RenderDoc 分组、CPU Scope 或 GPU Span。
   - 若 Pass 执行回调返回 `Err`，编码器级与 CPU 级已打开的 Scope 栈均通过作用域收尾逻辑保证平衡闭合（不触发 `wgpu` 的 `DebugGroupError::MissingPop` 二次错误，也不污染线程本地 `TLS.depth`）。
   - 同帧内非连续出现的同名 Scope（如先执行 `ScopeA`、再执行 `ScopeB`、又回到 `ScopeA`）各自独立成段，避免跨段错误拉长耗时跨度。

### 技术设计

#### 整体方案

系统分为四层协作，所有层级信息仅在 RenderGraph 声明期定义一次：

```mermaid
flowchart LR
    Decl["RenderGraph 声明层<br/>RgScope / with_scope / PassBuilder"] --> Tree["ScopeNode 树<br/>RenderGraphCache.scopes"]
    Tree --> Exec["RenderGraph::Execute<br/>Scope 路径解析 + LCA Diff"]
    Exec --> Rhi["RHI CommandEncoder / Pass<br/>push/pop_debug_group (cfg profiler)"]
    Exec --> Cpu["CPU Profiler Collector<br/>ScopeGuard 栈 (cfg profiler)"]
    Exec --> Meta["PassProfileMeta.group<br/>完整 Scope 路径 (cfg profiler)"]
    Rhi --> Wgpu["wgpu DX12 / Vulkan / WebGPU<br/>RenderDoc / PIX / AGI"]
    Meta --> GpuProf["WgpuDevice GpuProfiler<br/>FLXPF001 GpuScopeRecord"]
    GpuProf --> Ui["ProfilerStoreCore + Canvas<br/>路径栈派生 DerivedSpan + depth"]
```

- **数据所有权**：`RenderGraphCache.scopes` 拥有帧内 Scope 拓扑；`PassNode.scope_id` 拥有 Pass 到 Scope 的归属关系；RHI `CommandEncoder` 仅按录制序列持有 `PushDebugGroup` / `PopDebugGroup` 命令与 `PassProfileMeta`；前端 `ProfilerStoreCore` 负责基于 `EventBatch` 的 GPU 派生层构建。

#### 关键结构

1. **`RgScope`（`engine/runtime/render/graph/graph.rs`）**：
   - `pub struct RgScope<'g, 'a, Env> { graph: &'g mut RenderGraph<'a, Env>, isolate_blackboard: bool }`
   - 构造：`RgScope::new(graph, name)` / `RenderGraph::scope(&mut self, name)`（`isolate_blackboard = false`）；`with_scope` 内部可复用同一压栈/弹栈机制（`isolate_blackboard = true`）。
   - 实现 `Deref<Target = RenderGraph<'a, Env>>`、`DerefMut` 与 `Drop`（弹出 `scope_stack`，按需弹出 `blackboard`）。
2. **Scope 路径工具（`engine/runtime/render/graph/execute.rs`）**：
   - `scope_ancestors(scopes: &[ScopeNode], scope_id: u16) -> Vec<u16>`：沿 `parent` 回溯，排除 `id == 0`（隐式 `"Frame"` 根），返回从顶层业务 Scope 到当前 Scope 的有序节点序列。
   - `lca_scope_path(scopes, pass_ids) -> Vec<u16>`：对合批组内所有成员 Pass 的祖先链求公共前缀。
   - `format_scope_path(scopes, path: &[u16]) -> String`：过滤空段并将段内 `/` 替换为 `_` 后以 `/` 连接，用于 `PassProfileMeta.group`。
3. **RHI Debug Group 命令（`engine/runtime/rhi/api/gpu.rs` & `engine/runtime/rhi/wgpu/gpu_device.rs`）**：
   - `#[cfg(feature = "profiler")]` 门控下：
     - `Command` 新增 `PushDebugGroup(String)` 与 `PopDebugGroup`。
     - `RenderCommand` 将原有 `native-editor` 门控的 `BeginGroup(String)` / `EndGroup` 统一改为 `profiler` 门控。
     - `ComputeCommand` 新增 `BeginGroup(String)` / `EndGroup`。
     - `CommandEncoder` 提供 `push_debug_group(&mut self, label: impl Into<String>)` / `pop_debug_group(&mut self)`；`RenderPass` 与 `ComputePass` 提供 `begin_group` / `end_group`。
   - `WgpuDevice::encode` 将上述命令直接转发给 `wgpu::CommandEncoder`、`wgpu::RenderPass`、`wgpu::ComputePass` 的 `push_debug_group` / `pop_debug_group`。
4. **前端 GPU 层级派生（`engine/editor/ui/src/panels/profiler/profilerStoreCore.ts`）**：
   - 入库 `batch.gpuScopes` 时，按 `(trackId, frameId, submissionId)` 分组保持原始执行顺序，对每条记录的 `group` 按 `/` 拆分为祖先名称数组 `ancestors`。
   - 维护当前活跃派生父栈 `activeStack: Array<{ name, depth, startNs, endNs, ... }>`：
     - 对每条实测物理 Pass（跳过 `TimingMissing` 时仍维护合理深度但不污染有效时间边界），计算与 `activeStack` 的公共前缀长度 `lcp`。
     - 弹出 `activeStack[lcp..]` 并提交为 `StoredScope`（`isGpu: true`、`depth = i`、`flags = GPU_SCOPE_FLAG.DerivedSpan | (approxFlag)`、`name = seg`、`group = parentPath`）。
     - 压入 `ancestors[lcp..]` 新节点，用当前物理 Pass 的 `[startNs, endNs]` 扩展所有在栈父节点的 `[minStart, maxEnd]`。
     - 物理 Pass 自身写入 `depth = ancestors.length`。
     - 批次/分组结束时弹出并提交所有剩余在栈父节点。
   - `ProfilerTimelineCanvas.tsx` 对 `DerivedSpan` 使用与叶子物理 Pass 可清晰区分的容器条配色与边框，使层级包含一目了然。

#### 实现流程

1. **声明期**：
   - 管线按 View（如 `MainView`）调用 `graph.with_scope`，在各渲染阶段与多 Pass 特性内部使用 `RgScope`（如 `Skinning`、`Shadow`、`PrePass`、`PostAO`、`PlanarCaptures`、`Forward`、`PostProcess` 及其子效果 `Fog` / `Bloom` / `Color` / `Final` 等）。
   - `PostProcess` 的 `Step` 增加可读 `pass_name`（与 Shader 查找键 `role` 解耦），确保 Bloom 等多级 Pass 名称唯一可读。
2. **编译期**：
   - 保持现有依赖分析、裁剪（culling）、RenderPass/Subpass 合并与资源池分配逻辑不变。
3. **执行期（`RenderGraph::compile_and_execute_with_lists`）**：
   - 在 `RenderGraph::Execute` CPU Scope 内，建立双栈同步器（仅 `#[cfg(feature = "profiler")]` 下生效）：
     - `active_scope_ids: Vec<u16>`（当前打开的编码器级 Scope ID 链）
     - `cpu_scope_guards: Vec<profiler::ScopeGuard>`（与 `active_scope_ids` 一一对应的 CPU RAII 守卫，反向 pop 保证严格 LIFO）
   - 定义 `sync_scopes(target_path: &[u16])`：计算 `lcp`，按逆序 `pop` 多余的 `cpu_scope_guards` 并调用 `encoder.pop_debug_group()`；再按正序为 `target_path[lcp..]` 调用 `encoder.push_debug_group(name)` 并 `enter_scope(MODULE_CPU, name, None)` 压栈。
   - 用收尾护栏（如局部 Drop Guard 或显式 cleanup）确保即使任意 `exec_fn` 返回 `Err`，`sync_scopes(&[])` 也会被调用以平衡关闭所有编码器与 CPU Scope。
   - 遍历 `compiled.alive_passes`：
     - **合批 Raster 组（`rp_group_id.is_some()` 且有附件）**：
       - 计算 `group_lca = lca_scope_path(scopes, group_pids)`，调用 `sync_scopes(&group_lca)`。
       - 打开物理 `RenderPass`（单 Pass label 为 `pass.name`；多 Pass label 为 `format!("{}+{}passes", first.name, len - 1)`）。
       - 若 `group_pids.len() == 1`：仅在 CPU 侧套 `enter_scope(MODULE_CPU, &pass.name, None)` 执行 `exec_fn`，RenderPass 内部不重复推 `begin_group`。
       - 若 `group_pids.len() > 1`：在 RenderPass 内部维护相对 `group_lca` 的子 Scope 栈（同步 `rp.begin_group/end_group` 与 CPU `ScopeGuard` 栈），为每个成员 Pass 推 `rp.begin_group(&pass.name)` + CPU `enter_scope(MODULE_CPU, &pass.name, None)` 执行 `exec_fn` 后弹出，结束前闭合所有相对子 Scope。
       - `drop(rp)` 后调用 `encoder.set_last_pass_profile(format_scope_path(scopes, &group_lca), members)`。
     - **Compute Pass**：
       - 计算 `path = scope_ancestors(scopes, pass.scope_id)`，调用 `sync_scopes(&path)`。
       - 打开 `ComputePass(&label)`，在 CPU 侧套 `enter_scope(MODULE_CPU, &label, None)` 执行 `exec_fn`；`drop(cp)` 后记录 `set_last_pass_profile(format_scope_path(scopes, &path), vec![label])`。
     - **Copy Pass / 无附件 Raster Pass**：
       - 计算 `path = scope_ancestors(scopes, pass.scope_id)`，调用 `sync_scopes(&path)`。
       - 调用 `encoder.push_debug_group(&pass.name)` 与 CPU `enter_scope(MODULE_CPU, &pass.name, None)` 执行 `exec_fn`，结束后调用 `encoder.pop_debug_group()`。
   - 全部活跃 Pass 遍历结束后调用 `sync_scopes(&[])` 闭合全部编码器与 CPU Scope。
4. **GPU 回读与前端展示**：
   - `WgpuDevice::GpuProfiler::poll_completed` 原样透传 `pass.group`（此时已为完整 `/` 路径）至 `record_gpu_scopes`。
   - 前端 `ProfilerStoreCore` 入库时派生父级 GPU Span 与 `depth`，`ProfilerTimelineCanvas` 与 `ProfilerAnalysisTabs` 自动渲染层级条、工具提示、详情与 Call Tree。

### 预估改动面

- **`engine/runtime/render/graph/`**：新增 `RgScope` RAII 守卫与 `RenderGraph::scope` 入口；在 `execute.rs` 实现 LCA Diff 驱动的 CPU Profiler / RenderDoc / GPU `PassProfileMeta` 三端同步与错误安全收尾；补充 RenderGraph 单元测试。
- **`engine/runtime/rhi/`**：在 `api/gpu.rs` 与 `wgpu/gpu_device.rs` 中将 Debug Group 门控统一为 `feature = "profiler"`，为 `CommandEncoder`、`RenderPass`、`ComputePass` 补齐 `push_debug_group` / `pop_debug_group` 录制与 `wgpu` 转发；补充 RHI 单元测试。
- **`engine/runtime/render/pipeline/`、`engine/runtime/render/features/`、`engine/runtime/render/skinning.rs`**：整理 View Scope 短名（去 64 位哈希），为内置渲染阶段补齐 `RgScope` 分层，为后处理 `Step` 与几何/阴影/皮肤等 Pass 整理唯一可读的 PascalCase Pass 名称，并同步更新现有管线快照测试断言。
- **`engine/editor/ui/src/panels/profiler/`**：在 `profilerStoreCore.ts` 实现 GPU Scope 路径栈派生 `DerivedSpan` 与 `depth` 计算；在 `ProfilerTimelineCanvas.tsx` 优化派生容器条视觉区分（含 `ProfilerAnalysisTabs.tsx` 路径/类型展示润色）；更新 `profilerBinary.ts` 内置演示数据与 `profilerCore.test.mjs` 单测。
- **测试范围**：`cargo test --workspace`（含默认无 `profiler` 与 `--features profiler` 两种构建形态）、`node --test engine/editor/ui/src/panels/profiler/profilerCore.test.mjs`、`npm run build` / TypeScript 类型检查，以及 Windows 原生编辑器（DX12 / Vulkan）抓帧与 Profiler 实测验证。
- **wiki 目标**：更新 `docs/wiki/engine/profiler.md`，补充 RenderGraph 统一 Marker（`RgScope`、CPU/GPU/RenderDoc 三端扇出、GPU 派生层级与 `profiler` feature 门控）。

## 验收

- **RAII Scope Marker 与 Blackboard 隔离语义**：使用 `RgScope::new(graph, "Bloom")` / `graph.scope("Bloom")` 嵌套声明多 Pass 时，`ScopeNode` 树正确记录父子关系、Drop（含 `?` 提前返回）自动弹出 `scope_stack` 且不隔离当前 `Blackboard` 数据；`graph.with_scope` 仍保持原有 Blackboard 隔离语义 → 通过 `engine/runtime/render/graph/` 单元测试验证。
- **RenderDoc / RHI Debug Group 层级与去重**：开启 `profiler` feature 时，录制生成的 `CommandBuffer` 按活跃 Pass 执行顺序发出成对平衡的编码器级 `PushDebugGroup`/`PopDebugGroup`（跳过隐式根 `"Frame"`，被裁剪 Scope 不发出空组），单逻辑 Pass 的物理 `RenderPass` 内不重复推同名组，合批物理 `RenderPass` 在组内展开成员子分组，`ComputePass` 与 `Copy` Pass 均位于正确外层 Scope 内，且 `exec_fn` 失败返回时编码器组栈仍保持平衡 → 通过 RHI + RenderGraph 单元测试及 Windows 编辑器 DX12/Vulkan RenderDoc 抓帧验证。
- **CPU Profiler 嵌套埋点**：开启 `profiler` 采集执行 RenderGraph 后，解码 `FLXPF001` 批次中 `RenderGraph::Execute` 下包含与 Scope 树一致的多层 `CpuScopeRecord`（如 `MainView` -> `PostProcess` -> `Bloom` -> `BloomBright`），且 `depth` 严格递增、起止时间包含关系合法、回调失败不泄漏 `TLS.depth` → 通过 Rust 单元测试验证。
- **GPU Profiler 层级派生与合批归属**：物理 RenderPass / ComputePass 的 `GpuScopeRecord.group_str` 携带完整 `/` 分隔 Scope 路径（跨 Scope 合批取成员 LCA 路径）；前端 `ProfilerStore` 入库后按连续路径段正确派生 `DerivedSpan` 父级条与递增 `depth`，同帧非连续同名 Scope 分段独立，Call Tree / Bottom-up / Self Time 聚合与时间轴多行绘制正确，且 `FLXPF001` v1 协议编解码兼容测试全部通过 → 通过 Rust 单测与 `node --test engine/editor/ui/src/panels/profiler/profilerCore.test.mjs` 验证。
- **内置管线命名与分层整洁**：主 PBR 管线开启完整后处理后，View Scope 不再包含 64 位原始哈希，Bloom 等多 Pass 特性无重名 Pass，各阶段均有清晰 Scope 分层 → 通过 `engine/runtime/render/pipeline/` 管线快照测试验证。
- **关闭 `profiler` 编译期剔除**：不启用 `profiler` feature 编译并运行 `cargo test --workspace` 时，所有 Marker / Debug Group / Profiler 代码零编译错误且完全剔除，保持无运行时开销 → 通过默认 feature `cargo test --workspace` 验证。
