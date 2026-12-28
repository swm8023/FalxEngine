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
- Modify: `engine/runtime/fileloader/mount.rs`
- Modify: `engine/runtime/scene/streaming/level.rs`
- Modify: `engine/editor/service/world_events.rs`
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

- [x] 增加真实 Cook 联测和保存回执复现，记录适配器丢表或归回缺失的验证信号。
- [x] 接通完整解码、实际绑定、旧脚本槽位、换图、保存与结构回执，保留旧文件路径与 Play 隔离。
- [x] 四包和桌面、Wasm 检查及城市路线通过后，记录实测数据、剩余风险与下一批边界，执行 git-workflow checkpoint。

### 第二批联测覆盖

合并提交 `3431f73` 包含 D 的 `0a1d4cc`、`46ae0cd`，E 的 `3c9a7f4`、`8458989` 和 F 的 `6596c7b`、`de7f2ab`。合并后四包库与二进制基线 527 项通过，3 项按默认设置忽略。

- 首次用同一 .fpak 走两套读取路径，`v6_level_from_mount_keeps_local_tables_and_placement` 报告通用 Cell 读取丢失模型表。现经 CookedAsset、AssetStore、World 和结构提交保留局部表。实体行与表共享同一份分配，旧文件仍可读取。校验覆盖局部描述、双放置、退场重入和错误输入。
- 首次对实际编辑帧收取回执，`map_session_two_plays_cancel_switch_and_stop` 报告新建行没有源文件。新对象以无原属的游离分支开始。编辑器按 World、实例、路径和修改序号确认结构结果，结构错误会向调用者报告。两条失败复现均经同一组筛选重跑通过。
- 编辑发布先校验入口，再取有变化的驻留文件。编辑世界在结构提交时更新分区目录、空间索引和控制实体。普通拖动不重建索引。若数据层或 HLOD 组的定义变化，在线切换会保留之前的目录并提示重开。本轮未验证此类拓扑热替换。
- 模型位置材质 API 先经基础档绘制范围映射到稳定槽。选中对象按需投影逻辑模型、可编辑配置、各档有效槽位、当前与目标、预取和已绑定资源。浏览不申请对应几何。
- 跨 Cell 保存测试 `map_session_saves_to_a_cold_cell_then_mounts_the_new_revision` 使用真实工程服务和磁盘文件。选中只读检查没有新增下载和脏标记。将第一个实体移至 X=6400，保存时没有请求未挂入的目标 Cell。结构回执到达后，原 Cell 保留第二个实体。固定新 Cell 后只取一次目标文件，恢复保存后的变换，共享描述的引用数依次为 2、1、2。

### 第二批回归结果

同一工作树按顺序运行以下检查。四包默认测试通过 568 项、失败 0 项，默认忽略 16 项。其中两条城市路线按上方命令单独执行，均通过。

```powershell
cargo check --release --locked -p falx-runtime -p falx-editor -p falx-build -p falx-cli --all-targets --quiet
cargo check --release --locked -p falx-editor-win -p falx-editor --features falx-editor/native-editor --all-targets --quiet
cargo check --release --locked --target wasm32-unknown-unknown -p falx-editor -p falx-web --quiet
cargo test --release --locked -p falx-runtime -p falx-build -p falx-editor -p falx-cli --quiet --no-fail-fast -- --test-threads=1
```

预热 11 帧，后续 1157 帧覆盖完整，活动车辆峰值 8448。挂载 646 次，505 次超出单帧行数预算并整批提交，534 帧有推迟。静止段 1606400 个 LOD 候选行次，实际访问、重算、模型扫描和任务均为零。边界段扫描 2167424 行次，完整选档 202637 次，复用 1964787 次，切档 13346 次。任务 49838 次，材质重建 10527 次，提交 24632 次。进度与逐 UID 的归属检查通过。

与上表对照，高速段 P95 从 12.983 ms 上升到 15.634 ms，瞬移最大值从 23.917 ms 上升到 37.914 ms。选档和挂载次数相同，尚不能从单次计时确定耗时变化的原因。H 需在同机、相近负载下重复采样，拆分准备、结构提交、回收和超预算帧。

