> 由 scope skill 于 2026-12-11 生成
> 状态：已批准 2026-12-11
> 读者：实施 Agent 与审阅者

# 浏览器编辑器工作台重设计与架构升级

## 目标

FalxEngine 当前浏览器编辑器（`engine/editor/ui/`）采用朴素的原生 DOM 拼接与固定四区 CSS 网格：面板无法收起或拖拽调尺寸、顶部按钮平铺杂乱、场景树缺少折叠与右键/内联交互、资源浏览器缺少目录树折叠/视图切换/真实缩略图预览与缓存机制、资产编辑器以单行半透明横条挤压在视口顶部，且整体缺乏面向多工具窗口扩展的前端框架。

本次重设计旨在将浏览器编辑器升级为专业、高密度、可扩展的 3D 引擎工作台，并按两阶段交付：
1. **阶段一（HTML 风格原型确认）**：产出独立可交互的静态 HTML 风格原型，供用户直接在浏览器中验收视觉风格、布局交互与各模块显示效果；获得用户确认后再进入阶段二。
2. **阶段二（Vite + React 19 + TypeScript 工程落地）**：按已确认风格将工作台架构、核心业务面板、按类型可扩展的缩略图管线与 `.falx/thumbnails/` 持久化缓存、Mock/Live 快速热更新预览以及所需轻量 Rust/CLI 能力完整落地并回归验证。

## 决策基线

### 需求决策

- **两阶段交付关口**：实施阶段必须先交付独立可交互的静态 HTML 设计原型（单文件，零外部运行依赖，浏览器直接打开即可操作全部面板布局、场景树、资源浏览器与属性交互）；在用户明确确认视觉风格与交互方向后，再以此为视觉基线推进阶段二工程落地。
- **视觉设计语言**：采用类 Unreal 5 / Blender / Godot 4 专业深炭灰风格——低饱和深灰表面层级区分面板与 3D 画布、单一冷蓝强调色、1px 精细分割线、4–6px 小圆角、紧凑高信息密度与统一线性 SVG 图标体系。
- **可扩展工作台框架（VS Code / JetBrains 风格）**：
  - 左侧 Activity Rail 与右侧 Tool Rail（垂直图标切换条）+ 底部 Dock Tab Bar；左、右、下三个停靠区均通过统一面板注册表挂载与切换多个工具面板，支撑后续低成本扩展新窗口。
  - 任意面板支持一键收起/展开（点击当前激活 Rail 项或面板收起按钮）、拖拽分割条调宽/调高（含最小/最大尺寸约束，双击分割条恢复默认比例）、视口专注模式（一键隐藏全部外围面板）/ 单面板最大化、工作区布局预设（默认 / 视口专注 / 宽屏资产）、`localStorage` 持久化与一键重置布局。
- **顶部工具栏**：将平铺工程/导出按钮收拢为分组下拉菜单（工程、导出目标、视图/布局预设），同时保留高频快捷按钮（保存、撤销、重做、视口专注）与工程名称/保存状态胶囊。
- **场景层级面板（左侧）**：支持父子树展开/折叠、实时关键字搜索与组件类型筛选、节点类型 SVG 图标、眼睛显隐按钮（区分自身隐藏与继承父级隐藏视觉态）、双击/`F2` 内联重命名、拖拽重设父级及拖至空白处解绑回根节点、右键上下文菜单（新建子节点 / 复制节点 / 重命名 / 切换显隐 / 删除）与快捷键（`F2`、`Delete`、`Ctrl+Z`、`Ctrl+Y`、`Ctrl+D`）。
- **资源浏览器（底部）**：
  - 左侧可折叠目录树（含空目录支持与新建文件夹）+ 顶层面包屑导航 + 关键字搜索 + 类型筛选 + **网格/列表双视图切换** + **缩略图尺寸滑块**。
  - 交互支持：拖拽资产至目录树移动（保持 `AssetUid` 不断链）、拖拽资产至场景层级装配网格或材质、外部文件拖入导入（带投放高亮）、右键上下文菜单（打开编辑器 / 放入场景 / 重命名 / 移动 / 删除）。
