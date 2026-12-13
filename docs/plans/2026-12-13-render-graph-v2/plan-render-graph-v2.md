# Falx RenderGraph v2 Implementation Plan

> **For agentic workers:** REQUIRED SKILL: Use implement to execute this plan task-by-task. Respect the handed-off git_state: inherit prepared, otherwise prepare; use git-workflow for checkpoint/finalize. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** 在 `falx-runtime` 中构建参考 UE RDG 且针对 Rust 与移动端 TBDR 精简优化的 RenderGraph v2 与 `render/{graph, features, pipeline}` 三层架构，全量迁移现有 PBR/后处理管线，并在浏览器 React 编辑器中交付基于紧凑二进制 `FLXRG001` 的三视图可视化调试面板。

**Scope Source:** `docs/scope/2026-12-13-render-graph-v2.md`

**Architecture:** 单向分层 `rhi` ← `render/graph` ← `render/features` ← `render/pipeline`，外加轻量独立 proc-macro crate `engine/macros/render-graph` 提供 `#[derive(RgPassParams)]`；内核以跨帧平坦 `Vec<T>` 复用的 `RenderGraphCache` + 单帧 `RenderGraph<'a, Env>` 承载自动裁剪、同 RT 与多 Subpass 合并及单套流程降级、自动 Load/Store 与 Memoryless 推导、状态机 Barrier 合成与生命周期物理池复用；调试快照基于 `foundation/binary.rs` 编码为 `FLXRG001` 经 Wasm 线性内存直传前端 `renderGraphBinary.ts` 与 React 三视图工作台。

**Tech Stack:** Rust 2024 (`falx-runtime`, `falx-rg-macros`, `falx-editor`), `wgpu 30.0.1`, `syn 2` / `quote 1` / `proc-macro2 1`, TypeScript 5.8, React 19, Zustand 5, Vite 6, Node.js test runner.

**Verification:** `cargo test --workspace`, `cargo check --target wasm32-unknown-unknown -p falx-editor -p falx-web`, `npm run editor:typecheck`, `npm run editor:build`, Node `FLXRG001` 二进制往返单测及 `engine/tools/` 回归测试。

---

### Task 1: RHI 移动端与 BufferSlice 扩展 + `falx-rg-macros` Proc-Macro Crate

**Files:**
- Modify: `Cargo.toml`
- Modify: `engine/runtime/Cargo.toml`
- Modify: `engine/runtime/rhi/api/gpu.rs`
- Modify: `engine/runtime/rhi/wgpu/wgpu_device.rs`
- Modify: `engine/runtime/rhi/wgpu/gpu_device.rs`
- Create: `engine/macros/render-graph/Cargo.toml`
- Create: `engine/macros/render-graph/lib.rs`
- Test/Verify: `cargo test -p falx-rg-macros` 与 `cargo test -p falx-runtime --lib rhi::gpu`

**Acceptance:** `gpu::Binding::BufferSlice`、`gpu::LoadOp::DontCare`、`gpu::TextureUsage::TRANSIENT` 与 `gpu::Capabilities` 移动端能力位在 RHI 抽象与 `wgpu 30.0.1` 后端正确映射；`falx-rg-macros` 提供 `#[derive(RgPassParams)]` 解析 `read_vs`/`read_ps`/`read_cs`/`read_input`/`uav_cs`/`uav_rw_cs`/`uniform`/`sampler`/`name`/`from_blackboard` 并通过编译与单元测试。

