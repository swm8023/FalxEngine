> 由 scope skill 于 2026-12-22 生成
> 状态：已批准 2026-12-22
> 读者：实施 Agent 与审阅者

# 新 ECS 底座、Bevy 风格主流 ECS-UI、Rhai Gameplay 与编辑器 Play 模式

## 目标

当前 FalxEngine 仅支持在编辑器中浏览与编辑单张 Map，以及在四端启动器中静态播放单入口场景：Windows 与 Android 启动器直接取 `.fpak` 内扫描到的首个场景而非按工程配置加载初始 Map，打包闭包仅收集单场景依赖；引擎缺乏编辑器 Play-In-Editor（PIE）试玩闭环、跨四端统一输入系统、Gameplay 运行时与游戏内 UI 系统；同时既有 `engine/runtime/ecs/ecs.rs` 为精简 `SparseSet` 实现，缺少 `Resource`、`Events`、`Commands`、多组件并发可变查询及组件生命周期 Hook，难以承载复杂 ECS-UI 与 Gameplay 协作。

本次改造旨在端到端打通 **新 `bevy_ecs` 底座 + Bevy 风格完整主流屏幕空间 ECS-UI + UE 式中心化 `GameMode` Rhai Gameplay 运行时 + 跨四端统一输入与多 Map 启动流 + 双端编辑器原地 Play 模式（PIE）**：
- 在 Web 编辑器与 Windows 原生编辑器中浏览任意 Map 时，点击 **Play** 即可热加载该 Map 的 Gameplay 脚本与初始 UI，在隔离的运行态 `World` 中交互试玩，停止后无损恢复编辑态；
- 在 WebGPU、Windows DX12、Windows PC Vulkan 与 Android ARM64 Vulkan 独立发布端打开时，统一按配置加载初始 Map（`entry_scene`）并运行对应 Gameplay 与 UI，支持运行态切换 Map 并保留跨 Map 持久状态。

## 决策基线

### 需求决策

- **端到端垂直闭环范围**：单轮同步交付新 ECS 底座迁移、四端统一初始 Map 启动与多 Map 切换、跨四端输入管线、编辑器原地 Play 模式（Web 与 Windows 原生）、Rhai `GameMode` Gameplay 运行时以及完整主流屏幕空间 ECS-UI。
- **新旧 ECS 过渡策略**：
  - 将既有 `engine/runtime/ecs/` 迁至 `engine/runtime/ecs_deprecated/` 暂作保留（后续独立清理移除）；
  - 将精简版 `bevy_ecs` 完整源码移入 `engine/runtime/ecs/`，引擎运行态 `World`（3D 场景、Gameplay、ECS-UI）统一切换至新 `ecs`，保证 3D 实体与 UI 节点运行在同一个 `World` 内。
- **纯 UE 中心化 `GameMode` Gameplay 模型**：
  - 玩法脚本置于工程 `scripts/` 目录（`.rhai`），编辑器点 Play 即热加载（改脚本无需重编引擎），导出时随 `.fpak` 打包发布至四端，同时底层保留 Rust 原生 Gameplay 扩展接口；
  - `project.toml` 保留发布入口 `entry_scene`，新增可选 `editor_startup_scene`（编辑器默认打开 Map，未配置时回退 `entry_scene`）、默认 `default_game_mode`、默认 `default_ui` 与默认字体 `default_font`；
  - 每张 `.scene.toml` 可通过可选 `[gameplay]` 配置段覆写本图 `game_mode` 与 `initial_ui`（留空则继承工程默认）；
  - 提供跨 Map 存活的 `GameInstance` 持久键值状态（切 Map 时保留，退出编辑器 Play 时销毁重置）；
  - 所有实体操控、相机控制、动态标签/属性管理、UI 驱动与切 Map 均由 `GameMode` 集中调度，本轮场景实体不单独挂脚本。
- **Bevy 风格完整主流屏幕空间 ECS-UI**：
  - UI 采用声明式独立资产 `.ui.toml`（字体 `.ttf` / `.otf` 同步作为独立资产类型纳入工程），统一纳入 UID 注册、依赖闭包、磁盘 Cook 缓存与 `.fpak` v3 打包；引擎内置一份轻量兜底字体，保证未配置自定义字体时仍可正常渲染基础文本。
  - **布局与视觉组件**：`UiNode`（Flexbox / Grid / 绝对定位、Margin / Padding / Gap、Min / Max / AspectRatio、`Overflow` 裁剪）、`UiZIndex` / `UiGlobalZIndex`、`UiBackgroundColor`、`UiBorderColor` / `UiBorderRadius` / `UiOutline`、`UiImage`（含九宫格 Sliced 拉伸与着色）、`UiText`（自动换行、对齐、中文/多语言字形图集与字号/颜色样式）。
  - **主流交互控件**：`UiButton`（Normal / Hovered / Pressed / Disabled 状态与点击事件）、`UiProgressBar`、`UiSlider`（水平/垂直拖动与步进值变更）、`UiCheckbox` / `UiToggle`、`UiRadioGroup` / `UiRadioButton`、`UiScrollView` / `UiScrollPosition`（滚轮与拖拽滚动、Scissor 裁剪与滚动条）、`UiTextInput`（焦点、光标、选区、基础字符/退格/删除/方向键与提交事件）、`UiDropdown`（展开选单与选中切换）、`UiModal` / `UiOverlay`（模态浮层与底层输入阻断）。
