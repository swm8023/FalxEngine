# ECS 世界流送 2.0 · A Mesh 源定义与共享描述 Implementation Plan

> **For agentic workers:** REQUIRED SKILL: Use implement to execute this plan task-by-task. Respect the handed-off git_state: inherit prepared, otherwise prepare; use git-workflow for checkpoint/finalize. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** 使逻辑模型、各档几何和材质槽能独立编辑与无损往返，让相同模型的实例共享不可变描述。
**Scope Source:** `docs/scope/2026-12-28-ecs-world-streaming-v2.md`（A1、A2）
**Architecture:** 导入时将旧数据投影到按稳定 SlotId 组织的 Mesh 定义。实例只保存引用、覆盖、层和标志，描述按 UID、有效版本与平台共享。
**Tech Stack:** Rust、Serde、glTF、FalxComponent、ECS 资源表
**Verification:** `cargo test --release --locked -p falx-runtime -p falx-build --lib`。按[集成约定](README.md)复用仓库根 target，附各任务的专项证据。

---

### Task 1: A1 模型与材质的往返

**Files:**
- Modify: `engine/tools/resource-build/import_gltf.rs`
- Modify: `engine/runtime/fileloader/cooked.rs`
- Modify: `engine/runtime/scene/components/core.rs`
- Modify: `engine/runtime/scene/components/components.rs`
- Create: `engine/runtime/scene/components/mesh_definition.rs`
- Test/Verify: `cargo test --release --locked -p falx-runtime -p falx-build --lib`

**Acceptance:** 单档、旧内联档位、多段共槽和跨档换序都保留空槽、有效材质与来源，歧义错误带文件、实体、档和字段。

- [x] **Step 1:** 先补单档、旧 mesh + lod_meshes、旧内联数组、重导入调换段顺序和 LOD2 删除槽的往返测试。确认无法确定映射的样本会被拒绝。
- [x] **Step 2:** 建立可序列化的 Mesh 定义、Bounds、稳定槽、LOD 默认输入与逐档 Geometry 映射。把旧数据归一为同一含义，导入不得主动改写场景。
- [x] **Step 3:** 按指定档优先于同层共享、玩法优先于实例再到模型与回退的规则输出有效槽、来源和清除覆盖结果。保留灯光图、反射平面和渲染层。
- [x] **Step 4:** 运行 `cargo test --release --locked -p falx-runtime -p falx-build --lib`。比较导入前后及二次保存读取的每档 UID、空位、覆盖与来源，验证仅浏览不会产生几何请求。
- [x] **Step 5:** 通过后更新本计划的进度和证据，按 A1 负责的文件执行 git-workflow checkpoint。

### Task 2: A2 共享描述和紧凑实例

**Files:**
- Modify: `engine/runtime/scene/assets.rs`
- Modify: `engine/runtime/scene/scene.rs`
- Modify: `engine/runtime/scene/components/persistence.rs`
- Create: `engine/runtime/scene/mesh_descriptors.rs`
- Test/Verify: `cargo test --release --locked -p falx-runtime -p falx-build --lib`

**Acceptance:** 一万份实例分属两个 Cell，同一版本只有一份模型定义。修改其中一个并卸载原 Cell，其余与游离实例保持可用。

- [ ] **Step 1:** 建立跨 Cell 共享、单例覆盖、重导入、游离和最后持有者释放的测试，记录原布局、堆及引用数。
- [ ] **Step 2:** 按版本复用共享描述和稀疏覆盖。区分逻辑模型与已提交绘制组合，提供查询、反查、重映射和释放操作。持有者退出时拒绝过期句柄。
- [ ] **Step 3:** 让持久化投影沿用组件身份，特例按需存，保持现有调用可编译。向集成提供紧凑安装入口和需一并迁移的直接字段调用清单。
- [ ] **Step 4:** 运行 `cargo test --release --locked -p falx-runtime -p falx-build --lib`。检查共享计数、组件内联字节、表和覆盖堆、资源请求及句柄有效性。分别报告紧凑路径和仍走兼容路径的占用。
- [ ] **Step 5:** 通过后更新本计划的进度和证据，按 A2 负责的文件执行 git-workflow checkpoint。

### A1 验证记录

- 基线 `0a08b21`。先跑 `cargo test --release --locked -p falx-build --lib tower_reimport`，数字槽 10 两次被读成空字符串。支持无符号整数和原字符串 ID 后，计划中的两库命令通过，falx-build 54 项、falx-runtime 364 项。所有命令先设 `$env:CARGO_TARGET_DIR='E:/_Code/FalxEngine-KS/target'`。
- `tower_reimport_preserves_explicit_slots` 通过真实 glTF 导入和 MeshAsset 编解码检查重复、换序、删减和负数 ID。`tower_old_scene_and_new_model_toml_roundtrip` 用 SceneToml 解析旧内联塔楼、重读 mesh + lod_meshes、显式转换并重读新模型 TOML 和引用场景。输入输出在内存中，不写工程。两次场景保存字节一致。
- `tower_roundtrip_and_precedence` 对照 G0 至 G3、槽 10/20、30/80/160/300、逐档空位、材料来源、清除、位置转稳定槽、缺槽及越界。`single_legacy_anonymous_ranges_keep_holes` 覆盖单档匿名段及回退。匿名段以几何 UID 和原段号隔离，没有语义 ID 时不能推断重排关系。仅显式调用 `logical_renderer` 转换，其他路径保留旧数组。
- 旧输入经 `MeshAsset::geometry_info` 投影后可丢弃几何。新源直接反序列化 `MeshDefinition` 并调用 `validate` 和 `validate_renderer`。浏览与解析仅访问轻量数据，资源队列和槽数见 A2。此处未接入 C 的磁盘表或 B 的选档。
