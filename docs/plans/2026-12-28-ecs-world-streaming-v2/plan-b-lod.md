# ECS 世界流送 2.0 · B 独立选档系统与动态规则表 Implementation Plan

> **For agentic workers:** REQUIRED SKILL: Use implement to execute this plan task-by-task. Respect the handed-off git_state: inherit prepared, otherwise prepare; use git-workflow for checkpoint/finalize. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** 让高频选档只访问紧凑空间输入、规则及变化状态，证明复用窗口与完整判断等价。
**Scope Source:** `docs/scope/2026-12-28-ecs-world-streaming-v2.md`（B1、B2）
**Architecture:** 按计算内容共享连续规则。安装或改动时更新消费者索引和世代。帧内先检查变化与有效窗口，仅在必要时访问规则并输出意图。
**Tech Stack:** Rust、ECS Schedule、距离平方与投影计算、Release 对照实验
**Verification:** `cargo test --release --locked -p falx-runtime --lib`。仅复用当前工作树根目录的 target/，附各任务的专项证据。

---

### Task 1: B1 规则注册、替换与释放

**Files:**
- Read: `engine/runtime/scene/components/streaming.rs`（沿用 Lod 校验，动态输入放入运行时独立组件）
- Modify: `engine/runtime/scene/streaming/lod_cut.rs`
- Modify: `engine/runtime/scene/streaming/lod_cut/selection.rs`
- Create: `engine/runtime/scene/streaming/lod_cut/rules.rs`
- Test/Verify: `cargo test --release --locked -p falx-runtime --lib`

**Acceptance:** 两个不同模型能共用同一规则。重导入、覆盖和撤销只影响相关使用者，旧世代回执无法指向复用槽。

- [x] **Step 1:** 用两种 Mesh、两 Cell、游离实例和异步消费者写规则去重、无效输入、共享默认修改、撤销与回收复用的失败用例。
- [x] **Step 2:** 以现有 Lod 和有效实例参数为输入，生成纯数值的连续阈值、紧凑 rule_index 和必要的代际检查。去重键排除模型、材质及 Cell 标识。
- [x] **Step 3:** 在 Schedule 安全点更新受影响使用者和窗口，处理预热、替换与卸载。保留旧有效规则直到替换成功且旧持有释放，无每帧 UID 查询。
- [x] **Step 4:** 运行 `cargo test --release --locked -p falx-runtime --lib`。核查共享数、失效范围、过期拒绝、内联大小与共享表开销。用 30、80、160 米和 300 米上限检查倍率只影响选档。
- [x] **Step 5:** 通过后更新本计划的进度和证据，按 B1 负责的文件执行 git-workflow checkpoint。

#### B1 本地证据

- 基线 `0a08b21b56af832247b82d769451538a06789e59`，B1 已在切换前使用 `E:/_Code/FalxEngine-KS/target/` 验证（仅历史记录）。先运行 `cargo test --release --locked -p falx-runtime --lib two_cells_defaults_override_and_retirement` 确认缺失规则接口，接入后专项通过。再跑 `cargo test --release --locked -p falx-runtime --lib -- --nocapture`，364 通过，0 失败。
- 真实独立 World Schedule 使用两个 SectionMembership、两套四档不同几何、三个实体。重复挂载不增持，移除一个成员标记模拟游离。30/80/160/300 米、倍率 1/2 时 120 米目标 2/1，300 米仍有目标，下一浮点值退出。两模型初始共用 1 槽 3 引用，稳定后改一个实例只选 1 行。改默认跳过覆盖者，撤销不复活旧回执。无效更新保留旧值。卸载后异步持有剩 1，释放后复用原槽并换代，迟到持有和重复释放被拒。
- Windows x64 运行 `rule_layout` 得到字节数。EffectiveLod 16（含 slot + generation 共 8），Band 12，LodRule 24，Slot 40，表头 240，User 32，Source 72，RuleReceipt 32，RuleEdit 48。四档共享连续数据 48 B 加 Arc 计数，额外有查重表、按实体的 User 表、按模型的成员集合、延迟持有表、空槽及命令队列的容量与哈希桶开销，未测分配器实际占用。兼容 Lod 88、LodCutNode 136、此步 LodWindow 12。保留原组件和实际档位写入路径，未做 A/C 格式迁移。
- 接入时初始化 `LodRuleTable`，将 `rules::apply_lod_rules` 排在挂卸之后、`select_lod` 之前。按共享默认身份分配 World 局部 source，Cell 本地序号先映射，按实体排队 Mount。独立入口已接，应用帧 `application/world_frame.rs` 和 `scene/scene.rs` 的默认装配仍用旧路径。真实 Cook 解码、跨文件重映射、编辑归回和 E 的异步回执联测由集成接续。仅修改本计划与 lod_cut 自有代码，保留原 Lod 源结构。

