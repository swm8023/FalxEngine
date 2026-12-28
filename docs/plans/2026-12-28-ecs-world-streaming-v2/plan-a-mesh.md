# ECS 世界流送 2.0 · A Mesh 源定义与共享描述 Implementation Plan

> **For agentic workers:** REQUIRED SKILL: Use implement to execute this plan task-by-task. Respect the handed-off git_state: inherit prepared, otherwise prepare; use git-workflow for checkpoint/finalize. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** 使逻辑模型、各档几何和材质槽能独立编辑与无损往返，让相同模型的实例共享不可变描述。
**Scope Source:** `docs/scope/2026-12-28-ecs-world-streaming-v2.md`（A1、A2）
**Architecture:** 导入时将旧数据投影到按稳定 SlotId 组织的 Mesh 定义。实例只保存引用、覆盖、层和标志，描述按 UID、有效版本与平台共享。
**Tech Stack:** Rust、Serde、glTF、FalxComponent、ECS 资源表
**Verification:** `cargo test --release --locked -p falx-runtime -p falx-build --lib`。仅复用当前工作树根目录的 target/，附各任务的专项证据。先从命令环境移除 `CARGO_TARGET_DIR`、`CARGO_BUILD_TARGET_DIR`、`CARGO_BUILD_BUILD_DIR`、`FALX_TEST_TARGET_DIR` 四项覆盖。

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

- [x] **Step 1:** 建立跨 Cell 共享、单例覆盖、重导入、游离和最后持有者释放的测试，记录原布局、堆及引用数。
- [x] **Step 2:** 按版本复用共享描述和稀疏覆盖。区分逻辑模型与已提交绘制组合，提供查询、反查、重映射和释放操作。持有者退出时拒绝过期句柄。
- [x] **Step 3:** 让持久化投影沿用组件身份，特例按需存，保持现有调用可编译。向集成提供紧凑安装入口和需一并迁移的直接字段调用清单。
- [x] **Step 4:** 运行 `cargo test --release --locked -p falx-runtime -p falx-build --lib`。检查共享计数、组件内联字节、表和覆盖堆、资源请求及句柄有效性。分别报告紧凑路径和仍走兼容路径的占用。
- [x] **Step 5:** 通过后更新本计划的进度和证据，按 A2 负责的文件执行 git-workflow checkpoint。

### A1 验证记录

- 基线 `0a08b21`。先跑 `cargo test --release --locked -p falx-build --lib tower_reimport`，数字槽 10 两次被读成空字符串。支持无符号整数和原字符串 ID 后，计划中的两库命令通过，falx-build 54 项、falx-runtime 364 项。A1 在目录规则更正前已验证，实际历史路径为 `E:/_Code/FalxEngine-KS/target/release/`。
- `tower_reimport_preserves_explicit_slots` 通过真实 glTF 导入和 MeshAsset 编解码检查重复、换序、删减和负数 ID。`tower_old_scene_and_new_model_toml_roundtrip` 用 SceneToml 解析旧内联塔楼、重读 mesh + lod_meshes、显式转换并重读新模型 TOML 和引用场景。输入输出在内存中，不写工程。两次场景保存字节一致。
- `tower_roundtrip_and_precedence` 对照 G0 至 G3、槽 10/20、30/80/160/300、逐档空位、材料来源、清除、位置转稳定槽、缺槽及越界。`single_legacy_anonymous_ranges_keep_holes` 覆盖单档匿名段及回退。匿名段以几何 UID 和原段号隔离，没有语义 ID 时不能推断重排关系。仅显式调用 `logical_renderer` 转换，其他路径保留旧数组。
- 旧输入经 `MeshAsset::geometry_info` 投影后可丢弃几何。新源直接反序列化 `MeshDefinition` 并调用 `validate` 和 `validate_renderer`。浏览与解析仅访问轻量数据，资源队列和槽数见 A2。此处未接入 C 的磁盘表或 B 的选档。

### 接口和集成清单