- **分类型缩略图与 `.falx/thumbnails/` 缓存**：
  - 按资产类型采用不同生成模式：贴图（PNG/JPG）异步缩放为 128×128 PNG；HDRI/IBL（`.hdr`）轻量 RGBE 解码 + Tone-map 全景缩略图；材质（`.material.toml`）前端离屏 Canvas 按真实 PBR 参数（颜色、金属度、粗糙度、自发光、BaseColor 贴图）渲染材质球缩略图，参数变更时即时失效重绘；模型（Mesh）、场景（Scene）、动画（AnimationClip）采用高辨识度统一矢量缩略卡 + 元数据角标。
  - 缩略图产物以 `.falx/thumbnails/<uid>_<hash>.png` 与索引文件持久化于 `.falx/` 派生目录，跨电脑/团队共享本地目录或 HTTP 工程直接命中缓存加载，不触发工程 dirty 状态。
- **属性检查器（右侧）与独立资产编辑器整合**：
  - 属性检查器采用可折叠组件分组卡片、坐标轴标签拖拽数值微调（Scrubber）、颜色选择器与组件徽章。
  - 切换模型或材质独立标签页时，视口顶部仅保留精简悬浮预览工具条（模型动画切换/预览几何切换等），完整材质参数与模型材质槽/子资产管理以统一面板卡片呈现，不再挤压成单行横条；贴图独立标签页统一深炭灰风格与通道/Mip/分平台 `.meta` 编辑体验。
- **控制台日志面板（底部）**：支持级别筛选（Info / Warn / Error）、关键字过滤、按级别着色、未读错误计数徽章与一键清空。
- **明确不做**：
  - 本轮不做自由浮动子窗口或任意拖拽拆分的复杂 Docking 引擎（保留稳定可扩展的三边 Rail/Dock + 中央多标签工作台）。
  - 本轮不做 WebGPU 离屏 3D 模型渲染缩略图与 `falx-cli cook` 离线模型截图管线（但在缩略图管线中预留按资产类型注册专用生成器的扩展接口）。
  - 本轮不改变 3D 渲染管线（4-Pass PBR）、`.fpak` v3 格式、工程文件 schema 或四端播放器宿主行为。

### 技术决策

- **前端技术栈**：迁移至 **Vite + React 19 + TypeScript + Zustand**，源码位于 `engine/editor/ui/`，打包输出至 `dist/editor/`；通过 CSS Custom Properties 建立统一 Design Tokens 体系，使用统一线性 SVG 图标组件库。
- **Mock / Live 双开发预览模式**：
  - `npm run editor:dev` 默认通过 Vite Dev Server 提供毫秒级 HMR；
  - 访问 `?mock=1` 自动切换至 `MockEngineBridge`（内置完整模拟场景树、目录树、各类资产与缩略图数据），零 Rust/WASM 编译即可快速迭代调试 UI；
  - 默认模式通过 Vite 代理转发 WASM 静态文件与 `/api/export/*` 至本地 `falx-cli editor`，支持改前端实时 HMR 同时联调真实 WebGPU 引擎。
- **构建与测试集成**：
  - `falx-cli build`（`engine/tools/cli/web_build.rs`）自动触发前端打包并将产物同步至 `dist/editor/`（配合 WASM、主机桥接脚本 `engine.js`/`file-system.js` 与 `shaders.fshader` 一起装配）。
  - 保留并同步现有端到端浏览器自动化测试契约（`engine/tools/browser.test.mjs`），补充工作台折叠、拖拽调尺寸、场景树交互、资源浏览器视图切换与缩略图缓存的自动化验证。
- **缩略图缓存复用现有文件通道（零新网络协议）**：
  - `.falx/thumbnails/<uid>_<hash>.png` 与 `.falx/thumbnails/index.json` 完全复用 `LocalFileSystem` 与 `HttpFileSystem` 的标准文件读写通道（HTTP 侧走标准 `GET` 静态读取，可写 HTTP/本地目录支持异步回写）。
  - `DirectoryProject::authoring_hashes()` 继续排除 `.falx/` 前缀，确保缩略图缓存写入永不将工程标记为未保存（dirty），也不进入 `.zip` 源码导出或破坏冲突检测。
