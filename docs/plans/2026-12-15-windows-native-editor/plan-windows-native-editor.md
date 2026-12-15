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
- [ ] Git checkpoint 通过 git-workflow 仅提交本单元，保留验证证据。

### Task 2: 宿主与编辑会话

**Files:**
- Modify: `engine/editor/ui/src/App.tsx`
- Create: `engine/launchers/editor-win/main.rs`
- Test/Verify: `build_editor.ps1`

**Acceptance:** 验证单一原生会话、重连保护、视口输入、两种后端、弹窗和远程 UI。

- [ ] 先记录现状并建立失败用例。验证单一原生会话、重连保护、视口输入、两种后端、弹窗和远程 UI。
- [ ] 复用 Rust 预览及工程语义，绑定本机窗口的导航、尺寸和焦点。增加受限的宿主桥、连接页及构建脚本。
- [ ] 运行 cargo test -p falx-cli，npm run editor:typecheck，.\\build_editor.ps1，核对上述验收结果并记录回归及硬件限制。
- [ ] Git checkpoint 通过 git-workflow 仅提交本单元，保留验证证据。

工程协议验证（2026-12-15）：版本冲突测试在原服务上返回 400 且写入文件，修改后返回 409 并保持原文件。cargo test --locked -p falx-cli 通过 15 项，忽略 1 项重建示例任务。验证两个原生目标与签名篡改拒绝。客户端缓存留给宿主阶段验证。