- [x] **Step 1:** 在 `engine/runtime/rhi/api/gpu.rs` 的测试模块补充失败单测覆盖 `Binding::BufferSlice`、`LoadOp::DontCare`、`TextureUsage::TRANSIENT` 与新增 `Capabilities` 字段，运行 `cargo test -p falx-runtime --lib rhi::gpu` 确认 RED。
- [x] **Step 2:** 在 `engine/runtime/rhi/api/gpu.rs`、`wgpu/wgpu_device.rs` 与 `wgpu/gpu_device.rs` 实现 `Binding::BufferSlice { buffer, offset, size }`、`LoadOp::DontCare`（映射 `wgpu::LoadOp::DontCare(unsafe { wgpu::LoadOpDontCare::enabled() })`）、`TextureUsage::TRANSIENT`（映射 `wgpu::TextureUsages::TRANSIENT_ATTACHMENT`）与 `Capabilities::{load_op_dont_care, transient_attachments, native_subpasses, framebuffer_fetch}`（依据 `adapter_info.transient_saves_memory == Some(true)` 安全探测）。
- [x] **Step 3:** 新增 `engine/macros/render-graph/Cargo.toml` 与 `lib.rs`（加入根 `Cargo.toml` workspace members 并在 `engine/runtime/Cargo.toml` 引入依赖），实现 `#[proc_macro_derive(RgPassParams, attributes(rg))]` 展开 `declare` 与 `write_bindings` 骨架并附带解析单元测试。
- [x] **Step 4:** 运行 `cargo test -p falx-rg-macros` 与 `cargo test -p falx-runtime --lib` 验证全绿并通过 `cargo check -p falx-runtime --features wgpu-backend`。
- [x] **Step 5:** Git checkpoint via `git-workflow`; record commit hash and subject for Task 1.

---

### Task 2: RenderGraph 核心数据模型、Builder/Trait API、分层 Blackboard 与托管 History

**Files:**
- Modify: `engine/runtime/render/render.rs`
- Create: `engine/runtime/render/graph/graph.rs`
- Create: `engine/runtime/render/graph/handle.rs`
- Create: `engine/runtime/render/graph/resource.rs`
- Create: `engine/runtime/render/graph/pass.rs`
- Create: `engine/runtime/render/graph/blackboard.rs`
- Create: `engine/runtime/render/graph/history.rs`
- Create: `engine/runtime/render/graph/params.rs`
- Test/Verify: `cargo test -p falx-runtime --lib render::graph`

**Acceptance:** `engine/runtime/render/graph/` 模块完整建立（平滑保留旧拓扑排序兼容导出直至 Task 5 移除），`RenderGraphCache` + `RenderGraph<'a, Env>` 平坦存储零 `unsafe` 复用、`RgHandle`/`RgRead`/`RgWrite`/`RgExported` 编译期权限隔离、`with_scope` 分层 `Blackboard`、`HistoryRegistry`/`RgHistorySlot` 自动状态接力与 Fallback、Builder 闭包与薄 Trait 适配器以及 `#[derive(RgPassParams)]` 集成单测全部通过。

- [x] **Step 1:** 迁移原 `engine/runtime/render/graph.rs` 过渡桥接到 `engine/runtime/render/graph/graph.rs` 并在 `render.rs` 挂载 `#[path = "graph/graph.rs"] pub mod graph;`，确保现有 PBR/Post 调用不中断。
- [x] **Step 2:** 实现 `handle.rs`（`RgHandle<T>`、`RgRead<T>`、`RgWrite<T>`、`RgExported<T>`、`SubresourceRange`、`RgTextureAspect`）、`resource.rs`（`ResourceBacking`、`TextureNode`、`BufferNode`、`RgBufferSlice`、`ResourceStateFlags`、`TextureLayoutGroup`、`AttachmentAccess`、`FetchKind`）与 `blackboard.rs`（分层栈 `Blackboard` 与 `RgFromBlackboard`）。
- [x] **Step 3:** 实现 `history.rs`（`HistoryRegistry`、`RgPersistentTexture`、`RgHistorySlot`、`HistoryReuseMode::{ExactMatch, OversizedReuse}`、`HistoryFallback` 与原子提交/回滚）、`pass.rs`（`PassKind`、`RenderPassGroup`、`SubpassNode`、Builder 消费式闭包内核含 `read_input_attachment`/`use_color_target_fetch`/`use_depth_*_from_blackboard` + 薄 `RgRasterPass`/`RgComputePass`/`RgCopyPass` Trait 适配器）与 `params.rs`（重导出 `RgPassParams` 宏、`RgParamBinder`、`FrameBindGroupCache` 对接按名绑定）。
- [x] **Step 4:** 编写针对分层 Blackboard、托管 History（首帧/Resize/提交失败回滚）、Builder/Trait 两种 Pass 写法及 `#[derive(RgPassParams)]`（含 `#[rg(from_blackboard)]`）的单元测试，运行 `cargo test -p falx-runtime --lib` 确认全绿。
- [x] **Step 5:** Git checkpoint via `git-workflow`; record commit hash and subject for Task 2.

