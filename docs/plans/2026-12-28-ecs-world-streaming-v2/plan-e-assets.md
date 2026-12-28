# ECS 世界流送 2.0 · E 资源需求、绑定和回收 Implementation Plan

> **For agentic workers:** REQUIRED SKILL: Use implement to execute this plan task-by-task. Respect the handed-off git_state: inherit prepared, otherwise prepare; use git-workflow for checkpoint/finalize. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** 按实际依赖共享请求，将就绪的绑定一次切入，定位驻留开销并回收不再持有的资源。
**Scope Source:** `docs/scope/2026-12-28-ecs-world-streaming-v2.md`（E1、E2）
**Architecture:** 准备系统根据有效变化发出请求。调度器按消费者维护租约与完成阶段，绑定与提取共用一份已提交组合。
**Tech Stack:** Rust、ECS、资源生命周期、CPU 与 GPU 回执
**Verification:** `cargo test --release --locked -p falx-runtime --lib --features pc-vulkan`。按[集成约定](README.md)仅复用当前工作树根目录的 `target/`，附各任务的专项证据。

---

### Task 1: E1 按需请求和原子切换

**Files:**
- Create: `engine/runtime/scene/streaming/lod_cut/compact_tests.rs`
- Modify: `engine/runtime/scene/streaming/lod_cut.rs`、`engine/runtime/scene/streaming/lod_cut/selection.rs`、`engine/runtime/scene/streaming/lod_cut/rules.rs`
- Test/Verify: `engine/runtime/scene/streaming/demand.rs`
- Test/Verify: `engine/runtime/scene/streaming/dependency.rs`
- Modify: `engine/runtime/scene/streaming/lod_cut/binding.rs`
- Modify: `engine/runtime/scene/streaming/lod_cut/commit.rs`
- Modify: `engine/runtime/render/sync.rs`
- Test/Verify: `cargo test --release --locked -p falx-runtime --lib --features pc-vulkan`

**Acceptance:** 静止视角下异步完成仍会触发绑定。切换期间保持旧表现，HLOD 交接无空洞或重叠，稳定帧没有重复申请或上传。

- [x] **Step 1:** 构造换装、Soft 查询、Hard 安装、预取、隐藏骨骼采样、UI 打开、热更新、迟到完成和重试的请求序列。
- [x] **Step 2:** 以 B 的目标和预取、A 的实际槽及 D 的激活为输入。按需解析每个依赖，按消费者合并，发现子依赖先登记再结束上游。
- [x] **Step 3:** 分离准备和提交。仅在必要阶段就绪时切换实际档位和 HLOD 组合，首次缺资源时保留可识别状态。取消和失败应有终态。
- [x] **Step 4:** 运行 `cargo test --release --locked -p falx-runtime --lib --features pc-vulkan`。检查网络与 GPU 事件、绑定来源、显式等待、重试次数和每帧有效组合。
- [x] **Step 5:** 通过后更新本计划的进度和证据，按 E1 负责的文件执行 git-workflow checkpoint。

基线库测试 374 通过、1 忽略。复用现有 Hard、隐藏采样、UI、等待组与 CPU/GPU 就绪测试。新增紧凑实例测试从编码、解码和安装走到绑定与提取，覆盖选档、预取、只读查询、材质切换和重试。

紧凑安装的四条用例在改动前均失败（单档没有几何租约，双 Cell 实际档为空，HLOD 和换装没有可用组合）。沿用原来的变化列、资源版本日志、弱缓存和按消费者持有。紧凑路径按描述取得几何，在材料准备时解析实际段。显式空例外使用内置回退材质，阻止绘制队列再次继承几何默认。原有组窗口判定未改。

验证通过 379 项、忽略 1 项。120 米倍率 1、2 分别提交 G2 [paint] 与 G1 [frost, paint]，G0 到达前保留两份旧绑定，切入后重复段复用同一租约。稳定帧访问、变化、依赖重建、申请和提交均为 0。纹理上传失败后显式重试一次，成功后停发。入口档仅作为普通预取时维持低优先级。单档提取保留反射面，移除后发送 RemoveMesh。验证的是生命周期动作及模拟 GPU 事件，实际网络、显卡和编辑器联测由集成和 H 执行。