- **编辑器原地 Play 模式（PIE）与四端启动流**：
  - 浏览器 WebGPU 编辑器与 Windows 原生编辑器主视口工具栏均提供 `Play / Pause / Stop` 控制；
  - 点击 Play 以当前打开的 Map 最新内容（含未落盘编辑状态及最新 `scripts/`、`.ui.toml`）实例化独立 `WORLD_PLAY`，自动隐藏 Gizmo/辅助网格、暂停编辑器漫游、将左侧层级树与右侧 Inspector 锁定为只读，视口输入优先交给游戏内 UI 再交给 Gameplay；
  - 点击 `Stop`、`Shift+Esc`（始终无条件立即退出 Play）或普通 `Esc`（优先关闭顶层 `Modal` 或取消 `TextInput` 焦点，无占用时直接退出 Play）将销毁 `WORLD_PLAY` 与临时 `GameSession`，无损恢复编辑态 `WORLD_MAIN`、场景数据与原编辑视角；
  - 独立发布端（Web / DX12 / PC Vulkan / Android APK）统一读取导出生成的 `boot.json` 从 `entry_scene` 启动，打包时纳入工程内全部场景及其脚本、UI、字体与 3D 依赖闭包，支持运行态切换 Map。
- **失败处理与兼容性约束**：
  - Rhai 脚本语法错误、运行异常或触发单帧指令数上限时，必须捕获并向编辑器控制台/引擎日志输出可读错误，安全暂停或停止当前 Play 会话，严禁崩溃或污染编辑态 `WORLD_MAIN`；
  - 缺失可选 `game_mode` / `initial_ui` / 字体资产时记录明确告警并降级（无脚本空跑、跳过缺失 UI 或回退内置字体）；
  - 存量工程（未声明 `[gameplay]`、`scripts/` 或 `.ui.toml` 的 `examples/small-scene`、`examples/pbr`、`examples/college-office`）保持 100% 向后兼容；新建独立多 Map 样例工程 `examples/gameplay-ui-demo` 完整演示与回归验证全链路。
- **明确不做**：
  - 场景实体独立挂脚本组件；
  - 系统级中文 IME 候选框/组合输入协议集成；
  - 3D 世界空间 UI（World-Space UI）；
  - 编辑器内拖拽式可视化 UI 画布设计器；
  - UI 关键帧动画曲线系统；
  - Play 期间在 Hierarchy / Inspector 中实时双向查看与编辑 `WORLD_PLAY` 运行态实体；
  - 物理碰撞与音频子系统。

### 技术决策

- **本地源码托管精简 `bevy_ecs`（`engine/runtime/ecs/`）**：
  - 将 `bevy_ecs` 及必需内部配套源码子包（`bevy_ecs_macros`、`bevy_ptr`、`bevy_platform`、`bevy_utils`、`bevy_tasks`、`bevy_macro_utils`）完整移入 `engine/runtime/ecs/`，保留各自最小 `Cargo.toml` 子包边界，由 `falx-runtime` 通过本地相对 `path` 依赖接入（满足 Rust `proc-macro` 独立 crate 硬约束并保留增量编译隔离）；
  - 严格关闭 `bevy_reflect`、`backtrace`、`trace` 特性（Profiler 埋点继续使用 Falx 自研 `profile_scope!` 宏），在根 `Cargo.toml` 的 `exclude` 中隔离这批第三方子包使其不干扰工作区 `clippy -D warnings`；
  - 通用基础小工具 crate（`hashbrown`、`indexmap`、`bitflags`、`bumpalo`、`smallvec`、`thiserror`、`fixedbitset`、`nonmax`、`arrayvec`、`slotmap`、`derive_more`、`variadics_please`、`concurrent-queue` 等）由 Cargo 统一解析去重，避免与 `wgpu` / `serde` 产生双份编译。
- **跨 `World` 身份隔离与两桶同步无缝衔接**：
  - 在 `World` 维护单调递增 `world_instance_id: u64`，并入 `view_key` 与 `object_key` 哈希以等价替代旧 `Entity.owner` 语义，保证重载与 Edit/Play 切换时时间历史（TAA/MotionVector/Exposure）正确重置；
  - 依托 `bevy_ecs` 原生组件变更 `Tick`、`Changed`、`RemovedComponents` 维持既有严格两桶 `SceneDelta`（`Transform` + `RenderState`）增量同步协议，对既有 3D PBR / RenderGraph / RHI 管线零破坏。
- **Bevy 风格 ECS-UI 技术栈（全纯 Rust，零 C 交叉编译依赖）**：
  - 布局求解采用纯 Rust `taffy`（`TaffyTree`），通过 `UiSurface` Resource 维护 `Entity <-> taffy::NodeId` 映射与叶节点测量回调；
  - 文本排版、自动换行、光标定位与字形光栅化采用纯 Rust `cosmic-text`（显式通过 `FontSystem::new_with_fonts` 注入内置字体与已加载的 `.ttf/.otf` 字体字节，禁用 `wasm32`/Android 不可用的系统字体目录扫描），并维护按需打包的动态字形图集纹理；
  - 2D 渲染在 RenderGraph 的 `FeaturePoint::AfterOutput`（ToneMap / 后处理之后、呈现之前）注入统一 `UiRenderFeature` Pass，使用单个离线编译的内置 WESL UI Shader（`engine/assets/shaders/ui.shader.toml` → WGSL / SM6 DXIL / SPIR-V 编入 `shaders.fshader`），支持实心/圆角矩形、边框与轮廓、普通与九宫格采样贴图、字形图集 Alpha 混合与硬件 Scissor 裁剪，四端表现完全一致。
