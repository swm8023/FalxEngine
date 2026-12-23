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
- Modify: `engine/tools/cli/project_assets.rs`、`engine/tools/cli/cli.rs`、`engine/launchers/native/native_launcher.rs`、`engine/launchers/android/android_launcher.rs`、`engine/runtime/application/browser.rs`、`engine/tools/ue_import_office.py`、`engine/tools/ue_office_cinematic.py`、`engine/tools/ue_office_mobile.py`、`engine/tools/gameplay-ui.test.mjs`、`engine/tools/browser.test.mjs`、`engine/tools/host.test.mjs`、`docs/wiki/engine/architecture.md`、`docs/wiki/engine/gameplay-and-ui.md`、`docs/wiki/engine/asset-loading.md`
- Test/Verify: `cargo test --workspace --locked`

**Acceptance:** 示例与书房生成器输出有效，四端清单与依赖正确。按规格逐项记录证据和环境限制。

- [ ] **Step 1:** 检查各启动器的旧默认值及动态资源扫描，增加过滤与共享依赖测试。
- [ ] **Step 2:** 统一发布与 Play 筛选规则，更新启动清单、生成工具及验证夹具。运行 npm run test:host、npm run test:browser、node --test engine/tools/gameplay-ui.test.mjs 及 Python 生成器测试。核对双编辑器与四端启动，实测受限则记下缺口，同步 wiki。
- [ ] **Step 3:** 运行 `cargo test --workspace --locked`，检查上述结果及回归，记录实际输出。
- [ ] **Step 4:** git-workflow checkpoint，检查差异后提交已验证单元并记录结果。