---

### Task 3: 编译管线、状态机、移动端 TBDR 优化与池化执行器

**Files:**
- Create: `engine/runtime/render/graph/compile.rs`
- Create: `engine/runtime/render/graph/barrier.rs`
- Create: `engine/runtime/render/graph/allocator.rs`
- Create: `engine/runtime/render/graph/execute.rs`
- Create: `engine/runtime/render/graph/tests.rs`
- Modify: `engine/runtime/render/graph/graph.rs`
- Test/Verify: `cargo test -p falx-runtime --lib render::graph`

**Acceptance:** 编译管线完整实现 RAW/WAR/WAW 依赖构建、反向 Flood-Fill 裁剪、相邻同 RT 合并（5 条件含 Barrier Hoist）、多 Subpass 合并与 `Single-Pipeline Lowering`（`native_subpasses == false` 拆顺序 RP；`framebuffer_fetch == false` 对 `SingleLayer` 自动 Ping-Pong 重定向、`OrderedOverlap` 严格报错）、自动 `LoadOp::DontCare`/`StoreOp::Discard`（含 MSAA Resolve 原附件）、5 条件 `Memoryless` 推导、Whole+Lazy Split（Mip×Layer + Depth/Stencil 双 Aspect）状态机、Look-Ahead 连续只读合并、UAV Barrier & `AllowUavOverlap`、`PooledResourceAllocator`（Texture 桶 + Buffer 切片池 + 闲置 GC）及 `ImmediateMode` / Strict Validation，单元测试全绿。

- [x] **Step 1:** 在 `render/graph/tests.rs` 编写针对死节点裁剪、相邻同 RT 合并/断开边界、多 Subpass 合并与自动降级、`FetchReadWrite(SingleLayer / OrderedOverlap)` 回退与拒收、自动 Load/Store 与 MSAA Resolve Discard、5 条件 Memoryless 推导、Mip×Slice 与双 Aspect 状态机、Look-Ahead 只读合并、UAV Barrier、`PooledResourceAllocator` 复用与 GC、Strict Validation 负例及 `ImmediateMode` 等价性的失败单测（RED）。
- [x] **Step 2:** 实现 `compile.rs`（依赖构建、Reverse Flood-Fill 裁剪、同 RT 与 Subpass 编排、Single-Pipeline Lowering、生命周期/Usage/Load-Store/Memoryless 推导）与 `barrier.rs`（Whole+Lazy Split、邻接合并、自动折叠、Look-Ahead 连续只读合并、UAV/Aliasing/Epilogue Barriers）。
- [x] **Step 3:** 实现 `allocator.rs`（`RgTransientAllocator` trait + `PooledResourceAllocator` Texture 桶/ViewCache + Buffer 大块切片池 + GC）与 `execute.rs`（合并 RenderPass 录制循环、`PassContext::split_cmd_and_env`、Strict Validation、`ImmediateMode` 直通执行、History 原子提交/回滚）。
- [x] **Step 4:** 运行 `cargo test -p falx-runtime --lib render::graph` 与 `cargo test -p falx-runtime --lib` 确认全部测试通过（GREEN）。
- [x] **Step 5:** Git checkpoint via `git-workflow`; record commit hash and subject for Task 3.

