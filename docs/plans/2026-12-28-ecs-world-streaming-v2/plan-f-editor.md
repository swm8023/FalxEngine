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
- Modify: `engine/tools/cli/project_server.rs`、`engine/tools/cli/project_server/map_cache.rs`、`engine/tools/cli/project_server/map_cache/tests.rs`
- Create: `engine/tools/cli/project_server/map_cache/save.rs`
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
- Modify: `engine/editor/service/editor_changes.rs`、`engine/tools/cli/project_server/map_cache.rs`、`engine/tools/cli/project_server/map_cache/save.rs`、`engine/tools/cli/project_server/map_cache/tests.rs`
- Create: `engine/editor/service/map_session.rs`、`engine/tools/cli/project_server/map_cache/session_tests.rs`
- Create: `engine/editor/service/world_events.rs`
- Test/Verify: `cargo test --release --locked -p falx-editor -p falx-runtime --lib`

**Acceptance:** 未保存内容进入 Play，源文件和正式版本不变。暂停、切图、失败和停止后可重建正确的运行层级或恢复编辑状态。

- [x] **Step 1:** 建立两次 Play 各有未保存变更的用例，覆盖切图、子 Level、暂停回执、启动取消、失败和停止。
- [x] **Step 2:** 按冻结差量调用 C 取得 Play 入口，在独立 WORLD_PLAY 走同一挂载协议。玩法与页面按需获取，保留 GameInstance 并拒绝迟到回执。
- [x] **Step 3:** 为 G 提供带世界、版本和序号的必要快照、增量事件与选中投影。停止时释放本次所有者并恢复编辑相机、固定、选择与撤销。
- [x] **Step 4:** 运行 `cargo test --release --locked -p falx-editor -p falx-runtime --lib`。比较 Play 与发布输入相同时的挂载、行为次数和请求。检查编辑值、正式入口、事件重订阅与停止释放。
- [x] **Step 5:** 通过后更新本计划的进度和证据，按 F2 负责的文件执行 git-workflow checkpoint。

### F1 独立验证记录

- 增加 `engine/tools/cli/project_server.rs`、`project_server/map_cache.rs`、`map_cache/save.rs` 和 `map_cache/tests.rs`。保留原文件编辑器的 SceneChange，v6 路径使用 `service::editor_changes::EditorChanges` 和 WorldCommand，按文档绑定 World 世代、完整放置路径和冻结序号。编辑中只保留前后组件差量或新增删除行，原持有与实际归回由 D 处理。
- `PUT /api/project/map` 在接入前返回 404。接入后按项目版本和被改组件旧值校验。源落盘、重试凭据与不可变版本发布分离。相同冻结请求用于断线或 Cook 失败重试。只读返回 403。正式发布才派发 Saved，等待结构结果由 `structural_commit` 消除。不同放置修改同一源行时服务拒绝歧义。
- 在本工作树清除四项输出覆盖，TEMP/TMP 指向 `build/verification/ecs-v2-f-editor`。运行 `cargo test --release --locked -p falx-editor -p falx-runtime -p falx-cli --lib --bins --quiet --no-fail-fast -- --test-threads=1`，CLI 41、编辑器 27、运行时 391 项通过，默认忽略 3 项。初次测试使用临时路径计算工程身份得到 409，改用服务规范化后的工程路径。
- `sparse_creation_parent_delete_and_generation` 和 `editor_drag_reopen_conflict_and_publish_retry` 分别观测旧编辑器场景捕获、克隆、序列化、重建入口 0/0/0/0 和服务 Cook 增量 0。100 次拖动一条历史，1 个实体 1 个组件。覆盖取消、净零、新建抵销、重挂保姿态及循环拒绝、旧世代、冲突、冻结后再改、破坏临时工程版本目录后恢复发布、跨保存撤销重做。重开实际工程比对全部源记录，未装入行及 Mesh 保持一致。验证到命令队列，跨 Cell 真实卸载后恢复、绑定保留和归回须与 D/E 联测。

### F2 接入和联合验证位置