- **Rhai 跨四端脚本引擎与 `GameplayHost` 抽象**：
  - 选用纯 Rust `rhai`（关闭默认特性，启用 `std`，在 `wasm32` 启用 `wasm-bindgen` 随机数适配，零 C 工具链依赖），为每次脚本回调强制配置单帧最大操作数 `max_operations` 沙箱上限；
  - 运行时通过 Rust `GameplayHost` Trait 解耦底层引擎与脚本语言，Rhai 作为内置默认实现，同时支持未来或原生项目直接注册 Rust 原生 `GameplayHost`，两者共用同一套 `World` 读写与命令队列接口。
- **统一资产扩展与四端 `boot.json` 协议**：
  - `ResourceKind` 扩展 `UiLayout = 8`、`Script = 9`、`Font = 10`，对应 Cooked 二进制魔数 `FLXUIL01`、`FLXSCR01`、`FLXFNT01`；`PackagePath` 同步放行 `/scripts/` 逻辑根路径（与 `/assets/`、`/engine/` 并列）；
  - 工程扫描新增 `scripts/**/*.rhai`（走 `source + .meta` 声明稳定 `uid`，确保脚本移动/重命名不断链）、`assets/**/*.ui.toml`（原生 TOML 内嵌 `uid`，无 `.meta`）与 `assets/**/*.{ttf,otf}`（走 `source + .meta`）；
  - 导出打包（Web / DX12 / PC Vulkan / Android）统一将工程内全部场景及其传递依赖（含脚本、UI、字体、贴图、材质、网格、动画、IBL）打入 `.fpak` v3，并统一输出 `boot.json`（Web 根目录、Native 同目录、Android APK `assets/boot.json`），同时保留原有 `paks.json`（含 APK `assets/paks.json`）以兼容既有工具链与测试；四端启动器优先读取 `boot.json` 启动并支持运行态切 Map，对缺失 `boot.json` 的旧版包回退兼容旧 `paks.json` 启动路径。
- **跨四端输入系统与优先级路由**：
  - 新增 `falx_runtime::input` 模块，定义平台无关的 `InputEvent` 与帧级 `InputState` Resource（按键状态、逻辑/物理指针坐标、指针按键、滚轮、触控点、字符输入），分别由浏览器 Canvas、Windows 原生编辑器 WebView2/视口消息、Win32 `window_proc` 与 Android `android_activity` 输入流接入；
  - 每帧输入严格按 **顶层 `UiModal` 遮罩阻断 → `UiStack` 顶层到底层逆序命中（受父级 `Overflow` Scissor 约束）→ 未被 UI 消费的输入再流向 `GameMode` Gameplay** 的固定顺序路由，杜绝点击 UI 按钮时穿透触发 3D 玩法或视角移动。

## 设计视图

### 功能设计

1. **工程启动、初始 Map 与运行态多 Map 切换**
   - **编辑器打开工程**：读取 `project.toml` 的 `editor_startup_scene`（缺省则使用 `entry_scene`），在 `WORLD_MAIN` 中加载为当前编辑场景；编辑态不执行 `GameMode` 脚本，也不主动挂载游戏内 UI（避免遮挡场景编辑）。
   - **独立发布端启动**：Web、Windows DX12、Windows PC Vulkan 与 Android 启动器统一读取 `boot.json`，按 `entry_scene` 首帧激活对应 Map，随后创建 `GameSession`（初始化跨 Map 的 `GameInstance` 状态表），解析该 Map 生效的 `game_mode` 与 `initial_ui`（Map `[gameplay]` 优先，缺省回退工程默认），加载初始 UI 并触发 `on_start`。
   - **运行态切 Map**：`GameMode` 调用 `game.load_scene(scene_ref)`（支持场景 UID 或逻辑路径如 `/assets/scenes/level2`）时，在当前帧尾安全执行切换——先调用旧 Map 的 `on_stop`、销毁旧 Map 实体与页面 UI（保留 `GameInstance` 状态），再通过既有异步/同步加载器实例化目标场景并流式补齐其依赖资产，启动新 Map 的 `GameMode` 与 `initial_ui`。目标场景缺失或加载失败时记录明确错误并保持当前场景不崩溃。

2. **编辑器原地 Play 模式（PIE）**
   - **入口与工具栏**：浏览器 WebGPU 编辑器与 Windows 原生编辑器共享主视口顶部的 `Play / Pause / Stop` 控件（未播放时显示 `Play`；播放中显示 `Pause/Resume` 与 `Stop`，并展示运行态徽标）。
   - **进入 Play**：以当前编辑中的 `active_scene` 最新内存状态（无需先手动保存即可试玩当前修改）加上磁盘/工程最新的 `scripts/` 与 `.ui.toml` 热构建独立 `WORLD_PLAY`，切换 `Application::active_world` 至 `WORLD_PLAY`；视口立即隐藏 Gizmo、坐标轴、选择轮廓、网格与相机辅助线，暂停编辑器右键/锁定漫游，切换视口输入管线至游戏输入通道，并锁定左侧 Hierarchy 与右侧 Inspector 为只读态（附“运行中已锁定编辑”提示）。
   - **暂停与恢复**：点击 `Pause` 冻结 `WORLD_PLAY` 的 `dt` 推进、脚本 `on_update` 与动画步进，同时保留画面渲染与 `Resume / Stop` 响应。
   - **退出 Play**：点击 `Stop`、按 `Shift+Esc`（无条件立即退出），或在无打开的 `Modal` 且无聚焦的 `TextInput` 时按 `Esc`，均触发 `on_stop`、销毁 `WORLD_PLAY` 与临时 `GameSession`，将 `active_world` 切回未受污染的 `WORLD_MAIN`，完整恢复进入 Play 前的自由视角/标准视图、Gizmo 状态与可编辑面板。
   - **脚本与 UI 失败保护**：Play 启动或运行期间若脚本编译失败、调用非法参数、运行抛错或触发指令数上限，立即将包含脚本路径与行号的错误输出到编辑器控制台面板与日志，自动暂停或回退编辑态，不锁死界面或影响编辑数据。

