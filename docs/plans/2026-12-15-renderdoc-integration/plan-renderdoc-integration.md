# RenderDoc Implementation Plan

> **For agentic workers:** REQUIRED SKILL: Use implement to execute this plan task-by-task. Respect the handed-off git_state: inherit prepared, otherwise prepare; use git-workflow for checkpoint/finalize. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** 用场景工具栏控制原生视口抓帧和重启偏好。

**Scope Source:** `docs/scope/2026-12-15-renderdoc-integration.md`

**Architecture:** 宿主检查 RenderDoc 状态，渲染线程管理一次捕获。跟踪本次实际产物，避免误用旧文件。

**Tech Stack:** Rust, RenderDoc API, wgpu, React

**Verification:** cargo test -p falx-editor-win，npm run editor:typecheck，DX12/Vulkan 捕获回放

---

### Task 1: 开关和目标帧

**Files:**
- Modify: `engine/editor/ui/src/panels/SceneToolbar.tsx`
- Create: `engine/launchers/editor-win/renderdoc.rs`
- Test/Verify: `cargo test -p falx-editor-win`

**Acceptance:** 验证缺少工具、取消、未保存、帧未呈现、目标变化和真实捕获回放。

- [ ] 先记录现状并建立失败用例。验证缺少工具、取消、未保存、帧未呈现、目标变化和真实捕获回放。
- [ ] 绑定本机偏好和重启保护，接入当前帧命令记录、标记、呈现与文件查询。
- [ ] 运行 cargo test -p falx-editor-win，npm run editor:typecheck，DX12/Vulkan 捕获回放，核对上述验收结果并记录回归及硬件限制。
- [ ] Git checkpoint 通过 git-workflow 仅提交本单元，保留验证证据。