### Task 2: E2 离城、重入与回收

**Files:**
- Create: `engine/runtime/tests/asset_release.rs`
- Modify: `engine/runtime/residency/residency.rs`、`engine/runtime/residency/types.rs`、`engine/runtime/render/resource/resource.rs`、`engine/runtime/scene/streaming/lod_cut/compact_tests.rs`
- Test/Verify: `engine/runtime/residency/eviction.rs`
- Test/Verify: `engine/runtime/residency/budget.rs`
- Test/Verify: `engine/runtime/scene/streaming/lod_cut/removal.rs`
- Modify: `engine/runtime/scene/assets.rs`
- Test/Verify: `cargo test --release --locked -p falx-runtime --lib --features pc-vulkan`

**Acceptance:** 最后持有退出并超过宽限期后净存量可解释，进出城和停止 Play 后无无界增长。

- [x] **Step 1:** 对照历史离城后约 1.66 GiB 跟踪堆，按消费者、描述表、资源、缓存、容器容量、分配器和延迟 GPU 回执划分记账。
- [x] **Step 2:** 处理最后持有退出、未完成请求取消和预算回收，保留共享消费者，拒绝跨世代回执。
- [x] **Step 3:** 按轮次采集边界时刻与宽限期后存量，区分已释放逻辑对象、可复用容量和进程驻留。
- [x] **Step 4:** 运行 `cargo test --release --locked -p falx-runtime --lib --features pc-vulkan`。运行离城、折返、重复 Play 及迟到回执回归，报告净变化、未归属字节和原因。
- [x] **Step 5:** 通过后更新本计划的进度和证据，按 E2 负责的文件执行 git-workflow checkpoint。

在 E1 提交 `3c9a7f4` 上运行独立的 `asset_release` 测试。沿用 H 的虚拟文件、原始百万建筑路线和逐帧覆盖校验，禁用提取，模拟 CPU 和 GPU 各延迟一帧。第 1 轮离城跟踪堆 1,782,761,128 B，4,325 实体和 256 份租约，17,459 项等待回收。等待 2,184 帧排空后，538 份空闲 Cell 的测试引用全部成为唯一强引用，逐批释放实测 1,451,411,476 B，旧估算仅 49,912,320 B。单独的迟到回执测试失败，旧上传完成使重入的排队读取提前就绪。

预算按每份新装入的 Cell 统计行、键、字符串和嵌套数组容量，按非空小对象一片含 11 个槽的 BTreeMap 叶节点估算映射开销。该数用于驱动现有的预算和宽限期队列。最后的固定请求退出时同步取消在途读取。回收时记录已退役版本，Mesh、Texture、IBL 从渲染缓存移除时回传版本，重入后旧完成、失败、移除均不得改写新状态。无 GPU 对象可回传时，仅按期限结清逻辑退役态，真实资源仍由渲染端的延迟队列管理。

### E2 验证记录

在当前工作树根目录逐进程清除四个输出目录变量。独立回收测试复用原虚拟城市生成器和覆盖断言，不修改 H 的基准。所有数字为这台 Windows 主机的观测值。

```powershell
$env:CARGO_TARGET_DIR=$null
$env:CARGO_BUILD_TARGET_DIR=$null
$env:CARGO_BUILD_BUILD_DIR=$null
$env:FALX_TEST_TARGET_DIR=$null
cargo test --release --locked -p falx-runtime --features pc-vulkan --lib --test asset_release --test city_roam --no-fail-fast --quiet
cargo test --release --locked -p falx-runtime --features pc-vulkan --test asset_release -- --ignored --exact city_release --nocapture --test-threads=1
cargo test --release --locked -p falx-runtime --features pc-vulkan --lib repeated_play_stop -- --nocapture --test-threads=1
cargo test --release --locked -p falx-runtime --features pc-vulkan --test city_roam -- --ignored --exact city_hlod_ecs city_hlod_progress --nocapture --test-threads=1
cargo test --release --locked -p falx-runtime --features pc-vulkan --test city_roam -- --ignored --exact city_hlod_roam --nocapture --test-threads=1
```