3. **UE 式中心化 `GameMode` Gameplay 行为**
   - 每个 `GameMode` 脚本（`.rhai`）可选定义四个标准生命周期回调：`on_start(ctx)`、`on_ui_event(ctx, event)`、`on_update(ctx, dt)`、`on_stop(ctx)`。
   - 脚本通过统一上下文访问同一 `bevy_ecs` `World`：
     - **3D 场景控制（`world`）**：按名称/源码 ID/标签查找实体，动态生成/销毁简单实体，读写 `position / rotation / scale / visible`、读写主相机 `eye / look_at / fov_y`、读写灯光强度与颜色、启停 `TransformAnimator`，以及读写实体通用标签 `GameplayTags` 与动态属性 `GameplayProps`。
     - **游戏内 UI 控制（`ui`）**：挂载/卸载/切换 `.ui.toml` 页面，按控件 `id` 查询或设置显隐、文本、颜色、背景、图片 UID、`ProgressBar` 进度、`Slider` 数值与范围、`Checkbox/Toggle` 选中态、`RadioGroup` 选中项、`ScrollView` 滚动偏移、`TextInput` 文本、`Dropdown` 选项与选中索引、`Modal` 开关状态。
     - **输入读取（`input`）**：查询按键按下/持续/抬起、鼠标位置与增量、鼠标按键、滚轮增量、触控状态，以及当前帧输入是否已被 UI 消费（`pointer_captured_by_ui` / `keyboard_captured_by_ui`）。
     - **全局会话（`game`）**：读写跨 Map 持久的 `GameInstance` 键值状态、请求切换场景 `load_scene`、输出日志到编辑器控制台、以及退出 Play（仅 PIE 生效，独立端忽略或按平台安全处理）。

4. **全套主流屏幕空间 ECS-UI 行为**
   - **布局与自适应**：根画布按当前视口逻辑像素尺寸与 DPI 缩放自动适配，窗口缩放时增量重排；支持 Flexbox（`row / column / wrap / justify / align / flex_grow / flex_shrink / gap`）、CSS Grid、绝对定位（`top / right / bottom / left` 百分比或像素）以及 `Overflow::Clip / Scroll / Visible`。
   - **视觉与文本**：支持背景色、独立四边边框宽度与圆角半径、外轮廓 `Outline`、纹理贴图与九宫格 `Sliced`（保证按钮/面板缩放边角不变形）；文本支持字号、行高、左/中/右对齐、自动换行、CJK/多语言字符光栅化与自定义字体资产。
   - **交互控件闭环**：
     - `Button`：响应悬停、按下、禁用态样式切换，在指针于节点内抬起时发出 `Click` 事件；
     - `ProgressBar`：按 `[0.0, 1.0]` 比例驱动填充条宽度/高度；
     - `Slider`：支持点击轨道与持续拖拽调节数值（按 `min / max / step` 夹紧），值变化时发出 `ValueChanged`；
     - `Checkbox / Toggle`：点击翻转布尔态并更新勾选视觉，发出 `Toggled`；
     - `RadioGroup / RadioButton`：同组互斥单选，选中变更时发出 `SelectionChanged`；
     - `ScrollView`：子内容超出可视区时通过硬件 Scissor 严格裁剪，支持滚轮与拖动滚动条平滑滚动并限制在合法范围；
     - `TextInput`：点击获取焦点（点击外部或按 `Esc` 失焦），支持显示光标闪烁、左右方向键/Home/End、Shift 选区、基础字符输入、Backspace/Delete 删除及回车触发 `Submitted`，编辑期间阻止按键穿透至 Gameplay；
     - `Dropdown`：点击展开浮层选项列表（自动置顶于高 `GlobalZIndex`），选中后收起更新当前项并触发 `SelectionChanged`，点击外部自动收起；
     - `Modal / Overlay`：打开时在独立高 Z 序渲染半透明遮罩与内容框，严格阻断遮罩下方所有 UI 与 3D 指针/滚轮命中（可选点击遮罩或按 `Esc` 关闭并触发 `ModalClosed`）。

### 技术设计

#### 整体方案

整体遵循 `ecs ← input / scene / ui / gameplay ← application ← render ← launchers / editor` 单向依赖边界，确保 `falx-runtime` 仍不反向依赖编辑器或离线构建工具：

