# ECS 世界流送 2.0 · C 地图 Cook、产物索引与版本隔离 Implementation Plan

> **For agentic workers:** REQUIRED SKILL: Use implement to execute this plan task-by-task. Respect the handed-off git_state: inherit prepared, otherwise prepare; use git-workflow for checkpoint/finalize. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** 使编辑、Play、发布端从确定版本入口按需读取 Cell，并使首次构建、复用、局部重建和失败恢复可验证。
**Scope Source:** `docs/scope/2026-12-28-ecs-world-streaming-v2.md`（C1、C2）
**Architecture:** Map Builder 从记录和已解析的轻量依赖生成分区、索引、局部表与批量数据。工程服务维护产物归属，按版本写完整依赖后发布入口。
**Tech Stack:** Rust、二进制格式、falx-build、falx-cli、工程 .falx 派生缓存
**Verification:** `cargo test --release --locked -p falx-build -p falx-runtime -p falx-cli`。按[集成约定](README.md)仅复用当前工作树根目录的 target/，附各任务的专项证据。

---

### Task 1: C1 地图与 Cell 编解码

**Files:**
- Modify: `engine/runtime/fileloader/world_format.rs`
- Modify: `engine/tools/resource-build/partition/partition.rs`
- Modify: `engine/tools/resource-build/partition/collect.rs`
- Modify: `engine/tools/resource-build/partition/bucketing.rs`
- Modify: `engine/tools/resource-build/cook.rs`
- Create: `engine/runtime/fileloader/world_format/cell_codec.rs`
- Test/Verify: `cargo test --release --locked -p falx-runtime -p falx-build --lib`

**Acceptance:** 常驻、自动、手动、重复放置与仅编辑子树的输入产生可验证版本。入口加一份 Cell 即能得到选档输入，无独立模型描述下载。

- [ ] **Step 1:** 先为三种用途编写往返、损坏、截断、错版本、越界表项、循环父级和缺依赖用例。保留未分区和远景语义。
- [ ] **Step 2:** 写入带版本、平台、用途和依赖的入口，生成可独立读取的层级索引。按有效观察范围扩充分区边界，保持稳定身份与必要的共同驻留关系。
- [ ] **Step 3:** 按组件组合批量编码，模型、规则、覆盖和资源引用使用局部表。完成大小、索引、身份与引用校验后才交付整份解码结果，提供安装重映射输入。
- [ ] **Step 4:** 运行 `cargo test --release --locked -p falx-runtime -p falx-build --lib`。比较三种产物的过滤、稳定顺序与往返结果，验证不额外取模型描述。记录损坏输入在交付给 World 前被拒绝的证据。
- [ ] **Step 5:** 通过后更新本计划的进度和证据，按 C1 负责的文件执行 git-workflow checkpoint。

### Task 2: C2 版本缓存与独立 Play 构建

**Files:**
- Modify: `engine/tools/resource-build/store.rs`
- Modify: `engine/tools/cli/project_server.rs`
- Modify: `engine/tools/cli/project_server/documents.rs`
- Modify: `engine/tools/cli/release.rs`
- Create: `engine/tools/cli/project_server/map_cache.rs`
- Test/Verify: `cargo test --release --locked -p falx-build -p falx-runtime -p falx-cli`

**Acceptance:** 未变化时读取命中，跨区修改影响旧新区和依赖，单 UID 缺失可定向回源。并发 Play 互不覆盖且不改变正式入口。

- [ ] **Step 1:** 准备冷构建、连续打开、同区和跨区改动、全局设置变化、两次并发 Play 及写入失败用例。记录读写集合、源文件和入口哈希。
- [ ] **Step 2:** 用工程、地图、平台、用途、输入依赖和格式版本定位缓存。索引产物 UID 的归属和版本，区分局部失效与全图失效，禁止逐地图试分区。
- [ ] **Step 3:** 支持基准版本与未保存差量生成独立 Play 入口。校验权限和冲突，写完依赖原子公布清单，失败时保留上一完整版本。检查发布可达性和原有传输策略。
- [ ] **Step 4:** 运行 `cargo test --release --locked -p falx-build -p falx-runtime -p falx-cli`。验证构建命中、写入范围、并发隔离、重试、只读失败与导出。报告缓存布局、协议、网络读取和产物哈希证据。
- [ ] **Step 5:** 通过后更新本计划的进度和证据，按 C2 负责的文件执行 git-workflow checkpoint。