- **Rust 编辑器服务轻量扩展**：
  - `falx-editor` 新增 `editor_duplicate_entity(id)`（含递归子树复制、名称后缀生成与完整 Undo/Redo 事务）及用于缩略图哈希校验的轻量源内容摘要字段（附加在 `state_json` 的 `assets[]` 项中，如 `contentHash`）。

## 设计视图

### 功能设计

#### 1. 工作台整体布局与交互
- **顶部标题栏（Header，38px）**：左侧品牌标识 + 分组菜单（`工程 ▾`、`导出 ▾`、`视图 ▾`），中部工程名与保存状态胶囊（已保存/未保存），右侧高频快捷操作（保存、撤销、重做、视口专注模式开关）。下拉菜单内覆盖全部既有操作（新建、打开本地目录、打开 ZIP、打开 HTTP 目录、下载 ZIP、导出 Web/DX12/Vulkan/APK、工作区布局预设、重置布局）。
- **左侧 Activity Rail（38px）+ 左侧停靠区（默认 260px，范围 180–480px）**：默认注册「场景层级」面板，Rail 底部保留扩展位/占位视图切换示例以验证多面板切换能力；点击当前激活图标或面板标题栏折叠按钮可收起左侧区域至仅剩 Rail，再次点击即恢复。
- **右侧 Tool Rail（38px）+ 右侧停靠区（默认 310px，范围 240–520px）**：默认注册「属性检查器」面板，支持切换扩展面板（如打开资产编辑标签页时无缝承接材质/模型属性编辑）及一键折叠/展开。
- **底部 Dock 区（默认 250px，范围 140–520px）**：标题栏左侧为可切换面板标签（`资源浏览器`、`控制台日志`含未读错误计数徽标），右侧为当前面板工具操作 + 最大化按钮 + 折叠按钮；折叠后收缩为 28px 底部标题条，点击标签或展开按钮即恢复。
- **中央编辑器区（Editor Tabs + Viewport Stage）**：顶部多标签栏（固定 `主场景` + 可关闭的贴图/模型/材质标签页）；主场景与 3D 预览共享同一 WebGPU `<canvas>`；开启「视口专注模式」时自动隐藏左/右/下停靠区并在视口右上角提供醒目的“退出专注”浮动按钮。
- **分割条（Splitter）**：所有可调边界均提供 4px 命中热区、悬停高亮提示、拖拽实时更新且不触发 3D Canvas 上下文丢失，双击分割条重置该区域至默认尺寸；所有尺寸、折叠态与激活面板 ID 自动持久化到 `localStorage`。

#### 2. 场景层级（Hierarchy）
- 顶部集成活动场景选择器、实时搜索框、组件类型过滤芯片（全部 / 网格 / 光源 / 相机 / 环境）及快捷创建下拉按钮（立方体 / 球体 / 平面 / 方向光 / 点光 / 聚光灯 / 空节点）。
- 树形列表支持父节点折叠箭头的展开/收起；每行展示层级缩进参考线、类型 SVG 图标、节点名称、快捷眼睛显隐按钮与简洁类型标记；若祖先隐藏，子节点呈现降低不透明度的继承隐藏态。
- 支持双击或按 `F2` 内联编辑名称（`Enter` 提交、`Esc` 取消）；拖拽节点到另一节点上设为子级，拖至列表底部空白区解绑回根节点；支持右键菜单与常用快捷键（`Ctrl+D` 复制、`Delete` 删除、`Ctrl+Z/Y` 撤销重做）。

#### 3. 资源浏览器（Content Browser）与缩略图系统
- **工具栏**：左侧为可点击跳转的面包屑路径（`assets › materials`），右侧依次为关键字搜索、类型过滤下拉、网格/列表视图切换按钮、缩略图缩放滑块（网格模式下控制卡片宽度 88–180px）、导入资源按钮及 `+ 新建 ▾`（新建材质 / 新建场景 / 新建文件夹）。
- **目录树**：支持多层目录展开/折叠与目录选中高亮；新建的空文件夹在会话中保持可见以便直接拖入或创建资产；支持将右侧资产卡片拖拽到左侧目录树节点上触发 `editor_move_asset`（保持 `AssetUid` 不断链）。
- **内容区与缩略图**：
  - 网格视图展示带 1:1 缩略图画幅、类型色带角标与名称的资产卡片；列表视图展示紧凑表格（缩略微图、名称、类型、Package Path、元数据标记）。
  - 拖拽 Mesh 资产到场景层级节点创建子网格实体，拖拽 Material 资产到带 `MeshRenderer` 的节点替换材质槽 0；从操作系统拖入 `.glb/.gltf/.png/.jpg/.hdr` 至内容区显示全区虚线投放提示并导入到当前目录。
  - 右键资产提供上下文菜单：打开独立标签页、放入主场景（仅 Mesh）、重命名、移动到目录、删除（有引用时按现有规则提示引用方并支持强制删除）。

