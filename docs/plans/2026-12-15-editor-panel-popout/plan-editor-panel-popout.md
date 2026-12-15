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
- 覆盖两扇窗口、拦截重试、失焦与收回、采集、录制下载及重新载入、定格帧号和筛选保留、实时模式和主页面刷新。另用带 Profiler 的独立 DX12 播放器通过 127.0.0.1 进行远端采集，弹窗后帧计数增长，收回后下载并回放录制。
- Windows 双屏均为 125% 缩放。最初反复打开工具窗会缩小，修正客户区逻辑尺寸、物理像素和标题栏边框的换算后，用最终 Release 验证连续 4 次在副屏恢复到 (2650, 85)，客户区始终为 1130×690，Profiler 帧号从 15 增长到 129。未测试不同缩放比例的热拔屏。
