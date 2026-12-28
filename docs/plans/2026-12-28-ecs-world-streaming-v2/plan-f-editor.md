# ECS 世界流送 2.0 · F 编辑事务与独立 Play Implementation Plan

> **For agentic workers:** REQUIRED SKILL: Use implement to execute this plan task-by-task. Respect the handed-off git_state: inherit prepared, otherwise prepare; use git-workflow for checkpoint/finalize. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** 使用增量编辑替代拖动期间的全场景处理，让 Play 使用带未保存差量的独立 Cook 产物。
**Scope Source:** `docs/scope/2026-12-28-ecs-world-streaming-v2.md`（F1、F2）
**Architecture:** 编辑桥接只提交命令和差量。归属由 D 维护，C 负责版本与构建。编辑世界和运行世界的选择、生命周期、等待和只读订阅独立。
**Tech Stack:** Rust、编辑服务、ECS 命令、工程协议
**Verification:** `cargo test --release --locked -p falx-editor -p falx-runtime --lib`。按[集成约定](README.md)仅复用当前工作树根目录的 `target/`，附各任务的专项证据。

---

### Task 1: F1 编辑与保存事务

**Files:**
- Modify: `engine/editor/service/editor_service.rs`
- Modify: `engine/editor/service/scene_change.rs`
- Modify: `engine/editor/service/streaming_commands.rs`
- Modify: `engine/editor/project/project.rs`
- Create: `engine/editor/service/editor_changes.rs`
- Test/Verify: `cargo test --release --locked -p falx-editor -p falx-runtime --lib`

**Acceptance:** 一百次拖动只产生一次撤销，拖动和松手期间全图捕获、克隆、序列化、重建和 Cook 次数为零。保存后未读取内容仍在。

- [ ] **Step 1:** 先加计数和重开测试，覆盖一百次拖动、取消、净零、创建、删除、换父级、保存时继续修改和冲突重试。
- [ ] **Step 2:** 记录必要的变更、原归属、版本和撤销差量。首次有效修改向 D 提交接管，保护稳定身份并合并手势。
- [ ] **Step 3:** 提交冻结的变更集给 C，区别源已写和产物已完成。仅确认相符版本，保留新修改、冲突和历史，检查只读权限。
- [ ] **Step 4:** 运行 `cargo test --release --locked -p falx-editor -p falx-runtime --lib`。验证撤销重做跨保存和跨 Cell 有效，比较保存前后未改文件片段及每阶段操作计数。
- [ ] **Step 5:** 通过后更新本计划的进度和证据，按 F1 负责的文件执行 git-workflow checkpoint。

### Task 2: F2 Play 入口和世界事件

**Files:**
- Modify: `engine/editor/service/editor_service.rs`
- Modify: `engine/editor/web/editor_web.rs`
- Modify: `engine/editor/web/projection.rs`
- Modify: `engine/runtime/application/world_frame.rs`
- Create: `engine/editor/service/world_events.rs`
- Test/Verify: `cargo test --release --locked -p falx-editor -p falx-runtime --lib`

**Acceptance:** 未保存内容进入 Play，源文件和正式版本不变。暂停、切图、失败和停止后可重建正确的运行层级或恢复编辑状态。

- [ ] **Step 1:** 建立两次 Play 各有未保存变更的用例，覆盖切图、子 Level、暂停回执、启动取消、失败和停止。
- [ ] **Step 2:** 按冻结差量调用 C 取得 Play 入口，在独立 WORLD_PLAY 走同一挂载协议。玩法与页面按需获取，保留 GameInstance 并拒绝迟到回执。
- [ ] **Step 3:** 为 G 提供带世界、版本和序号的必要快照、增量事件与选中投影。停止时释放本次所有者并恢复编辑相机、固定、选择与撤销。
- [ ] **Step 4:** 运行 `cargo test --release --locked -p falx-editor -p falx-runtime --lib`。比较 Play 与发布输入相同时的挂载、行为次数和请求。检查编辑值、正式入口、事件重订阅与停止释放。
- [ ] **Step 5:** 通过后更新本计划的进度和证据，按 F2 负责的文件执行 git-workflow checkpoint。
