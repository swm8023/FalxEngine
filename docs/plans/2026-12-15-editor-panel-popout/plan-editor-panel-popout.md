# 可分离的分析面板 Implementation Plan

> **For agentic workers:** REQUIRED SKILL: Use implement to execute this plan task-by-task. Respect the handed-off git_state: inherit prepared, otherwise prepare; use git-workflow for checkpoint/finalize. Steps use checkbox (`- [x]`) syntax for tracking.

**Goal:** 保留采集、分析、选择与录制，支持 Web 弹窗和收回。

**Scope Source:** `docs/scope/2026-12-15-editor-panel-popout.md`

**Architecture:** 工作台拥有面板槽位，独立控制器拥有会话。通过同源 Portal 挂载面板，按目标文档调整样式与事件。

**Tech Stack:** React, Zustand, TypeScript, Playwright

**Verification:** npm run editor:typecheck，node --test engine/tools/popout.test.mjs

---

### Task 1: Web 面板和会话

**Files:**
- Modify: `engine/editor/ui/src/shell/WorkbenchShell.tsx`
- Create: `engine/editor/ui/src/shell/PanelWindows.tsx`
- Test/Verify: `engine/tools/popout.test.mjs`

**Acceptance:** 用浏览器验证初始缺失的弹出入口。弹出两种面板、关闭重开，验证独立窗口数量，采集和快照连续性、右栏恢复与拦截恢复。

- [x] 先记录现状并建立失败用例。用浏览器验证初始缺失的弹出入口。弹出两种面板、关闭重开，验证独立窗口数量，采集和快照连续性、右栏恢复与拦截恢复。
- [x] 把 Profiler 和渲染图显示容器从长寿命会话剥离。统一面板定位和窗口清理，保留实时采集与详情。
- [x] 运行 npm run editor:typecheck，node --test engine/tools/popout.test.mjs，核对上述验收结果并记录回归及硬件限制。
- [x] Git checkpoint 通过 git-workflow 仅提交本单元，保留验证证据。

验证记录（2026-12-15）

- 基线出现缺失弹出按钮的断言失败。修复后通过 editor:typecheck、Edge Vite Mock 和静态 small-scene 真实 WebGPU 会话的 popout.test.mjs。
- 覆盖两扇窗口、拦截重试、失焦与收回、采集、录制下载及重新载入、定格帧号和筛选保留、实时模式和主页面刷新。远程录制、跨物理屏幕及 DPI 变化还需实机复核。
