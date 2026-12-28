# ECS 世界流送 2.0 · D World 挂卸、游离和归回 Implementation Plan

> **For agentic workers:** REQUIRED SKILL: Use implement to execute this plan task-by-task. Respect the handed-off git_state: inherit prepared, otherwise prepare; use git-workflow for checkpoint/finalize. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** 让同一份文件可在不同位置装入，保证玩法只见完整提交，游离编辑可以跨 Cell 生命周期持续。
**Scope Source:** `docs/scope/2026-12-28-ecs-world-streaming-v2.md`（D1、D2）
**Architecture:** 以地图、放置路径、文件内身份定位对象，另校验 World 世代。ECS 按来源和持有者合并意图，并在安全点提交完整文件。
**Tech Stack:** Rust、ECS Schedule、实体关系、版本回执
**Verification:** `cargo test --release --locked -p falx-runtime --lib`。按[集成约定](README.md)仅复用当前工作树根目录的 `target/`，附各任务的专项证据。

---

### Task 1: D1 批量安装与多实例挂卸

**Files:**
- Modify: `engine/runtime/scene/streaming/level.rs`
- Modify: `engine/runtime/scene/streaming/section_box.rs`
- Modify: `engine/runtime/fileloader/mount.rs`
- Modify: `engine/runtime/scene/streaming/level_tests.rs`
- Create: `engine/runtime/scene/streaming/cell_install.rs`
- Test/Verify: `cargo test --release --locked -p falx-runtime --lib`

**Acceptance:** 多来源、重复放置、循环、数据层和固定均可解释。单个大 Cell 超预算仅独立提交一次，失败没有可观察的半挂载。

- [x] **Step 1:** 构造来源折返、跨 Level 瞬移、同一入口两次放置、手动加载与 Pin、动态对象和超大 Cell 的生命周期观察用例。
- [x] **Step 2:** 接收 C 的已校验数据，按 A/B 接口批量重映射，建立父子、局部变换、激活和文件映射。预热实体未激活前不运行玩法。
- [x] **Step 3:** 按帧软预算处理完整提交、回滚和卸载。区分独立动态对象与明确加入 Cell 的对象，按实际请求者释放。
- [x] **Step 4:** 运行 `cargo test --release --locked -p falx-runtime --lib`。逐帧核对玩法查询、父子矩阵、慢帧事件、动态实例、固定原因和回滚前后集合。
- [x] **Step 5:** 通过后更新本计划的进度和证据，按 D1 负责的文件执行 git-workflow checkpoint。

专项增补 `engine/runtime/scene/scene.rs`、`engine/runtime/scene/streaming/streaming.rs`。复用 `level_tests` 的多来源、循环、层、固定、动态成员、预算与无效末行用例，增加 v6 挂载源往返与双放置。

RED 通过 `cargo test --release --locked -p falx-runtime --lib v6_level` 复现旧通路缺失 CompactMeshRenderer。`CookedAssetSource` 专用读取把入口和完整解码单元交给 `DeliverMap`，接入现有两段结构系统。分开记录准备和结构提交微秒数。

GREEN 运行 `cargo test --release --locked -p falx-runtime --lib --quiet -- --nocapture`，375 通过，1 默认忽略。385 行验证和投影 357 µs，结构提交 215 µs（单次内存样本）。v6 双放置 x 为 507 与 -493，共享描述引用 2 → 1 → 0。冲突模型在基础行创建后失败，行数及独立加入的动态对象不变，解除冲突重试成功。预算 3 行时 5 行的文件独占一帧并记录一次超限。预热按 active_cells 和 LevelActivity 校验，实际玩法模块、宿主启动和城市渲染由集成和 H 联测。

### Task 2: D2 保留游离对象和子树

**Files:**
- Modify: `engine/runtime/scene/streaming/level.rs`
- Modify: `engine/runtime/scene/hierarchy.rs`
- Modify: `engine/runtime/scene/streaming/groups.rs`
- Create: `engine/runtime/scene/streaming/detached.rs`
- Test/Verify: `cargo test --release --locked -p falx-runtime --lib`

**Acceptance:** 对象离开源区、父 Level 退出重入或旧回执抵达时，游离子树不丢失、不重复、旧代理不重复显示。

- [ ] **Step 1:** 将子树从 A 拖到未加载的 B，反复离开、返回 A 和父 Level，覆盖删除、重挂、撤销和保存期间再改动。
- [ ] **Step 2:** 实现按稳定身份接管、跳过重装、删除标记、原归属恢复和版本确认后归回的结构命令。保护局部姿态、资源持有、选择和有效的分组覆盖。
- [ ] **Step 3:** 仅触及变化的子树、成员集合与相关 HLOD。通过可查询结果向 F 返回身份、归属及未确认版本。
- [ ] **Step 4:** 运行 `cargo test --release --locked -p falx-runtime --lib`。比较每个提交点的 Entity、父级和映射、资源引用与原址代理。验证机位移动、松手和计时均不归回。
- [ ] **Step 5:** 通过后更新本计划的进度和证据，按 D2 负责的文件执行 git-workflow checkpoint。