---

### Task 4: 紧凑二进制快照 `FLXRG001` 与编辑器 Wasm 线性内存桥接

**Files:**
- Create: `engine/runtime/render/graph/snapshot.rs`
- Modify: `engine/runtime/render/graph/graph.rs`
- Modify: `engine/runtime/render/graph/execute.rs`
- Modify: `engine/runtime/render/graph/tests.rs`
- Modify: `engine/runtime/application/browser.rs`
- Modify: `engine/editor/web/editor_web.rs`
- Test/Verify: `cargo test -p falx-runtime --lib render::graph::tests` 与 `cargo check --target wasm32-unknown-unknown -p falx-editor`

**Acceptance:** `RgCaptureMode::{Off, CaptureNextFrame, Live}` 正常工作（`Off` 模式零编码分配）；`FLXRG001` 56 B 8 字节对齐 Header + 去重 String Table + 全部 9 张平坦表（含 `Subpasses`、`is_memoryless`/`memoryless_eligible`、Load/Store 优化标记与预留 `gpu_time_ms: f32`）通过严格往返与异常截断单测；Wasm 侧导出 `editor_rg_set_capture` 与 `editor_rg_snapshot` 经 `BrowserState.output` 零 JSON 解析交付二进制负载。

- [x] **Step 1:** 在 `render/graph/tests.rs` 编写 `FLXRG001` 编码/解码往返、Header 56 B 校验、`Off` 模式零捕获、以及魔数错误/截断数据的负例测试（RED）。
- [x] **Step 2:** 实现 `render/graph/snapshot.rs`（复用 `foundation::binary::{Writer, Reader}`）并在 `graph.rs`/`execute.rs` 集成快照采集与 `CaptureNextFrame` 自动回落 `Off` 逻辑。
- [x] **Step 3:** 在 `engine/runtime/application/browser.rs` 与 `engine/editor/web/editor_web.rs` 增加 RenderGraph 捕获模式控制与二进制快照写入 `BrowserState.output` 的导出接口。
- [x] **Step 4:** 运行 `cargo test -p falx-runtime --lib` 与 `cargo check --target wasm32-unknown-unknown -p falx-editor` 确认编译与单测全绿。
- [x] **Step 5:** Git checkpoint via `git-workflow`; record commit hash and subject for Task 4.

---

### Task 5: `render/{features, pipeline}` 三层重构与 PBR / 后处理全量迁移

**Files:**
- Create: `engine/runtime/render/features/features.rs`
- Create: `engine/runtime/render/features/common/common.rs`
- Create: `engine/runtime/render/features/shadow/shadow.rs`
- Create: `engine/runtime/render/features/planar/planar.rs`
- Create: `engine/runtime/render/features/planar/optics.rs`
- Create: `engine/runtime/render/features/forward/forward.rs`
- Create: `engine/runtime/render/features/skybox.rs`
- Create: `engine/runtime/render/features/tonemap.rs`
- Create: `engine/runtime/render/features/post/post.rs`
- Create: `engine/runtime/render/pipeline/pipeline.rs`
- Create: `engine/runtime/render/pipeline/main_pbr.rs`
- Create: `engine/runtime/render/pipeline/preview.rs`
- Modify: `engine/runtime/render/render.rs`
- Modify: `engine/runtime/render/pbr.rs`
- Modify: `engine/runtime/render/draw_resources.rs`
- Modify: `engine/runtime/render/graph/graph.rs`
- Test/Verify: `cargo test --workspace` 与 `cargo check --target wasm32-unknown-unknown -p falx-web -p falx-editor`

