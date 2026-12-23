# ECS World and component persistence Implementation Plan

> **For agentic workers:** REQUIRED SKILL: Use implement to execute this plan task-by-task. Respect the handed-off git_state: inherit prepared, otherwise prepare; use git-workflow for checkpoint/finalize. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** 让场景和 UI 在编辑、保存和运行时共享可注册的 ECS 组件定义。
**Scope Source:** `docs/scope/2026-12-23-ecs-world-and-component-persistence.md`
**Architecture:** 从编辑态 ECS 生成确定性实体文档。Play 与导出共用过滤和引用规则。脚本与 UI 以挂载实例区分状态。
**Tech Stack:** Rust、Bevy ECS、派生宏、Rhai、Taffy、React、TypeScript、Python。
**Verification:** cargo test --workspace --locked、npm run editor:typecheck、编辑器交互和发布验收。
---

### Task 1: 组件注册与实体文档

**Files:**
- Create: `engine/runtime/ecs/document.rs`、`engine/macros/component/lib.rs`
- Modify: `Cargo.toml`、`engine/runtime/Cargo.toml`、`engine/runtime/ecs/ecs.rs`
- Test/Verify: `cargo test -p falx-runtime document`

**Acceptance:** 持久字段往返，冲突、环、重复 ID、旧版本、缺失引用失败，EditorOnly 子树剔除。

- [x] **Step 1:** 先运行三库基线，在 document 测试中读乱序实体、复制树及编辑专用引用，确认旧实现不具备契约。
- [x] **Step 2:** 实现 FalxComponent、类型化注册表、稳定 ID 与共享文档编解码、引用访问和目标过滤。
- [x] **Step 3:** 运行 `cargo test -p falx-runtime document`，检查上述结果及回归，记录实际输出。
- [x] **Step 4:** git-workflow checkpoint，检查差异后提交已验证单元并记录结果。


基线三库 236 个测试通过。新增文档用例先因缺少 Document 编译失败，完成后 `cargo test --offline -p falx-runtime document` 通过 3 项。

### Task 2: 场景、UI 与构建格式

**Files:**
- Create: `engine/tools/resource-build/tests/ecs_document.rs`
- Modify: `engine/tools/resource-build/project.rs`、`engine/runtime/fileloader/cooked.rs`、`engine/runtime/fileloader/ui_asset.rs`、`engine/runtime/scene/scene.rs`、`engine/runtime/ui/loader.rs`、`engine/tools/resource-build/cook.rs`、`engine/tools/resource-build/registry.rs`、`engine/runtime/fileloader/streamer.rs`、`examples/pbr/assets/scenes/main.scene.toml`、`examples/small-scene/assets/scenes/main.scene.toml`
- Test/Verify: `cargo test -p falx-build --test ecs_document`

**Acceptance:** 场景与 UI 从新格式实例化，旧入口被拒，依赖按目标解析。

- [x] **Step 1:** 以源格式、Cooked 和组件数据一致性为断言。先检查原固定字段读写。
- [x] **Step 2:** 注册已有类型，替换场景与 UI 传输结构并更新夹具和受控示例。保留渲染和输入语义。
- [x] **Step 3:** 运行 `cargo test -p falx-build --test ecs_document`，检查上述结果及回归，记录实际输出。
- [x] **Step 4:** git-workflow checkpoint，检查差异后提交已验证单元并记录结果。


初始用例缺少新格式字段。修正嵌套空值和浮点往返后，`cargo test --offline -p falx-runtime -p falx-build` 通过，含 7 个受控资产的往返、书房漫游和运行库 178 个单元测试。

### Task 3: 脚本实例与 UI 多挂载

**Files:**
- Create: `engine/runtime/gameplay/properties.rs`
- Modify: `engine/runtime/gameplay/session.rs`、`engine/runtime/gameplay/rhai_host.rs`、`engine/runtime/application/application.rs`、`engine/runtime/ui/components.rs`、`engine/runtime/ui/interaction.rs`、`engine/runtime/ui/layout.rs`、`engine/tools/resource-build/tests/college_roam.rs`、`examples/college-office/scripts/roam.rhai`、`examples/college-office/assets/ui/roam.ui.toml`、`examples/gameplay-ui-demo/project.toml`
- Test/Verify: `cargo test -p falx-runtime -p falx-build`