B1 checkpoint `5136adb327bb0d935403078b7b22f3c0e274eab0`。

### Task 2: B2 窗口与完整选档的逐帧对照

**Files:**
- Modify: `engine/runtime/scene/streaming/lod_cut.rs`、`engine/runtime/scene/streaming/lod_cut/rules.rs`
- Modify: `engine/runtime/scene/streaming/lod_cut/filter.rs`
- Modify: `engine/runtime/scene/streaming/lod_cut/selection.rs`
- Modify: `engine/runtime/scene/streaming/groups.rs`
- Create: `engine/runtime/scene/streaming/lod_cut/rule_tests.rs`
- Test/Verify: `cargo test --release --locked -p falx-runtime --lib`

**Acceptance:** 临界点、折返、多视图、预取和 HLOD 结果逐帧等价。输出目标、预取及代理意图，实际档位由成功绑定决定。

- [x] **Step 1:** 实现独立的全计算参照。覆盖距离临界点内外、屏占比投影变化、滞回、预取、最大距离、静止改规则、数据层与 HLOD 交接。
- [x] **Step 2:** 在空间或规则变化时精确失效。先试窗口，再按需读表，不能证明窗口有效时回到完整判断。统计候选、窗口复用、规则访问、完整计算与切档。
- [x] **Step 3:** 新增可单独运行的 Release 对照实验。固定种子，扫 1 万、10 万、100 万候选和不同规则分布、运动比例，对照内联、索引、窗口、分组和可用的 SIMD。
- [x] **Step 4:** 运行 `cargo test --release --locked -p falx-runtime --lib`。验证所有变体的结果序列，记录运行命令、各档规模耗时和访问量。实测缓存计数单列，缺少计数器或硬件时说明未测。
- [x] **Step 5:** 通过后更新本计划的进度和证据，按 B2 负责的文件执行 git-workflow checkpoint。

#### B2 复现条件

仅复用当前工作树根目录的 target/。实际目录为 `E:/_Code/FalxEngine-KS/.worktree/ecs-world-streaming-v2-b-lod/target/release`。中断了尚在等旧输出锁的那次 B2 调用，本地重新执行。工作目录为该工作树根目录，每次运行前清除下列环境覆盖。

```powershell
$env:CARGO_TARGET_DIR=$null
$env:CARGO_BUILD_TARGET_DIR=$null
$env:CARGO_BUILD_BUILD_DIR=$null
$env:FALX_TEST_TARGET_DIR=$null
cargo test --release --locked -p falx-runtime --lib -- --nocapture
cargo test --release --locked -p falx-runtime --lib -- --ignored --exact scene::streaming::lod_cut::rule_tests::compare_rules --nocapture --test-threads=1
```