**Acceptance:** 现有 `pbr_renderer.rs`、`post.rs`、`shadow_atlas.rs`、`planar.rs`、`optics.rs` 完整迁移至 `render/{features, pipeline}` 并彻底移除旧 SSA 排序器、伪资源名与 `post.rs` 手工 `Step::slot()`；多 View 共用单帧单 `RenderGraph`（经 `with_scope` 隔离 `SceneTextures`），落地 `MainPbrPipeline`（连续同 RT `ForwardOpaque`/`Skybox`/`Transparent` 自动合并）与 `PreviewPipeline`（预览/精简路径 `SceneDepth` 自动 `StoreOp::Discard` + `Memoryless` 资格），全部现有 PBR/后处理/光学/平面反射/阴影测试及新增合并/迁移测试全绿。

- [x] **Step 1:** 跑现有全套渲染单测记录基线，随后在 `render/features/` 建立 `RenderFeature` trait、场景公共 Blackboard/Params（含 `SceneTextures`、`SceneDepthRead` 使用 `#[derive(RgPassParams)]` 与 `#[rg(from_blackboard)]`）及 `features/common/` 通用全屏/Blit Pass 辅助。
- [x] **Step 2:** 按特性拆分迁入 `features/shadow/`、`features/planar/`（含 `optics.rs`）、`features/forward/`、`features/skybox.rs`、`features/tonemap.rs` 与 `features/post/`（改用 RenderGraph 瞬态池与托管 `RgHistorySlot`，彻底移除手工 `Step::slot()` 与伪 SSA 资源名）。
- [x] **Step 3:** 实现 `render/pipeline/`（`pipeline.rs` 统一多 View 单帧单 Graph 调度与 `PbrRenderer` 兼容 Facade、`main_pbr.rs` 完整管线、`preview.rs` 轻量预览管线），移除旧 `render/graph.rs` 过渡代码与旧单文件 `pbr_renderer.rs` / `post.rs` / `shadow_atlas.rs` / `planar.rs` / `optics.rs`。
- [x] **Step 4:** 新增测试验证 `MainPbrPipeline` 合并同 RT 通道减少原生 `gpu::Command::Render` 计数、`PreviewPipeline` 跳过后处理并自动将末用深度推导为 `StoreOp::Discard`、`ImmediateMode` 与编译模式输出一致、以及多 View 同图隔离；运行 `cargo test --workspace` 与 `cargo check --target wasm32-unknown-unknown -p falx-web -p falx-editor` 验证全绿。
- [x] **Step 5:** Git checkpoint via `git-workflow`; record commit hash and subject for Task 5.

---

### Task 6: 编辑器前端 `FLXRG001` 解码器与 React 三视图可视化面板

**Files:**
- Create: `engine/editor/ui/src/core/renderGraphBinary.ts`
- Create: `engine/editor/ui/src/core/renderGraphBinary.test.mjs`
- Modify: `engine/editor/ui/src/core/engineBridge.ts`
- Modify: `engine/editor/ui/src/core/wasmBridge.ts`
- Modify: `engine/editor/ui/src/core/mockBridge.ts`
- Modify: `engine/editor/ui/src/panels/registerDefaultPanels.ts`
- Create: `engine/editor/ui/src/panels/renderGraph/layout.ts`
- Create: `engine/editor/ui/src/panels/renderGraph/RenderGraphPanel.tsx`
- Create: `engine/editor/ui/src/panels/renderGraph/DagGraphView.tsx`
- Create: `engine/editor/ui/src/panels/renderGraph/TimelineMatrixView.tsx`
- Create: `engine/editor/ui/src/panels/renderGraph/ResourcePoolView.tsx`
- Create: `engine/editor/ui/src/panels/renderGraph/InspectorSidebar.tsx`
- Create: `engine/editor/ui/src/styles/renderGraph.css`
- Test/Verify: `node --test engine/editor/ui/src/core/renderGraphBinary.test.mjs`, `npm run editor:typecheck`, `npm run editor:build`

