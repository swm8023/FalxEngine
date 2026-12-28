# ECS 世界流送 2.0 · H 城市基准与跨平台验收 Implementation Plan

> **For agentic workers:** REQUIRED SKILL: Use implement to execute this plan task-by-task. Respect the handed-off git_state: inherit prepared, otherwise prepare; use git-workflow for checkpoint/finalize. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** 以原有城市路线与真实地图核对性能、内存和行为，并明确每项测试的前提与未覆盖范围。
**Scope Source:** `docs/scope/2026-12-28-ecs-world-streaming-v2.md`（H1、H2）
**Architecture:** 分别测量模拟和真实地图输入，严格区分首帧、首次可用和完全就绪。相同输入与活动量先验 ECS，再恢复渲染并做工程回归。
**Tech Stack:** Release Rust、CPU 计时、内存跟踪、Vulkan、Web、Windows、Android
**Verification:** `cargo test --release --locked -p falx-runtime --test city_roam -- --ignored --exact city_hlod_ecs --nocapture --test-threads=1`。按[集成约定](README.md)仅复用当前工作树根目录的 `target/`，附各任务的专项证据。

---

本工作树基线 `4412723`，仅本地 checkpoint。G 合并后由集成补做 UI 联测并统一维护 wiki。保行为验收沿用集成两轮观测，无产品代码 RED/GREEN。新增读回先检查缺失文件，再用真实产物和错误版本对照。

### Task 1: H1 全量城市与内存对照

**Files:**
- Modify: `engine/runtime/tests/city_roam.rs`
- Modify: `engine/runtime/tests/city_roam/metro.rs`
- Modify: `engine/runtime/tests/city_roam/memory.rs`
- Modify: `engine/runtime/tests/city_roam/metro_audit.rs`
- Create: `engine/runtime/tests/city_roam/files.rs`
- Create: `engine/tools/resource-build/tests/city_cook.rs`（使用 falx-build 的公开 Cook 接口，避免 runtime 反向依赖）
- Modify: `engine/tools/shader-build/tests/city_gpu.rs`（同一路线读回 v6 并离屏比对）
- Test/Verify: `engine/runtime/tests/city_roam/spatial.rs`
- Create: `docs/plans/2026-12-28-ecs-world-streaming-v2/city-results.md`
- Test/Verify: `cargo test --release --locked -p falx-runtime --test city_roam -- --ignored --exact city_hlod_ecs --nocapture --test-threads=1`

**Acceptance:** 保持 2048 米见方、64 个 Level、4096 个街区、1048576 栋楼、524288 辆随区车辆、四档、双层 HLOD 和原几何种类。远景就绪后逐帧无遗漏或重复。

- [ ] **Step 1:** 固定硬件、输入、路线、活动量和就绪口径。记录基线与新版本的生成、Cook、冷读、解压、挂载、绑定、首帧和就绪。
- [x] **Step 2:** 先禁用渲染，分别跑模拟文件和真实构建，覆盖静止、连续移动、折返、瞬移、离开和回访。重复同机采样，记录每段候选、实际工作、分配和驻留。
- [x] **Step 3:** 运行 city_hlod_roam 并恢复实际绘制检查覆盖。区分 CPU 提取与硬件呈现。采集实例、共享表、容量、GPU 延迟与释放后的存量。
- [x] **Step 4:** 运行 `cargo test --release --locked -p falx-runtime --test city_roam -- --ignored --exact city_hlod_ecs --nocapture --test-threads=1`。报告中位数、P95、最大值、峰值和各轮差异，说明未测计数器与异常。区分模拟就绪和真实端到端就绪。
- [x] **Step 5:** 已验证的 H1 测试、基准和报告独立执行 git-workflow checkpoint。历史对照的限制见下。

- [x] 分支与输入核对。固定 1168 帧路线，新增真实 Play 地图生成、版本和文件读回用例，跟踪非预期活动量变化。
- [x] 基线 `cargo test --workspace --release --locked --no-fail-fast -- --test-threads=1` 通过 621，默认忽略 20。新增测试后重跑 621 通过、0 失败、26 忽略。

- [x] 真实 v6 Cook 和全部 4224 个 Cell、64 份层级及 20589 份资源完整性读回。错配输入被拒绝。实际分区的预取范围扩大，活动量差异见[城市报告](city-results.md)。
- [x] 五轮虚拟与三轮 v6 关渲染测试通过。另做三轮带编译和三轮低负载监控、三次排空以及独立引用释放对照。高速 P95 的升幅未稳定复现，瞬移峰值稳定复现，历史差额仍待同条件跨版本验证。
- [x] 两条路线的 CPU 提取和 Vulkan 绘制、驻点全像素和高速移动采样通过。首个真实远景点有预取积压，画面和文件排空分别记录。
- [ ] 旧提交没有匹配的全尺寸 Cook 或分段安装计时。未清系统页缓存，未测真实网络到屏幕延迟和独立驱动显存。Step 1 历史对照保留未完成。

### Task 2: H2 真实工程和目标端

**Files:**
- Modify: `engine/tools/browser.test.mjs`
- Test/Verify: `engine/tools/host.test.mjs`（沿用已有协议重试与 Wasm 测试）
- Modify: `engine/tools/web-compression.test.mjs`
- Create: `docs/plans/2026-12-28-ecs-world-streaming-v2/workflow-results.md`
- Test/Verify: `cargo test --workspace --release --locked`

**Acceptance:** 逐项留存目标端、构建、加载、材质和失败恢复证据，未执行的检查单列，禁止用样例替代真实工程通过结论。

- [x] **Step 1:** 运行 cargo test --workspace --release --locked 和 npm run editor:typecheck，核查 Windows、Web 与 Android 工具链及主线混合光照样例。
- [x] **Step 2:** 用小场景和流送样例走打开、移动、保存、重开和 Play。以隔离验证副本检查星陨前线机库、三张战斗地图及返回，不覆盖用户资产。
- [x] **Step 3:** 检查静态发布、预压缩、外部 no-store、贴图策略、Shader 增量与回退、弱网失败重试，记录分阶段请求与画面。
- [x] **Step 4:** 运行 `cargo test --workspace --release --locked`。保存各平台命令、版本、日志结论和未测项。将证据交集成核对 16 项验收并按实测结果更新总规格指定的七篇 wiki。
- [x] **Step 5:** 已验证的 H2 回归、复现用例和[工作流报告](workflow-results.md)独立执行 git-workflow checkpoint。

- [x] Release 工作区与 editor:typecheck 通过。Windows 编辑器、静态 Web 和 Android APK 构建通过。DX12 与 Vulkan 光照读回通过。host 11、压缩与服务 5、浏览器筛选 6 项全部通过。
- [x] 两个样例现版 Web Play 和返回，工程服务浮点保真对照的移动、重试保存、重开与 Play。独立工程副本的混合光照操作、星陨前线模块与三图任务、返回、WebGPU 材质和遮挡检查通过。
- [x] 集成复验 Step 2。JS 普通编码往返问题已修复。两种样例均实测编辑、保存和 Play。Web 和 Windows 新 UI 读写及只读联测通过，详见[工作流记录](workflow-results.md)。
- [x] 集成复验 Step 4。工作区 623 项通过，汇总[16 项验收](plan-integration.md)，同步七篇 wiki。Android 验证到 APK 导出，未安装到设备，未测真实公网。