| 阶段 | 帧数 | 中位数 ms | P95 ms | P99 ms | 最大 ms |
|---|---:|---:|---:|---:|---:|
| 静止 | 100 | 0.390 | 0.581 | 0.664 | 0.686 |
| 边界 | 128 | 2.185 | 5.038 | 7.223 | 7.356 |
| 高速 | 104 | 4.829 | 15.634 | 17.901 | 18.799 |
| 瞬移 | 116 | 2.356 | 4.046 | 29.635 | 37.914 |

本表是单次虚拟文件路线的 ECS 耗时，关闭绘制和渲染提取。实际文件联测覆盖上述小型工程与包。百万城市的真实文件、多轮内存、硬件呈现及真实项目留给 H。G 接入层级树和检查器后再联合验证页面、权限和网络请求。

### Task 5: 核对 G 与 H 的交付

**Files:**
- Test/Verify: `cargo check --workspace --all-targets --release --locked --quiet`
- Test/Verify: `npm run editor:typecheck`

**Acceptance:** 四个提交均基于 `4412723`。区分 UI、服务、模拟和硬件的证据，保留联合复现入口。

- [x] 核对 G 的 `0c0b6ff`、`2323804` 和 H 的 `8928293`、`2e6d0b0`。两个工作树干净，37 个文件没有交集，合并后检查通过。
- [x] 运行工作区 all-targets 检查、TypeScript 和前端测试。48 项通过，1 项实连单独运行。用 H 的原始 CLI 与默认 JS 数字编码对照，确认 small-scene、world-streaming-demo 均出现 Play 500 和保存 409。此处只记录失败，下一步修复后再验收。

- [x] 基线检查通过后执行 git-workflow checkpoint，保留两个专项的历史。

### Task 6: 浏览器保存与文件安装

**Files:**
- Modify: `engine/editor/service/editor_changes.rs`
- Modify: `engine/tools/cli/project_server/map_cache/save.rs`
- Modify: `engine/tools/web-compression.test.mjs`
- Modify: `engine/runtime/scene/assets.rs`
- Modify: `engine/tools/cli/project_server/documents.rs`
- Modify: `engine/tools/cli/project_server/map_cache/session_tests.rs`
- Modify: `engine/editor/ui/src/core/projectRequests.ts`
- Modify: `engine/editor/ui/src/core/projectRequests.test.mjs`
- Modify: `engine/editor/ui/src/core/mapWorkbench.test.mjs`
- Modify: `engine/editor/ui/src/panels/inspector/MeshRendererInspector.tsx`
- Modify: `engine/editor/ui/src/panels/inspector/meshRenderer.css`
- Modify: `engine/tools/browser.test.mjs`
- Modify: `docs/plans/2026-12-28-ecs-world-streaming-v2/city-results.md`
- Modify: `docs/plans/2026-12-28-ecs-world-streaming-v2/workflow-results.md`
- Modify: `docs/plans/2026-12-28-ecs-world-streaming-v2/plan-h-validation.md`
- Modify: `docs/plans/2026-12-28-ecs-world-streaming-v2/README.md`
- Modify: `docs/wiki/engine/architecture.md`
- Modify: `docs/wiki/engine/ecs.md`
- Modify: `docs/wiki/engine/world-streaming-and-lifecycle.md`
- Modify: `docs/wiki/engine/asset-loading.md`
- Modify: `docs/wiki/engine/gameplay-and-ui.md`
- Modify: `docs/wiki/engine/shader-and-material.md`
- Modify: `docs/wiki/engine/profiler.md`
- Test/Verify: `node --test --test-name-pattern "isolates Play" engine/tools/web-compression.test.mjs`
- Test/Verify: `cargo test --workspace --release --locked --no-fail-fast -- --test-threads=1`

**Acceptance:** 浏览器编码后保存、重试和 Play 通过，真实冲突仍被拒绝。文件持有量计费保持一致，按同一条路线对照安装和整帧开销。

- [x] 修复数值表示差异，检查回执、一致性与冲突。普通 JS 往返和重试通过，服务仍拒绝实际不匹配的值。只拿工程设置时去掉占位网格 UID。
- [x] 复测文件安装和漫游，分别报告虚拟与磁盘结果。66 份文件共 23424 行，同批安装三轮中位从 20.924 降到 8.116 ms。
- [x] 联合验证两端新界面与服务，列明未测项，按实测结论同步七篇 wiki 并核对验收。
- [x] 验证通过后执行 git-workflow checkpoint。远端版本由 finalize 在本次提交后核对。

