# RenderDoc Implementation Plan

> **For agentic workers:** REQUIRED SKILL: Use implement to execute this plan task-by-task. Respect the handed-off git_state: inherit prepared, otherwise prepare; use git-workflow for checkpoint/finalize. Steps use checkbox (`- [x]`) syntax for tracking.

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

- [x] 先记录现状并建立失败用例。验证缺少工具、取消、未保存、帧未呈现、目标变化和真实捕获回放。
- [x] 绑定本机偏好和重启保护，接入当前帧命令记录、标记、呈现与文件查询。
- [x] 运行 cargo test -p falx-editor-win，npm run editor:typecheck，DX12/Vulkan 捕获回放，核对上述验收结果并记录回归及硬件限制。
- [x] Git checkpoint 通过 git-workflow 仅提交本单元，保留验证证据。

验证记录（2026-12-15）

- 原场景工具栏无抓帧入口。接入后初次实机验证发现 DXGI 调试层冲突与 Vulkan 缺少 hinstance，修正后在 NVIDIA GeForce RTX 5070 的 Debug 与 Release 下都抓到了两种后端的 .rdc。
- Release 在静态服务和 Vite 上分别验证 DX12、Vulkan。采集时同时打开 Profiler 和 RenderGraph。RenderDoc 回放 708×448 的场景帧，DX12 有 63 个动作，Vulkan 有 65 个动作，各 13 次绘制。两者均识别 ShadowMap 和内部逻辑 Pass 标记。测试时关闭查看器自动拉起，使用 RenderDoc MCP 打开真实文件。
- 本机偏好默认关闭。验证首次启用重启、后续启动自动接入、取消关闭保持偏好、保存并关闭后重启为普通模式。单测验证错误目录、非本次前缀和错误扩展名遭拒。未实际卸载 RenderDoc，也未模拟录制尾块写失败、设备丢失、跳过呈现的所有路径。
- 另用最终 Release 在 DX12 正常启用自动打开。抓帧状态栏返回 falx-dx12-1797346696606-61428-50__capture.rdc（11,041,733 字节），新启动的 RenderDoc v1.45 窗口标题与文件名一致。关闭接入后重启验证偏好为 false。
- WebView2 测试在页面收到的能力信息中模拟缺少 RenderDoc。原按钮可点击，修正后按钮置灰并提示安装，目录入口仍可用。重载后用真实检测结果验证按钮恢复。未更改真实安装。
