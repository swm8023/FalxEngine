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
- Modify: `engine/runtime/scene/streaming/section_box.rs`（复用 sync_groups 的既有分组遍历与组意图）
- Modify: `engine/runtime/scene/scene.rs`、`engine/runtime/scene/streaming/streaming.rs`、`engine/runtime/scene/streaming/level_tests.rs`
- Modify: `engine/runtime/fileloader/mount.rs`、`engine/runtime/scene/streaming/cell_install.rs`（带版本的回执和 CPU 就绪通知）
- Create: `engine/runtime/scene/streaming/detached.rs`
- Test/Verify: `cargo test --release --locked -p falx-runtime --lib`

**Acceptance:** 对象离开源区、父 Level 退出重入或旧回执抵达时，游离子树不丢失、不重复、旧代理不重复显示。

- [x] **Step 1:** 将子树从 A 拖到未加载的 B，反复离开、返回 A 和父 Level，覆盖删除、重挂、撤销和保存期间再改动。
- [x] **Step 2:** 实现按稳定身份接管、跳过重装、删除标记、原归属恢复和版本确认后归回的结构命令。保护局部姿态、资源持有、选择和有效的分组覆盖。
- [x] **Step 3:** 仅触及变化的子树、成员集合与相关 HLOD。通过可查询结果向 F 返回身份、归属及未确认版本。
- [x] **Step 4:** 运行 `cargo test --release --locked -p falx-runtime --lib`。比较每个提交点的 Entity、父级和映射、资源引用与原址代理。验证机位移动、松手和计时均不归回。
- [x] **Step 5:** 通过后更新本计划的进度和证据，按 D2 负责的文件执行 git-workflow checkpoint。

RED 运行 `cargo test --release --locked -p falx-runtime --lib residence_moves`，同帧提交游离并离开父 Level 后，选择句柄由 Some(33v0) 变为 None。

结构系统在 `begin_streaming_frame` 第一行按序消费命令。`World::take_residence_receipts()` 输出真实执行的地址、序号、原 UID、当前实例、归属、未确认序号和错误。`World::pending_residence_change` 可按地址查询。两项 `residence_` 实帧测试通过。

### 实测

- `cargo test --release --locked -p falx-runtime --lib --quiet -- --nocapture` 最终 377 通过，1 默认忽略。通过本工作树临时目录内的本地 .fpak、PakMount、MultiMountLoader 和 MapFile 读取 v6。加载半径 124 m，激活半径 100 m。距包围盒 117 m 已装入，玩法活动检查为假，进入后原 Entity 激活。分区 Level 编辑后同帧退出，子对象 x 保持 1006，回到原区时两个文件行均跳过。v6 根地图中的模型游离跨挂卸仍持有一份描述，恢复原句柄。删除、局部恢复、重挂后父级卸载、保存到未挂载目标、删除确认与旧回执通过。
- 清除四个构建目录覆盖变量后执行 `cargo test --release --locked -p falx-runtime --test city_roam -- --test-threads=1`，默认 4 通过，9 忽略。设置 `FALX_CITY_FULL=0`、`FALX_CITY_HEAP=0`，再用同一 Cargo 前缀执行 `-- --ignored --exact city_hlod_ecs --nocapture --test-threads=1` 三轮及 `-- --ignored --exact city_hlod_progress --test-threads=1` 一轮，全通过。模拟文件、关闭渲染提取。三轮各挂载 646 次，超预算 508 / 505 / 505，推迟 540 / 534 / 535 帧，预热 17 / 11 / 12 帧，覆盖完整 1151 / 1157 / 1156 帧。活动车峰值均为 8448，静止和高速中位数分别为 7680 与 128。静止时 LOD 实访为零。边界段完整选档 202637 次，复用 1964787 次。

