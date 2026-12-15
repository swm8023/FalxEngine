# FalxEngine 实时 Profiler 与场景视口性能 HUD Implementation Plan

> **For agentic workers:** REQUIRED SKILL: Use implement to execute this plan task-by-task. Respect the handed-off git_state: inherit prepared, otherwise prepare; use git-workflow for checkpoint/finalize. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** 为 FalxEngine 构建可编译期完全剔除的跨平台 CPU/GPU/Rendering 可扩展实时 Profiler（支持编辑器本机内存直通、Windows/Android/Web 单连接远程调试、浏览器本机分块录制与按需回放）及场景视口右下角独立性能 HUD。

**Scope Source:** `docs/scope/2026-12-15-engine-profiler.md`

**Architecture:** 在 `falx-runtime` 内通过 `profiler` Cargo Feature 实现可扩展采集注册表、零求值条件编译宏、线程局部批量缓冲、独立版本化二进制块协议 `FLXPF001`、轻量 HUD 摘要与零新增第三方 crate 的 RFC 6455 WebSocket；在 RHI / `WgpuDevice` / `RenderGraph` 内新增无阻塞多帧 GPU Timestamp Query 读回与成功提交级 Rendering 统计（保留合批且不改动 `FLXRG001`）；编辑器本地通过 Wasm 内存零拷贝直通 Profiler Worker，远程通过编辑器后端单条双向长连接桥接 Windows/Android 或 `falx-web-server` 中转的 Web 实例，录制与分段回放全程留在浏览器本机。

**Tech Stack:** Rust 2024 (`falx-runtime`, `falx-editor`, `falx-cli`, `falx-web`, `falx-web-server`, `falx-native`, `falx-android`, `wgpu 30.0.1`), TypeScript 5.8 + React 19 + Zustand 5 + Vite 6 + HTML5 Canvas + Web Worker + OPFS/File System Access API, Node `node:test`, Playwright.

**Verification:** `cargo test --workspace`、`cargo check -p falx-native --no-default-features`、`cargo check -p falx-web --target wasm32-unknown-unknown`、`npm run editor:typecheck`、`node --test engine/editor/ui/src/panels/profiler/*.test.mjs`、`npm run test:host`、`npm run test:browser`。

---

### Task 1: Cargo Feature 门控、零求值埋点宏与 Runtime Profiler 核心注册表

**Files:**
- Modify: `engine/runtime/Cargo.toml`
- Modify: `engine/editor/Cargo.toml`
- Modify: `engine/launchers/web/Cargo.toml`
- Modify: `engine/launchers/web-server/Cargo.toml`
- Modify: `engine/launchers/native/Cargo.toml`
- Modify: `engine/launchers/android/Cargo.toml`
- Modify: `engine/runtime/lib.rs`
- Create: `engine/runtime/profiler/profiler.rs`
- Create: `engine/runtime/profiler/protocol.rs`
- Create: `engine/runtime/profiler/collector.rs`
- Create: `engine/runtime/profiler/tests.rs`

**Acceptance:** `falx-runtime` 默认关闭 `profiler` 时宏参数零求值、不保留专用标签且无采集状态编译；开启 `profiler` 时支持内置 `CPU`/`GPU`/`Rendering` 与自定义模块注册（`Scope`/`Counter`/`Marker`）、每线程缓冲批量回收、有界队列丢包计数、`FLXPF001` 编解码与尾部 `FLXPFIDX` 随机索引/截断恢复、以及独立轻量 HUD 摘要。

- [x] **Step 1:** 编写 RED 单元测试（`engine/runtime/profiler/tests.rs`），覆盖关闭 `profiler` 时宏参数带副作用不求值，以及开启 `profiler` 时自定义模块注册、线程嵌套 Scope/提前返回闭合、Counter Set/Add 与缺失值、Marker、有界队列丢包缺口、`FLXPF001` 编码/解码/损坏拒绝/未知扩展块跳过/截断文件恢复与 HUD 帧匹配。
- [x] **Step 2:** 在各 crate `Cargo.toml` 添加 `profiler` feature（仅 `falx-editor` 默认开启，其余四端与 `falx-runtime` 默认关闭），实现 `engine/runtime/profiler/{profiler.rs,protocol.rs,collector.rs}` 并挂载到 `engine/runtime/lib.rs`。
- [x] **Step 3:** 运行 `cargo test -p falx-runtime --lib profiler`（默认关闭）与 `cargo test -p falx-runtime --features profiler --lib profiler`（开启），验证全部用例通过。
- [x] **Step 4:** Git checkpoint via `git-workflow`; record commit hash + subject.

