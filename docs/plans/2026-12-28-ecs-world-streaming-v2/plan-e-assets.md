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
- Modify: `engine/runtime/residency/eviction.rs`
- Modify: `engine/runtime/residency/budget.rs`
- Modify: `engine/runtime/scene/streaming/lod_cut/removal.rs`
- Modify: `engine/runtime/scene/assets.rs`
- Test/Verify: `cargo test --release --locked -p falx-runtime --lib --features pc-vulkan`

**Acceptance:** 最后持有退出并超过宽限期后净存量可解释，进出城和停止 Play 后无无界增长。

- [ ] **Step 1:** 对照历史离城后约 1.66 GiB 跟踪堆，按消费者、描述表、资源、缓存、容器容量、分配器和延迟 GPU 回执划分记账。
- [ ] **Step 2:** 处理最后持有退出、未完成请求取消和预算回收，保留共享消费者，拒绝跨世代回执。
- [ ] **Step 3:** 按轮次采集边界时刻与宽限期后存量，区分已释放逻辑对象、可复用容量和进程驻留。
- [ ] **Step 4:** 运行 `cargo test --release --locked -p falx-runtime --lib --features pc-vulkan`。运行离城、折返、重复 Play 及迟到回执回归，报告净变化、未归属字节和原因。
- [ ] **Step 5:** 通过后更新本计划的进度和证据，按 E2 负责的文件执行 git-workflow checkpoint。
