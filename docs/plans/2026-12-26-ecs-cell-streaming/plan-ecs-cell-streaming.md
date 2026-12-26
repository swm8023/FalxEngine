# ECS Cell 与资源按需加载 Implementation Plan

> **For agentic workers:** REQUIRED SKILL: Use implement to execute this plan task-by-task. Respect the handed-off git_state: inherit prepared, otherwise prepare; use git-workflow for checkpoint/finalize. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** 让每个打开、使用和退出操作只读取并持有所需文件与资产。

**Scope Source:** `docs/scope/2026-12-26-ecs-cell-streaming.md`

[实测数据与 25 项验收记录](verification.md)包括桌面直连弱网测试、发布包和设备验证边界。Android 未进行真机运行，手机 Relay 未进行链路计时。本机《星陨前线》玩法改动保留在原始工程中。

**Architecture:** 所有文件每次挂载创建全部实体，ECS 准备系统为当前使用者申请外部资源。工程服务与离线工具提供数据，编辑器、Play 和发布版共享运行时的需求及反馈逻辑。

**Tech Stack:** Rust、Bevy ECS、WebAssembly、React、TypeScript、Playwright

**Verification:** 以下 Cargo 命令在工作树中使用主仓库的 `E:\_Code\FalxEngine-KS\target` 和 Release，临时验证仅使用 `build/verification/ecs-cell-streaming/`。本机示例独立于任务分支。

---

### Task 1: 引用、操作进度和宿主读取

**Files:**
- Modify: `engine/runtime/residency/types.rs`
- Modify: `engine/runtime/residency/residency.rs`
- Modify: `engine/runtime/fileloader/streamer.rs`
- Modify: `engine/runtime/application/browser.rs`
- Modify: `engine/runtime/fileloader/native_stream.rs`
- Modify: `engine/editor/web/asset_stream.rs`
- Modify: `engine/launchers/editor-win/streaming.rs`
- Test/Verify: `cargo test --release --locked -p falx-runtime residency`

**Acceptance:** 同一资源共用读取，CPU 与 GPU 使用者独立等待，取消、重试、错误和淘汰可追溯。

- [x] 构造两个使用者共享读取、释放与迟到回调测试，检查初始请求的优先级与阶段。
- [x] 按持有者维护租约、必要性和目标阶段，通过活动宿主转发生命周期动作。
- [x] 运行 `cargo test --release --locked -p falx-runtime residency`，检查上述行为与既有回归全部通过。
- [x] Git checkpoint via `git-workflow`，只提交本单元已验证的变更。

### Task 2: 工程入口和编辑器请求

**Files:**
- Modify: `engine/tools/cli/project_server.rs`
- Modify: `engine/editor/ui/src/core/projectStorage.ts`
- Modify: `engine/editor/ui/src/core/wasmBridge.ts`
- Modify: `engine/editor/project/project.rs`
- Modify: `engine/editor/asset_ops.rs`
- Modify: `engine/editor/web/editor_web.rs`
- Test/Verify: `cargo test --release --locked -p falx-cli project_server`

**Acceptance:** Bootstrap 与启动场景分离，目录和预览按需获取，保留版本冲突、未保存文件和只读保护。

- [x] 检查冷启动响应、单文件变化和延迟 WebGPU 时的请求顺序，复现工程与资产依赖的全量展开。
- [x] 拆分工程握手、文档与目录请求，按版本补齐当前操作所需数据，保留同会话复用。
- [x] 运行 `cargo test --release --locked -p falx-cli project_server`，检查上述行为与既有回归全部通过。
- [x] Git checkpoint via `git-workflow`，只提交本单元已验证的变更。

### Task 3: 按文件挂载的 Cell 与 Level

**Files:**
- Modify: `engine/runtime/fileloader/world_format.rs`
- Modify: `engine/runtime/scene/components/streaming.rs`
- Modify: `engine/runtime/scene/scene.rs`
- Modify: `engine/runtime/scene/streaming/section_box.rs`
- Modify: `engine/tools/resource-build/partition/partition.rs`
- Modify: `engine/tools/resource-build/partition/collect.rs`
- Modify: `engine/runtime/gameplay/api.rs`
- Modify: `examples/world-streaming-demo/assets/scenes/world.scene.toml`
- Test/Verify: `cargo test --release --locked -p falx-build partition`

