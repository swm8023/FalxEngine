# 可分离的分析面板 Implementation Plan

> **For agentic workers:** REQUIRED SKILL: Use implement to execute this plan task-by-task. Respect the handed-off git_state: inherit prepared, otherwise prepare; use git-workflow for checkpoint/finalize. Steps use checkbox (`- [ ]`) syntax for tracking.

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

- [ ] 先记录现状并建立失败用例。用浏览器验证初始缺失的弹出入口。弹出两种面板、关闭重开，验证独立窗口数量，采集和快照连续性、右栏恢复与拦截恢复。
- [ ] 把 Profiler 和渲染图显示容器从长寿命会话剥离。统一面板定位和窗口清理，保留实时采集与详情。
- [ ] 运行 npm run editor:typecheck，node --test engine/tools/popout.test.mjs，核对上述验收结果并记录回归及硬件限制。
- [ ] Git checkpoint 通过 git-workflow 仅提交本单元，保留验证证据。