合并测试通过 380 个库测试、2 个回收回归和 4 个城市默认测试，默认忽略 11 个。另跑的四个忽略项均通过。旧版回执在重新排队时被拒绝，旧失败和移除不干扰版本 3，最后固定退出只取消一次。渲染缓存测试验证第 10 帧移除的两个对象在第 12 帧仍持有，至第 13 帧释放并清零退役字节。

| 轮次 | 完整覆盖帧 | 离城跟踪堆 B | 宽限及队列排空后 B | 相对上一轮 B |
|---|---:|---:|---:|---:|
| 1 | 1157 | 1,744,775,099 | 97,472,195 | — |
| 2 | 1168 | 1,745,037,331 | 97,735,451 | +263,256 |
| 3 | 1168 | 1,745,040,315 | 97,736,387 | +936 |

- 三轮均保持 64 个远景、4,325 实体、256 份活动租约和 19,641 个生命周期条目。离城瞬间仍有 16,668 个待回收项，528 份空闲 Cell 实测 1,422,632,072 B，估算 1,422,669,576 B。以测试持有的 Arc 隔离文件分配，确认最后只剩测试引用再释放计量。此方法延后了文件的实际析构，不用于测逐帧内存峰值或耗时。默认宽限期 300 帧，每帧最多回收 8 项，经过 2,085 帧排空。预算压力仍会受每帧上限约束。
- 末轮排空时无在途、宽限和逻辑退役项，稠密组件容量 36,726,404 B（含有效列 1,381,776 B），AssetStore 估算 10,607,872 B。余量约 50,402,111 B，包含 ECS 行号、变更列、调度、租约槽、资源索引、工作缓冲及测试宿主等，未逐项拆分。停止独立运行并重置主场景后释放 85,108,814 B，租约和生命周期 CPU/GPU 字节归零，Store 留 71,104 B。释放宿主和 Application 后相对开始净增 95,884 B，含进程级初始化等，未做单项归因。跟踪的是 Rust 分配请求量。另用 Get-Process 抽样 Windows 工作集 113,586,176 至 1,999,413,248 B，采样时历史峰值 2,012,332,032 B，分配器内部碎片未单测。
- 独立 WORLD_PLAY 连续四次启动，每次 2 个紧凑实例共用 1 份描述与 1 份覆盖表，容器 1,128 B、模型堆 324 B、覆盖堆 138 B，6 份租约。直接销毁一个后不再执行需求帧，停止时剩余持有及析构队列一起释放，租约归零。城市路线用旧模型虚拟文件，紧凑模型用 v6 编解码及真实安装入口单独验证。
- 独立城市 ECS 路线预热 10 帧、完整覆盖 1,158 帧，CPU 提取路线预热 11 帧、完整覆盖 1,157 帧。车辆峰值 8,448。静止 1,606,400 个候选行次，实际访问、选档、几何扫描、任务均为 0。边界 2,167,424 行次，完整选档 202,637、窗口复用 1,964,787、切档 13,346、任务 49,838、重建 10,527、提交 24,632。独立目标资源进度核对通过。

### 联合验证边界

D 在结构提交后交给已有的 apply_lod_rules、select_lod、mesh_demand、material_demand、commit_bindings。游离时保留实体上的紧凑实例与持有，真实卸载走 World 的回收入口和 ECS 析构。仍需 D/F 联测真实文件挂卸、游离子树、保存归回与编辑器 Play。运行中按名覆盖沿用 InstanceMaterialOverrides。旧脚本的按位置赋值 GameplayContext::set_entity_material 仍直接读取 MeshRenderer，集成迁移紧凑场景调用方时需用描述中第 0 档段号映射到稳定槽，再调用 set_entity_slot_material。旧程序化路径保留。IO 票据仍需宿主在投递前校验，无版本的 Evicted 仅表示旧接口的直接失效。真实网络、物理显卡驻留、真实城市产物和跨端未测。
