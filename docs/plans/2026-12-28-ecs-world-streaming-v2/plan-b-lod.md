# ECS 世界流送 2.0 · B 独立选档系统与动态规则表 Implementation Plan

> **For agentic workers:** REQUIRED SKILL: Use implement to execute this plan task-by-task. Respect the handed-off git_state: inherit prepared, otherwise prepare; use git-workflow for checkpoint/finalize. Steps use checkbox (`- [x]`) syntax for tracking.

**Goal:** 让高频选档只访问紧凑空间输入、规则及变化状态，证明复用窗口与完整判断等价。
**Scope Source:** `docs/scope/2026-12-28-ecs-world-streaming-v2.md`（B1、B2）
**Architecture:** 按计算内容共享连续规则。安装或改动时更新消费者索引和世代。帧内先检查变化与有效窗口，仅在必要时访问规则并输出意图。
**Tech Stack:** Rust、ECS Schedule、距离平方与投影计算、Release 对照实验
**Verification:** `cargo test --release --locked -p falx-runtime --lib`。按[集成约定](README.md)复用仓库根 target，附各任务的专项证据。

---

### Task 1: B1 规则注册、替换与释放

**Files:**
- Modify: `engine/runtime/scene/components/streaming.rs`
- Modify: `engine/runtime/scene/streaming/lod_cut.rs`
- Modify: `engine/runtime/scene/streaming/lod_cut/selection.rs`
- Create: `engine/runtime/scene/streaming/lod_cut/rules.rs`
- Test/Verify: `cargo test --release --locked -p falx-runtime --lib`

**Acceptance:** 两个不同模型能共用同一规则。重导入、覆盖和撤销只影响相关使用者，旧世代回执无法指向复用槽。

- [x] **Step 1:** 用两种 Mesh、两 Cell、游离实例和异步消费者写规则去重、无效输入、共享默认修改、撤销与回收复用的失败用例。
- [x] **Step 2:** 以现有 Lod 和有效实例参数为输入，生成纯数值的连续阈值、紧凑 rule_index 和必要的代际检查。去重键排除模型、材质及 Cell 标识。
- [x] **Step 3:** 在 Schedule 安全点更新受影响使用者和窗口，处理预热、替换与卸载。保留旧有效规则直到替换成功且旧持有释放，无每帧 UID 查询。
- [x] **Step 4:** 运行 `cargo test --release --locked -p falx-runtime --lib`。核查共享数、失效范围、过期拒绝、内联大小与共享表开销。用 30、80、160 米和 300 米上限检查倍率只影响选档。
- [ ] **Step 5:** 通过后更新本计划的进度和证据，按 B1 负责的文件执行 git-workflow checkpoint。

#### B1 本地证据

- 基线 `0a08b21b56af832247b82d769451538a06789e59`，本工作树 PowerShell 每次先设 `$env:CARGO_TARGET_DIR='E:/_Code/FalxEngine-KS/target'`。先运行 `cargo test --release --locked -p falx-runtime --lib two_cells_defaults_override_and_retirement` 确认缺失规则接口，接入后专项通过。再跑 `cargo test --release --locked -p falx-runtime --lib -- --nocapture`，364 通过，0 失败。
- 真实独立 World Schedule 使用两个 SectionMembership、两套四档不同几何、三个实体。重复挂载不增持，移除一个成员标记模拟游离。30/80/160/300 米、倍率 1/2 时 120 米目标 2/1，300 米仍有目标，下一浮点值退出。两模型初始共用 1 槽 3 引用，稳定后改一个实例只选 1 行。改默认跳过覆盖者，撤销不复活旧回执。无效更新保留旧值。卸载后异步持有剩 1，释放后复用原槽并换代，迟到持有和重复释放被拒。
- Windows x64 运行 `rule_layout` 得到字节数。EffectiveLod 16（含 slot + generation 共 8），Band 12，LodRule 24，Slot 40，表头 240，User 32，Source 72，RuleReceipt 32，RuleEdit 48。四档共享连续数据 48 B 加 Arc 计数，额外有查重表、按实体的 User 表、按模型的成员集合、延迟持有表、空槽及命令队列的容量与哈希桶开销，未测分配器实际占用。兼容 Lod 88、LodCutNode 136、此步 LodWindow 12。保留原组件和实际档位写入路径，未做 A/C 格式迁移。
- 接入时初始化 `LodRuleTable`，将 `rules::apply_lod_rules` 排在挂卸之后、`select_lod` 之前。按共享默认身份分配 World 局部 source，Cell 本地序号先映射，按实体排队 Mount。独立入口已接，应用帧 `application/world_frame.rs` 和 `scene/scene.rs` 的默认装配仍用旧路径。真实 Cook 解码、跨文件重映射、编辑归回和 E 的异步回执联测由集成接续。仅修改本计划与 lod_cut 自有代码，保留原 Lod 源结构。

### Task 2: B2 窗口与完整选档的逐帧对照

**Files:**
- Modify: `engine/runtime/scene/streaming/lod_cut/filter.rs`
- Modify: `engine/runtime/scene/streaming/lod_cut/selection.rs`
- Modify: `engine/runtime/scene/streaming/groups.rs`
- Create: `engine/runtime/scene/streaming/lod_cut/rule_tests.rs`
- Test/Verify: `cargo test --release --locked -p falx-runtime --lib`

**Acceptance:** 临界点、折返、多视图、预取和 HLOD 结果逐帧等价。输出目标、预取及代理意图，实际档位由成功绑定决定。

- [ ] **Step 1:** 实现独立的全计算参照。覆盖距离临界点内外、屏占比投影变化、滞回、预取、最大距离、静止改规则、数据层与 HLOD 交接。
- [ ] **Step 2:** 在空间或规则变化时精确失效。先试窗口，再按需读表，不能证明窗口有效时回到完整判断。统计候选、窗口复用、规则访问、完整计算与切档。
- [ ] **Step 3:** 新增可单独运行的 Release 对照实验。固定种子，扫 1 万、10 万、100 万候选和不同规则分布、运动比例，对照内联、索引、窗口、分组和可用的 SIMD。
- [ ] **Step 4:** 运行 `cargo test --release --locked -p falx-runtime --lib`。验证所有变体的结果序列，记录运行命令、各档规模耗时和访问量。实测缓存计数单列，缺少计数器或硬件时说明未测。
- [ ] **Step 5:** 通过后更新本计划的进度和证据，按 B2 负责的文件执行 git-workflow checkpoint。
