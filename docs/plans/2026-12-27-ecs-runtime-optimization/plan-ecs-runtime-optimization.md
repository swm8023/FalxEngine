# ECS 运行时优化 Implementation Plan

> **For agentic workers:** REQUIRED SKILL: Use implement to execute this plan task-by-task. Respect the handed-off git_state: inherit prepared, otherwise prepare; use git-workflow for checkpoint/finalize. Steps use checkbox (`- [x]`) syntax for tracking.

**Goal:** 在编辑和玩法使用同一个组件类型，按 World 调度系统并减少每帧工作量。

**Scope Source:** `docs/scope/2026-12-27-ecs-runtime-optimization.md`

**Architecture:** 注册表处理文件边界，World 存放可修改组件与按需派生状态。应用只传递场景切换、共享资源和宿主结果，场景内查询明确声明读写，按变更和回执更新流送、绑定及上传集合。

**Tech Stack:** Rust 内嵌 bevy_ecs、FalxComponent、TypeScript、Playwright、Vulkan

**Verification:** Windows 复用仓库根 target，使用 Release 与 locked。对比 56e1811 与改造后的同一路线，覆盖规格 01 至 15。

---

### Task 1: 建立可重复的 CPU 和内存测量

**Files:**
- Modify: `engine/runtime/tests/city_roam.rs`
- Create: `engine/runtime/tests/city_roam/memory.rs`
- Verify: `engine/runtime/tests/city_roam/city.rs`

**Acceptance:** 相同输入下分段记录分配计数、峰值、组件列和表容量，采样与计时隔离。

- [x] 核查既有路线，保留基线的独立测试程序，运行常规功能测试。
- [x] 给测试程序增加可关闭的分配统计和驻点存储快照。
- [x] 运行 `cargo test --release --locked -p falx-runtime --test city_roam -- --include-ignored --test-threads=1 --nocapture`，检查驻点和释放断言。
- [x] Git checkpoint via `git-workflow` 仅提交测量工具。

基线 56e1811 已运行，4 项通过。相机静止每帧 520 次、98,884 B，析构后本轮追踪分配净额为零。保留独立程序用于交替对照。

### Task 2: 统一组件和 World 系统的读写边界

**Files:**
- Modify: `engine/runtime/scene/scene.rs`, `engine/runtime/scene/components/core.rs`, `engine/runtime/scene/components/streaming.rs`, `engine/runtime/fileloader/cooked.rs`, `engine/runtime/fileloader/ecs_asset.rs`, `engine/runtime/scene/streaming/level_tests.rs`
- Modify: `engine/runtime/application/systems.rs`, `engine/runtime/application/application.rs`, `engine/runtime/ecs/monitor.rs`, `engine/runtime/scene/animation.rs`, `engine/runtime/scene/hierarchy.rs`, `engine/runtime/scene/streaming/demand.rs`, `engine/runtime/scene/streaming/level.rs`, `engine/runtime/scene/streaming/section_box.rs`, `engine/runtime/scene/streaming/lod_cut.rs`, `engine/runtime/residency/residency.rs`
- Test: `engine/editor/service/editor_service.rs`, `engine/runtime/tests/city_roam.rs`, `engine/runtime/scene/streaming/level_tests.rs`

**Acceptance:** 规格 01 至 10，只有一份可写配置，撤销与 Play 隔离，按需收集依赖与上传，完整 Cell 和回收保持正确。

- [x] 运行新增的同一组件类型、临时字段、重复上传和静止跳过用例，在修改对应实现前核对失败原因。
- [x] 合并持久化与运行时定义，适配字段转换及调用点，验证编辑和 Cell 往返边界。
- [x] 将世界内更新放入明确排序的 Schedule，拆分需求、选择、挂卸和绑定，按变更维护索引及 GPU 工作集合。
- [x] 运行 `cargo test --release --locked -p falx-runtime -p falx-editor --lib` 及城市回归，检查时序、切图与释放。
- [x] Git checkpoint via `git-workflow` 提交验证后的运行时与编辑器变更。

基线先执行组件身份、上传回执两个新增用例，均按预期失败。实现后同组用例通过。主线同步至 `a3eabcf`，保留输入、安全区和 Android 队列行为。再次验证工作区 491 项和城市 CPU 5 项，跨版本的失败回执与独占渲染快照复用均有相应用例。

### Task 3: 城市对照、实际工程及文档

**Files:**
- Verify: `engine/tools/shader-build/tests/city_gpu.rs`, `engine/tools/gameplay-ui.test.mjs`, `examples/starfall-front/tools/check-play.mjs`, `examples/starfall-front/gameplay/game.rs`
- Modify: `docs/wiki/engine/ecs.md`, `docs/wiki/engine/architecture.md`, `docs/wiki/engine/asset-loading.md`, `docs/wiki/engine/world-streaming-and-lifecycle.md`, `docs/wiki/engine/gameplay-and-ui.md`, `docs/wiki/engine/profiler.md`

**Acceptance:** 规格 11 至 15，三轮同机基线与候选数据可核对，实绘、游戏和多端回归有证据。

- [x] 交替运行基线和候选 CPU 及内存测试，核查访问量、驻点和时延。运行 `cargo test --release --locked -p falx-shader-build --features city-gpu --test city_gpu -- --ignored --nocapture` 检查画面。
- [x] 运行 `cargo test --workspace --release --locked`、Web 和 Android Release 检查、`npm run editor:typecheck` 及浏览器测试。复验机库和三张地图，按证据处理问题。
- [x] 更新六篇 wiki，运行 `node C:/Users/suweimin/.agents/skills/wiki/scripts/wiki-tool.mjs validate docs/wiki`，检查链接并记录数据。
- [x] Git checkpoint via `git-workflow` 提交验证和文档，按仓库偏好 finalize。

[完整对照、范围与复现方法](results.md)含三轮原始数据、逐项内存、Vulkan 两次首次绘制诊断、真实工程请求统计及后续优先项。浏览器初次回归有一条定位旧系统名的断言超时，更新后 3 个编辑器用例复跑通过，独立 Web 导出及切图通过。工作区和各端的检查结果见报告。

按仓库 Git 偏好交付至任务分支。主工作区含未跟踪的本机工程 `examples/starfall-front/`，保留现场，暂缓自动合并和删除任务分支。
