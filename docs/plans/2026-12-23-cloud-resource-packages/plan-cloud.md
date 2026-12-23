# 云资源包 Implementation Plan

> **For agentic workers:** REQUIRED SKILL: Use implement to execute this plan task-by-task. Respect the handed-off git_state: inherit prepared, otherwise prepare; use git-workflow for checkpoint/finalize. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** 让四个导出目标支持与工程服务绑定、优先使用持久缓存的云包，保留完整包。

**Scope Source:** docs/scope/2026-12-23-cloud-resource-packages.md

**Architecture:** 导出时将工程服务器绑定进宿主，启动清单标识资源模式。原生按 UID 从缓存或工程服务器读取，浏览器经同源服务转发并持久缓存。两条路径均使用已有异步依赖调度。

**Tech Stack:** Rust、ureq、WASM、IndexedDB、React、TypeScript、Playwright、ADB。

**Verification:** Cargo 单元测试、编辑器类型检查、Windows 两后端、Web 与 Android 真机冷热启动及服务器请求日志。

---

### Task 1: 导出绑定、缓存和平台接入
**Files:**
- Create: `engine/runtime/fileloader/cloud.rs`, `engine/launchers/web/host/cloud-cache.js`
- Modify: `engine/runtime/Cargo.toml`, `Cargo.lock`, `engine/runtime/fileloader/fileloader.rs`, `engine/runtime/fileloader/native_stream.rs`, `engine/runtime/fileloader/ui_asset.rs`, `engine/runtime/application/browser.rs`
- Modify: `engine/tools/cli/cli.rs`, `engine/tools/cli/project_assets.rs`, `engine/tools/cli/export.rs`, `engine/tools/cli/android_build.rs`, `engine/tools/cli/web_build.rs`, `engine/tools/cli/project_server.rs`
- Modify: `engine/launchers/native/native_launcher.rs`, `engine/launchers/android/android_launcher.rs`, `engine/launchers/web-server/web_server.rs`, `engine/launchers/web/host/engine.js`
- Test: `engine/tools/cli/cli.rs`, `engine/runtime/fileloader/cloud.rs`, `engine/launchers/web-server/web_server.rs`

**Acceptance:** 完整包兼容，云端只读，服务器构建后固定。缓存命中无上游读取，损坏恢复。

- [x] **Step 1:** 添加 CLI 参数测试，运行 `cargo test -p falx-cli cloud` 确认现有解析器拒绝云选项。
- [x] **Step 2:** 实现构建绑定和清单，分离云包导出与本地资源打包，接入原生和 Web 宿主。用缓存损坏、并发、地址隔离和冲突测试覆盖新分支。
- [x] **Step 3:** 运行 `cargo test --locked -p falx-runtime -p falx-cli -p falx-web-server`，验证资源与导出用例通过并核查四端编译。
- [x] **Step 4:** Git checkpoint 提交加载和构建实现。

### Task 2: 导出交互、端到端验证和使用说明
**Files:**
- Modify: `engine/editor/ui/src/components/ExportDialog.tsx`, `engine/editor/ui/src/core/engineBridge.ts`, `engine/editor/ui/src/core/wasmBridge.ts`, `engine/editor/ui/src/shell/HeaderBar.tsx`
- Modify: `docs/wiki/engine/asset-loading.md`, `docs/wiki/engine/gameplay-and-ui.md`
- Verify: `examples/gameplay-ui-demo/project.toml`, `engine/tools/host.test.mjs`

**Acceptance:** 地址可预填和修改，导出后不可覆盖。跨平台验证首次、重复、缺失、损坏、断网与切换地图。

- [x] **Step 1:** 检查现有导出弹窗只提供平台和 Profiler，增加云包选项与服务器输入，执行 `npm run editor:typecheck` 和生产构建。
- [x] **Step 2:** 用示例工程运行四目标 `falx-cli export`，对比完整包与云包文件、请求日志、缓存与画面，验证 A/B 绑定、断网重试、脚本和地图切换。
- [x] **Step 3:** 更新文档，运行 `node C:/Users/suweimin/.agents/skills/wiki/scripts/wiki-tool.mjs validate docs/wiki` 及 `git diff --check`，确认无错误。
- [x] **Step 4:** Git checkpoint 提交交互与验证资料，按既有偏好完成同步和合入。

## 验证记录

2026-12-23 在 `examples/gameplay-ui-demo` 上检查了四种云包和完整包。云包均未带入 `.fpak` 或 `paks.json`。该示例的资源很小，Windows 云包的联网逻辑占用空间超过省下的资源，两个后端各增加约 33 KB。实际收益取决于工程资源量。

| 项目 | 验证结果 |
| --- | --- |
| 导出配置 | 工程地址预填、修改、空值拦截、错误提示、与 Profiler 共用、快捷完整包不沿用云地址均通过。经编辑器 API 实际导出第二个 DX12 云包。 |
| Windows | DX12 和 Vulkan 各首次读取 6 个资源。热启动与离线启动分别新增 0 次读取。两个后端各自的完整包、云包与离线画面逐字节一致。修改启动清单和添加地址参数都遭拒绝。 |
| Web | 从标题进入 Arena 首次读取 9 个不同资源。断开工程服务再切图新增 0 次请求。损坏后仅补拉 1 项，离线缺失后可重试。通过存储不可用、取消、错误摘要和转发范围检查。 |
| Android | 云包首次切图后有 9 条缓存，联网重启和断网重启均可再次进入 Arena。入口截断后显示系统对话框，恢复连接并重试只下载 1 条，标题脚本重新启动。完整包在离线且原云缓存损坏的条件下通过切图。 |
| 同一 UID 更新 | 在工程副本修改场景并重新扫描，客户端复用旧缓存。截断后只请求该场景，收到的摘要与服务端新内容一致。 |
| 自动检查 | Rust 213 项通过、2 项按原测试标记跳过。CLI、宿主、Web 云缓存共 10 项 Node 测试通过。编辑器类型检查、前端生产构建、Windows 原生编辑器检查、Android 交叉编译和 wiki 校验通过。 |