```mermaid
flowchart TB
    subgraph Assets["工程资产与构建 (falx-build / falx-cli)"]
        Proj["project.toml + *.scene.toml<br/>*.ui.toml + scripts/*.rhai + fonts"]
        Cook["AssetRegistry + DiskCooker<br/>ResourceKind(Scene..Font) -> .fcook / .fpak v3 + boot.json"]
        Proj --> Cook
    end

    subgraph Hosts["四端宿主与双端编辑器"]
        Ed["Web / Windows 原生编辑器<br/>WORLD_MAIN (Edit) <-> WORLD_PLAY (PIE)"]
        Pl["Web / DX12 / Vulkan / Android 播放器<br/>统一读取 boot.json -> entry_scene"]
    end

    subgraph Runtime["falx-runtime (统一新 runtime/ecs = bevy_ecs)"]
        In["InputState Resource<br/>键鼠 / 滚轮 / 触控 / 字符"]
        World["Unified bevy_ecs::World<br/>3D Entities + ECS-UI Entities + Tags/Props"]
        UiSys["ECS-UI Systems<br/>UiStack HitTest -> Widgets -> Taffy Layout -> Cosmic-Text Atlas -> UiDrawList"]
        Gp["GameplaySession (Rhai / Rust Host)<br/>GameInstance + GameMode + Deferred Commands"]
        Sync["3D 两桶增量同步 (Changed/Removed)<br/>+ UiDrawList 传递至 Frame"]
        RG["RenderGraph v2<br/>3D PBR / Post / ToneMap -> FeaturePoint::AfterOutput (2D UI Pass)"]

        In --> UiSys
        UiSys -- "UiEvent + Capture Flags" --> Gp
        Gp -- "world / ui / game 读写与切 Map" --> World
        World --> UiSys
        World --> Sync
        UiSys --> Sync
        Sync --> RG
    end

    Cook --> Ed
    Cook --> Pl
    Ed --> In
    Pl --> In
    Ed --> World
    Pl --> World
```

- **数据所有权边界**：
  - `Application` 持有 `AssetStore`、多 `WorldId` 槽位（`WORLD_MAIN`、`WORLD_MODEL_PREVIEW`、`WORLD_MATERIAL_PREVIEW`、`WORLD_PLAY`）与运行态 `PlaySession`（持有 `GameInstance`、当前 `GameMode` 运行时和跨帧延迟切图队列）。
  - 单个 `World` 内部唯一拥有一个 `bevy_ecs::World`、一个逻辑 `Schedule`、`world_instance_id` 以及渲染视角集合；3D 场景实体与 ECS-UI 实体共存于同一 `bevy_ecs::World`。
  - `UiSurface`（持有 `TaffyTree`、`cosmic-text::FontSystem`、`SwashCache`、字形图集与节点映射）作为该 `World` 内的非渲染线程资源随 `World` 生命周期自动创建与销毁；GPU 端字形图集与 2D 顶点数缓冲由 `PbrRenderer` 侧的 `UiRenderCache` 按版本号增量上传（兼容原生端 Game / Render / RHI 三线程流水线）。

#### 关键结构

##### 1. 新 ECS 目录布局与兼容桥接

```text
engine/runtime/
├── ecs_deprecated/       # 原 334 行 SparseSet ECS 源码，过渡期保留不删
└── ecs/                  # 新 ECS 入口模块 + 本地托管精简 bevy_ecs 源码子包
    ├── ecs.rs            # Falx 统一 re-export 与 WorldInstanceId 辅助
    ├── bevy_ecs/
    │   └── macros/       # bevy_ecs_macros (proc-macro crate)
    ├── bevy_ptr/
    ├── bevy_platform/
    ├── bevy_utils/
    ├── bevy_tasks/
    └── bevy_macro_utils/
```

##### 2. 工程、场景、UI 资产与统一启动清单 Schema

- **`project.toml` 兼容扩展**（旧工程省略新增字段时全部为 `None`）：
  ```toml
  name = "Gameplay UI Demo"
  engine_version = "0.2"
  entry_scene = "<entry-scene-uid>"
  editor_startup_scene = "<optional-editor-scene-uid>"
  default_environment = "<optional-env-uid>"
  default_game_mode = "<optional-script-uid>"
  default_ui = "<optional-ui-uid>"
  default_font = "<optional-font-uid>"
  ```
- **`.scene.toml` 兼容扩展**（纯 Map 级覆写，实体不挂脚本）：
  ```toml
  [gameplay]
  game_mode = "<optional-script-uid>"
  initial_ui = "<optional-ui-uid>"
  ```
- **`.ui.toml` 声明式资产结构**：
  - 顶层声明 `uid`、`name`、`default_font`（可选）与树形 `root` 节点（或扁平 `[[nodes]]` 带 `id / parent`）；
  - 每个节点可声明唯一字符串 `id`（供 `GameMode` 脚本索引）、`node`（Flexbox/Grid/绝对定位/Overflow/尺寸/间距）、`z_index` / `global_z_index`、`background`、`border`（宽/色/圆角）、`outline`、`image`（`texture` UID + `scale_mode: stretch | sliced` + 九宫格 `slices` + `tint`）、`text`（`content / font / size / line_height / color / align / wrap`），以及可选交互控件段 `widget`（`button | progress_bar | slider | checkbox | toggle | radio_group | radio_button | scroll_view | text_input | dropdown | modal` 及其初始值/范围/选项）。
- **四端统一 `boot.json`**（Web、DX12、PC Vulkan、Android APK 统一读取）：
  ```json
  {
    "version": 1,
    "platform": "web | dx12 | vulkan | android",
    "entry_scene": "<scene-uid>",
    "shaders": "shaders.fshader",
    "lighting_path": "Forward | TiledForward | DeferredPrimary | Deferred",
    "shadow_map_size": 2048,
    "default_game_mode": "<optional-script-uid>",
    "default_ui": "<optional-ui-uid>",
    "default_font": "<optional-font-uid>",
    "scenes": {
      "/assets/scenes/main": "<scene-uid>",
      "/assets/scenes/level2": "<scene-uid-2>"
    },
    "paks": ["shared.fpak", "game.fpak"]
  }
  ```
