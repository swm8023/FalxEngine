# Cloud Player Implementation Plan

> **For agentic workers:** REQUIRED SKILL: Use implement to execute this plan task-by-task. Respect the handed-off git_state: inherit prepared, otherwise prepare; use git-workflow for checkpoint/finalize. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** 让云包从只读服务加载经过验证的玩法、渲染库和按需项目内容。
**Scope Source:** `docs/scope/2026-12-23-cloud-player.md`
**Architecture:** 启动器绑定来源和公钥，使用签名的发布清单锁定一次运行。资源按摘要缓存，编辑器和独立服务共用读取协议。独立玩法模块通过宿主接口控制世界。
**Tech Stack:** Rust、Rhai、Ed25519、WebAssembly、React、Vulkan、DX12、WebGPU。
**Verification:** Rust 单测、Node 测试、实际四端构建及 Windows 和 Web 示例运行。

**验证记录**

- 使用 `examples/gameplay-ui-demo`。Windows DX12 和 Vulkan 的云包、断网缓存启动和完整包在各自后端输出相同的离屏图像。点击进入第二张地图后记录到 `ARENA_STARTED`。
- Web 发布第二张地图的新脚本后，重新进入标题页只请求清单。新会话切图时只下载该脚本，旧会话仍执行旧版本。断开部署服务后可用缓存启动和切图。
- 可写编辑器和 CLI 生成相同的签名清单。只读工程拒绝构建。损坏临时工程后构建失败，上次成功的清单仍可读。
- Android ARM64 仅在开发机交叉构建，检查完整包、云包和独立 Gameplay ELF。未在设备上安装或运行。
---
### Task 1: 签名发布和只读服务
**Files:**
- Create: `engine/runtime/fileloader/release.rs`
- Modify: `engine/tools/cli/cli.rs`、`engine/tools/cli/project_server.rs`、`engine/runtime/fileloader/fileloader.rs`、`engine/runtime/fileloader/cloud.rs`、`engine/runtime/Cargo.toml`、`Cargo.lock`
- Test/Verify: `cargo test -p falx-runtime release`

**Acceptance:** 用真实临时目录和 HTTP 请求检查清单签名、条件请求、缓存复用、拒绝非法路径与错误摘要。

- [x] **Step 1** 检查现有行为，运行 `cargo test -p falx-runtime release` 作为基线，为新增行为先补失败用例。
- [x] **Step 2** 实现签名清单、内容寻址目录、校验缓存、独立服务和编辑器的只读路由。
- [x] **Step 3** 重跑 `cargo test -p falx-runtime release` 并检查结果。用真实临时目录和 HTTP 请求检查清单签名、条件请求、缓存复用、拒绝非法路径与错误摘要。
- [x] **Step 4** Git checkpoint 仅提交本单元和计划进度。

### Task 2: 独立玩法实现
**Files:**
- Create: `engine/gameplay/Cargo.toml`、`engine/gameplay/lib.rs`、`engine/runtime/gameplay/bridge.rs`
- Modify: `Cargo.toml`、`Cargo.lock`、`engine/runtime/Cargo.toml`、`engine/runtime/gameplay/rhai_host.rs`、`engine/runtime/gameplay/gameplay.rs`、`engine/runtime/gameplay/session.rs`
- Test/Verify: `cargo test -p falx-runtime gameplay`

**Acceptance:** 现有脚本和 UI 事件测试通过，独立模块能实际驱动场景，错误接口被拒绝。

- [x] **Step 1** 检查现有行为，运行 `cargo test -p falx-runtime gameplay` 作为基线，为新增行为先补失败用例。
- [x] **Step 2** 隔离解释器，以值和句柄经版本化接口驱动宿主。构建 DLL、SO 和 WASM，复用内置模式的脚本实现。
- [x] **Step 3** 重跑 `cargo test -p falx-runtime gameplay` 并检查结果。现有脚本和 UI 事件测试通过，独立模块能实际驱动场景，错误接口被拒绝。
- [x] **Step 4** Git checkpoint 仅提交本单元和计划进度。

### Task 3: 云资源构建与各端运行
**Files:**
- Create: `engine/tools/cli/release.rs`
- Modify: `engine/tools/cli/cli.rs`、`engine/tools/cli/android_build.rs`、`engine/tools/cli/export.rs`、`engine/tools/cli/project_assets.rs`、`engine/tools/cli/native_project.rs`、`engine/tools/cli/web_build.rs`、`engine/tools/cli/project_server.rs`、`engine/launchers/native/native_launcher.rs`、`engine/launchers/android/android_launcher.rs`、`engine/launchers/web/host/engine.js`、`engine/launchers/web/host/cloud-cache.js`、`engine/launchers/web-server/web_server.rs`、`engine/editor/ui/src/components/ExportDialog.tsx`、`engine/editor/ui/src/core/wasmBridge.ts`
- Test/Verify: `cargo test -p falx-cli`

**Acceptance:** 独立构建与云包导出产生同一格式，四端云包无内嵌项目，完整包和旧协议继续可用。

- [x] **Step 1** 检查现有行为，运行 `cargo test -p falx-cli` 作为基线，为新增行为先补失败用例。
- [x] **Step 2** 开发机构建 Shader、模块和 Cooked 内容，写完对象后切换签名清单。接入仅构建按钮、CLI、原生启动和 Web 同源加载，覆盖错误处理。
- [x] **Step 3** 重跑 `cargo test -p falx-cli` 并检查结果。独立构建与云包导出产生同一格式，四端云包无内嵌项目，完整包和旧协议继续可用。
- [x] **Step 4** Git checkpoint 仅提交本单元和计划进度。

### Task 4: 运行验证与文档
**Files:**
- Create: `engine/tools/cloud-player.test.mjs`
- Modify: `docs/wiki/engine/architecture.md`、`docs/wiki/engine/asset-loading.md`、`docs/wiki/engine/gameplay-and-ui.md`
- Test/Verify: `node --test engine/tools/cloud-player.test.mjs`

**Acceptance:** 双地图演示冷启动、复用、切图和离线符合预期。Windows 两个后端和 Web 实际运行，Android 仅检查构建结果。

- [x] **Step 1** 检查现有行为，运行 `node --test engine/tools/cloud-player.test.mjs` 作为基线，为新增行为先补失败用例。
- [x] **Step 2** 导出四端产物并启动独立服务，用日志核对请求。检查完整包、编辑器 Play 和 Android ELF 与 APK，记录验证边界和使用方法。
- [x] **Step 3** 重跑 `node --test engine/tools/cloud-player.test.mjs` 并检查结果。双地图演示冷启动、复用、切图和离线符合预期。Windows 两个后端和 Web 实际运行，Android 仅检查构建结果。
- [x] **Step 4** Git checkpoint 仅提交本单元和计划进度。