#### 4. 属性检查器、资产编辑器与控制台
- **属性检查器**：选中实体时分可折叠卡片展示「基础信息」「Transform（含 X/Y/Z 轴标签色条与鼠标左右拖拽微调 Scrubber）」「MeshRenderer」「Light（含颜色选择器与强度/范围/阴影开关）」「Environment & IBL」「Transform Animator」；选中资产时展示资产摘要、缩略大图、源文件/UID/`.meta` 状态与快捷动作。
- **材质/模型/贴图独立标签页**：
  - 切换至材质标签页时，视口顶部展示精简预览悬浮条（球体/立方体切换、资产路径），完整 PBR 参数与五通道贴图绑定在右侧属性面板中以统一分组卡片编辑并实时热更新。
  - 切换至模型标签页时，视口顶部展示精简预览悬浮条（动画下拉、顶点数/三角面统计），模型材质槽重定向与内嵌子资产提取在右侧属性面板以清晰列表呈现。
  - 切换至贴图标签页时，采用与工作台一致的深炭灰棋盘画布、通道/Mip/目标平台切换栏及右侧 `.meta` 分平台压缩规则面板。
- **控制台日志**：底部标签显示错误计数徽章；工具栏支持 `全部 / Info / Warn / Error` 过滤、文本过滤与清空；日志条目带时间戳、级别标签与等宽字体对齐。

#### 5. 失败处理与降级
- WebGPU 不可用或初始化失败时，在视口蒙层清晰展示错误原因并写入 Error 日志，非 3D 区域 UI 保持可读不崩溃。
- 缩略图缓存文件读取失败（404、损坏或跨域受限）或解码失败时，静默回退至按类型懒生成；若懒生成亦失败，则回退至对应类型的矢量占位图标并在日志记录低侵入警告，永不阻塞资产列表渲染。
- HTTP 只读工程或本地存储写缓存受阻时，跳过 `.falx/thumbnails/` 回写并仅保留内存缓存，不弹出保存错误。
- 保存冲突、导入无效文件、循环父子级、重名资产等操作错误统一通过底部状态栏与 Error 日志反馈，不中断当前编辑状态。

### 技术设计

#### 整体方案

```mermaid
flowchart TB
    subgraph Build["构建与开发入口"]
        DevMock["Vite Dev (?mock=1)"]
        DevLive["Vite Dev (Proxy -> falx-cli)"]
        CliBuild["falx-cli build -> Vite build + WASM + Host JS"]
    end

    subgraph Frontend["engine/editor/ui (React 19 + TypeScript + Zustand)"]
        Tokens["Design Tokens & Shared Components"]
        Shell["Workbench Shell (Header / Rails / Splitters / Focus Mode)"]
        Registries["PanelRegistry + CommandRegistry"]
        Store["Zustand Stores (workbench / editor / selection / console)"]
        Panels["Hierarchy / Viewport & Tabs / ContentBrowser / Inspector / Console"]
        ThumbPipe["ThumbnailPipeline (Generator Registry + Concurrency Queue + .falx Cache)"]
        Bridge["EngineBridge Interface (WasmEngineBridge | MockEngineBridge)"]
    end

    subgraph Storage["持久化与引擎层"]
        ProjectFS["ProjectStorage (LocalFileSystem / HttpFileSystem / ZIP)"]
        Wasm["falx-editor WASM + WebGPU Runtime"]
    end

    DevMock --> Bridge
    DevLive --> Bridge
    CliBuild --> Frontend
    Shell --> Registries --> Panels
    Panels --> Store
    Panels --> ThumbPipe
    Panels --> Bridge
    Tokens --> Shell
    Tokens --> Panels
    ThumbPipe --> ProjectFS
    Bridge --> Wasm
    Bridge --> ProjectFS
```