- A1 checkpoint `a5122c8b4de17bf6c110d34b9e3ead3f01fb9f9c`。在 `scene::components` 下，旧输入使用 `MeshDefinition::from_record(file, &Record, lookup) -> Result<(MeshDefinition, MeshRendererSpec)>`，lookup 按 UID 返回借用的 `GeometryInfo`。旧 mesh + lod_meshes 可直接走 `from_renderer(file, entity, &spec, Option<&LodSpec>, lookup)`。内联输入需要同时取得归一化后的实例时用 from_record。新源反序列化后调用 `validate(file, entity)`、`validate_renderer(file, entity, &spec)`，直接 `resolve(lod, &spec, gameplay)`。显式迁移时 `logical_renderer(file, entity, &legacy, uid)` 与模型 UID 一起保存。B 从 `model.lod` 读取阈值、范围、度量、入口、滞回和预取，另行应用实例参数。
- C 解码后在每个 EcsWorld 初始化 `MeshDescriptors` Resource。调用 `remap(file: &str, platform: &str, models: impl IntoIterator<Item=(u64, MeshDefinition)>) -> Result<MeshRemap>`，版本按每项传入，须覆盖旧模型组合及选档默认值。同键不同内容会拒绝整批并撤回本次引用。使用 `batch.handle(local: usize) -> Option<MeshHandle>`，D 对每个已创建实体调用 `CompactMeshRenderer::install(&mut EcsWorld, Entity, MeshHandle, MeshRendererSpec) -> Result<()>`。完成或取消均调用 `table.release(batch)`，失败时 D 撤回本批已建实体。异步持有可用 `table.retain(handle)` 独立取得释放权。
- `table.get(handle)` 和 `key(handle)` 反查定义与版本身份，`find(&key)` 查句柄。E 用 `table.resolve(&renderer, lod, gameplay) -> Result<MeshDraw>` 取得候选档几何和绘制段材料。就绪和实际提交由 MeshBinding 管理。实例更改走 `renderer.project(&table, extras)`、`spec.set_material(slot, lod, material)` 和重新 install。原位置数组仅在旧输入中存在。用 `CompactMeshRenderer::remove` 同时移除稀疏特例，替换、移除及 despawn 通过 on_discard 释放。描述表应随 World 常驻，勿在移除实体时临时移出 Resource。
- 保留 `falx.mesh_renderer` / MeshRenderer / PERSISTENT 身份。Record::capture 支持两条路径，Record::install 和 scene.rs 的 spawn_with_renderer 仍安装兼容组件。集成需要迁移 scene.rs 建实体、streaming/lod_cut 的 selection、binding、commit 和 MeshBinding::apply、gameplay/api.rs 材料改写、render/sync.rs 查询和移除通知、editor/viewport.rs 与 editor/web/editor_web.rs 直接读取。同步检查 streaming/dependency.rs、demand.rs、application 测试和 city_roam 的 metro、metro_audit。新旧投影不要同时给一个实体安装。

### A2 验证记录

按更新后的约定在 `E:/_Code/FalxEngine-KS/.worktree/ecs-world-streaming-v2-a-mesh` 下清除四个覆盖变量。原排队命令已中断，实际二进制位于本工作树 `target/release/deps/`。首次独立编译发现 hashbrown 的默认哈希器未启用，已改用引擎集合。以下两轮各通过 falx-build 54 项和 falx-runtime 366 项，失败和忽略均为 0。

```powershell
Remove-Item Env:CARGO_TARGET_DIR,Env:CARGO_BUILD_TARGET_DIR,Env:CARGO_BUILD_BUILD_DIR,Env:FALX_TEST_TARGET_DIR -ErrorAction SilentlyContinue
cargo test --release --locked -p falx-runtime -p falx-build --lib -- --nocapture
cargo test --release --locked -p falx-runtime -p falx-build --lib
```

- `tower_two_cells_and_detached_owner` 将两个局部表的第 0 和 1 项映射到同一模型，按 CellMembership 各创建 5000 份真实 ECS 实体。释放两份局部表后只剩一个定义和 10000 个引用。仅一份改为铜材并设置光照图、反射平面、图层和阴影，捕获值相同，其他 9999 份仍是石材。LOD2 只有槽 10。去掉修改对象的 CellMembership，按归属查询并 despawn 第一批 4999 份后有 5001 个引用，退出另一个 Cell 后仍有 1 个。清除覆盖恢复石材，移除稀疏特例。AssetStore 网格槽增量 0，生命周期条目和排队动作均为 0。最后退出后旧句柄失效，槽位复用后仍失效，异步 retain 可延长新版本生命期。
- `reimport_legacy_projection_rejects_stale_and_conflicting_handles` 验证异 World、平台、有效版本隔离，同键冲突回滚、单实例换版、旧数组共享、无效覆盖保留原值、Record 双向投影与显式移除。实际已提交的 MeshBinding 独立存放，没有由浏览或安装隐式创建。

| Windows Release 观测项 | 字节 |
|---|---:|
| CompactMeshRenderer 每行及一万行 | 16 / 160000 |
| MeshExtras 可选列，本组仅 1 行 | 128 |
| MeshDescriptors Resource 内联 | 160 |
| 共享表容器容量、定义间接堆、单条覆盖间接堆 | 1144 / 715 / 138 |
| 上述紧凑路径合计 | 162285 |
| 最后释放后容器容量、定义、覆盖 | 1160 / 0 / 0 |
| 兼容 MeshRenderer 每行及一万行，仅内联 | 184 / 1840000 |
| 兼容无位置数组、旧塔楼基础位置数组堆，每行 | 0 / 72 |
| 兼容旧塔楼 ExtraMeshes 列内联及间接堆，每行 | 16 / 188 |
| 兼容 AuthoredMaterialOverrides 可选列内联 | 16 |
| 原 MeshBinding 内联，紧凑样本未安装 | 24 |

内联取 size_of，间接堆按 Vec 和 String 实际容量、Box 切片、哈希表 allocation_size 及 Arc 计数头计算。兼容旧塔楼基于单行样本，未计命名覆盖 Arc 的可变负载。一万行合计只算所列数据，不含 ECS 实体、变更 tick、列预留、分配器开销、解析临时结果、文件缓存和 GPU。卸载后多出的 16 B 是覆盖空闲列表容量。未执行 C 二进制挂载、B 选档、D Schedule 游离归回、E 绑定提交、网络抓包、编辑器、跨平台或城市基准。

独立复核 `cargo test --release --locked -p falx-runtime --lib mesh_descriptors -- --nocapture --test-threads=1` 通过 2 项，364 项被筛除，上表内联和堆数据一致。