**Acceptance:** 同脚本状态独立，参数和 UI 事件指向所属实例，切图与故障恢复可用。

- [x] **Step 1:** 检查既有 GameMode、页面重挂载及 on_stop 测试，新增同名控件和脚本重复挂载断言。
- [x] **Step 2:** 实现属性声明、稳定挂载键、定向事件和生命周期，移除单宿主和特殊场景绑定，更新双场景示例。
- [x] **Step 3:** 运行 `cargo test -p falx-runtime -p falx-build`，检查上述结果及回归，记录实际输出。
- [x] **Step 4:** git-workflow checkpoint，检查差异后提交已验证单元并记录结果。


重复挂载用例在单宿主下日志为空。实现后运行库 180 项、构建库 30 项和相关集成测试全部通过，含脚本属性默认值、双实例按钮与禁用、书房 UI、切图状态和运行时异常。

### Task 4: 编辑事务和预览

**Files:**
- Create: `engine/editor/ui/src/panels/ComponentInspector.tsx`
- Modify: `engine/editor/project/project.rs`、`engine/editor/service/editor_service.rs`、`engine/editor/web/editor_web.rs`、`engine/editor/asset_ops.rs`、`engine/launchers/editor-win/commands.rs`、`engine/editor/ui/src/core/engineBridge.ts`、`engine/editor/ui/src/core/wasmBridge.ts`、`engine/editor/ui/src/core/editorStore.ts`、`engine/editor/ui/src/core/types.ts`、`engine/editor/ui/src/core/mockBridge.ts`、`engine/editor/ui/src/panels/InspectorPanel.tsx`、`engine/editor/ui/src/panels/HierarchyPanel.tsx`、`engine/editor/ui/src/panels/ContentBrowserPanel.tsx`
- Test/Verify: `cargo test -p falx-editor && npm run editor:typecheck`

**Acceptance:** 可排序、复制、编辑组件、撤销重做、单击 UI 预览，预览不写回。

- [x] **Step 1:** 验证复制子树、迟到保存和只读 UI 的现有行为，补组件编辑与层级测试。
- [x] **Step 2:** 编辑态实体直接参与事务，派生界面快照并隔离预览。Web 和桌面桥接共用命令。
- [x] **Step 3:** 运行 `cargo test -p falx-editor && npm run editor:typecheck`，检查上述结果及回归，记录实际输出。
- [x] **Step 4:** git-workflow checkpoint，检查差异后提交已验证单元并记录结果。


编辑器初检有 59 个旧字段和命令错误，接入编辑态 World 后 `cargo test --offline -p falx-editor` 通过 15 项。追加了保存提交后改名、撤销及重做测试。`cargo check --offline -p falx-editor --features native-editor --tests` 与 `npm run editor:typecheck` 通过。界面实测在下一单元进行。

### Task 5: 发布、生成工具与综合验证

**Files:**
- Modify: `Cargo.toml`、`Cargo.lock`、`engine/gameplay/abi.rs`、`engine/gameplay/lib.rs`、`engine/runtime/gameplay/api.rs`、`engine/runtime/fileloader/release.rs`、`engine/launchers/web/host/engine.js`、`engine/tools/cli/release.rs`、`engine/tools/cloud-player.test.mjs`、`engine/tools/pc-vulkan.test.mjs`、`engine/tools/zip-test-utils.mjs`
- Modify: `engine/tools/cli/project_assets.rs`、`engine/tools/cli/cli.rs`、`engine/launchers/native/native_launcher.rs`、`engine/launchers/android/android_launcher.rs`、`engine/runtime/application/browser.rs`、`engine/tools/ue_import_office.py`、`engine/tools/ue_office_cinematic.py`、`engine/tools/ue_office_mobile.py`、`engine/tools/gameplay-ui.test.mjs`、`engine/tools/browser.test.mjs`、`engine/tools/host.test.mjs`、`engine/tools/android.test.mjs`、`engine/tools/optics.test.mjs`、`engine/tools/ecs_scene.py`、`engine/runtime/fileloader/native_stream.rs`、`engine/tools/cli/project_server.rs`、`docs/wiki/engine/architecture.md`、`docs/wiki/engine/gameplay-and-ui.md`、`docs/wiki/engine/asset-loading.md`
- Test/Verify: `cargo test --workspace --locked`