- **单一状态归属**：
  - `useWorkbenchStore`（持久化至 `localStorage`）：三边停靠区尺寸、折叠态、激活面板 ID、底部最大化态、视口专注模式与布局预设。
  - `useEditorStore`：引擎同步过来的工程快照（`name / dirty / undo / redo / activeScene / scene / assets / pendingWrites / pendingDeletes`）、当前选中实体或资产、打开的编辑器标签页、空目录集合与资源浏览器视图偏好（网格/列表、缩略图尺寸、当前目录）。
  - `useConsoleStore`：结构化日志列表（`id / time / level / message`）、筛选条件与未读错误计数。
- **EngineBridge 抽象边界**：所有业务面板仅通过 `EngineBridge` 接口调用引擎动作，绝不直接触碰 `window` 或底层 WASM 导出，从而使 `WasmEngineBridge` 与 `MockEngineBridge` 共享 100% 同一套 UI 代码。
- **PanelRegistry 扩展边界**：新窗口只需注册 `PanelDescriptor`（`id / region / title / icon / badge / component`），工作台自动在对应 Rail 或 Dock Tab 渲染入口并接管折叠/持久化。

#### 关键结构

- **面板注册描述（`PanelDescriptor`）**：
  - `id: string`、`region: "left" | "right" | "bottom"`、`title: string`、`icon: IconName`、`order: number`、`badge?: () => number | string | null`、`render: ComponentType`。
- **缩略图管线接口（`ThumbnailGenerator` & 缓存键）**：
  - `ThumbnailKey = "${uid}_${contentHash}"`，落盘路径 `.falx/thumbnails/${uid}_${contentHash}.png`，可选索引 `.falx/thumbnails/index.json`（记录 `Record<uid, { hash: string, path: string }>` 便于 HTTP 工程一次性得知哪些缩略图已存在，避免大量 404 探测）。
  - `ThumbnailGenerator` 按 `ResourceKind` 注册：`{ kind, supportsCache: boolean, generate(asset, bridge): Promise<Blob | string> }`；内置并发队列（默认并发 3）+ 内存 ObjectURL LRU 缓存，并在资产 `contentHash` 变化时自动失效旧条目。
- **Rust 端新增接口与状态字段**：
  - `Editor::duplicate_entity(&mut self, id: u32) -> Result<u32>` 与 WASM 导出 `editor_duplicate_entity(id: u32) -> i32`（输出新实体 ID 或刷新状态）。
  - `Editor::state_json()` 为每个资产记录补充短内容哈希 `contentHash`（基于源文件及 `.meta` 字节的 16 字节 hex 摘要），用于精确驱动缩略图缓存键与失效。
  - `DirectoryProject` 保持 `.falx/` 排除在 `authoring_hashes()` 之外；`LocalFileSystem` 与 `HttpFileSystem` 保持对 `.falx/thumbnails/` 的读写支持，且 `ProjectStorage` 仅在打开工程时按需读取 `.falx/thumbnails/index.json`（不把缩略图字节全部灌入 WASM 内存）。

#### 实现流程

1. **阶段一：独立 HTML 原型交付与确认关口**
   - 创建单文件可交互原型 `docs/design/editor-ui-prototype.html`（完整内联深炭灰 Design Tokens、线性 SVG 图标、左右 Activity/Tool Rail、可折叠与可拖拽分割条、视口专注模式、场景层级树、资源浏览器目录树/面包屑/网格列表切换/缩略图滑块/Canvas 实时材质球缩略图、属性检查器 Scrubber 与控制台日志）。
   - 提交用户直接在浏览器中打开体验并评审视觉与交互；如用户提出样式或交互调整，先迭代原型直至明确确认，再进入阶段二。