---

### Task 2: RHI GPU Timestamp Query 异步读回、Rendering 提交统计与引擎 CPU/RenderGraph 埋点

**Files:**
- Modify: `engine/runtime/rhi/api/gpu.rs`
- Modify: `engine/runtime/rhi/wgpu/wgpu_device.rs`
- Modify: `engine/runtime/rhi/wgpu/gpu_device.rs`
- Modify: `engine/runtime/render/graph/execute.rs`
- Modify: `engine/runtime/render/pipeline/pipeline.rs`
- Modify: `engine/runtime/render/render.rs`
- Modify: `engine/runtime/render/features/forward/setup.rs`
- Modify: `engine/runtime/application/application.rs`
- Modify: `engine/runtime/application/browser.rs`
- Modify: `engine/runtime/fileloader/streamer.rs`

**Acceptance:** 启用 `profiler` 时 `WgpuDevice` 按适配器能力申请 `TIMESTAMP_QUERY`，在合并后的实际 RenderPass / ComputePass 首尾写时间戳并保留逻辑成员列表，通过有界多帧读回环异步回读并按 `frame_id` 归属（不支持时间戳或未校准时钟自动降级标注，队列满不阻塞）；Rendering 统计按成功提交的 Draw Calls、Triangles（覆盖 `TriangleList` 与 `TriangleStrip`、索引与实例）、Dispatch 与实际 Render Pass 数准确上报；关闭 `profiler` 时上述查询与统计完全编译剔除；现有 `FLXRG001` 快照保持 `gpu_time_ms: None` 与全部既有测试兼容。

- [x] **Step 1:** 为 Rendering 三角形/Draw/Dispatch 计算（含 `TriangleList`、`TriangleStrip`、索引、实例与失败提交不计入）及 RenderGraph 合并组 Pass 成员元数据、非阻塞查询槽回退编写单元测试。
- [x] **Step 2:** 扩展 RHI `Capabilities`、`RenderPassDesc` / `ComputePass` 计时元数据与 `WgpuDevice` 多帧有界 Timestamp Query 异步读回池（兼容原生与 `wasm32` 回调驱动）及成功提交级 Rendering 统计；在 `RenderGraph::compile_and_execute`、`PbrRenderer::draw`、`render_frame`、`Application`、`browser::tick` 与 `AsyncAssetStreamer` 接入 CPU/GPU/Rendering 埋点与轻量 HUD 更新。
- [x] **Step 3:** 运行 `cargo test -p falx-runtime --features profiler` 与 `cargo test -p falx-runtime`（验证关闭 feature 同样编过且 `FLXRG001` 回归全绿），并运行 `cargo check -p falx-runtime --target wasm32-unknown-unknown --features "wgpu-backend,profiler"` 与不带 `profiler` 的检查。
- [x] **Step 4:** Git checkpoint via `git-workflow`; record commit hash + subject.

---

### Task 3: 零依赖 RFC 6455 WebSocket、单连接远程协议与四端宿主/导出集成

**Files:**
- Create: `engine/runtime/platform/websocket.rs`
- Modify: `engine/runtime/platform/platform.rs`
- Modify: `engine/runtime/platform/http_server.rs`
- Create: `engine/runtime/profiler/remote.rs`
- Modify: `engine/launchers/native/native_launcher.rs`
- Modify: `engine/launchers/android/android_launcher.rs`
- Modify: `engine/launchers/web/web_launcher.rs`
- Create: `engine/launchers/web/host/profiler-client.js`
- Create: `engine/launchers/web/host/index-profiler.html`
- Modify: `engine/launchers/web-server/web_server.rs`
- Create: `engine/tools/cli/profiler_bridge.rs`
- Modify: `engine/tools/cli/cli.rs`
- Modify: `engine/tools/cli/export.rs`
- Modify: `engine/tools/cli/web_build.rs`
- Modify: `engine/tools/cli/android_build.rs`
- Modify: `engine/tools/cli/project_server.rs`
- Modify: `engine/editor/ui/vite.config.ts`

