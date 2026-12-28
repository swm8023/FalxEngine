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
- Modify: `engine/runtime/scene/streaming/lod_cut/selection.rs`
- Modify: `engine/runtime/scene/streaming/lod_cut/rule_tests.rs`
- Modify: `engine/runtime/scene/streaming/streaming.rs`
- Modify: `engine/runtime/scene/mesh_descriptors.rs`
- Modify: `engine/runtime/fileloader/cooked.rs`
- Modify: `engine/tools/cli/project_server/map_cache/tests.rs`
- Modify: `docs/plans/2026-12-28-ecs-world-streaming-v2/README.md`
- Create: `engine/runtime/scene/streaming/cell_models.rs`
- Create: `engine/runtime/scene/streaming/edit_residency.rs`
- Test/Verify: `cargo test --release --locked -p falx-build -p falx-runtime -p falx-editor -p falx-cli`

**Acceptance:** 真实塔楼从两个 Cell 复用一个描述，倍率 1 和 2 分别选 LOD2、LOD1，逐档材质和空例外无损。无效安装不会留下部分注册，卸载释放持有。

- [x] 测试完整末档阈值、缺省/显式空材质、重复几何段、不同局部号和损坏输入。对照独立模块的原始数据。
- [x] 统一模型与阈值表示，接通轻量投影、文件校验、局部表重映射、规则更新和公共 Schedule。
- [x] 验证 D 和 F 共用的 WorldCommand 在同文件重复放置、保存中再编辑、放弃修改和 World 重建时正确拒绝迟到回执。
- [x] 验证 HLOD 局部变化对无关模型的选档复用和父组固定的影响，保持整组交接。
- [x] 运行四包回归、城市默认和百万建筑 ECS 路线并验证输出。记录接口边界和后续依赖。
- [x] 仅对本单元的已验证修改执行 git-workflow checkpoint，然后从同一集成提交派发后续专项。

### 联测证据

首批工作树合并提交为 `88dc5c3`。集成后文件版本为 6，使用当前工作树独立的 Release 产物。四包 `cargo check --release --locked -p falx-runtime -p falx-build -p falx-editor -p falx-cli --all-targets` 通过。四包默认测试共 551 项通过，0 失败，15 项默认忽略。

- `partition::map_tests::map_roundtrip_tower_and_domains` 对 Edit、Play、Release 分别构建塔楼，在两个真实 Cell 中使用不同局部模型号。解码后安装、选档、解析材质、移出范围与卸载都通过。120 米处的两个实例分别选 LOD2 与 LOD1，275 米末档阈值和 300 米上限独立保留。四个实例复用一条规则，最后一个卸载后旧回执失效。重复目标实体在安装前拒绝。
- `cook_reuses_descriptors_across_instance_assignments` 对一万行输入只调用三次实际几何投影。前 9999 行复用同一个模型描述，最后一行换远档几何后有独立版本。
- `edit_receipts_follow_world_placement_and_change` 通过真实 `Application::dispatch` 验证同源两处放置、重复请求、编辑与保存交错、删除、取消和更换 World。确认的是命令受理和消费顺序，子树转移、保存与重新归属由 D 与 F 完成联测。
- `leaf_window_tracks_its_parent_not_unrelated_group_edits` 验证模型超出显示范围时，固定相邻组沿用原选档，固定本组则回到入口档。叶节点按自身父组是否要求保底档复用区间。代理仍逐次检查，组变化仍会触发整组交接判定。

### 百万建筑模拟路线

在同一工作树顺序运行以下命令。城市路线使用虚拟文件和 ECS 更新，关闭渲染提取。v6 文件的覆盖范围是上面的塔楼往返测试。真实城市产物、渲染和跨平台耗时留给 H。

```powershell
cargo test --release --locked -p falx-runtime -p falx-build -p falx-editor -p falx-cli --quiet --no-fail-fast
cargo test --release --locked -p falx-runtime -p falx-build -p falx-editor -p falx-cli --test city_roam -- --ignored --exact city_hlod_ecs --nocapture --test-threads=1
cargo test --release --locked -p falx-runtime -p falx-build -p falx-editor -p falx-cli --test city_roam -- --ignored --exact city_hlod_progress --test-threads=1
```