## 联合验收对照

[总规格](../../scope/2026-12-28-ecs-world-streaming-v2.md)按以下入口核对。单专项结论的适用平台和数据以各自计划为准。第三批的服务、页面与性能复验见[工作流记录](workflow-results.md)和[城市记录](city-results.md)。

| 项目 | 已核对的操作和结果 | 证据与适用范围 |
|---|---|---|
| A1 | 模型重导、旧数组兼容、绘制段重排和空位、无效槽位诊断 | [模型定义](plan-a-mesh.md)，通过真实 Cook 的同塔多档往返 |
| A2 | 两个 Cell 共用一个描述，10000 个实例仅修改一个，游离后句柄仍有效 | [模型共享](plan-a-mesh.md)，Win64 紧凑渲染组件 16 B |
| B1 | 规则共享、实例覆盖、默认替换和撤销，只失效对应用户，旧代际失效 | [规则生命期](plan-b-lod.md)，同一 World 内验证 |
| B2 | 1 万、10 万与 100 万候选，内联、间接、复用、分组、SIMD 输出一致 | [选档对照](plan-b-lod.md)，未测硬件缓存命中率 |
| C1 | 入口与 Cell 局部表复原、损坏拒收、重复放置，包中通用读取也保留模型 | [地图产物](plan-c-cook.md)和任务 4 |
| C2 | 版本命中、局部失效、隔离 Play、源文件不变、丢回执重试 | [版本索引](plan-c-cook.md)和地图 HTTP 回归 |
| D1 | 同一帧按预算整批挂卸，超预算单元整批提交，车辆活动和 HLOD 覆盖逐帧核对 | [World 挂卸](plan-d-world.md)、[真实与虚拟路线](city-results.md) |
| D2 | 单个实体和子树游离、撤销、归回与跨区重开，旧回执不影响新状态 | [结构命令](plan-d-world.md)和任务 4，数据层及 HLOD 组定义变更需重开 |
| E1 | 固定模型与多档模型的几何、槽和贴图需求，等待期间保留已提交表现 | [绑定](plan-e-assets.md)、[中央塔](plan-g-ui.md) |
| E2 | 统计离城待回收、宽限期、三轮排空和宿主释放 | [计费与回收](plan-e-assets.md)、[分配与容量](city-results.md)，不含驱动内部显存 |
| F1 | 连续拖动 100 次合为一次撤销，冻结保存后继续改，冲突、失败重试与重开 | [事务](plan-f-editor.md)和两种样例的 PUT 回归 |
| F2 | 不同未保存快照各自运行，暂停、切图与停止后恢复，比较发布和 Play 初次资源请求 | [Play](plan-f-editor.md)，比较范围不含所有目标的网络与像素 |
| G1 | 灰项单击不取文件，聚焦后才流入。暂停可选中，停止恢复选择，丢序与解绑有回归用例 | [层级](plan-g-ui.md)，创建、删除、换父和插入式改名在 ECS 测试和前端事件序列中核对，原地修改名称需显式通知 |
| G2 | 中央塔在全部及单档视图切换、共享槽、例外、重置、撤销、绑定与几何预览 | [检查器](plan-g-ui.md)，浏览不改版本，不请求几何 |
| H1 | 百万城市真实文件、虚拟文件、三轮同机安装对照及覆盖检查 | [性能报告](city-results.md)，GPU 驻点由 H 独立执行。未做操作系统冷缓存和全部历史版本同机重编 |
| H2 | 工作区、静态压缩、桌面、浏览器、Android 构建和独立工程 | [工作流报告](workflow-results.md)，设备安装、真实公网和持续断网未测 |

内存试验目标按实测保留完整布局。Win64 下 `CompactMeshRenderer` 和 `EffectiveLod` 分别为 16 B。距离窗口区间为 8 B，完整 `LodWindow` 为 16 B。`LodCutNode` 为 136 B，保留活动档、目标档、组、档位描述引用和租约。完整 `MeshBinding` 为 24 B，原始 `Lod` 仍有 88 B。不能把目标档或索引字段的大小作为整列开销。共享表、间接堆和列预留另见城市报告。