- F1 提交 `6596c7b`。F2 在原有工程协议上为入口回执增加 `entry_hash`，编辑器按回执校验解压后的 v6 入口，Cell 用 `MapEntry::decode_cell`。主场景从入口及常驻文件直接创建，先安装基础实体，再调用 `install_cell_models`。无需层级索引、全源文件、客户端分区或预先载入远区。
- G 和桌面宿主可将 bootstrap 响应送入 `editor_map_open`。随后向 `editor_map_command` 送入 `{"op":"next"}`，按返回的 method、path、body 进行 IO，原始响应交 `editor_map_reply(ticket,status)`。Play 沿用 `editor_play_start` 的 scenes 和 ui_layouts 参数，停止沿用 `editor_play_stop`。启用 v6 后，`read_local_demand` 将地图与 Cell 转交当前 MapSession，其他资源仍由现有加载器按需读取。旧的文件工程入口继续兼容，未在此工作树替换 G 的 TypeScript 或桌面命令分发表。
- `editor_map_command` 的 transform、edit、row、reparent、cancel 使用完整实例路径。save 返回 PUT 请求及冻结凭据，成功后用 saved 提交回执，再用 next 读已发布入口。明确未写入的拒绝用 rejected，刷新后用 rebase，后续服务端仍校验被改字段旧值。断线或写入后 Cook 失败重发 save。相同源文件重复放置可独立寻址，单次保存的目标是一份源地图，重复修改同一源行会报冲突。
- index 返回编辑层级文件 URL，`editor_map_index` 校验版本并解码。hierarchy 首次返回实际 World 的快照，后续传回 since 游标。订阅通过 ECS 观察者记录插入、移除、父级变化和卸载，selected 仅读当前选择。取消订阅移除观察者。未修改公共帧顺序或相机投影。若脚本用可变借用原地改名字或顺序，调用方需在修改点接 `world_events::invalidate`。组件插入式改名已自动采集。
- D 在 `MapSession::set_cell_commit` 接收 World 槽、缓存键与完整 DecodedCell。当前普通流送和子 Level 走现有 Section 适配，局部模型表的结构安装、切图后的紧凑绑定和卸载重入仍需换接 D/E。Play 私有缓存键与源 UID 分开，路径和文件校验始终用源身份。D 还需消费 `take_residence_edits`、切换已确认的清单及归属，并在真实结构完成时回调 `EditorChanges::structural_commit`。跨卸载寻址、子树保护、重复放置的结构恢复、HLOD 和 GPU 释放在此工作树没有联测。

### F2 独立测试范围

- `map_session_two_plays_cancel_switch_and_stop` 使用临时磁盘工程和真实 ProjectServer::route。每次打开主图只发 3 个请求（Cook、入口、常驻 Cell）。两次运行冻结 X=11 和 X=22，得到不同版本。分别变更运行值，暂停时按实际生命周期请求挂入子 Level，观察路径 `[2,1]`。模拟坏响应后保留旧世界，重试跳转成功，检查启动值和停止标记仍在 GameInstance。停止后编辑 World 世代、值、源文件字节、正式入口和撤销有效。额外检查旧入口字节不可确认新版本，重挂后保存、新行删除和跨保存撤销再改名可以重开。
- 同源 Play 与 Release 比对 manifest 和所有对象哈希。共同运行时入口 `start_play_session_world_manifest` 对照常驻 ID、一次模拟帧后请求的 UID、类型、优先级和必要标记、GameInstance 和切图目标。未对照实际发布包的网络或渲染路线，未测远程玩法模块、真实页面、前端交互和编辑器窗口。
- `subscribe_delta_gap_and_unsubscribe` 在实际 ECS 上验证首次快照、创建、改名、换父、选择、销毁、缺序、空轮询及取消订阅。选择由调用方持有，切回编辑 World 后可继续按原路径解析。

- 最终串行验证沿用 F1 的环境和三包测试命令。CLI 42、编辑器 28、运行时 391，共 461 项通过，3 项默认忽略，0 失败。冲突用例通过实际修改临时工程 cameras.json 并刷新服务索引使冻结请求返回 409，随后拒收旧请求、保留历史、更新基准并重试成功。原生编辑器 `cargo check --release --locked -p falx-editor --features native-editor --all-targets --quiet` 和 Web 编辑器 `cargo check --release --locked -p falx-editor --target wasm32-unknown-unknown --quiet` 均通过。运行时对比和路由证据只代表以上独立范围。
