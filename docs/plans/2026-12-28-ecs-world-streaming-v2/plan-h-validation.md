# ECS 世界流送 2.0 · H 城市基准与跨平台验收 Implementation Plan

> **For agentic workers:** REQUIRED SKILL: Use implement to execute this plan task-by-task. Respect the handed-off git_state: inherit prepared, otherwise prepare; use git-workflow for checkpoint/finalize. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** 以原有城市路线与真实地图核对性能、内存和行为，并明确每项测试的前提与未覆盖范围。
**Scope Source:** `docs/scope/2026-12-28-ecs-world-streaming-v2.md`（H1、H2）
**Architecture:** 分别测量模拟和真实地图输入，严格区分首帧、首次可用和完全就绪。相同输入与活动量先验 ECS，再恢复渲染并做工程回归。
**Tech Stack:** Release Rust、CPU 计时、内存跟踪、Vulkan、Web、Windows、Android
**Verification:** `cargo test --release --locked -p falx-runtime --test city_roam -- --ignored --exact city_hlod_ecs --nocapture --test-threads=1`。按[集成约定](README.md)仅复用当前工作树根目录的 `target/`，附各任务的专项证据。

---

### Task 1: H1 全量城市与内存对照

**Files:**
- Modify: `engine/runtime/tests/city_roam.rs`
- Modify: `engine/runtime/tests/city_roam/metro.rs`
- Modify: `engine/runtime/tests/city_roam/memory.rs`
- Modify: `engine/runtime/tests/city_roam/spatial.rs`
- Create: `docs/plans/2026-12-28-ecs-world-streaming-v2/city-results.md`
- Test/Verify: `cargo test --release --locked -p falx-runtime --test city_roam -- --ignored --exact city_hlod_ecs --nocapture --test-threads=1`

**Acceptance:** 保持 2048 米见方、64 个 Level、4096 个街区、1048576 栋楼、524288 辆随区车辆、四档、双层 HLOD 和原几何种类。远景就绪后逐帧无遗漏或重复。

- [ ] **Step 1:** 固定硬件、输入、路线、活动量和就绪口径。记录基线与新版本的生成、Cook、冷读、解压、挂载、绑定、首帧和就绪。
- [ ] **Step 2:** 先禁用渲染，分别跑模拟文件和真实构建，覆盖静止、连续移动、折返、瞬移、离开和回访。重复同机采样，记录每段候选、实际工作、分配和驻留。
- [ ] **Step 3:** 运行 city_hlod_roam 并恢复实际绘制检查覆盖。区分 CPU 提取与硬件呈现。采集实例、共享表、容量、GPU 延迟与释放后的存量。
- [ ] **Step 4:** 运行 `cargo test --release --locked -p falx-runtime --test city_roam -- --ignored --exact city_hlod_ecs --nocapture --test-threads=1`。报告中位数、P95、最大值、峰值和各轮差异，说明未测计数器与异常。区分模拟就绪和真实端到端就绪。
- [ ] **Step 5:** 通过后更新本计划的进度和证据，按 H1 负责的文件执行 git-workflow checkpoint。

### Task 2: H2 真实工程和目标端

**Files:**
- Modify: `engine/tools/browser.test.mjs`
- Modify: `engine/tools/host.test.mjs`
- Modify: `engine/tools/web-compression.test.mjs`
- Create: `docs/plans/2026-12-28-ecs-world-streaming-v2/workflow-results.md`
- Test/Verify: `cargo test --workspace --release --locked`

**Acceptance:** 逐项留存目标端、构建、加载、材质和失败恢复证据，未执行的检查单列，禁止用样例替代真实工程通过结论。

- [ ] **Step 1:** 运行 cargo test --workspace --release --locked 和 npm run editor:typecheck，核查 Windows、Web 与 Android 工具链及主线混合光照样例。
- [ ] **Step 2:** 用小场景和流送样例走打开、移动、保存、重开和 Play。以隔离验证副本检查星陨前线机库、三张战斗地图及返回，不覆盖用户资产。
- [ ] **Step 3:** 检查静态发布、预压缩、外部 no-store、贴图策略、Shader 增量与回退、弱网失败重试，记录分阶段请求与画面。
- [ ] **Step 4:** 运行 `cargo test --workspace --release --locked`。保存各平台命令、版本、日志结论和未测项。将证据交集成核对 16 项验收并按实测结果更新总规格指定的七篇 wiki。
- [ ] **Step 5:** 通过后更新本计划的进度和证据，按 H2 负责的文件执行 git-workflow checkpoint。