- **新增 `ResourceKind` 与 Cooked 二进制格式**：
  - `UiLayout = 8`（`FLXUIL01`，序列化校验后的 `UiLayoutAsset` 与依赖贴图/字体 UID）；
  - `Script = 9`（`FLXSCR01`，UTF-8 Rhai 脚本源码与校验哈希）；
  - `Font = 10`（`FLXFNT01`，原始 `.ttf` / `.otf` 字体字节，不二次转码）。

##### 3. ECS-UI 核心组件与 2D 渲染载荷

- **ECS 组件**：`UiId(String)`、`UiRoot { page_uid: AssetUid }`、`UiNode`（映射至 `taffy::Style` + `OverflowAxis`）、`UiZIndex(i32)`、`UiGlobalZIndex(i32)`、`UiBackgroundColor([f32; 4])`、`UiBorder`、`UiOutline`、`UiImage`、`UiText`、`UiInteraction`（`None | Hovered | Pressed | Disabled`）、`UiComputedNode`（物理/逻辑矩形、有效 Scissor 裁剪框、内容尺寸）、各主流控件状态组件（`UiButton`、`UiProgressBar`、`UiSlider`、`UiCheckbox`、`UiToggle`、`UiRadioGroup`、`UiRadioButton`、`UiScrollView`、`UiTextInput`、`UiDropdown`、`UiModal`）。
- **线程安全渲染快照（兼容 Native 3 线程）**：
  - `Frame` 新增 `ui_passes: Vec<UiPass>`（每个 `TargetId` 对应一份不可变 `Arc<UiDrawList>`）；
  - `UiDrawList` 包含 `viewport_size`、`dpi_scale`、按 Z 序拍平的 `Vec<UiQuadCmd>`（位置/尺寸、UV、背景/边框色、圆角半径、边框宽度、Scissor 矩形、图元类型 `Rect | Textured | Glyph`、可选 `AssetHandle<TextureAsset>` 或字形图集页 ID），以及增量字形图集上传块 `Vec<GlyphAtlasUpload>`；
  - `UiRenderFeature` 注册于 RenderGraph `FeaturePoint::AfterOutput`，按 `UiQuadCmd` 的 Scissor 与纹理批次合批绘制到最终显示目标（直接输出 sRGB 显示空间，不受 3D Bloom/TAA/ToneMap 干扰）。

##### 4. `InputState` 与 Rhai `GameplayHost` API 边界

- **`InputState` Resource**：维护 `keys_down / keys_just_pressed / keys_just_released`、`pointer_pos`、`pointer_delta`、`pointer_buttons`、`wheel_delta`、`text_chars: Vec<char>`、`viewport_size`、`dpi_scale`，以及帧内由 UI 系统回写的 `pointer_captured_by_ui: bool` 与 `keyboard_captured_by_ui: bool`。
- **Rhai 宿主 API（`ctx` 对象方法，单帧操作受 `max_operations` 保护）**：
  - `world`：`find_entity(name)`、`find_by_tag(tag)`、`spawn_empty(name)`、`despawn(entity)`、`get/set_position`、`get/set_rotation`、`get/set_scale`、`get/set_visible`、`get/set_camera(eye, look_at, fov_y)`、`set_light_intensity`、`set_animator_playing`、`add/remove/has_tag`、`get/set_prop`；
  - `ui`：`mount(ui_path_or_uid)`、`unmount(ui_path_or_uid)`、`set_visible(id, bool)`、`get/set_text(id, str)`、`set_color(id, r, g, b, a)`、`set_image(id, tex_uid)`、`get/set_progress(id, f32)`、`get/set_slider(id, f32)`、`get/set_checked(id, bool)`、`get/set_radio(group_id, value)`、`get/set_scroll(id, x, y)`、`get/set_input_text(id, str)`、`get/set_dropdown_index(id, i64)`、`set_dropdown_options(id, array)`、`set_modal_open(id, bool)`；
  - `input`：`key_down(key)`、`key_pressed(key)`、`key_released(key)`、`mouse_pos()`、`mouse_delta()`、`mouse_down(btn)`、`mouse_pressed(btn)`、`wheel_delta()`、`ui_captured_pointer()`、`ui_captured_keyboard()`；
  - `game`：`get/set_state(key, val)`（读写 `GameInstance`）、`load_scene(scene_path_or_uid)`、`log(msg)`、`stop_play()`。

#### 实现流程

1. **统一启动与切 Map 流程（四端播放器 & PIE 共用核心逻辑）**
   - 播放器启动时读取 `boot.json` 并挂载 `paks`（Web 走 `CacheDirectoryMount<HttpFileSystem>`，Native/Android 走 `MultiMountLoader`），注册场景路径表与工程默认配置，同步/优先加载 `entry_scene` 资产实例化 `World` 并激活渲染；
   - 后台流式加载器按场景及 UI 依赖（含脚本、`.ui.toml`、字体、UI 贴图、3D 网格/材质/贴图）渐进投递至 `AssetStore`；当目标 `game_mode` 脚本与 `initial_ui` 抵达时（首帧若已就绪则立即执行，异步到达则就绪帧触发一次）完成挂载并执行 `GameMode::on_start`；
   - 运行态调用 `game.load_scene(...)` 仅入队延迟请求，在当前帧脚本结束后触发：调用旧 `on_stop` → 销毁旧场景实体与 UI 实体（保留 `GameInstance`）→ 重建新场景 `World`（更新 `world_instance_id` 触发时间历史重置）→ 为新场景启动异步依赖流送 → 挂载新 `GameMode` 与 `initial_ui`。

