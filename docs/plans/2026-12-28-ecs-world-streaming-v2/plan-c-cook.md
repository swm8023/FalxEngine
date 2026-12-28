# ECS 世界流送 2.0 · C 地图 Cook、产物索引与版本隔离 Implementation Plan

> **For agentic workers:** REQUIRED SKILL: Use implement to execute this plan task-by-task. Respect the handed-off git_state: inherit prepared, otherwise prepare; use git-workflow for checkpoint/finalize. Steps use checkbox (`- [x]`) syntax for tracking.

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
- Create: `engine/runtime/fileloader/world_format/cell_codec.rs`、`engine/tools/resource-build/cook/map.rs`、`engine/tools/resource-build/partition/map_tests.rs`
- Test/Verify: `cargo test --release --locked -p falx-runtime -p falx-build --lib`

**Acceptance:** 常驻、自动、手动、重复放置与仅编辑子树的输入产生可验证版本。入口加一份 Cell 即能得到选档输入，无独立模型描述下载。

- [x] **Step 1:** 先为三种用途编写往返、损坏、截断、错版本、越界表项、循环父级和缺依赖用例。保留未分区和远景语义。
- [x] **Step 2:** 写入带版本、平台、用途和依赖的入口，生成可独立读取的层级索引。按有效观察范围扩充分区边界，保持稳定身份与必要的共同驻留关系。
- [x] **Step 3:** 按组件组合批量编码，模型、规则、覆盖和资源引用使用局部表。完成大小、索引、身份与引用校验后才交付整份解码结果，提供安装重映射输入。
- [x] **Step 4:** 运行 `cargo test --release --locked -p falx-runtime -p falx-build --lib`。比较三种产物的过滤、稳定顺序与往返结果，验证不额外取模型描述。记录损坏输入在交付给 World 前被拒绝的证据。
- [x] **Step 5:** 通过后更新本计划的进度和证据，按 C1 负责的文件执行 git-workflow checkpoint。

#### C1 接口与证据（e02ab7c）

- `partition::build_map(source: &Document, registry: &AssetRegistry, platform: CookPlatform, purpose: Purpose, revision: &str, inputs: &BTreeMap<u32, ResolvedInput>) -> Result<BuiltMap>` 接收按文件持久 ID 解析的输入。增量版 `build_map_incremental` 多接收 `previous: &BTreeMap<AssetUid, CellBuild>`，只返回需重新编码的 Cell 和完整的入口、层级、依赖、复用信息。
- A 传 `ResolvedInput.model` 的逻辑 UID、有效版本、局部包围盒、默认槽、各档几何 UID、绘制段槽和单档例外，以及 `overrides`。B 传 `rule` 的指标、入口档、分界、滞回和预取比例，以及实例 `range` 和 `multiplier`。旧源由 `cook::map::resolve_inputs` 与 `project_geometry` 投影。旧位置材质和空槽留在 Record，末档原始阈值也保留。
- `world_format::cell_codec::MapEntry::decode(&[u8])` 读取 v5 入口，`decode_cell(&self, uid: AssetUid, bytes: &[u8]) -> Result<DecodedCell>` 和 `decode_hierarchy(&self, bytes: &[u8])` 各自核对入口哈希。安装按 `batches` 的行号取同序 `cell.entities`、`instances`，将模型、规则、覆盖局部号重映射一次。运行时注册、引用释放和实际选档归 A/B/D 集成。原 `WorldManifest::decode`、`CellAsset::decode` 可读新文件的兼容投影，取不到共享表。旧 v3 缓存失效。
- 初次针对 2400 米上限的基线测试复现截断。共享目录首次命中其他工作树二进制的 0 项结果已排除。按用户更新清除四项目录覆盖，后续验证使用 `E:/_Code/FalxEngine-KS/.worktree/ecs-world-streaming-v2-c-cook/target/release/`。

- 最终运行 `cargo test --release --locked -p falx-runtime -p falx-build --lib`，54 + 362 项通过，0 失败。分区 6 项覆盖三用途、编辑子树、手动与自动、常驻、重复放置、HLOD、2400 米范围。塔楼两个 Cell 中同一逻辑定义分别为局部 0 与 1，四档几何可达且逻辑 UID 不在下载依赖中，倍率 1/2 和覆盖完整。检查旧版本、截断、损坏、缺模型和依赖、越界号、缺槽与自环会返回错误。这里只验证交付前拒绝，未操作客户端 World。

### Task 2: C2 版本缓存与独立 Play 构建

**Files:**
- Modify: `engine/tools/resource-build/store.rs`
- Modify: `engine/tools/cli/project_server.rs`
- Modify: `engine/tools/cli/project_server/documents.rs`
- Modify: `engine/tools/cli/release.rs`
- Create: `engine/tools/cli/project_server/map_cache.rs`、`engine/tools/cli/project_server/map_cache/tests.rs`
- Test/Verify: `cargo test --release --locked -p falx-build -p falx-runtime -p falx-cli`

**Acceptance:** 未变化时读取命中，跨区修改影响旧新区和依赖，单 UID 缺失可定向回源。并发 Play 互不覆盖且不改变正式入口。