**Acceptance:** `StaticServer` 支持 RFC 6455 独立线程 WebSocket 升级（不占 HTTP 线程池）；Windows/Android 启用 `profiler` 时监听控制端口支持单条双向长连接（待命零详细事件、开始采集推流、停止保连、断开恢复监听）与运行时配置优先级覆盖；Android 仅启用 `profiler` 时声明 `INTERNET` 权限并按 `external_data_path()/profiler.toml` > APK `profiler.toml` > 默认端口读取配置；Web 启用 `profiler` 时拷贝独立 `profiler-client.js` 向 `falx-web-server` 注册多实例并中转，关闭时默认包零 Profiler 脚本、零 WS 中转与零哨兵符号；CLI `export` 与 `/api/export/:target` 支持 `--profiler` / `--profiler-port` 参数传递，编辑器后端通过 `/api/profiler/ws` 向前端桥接远程设备流，开发模式 `vite.config.ts` 代理开启 `ws: true`。

- [ ] **Step 1:** 编写 Rust 集成测试，覆盖 RFC 6455 握手/分帧/掩码/Ping-Pong、单连接远程协议握手/待命无事件/开始推流/停止重开/断开重连、`falx-web-server` 双 Web 实例注册选择与切换，以及 Windows/Android/Web 运行时配置优先级解析。
- [ ] **Step 2:** 实现 `websocket.rs`、`StaticServer` 连接升级、`profiler/remote.rs`、四端 launcher 集成、`profiler-client.js` / `index-profiler.html`、`falx-web-server` 中转、`falx-cli` `profiler_bridge.rs`、导出选项传递与 `vite.config.ts` WS 代理。
- [ ] **Step 3:** 运行 `cargo test -p falx-runtime --features profiler`、`cargo test -p falx-web-server`、`cargo test -p falx-web-server --features profiler`、`cargo test -p falx-cli`，并用 `cargo check` 验证四端在默认关闭与开启 `profiler` 两种配置下均可编译。
- [ ] **Step 4:** Git checkpoint via `git-workflow`; record commit hash + subject.

---

### Task 4: 编辑器 Wasm 桥、Profiler Worker 核心解析/聚合与本机录制回放引擎

**Files:**
- Modify: `engine/editor/web/editor_web.rs`
- Modify: `engine/editor/ui/src/core/engineBridge.ts`
- Modify: `engine/editor/ui/src/core/wasmBridge.ts`
- Modify: `engine/editor/ui/src/core/mockBridge.ts`
- Create: `engine/editor/ui/src/panels/profiler/profilerBinary.ts`
- Create: `engine/editor/ui/src/panels/profiler/profilerStoreCore.ts`
- Create: `engine/editor/ui/src/panels/profiler/profilerStorage.ts`
- Create: `engine/editor/ui/src/panels/profiler/profilerWorker.ts`
- Create: `engine/editor/ui/src/panels/profiler/profilerCore.test.mjs`

**Acceptance:** 编辑器本地采集通过 Wasm 内存直通零拷贝 `ArrayBuffer` 交付 Worker，不走网络与后端；`profilerBinary.ts` 与 Rust `FLXPF001` 字节级 bit-exact 对齐并支持截断恢复与扩展块跳过；`profilerStoreCore.ts` 在 Worker 内完成有界环形淘汰、缺口记录、可视区裁剪、尖峰保留降采样、搜索匹配跳转、区间相交统计（调用次数、总耗时、均值、最大值、按直接子区间并集扣除的精确 Self Time）、Call Tree、Bottom-up 与 Hotspots；`profilerStorage.ts` 支持 `showSaveFilePicker` 直写本机 `.fprof`、Worker OPFS 自动回退、环形窗口保存与 `File.slice()` 按需分段回放。

- [ ] **Step 1:** 编写 Node 自动化测试（`engine/editor/ui/src/panels/profiler/profilerCore.test.mjs`），用固定合成样本（含嵌套、递归、跨块字典、区间边界裁剪、数据缺口、合并 GPU Pass、自定义 Scope/Counter/Marker、截断文件与损坏头）断言二进制解析、环形淘汰、区间统计、Self Time、Call Tree、Bottom-up、Hotspots、搜索及分段读取结果。
- [ ] **Step 2:** 实现 `editor_web.rs` 的 `editor_profiler_*` Wasm 导出、`wasmBridge.ts` / `mockBridge.ts` 桥接接口，以及 `profilerBinary.ts`、`profilerStoreCore.ts`、`profilerStorage.ts`、`profilerWorker.ts`。
- [ ] **Step 3:** 运行 `node --test engine/editor/ui/src/panels/profiler/profilerCore.test.mjs` 与 `npm run editor:typecheck`，验证全部断言与类型检查通过。
- [ ] **Step 4:** Git checkpoint via `git-workflow`; record commit hash + subject.

---

### Task 5: 场景视口性能 HUD、UE Insights 风格 Profiler 面板与导出 UI