2. **编辑器 PIE 进入 / 暂停 / 退出流程（Web 与 Windows 原生双编辑器）**
   - **进入 Play**：前端通过 `EngineBridge` 调用 `editor_play_start` → 编辑器后端/Wasm 收集当前 `active_scene` 最新内存 TOML、当前工程最新 `scripts/`、`.ui.toml` 与字体/贴图映射，Cook 为内存 `CookedAsset` 批量注入 `AssetStore` → 在 `WORLD_PLAY`（`WorldId(4)`）实例化运行态 `World` 与 `PlaySession` → `Application::set_active_world(WORLD_PLAY)` → 前端隐藏 Gizmo/导航层并将视口 DOM/WebView2 指针与键盘事件改发至 `engine_push_input`；
   - **暂停/恢复**：前端调用 `editor_play_pause(bool)`，仅暂停 `WORLD_PLAY` 的模拟步进，不销毁状态；
   - **退出 Play**：前端调用 `editor_play_stop` → 触发 `on_stop` → 移除 `WORLD_PLAY` 与 `PlaySession` → `Application::set_active_world(WORLD_MAIN)` → 恢复编辑态免费视角/正交投影与工具栏状态，零修改回写编辑工程。

3. **单帧执行与渲染流水线**
   - **阶段 1（输入收集）**：宿主将本帧原生/浏览器输入事件归一化推送至 `InputState`。
   - **阶段 2（UI 布局准备与命中交互）**：若存在未布局的新增/变更 UI 节点，先执行 Taffy 布局同步；构建 `UiStack` 逆序执行命中检测（遇打开的 `UiModal` 截断下层命中）、更新悬停/按下/拖拽滑条/滚动/单复选/文本框焦点与光标/下拉展开状态，发射 `UiEvent` 并设置 `pointer_captured_by_ui` / `keyboard_captured_by_ui`。
   - **阶段 3（Gameplay 调度）**：`PlaySession` 将本帧 `UiEvent` 逐条回调 `GameMode::on_ui_event`，随后执行 `GameMode::on_update(dt)`（若异常或超指令上限则捕获日志并安全中止模拟）；接着冲刷延迟命令（实体增删、UI 挂载/卸载、切 Map）。
   - **阶段 4（3D 更新与 UI 终态提取）**：运行动画与层级 `WorldTransform` 传播；针对 Gameplay 本帧修改的 UI 组件再执行一次增量 Taffy 布局、字形光栅化更新与 `UiDrawList` 提取。
   - **阶段 5（同步与渲染）**：提取 3D 两桶 `SceneDelta` 连同 `UiDrawList` 交由 Render 线程组装 `Frame`；RHI 端执行既有 3D RenderGraph（Shadow → Forward/Deferred → Post/ToneMap），并在 `FeaturePoint::AfterOutput` 执行 `UiRenderFeature` 将 `UiDrawList` 叠加绘制至最终输出目标。

### 预估改动面

- **核心运行时（`engine/runtime/`）**：
  - `ecs_deprecated/` 承接旧 ECS，`ecs/` 移入精简 `bevy_ecs` 源码子包并建立桥接；
  - `scene/`、`render/sync`、`application/` 适配新 `bevy_ecs` `World` 与 `world_instance_id`，新增 `WORLD_PLAY` 管理；
  - 新增 `input/`（跨端输入模型与消费标记）、`ui/`（Bevy 风格 ECS-UI 组件、Taffy 布局、Cosmic-Text 字形图集、主流交互控件状态机与 `UiDrawList` 提取）、`gameplay/`（`GameInstance`、`GameSession`、`GameplayHost` 与 Rhai 沙箱绑定）；
  - `fileloader/` 扩展 `ResourceKind`、Cooked 资产编解码与 `boot.json` 结构；
  - `render/`（`frame`、`features`、`pipeline`）与 `engine/assets/shaders/` 新增 `ui.shader.toml`、`UiRenderFeature`（`FeaturePoint::AfterOutput`）与 GPU 字形图集缓存。
- **构建与工具链（`engine/tools/resource-build/`、`engine/tools/shader-build/`、`engine/tools/cli/`）**：
  - 扩展工程/场景 Schema、`scripts/` 与 `.ui.toml`/字体扫描及 DiskCooker；
  - 升级导出闭包为全场景+玩法+UI 打包，并为 Web / DX12 / Vulkan / Android 统一输出 `boot.json`；
  - 扩展离线 Shader 构建纳入内置 2D UI Shader（WGSL / DXIL / SPIR-V）。
- **四端启动器（`engine/launchers/web/`、`native/`、`android/`、`web-server/`）**：
  - Native 与 Android 改为按 `boot.json` 启动初始 Map 并接入 Win32 / Android NDK 输入事件与运行时切 Map；
  - Web 播放器宿主接入完整键鼠/滚轮/字符输入与多 Map 流式加载。
- **双端编辑器（`engine/editor/`、`engine/editor/ui/`、`engine/launchers/editor-win/`）**：
  - 桥接 Play / Pause / Stop 与输入转发指令，新增热加载当前场景/脚本/UI 到 `WORLD_PLAY` 的逻辑；
  - 前端新增视口顶部 Play 控制栏、运行态只读锁定提示、资产浏览器对 `.ui.toml` / `.rhai` / 字体资产的识别展示与场景 `[gameplay]` 属性编辑；
  - Windows 原生编辑器转发视口/WebView2 输入与 Play 状态切换。
