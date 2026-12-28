# ECS 世界流送 2.0 · G Hierarchy 与 MeshRenderer Inspector Implementation Plan

> **For agentic workers:** REQUIRED SKILL: Use implement to execute this plan task-by-task. Respect the handed-off git_state: inherit prepared, otherwise prepare; use git-workflow for checkpoint/finalize. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** 使层级树反映正在查看的世界，并准确展示每档模型、阈值、材质来源及实际绑定。
**Scope Source:** `docs/scope/2026-12-28-ecs-world-streaming-v2.md`（G1、G2）
**Architecture:** 前端消费 F 的快照、增量事件和选择投影。浏览只改变视图，预览和编辑分别产生独立命令。
**Tech Stack:** React、TypeScript、编辑桥接、Node 测试与浏览器验证
**Verification:** `npm run editor:typecheck`。按[集成约定](README.md)仅复用当前工作树根目录的 `target/`，附各任务的专项证据。

---

### Task 1: G1 运行层级与大树

**Files:**
- Modify: `engine/editor/ui/src/panels/HierarchyPanel.tsx`
- Modify: `engine/editor/ui/src/core/editorStore.ts`
- Modify: `engine/editor/ui/src/core/engineBridge.ts`
- Modify: `engine/editor/ui/src/core/types.ts`
- Create: `engine/editor/ui/src/core/worldHierarchy.test.mjs`
- Test/Verify: `npm run editor:typecheck`

**Acceptance:** 灰色对象单击只选中，聚焦走流送。Play 的增删、重命名、换父级和暂停即时可见，丢序或换世界可恢复。

- [x] **Step 1:** 写入带序号的事件序列用例，覆盖旧世界迟到事件、快照恢复、多实例同文件、禁用订阅和选择还原。
- [x] **Step 2:** 按稳定身份和当前 World 生成树的可见部分，虚拟化长列表。区分流送状态、可见性和只读权限。
- [x] **Step 3:** 分离单击、双击或 F、显式固定。暂停仍消费事件，面板关闭解除订阅，停止恢复原编辑位置与选择。
- [x] **Step 4:** 运行 `npm run editor:typecheck`。运行 node --test engine/editor/ui/src/core/worldHierarchy.test.mjs，记录大树首次传输、单次变更载荷和聚焦请求。
- [x] **Step 5:** 通过后更新本计划的进度和证据，按 G1 负责的文件执行 git-workflow checkpoint。

#### G1 实测和边界

- `engine/editor/ui/src/core/mapClient.ts` 在 `wasmBridge.ts`、`projectRequests.ts` 和 `projectStorage.ts` 的实际启动链路使用 bootstrap、内置 cube 的 root 设置切片和 Map 票据。GET 和只读 Cook 失败有限重试，PUT 由用户显式重试。编辑索引在面板订阅时异步读取，Play 只有运行世界。首次目录没有分区 Cell、组和数据层的工程继续用源文档工作台，Web 可用 `?map=1` 强制 Map。关闭面板释放观察者，仍有选中检查器时保留必要订阅。
- Rust 变更在 `engine/editor/service/{map_session,world_events,editor_changes}.rs` 和 `engine/editor/web/editor_web.rs`。补入目录兼容判定、Cell UID 对照、显隐事件、事务状态和按路径改组件。桌面 `engine/launchers/editor-win/session.rs` 仅在处理 editor_map_reply 命令时让成功挂载的 Map 启动原生帧循环，原 commands.rs 已有四个分派。原生 open 会加载整份场景，故 Map 不调用它。
- `npm run editor:typecheck` 和 `node --test engine/editor/ui/src/core/worldHierarchy.test.mjs engine/editor/ui/src/core/projectRequests.test.mjs` 通过。模拟 100000 行首次 JSON 7655665 B，单行改名 180 B，单轮 JS 应用 95.25 ms 和 0.106 ms，约 105 万行/s。只计内存应用，不含排序、跨桥、渲染或压缩。验证序号缺失、旧实例、动态节点、双放置和 32 行窗口。
- 在工作树 build/verification/ecs-v2-g-ui 内复制 world-streaming-demo，Release CLI 启动 127.0.0.1:19367。Edge WebGPU 单击灰项 NearProp_CrateLeft 850 ms 内 0 个请求，F 后 6 个地图对象读取并挂载。WebView2 DX12 同样单击无地图请求，F 后驻留。两端进入只读运行层级、暂停、停止后恢复 CentralTower_Detail。桌面初次 Shader 尚未就绪时为 0 帧，等待真实驻留后复测。动态创建、改名、换父和销毁由真实 PollHierarchy 测试与 JS 序列分别验证，未在游戏脚本中逐个触发。

### Task 2: G2 共享槽和逐档查看