- 首跑 `rule_tests` 确认缺失 hit、record_rule、intent、prefetch、lod_rule_reads 等接口。接入后库测试 368 通过、0 失败、1 项单独运行。`compare_rules` 另跑三轮，15 组 × 5 变体 × 6 帧逐行匹配，三轮计数相同。Windows x64，SSE2 开启，Vec4 对齐 16 B。完整 LodWindow 16 B，其中距离区间 8 B，其余为预取、范围、强制入口与门控状态。目标与实际档保留在 LodCutNode，未独立压缩为 4 B LodState。
- 独立参照用线性数值比较，覆盖距离和屏占比、进入/退出/预取阈值及其前后浮点值、折返、不同实际档和强制入口。距离按 `(d / scale)²` 选档，上限仍按实际距离单独判断。屏幕沿用基线的投影和滞回，不用实例距离倍率。屏幕和代理不复用窗口。组意图在两种指标下覆盖子项未齐、展开、退出等号、等待代理、手动固定和图层撤销。
- 模拟实验仅计数值选档，种子 `0x12ab34cd`。每个分布固定四档，前 3 个阈值随规则号每次加 0.25 米。初始距离在 [0,370) 米。预热 1 帧，运动集合依次移动 +1、−2、+8、+50、−50 米并取绝对值。每帧旋转测试顺序，使用上一帧参照目标模拟已提交档，逐行检查目标与预取。同机执行 3 轮，每轮取 5 个不同运动帧的中位毫秒，再按列取三轮中位数。建组列为 3 次一次性耗时的中位毫秒。变化集合预先给定，未计 ECS 扫描、输入生成、Cook、IO、绑定或渲染。结果不代表整帧性能。
- 5 帧中，内联、索引、分组、SIMD 各完整选档 5N 次，规则表访问分别为 0、5N、5K、5N 次。内联每行存 4 × 12 B。分组预先按规则号建行号列表。SIMD 用 glam Vec4 同时比较 4 档进入阈值，滞回和预取仍标量计算。窗口列包含变化集合筛选的收益，访问量按 5 帧累计，完整判断次数等于实际查表次数。切档只计前后均有目标的变化。硬件缓存命中率未测，实验没有采集硬件性能计数器。

| N | K / 分布 | 移动 | 内联 | 索引 | 变化+窗口 | 分组 | SIMD | 建组 | 访问行 | 复用 | 查表 | 切档 |
|---:|:---|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| 10000 | 1 连续 | 100% | 0.1617 | 0.1610 | 0.1488 | 0.1571 | 0.1505 | 0.0627 | 50000 | 32907 | 17093 | 6051 |
| 10000 | 64 连续 | 100% | 0.1578 | 0.1740 | 0.1667 | 0.1677 | 0.1510 | 0.0717 | 50000 | 32404 | 17596 | 6379 |
| 10000 | 64 随机 | 100% | 0.1541 | 0.1598 | 0.1505 | 0.1865 | 0.1515 | 0.1078 | 50000 | 32423 | 17577 | 6455 |
| 10000 | 64 随机 | 10% | 0.1580 | 0.1674 | 0.0454 | 0.1844 | 0.1500 | 0.0981 | 5000 | 3239 | 1761 | 648 |
| 10000 | 64 随机 | 1% | 0.1545 | 0.1539 | 0.0049 | 0.1798 | 0.1496 | 0.0982 | 500 | 319 | 181 | 55 |
| 100000 | 1 连续 | 100% | 2.2239 | 2.0983 | 1.7292 | 1.7620 | 1.7564 | 0.9683 | 500000 | 329973 | 170027 | 61092 |
| 100000 | 64 连续 | 100% | 1.8422 | 1.7591 | 2.3735 | 1.6487 | 2.0706 | 0.4865 | 500000 | 324304 | 175696 | 64778 |
| 100000 | 64 随机 | 100% | 1.7043 | 1.6634 | 2.6338 | 3.0822 | 1.7545 | 0.5045 | 500000 | 324535 | 175465 | 64529 |
| 100000 | 64 随机 | 10% | 1.5740 | 1.5848 | 0.4000 | 2.1784 | 1.5300 | 0.5704 | 50000 | 32441 | 17559 | 6545 |
| 100000 | 64 随机 | 1% | 1.6184 | 1.6293 | 0.0717 | 2.1750 | 1.5515 | 0.7734 | 5000 | 3299 | 1701 | 593 |
| 1000000 | 1 连续 | 100% | 21.6864 | 19.6436 | 17.5095 | 22.0043 | 18.8699 | 5.8815 | 5000000 | 3297321 | 1702679 | 613750 |
| 1000000 | 64 连续 | 100% | 22.7352 | 21.6946 | 21.3122 | 21.0913 | 21.8195 | 3.3597 | 5000000 | 3240754 | 1759246 | 650677 |
| 1000000 | 64 随机 | 100% | 21.4321 | 26.1474 | 21.7022 | 65.2985 | 20.0762 | 5.9782 | 5000000 | 3241083 | 1758917 | 650585 |
| 1000000 | 64 随机 | 10% | 17.0547 | 17.0250 | 4.4560 | 51.6874 | 16.2281 | 9.0382 | 500000 | 324033 | 175967 | 65627 |
| 1000000 | 64 随机 | 1% | 18.5145 | 17.7286 | 0.7715 | 50.7964 | 18.1499 | 5.8753 | 50000 | 32359 | 17641 | 6507 |

