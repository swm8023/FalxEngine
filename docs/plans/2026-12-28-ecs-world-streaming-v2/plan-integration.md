# ECS 世界流送 2.0 首批集成 Implementation Plan

> **For agentic workers:** REQUIRED SKILL: Use implement to execute this plan task-by-task. Respect the handed-off git_state: inherit prepared, otherwise prepare; use git-workflow for checkpoint/finalize. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** 同一份真实地图输入经过 Cook、解码、共享模型注册和 ECS 选档，得到正确的几何与材质。
**Scope Source:** `docs/scope/2026-12-28-ecs-world-streaming-v2.md`
**Architecture:** 文件内复用 Mesh 定义，保留完整的各档阈值和默认值。安装系统把文件内序号一次转换成 World 局部引用，公共帧调度在挂载后应用规则。
**Tech Stack:** Rust、Falx ECS、Release、Map Builder
**Verification:** 在当前工作树使用独立 target，运行下列测试及城市回归。

### Task 1: 合并和接口核对

**Files:**
- Test/Verify: `cargo test --release --locked -p falx-runtime -p falx-build -p falx-editor -p falx-cli --lib --bins`

**Acceptance:** 三个分支头均为集成提交祖先，已有测试通过，识别磁盘与运行时的接口差异。

- [x] 核验六个提交、各自计划和三份子会话结果。检查交叉写入及合并后差异。
- [x] 四包库与二进制测试通过 510 项，默认忽略 3 项。核对出末档预取阈值、空材质例外与公共 Schedule 的接入差异。
- [x] 验证合并结果后执行 git-workflow checkpoint。

### Task 2: 从真实定义到目标档

**Files:**
- Modify: `engine/runtime/fileloader/world_format/cell_codec.rs`
- Modify: `engine/tools/resource-build/cook/map.rs`
- Modify: `engine/tools/resource-build/partition/bucketing.rs`
- Modify: `engine/tools/resource-build/partition/map_tests.rs`
- Modify: `engine/tools/cli/project_server/map_cache.rs`
- Modify: `engine/tools/cli/release.rs`
- Modify: `engine/runtime/application/world_frame.rs`
- Create: `engine/runtime/scene/streaming/cell_models.rs`
- Test/Verify: `cargo test --release --locked -p falx-build -p falx-runtime -p falx-editor -p falx-cli`

**Acceptance:** 真实塔楼从两个 Cell 复用一个描述，倍率 1 和 2 分别选 LOD2、LOD1，逐档材质和空例外无损。无效安装不会留下部分注册，卸载释放持有。

- [ ] 测试完整末档阈值、缺省/显式空材质、重复几何段、不同局部号和损坏输入。对照独立模块的原始数据。
- [ ] 统一模型与阈值表示，接通轻量投影、文件校验、局部表重映射、规则更新和公共 Schedule。
- [ ] 运行四包回归、城市默认和百万建筑 ECS 路线并验证输出。记录接口边界和后续依赖。
- [ ] 仅对本单元的已验证修改执行 git-workflow checkpoint，然后从同一集成提交派发后续专项。