**Acceptance:** 示例与书房生成器输出有效，四端清单与依赖正确。按规格逐项记录证据和环境限制。

- [x] **Step 1:** 检查各启动器的旧默认值及动态资源扫描，增加过滤与共享依赖测试。
- [x] **Step 2:** 统一发布与 Play 筛选规则，更新启动清单、生成工具及验证夹具。运行 npm run test:host、npm run test:browser、node --test engine/tools/gameplay-ui.test.mjs 及 Python 生成器测试。核对双编辑器与四端启动，实测受限则记下缺口，同步 wiki。
- [x] **Step 3:** 运行 `cargo test --workspace --locked`，检查上述结果及回归，记录实际输出。
- [x] **Step 4:** git-workflow checkpoint，检查差异后提交已验证单元并记录结果。

原测试确认旧实现把所有 UI 和脚本作为发布根。新增四目标测试要求仅编辑器引用的 UI 不出现在包、启动清单或路由里，运行时动态引用则保留。

#### 综合验收记录

| 验收项 | 证据 |
| --- | --- |
| 注册新组件 | `document_registration` 验证字段描述、范围、可选值、临时字段和重复注册。编辑器操作覆盖添加、移除和撤销现有注册类型。 |
| 顺序与身份 | `document_orders_and_filters`、`scene_and_ui_roundtrip` 与编辑器事务用例覆盖乱序输入、稳定 ID、同级排序及重载。 |
| 无效数据 | `document_rejects_invalid_geometry`、`reject_obsolete_and_invalid` 和未知嵌套字段测试拒绝非法文档及旧格式。 |
| 编辑事务 | 复制子树、内部引用重映射、延迟保存、改名和撤销测试通过。实操取消删除被引用的 HUD 实体和 UI 组件后未变脏。 |
| 预览隔离 | 书房预览切回场景后，选中项和脚本速度保持。Play 前后对比场景文件字节。光学夹具等待 WebGPU 管线就绪再检查近景、远景与复位。 |
| UI 多实例 | 同一布局的多个实例按各自索引、焦点和命中路由收发事件。在预览和 Play 之间切换时按图集身份刷新字形缓存。 |
| 脚本实例 | 双实例操作、禁用、调序和撤销通过。玩法用例验证异常暂停、脚本修复后重新启动，以及切图保留会话数据。 |
| EditorOnly | 验证编辑态保留、运行态过滤、悬空引用报错，并对比四端清单与包内的可达资产。 |
| 大学书房 | 使用本地美术源在独立目录生成桌面和移动版。两者各有 741 个实体和 616 处光照贴图引用。相机为 #1，Tour UI 为 #740，Tour Controller 为 #741。原有本机工程未覆盖。 |
| 端到端加载 | 标题和竞技场双向切换、停止后恢复未保存场景与撤销记录通过。各平台运行范围见下文。 |

#### 与主线集成

主线在本次实施期间加入了签名发布和独立的 Rhai 模块。同步后在 `engine/gameplay/abi.rs`、`engine/gameplay/lib.rs`、`engine/runtime/gameplay/api.rs` 和 Web 宿主中把接口更新到第 2 版。独立模块可以读取挂载实体、实例属性和该实例的 UI。更新 `engine/tools/cli/release.rs` 及发布清单的版本校验，按组件依赖和脚本默认值生成资源路由。编辑器服务器的场景缓存同时跟踪脚本默认值变化。

#### 平台实测