#### 观察与移交

- 百万行 64 种随机规则、1% 运动时，每轮 5 帧访问 50,000 行，复用 32,359 次，查表 17,641 次。窗口路径三轮中位耗时分别 0.7715、2.3795、0.7481 ms。全量移动时需检查所有窗口，10 万随机规则样本中窗口路径慢于直接索引。百万行随机分组远慢于连续分组，分组后行号访问次序不同。并行构建期间未隔离 CPU，波动与缓存影响未定量归因。保留标量索引加窗口，分组与 SIMD 仅用于实验。
- 新增 `lod_cut::rules::{LodRule, LodRuleTable, EffectiveLod, RuleEdit, RuleReceipt, RuleIndex, apply_lod_rules}`。用 `LodRule::from_lod(&Lod)` 或 `LodRule::new(metric, entry, hysteresis, preload, &[f32])` 投影。每档 1 项，包括末档预取边界。非空、最多 256 档，距离非递减、屏占比非递增，平方不可正常表示的非零距离拒绝。Mount 安装生效上限、倍率与模型默认，Parameters 更新上限和倍率，SetDefault 重导入同档数规则，Override 的 None 恢复继承。换档数需由集成同时换几何并重新挂载。通过 `queue` 按顺序提交，用 `errors()` 读上次失败命令。延迟消费者在替换前排入 Hold 并确认生效，回执用 `accepts` 核对 World、Entity、使用者版本和规则世代，最后配对 Release。卸载通过移除 LodCutNode 或销毁实体触发。
- `EffectiveLod` 使用独立变化标记，避免规则编辑重建组成员。应用复用共同 `select_lod`、`mesh_demand` 和绑定提交，未注册节点仍走旧内联判断。目标读 `LodCutNode.target_lod`，预取读 `LodWindow::prefetch()`，组意图读 `GroupResidencyState::intent(value)`，实际档由原提交阶段写入。分离统计见 BindingStats 的 lod_scanned、lod_visited、lod_reused、lod_rule_reads、lod_selected、lod_switches。
- 本次仅验证多来源、活动相机投影变化与多渲染层门控。未测多相机各自不同投影同时选档、真实 Cell 文件及版本重挂、E 的 GPU 异步交接、城市路线、编辑器和其他平台。公共 Schedule 注册、源模型与文件局部表接入及 wiki 留给集成。B2 checkpoint 可用 `git log -1 --format="%H %s" -- engine/runtime/scene/streaming/lod_cut/rule_tests.rs` 查询。