- [x] **Step 1:** 准备冷构建、连续打开、同区和跨区改动、全局设置变化、两次并发 Play 及写入失败用例。记录读写集合、源文件和入口哈希。
- [x] **Step 2:** 用工程、地图、平台、用途、输入依赖和格式版本定位缓存。索引产物 UID 的归属和版本，区分局部失效与全图失效，禁止逐地图试分区。
- [x] **Step 3:** 支持基准版本与未保存差量生成独立 Play 入口。校验权限和冲突，写完依赖原子公布清单，失败时保留上一完整版本。检查发布可达性和原有传输策略。
- [x] **Step 4:** 运行 `cargo test --release --locked -p falx-build -p falx-runtime -p falx-cli`。验证构建命中、写入范围、并发隔离、重试、只读失败与导出。报告缓存布局、协议、网络读取和产物哈希证据。
- [x] **Step 5:** 通过后更新本计划的进度和证据，按 C2 负责的文件执行 git-workflow checkpoint。

#### C2 接口与实测

- `POST /api/project/map` 接收 `project_id, revision, map, platform, purpose`，用途为 `edit | play | release`。Play 可附 `upsert: Record[]` 和 `delete: u32[]`，按文件持久 ID 合并，删除子树需列全待删除 ID。返回 `version, entry, hit, encoded, written`。版本不符 409，只读或正式构建提交差量 403。只读冷构建写内存。
- `GET /api/project/map/{version}/{uid}` 读取索引内的入口、层级或 Cell，沿用 FLXZ、ETag 和 no-store。地图清单的 revision 是构建输入版本，HTTP 路径取回执 version。旧 `/.falx/cache/{platform}/{uid}.fcook` 路由通过入口反查表或归属文件定位发布用途的当前地图，不能代替版本化 URL。
- 工程 `.falx/cache/maps-v5/` 下，`inputs` 保存旧几何的轻量投影，`objects` 按未压缩内容 SHA-256 寻址，`owners` 记录正式产物 UID 对应的地图。完整依赖写好后发布 `versions/{version}.json`，最后原子替换 `heads/{platform}/{purpose}/{map}` 或独立的 `play/{input}`。输入包含工程、地图、平台、用途、设置、源哈希、差量、Cooker 与格式版本，命中另校验依赖版本。工程索引由打开工程、保存或显式刷新更新。未命中会解析、分区本地图并核对 Cell 输入，仅重编码失效项。缺失对象按索引回到所属地图，旧工程版本缺件拒绝混用。
- 复现采用本工作树默认 target，清除 `CARGO_TARGET_DIR`、`CARGO_BUILD_TARGET_DIR`、`CARGO_BUILD_BUILD_DIR`、`FALX_TEST_TARGET_DIR` 并把 TEMP/TMP 设到工作树 `build/verification/ecs-v2-c-cook/`。运行 `cargo test --release --locked -p falx-build -p falx-runtime -p falx-cli -- --nocapture`，510 通过、0 失败、14 默认忽略（12 个城市专项、DXC、重新生成样例）。`map_versions_isolate_play_incremental_and_repair` 输出完整哈希和读写清单。每次测试的临时工程目录不同，版本号包含工程身份。
- 本轮 TCP 请求只读入口 `463bf76b-cd1b-50cc-987e-a49c6a080bd5` 和 Cell `3532b590-3244-54e7-a6a1-522c7f845078`，由 Cell 取得内置立方体模型，未发模型描述请求。四档塔楼用显式参数做二进制往返。服务端冷导入旧 glTF 时如无投影会读原几何。并发 Play 读回 x=11 与 x=23，源 SHA-256 `c0719dc19e16e9ed73c9146b22c7482581fb55f6ffa7878ce6d3845d6c1aaff1` 和正式入口均未改变。删除单个 Cell 后回源内容哈希 `25c0dbd63417f1654782aa223311598b1e03097d35415d87fa9b4325c4344711`。阻断版本索引写入返回 500，旧入口保持可读，恢复写入后复用已写对象重试成功。

| 操作 | 编码 Cell 数 | 写入内容对象数（含入口和层级） | 版本 SHA-256 前 16 位 |
|---|---:|---:|---|
| 冷构建 | 4 | 6 | 6be5f2e63a658008 |
| 连续打开及重启 | 0 | 0 | 6be5f2e63a658008 |
| 同区移动 | 1 | 3 | 8c056c0eebb73a8f |
| 跨区移动 | 2 | 4 | 478b0b72f51e466c |
| 更改默认分区范围 | 3 | 4 | 9cad2b4a9004e216 |
| 两次并发 Play | 各 1 | 各 3 | 720f528460e79b2e、75ca758f8f628970 |
| 写入失败后重试 | 1 | 0 | 4ca0a9047c0d607c |

单独复跑 `project_server::map_cache::tests::map_versions_isolate_play_incremental_and_repair` 并读取临时版本索引中的入口哈希，1 项通过。冷构建与重开同为 `9ac7c85f4e0017760a9ccf2a648f904c0c7276083102eb39bc9326c387ba916c`。并发 Play 分别为 `805c6c4368c4d2f1ed696b814b4e96d0533084ed0b36dcbfc78fc285be250827` 和 `d161df590cb6b624c1d867e72e8672d20179b9d197a5d29f7e3e696be92a2af8`。

#### 集成边界

`release.rs` 将入口、层级和 Cell 加入云发布对象表，递归遍历资源依赖。`cook::map::package_inputs(&mut BuiltMap)` 消费完整 Cell 字节，输出带依赖的 `Vec<PakV3Input>`，层级另存。三种平台参数均已用内存 PakV3Writer、PakMount 验证入口、Cell 和延后几何可读。通用 `pak.rs`、`project_assets.rs`、常规 `cook_closure` 的兼容调用迁移仍归集成。未运行真实云签发部署、设备启动、A/B 注册与复用、D 挂卸回滚、F 编辑端 Play 或百万城市场景联测。
