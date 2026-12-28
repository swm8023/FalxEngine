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

- [x] **Step 1:** 先加计数和重开测试，覆盖一百次拖动、取消、净零、创建、删除、换父级、保存时继续修改和冲突重试。
- [x] **Step 2:** 记录必要的变更、原归属、版本和撤销差量。首次有效修改向 D 提交接管，保护稳定身份并合并手势。
- [x] **Step 3:** 提交冻结的变更集给 C，区别源已写和产物已完成。仅确认相符版本，保留新修改、冲突和历史，检查只读权限。
- [x] **Step 4:** 运行 `cargo test --release --locked -p falx-editor -p falx-runtime --lib`。验证撤销重做跨保存和跨 Cell 有效，比较保存前后未改文件片段及每阶段操作计数。
- [x] **Step 5:** 通过后更新本计划的进度和证据，按 F1 负责的文件执行 git-workflow checkpoint。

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

### F1 独立验证记录

- 增加 `engine/tools/cli/project_server.rs`、`project_server/map_cache.rs`、`map_cache/save.rs` 和 `map_cache/tests.rs`。保留原文件编辑器的 SceneChange，v6 路径使用 `service::editor_changes::EditorChanges` 和 WorldCommand，按文档绑定 World 世代、完整放置路径和冻结序号。编辑中只保留前后组件差量或新增删除行，原持有与实际归回由 D 处理。
- `PUT /api/project/map` 在接入前返回 404。接入后按项目版本和被改组件旧值校验。源落盘、重试凭据与不可变版本发布分离。相同冻结请求用于断线或 Cook 失败重试。只读返回 403。正式发布才派发 Saved，等待结构结果由 `structural_commit` 消除。不同放置修改同一源行时服务拒绝歧义。
- 在本工作树清除四项输出覆盖，TEMP/TMP 指向 `build/verification/ecs-v2-f-editor`。运行 `cargo test --release --locked -p falx-editor -p falx-runtime -p falx-cli --lib --bins --quiet --no-fail-fast -- --test-threads=1`，CLI 41、编辑器 27、运行时 391 项通过，默认忽略 3 项。初次测试使用临时路径计算工程身份得到 409，改用服务规范化后的工程路径。
- `sparse_creation_parent_delete_and_generation` 和 `editor_drag_reopen_conflict_and_publish_retry` 分别观测旧编辑器场景捕获、克隆、序列化、重建入口 0/0/0/0 和服务 Cook 增量 0。100 次拖动一条历史，1 个实体 1 个组件。覆盖取消、净零、新建抵销、重挂保姿态及循环拒绝、旧世代、冲突、冻结后再改、破坏临时工程版本目录后恢复发布、跨保存撤销重做。重开实际工程比对全部源记录，未装入行及 Mesh 保持一致。验证到命令队列，跨 Cell 真实卸载后恢复、绑定保留和归回须与 D/E 联测。