| 阶段 | 各轮中位数 ms | 各轮 P95 ms | 各轮最大 ms |
|---|---|---|---|
| 静止 | 0.760 / 0.477 / 0.601 | 1.524 / 0.672 / 0.763 | 6.702 / 0.712 / 0.879 |
| 边界 | 2.391 / 2.428 / 2.180 | 4.709 / 4.832 / 4.853 | 6.914 / 7.650 / 7.499 |
| 高速 | 3.504 / 3.544 / 3.508 | 14.376 / 16.086 / 15.851 | 18.589 / 18.258 / 19.163 |
| 瞬移 | 2.539 / 2.521 / 2.324 | 3.813 / 4.021 / 3.588 | 28.046 / 25.653 / 30.124 |

### 超预算来源

另在 `build/verification/ecs-v2-d-world/` 内制作一次性 city_roam 测试副本，仅在 Roam::advance 统计帧耗时后采集 `state.mount_stats` 的 mounted_cells、mounted_entities、oversized_cells、prepare_us、structure_us、elapsed_us。使用 `rustc --edition 2024 --test -C opt-level=3 -C embed-bitcode=yes -C lto=fat` 链接本树 Cargo Release 的 falx_runtime 与 serde_json，按上述 city_hlod_ecs 参数运行。此轮有挂载的 554 帧共提交 646 个文件。505 次超限全部是独占一帧的 384 行文件（每街区 256 栋楼和 128 辆车），超过 256 行软限。超限次数不能直接解释为超出 2 ms 的次数。

| 有挂载的帧 | 帧数 | 准备 µs 中位 / P95 / 最大 | 结构提交 µs 中位 / P95 / 最大 | 整体挂载 µs 中位 / P95 / 最大 |
|---|---:|---|---|---|
| 单个 384 行文件 | 505 | 752 / 993 / 2040 | 436 / 523 / 656 | 1178 / 1471 / 2646 |
| 高速 | 103 | 837 / 1069 / 1276 | 441 / 519 / 573 | 1292 / 1530 / 1792 |
| 瞬移 | 66 | 765 / 921 / 1072 | 408 / 475 / 496 | 1168 / 1373 / 1456 |

准备计入记录投影及所需校验，结构提交计入创建、关系、模型及索引安装。整体挂载另含 Level 控制与组建立等成本，均不含磁盘 IO。保持整 Cell 原子性。高速和瞬移慢帧仍存在，尚未归因于某一系统，需 H 在同负载下复测整帧、真实地图和 GPU。

### 接口与联测边界

- 文件端可用 `CookedAssetSource::load_map` 和 `load_map_cell`，或给已有字节调用 `MapFile::decode` 和 `decode_cell`。保留同一个 MapFile 作为本轮读请求的目录。常驻单元和子 Cell 均校验目录哈希、归属和用途，非零 Cell 另核对行数。根世界用 `World::from_map` 构建，嵌套入口用 `DeliverMap(world_id, instance_id, MapDelivery::Entry(root))`，其他文件用 `Cell`。替换子入口时 `Replace` 必须带上仍在使用的旧目录对象。CPU 驱逐由持有目录的宿主转发 `Evict`。当前 CPU 字节取文件长度，未计解码后的实际堆占用。
- 已走现有 Schedule 的 `begin_streaming_frame → evaluate_levels → commit_levels → evaluate_cells → commit_cells`。D 只在首个系统消费一次编辑命令。F 在帧后取执行回执，保存目标须来自已确认的 Cook。撤销字段值由编辑事务恢复，D 处理结构归属。游离保留当前姿态，重挂时无法无损转换为 TRS 的输入会返回错误。
- 仍需集成切换应用层 `Source::Partition`、切图、Native `EntryWorld` 和编辑器/Web 的通用 `CookedAsset` 接收端到上述专用读取和交付接口。未改通用兼容解码。E 联测实际几何、材质绑定与 GPU 回收，F 联测真实差量保存、替换地图版本和撤销记录。根地图新版本需重建入口并由集成协调切换。未在本专项执行编辑器、Web、Android 或 GPU 实测。