**Files:**
- Create: `engine/editor/ui/src/panels/ViewportHud.tsx`
- Modify: `engine/editor/ui/src/panels/ViewportStage.tsx`
- Modify: `engine/editor/ui/src/styles/workbench.css`
- Create: `engine/editor/ui/src/panels/profiler/ProfilerPanel.tsx`
- Create: `engine/editor/ui/src/panels/profiler/ProfilerTimelineCanvas.tsx`
- Create: `engine/editor/ui/src/panels/profiler/ProfilerAnalysisTabs.tsx`
- Create: `engine/editor/ui/src/styles/profiler.css`
- Modify: `engine/editor/ui/src/panels/registerDefaultPanels.ts`
- Modify: `engine/editor/ui/src/shell/HeaderBar.tsx`
- Create: `engine/editor/ui/src/components/ExportDialog.tsx`

**Acceptance:** 场景视口右下角显示独立性能 HUD（默认简洁 CPU/GPU ms，可展开 Frame/Game/Render/RHI/GPU/Draw Calls/Triangles，不拦截视口操作，切资产预览隐藏，切场景/工程清零，面板关闭/看远端/回放时仍显示本地读数）；底部工作台新增与 RenderGraph 并列的 Profiler 面板，提供完整数据源切换、控制栏、类别过滤、顶部帧概览、Canvas 火焰图+同步 Counter 曲线+Marker 时间轴（平移/缩放/折叠/悬浮/选中/双击聚焦/框选/逐帧/搜索高亮）、下方 Details/Call Tree/Bottom-up/Hotspots/Statistics 分析页；导出菜单增加默认关闭的「启用 Profiler」选项、默认端口设置与局域网明文连接风险提示。

- [ ] **Step 1:** 实现 `ViewportHud.tsx` 并挂载到 `ViewportStage.tsx` 右下角；实现 `ExportDialog.tsx` 并接入 `HeaderBar.tsx` 导出流程。
- [ ] **Step 2:** 实现 `ProfilerPanel.tsx`、`ProfilerTimelineCanvas.tsx`、`ProfilerAnalysisTabs.tsx`、`profiler.css` 并在 `registerDefaultPanels.ts` 注册底部 `profiler` 面板。
- [ ] **Step 3:** 运行 `npm run editor:typecheck` 与 `npm run editor:build`，验证前端编译零报错且构建产物生成完整。
- [ ] **Step 4:** Git checkpoint via `git-workflow`; record commit hash + subject.

---

### Task 6: 端到端集成验证、编译剔除核查与项目 Wiki 沉淀

**Files:**
- Create: `engine/tools/profiler.test.mjs`
- Modify: `engine/tools/browser.test.mjs`
- Create: `docs/wiki/engine/profiler.md`
- Modify: `docs/wiki/engine/architecture.md`

**Acceptance:** 逐项落实 spec 10 条验收标准：验证默认与启用 `profiler` 导出产物剔除/保留差异（含哨兵符号、依赖树、Web 文件与监听状态）、浏览器真实 WebGPU 下 HUD 切换与 Profiler 本地采集/录制/回放交互、远程连接（Windows Native 与双浏览器实例 `falx-web-server`）、Worker 离主线程与背压有界丢包、以及既有 RenderGraph/Host/Browser 回归；同步沉淀 `docs/wiki/engine/profiler.md` 与 `docs/wiki/engine/architecture.md`。

- [ ] **Step 1:** 新增端到端测试 `engine/tools/profiler.test.mjs`（覆盖默认/启用导出编译剔除核查、双实例 `falx-web-server` 中转、Windows Native 远程单连接、浏览器 HUD 与 Profiler 面板交互及录制回放），并补充 `engine/tools/browser.test.mjs` 回归断言。
- [ ] **Step 2:** 运行 `cargo run -- build` 构建完整编辑器，依次执行 `cargo test --workspace`、`node --test engine/editor/ui/src/panels/profiler/profilerCore.test.mjs`、`node --test engine/tools/profiler.test.mjs`、`npm run test:host`、`npm run test:browser`，记录每个实测平台结果与未覆盖真机缺口（如本机无 Android 真机）。
- [ ] **Step 3:** 按 `wiki` skill 规范创建 `docs/wiki/engine/profiler.md` 并同步更新 `docs/wiki/engine/architecture.md`，核对文档路径链接与代码事实一致。
- [ ] **Step 4:** Git checkpoint via `git-workflow`; record commit hash + subject, then execute `git-workflow` `finalize`.
