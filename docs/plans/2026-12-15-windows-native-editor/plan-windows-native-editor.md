# Windows Native Editor Implementation Plan

> **For agentic workers:** REQUIRED SKILL: Use implement to execute this plan task-by-task. Respect the handed-off git_state: inherit prepared, otherwise prepare; use git-workflow for checkpoint/finalize. Steps use checkbox (`- [x]`) syntax for tracking.

**Goal:** 交付默认 Release 的双后端 Windows 客户端，加载内部服务器 UI 并本地原生渲染。

**Scope Source:** `docs/scope/2026-12-15-windows-native-editor.md`

**Architecture:** WebView2 复用工作台，受限的桥连接本机 Rust 会话和原生视口。工程服务提供版本与 PC 资产、可信 Shader。

**Tech Stack:** Win32, Rust, wgpu, WebView2, React

**Verification:** cargo test -p falx-cli，npm run editor:typecheck，.\\build_editor.ps1

---

### Task 1: 工程协议与资源

**Files:**
- Modify: `engine/tools/cli/project_server.rs`
- Create: `engine/tools/cli/native_project.rs`
- Test/Verify: `cargo test -p falx-cli`

**Acceptance:** 验证冲突、PC 缓存与原生 Shader 响应，已有 Web API 兼容。

- [x] 先记录现状并建立失败用例。验证冲突、PC 缓存与原生 Shader 响应，已有 Web API 兼容。
- [x] 补齐版本协商和文件版本保护，限定长期缓存，区分原生 Shader 目标与信任。
- [x] 运行 cargo test -p falx-cli，核对上述验收结果并记录回归及硬件限制。
- [x] Git checkpoint 通过 git-workflow 仅提交本单元，保留验证证据。

### Task 2: 宿主与编辑会话

**Files:**
- Modify: `engine/editor/ui/src/App.tsx`
- Create: `engine/launchers/editor-win/main.rs`
- Test/Verify: `build_editor.ps1`

**Acceptance:** 验证单一原生会话、重连保护、视口输入、两种后端、弹窗和远程 UI。

- [x] 先记录现状并建立失败用例。验证单一原生会话、重连保护、视口输入、两种后端、弹窗和远程 UI。
- [x] 复用 Rust 预览及工程语义，绑定本机窗口的导航、尺寸和焦点。增加受限的宿主桥、连接页及构建脚本。
- [x] 运行 cargo test -p falx-cli，npm run editor:typecheck，.\\build_editor.ps1，核对上述验收结果并记录回归及硬件限制。
- [x] Git checkpoint 通过 git-workflow 仅提交本单元，保留验证证据。

工程协议验证（2026-12-15）：版本冲突测试在原服务上返回 400 且写入文件，修改后返回 409 并保持原文件。cargo test --locked -p falx-cli 通过 15 项，忽略 1 项重建示例任务。验证两个原生目标与签名篡改拒绝。客户端缓存留给宿主阶段验证。

宿主验证（2026-12-15）

- 初始仓库没有 falx-editor-win 包。新增后用 build_editor.ps1 默认配置及 -Debug 构建。Release 产物通过独立 WebView2 测试配置连接静态工程和 Vite。后者使用 build/verification 内的工程副本。
- native-editor.test.mjs 验证同一视口持续呈现、无 editor-runtime WASM、PC 资源加载、同时弹出两个工具窗、Profiler 持续采集、正交视图、整页重载后原会话继续。静态入口为 no-store，带哈希的 JS 为 immutable，PC 文件的正确 If-None-Match 返回 304。
- 人工脚本通过 WebView2 驱动新增方块、将 X 设为 2、撤销到 0、重做到 2。刷新后仍为 2 且未保存。保存后改为 3，在重启确认中保存，重新打开为 3。另一次修改时外部修改同一文件，保存响应为 409，远端文件未被覆盖，X 为 4 且仍未保存。
- 宿主依赖的签名、版本检查与渲染目标均在本地测试。未覆盖真实异地 VPN、混合 DPI 热拔屏、主动移除 GPU、全套资产编辑器功能和自定义 Shader 的实机热替换。页面侧部分需要立即返回结果的旧编辑命令仍同步读取，宿主通过异步 deferral 把命令交给会话线程。
- 实测损坏的 recent 记录会令启动页按钮始终禁用。修复后通过 native-editor.test.mjs 回归，同样的损坏记录回退到 127.0.0.1:8810 和 DX12，重新连接、双窗口和重载均成功。