**Files:**
- Modify: `engine/editor/ui/src/panels/InspectorPanel.tsx`
- Modify: `engine/editor/ui/src/panels/ComponentInspector.tsx`
- Modify: `engine/editor/ui/src/panels/inspector/registerBuiltinCustomizations.tsx`
- Create: `engine/editor/ui/src/panels/inspector/MeshRendererInspector.tsx`
- Test/Verify: `npm run editor:typecheck`

**Acceptance:** 逻辑 Mesh 不随档位改变。每档可查阈值、Geometry、有效槽、来源与回退，当前、目标、预取和就绪独立可见。

- [x] **Step 1:** 使用中央塔和共享样例记录浏览全部与单档时的请求、有效绑定和工程版本。
- [x] **Step 2:** 共享区按稳定槽呈现默认与覆盖。每档用实际使用的槽展示几何和有效材质，标注继承层与特例。
- [x] **Step 3:** 将查看、显式预览、资产编辑与实例覆盖分开。只读禁止写入，恢复默认和撤销走增量命令。
- [x] **Step 4:** 运行 `npm run editor:typecheck`。在 Web 和桌面检查共享、逐档覆盖、重置、撤销和自动切档，确认浏览引起的写入与几何请求均为零。
- [x] **Step 5:** 通过后更新本计划的进度和证据，按 G2 负责的文件执行 git-workflow checkpoint。

#### G2 实测和移交

- G1 提交 `0c0b6ff3dc6f387d0c598e548adf6b4257e83436`。G2 由 `InspectorPanel` 针对 Map 的场景标签挂载 `MapInspector` 和 `MeshRendererInspector`。仅使用 Selected 的 model、component、tiers、range、multiplier 和已提交绑定。未改旧 ComponentInspector 与注册表，以免为逐档查看拉取整份组件、缩略图。资产标签与旧工程仍用现有检查器。Rust 在 Saved 分支从 JSON 值解析 SaveReply，避免带标签枚举中数字 Cell 键丢失类型，导致 PUT 成功后无法确认。
- 本工作树移除四个输出目录环境变量后串行运行 `cargo build --release --locked -p falx-cli -p falx-editor-win`、`cargo test --release --locked -p falx-editor --lib world_events -- --test-threads=1`（1 通过）、`target/release/falx-cli.exe build` 和 `target/release/falx-cli.exe build-editor-win`。前端 `npm run editor:typecheck` 通过。`node --test --test-concurrency=1 "engine/editor/ui/src/**/*.test.mjs"` 通过 48 项，默认跳过的实连单独运行。三份专项 worldHierarchy、projectRequests、meshSlots 共 12 项通过，含共享四档槽 10/20 的重复、换序、缺省、不改源数据和等待重绑。10 万行复测应用 90.05 ms，约 111 万行/s，单行改名 0.067 ms。
- 复现时设置 `FALX_G_UI=1`，`FALX_G_NATIVE` 与 `FALX_G_READONLY` 各取 0 和 1，串行执行 `node --test engine/editor/ui/src/core/mapWorkbench.test.mjs`，使用本机端口 19367 和 19368。Edge WebGPU、WebView2 DX12 各自的读写和只读连接共四组通过。Web 首个地图 POST 注入 503 后重试成功。单击灰项 700 ms 无地图读取，F 后各 6 次并驻留。Play 暂停时可换选，停止恢复塔楼。
- 真实 world-streaming-demo 中 CentralTower_Detail 的逻辑 Mesh `0f49af50-face-53e6-9701-4e87a9a05912` 在自动切档前后不变。浏览三档和全部时，页面记录的工程请求、.fcook 和写入均为 0，工程版本 `5277f0977da1da38ef3a6790acb5da8b72c58f0d7f0fe04e58942682e0e1d2e6` 不变。原三档材质末位 5/4/3，共享 main 改为 6 后三档均为 6，LOD1 单设 7，恢复继承为 6，Ctrl+Z 回到 7。滚轮切至 LOD1 后目标和当前均为 1，预取为空，已提交几何 `d7b6e9ed-5167-5e12-8de7-6ee235e18c49`，材质末位 7，只读为 4。两端保存后版本改变，Web 重开复验共享与例外。显式预览进入模型标签，可写时打开对应材质标签，均未改版本。
- Edge 启动旧样例副本 small-scene、pbr、gameplay-ui-demo、shader-material-v2-demo，兼容工作台分别显示 12、7、7、23 行。只验证这四个样例的 Web 启动。Map 编辑覆盖根地图名称、变换、显隐和材质槽，嵌套放置只读，未迁移旧工作台的任意组件增删和复制操作。跨地图写入仍依赖 F。未覆盖玩法脚本逐项动态变更、持续断网、原生独立资源传输计数和帧像素回读。H 与集成需结合实际工程及 GPU 验证，G 的绑定证据来自 Selected 和页面请求。