- **样例工程与测试范围**：
  - 保持 `examples/small-scene`、`examples/pbr` 与既有回归测试兼容；新增多 Map 交互样例工程 `examples/gameplay-ui-demo`（含启动菜单 Map、主场景 Map、`GameMode` Rhai 脚本、覆盖全套主流控件的 `.ui.toml` 与自定义字体）；
  - 覆盖 Rust 单元测试（新 ECS 迁移与两桶同步、Taffy 布局、主流 UI 控件状态机、输入拦截、Rhai 沙箱与异常恢复、`boot.json` 多 Map 打包）、`clippy`（宿主 + `wasm32`）、前端类型检查、浏览器 WebGPU 端到端测试（含编辑器 PIE、UI 全控件交互、切 Map 与导出包验证）以及 Windows DX12 / PC Vulkan 离线验证与 Android APK 构建校验。
- **Wiki 更新目标**：新建 `docs/wiki/engine/gameplay-and-ui.md` 沉淀新 ECS、Bevy 风格 ECS-UI、Rhai `GameMode`、跨端输入与 PIE 架构，并同步更新 `docs/wiki/engine/architecture.md`、`docs/wiki/engine/roadmap.md` 与 `docs/wiki/engine/engine.md` 索引。

## 验收

- 新旧 ECS 迁移与兼容 → `engine/runtime/ecs_deprecated/` 完整保留旧实现并继续通过原单元测试，`engine/runtime/ecs/` 成功以本地路径托管精简版 `bevy_ecs`（无 `bevy_reflect/backtrace/trace`），`World` 两桶增量同步、层次变换与动画行为完全等价无回归；以 `cargo test --workspace --locked`、`cargo clippy --workspace --all-targets --locked -- -D warnings` 及 `cargo clippy --target wasm32-unknown-unknown -p falx-web -p falx-editor --locked -- -D warnings` 全绿为证据。
- 四端统一初始 Map 启动与多 Map 打包 → 导出 Web、DX12、PC Vulkan 与 Android APK 均产出统一 `boot.json` 且打入工程全部场景、脚本、UI 与字体闭包，启动时精确加载 `entry_scene`（而非首个扫描到的场景），运行态调用 `game.load_scene` 可在多 Map 间切换并保持 `GameInstance` 持久状态；以多 Map 样例工程的打包/加载单元测试、Web 导出端自动化测试及 Native/Android 启动清单与离屏验证为证据。
- 编辑器原地 Play 模式（Web 与 Windows 原生）→ 在任意打开的 Map 上点击 `Play` 可立即以当前编辑态内容及最新 `scripts/`、`.ui.toml` 启动隔离的 `WORLD_PLAY`（隐藏 Gizmo/网格、暂停编辑漫游、锁定层级与属性面板只读），`Pause/Resume` 正常冻结与恢复，点击 `Stop` 或退出热键后 `WORLD_PLAY` 被销毁且编辑态 `WORLD_MAIN` 实体数据、撤销栈与原编辑视角无损还原；以浏览器 Playwright 端到端测试及 Windows 原生编辑器构建/运行验证为证据。
- 跨四端输入与 UI 优先拦截 → 指针悬停/点击/滚动在可见 UI 节点或打开的 `Modal` 上时，对应 UI 控件正确响应且 `pointer_captured_by_ui` 置位阻止穿透至 3D Gameplay，在 `TextInput` 聚焦输入期间 `keyboard_captured_by_ui` 置位阻止按键穿透，点击空白区域则输入正常流向 `GameMode`；以运行时输入路由与 UI 命中单元测试及浏览器交互测试为证据。
- 全套主流屏幕空间 ECS-UI 组件 → 在 `examples/gameplay-ui-demo` 中通过 `.ui.toml` 声明并经 RenderGraph `FeaturePoint::AfterOutput` 渲染全部主流组件（Flexbox/Grid/绝对定位 `Node`、`Overflow` 裁剪、`ZIndex`、背景/边框/圆角/轮廓、九宫格 `ImageNode`、中文/多语言自动换行 `Text` 与自定义/兜底字体、`Button`、`ProgressBar`、`Slider`、`Checkbox/Toggle`、`RadioGroup`、`ScrollView` 含滚动条、`TextInput`、`Dropdown`、`Modal`），所有控件可见绘制正确且交互状态与 `UiEvent` 完整触发；以各控件布局/交互单元测试、WebGPU 浏览器视觉与交互测试及 DX12/Vulkan 离屏渲染输出差分检查为证据。
- Rhai `GameMode` 与沙箱容错 → `GameMode` 脚本在 `on_start / on_ui_event / on_update / on_stop` 中能够读写 3D 实体变换/可见性/相机/灯光/动画/标签与属性并双向驱动上述主流 UI 控件；当脚本存在语法错误、运行异常或死循环触发指令上限时，编辑器控制台与日志输出明确报错并安全停止或暂停 Play，不崩溃且不破坏编辑态工程；以 Rhai 运行时集成测试（含错误与死循环用例）及浏览器编辑器故障恢复测试为证据。
- 存量工程向后兼容 → 未配置 `[gameplay]`、`scripts/` 与 `.ui.toml` 的既有工程（`examples/small-scene`、`examples/pbr`）可正常打开、浏览、点 Play 空跑与四端导出，既有渲染与动画测试无回归；以 `npm run test:host`、`npm run test:browser`、`npm run test:vulkan` 与既有测试集全绿为证据。