| 环境 | 结果与范围 |
| --- | --- |
| Web 编辑器 | 完整书房加载 741 个实体。读取相机、UI 和速度，重复挂载脚本，禁用、调序、撤销，修改并还原速度。预览、Play、H 隐藏和 Stop 后核对场景文件未改写。 |
| Windows 编辑器 | DX12 和 WebView2 分别验证三实体小场景、741 实体完整书房。高负载下首次冷加载 3 个资源请求超时。缓存建立后重开，编辑态和 Play 均为 470 个资源就绪、零失败。568 像素宽视口的提示已缩短，复位按钮与操作说明完整可见。展开和收起性能面板后再 Stop，源文件未变。 |
| Web 发布 | 玩法示例以独立服务器启动，标题 UI 可交互，切图后保留玩家名和难度。 |
| Windows DX12 / Vulkan 发布 | 分别解压独立包，在 RTX 5070 上运行各自的可执行文件。两个后端均记录了 `TITLE_STARTED`，离屏帧包含 1042 种颜色，连续帧变化且管线预热完成。 |
| Android 发布 | 在 PA2373 上保留已有应用，改用独立包名安装本次迭代较早的 ECS 玩法示例。核对 APK 摘要、`TITLE_STARTED` 与 Vulkan 2800×1968 出帧，卸载并确认测试包已移除。主线合并后重新导出了 APK，未重复装机。书房移动版验证资产和挂载关系，未在手机上运行。 |

#### 自动验证与复测

- `cargo test --workspace --offline --locked --no-fail-fast --jobs 4` 覆盖 14 个 Falx 包，307 项通过，零失败，文档测试通过。7 项默认忽略中另行运行了 5 项 DXC 和 1 项 DX12 设备测试，全部通过。唯一未运行的用例会重写仓库中的示例，改用独立目录验证生成器和实际示例。
- 初次并发构建期间文档测试无法解析依赖。又在最小工程复现了 Cargo 把字面量成员目录下已排除的依赖重新当作工作区成员的问题。4 个内联 Bevy 示例需要裁掉的功能。保留原有排除清单，使用只匹配 runtime 的路径模式，离线更新锁文件。仅移除了不再可达的依赖，未修改内联源码。
- `npm run editor:typecheck`、`npm run editor:build`、27 项 Python 测试、`npm run test:host` 的 9 项、`node --test engine/tools/gameplay-ui.test.mjs` 的 2 项及光学预览回归通过。单独用浏览器在书房小场景中添加、撤销、保存、重开和移除 EditorOnly。挂标记时按 H 前后机位条区域逐像素相同，移除标记后 H 隐藏机位条。两次均保留独立 UI。
- `node --test engine/tools/cloud-player.test.mjs` 在本机通过。命中脚本默认值引用的 UI，EditorOnly 独占的 UI 未出现。独立玩法模块收到对应 UID，版本固定、增量更新、离线重开和跨地图状态均已验证。
- 完整发布构建曾超过 3 分钟的测试时限。本机在导出验证中传入 `FALX_TEST_BUILD_EXTRA_MS=900000`。默认时限与界面、渲染断言保持不变。

- `npm run test:browser` 初跑 6 项通过，1 项仍在等待旧版导出提示，另 1 项缺少模型环境变量而跳过。更新完整包提示断言后单独重跑工作台用例通过。指向独立书房中的 Pioneer-Lite-Action.glb，按虚拟列表的可见范围滚动到目标片段，补跑骨骼导入及预览通过。浏览器 8 个用例合计全部通过，包含 187 段动画、50 个关节、模型切换和暂停姿态保持。
- `npm run test:vulkan` 验证了多包小场景和 PBR 示例的导出与原生渲染。`npm run test:android` 验证编辑器和 CLI 的资源包一致，三份 APK 的 ARM64 NativeActivity、16 KiB 对齐、签名、启动清单版本及 ECS 场景设置均通过。未覆盖已有手机应用。
- 实施计划与 wiki 校验通过。对照本次差异逐段检查 Rust 格式，`git diff --check` 通过。仓库整体 `cargo fmt --all --check` 在嵌套工作树解析内联依赖时受外层工作区影响，按包运行仍报告已有格式差异，保留任务外代码原样。