2. **阶段二：前端框架落地、缩略图缓存与后端/CLI 联调**
   - 在 `engine/editor/ui/` 搭建 Vite + React 19 + TypeScript + Zustand 工程，沉淀确认后的 CSS Tokens 与组件，实现 `Workbench`、`PanelRegistry`、`CommandRegistry`、`MockEngineBridge` 与 `WasmEngineBridge`。
   - 在 `falx-editor` 补充 `editor_duplicate_entity` 与 `assets[].contentHash`，在 `ProjectStorage` 与 `ThumbnailPipeline` 中接通 `.falx/thumbnails/` 读/懒生成/按需异步回写链路。
   - 更新 `engine/tools/cli/web_build.rs`，让 `falx-cli build` 触发前端生产构建并与 WASM/宿主脚本合并输出至 `dist/editor/`。
   - 运行 Rust 单元测试、前端类型检查与构建、以及 Playwright 浏览器 E2E 回归（覆盖原有全流程与新增工作台/缩略图/层级交互场景）。

### 预估改动面

- **设计原型**：`docs/design/` 新增独立可交互静态 HTML 风格原型（阶段一验收载体）。
- **编辑器前端**：`engine/editor/ui/` 整体重构为 Vite + React 19 + TypeScript + Zustand 模块化工程；根目录 `package.json` 增加前端开发/构建脚本与对应前端依赖。
- **Rust 编辑器与构建工具**：`engine/editor/`（服务层新增实体复制与资产 `contentHash`，WASM 桥接导出对应接口）、`engine/tools/cli/`（更新 Web 编辑器构建与产物同步逻辑，确保 `.falx/thumbnails/` 与既有工程清单兼容）。
- **测试范围**：`cargo test`（含 `falx-editor` 实体复制与 `state_json` 回归）、前端 `tsc` + `vite build`、Playwright 浏览器测试（`engine/tools/browser.test.mjs`，适配并扩展工作台交互、缩略图与导出全链路验证）。
- **Wiki 目标**：更新 `docs/wiki/engine/architecture.md`（同步浏览器编辑器技术栈、可扩展工作台结构与 `.falx/thumbnails/` 派生缓存约定）。

## 验收

- 阶段一独立 HTML 风格原型 → `docs/design/editor-ui-prototype.html` 可在现代浏览器直接打开，完整演示深炭灰风格、左右 Rail 切换与收起、拖拽调尺寸、视口专注、场景树交互、资源浏览器目录/网格列表/缩略图滑块、属性面板与日志，并获用户确认；证据：原型文件交付与用户确认回复。
- 快速迭代 Mock 预览 → 运行前端开发服务器并以 `?mock=1` 打开后，无须编译 Rust/WASM 即可完整操作工作台全部面板、拖拽调尺寸、折叠/展开与模拟资产浏览，且无控制台报错；证据：开发预览启动与 Playwright/浏览器验证记录。
- 可扩展工作台与持久化 → 左/右/下区域均支持通过 Rail/Tab 切换与一键收起展开、拖拽分割条调尺寸（双击重置）、进入/退出视口专注模式与切换布局预设，刷新页面后布局状态从 `localStorage` 正确恢复；证据：Playwright 自动化断言。
- 场景层级增强交互 → 支持展开/折叠子树、关键字与类型过滤、内联重命名、拖拽设父级与拖回根节点、复制节点（含子树）与删除，且全部操作支持撤销/重做并同步更新 3D 视口；证据：Rust 单元测试 + Playwright 自动化断言。
- 资源浏览器与缩略图缓存 → 支持目录树展开/折叠、新建文件夹、面包屑跳转、网格/列表视图切换、缩略图尺寸调整、拖拽移动资产不断链；PNG/JPG、HDRI 与 Material 均生成可视化缩略图，修改材质参数后对应缩略图刷新；本地目录与 HTTP 工程打开时命中 `.falx/thumbnails/` 缓存且不将工程标为未保存（dirty）；证据：Playwright 自动化断言与网络/文件缓存检查。
- 属性检查器与独立资产编辑器 → 属性分组可折叠且支持轴标签拖拽微调；双击贴图/模型/材质资产打开独立标签页时界面风格统一，模型材质槽重定向、材质参数热更新与贴图分平台 `.meta` 懒重压缩功能正常；证据：Playwright 自动化断言。
- 构建与既有全链路回归 → `falx-cli build` 产出完整 `dist/editor/`，本地编辑器托管、OPFS/目录保存冲突检测、HTTP 只读工程打开、ZIP 导入导出及 WebGPU/DX12 导出与播放器验证全部通过且零 `pageerror`；证据：`cargo test`、前端 `build`、`npm run test:host` 与 `npm run test:browser` 完整通过输出。