**Acceptance:** 前端 `renderGraphBinary.ts` 基于 `ArrayBuffer`/`DataView` 无损解码 Rust 生成的 `FLXRG001` 二进制流；编辑器注册 `RenderGraph` 工作台面板，支持单帧定格/实时跟随/关闭、三视图切换（DAG 节点图 + 双轴冻结表头 Pass×Resource 生命周期序列图 + 物理资源槽位复用 2D 视图）、Scope 折叠、显示裁剪项、点击资源高亮所有读写 Pass（区分读写）及点击 Pass 高亮所有读写资源与 Pre-Barriers/Load-Store/Memoryless 详情，`?mock=1` 与真实 Wasm 均工作正常。

- [ ] **Step 1:** 编写 `renderGraphBinary.ts` 解码器与 `renderGraphBinary.test.mjs` 单元测试（覆盖真实 `FLXRG001` 56 B Header、String Table、Scopes、RpGroups/Subpasses、Passes、Resources、Accesses、Barriers、Edges、PoolSlots 与异常魔数/截断校验），运行 `node --test` 确认测试驱动通过。
- [ ] **Step 2:** 扩展 `engineBridge.ts`、`wasmBridge.ts`（经 Wasm 线性内存 `output` 零拷贝读取二进制并解码）与 `mockBridge.ts`（用同一 `FLXRG001` 格式构造含多 View Scope、合并 RP、Subpass 降级、Memoryless 深度与裁剪 Pass 的模拟快照）。
- [ ] **Step 3:** 实现 `layout.ts`（纯前端拓扑层级 + Scope 分组 + Barycenter 排序）与 `RenderGraphPanel.tsx`、`DagGraphView.tsx`、`TimelineMatrixView.tsx`、`ResourcePoolView.tsx`、`InspectorSidebar.tsx`、`renderGraph.css`，并在 `registerDefaultPanels.ts` 注册面板。
- [ ] **Step 4:** 运行 `node --test engine/editor/ui/src/core/renderGraphBinary.test.mjs`、`npm run editor:typecheck` 与 `npm run editor:build`，验证零 TS 错误与构建产物完整。
- [ ] **Step 5:** Git checkpoint via `git-workflow`; record commit hash and subject for Task 6.

---

### Task 7: 全栈回归验收、Wiki 更新与 Git Finalize

**Files:**
- Modify: `docs/wiki/engine/architecture.md`
- Test/Verify: `cargo test --workspace`, `cargo check --target wasm32-unknown-unknown -p falx-editor -p falx-web`, `cargo check --target aarch64-linux-android -p falx-android`, `npm run editor:typecheck`, `npm run editor:build`, `engine/tools/` 回归测试

**Acceptance:** Spec 全部 10 条验收条款均有实测命令与证据通过；`docs/wiki/engine/architecture.md` 准确同步新架构、新 crate、RHI 扩展与编辑器可视化面板；完成 `git-workflow finalize`（含 rebase/push/merge/cleanup 按 `docs/user/git-preferences.md`）。

- [ ] **Step 1:** 执行全栈回归套件（`cargo test --workspace`、三端 `cargo check`、前端 `editor:typecheck` / `editor:build`、`renderGraphBinary.test.mjs` 以及适用硬件/离屏回归测试）并逐项核对 `docs/scope/2026-12-13-render-graph-v2.md` 全部验收条款。
- [ ] **Step 2:** 复核并更新 `docs/wiki/engine/architecture.md`（同步 `falx-rg-macros`、`render/{graph, features, pipeline}` 三层架构、RHI `BufferSlice`/`LoadOp::DontCare`/`TRANSIENT` 扩展与编辑器 RenderGraph 三视图面板），验证文档链接与内容准确。
- [ ] **Step 3:** Git checkpoint via `git-workflow` for wiki/final verification updates, then invoke `git-workflow finalize` with true status (`complete`) and verify remote SHA, merge and cleanup status.