首次联测中，任意 HLOD 组变化会让全部组内模型放弃复用。相同边界段扫描 2167424 行次，收窄失效条件后完整选档由 838450 变为 202637，复用 1964787 次。基线完整选档为 202637 次。边界段切换 13346 次，产生 49838 个任务，重建 10527 次，提交 24632 次。静止段 1606400 行次符合 LOD 查询条件，实际访问 0 次。

预热 11 帧后 1157 帧覆盖完整，无缺块或重复。活动车辆峰值 8448，高速段活动车辆中位数为 128，静止段为 7680。挂载 646 次，超预算整批提交 505 次，534 帧发生推迟。独立路线逐帧比对场景进度的目标资源数量与每个 UID、类型的归属，全部一致。

| 阶段 | 帧数 | 中位数 ms | P95 ms | P99 ms | 最大 ms |
|---|---:|---:|---:|---:|---:|
| 静止 | 100 | 0.399 | 0.520 | 0.594 | 0.597 |
| 边界 | 128 | 1.913 | 4.388 | 6.129 | 10.346 |
| 高速 | 104 | 3.392 | 12.983 | 16.742 | 19.066 |
| 瞬移 | 116 | 2.219 | 3.714 | 20.323 | 23.917 |

这是本轮单次运行观测。耗时受并发构建、机器负载和挂载预算影响，评估性能还需在相同负载下复测。D、E、F 继续从实际文件接入 World、资源与编辑器。

### Task 3: 第二批合入与交接检查

**Files:**
- Modify: `docs/plans/2026-12-28-ecs-world-streaming-v2/plan-integration.md`
- Test/Verify: `cargo test --release --locked -p falx-runtime -p falx-build -p falx-editor -p falx-cli --lib --bins --quiet --no-fail-fast -- --test-threads=1`

**Acceptance:** 首批提交是三个分支的共同起点。六项独立交付进入同一基线，记录生产入口尚未衔接的位置。

- [x] 核验三个交付、六个提交、工作树状态与写入边界，按 D、E、F 合入。只读核验与合并使用基线检查。
- [x] 验证四包 all-targets 及原有库、二进制测试，检查计划并对合并结果执行 git-workflow checkpoint。四包检查通过，527 项通过，3 项默认忽略，0 失败。

### Task 4: 统一挂载与编辑回执

**Files:**
- Modify: `engine/runtime/fileloader/cooked.rs`
- Modify: `engine/runtime/fileloader/world_format/cell_codec.rs`
- Modify: `engine/runtime/fileloader/native_stream.rs`
- Modify: `engine/runtime/fileloader/world_format.rs`
- Modify: `engine/runtime/fileloader/streamer.rs`
- Modify: `engine/runtime/scene/scene.rs`
- Modify: `engine/runtime/scene/streaming/level_tests.rs`
- Modify: `engine/tools/resource-build/partition/map_tests.rs`
- Modify: `engine/runtime/scene/assets.rs`
- Modify: `engine/runtime/scene/streaming/cell_install.rs`
- Modify: `engine/runtime/scene/streaming/detached.rs`
- Modify: `engine/runtime/scene/streaming/section_box.rs`
- Modify: `engine/runtime/application/commands.rs`
- Modify: `engine/runtime/application/application.rs`
- Modify: `engine/runtime/application/browser.rs`
- Modify: `engine/runtime/gameplay/api.rs`
- Modify: `engine/editor/service/map_session.rs`
- Modify: `engine/editor/service/editor_changes.rs`
- Modify: `engine/editor/web/editor_web.rs`
- Modify: `engine/launchers/editor-win/commands.rs`
- Modify: `engine/tools/cli/project_server/map_cache/session_tests.rs`
- Test/Verify: `cargo test --release --locked -p falx-runtime -p falx-build -p falx-editor -p falx-cli --quiet --no-fail-fast`

**Acceptance:** 加载入口、流送 Cell、重复放置和切图都使用完整的 v6 描述。按序号改材质跟随稳定槽。保存后的实际归属和失败反馈由结构系统确认。UI 可通过同一套桌面及 Web 命令取得增量层级和选中对象数据。

- [ ] 增加真实 Cook 联测和保存回执复现，记录适配器丢表或归回缺失的验证信号。
- [ ] 接通完整解码、实际绑定、旧脚本槽位、换图、保存与结构回执，保留旧文件路径与 Play 隔离。
- [ ] 四包和桌面、Wasm 检查及城市路线通过后，记录实测数据、剩余风险与下一批边界，执行 git-workflow checkpoint。
