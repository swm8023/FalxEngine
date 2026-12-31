# FalxEngine UI 制作规范 v1.0

> **状态**：正式发布（v1.0，2026-12-30）  
> **适用对象**：FalxEngine 全 UI 团队（岗位 A 设计规范与模拟稿 / 岗位 B 前端架构与产品落地 / 岗位 C UI 评审与体验验收）及所有参与编辑器界面的协作者  
> **视觉定位**：「深炭曜石 · 精准引擎工业风（Obsidian Precision Engine UI）」  
> **权威静态模拟稿**：[docs/design/ui-mockup/index.html](ui-mockup/index.html)（旧初版原型 `docs/design/editor-ui-prototype.html` 已归档，由 `docs/design/ui-mockup/` 正式取代）

---

## 目录

1. [总则、适用范围与协作流程](#1-总则适用范围与协作流程)
2. [Design Tokens 词典](#2-design-tokens-词典)
3. [尺寸、密度与响应式栅格规范](#3-尺寸密度与响应式栅格规范)
4. [主界面信息架构、布局与多窗口规范](#4-主界面信息架构布局与多窗口规范)
5. [图标、排版与文案规范](#5-图标排版与文案规范)
6. [18 类通用基础组件规范](#6-18-类通用基础组件规范)
7. [19 类反射类型控件（Type UI）交互契约](#7-19-类反射类型控件type-ui交互契约)
8. [专项可视化视图规范](#8-专项可视化视图规范)
9. [状态反馈、键盘焦点、可访问性与 7 项产品工程红线](#9-状态反馈键盘焦点可访问性与-7-项产品工程红线)
10. [明确禁止项（Hard Bans）与岗位 C 量化验收检查表](#10-明确禁止项hard-bans与岗位-c-量化验收检查表)

---

## 1. 总则、适用范围与协作流程

### 1.1 设计原则

FalxEngine 面向图形/引擎工程师、技术美术（TA）、场景关卡构建者与玩法/角色动画开发者，同时运行于浏览器（WebGPU + WASM）与 Windows 原生桌面（Win32 + WebView2 + DX12/Vulkan）。所有 UI 设计与实现必须坚持五项核心原则：

1. **视口绝对主角**：UI 表面保持中性微冷深炭灰与低视觉噪音，不偏色、不抢占 3D PBR 光照与色彩评审焦点，纵向外壳克制紧凑。
2. **单一主强调色**：全站一切可交互主按钮、选中高亮、焦点环、激活标签指示条统一收敛至唯一的电光钴蓝（`--accent: #3b82f6`）；任何子工作台不得私自建立第二套主强调色。
3. **专业高密度与精密对齐**：首期固定单一高密度栅格（4px 基准、24px 标准控件行高、强制等宽数字 `tabular-nums`），确保大信息量场景下扫描高效、视觉稳定。
4. **一致的桌面工具肌肉记忆**：消灭原生系统白底弹窗与裸原生控件，统一自定义暗色浮层、右键菜单、快捷键仲裁、拖拽预览与单步撤销事务。
5. **规范先于代码、模拟稿先于产品**：所有视觉、布局、组件与 Type UI 变更必须遵循四步闭环。

### 1.2 适用范围

本规范强制覆盖以下全部用户可见界面，无任何例外模块：
- 主编辑器工作台（Web 端与 Windows 原生桌面端共用 React UI：`engine/editor/ui/`）
- 全部 13+ 停靠面板（含 `Hierarchy` / `MapHierarchy`、`Inspector` / `MapInspector`、`ContentBrowser`、`Console`、`RenderGraph`、`Profiler`、`ECS Monitor`、`Streaming`、`Project Settings`、扩展诊断面板）
- 全部 6 类中央多标签舞台（`scene`、`material`、`model`、`texture`、`ui`、`animation` 含姿态图/状态机/IK/时间轴）
- 独立副屏弹出工具窗（`PanelWindows`：`profiler`、`render-graph`、`ecs-monitor`）
- Windows 原生启动连接页（`engine/launchers/editor-win/start.html`）
- 统一静态 HTML 模拟稿（`docs/design/ui-mockup/`）

### 1.3 四步协作与双端对齐机制

```text
[1] 规范修订 (岗位 A: docs/design/ui-style-guide.md)
        ↓
[2] 统一模拟稿迭代 (岗位 A: docs/design/ui-mockup/)
        ↓
[3] 规范合规 + 真实浏览器体验验收 (岗位 C → 主管 & 用户拍板)
        ↓
[4] 产品落地 + Token/图标一致性自动化校验 + E2E 回归 (岗位 B: engine/editor/ui/)
```

- **目录边界守恒**：`engine/editor/ui/` 严禁直接相对路径 import `docs/design/`，避免源码反向依赖文档目录；同时 `docs/design/ui-mockup/` 保持自包含，可离线双击或独立打包分享。
- **单一真相源同步**：`docs/design/ui-mockup/styles/tokens.css` 与 `engine/editor/ui/src/styles/tokens.css` 必须保持 `:root` 内全部 CSS 变量键名与值 **100% 镜像一致**；`docs/design/ui-mockup/scripts/icons.js` 与 `engine/editor/ui/src/components/Icon.tsx` 保持 `IconName` 键名与 SVG `path` **100% 同构一致**。落地产品时须在前端 `node --test` 套件中配置自动比对测试，漂移即报错。

---

## 2. Design Tokens 词典

以下全部变量定义于权威文件 `styles/tokens.css` 的 `:root` 块内。**所有样式表与组件必须引用 Token，严禁硬编码主题色、圆角、阴影或 `z-index`。**

### 2.1 表面深度阶梯（5 级主面 + 辅助面）

| Token | 色值 | 语义与使用场景 |
| --- | --- | --- |
| `--surface-canvas` | `#0b0d11` | 最深背景槽：3D 视口底色（Web 模式）、节点图画布、时间轴轨道区 |
| `--surface-0` | `#111318` | 应用壳底、输入框内凹底色、滑块槽、Segment 容器底、状态胶囊底 |
| `--surface-1` | `#161920` | 主结构面：HeaderBar、左/右 Rail、左/右/下 Dock 面板主体、StatusBar |
| `--surface-2` | `#1d212a` | 次级抬升面：Panel Header、Tab 栏、Toolbar、组件卡片、表格吸顶头、默认按钮、弹出菜单/浮层底 |
| `--surface-3` | `#252a35` | 交互悬停面：按钮 Hover、激活 Rail 图标底、徽章/Tag 底、图表辅助底 |
| `--surface-4` | `#2e3442` | 强交互面：按钮 Active 按下态、开关关闭轨道底、滚动条 Hover |
| `--surface-hover` | `rgba(255, 255, 255, 0.045)` | 透明控件（Ghost 按钮、树行、表格行、菜单项）悬停叠加底 |
| `--surface-active` | `rgba(255, 255, 255, 0.08)` | 透明控件按下叠加底 |
| `--surface-glass` | `rgba(22, 25, 32, 0.84)` | 视口悬浮 HUD 胶囊与性能卡片磨砂底（配合 `backdrop-filter: blur(8px)`） |
| `--surface-scrim` | `rgba(7, 9, 13, 0.64)` | Modal 模态遮罩层 |

### 2.2 边框与高光

| Token | 色值 | 语义与使用场景 |
| --- | --- | --- |
| `--border-subtle` | `#222733` | 弱分割：卡片内部分组线、表格单元格横线、工具条底线 |
| `--border-default` | `#2d3341` | 标准边：Dock 面板外框、输入框边框、默认按钮边框、Header/StatusBar 分割线 |
| `--border-strong` | `#3e4759` | 强边界：Hover 控件边框、Popover/Modal 外描边、固定表头竖线 |
| `--border-highlight` | `rgba(255, 255, 255, 0.06)` | 顶部 1px 微妙内高光（卡片头、模态框顶边、悬浮 HUD） |
| `--border-highlight-strong` | `rgba(255, 255, 255, 0.22)` | 主按钮与品牌标识顶部 1px 强内高光 |

### 2.3 文本色阶（满足 WCAG AA+ 暗底可读性）

| Token | 色值 | 语义与使用场景 |
| --- | --- | --- |
| `--text-primary` | `#e6eaf2` | 主文本：面板标题、属性名（已覆写）、数值、按钮主文案、实体/资产名 |
| `--text-secondary` | `#a2adbf` | 次级文本：常规属性标签、次级菜单项、说明正文、未激活 Tab |
| `--text-muted` | `#6e788a` | 弱辅助文本：占位提示、单位后缀、时间戳、快捷键提示、元数据路径 |
| `--text-disabled` | `#4d5566` | 禁用文本与不可点击图标 |
| `--text-on-accent` | `#ffffff` | 主强调色实底上的前景文字与图标 |

### 2.4 唯一主强调色与焦点环

| Token | 色值 | 语义与使用场景 |
| --- | --- | --- |
| `--accent` | `#3b82f6` | 全局唯一主强调色：Primary 按钮、激活指示条、滑块进度、开关开启、焦点边框 |
| `--accent-hover` | `#5695ff` | Primary 按钮悬停、滑块端标、链接高亮 |
| `--accent-active` | `#2563eb` | Primary 按钮按下态 |
| `--accent-soft` | `rgba(59, 130, 246, 0.16)` | 选中行底色（树、表、下拉项、激活 Ghost 按钮、激活 Chip） |
| `--accent-soft-hover` | `rgba(59, 130, 246, 0.24)` | 选中项二次悬停或拖放目标高亮底 |
| `--accent-fill-end` | `rgba(59, 130, 246, 0.56)` | 填充滑块（`.prop-slider-fill`）进度渐变右端色 |
| `--accent-border` | `rgba(59, 130, 246, 0.55)` | 选中行描边、激活态描边 |
| `--accent-text` | `#93c5fd` | 深底上的浅蓝文字（覆写胶囊、状态芯片、字段键标） |
| `--focus-ring` | `0 0 0 2px rgba(59, 130, 246, 0.55)` | 全站统一 `:focus-visible` 键盘焦点环 |
| `--focus-ring-danger` | `0 0 0 2px rgba(239, 68, 68, 0.55)` | 危险按钮或校验失败输入框的焦点环 |

### 2.5 语义状态色

| 语义 | 实色 Token | 软底 Token (`-soft`) | 描边 Token (`-border`) | 浅字 Token (`-text`) | 用途 |
| --- | --- | --- | --- | --- | --- |
| **成功 / 运行** | `--ok: #22c55e` | `--ok-soft` `rgba(34,197,94,0.15)` · `--ok-soft-hover` `rgba(34,197,94,0.24)` | `rgba(34, 197, 94, 0.42)` | `#86efac` | 已保存绿点、PIE Play/运行中、Live 采集、加载就绪 |
| **警告 / 锁态** | `--warn: #f59e0b` | `--warn-soft` `rgba(245,158,11,0.15)` | `rgba(245, 158, 11, 0.45)` | `#fde68a` | 未保存黄点、只读模式、PIE 暂停、断链提示、重置按钮 |
| **危险 / 报错** | `--danger: #ef4444` | `--danger-soft` `rgba(239,68,68,0.16)` · `--danger-soft-hover` `0.26` · `--danger-soft-active` `0.36` | `rgba(239, 68, 68, 0.48)` | `#fca5a5` | 删除、停止运行、编译错误、Console Error、校验失败（另设 `--window-close-hover: #c42b38`） |
| **信息 / 异步** | `--info: #38bdf8` | `--info-soft` `rgba(56,189,248,0.15)` | `rgba(56, 189, 248, 0.45)` | `#bae6fd` | 异步流送进度、只读提示条、RAW 读取边 |

### 2.6 坐标轴 / 通道色与领域色（严禁替代主强调色）

- **坐标轴与色彩通道**：
  - `--axis-x: #ef4444`（手柄底 `--axis-x-bg: rgba(239, 68, 68, 0.82)`）— X 轴 / R 通道
  - `--axis-y: #22c55e`（手柄底 `--axis-y-bg: rgba(34, 197, 94, 0.76)`）— Y 轴 / G 通道
  - `--axis-z: #3b82f6`（手柄底 `--axis-z-bg: rgba(59, 130, 246, 0.84)`）— Z 轴 / B 通道
  - `--axis-w: #a855f7`（手柄底 `--axis-w-bg: rgba(168, 85, 247, 0.82)`）— W 分量 / A 通道
- **领域与资产类型色**（仅限缩略图色条、类型角标、图标着色、节点头色条与数据图例）：
  - `--kind-scene: #60a5fa` · `--kind-mesh: #38bdf8` · `--kind-material: #a78bfa` · `--kind-texture: #34d399` · `--kind-ibl: #fbbf24`
  - `--kind-anim: #f472b6`（软底 `--kind-anim-soft: rgba(244, 114, 182, 0.18)`） · `--kind-anim-graph: #5eead4`（软底 `--kind-anim-graph-soft: rgba(94, 234, 212, 0.16)`，**青绿仅用于动画资产类型、活跃姿态流连线与实时权重指示**）
  - `--kind-shader: #fb923c` · `--kind-ui: #2dd4bf` · `--kind-behavior: #facc15` · `--kind-font: #e879f9`
  - `--kind-light: #facc15` · `--kind-camera: #94a3b8` · `--kind-level: #fb923c` · `--kind-cell: #34d399`

### 2.7 排版、间距、圆角、阴影、动效与 Z-Index

| 类别 | Token 清单 |
| --- | --- |
| **字体栈** | `--font-ui: "Inter", "Segoe UI", "PingFang SC", "Microsoft YaHei", system-ui, -apple-system, sans-serif`<br>`--font-mono: "JetBrains Mono", "Cascadia Code", "Consolas", ui-monospace, monospace` |
| **5 档字号** | `--text-2xs: 10px`（角标/Kbd）· `--text-xs: 11px`（密集标签/表格/等宽读数）· `--text-sm: 12px`（基准正文/控件）· `--text-md: 13px`（小标题/Hero 名）· `--text-lg: 15px`（弹窗与启动页标题） |
| **间距栅格** | `--space-0: 0px` · `--space-1: 2px` · `--space-2: 4px` · `--space-3: 6px` · `--space-4: 8px` · `--space-5: 12px` · `--space-6: 16px` · `--space-7: 24px` |
| **圆角** | `--radius-xs: 2px`（微标/轨道条）· `--radius-sm: 4px`（按钮/输入框/树行）· `--radius-md: 6px`（卡片/浮层/HUD 胶囊）· `--radius-lg: 8px`（Modal/节点卡/启动卡）· `--radius-pill: 999px`（胶囊/状态点） |
| **阴影** | `--shadow-sm`（微卡片）· `--shadow-hud`（视口 HUD）· `--shadow-pop`（菜单/Popover）· `--shadow-modal`（模态对话框） |
| **动效** | `--dur-fast: 100ms` · `--dur-base: 140ms` · `--ease-out: cubic-bezier(0.16, 1, 0.3, 1)` |
| **10 档 Z-Index** | `--z-base: 1` → `--z-viewport-hud: 10` → `--z-splitter: 20` → `--z-sticky: 30` → `--z-header: 40` → `--z-immersive: 85` → `--z-popover: 200` → `--z-modal: 300` → `--z-tooltip: 400` → `--z-toast: 500` |

---

## 3. 尺寸、密度与响应式栅格规范

### 3.1 单一高密度控件高度标准

严禁出现 `21px` / `23px` / `25px` / `27px` / `29px` / `31px` / `33px` 等零散高度，全站强制收敛为 5 档：

| Token | 高度 | 适用元素 |
| --- | --- | --- |
| `--h-compact` | `22px` | 紧凑按钮（`.btn.sm`）、过滤 Chip、表格行内小操作、面板头微按钮 |
| `--h-control` | `24px` | 标准按钮（`.btn`）、文本/搜索输入框、`DragNumber`、`Slider`、`Select`、`Segmented`、`ColorTrigger`、树节点行、数据表标准行 |
| `--h-bar` | `30px` | `panel-header`、中央 `editor-tabbar`、底部 `dock-tabbar`、`SceneToolbar`、子面板工具栏 |
| `--h-header` | `36px` | 全局顶栏 `HeaderBar`（原生窗口按钮等高 `36px × 44px`） |
| `--h-footer` | `24px` | 全局底部状态栏 `StatusBar` |

*特例固定高度归档*：微图标按钮 `.btn.micro`（如属性行等比缩放锁、视口性能展开钮）固定 `18×18px`；`AssetRefInput` / `EntityRefInput` 双行信息槽固定最小高度 `34px`；右侧组件添加按钮 `.add-comp-trigger` 固定 `30px`；检查器上下文条 `.inspector-context-bar` 与视口悬浮胶囊 `.vp-pill` 固定 `26px`；模态框标题栏 `.modal-header` 固定 `40px`；左右 Rail 固定宽度 `--rail-w: 36px`（内按钮 `28×28px`）。启动连接页主按钮严格复用标准 `24px` `.btn.primary`。

### 3.2 停靠面板尺寸边界与默认比例

| 区域 | 默认尺寸 | 最小尺寸 | 最大尺寸 | 折叠态尺寸 |
| --- | --- | --- | --- | --- |
| 左侧 Dock（Hierarchy） | `264px` | `188px` | `460px` | `0px`（仅留 `36px` Rail） |
| 右侧 Dock（Inspector） | `320px` | `252px` | `520px` | `0px`（仅留 `36px` Rail） |
| 底部 Dock（Browser / Tools） | `256px` | `144px` | `520px` | `30px`（仅留底部 Tab 条） |
| 资源浏览器目录树 | `184px` | `120px` | `340px` | 可手动收起至 `0px` |

### 3.3 响应式与容器查询断点

- **工作台窗口级断点（`@container appshell` / `workbench`）**：
  - `> 1160px`：标准完整展开态。
  - `<= 1160px`：顶栏隐藏存储来源次级元数据与品牌副标 `EDITOR`，保持主菜单、工程名与 PIE 控制完整可见。
  - `<= 1060px`：顶栏高频操作按钮（`保存`、`专注视口`）收拢为图标+Tooltip 形态，消除中窄屏过渡挤压带。
  - `<= 920px`（窄窗模式）：顶栏主菜单与撤销/重做收拢至单一「菜单」触发器并保证 Native 无边框 `>= 56px` 连续拖拽区；左右 Dock 自动切换为 `position: absolute` 抽屉覆盖模式（带 `--shadow-pop`），默认至少折叠右侧，点击左/右 Rail 互斥展开；桌面布局与窄窗布局分别持久化。
- **组件级容器查询（`@container`）**：
  - `Inspector` 容器（`inspector`）`<= 340px`：隐藏组件卡片副标题 `.comp-card-sub`；高占用控件行（`.stack-narrow` / `.vec3-row`）自动切换为「标签+操作在上、控件 100% 占满下宽」堆叠模式。
  - `Inspector` 容器 `<= 292px`：中等占用控件行（`.stack-xs`：Select/Segmented/IntStepper/Option/String）切换堆叠模式，收紧滚动区与卡片内边距至 `4px/6px`。
  - `Inspector` 容器 `<= 272px`：剩余简单双栏行标签列收缩至 `minmax(68px, 34%)`，滑块数值框收窄至 `54px`。
  - 嵌套子卡片（`subbox`）`<= 280px`：自动隐藏 `.subbox-sub` 副文案，并将内部控件强制切换堆叠模式。
  - 滑块轨道（`slidertrack`）`<= 152px`：自动隐藏起止刻度浮字（保留对数 `LOG` 徽标；`<= 72px` 全隐）。
  - 左侧 Dock（`leftdock`）`<= 232px`：隐藏场景切换头次级徽标、收拢「+ 添加」为图标按钮、树缩进由 `14px` 降至 `10px`、隐藏 `.tree-tag` 与非悬停眼睛按钮。
  - `Editor Tabbar`（`tabbar`）`<= 480px`：隐藏右侧装饰性 FPS 胶囊以保留标签区。
  - `SceneToolbar`（`scenetoolbar`）`<= 640px`：QWER 变换工具收拢至 `#vt-compact` 紧凑菜单并隐藏次级按钮文案；`<= 480px` 进一步收窄 GBuffer 下拉并隐去空间/吸附文字。
  - `Bottom Dock`（`dock`）`<= 720px`：非激活底部 Tab 隐藏文案仅保留图标与错误计数徽章、隐藏 Streaming 装饰状态胶囊；`<= 640px` 隐藏工具栏次级按钮文字、限制目录树最大宽 `144px`、时间轴轨道头 `--tl-lane-w` 收缩至 `92px`（播放头自动跟随变量对齐）。
  - `Content Browser` 目录树（`cbfolders`）`<= 152px`：树缩进收缩至 `8px` 并隐藏目录计数标签。
  - `Animation Studio` 舞台（`stage`）`<= 820px` 收缩侧栏并隐藏顶栏副徽章；`<= 640px` 自动隐藏右侧权重监测栏确保 3D 视口充裕。

### 3.4 窄面板弹性降级规范（全工作台强制执行）

为确保任意可拖窄面板在**极限最小宽**下依然保持清晰、工整、零溢出，全团队与后续新增面板必须严格遵守以下六项硬规则：

1. **高占用控件窄宽自动堆叠规则**：`VectorInput`、`AssetRefInput`、`EntityRefInput`、`ColorInput`、`SliderInput`、`BitflagsInput` 必须标记 `.stack-narrow`（在 `inspector <= 340px` 或 `subbox <= 280px` 时自动堆叠）；`IntStepper`、`Select`、`Segmented`、`Option<T>`、`StringInput` 标记 `.stack-xs`（在 `inspector <= 292px` 或 `subbox <= 280px` 时自动堆叠）；仅 `ToggleSwitch`、短只读键值与紧凑 `ChannelMask` 保留双列。
2. **堆叠行「重置 `↺` 与附属操作上提至标签行右侧」硬规则**：
   - `.prop-row` 采用统一 3 区 Grid 结构（`.prop-label-cell` + `.prop-control-main` + `.prop-row-tail`）。
   - 在宽栏双列态，`.prop-row-tail` 位于控件右侧固定槽位；一旦进入上下堆叠态（`.full-width` / `.stack-narrow` / `.vec3-row` / `.stack-xs`），**`.prop-row-tail`（含重置按钮 `↺`、等比缩放锁 `.btn.micro` 等）必须自动上提至第 1 行标签右侧（`grid-row: 1; grid-column: 2;`），第 2 行控件区 `grid-column: 1 / -1` 独享 100% 等宽**。严禁在堆叠控件右侧再摆 `↺` 导致上下字段参差错位或挤占输入框宽度。
3. **嵌套子卡片防“套娃缩进”与头栏零溢出规则**：
   - Inspector 外层滚动区 `padding` 上限 `6px`（`<= 292px` 降至 `4px`），`ComponentCard` 内容区 `padding` 上限 `6px`，覆写左指示条缩进上限 `4px`，嵌套 `.struct-subbox` / `.mix-vec-stack` 内边距上限 `6px` 且必须声明 `container: subbox / inline-size; overflow: hidden;`。
   - 嵌套子卡片头栏统一使用 `.subbox-head`（`display: flex; flex-wrap: wrap; justify-content: space-between; gap: 4px;`），次要说明词使用 `.subbox-sub` 在 `<= 280px` 自动隐藏，保证任何宽度下 **0px 横向溢裁**。
4. **窄滑块轨道隐藏内部刻度浮字规则**：
   - `.prop-slider-track-wrap` 声明 `container: slidertrack / inline-size;`；当轨道净宽 `<= 152px` 时自动隐藏起止范围刻度字（防止被进度条右端竖线劈字叠加），仅在宽轨下以低对比 `--text-muted` 呈现；`<= 72px` 隐藏全部轨道内浮字。
5. **组件与卡片副标题渐进隐藏规则**：
   - 所有中英双语卡片标题必须拆分主名与副名：`<span>中文主名</span><span class="comp-card-sub"> (EnglishType)</span>`；当容器 `<= 340px` 时自动隐藏 `.comp-card-sub`，禁止出现 `网格渲染器 (MeshRend...` 类生硬半截截断。
6. **极限最小宽验收红线**：
   - 右侧 Inspector 拖至 **`252px`**、左侧 Hierarchy 拖至 **`188px`**、ContentBrowser 目录树拖至 **`120px`**、Bottom Dock 处于 **`616px`**（1280px 主窗中列）与 **`860px`** 窄窗、视图 3 切至 **`268px`** 窄栏时，均须满足：**0px 水平溢裁、核心数值/HEX/资产名可读、零文字重叠撞线、全部交互按钮可点**。

---

## 4. 主界面信息架构、布局与多窗口规范

### 4.1 重组后的五区工作台骨架

主界面严格遵循 **Header（36px）+ 3 列 Workbench（左 Rail/Dock + 中央舞台/底 Dock + 右 Dock/Rail）+ StatusBar（24px）**，顶部固定栏总高从历史 `105px` 压缩至 **`96px`**（Header `36px` + Tabbar `30px` + SceneToolbar `30px`）：

1. **顶部全局栏 `HeaderBar`（36px，三段式布局）**：
   - **左区（菜单与导航）**：品牌标识 `FALX` + 3 组顶层下拉菜单（**`工程`** 含保存/重扫/下载 ZIP、**`导出`** 含高级与云包配置/四端快速导出/Profiler 选项、**`视图与布局`** 含工作区预设/面板显隐勾选/重置布局并回收全部弹窗）+ 1 个直达入口按钮 **`项目设置`**（一键打开统一 Project Settings 弹窗：渲染/贴图压缩/工程概览）。窄窗 `<= 920px` 时收拢至统一「菜单」触发器，为居中工程名与 Native 无边框拖拽区留足 `>= 40px` 空白带。
   - **中区（全局焦点锚点）**：**工程状态胶囊**（保存圆点 + 工程名 + `已保存/未保存/只读` + 存储源）紧邻 **全局 PIE 运行控制组**（`运行 / 暂停 / 停止` + 统一中文状态胶囊，在任意标签页下均一眼可见、随时可操作）。
   - **右区（全局动作与窗口控制）**：`Shader 错误 (N)` 跳转徽章（点击同时切回场景/Shader 检查态并激活右侧 `inspector`）、`保存`、`撤销`、`重做`、`命令面板 (Ctrl+K)` 入口、`专注视口`、以及 Windows 原生端 `WindowControls`（最小化/最大化/关闭）。
   - **明确迁出项**：`GBuffer / 材质调试视图` 彻底迁出 HeaderBar，回归 `SceneToolbar`。

2. **场景工具栏 `SceneToolbar`（30px，仅主场景标签页显示）**：
   - **左组（变换与空间）**：`选择(Q) / 移动(W) / 旋转(E) / 缩放(R)` 分段工具按钮 + `坐标空间与轴心` + `吸附与步长`。
   - **中组（镜头与漫游）**：`聚焦选中(F)` + `锁定漫游 / 导航设置`。
   - **右组（视口渲染与抓帧）**：**`GBuffer 调试视图`（从 Header 迁回，采用统一暗色 Select 弹层）** + `投影视角` + `视口显示项` + `画质比例（统一固定位置，预览 Tab 同位复用）` + `机位预览` + `RenderDoc 抓帧`（仅 Native）。

3. **左右 Rail 精简原则**：
   - **左侧 Rail**：`场景层级 (hierarchy)`、`工程概览 (world-settings)`；底部固定 `重置布局` 按钮（同步回收全部弹出工具窗）。
   - **右侧 Rail（精简至高内聚 3 槽）**：`属性检查器 (inspector)`、`渲染与缓存诊断 (render-diag)`、`Profiler 详情 (profiler-details)`。原独立占槽的「渲染设置」「贴图压缩」统一收拢至 **`项目设置`** 入口，彻底释放右栏空间。

4. **统一场景层级（消除 `DocumentHierarchy` / `MapHierarchy` 双轨分裂）**：
   - 无论底层由 `MapClient` 还是文档快照驱动，前端必须共用同一套 UI 组件壳：统一的场景切换/地图信息头、统一的搜索 + 分组下拉 `+ 添加` 按钮、统一的类型过滤 Chips、统一的实体类型彩色图标、统一右键上下文菜单、内联重命名（`F2`）、拖拽前插/设子/后插精准指示线、以及删除前统一通过自定义暗色 Confirm 弹窗展示引用方清单。

5. **属性检查器上下文清晰化**：
   - Inspector 顶栏展示**明确绑定上下文面包屑**（如 `主场景 › 实体` / `材质标签 › rock.mat` / `资产浏览 › hero.glb`）+ **`锁定对象 (Pin)` 按钮**（开启后点击资源浏览器找贴图/材质不再抢走当前正在编辑的实体/材质面板）+ **`说明` 开关** + **全局属性搜索框**（全模式可用）。

6. **中央多标签与专精工作台模式（方案 A · 已拍板）**：
   - 中心 Tab 栏统一结构：Tab 项采用 `div[role="tab"]` 容器包裹标题与独立 `<button class="tab-close" aria-label="关闭标签">`，**禁止 `<button>` 内嵌套交互 `<span>`**；所有资产 Tab 统一 `max-width: 180px` 省略号截断；支持鼠标中键关闭与右键菜单（关闭当前/关闭其他/关闭全部非主场景 Tab）。
   - **动画工作台（`animation:*`）采用方案 A**：切入动画标签页时，**保留顶部 `HeaderBar`（36px）与底部 `StatusBar`（24px）**，工作台默认自动切换至“动画专用布局预设”（自动收起左/右/底常规 Dock 以让出姿态图、预览视口与时间轴空间），但**保留左/右 Rail 或顶部一键“展开工作台面板”切换按钮**，允许用户随时重新展开常规层级/资源浏览器/控制台，切回主场景 Tab 后自动恢复原有停靠状态。

7. **视口四角 HUD 防重叠硬规则**：
   - **左上 `.vp-hud-tl`**：仅放资产预览身份条（模型/材质信息与几何切换）及 Gizmo 实时变换数值读数条；**严禁任何样式将 `.vp-focus-controls` 覆盖至 `left: 10px`**。
   - **右上 `.vp-hud-tr`**：纵向或横向右对齐 Flex 栈，依次承载「流送进度 / Shader 状态 / Play 运行态横幅 / 退出专注按钮」，自然排布永不叠压。
   - **左下 `.vp-hud-bl`**：操作提示条（Play 模式、动画工作台与模型骨骼控制器激活时自动隐藏）。
   - **右下 `.vp-hud-br`**：`ViewportHud` 折叠/展开性能卡片。

8. **底部 Dock（6 面板）与状态栏（24px）**：
   - 底部 6 个面板：`资源浏览器`、`控制台日志`（带错误数红点）、`RenderGraph`（支持弹出）、`Profiler`（支持弹出）、`ECS Monitor`（支持弹出）、`流送与资源`。
   - 底部 Tab 栏右侧操作区严格区分图标语义：`弹出` 用 `externalLink` 图标 + 文案；`最大化/还原` 用 `maximize` / `minimize` 图标（不再与收起按钮共用上下箭头）；`收起/展开` 用 `chevronDown` / `chevronUp`。
   - 状态栏（24px）全中文统一：`最新日志消息（可点击直达 Console 并滚动聚焦）` | `弹性留白` | `原生连接状态` | `资产流送进度` | `只读模式` | `缩略图缓存统计` | `引擎版本`。

---

## 5. 图标、排版与文案规范

### 5.1 统一 SVG 图标规范

- **唯一图标来源**：全站所有图标（含 `HeaderBar`、`SceneToolbar`、`Hierarchy`、`Inspector`、`ContentBrowser`、弹出窗、启动页）必须统一从 `Icon` 组件 / `icons.js` 读取。
- **绘制规范**：`viewBox="0 0 24 24"`、`fill="none"`、`stroke="currentColor"`、`stroke-width="1.5"`、`stroke-linecap="round"`、`stroke-linejoin="round"`（极少数实心指示如 Play 三角、实心点可局部 `fill="currentColor"`）。
- **三档尺寸**：`.svg-icon.sm`（`12×12px`）、`.svg-icon`（默认 `14×14px`）、`.svg-icon.lg`（`16×16px`，用于 Rail 与主工具图标）。
- **实体与资产语义解耦**：禁止用 `folder` 复用 7 种实体类型；必须为 `box`（CellBox）、`map`（Level/Streaming）、`download`（LoadMode）、`layout`（UI）、`code`（Rust 行为）、`layers`（空容器/Group）、`cube`（Mesh）、`light`、`camera`、`globe`（Environment）分配独立清晰图标，并要求 `Icon` 提供安全的 `default` 回退占位（永不渲染空白 `<svg>`）。

### 5.2 排版与文案规范

- **中英文统一语言纪律**：界面交互文案以**简洁准确的简体中文**为主；行业通用专有名词保留英文原文（`Transform`、`MeshRenderer`、`PBR`、`HDR`、`IBL`、`GBuffer`、`LOD`、`HLOD`、`RenderGraph`、`Profiler`、`ECS`、`RenderDoc`、`sRGB`、`Mip`、`UID`、`Play Mode`）。同一工具条内严禁“按钮用英文 Play/Stop、旁边胶囊用中文 运行中/已暂停”的割裂混排，统一为中文动词（`运行 / 暂停 / 继续 / 停止`）并在 Tooltip 中附带英文术语与快捷键。
- **中英文混排空格**：中文与英文/数字之间保留 1 个半角空格（如 `阴影分辨率 2048 × 2048`、`撤销 (Ctrl+Z)`）。
- **等宽数字强制项**：所有数值输入框、坐标/角度/缩放、帧耗时、FPS、Draw Calls、内存字节、时间戳、版本号、资产 UID、行号，必须应用 `font-family: var(--font-mono); font-variant-numeric: tabular-nums;`，杜绝高频刷新时文字左右抖动。
- **截断与提示**：单行溢出必须 `overflow: hidden; text-overflow: ellipsis; white-space: nowrap;` 并配备 Tooltip 展示完整内容；禁止在 320px 宽的 Inspector 中把中文标签截断成 2 个字。

---

## 6. 18 类通用基础组件规范

所有通用组件遵循统一 6 态（`Default / Hover / Active / Focus-Visible / Disabled / Read-Only`），类名直接作为产品前端规范契约：

| # | 组件名称 | 标准类名 | 核心尺寸与视觉/交互规范 |
| --- | --- | --- | --- |
| 1 | **Button（按钮）** | `.btn` + 变体 `.primary` / `.ghost` / `.danger` + `.sm` / `.icon-only` | 2 尺寸：`md = 24px`（padding `0 8px`）、`sm = 22px`（padding `0 6px`）；图标按钮为 `24×24px` 或 `22×22px`；激活切换态使用 `[aria-pressed="true"]` / `.active`（`--accent-soft` 底 + `--accent-border` 边 + `--accent-text` 字）。 |
| 2 | **Text / Search / Multiline Input** | `.fx-input` / `.search-wrap` / `.fx-textarea` | 单行高度 `24px`，底色 `--surface-0`，边框 `--border-default`，聚焦 `--accent` + `--focus-ring`；搜索框内置左 `12px` 搜索图标与非空右侧清除按钮；校验错误态加 `.is-invalid`（`--danger` 边 + 下方错误行）。 |
| 3 | **DragNumber（拖拽数值框）** | `.drag-num` | 高度 `24px`，左 `18px` 拖拽手柄（支持 `axis-x/y/z/w` 或 `axis-r/g/b/a` 或通用 `↔`）、中 `tabular-nums` 输入框、右单位后缀（如 `m`/`°`/`ms`）及整型可选 `−`/`+` 步进按钮；支持水平拖拽、`Shift` 0.1×、`Alt` 10×、`Esc` 回滚。 |
| 4 | **Slider（填充滑块）** | `.prop-slider` | 轨道高度 `24px`（左侧 `1fr` 轨道 + 右侧 `64px` 联动数值框），轨道内用 `--accent` 渐变进度填充 + 2px 亮端标；支持线性与对数刻度、鼠标拖拽与键盘左右微调。 |
| 5 | **ToggleSwitch & Checkbox** | `.prop-toggle` / `.fx-checkbox` | `ToggleSwitch` 统一尺寸 **`28×16px`**（圆珠 `12px`，关闭 `--surface-4`，开启 `--accent`）；`Checkbox` 统一 `14×14px` 自绘深色框（勾选 `--accent` + 白色 `check` SVG）；严禁不同面板各自再造第二套 Switch。 |
| 6 | **Custom Dark Select & Dropdown** | `.prop-select-trigger` / `.popup-menu` | 替换全部裸原生 `<select>`：触发器高度 `24px` 带右 `chevronDown`；弹层底 `--surface-2` + `--shadow-pop`；超过 8 项自动启用顶部过滤搜索框；支持 `↑/↓/Enter/Esc` 键盘选择。 |
| 7 | **Segmented & Tabs** | `.prop-segmented` / `.editor-tab` / `.dock-tab` / `.sub-tabs` | `Segmented` 高度 `24px`，内嵌 `2px` 槽，激活项 `--accent` 实底白字；文档 Tab（`30px`）顶部 `2px` `--accent` 指示条；底栏 Dock Tab（`22px` 内胶囊）激活 `--surface-1` + `--border-default`；面板内二级 Tab 统一样式 `.sub-tabs`。 |
| 8 | **TreeItem（树节点行）** | `.tree-row` | 行高 `24px`，缩进 `14px/级`，左侧折叠箭头 `16×16px` + 语义彩色图标 `14px` + 截断名称 + 类型微标 + 悬停/隐藏态眼睛按钮；拖拽明确区分三区：**上 25% 蓝线前插（`.drop-before`）、中 50% 蓝框设子（`.drop-inside`）、下 25% 蓝线后插（`.drop-after`）**。 |
| 9 | **Collapsible Card（可折叠卡片）** | `.comp-card` | 取代旧 `.prop-card` 与 `.mesh-block`：底 `--surface-2`、边 `--border-subtle`、圆角 `--radius-md`；卡片头高 `28px`（含折叠箭头 + 18×18 图标徽标 + 标题 + 可选状态徽章 + 右侧操作区）；体部 `padding: 8px; gap: 6px`。 |
| 10 | **Splitter（分割条）** | `.splitter.vertical` / `.horizontal` | 视觉宽/高 `4px`（底 `--surface-0` + 左右/上下 `--border-subtle`），通过 `::before` 扩展至 **`8px` 透明命中热区**；悬停与拖拽高亮 `--accent`；双击恢复默认比例。 |
| 11 | **DataTable（高密度数据表）** | `.fx-table` | 统一用于 Content Browser 列表、ECS Monitor、Streaming、Profiler 表：吸顶表头 `26px`（`--surface-2`，`10.5px` 次级加粗）、标准数据行 `24px`、数值列右对齐 + `tabular-nums`、文本可按需选中复制（`user-select: text`）、支持排序指示与行内 `.btn.sm` 操作。 |
| 12 | **Badge / Pill / Chip** | `.fx-badge` / `.fx-pill` / `.chip` | `Badge`（方圆角 `3px`，10px Mono，用于类型/计数/HDR 标记）；`Pill`（全圆角 `999px`，语义色软底+描边+浅字，用于运行态/状态点）；`Chip`（`22px` `--h-compact` 可点筛选胶囊，激活 `--accent-soft` + `--accent-border`）。 |
| 13 | **ContextMenu & Floating Popover** | `.popup-menu` / `.prop-popover` | 层级 `--z-popover(200)`；自动按 `ownerDocument` 视口边界做左右/上下翻转防溢出；菜单项高 `26px`，左图标/文本 + 右 Mono 快捷键，支持分组标题 `.menu-section-label`、分割线与危险项 `.danger`。 |
| 14 | **Compact & Rich Tooltip** | `.fx-tooltip` / `.rich-tooltip-pop` | 层级 `--z-tooltip(400)`；普通工具按钮使用 `Compact Tooltip`（`300ms` 延迟，单行文案 + 快捷键胶囊，自动防边裁剪，取代易裁剪的 CSS `::after`）；属性字段使用 `RichTooltip`（最大宽 `296px`，标题 + 字段键徽标 + 说明正文 + 范围/单位/操作快捷键元数据条）。 |
| 15 | **Alert Banner & Toast** | `.fx-banner` / `.toast-stack` | `Banner`（`info/ok/warn/error` 四态，含图标 + 正文 + 可选一键动作按钮，统一用于 Play 锁态、只读态、诊断修复）；`Toast`（层级 `--z-toast(500)`，右下角堆叠，常规 `3.5s` / 错误 `5.5s` 自动淡出，错误态带关闭按钮与“查看控制台”快捷动作）。 |
| 16 | **Empty / Loading / Error+Retry** | `.empty-state` / `.loading-state` / `.error-state` | 居中构图，含 `24px` 弱化图标 + 标题 + 引导说明 + 可选主动作/重试按钮；任何列表/面板（含 Console、Hierarchy 筛选无结果、Streaming 未分区）均不得呈现无解释的空白黑屏。 |
| 17 | **Modal Dialog（统一暗色模态）** | `.modal-backdrop` + `.modal-card` | 层级 `--z-modal(300)`；彻底取代原生 `confirm`/`prompt`/`alert`；圆角 `--radius-lg`，内含规范标题栏（带关闭 `×`）、可滚正文区、固定底栏（左辅助说明、右取消+主按钮/危险按钮）；打开时聚焦首控件，支持 `Esc` 关闭与焦点循环。 |
| 18 | **Unified SVG Icon Registry** | `.svg-icon` | 单一图标注册表，完整覆盖编辑器全部导航、工具、资产、组件与状态语义，严禁缺失回退为空白。 |

---

## 7. 19 类反射类型控件（Type UI）交互契约

本节严格对齐 Rust 侧 `PropertyUiMeta` / `FieldHint`（`engine/runtime/foundation/property_meta.rs`）与前端 `PropertyFieldSpec` IR（`engine/editor/ui/src/core/propertySchema.ts`），**任何组件、行为脚本、材质 2.0 与资产元数据的字段均须路由至以下 19 类控件之一**。

### 7.1 统一属性行与通用交互协议

- **自适应双栏布局（`.prop-row`）**：默认 `grid-template-columns: minmax(84px, 34%) minmax(0, 1fr)`，行最小高度 `24px`，间距 `6px`；复杂结构/长列表使用 `.full-width`（上下堆叠：首行标签+操作，次行全宽控件）。
- **拖拽预览与单步撤销契约**：所有连续数值控件（`float`、`int`、`slider`、`angle`、`vector`、`color`、`quat`）拖动期间以 `requestAnimationFrame` 节流派发 `onPreview(next)`（`commit: false`），不压撤销栈；松手派发单次 `onCommit(next)`（`commit: true`）；拖动中按 `Esc` 立即调用 `onCancel()` 无痕回滚至拖动前值。
- **精细/快速修饰键**：水平拖拽数值时，按住 `Shift` 切换 `0.1×` 精细步进，按住 `Alt` 切换 `10×` 快速步进。
- **属性装饰层（统一由 `PropertyRow` 托管）**：
  - **覆写状态**：行左侧 `2px` 蓝色指示条（`.overridden`），标签升至 `--text-primary` 加中粗；母子材质继承字段在标签左显示覆写复选框；行尾显示 `18×18px` 琥珀色单字段重置按钮 `↺`（未覆写时保留等宽占位防抖动）。
  - **只读/锁定态**：显示 `lock` 图标与 `lockedReason` Tooltip；禁用交互并降透明度至 `0.55`。
  - **必填缺失**：标签旁显示 `--warn` 星号 `*` + 左侧警告边。
  - **内联诊断条**：支持在属性行下方挂载 `info / warn / error` 精炼提示与一键修复按钮（如 sRGB 色彩空间失配一键修复、清除幽灵贴图）。
  - **说明双轨**：带说明字段标签默认呈现微妙点状下划线 + 悬停/聚焦弹出 `RichTooltip`；开启检查器顶栏“说明”总开关后，所有可见字段下方统一展开 `.prop-inline-desc`。

### 7.2 全量 19 类 Type UI 控件矩阵

| # | 语义类型 (`valueKind` / `widget`) | 渲染控件与视觉规范 | 特殊交互与修正要点 |
| --- | --- | --- | --- |
| 1 | `float` / `drag`（无界浮点） | `DragNumberInput` | 左侧 `↔` 手柄可拖；支持单位后缀与范围钳制；保留合理小数位防 `-0.000`。 |
| 2 | `float` / `slider`（有界浮点） | `SliderInput`（线/对数刻度） | UE 风格全高进度填充轨道 + 右侧 `64px` 精准数值框；对数刻度在轨道角落标 `LOG` 微标。 |
| 3 | `angle`（标量角度 / 欧拉角） | `AngleInput`（有界走 Slider，无界走 DragNumber） | **底层存弧度、UI 永远以角度 `°` 展示与编辑**（修复 `MapInspector` 暴露 `rad` 的割裂问题）。 |
| 4 | `int` / `uint`（整型） | `DragNumberInput(integer)` 或 `SliderInput(integer)` | 强制整数步进，无界时右侧附带 `−`/`+` 紧凑步进按钮；支持聚焦后 `↑`/`↓`（`Shift` ±10）。 |
| 5 | `bool` / `toggle` | `ToggleSwitch` | 统一 `28×16px` 开关，右侧可选精简状态文字（开/关或启用语义）。 |
| 6 | `string` / `text` · `multiline` · `combobox` | `StringInput` | 单行（`24px`）/ 多行自适应文本域（`min-height: 56px`）/ 带预设建议的 ComboBox；支持实时格式校验错误态。 |
| 7 | `vec2` / `vec3` / `vec4` | `VectorInput` | `X(红) / Y(绿) / Z(蓝) / W(紫)` 色标轴拖拽列；`vec2` 2 列、`vec3` 3 列、`vec4` 2×2 网格；Scale 字段在标签旁集成等比缩放锁 `link` 按钮。 |
| 8 | `mix_vec`（多通道打包向量） | `MixVecInput` | 将打包向量拆为多个具名子行，每通道依上下界自动分配 `SliderInput` 或带色标 `DragNumberInput`。 |
| 9 | `color` / `color_hdr` | `ColorInput`（RGB / RGBA / HDR） | 触发条为棋盘格色块 + Hex/RGBA 摘要 + HDR 曝光倍标；弹出 `256px` 暗色拾色器（SV 二维板 + Hue 条 + 可选 Alpha 条 + Hex/0-1/0-255 切换 + 统一 `.prop-slider` HDR EV 滑块 + 色彩空间 `sRGB/Linear` 标识）；**强制修正：通道输入框轴标必须显示 `R / G / B`（及 `A`），严禁错显为 `X / Y / Z`**。 |
| 10 | `enum`（`segmented` / `select`） | `SegmentedControl` / `SelectInput` | `<= 4` 项短标签走分段按钮，其余走可搜索暗色下拉；**强制展示中文/人类可读 `label` 而非裸 `snake_case` 代码枚举值**（后端同步扩展 `{ value, label }` 或前端映射表）。 |
| 11 | `bitflags`（多选位掩码） | `BitflagsInput`（多选弹层） | 摘要触发器显示激活层数/层名，弹层支持逐位勾选 + `全选 / 清空`（如 32 层 `render_layer_mask`）。 |
| 12 | `channel_mask`（紧凑通道掩码） | `BitflagsInput(compactPills)` | 紧凑单行切换按钮组（如 `R / G / B / A`），单点翻转位。 |
| 13 | `asset_ref`（`asset:<Kind>`） | `AssetRefInput`（最小高 `34px`） | 左 `26×26` 缩略图+底色带、中资产短名+包路径、右按钮组（搜索 Picker / 资源浏览器定位 / 打开独立标签 / 清空恢复默认）；支持 `application/x-falx-asset` 拖放类型校验（匹配蓝框/不匹配红框提示）；清晰呈现空态、内嵌只读态、断链告警态。 |
| 14 | `entity_ref` / `component(T)` | `EntityRefInput`（最小高 `34px`） | 支持按目标组件类型过滤、搜索选取、从层级拖入实体、一键跳转选中目标与清除；失效实体引用高亮 `--warn` 告警态。 |
| 15 | **`Option<T>`（新增通用可空包装）** | `OptionalFieldWrapper` | **解决 `Option<f32>` / `Option<u32>` 退化为文本的 P0 缺陷**：左侧复选框/开关控制 `Some / None`（`None` 时内层置灰并显示“自动 / 未覆盖”占位，启用后无缝渲染任意内层 `T` 控件）。 |
| 16 | **`array` / `Vec<T>`（新增集合控件）** | `TagListInput` / `ArrayFieldInput` | **解决 `Vec<String>`（如 `DataLayers`）退化为文本的 P0 缺陷**：字符串列表渲染为可增删的紧凑胶囊 Tag + 输入框；结构化/引用数组渲染为可折叠项列表，支持 `+ 添加项`、拖拽/上下排序与单项删除。 |
| 17 | **`struct` / `tuple`（新增复合结构）** | `StructGroup` / `BoundsInput` | **解决 `bounds_override` 元组退化缺陷**：常规嵌套结构渲染为带左侧引导线的折叠子块；专用包围盒渲染为 `Min (X/Y/Z)` + `Max (X/Y/Z)` 双行 `VectorInput`；包围球渲染为 `Center (X/Y/Z)` + `Radius (m)`。 |
| 18 | **`quat`（新增四元数控件）** | `QuaternionInput` | 默认以直觉友好的 `欧拉角 (X/Y/Z °)` 呈现，行头提供 `Euler / XYZW` 切换微按钮；切换至 `XYZW` 时展示 4 分量并附带归一化提示与一键单位化按钮。 |
| 19 | **`mat4`（新增 4×4 矩阵控件）** | `Matrix4Input` | 默认折叠显示摘要（如 `单位矩阵` 或 `TRS 摘要`），展开为 `4×4` 紧凑 `tabular-nums` 拖拽数值网格，底部提供 `单位化 / 转置` 快捷按钮。 |

*未来预留扩展（纳入模拟稿预览）*：`Min-Max Range`（双端区间滑块）与 `Curve`（关键帧曲线微缩预览 + 弹窗编辑）。

---

## 8. 专项可视化视图规范

为消除 RenderGraph、Profiler、ECS Monitor、Streaming 与 Animation Workbench 之间的割裂感，全部专项视图必须遵守同一套画布与数据规范：

1. **Node Graph 统一规范（对齐 RenderGraph DAG 与 Animation PoseGraph）**：
   - **底布**：`--surface-canvas` + `18px` 点阵（`rgba(255,255,255,0.045)`），缩放与平移控制条统一悬浮右上角 `.vp-pill` 样式。
   - **节点卡片**：圆角 `--radius-lg(8px)`、体部 `--surface-2`、边 `--border-strong`、顶栏高 `28px` 以领域色 `--tone` 做左色条或顶栏微着色；**选中态统一使用 `--accent` 2px 描边 + 光晕**；活跃执行态（如动画当前运行节点）允许用 `--kind-anim-graph(#5eead4)` 左侧状态条或运行光点标识，但不替换按钮主色。
   - **端口与连线**：端口直径 `10px`、`2px` 描边、命中区扩展至 `20px`；贝塞尔曲线默认宽 `1.8px`，选中/悬停加粗至 `2.8px`；禁用/裁剪节点统一下调透明度至 `0.5` 并用虚线描边。
2. **Timeline 统一规范（对齐 Profiler 与 Animation Timeline）**：
   - 顶部时间标尺吸顶 `24px`（`--surface-2`，`10px` Mono 刻度）；
   - 左侧轨道头固定宽 `110–140px`（`--surface-1`，右侧 `--border-default`），右区轨道底 `--surface-canvas` + 精细垂直网格线；
   - 当前播放头/选中帧游标统一为 `1px` 高对比亮线（`--warn` 或 `--accent`）配顶部倒三角标头；
   - 所有缩放、暂停、录制、回放按钮全部复用 `.btn` / `.btn.sm`（禁止私造 `.prof-btn` 或 `button:not(.btn)`）。
3. **高密度数据表规范（对齐 ECS Monitor / Streaming / Content Browser 列表 / Profiler 表）**：
   - 统一使用 `.fx-table`（`26px` 吸顶表头 + `24px` 斑马微对比或纯分割行）；
   - 预算/占比条统一高度 `6px`、圆角 `--radius-xs`、轨道 `--surface-3`、按阈值自动映射 `--ok` / `--warn` / `--danger`；
   - `StreamingPanel` 必须彻底移除所有内联样式与 Tailwind Slate 硬编码色，全部接入 `.btn` / `.chip` / `.fx-pill` / `.fx-table` / `.fx-banner`。
4. **Windows 原生启动连接页（`start.html`）与独立副屏工具窗（`PanelWindows`）**：
   - `start.html` 完整对齐 `tokens.css`（底色 `--surface-0`、主卡片 `--surface-1` + `--border-default` + `--radius-lg`、顶栏 `36px` + 统一 `WindowControls`、主按钮 `--accent`、字号按 `12/13/15px` 比例收敛），实现进入工作台零视觉跳变。
   - 独立弹出工具窗（Tool Window）顶栏统一 `30px` `--surface-2`，左图标+标题、右「停靠」按钮（`.btn.ghost.sm`）+ 原生 `WindowControls`，内容区无缝承接主视图与可选右侧详情栏。

---

## 9. 状态反馈、键盘焦点、可访问性与 7 项产品工程红线

### 9.1 交互状态与反馈分级

- **完整 6 态覆盖**：每个可交互元素必须明确样式定义 `Default`、`Hover`、`Active`、`Focus-Visible`（统一 `box-shadow: var(--focus-ring)`，绝不可仅写 `outline: none`）、`Disabled`（`opacity: 0.45; cursor: not-allowed`）、`Read-Only`（保持文字清晰可读但不可编辑，辅以锁/只读徽章）。
- **反馈四级分流**：
  1. **瞬时轻反馈**（保存成功、已复制、已移动资产、已重置布局）→ **Toast**（右下角常规 3.5s / 错误 5.5s 自动关闭）；
  2. **持久过程/异常记录**（引擎日志、编译诊断、流送错误）→ **ConsolePanel**（带级别计数、可选中复制、自动滚底锁定、空态）+ 状态栏最新一条摘要；
  3. **持续环境态**（Play Mode 锁定、只读工程、原生服务断线、Shader 编译失败）→ **Banner / Status Chip**；
  4. **不可逆高风险或需结构化输入**（强制删除被引用资产、新建/重命名含路径校验、导出构建配置）→ **统一暗色 Modal Dialog**。

### 9.2 键盘快捷键仲裁与焦点纪律

- **统一调度源**：全部全局与面板快捷键收归 `commandRegistry` 管理。
- **输入与浮层避让**：当焦点位于 `<input>` / `<textarea>` / `[contenteditable]` 或存在打开的 Modal / Popover / ContextMenu 时，单键工具快捷键（`Q/W/E/R/F/G/Delete`）**必须完全静默不穿透**；但 `Ctrl+S` 在任意区域（含 Inspector 输入框内）须先触发当前输入框 `blur` 提交再执行保存。
- **`Esc` 严格逐层关闭优先级**：`1. 取消正在进行的拖拽(Gizmo/数值/滑块)` → `2. 关闭顶层 ContextMenu / Popover / ColorPicker` → `3. 关闭顶层 Modal Dialog` → `4. 退出沉浸预览 / 锁定漫游` → `5. 退出视口专注模式` → `6. 退出 Play Mode（单按或 Shift+Esc）`。

### 9.3 7 项产品落地工程红线（岗位 B 审计固化，全团队严守）

1. **红线 1 · Windows WebView2 透明视口链路与 `<canvas id="viewport">` 不可卸载**：
   - `body.native-editor` 下，从 `html` → `body` → `#root` → `.app-shell` → `.workbench` → `.center-column` → `.editor-stage-wrap` → `.viewport-stage` → `.viewport-wrap` → `#viewport` 的整条直系链路必须保持 `background: transparent`，严禁添加不透明底色遮挡底层 DX12/Vulkan 子 HWND Swapchain；
   - `<canvas id="viewport">` DOM 实例在任何标签切换、专注模式、动画工作台切换期间**严禁卸载或跨父节点搬迁**（否则导致 WebGPU/Swapchain 上下文丢失）。
2. **红线 2 · 无边框桌面窗口 `app-region: drag / no-drag` 精确标定**：
   - 凡携带 `.window-controls` 的标题栏（主窗口 HeaderBar、弹出工具窗 Header、`start.html` 顶栏）均须设置 `app-region: drag`，且其内部**全部**交互控件（`button`、`input`、`select`、`a`、`.menu-group`、`.header-actions`、`.project-pill`、`.pie-group`、`.window-controls`、`.popup-menu`）必须显式声明 `app-region: no-drag`，并保证窄窗状态下仍留有至少 `40px` 可拖拽空白带。
3. **红线 3 · 900+ Playwright E2E 选择器契约保护**：
   - 保留核心自动化锚点 `id`、`data-*` 与 ARIA 属性（含 `#viewport`、`#inspector-body`、`#objects`、`#logs`、`#save-project`、`#undo`、`#redo`、`#btn-focus-mode`、`#viewport-debug-view`、`#viewport-scale`、`#vt-play`、`#vt-pause`、`#vt-stop`、`#play-mode-banner`、`#delete-object`、`#mat2-param-*`、`#mat2-kw-*`、`#export-config-dialog` 等）；确需重构 DOM 结构时，必须在同一变更中维护兼容钩子或同步更新 E2E 断言清单。
4. **红线 4 · 跨窗弹出 Portal 的 `ownerDocument` 感知**：
   - `PanelWindows.tsx` 弹出的独立工具窗拥有独立 `Document` 与 `Window`；所有全局浮层（Dropdown、ContextMenu、Popover、ColorPicker、RichTooltip、Modal）必须挂载到触发元素所属的 `trigger.ownerDocument.body` 并以 `trigger.ownerDocument.defaultView` 计算视口边界，严禁硬编码主窗口 `document.body` / `window`。
5. **红线 5 · Native 同步 XHR 性能与单步事务契约**：
   - Windows 原生宿主存在同步 IPC 往返开销；连续拖拽控件（DragNumber / Slider / ColorPicker / Gizmo）必须使用 `requestAnimationFrame` 合并同帧预览，拖动中严格传 `commit: false`（不刷撤销栈），仅松手时提交一次 `commit: true`，按 `Esc` 立即还原拖动前快照。
6. **红线 6 · 零外部 UI 库与离线零外链约束**：
   - 产品前端与统一静态模拟稿均**严禁**引入第三方 UI 组件库（AntD / MUI / Radix / Tailwind CDN）或外部网络字体/图片 CDN，确保内网离线环境、单机桌面包与本地 `file://` 模拟稿 100% 稳定可用。
7. **红线 7 · Rust 三源元数据协同约束**：
   - ECS 组件（`#[derive(FalxComponent)]` + `#[falx(...)]` + `///`）、Rust 行为脚本（`// @ui {...}` + `// @property`）、Shader 2.0（`.wesl` `FLXSHD02`）共同汇聚至单一前端 `PropertyFieldSpec` IR；补齐 `Option<T>`、`array`、`struct/tuple`、`quat`、`mat4` 及枚举展示标签时，须优先走注册表扩展，严禁在业务面板中绕过框架硬编码特判。

---

## 10. 明确禁止项（Hard Bans）与岗位 C 量化验收检查表

### 10.1 明确禁止项（Hard Bans — 触犯即驳回）

1. **禁止硬编码主题色**：在 `tokens.css` 之外的样式表或 TSX `style={{...}}` 中手写裸 Hex/RGB 主题背景、边框或文字色（`StreamingPanel` 式纯内联配色彻底禁用）。
2. **禁止第二套主强调色**：严禁任何子工作台（如动画工作台）把常规主按钮、焦点框、选中态改成非 `--accent` 主色。
3. **禁止浏览器原生阻断弹窗**：严禁新增或保留 `window.alert()` / `window.confirm()` / `window.prompt()`。
4. **禁止私造通用控件与局部图标集**：严禁在业务面板重复定义 `.xxx-btn` / 自绘 Switch / 自绘 Select / 独立 `<Glyph>` 图标集，或用裸 Unicode 字符（`‹`、`↗`、`×`、`▶`）替代 SVG 功能图标。
5. **禁止破坏焦点可访问性**：严禁写 `outline: none` 而不提供可见的 `:focus-visible` 焦点环；严禁在 `<button>` 内部嵌套可点击子元素（如旧 Tab 的 `<button><span>×</span></button>`）。
6. **禁止控制台与诊断文本不可复制**：`Console` 日志、错误堆栈、资产路径/UID、Shader 诊断与数据表单元严禁继承 `user-select: none`。
7. **禁止未先过模拟稿直接改动产品视觉**：所有 UI 视觉/组件/布局改动必须先在 `docs/design/ui-mockup/` 验证评审通过，再同步至 `engine/editor/ui/`。

### 10.2 岗位 C 量化验收检查表（UI Review Checklist）

| 编号 | 验收维度 | 量化检查项 | 判定标准 |
| --- | --- | --- | --- |
| **C-01** | 离线与工程合规 | 模拟稿通过 `file://` 双击打开；零 ES Module / 零 `fetch` / 零外链 CDN / 零 Console Error | 0 报错、离线完整可交互 |
| **C-02** | 视觉与主色统一 | 全 6 大视图（含动画工作台、Streaming、连接页）统一深炭曜石基底 + 唯一主强调蓝 `--accent`，青绿仅作动画域色 | 无主色分裂、无 Slate 蓝灰/白底串色 |
| **C-03** | 尺寸与密度栅格 | 控件高度严格落入 `22 / 24 / 30 / 36px` 阶梯，StatusBar `24px`，无杂散高度；中英文标签无异常截断 | 误差 0px，320px/252px 侧栏均不截断 |
| **C-04** | 顶栏与信息架构 | HeaderBar 居中展示工程状态 + PIE（中文文案）；GBuffer 迁回 SceneToolbar；项目设置整合且右侧 Rail 精简为 3 槽；AnimationWorkbench 遵循方案 A | 结构与拍板决策 100% 一致 |
| **C-05** | 视口 HUD 与层级 | 四角 HUD 任意组合（专注模式 + 材质/模型预览 + Shader 状态 + Play 横幅）零重叠；层级树拖拽区分上/中/下三区反馈；Console 可选中复制且有空态与滚底锁 | 零叠压、全部 P0 痛点已闭环 |
| **C-06** | 18 类通用组件 | 视图 2 完整覆盖全部 18 类组件与 6 态矩阵，含统一 SVG 图标全览与搜索 | 18/18 覆盖，6 态视觉清晰可辨 |
| **C-07** | 19 类 Type UI | 视图 3 完整覆盖全部 19 类类型控件并可真实交互；`ColorInput` 轴标已修正为 `R/G/B`；`Option<T>`/`array`/`struct`/`quat`/`mat4` 完整可用；属性装饰层齐全 | 19/19 可交互，零退化、零轴标错误 |
| **C-08** | 弹窗、副屏与边缘态 | Confirm/Prompt/Export/Project Settings/Windows 启动页与副屏工具窗壳视觉完全统一；`Esc` 逐层关闭正常；Play/只读/离线/Shader 报错/空态/降级齐全 | 零原生弹窗、全部边缘态可切换演示 |
| **C-09** | 响应式、断点与极限变窄 | `1440/1280/1060/860px` 窗口切换、`Web/Native` 宿主切换，及全面板极限变窄实测（Inspector `252/280/320px`、Hierarchy `188~260px`、CB 左树 `120px`、底栏 6 面板、动画工作台、视图 3 `268px`） | 0px 水平溢裁、堆叠行 `↺` 位于标签行右侧且控件 100% 对齐、窄滑块无刻度撞线、副标题无生硬截断 |
| **C-10** | 活体 Tokens 与契约 | 视图 6 实时读取 `:root` 渲染全部 Token；`tokens.css` 与 `icons.js` 可直接作为产品端镜像源 | 变量零缺失、命名规范自洽 |