**Acceptance:** 源文件整批挂载，外部 Level 延迟读取，分区入口仅生成必要实例，按放置路径独立固定。

- [x] 验证双哨站、嵌套、未分区、循环、多个持有者、退出与重入。
- [x] 保留放置实体，按 Cell 索引和 LOD 激活，保留身份与数据层并同步工具和样例。
- [x] 运行 `cargo test --release --locked -p falx-build partition`，检查上述行为与既有回归全部通过。
- [x] Git checkpoint via `git-workflow`，只提交本单元已验证的变更。

### Task 4: 渲染、动画、UI 的需求和绑定

**Files:**
- Modify: `engine/runtime/scene/streaming/dependency.rs`
- Modify: `engine/runtime/scene/streaming/lod_cut.rs`
- Modify: `engine/runtime/scene/components/core.rs`
- Modify: `engine/runtime/fileloader/cooked.rs`
- Modify: `engine/runtime/scene/animation.rs`
- Modify: `engine/runtime/render/sync.rs`
- Modify: `engine/runtime/gameplay/session.rs`
- Modify: `engine/editor/ui/src/core/shaderDelivery.ts`
- Test/Verify: `cargo test --release --locked -p falx-runtime scene`

**Acceptance:** 同一槽跨档复用，隐藏的采样源只需 CPU，页面按使用触发，失败保留可用绑定。

- [x] 对照几何换序、覆盖、动作切换与无关 UI 文件的请求序列，测试不必要的传递依赖。
- [x] 分开可达引用与实际需求，复用槽位解析并推动增量就绪反馈，更新可见与预取内容。
- [x] 运行 `cargo test --release --locked -p falx-runtime scene`，检查上述行为与既有回归全部通过。
- [x] Git checkpoint via `git-workflow`，只提交本单元已验证的变更。

### Task 5: Play、切图和本机玩法

**Files:**
- Modify: `engine/editor/service/editor_service.rs`
- Modify: `engine/editor/web/editor_web.rs`
- Modify: `engine/runtime/application/application.rs`
- Modify: `engine/runtime/gameplay/session.rs`
- Modify: `../../examples/starfall-front/gameplay/game.rs`
- Test/Verify: `cargo test --release --locked -p falx-editor`

**Acceptance:** 临时分区保留快照和常驻范围，切图独立交接，图鉴、换装和战斗按操作等待。

- [x] 验证编辑与游戏世界隔离、临时快照、局部行为、运行中切图及停止。
- [x] Play 复用分区规则，首次进入和切图共用解析与生命周期，调整本机机库的等待及预备动作。
- [x] 运行 `cargo test --release --locked -p falx-editor`，检查上述行为与既有回归全部通过。
- [x] Git checkpoint via `git-workflow`，只提交本单元已验证的变更。

### Task 6: 集成、交付验证与知识库

**Files:**
- Modify: `docs/wiki/engine/asset-loading.md`
- Modify: `docs/wiki/engine/world-streaming-and-lifecycle.md`
- Modify: `docs/wiki/engine/gameplay-and-ui.md`
- Modify: `docs/wiki/engine/shader-and-material.md`
- Modify: `engine/tools/browser.test.mjs`
- Modify: `engine/tools/web-compression.test.mjs`
- Test/Verify: `cargo test --workspace --release --locked`

**Acceptance:** 逐项核对规格 25 条验收，记录各端测量结果及不可验证项。

- [x] 运行 npm run editor:typecheck 和 cargo check --release --locked --target wasm32-unknown-unknown -p falx-editor -p falx-web，检查构建环境和设备连接。
- [x] 验证静态 Web、Windows 和 Android 入口，机库到战斗再返回，禁缓存合计 1 MB/s 至少三轮，记录各阶段网络、首屏和请求来源。按实际结果同步四篇 wiki。
- [x] 运行 `cargo test --workspace --release --locked`，检查上述行为与既有回归全部通过。
- [x] Git checkpoint via `git-workflow`，只提交本单元已验证的变更。
