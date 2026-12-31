# FalxEngine 统一静态 HTML 模拟稿（v1.0）

本目录是 FalxEngine UI 团队的**唯一权威交互式静态模拟稿**，与正式版规范 [../ui-style-guide.md](../ui-style-guide.md) 配套维护。

> 旧单文件原型 `docs/design/editor-ui-prototype.html`（2026-12-11 初版）保留归档，不再更新，由本目录正式取代。

## 打开方式（零构建、100% 离线）

直接双击打开 [index.html](index.html)（现代 Chrome / Edge / Firefox 均可在 `file://` 协议下离线完整运行，无须启动 Vite、Node 或 Rust 后端，无外部 CDN / 网络字体依赖）。

## 快捷键与评审工具

- **`H` 键**：一键隐藏 / 恢复顶部 `32px` 模拟稿评审导航栏，进入 1:1 真实编辑器窗口评审态。
- **`Ctrl+K`**：打开全局命令面板。
- **`Esc`**：按规范优先级逐层取消（拖拽数值回滚 → 关闭浮层/拾色器/右键菜单 → 关闭顶层弹窗 → 退出专注模式 → 退出 Play Mode）。
- **顶部仿真开关**：
  - 宿主：`Web 浏览器` / `Windows 原生无边框（展示最小化/最大化/关闭与 WebView2 透明穿透视口标识）`
  - 运行态：`正常编辑` / `Play 运行中` / `Play 已暂停` / `只读模式` / `离线告警` / `Shader 报错`
  - 宽度断点：`全宽自适应` / `1440px` / `1280px` / `860px 窄窗`

## 目录结构与产品端对齐边界

| 文件 | 性质 | 产品端对齐约定 |
| --- | --- | --- |
| `index.html` | 总入口 | 仅评审使用 |
| `styles/tokens.css` | **权威 Token 源** | 与 `engine/editor/ui/src/styles/tokens.css` 保持 `:root` 100% 镜像 |
| `styles/components.css` | 产品级语义样式 | 18 类通用基础组件与 6 态契约 |
| `styles/properties.css` | 产品级语义样式 | 19 类反射 Type UI 控件与检查器样式 |
| `styles/workbench.css` | 产品级语义样式 | 重组后的五区工作台、36px 顶栏、30px 场景工具栏、防重叠四角 HUD |
| `styles/specialized.css` | 产品级语义样式 | Node Graph、Timeline、统一 Streaming、副屏工具窗与 Windows 启动连接页 |
| `styles/mockup-chrome.css` | 仅模拟稿壳层 | **禁止同步到产品代码** |
| `scripts/icons.js` | **权威 SVG 图标字典** | 与 `engine/editor/ui/src/components/Icon.tsx` 保持 `IconName` 键名与路径同构 |
| `scripts/view-*.js` | 6 大交互视图逻辑 | 覆盖主界面、组件库、Type UI、专项视图、弹窗与活体 Tokens |
