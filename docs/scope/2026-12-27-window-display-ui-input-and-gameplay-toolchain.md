> 由 scope skill 于 2026-12-27 生成
> 状态：已批准 2026-12-27
> 读者：实施 Agent 与审阅者

# 窗口、显示帧控、UI 输入路由与 Gameplay 工具链加固

## 目标

面向 FalxEngine 的四端宿主启动器（Windows 独立播放器、Web 独立播放器、Android APK 与 Web/Windows 双编辑器 PIE）、RHI 显示表面、跨平台输入与 ECS-UI 交互系统以及 Gameplay 构建工具链，解决当前实战移植（如 `examples/starfall-front`）与多端验证中暴露的三类 P0 级基础缺口：

1. **窗口、显示与帧率管理割裂（P0-5）**：Windows 独立播放器硬编码 `960×640` 窗口且无进程级 Per-Monitor V2 DPI 感知，导致高分屏模糊与指针坐标未按 DPI 换算；RHI Surface 硬编码 `PresentMode::Fifo` 且不支持运行时切换；Windows 游戏线程固定 `sleep(16ms)`、消息循环固定 `sleep(8ms)` 且无高精度计时器，Android 渲染循环 `poll_events(Some(16ms))` 阻塞出帧；缺少项目级启动窗口配置与跨平台运行时全屏/尺寸/标题/光标锁定与退出控制接口，迫使业务代码直接内联 Win32 FFI 与浏览器 JS 逃生口。
2. **UI 输入路由与多指交互不完整（P0-6）**：ECS-UI 缺少节点级点击穿透控制，将所有 `UiImage`、`UiProgressBar`、`UiBorder` 一律判为阻塞指针，导致全屏装饰图永久劫持 `pointer_captured_by_ui`；逆序命中存在不透明非交互面板无法截断下层按钮、`PointerLeave` 悬停残留、`UiEventQueue` 从不清空以及 Web/Win32 滚轮方向与倍率不一致四处现网缺陷；触控强制由主指伪造鼠标左键，副指无法操作 UI 控件且缺少逐指增量与 UI 捕获标记；缺少细粒度指针事件、父链冒泡消费与键盘 `Tab` 焦点导航；Web/双编辑器缺少中文 IME（`compositionend`），Windows 独立播放器缺少 `WM_MOUSELEAVE`/`WM_MOUSEHWHEEL`/`SetCapture`/UTF-16 代理对，Windows 编辑器 PIE 逐条输入走同步 XHR 易造成交互卡顿。
3. **Gameplay 编译与 Web Play 符号链路存在隐性断点（P0-7 工具链部分）**：`AssetRegistry` 将 `gameplay/**/*.rs` 一律注册为 `ResourceKind::Behavior`，且 `gameplay::source()` 仅复制 `Behavior` 记录到编译目录，导致项目无法拆分非行为辅助 `.rs` 模块或在 `gameplay/` 内放置 `include*!` 数据文件；Web Play 宿主依赖链接器按需拉取 `libcompiler_builtins`，造成 `falx-web` 与 `falx-editor` 导出数学符号不一致且共同缺失多项标准 `f32`/`f64` `libm` 与 `i128`/内存内建符号。

预期结果：在不引入第三方音频/窗口重依赖且保持既有 `.ui.toml`、`.scene.toml`、`boot.json` 与 `gameplay/*.rs` 100% 零迁移兼容的前提下，统一四端物理/逻辑像素与帧控契约、补齐多指针 ECS-UI 路由与桌面/Web 输入对齐、打通多文件 Gameplay 编译与 Web Play 双宿主符号一致性，并通过四端自动化与实机/离屏验证。

## 决策基线

### 需求决策

- **窗口启动配置与显示能力**：
  - 新增项目级配置文件 `settings/window.toml`（纳入紧凑 TOML 1.0 默认裁剪并导出至 `boot.json`），支持标题（缺省继承 `project.toml` 名称）、启动模式（`windowed` / `borderless_fullscreen`）、初始逻辑宽高、最小逻辑宽高、是否可调整大小、`PresentMode`（`vsync` / `mailbox` / `immediate`）、帧率上限（`max_fps`，`0` 表示不人为限帧而依赖 PresentMode 反压）、失焦降帧上限（`unfocused_fps`）与全屏快捷键开关（`F11` / `Alt+Enter`）。
  - 运行时向 Gameplay 提供只读显示/安全区状态查询与窗口控制命令：切换窗口化/无边框全屏、修改逻辑窗口尺寸、更新窗口标题、设置光标可见性与光标锁定/相对位移（Windows `WM_INPUT` RawInput + `ClipCursor` / Web Pointer Lock）、切换 `PresentMode`、动态调整帧率上限，以及请求退出（`request_exit`）。
  - 启用 `F11` / `Alt+Enter` 时由宿主拦截并切换无边框全屏，同时消费本次按键事件避免穿透至游戏逻辑；`PresentMode` 不被当前适配器或平台支持时按确定顺序自动回退至 `VSync`（`Fifo`），不报错崩溃。
  - Windows 独立播放器启用 Per-Monitor V2 DPI 感知与 `WM_DPICHANGED` 同步；Web 独立播放器桥接 Fullscreen API、Pointer Lock、标题同步与 CSS `env(safe-area-inset-*)`；Android 启用沉浸式全屏、刘海安全区（`layoutInDisplayCutoutMode` + insets 上报）与非阻塞出帧。
- **Editor PIE 隔离边界**：
  - Web 与 Windows 编辑器 PIE 中，`request_exit` 映射为停止试玩；光标隐藏与光标锁定在 PIE 视口内生效（按 `Esc` 或停玩时无条件释放锁定并恢复光标显示）；切换全屏、修改窗口尺寸、更新窗口标题、切换 `PresentMode` 与调整帧率上限在 PIE 中严格隔离为安全无操作，不得影响编辑器宿主窗口。
- **UI 点击穿透与默认语义**：
  - 新增 v1 节点组件 `falx.hit_test`（`Auto` / `Block` / `PassThrough` / `Ignore`，默认 `Auto`，紧凑 TOML 落盘自动裁剪默认值，既有 `.ui.toml` 零迁移兼容）。
  - `Auto` 默认规则：交互控件（`Button`/`Slider`/`Checkbox`/`Toggle`/`RadioButton`/`TextInput`/`Dropdown`）、`ScrollView`、打开的 `Modal` 以及带非透明 `UiBackgroundColor`（`alpha > 0.001`）的实心面板卡片默认拦截并阻断下层命中；非交互装饰 `UiImage`、`UiText`、`UiProgressBar`、纯边框与无背景容器默认穿透（需要阻挡穿透点击的装饰图显式设为 `Block`）。
  - `Block` 拦截本节点并截断 Z 序更低的同层/背景节点；`PassThrough` 本节点不拦截但子节点继续参与命中；`Ignore` 跳过本节点及其整棵子树。
- **多指路由、事件冒泡与键盘焦点**：
  - 鼠标与触控彻底解耦，主触点不再伪造 `MouseButton::Left` 与鼠标位移；`TouchPoint` 扩展 `prev_pos`、`delta`、`phase`（`Started`/`Moved`/`Stationary`/`Ended`/`Cancelled`）与 `captured_by_ui`。
  - ECS-UI 按 `PointerId`（`Mouse` 与每个独立 `Touch(u64)`）分别执行命中、悬停（仅鼠标）、按压、滑杆/滚动条拖拽、触控拖动滚动与释放，实现左手虚拟摇杆/视野划屏与右手点击 UI 按钮互不干扰，捕获结果精确到单指针。
  - 新增细粒度 UI 事件 `PointerDown`、`PointerUp`、`HoverEnter`、`HoverExit`、`FocusGained`、`FocusLost`；支持事件沿 `ChildOf` 父链冒泡及 `stop_propagation` 停止传播；支持 `Tab`/`Shift+Tab` 在可见未禁用可聚焦控件间循环导航及 `Enter`/`Space` 激活当前焦点控件。
  - 同步修复 4 处现网交互缺陷：不透明非交互面板未截断下层按钮命中、`PointerLeave` 后悬停与捕获残留、`UiEventQueue` 长期未清空、以及四端滚轮方向与单位不统一。
- **四端 Host 输入对齐边界**：
  - 补齐 Web 与双编辑器中文 IME（`compositionstart`/`compositionend`）；Windows 原生播放器补齐 `WM_MOUSELEAVE`、`WM_MOUSEHWHEEL`、`SetCapture`/`ReleaseCapture` 与 UTF-16 代理对输入；Android 补全修饰键/功能键映射；四端滚轮统一为「逻辑滚动行单位、向下滚为负、向上滚为正」并在 UI 内部换算为像素步长；将 `falx-editor-win` PIE 输入从逐条同步 XHR 改为异步队列通道。
- **Gameplay 工具链加固**：
  - `AssetRegistry` 按源码特征自动识别行为入口（含实现 `GameplayHost` 的 `Behavior` 或显式 `// @behavior` 标记），仅行为入口注册为 `ResourceKind::Behavior` 并生成 `.rs.meta`；其余 `.rs` 视为普通辅助模块，零迁移兼容既有工程。
  - `gameplay::source()` 将 `gameplay/` 下全部非 `.meta`、非隐藏文件（辅助 `.rs` 模块及 `include!` / `include_str!` / `include_bytes!` 数据文件）统一纳入构建哈希并完整镜像至编译目录。
  - Web Play 双宿主（`falx-editor` 与 `falx-web`）统一强制导出完整标准 `f32`/`f64` `libm` 数学函数与 `i128`/内存 `compiler_builtins` 符号，消除编辑器 PIE 可跑而独立/云端 Web 发布失败的符号差异。
- **明确不做**：
  - 不做 Windows 独占全屏（Exclusive Fullscreen）与系统显示器物理分辨率/刷新率枚举切换。
  - 不做 3D 独立 `render_scale`、画质 `QualityProfile`、方向光阴影解耦及多方向光/TAA 尾项（归属后续渲染迭代）。
  - 不做跨平台运行服务层（本地 KV/文件存储、平台通用查询/前后台业务服务、异步 HTTP、音频底座 V1，归属后续 P0-7 服务层单开）。
  - 不做 Windows 触控屏 `WM_POINTER*` / WebView2 `SendPointerInput` 与 Android 系统软键盘 JNI 桥接。

### 技术决策

- **窗口状态与命令解耦**：`falx-runtime` 严格保持平台无关，新增只读 ECS 资源 `WindowState` 与单帧排空命令队列 `WindowCommand`（挂接 `Application` 与 `GameplayContext`），由四大宿主按各自原生能力落地执行并回写权威状态，避免 `falx-runtime` 耦合 Win32/Web DOM/Android JNI。
- **RHI Surface `PresentMode` 契约**：扩展 `gpu::Surface` 提供 `supported_present_modes`、`present_mode` 与 `set_present_mode`；`wgpu_backend::Surface` 构造时保留 `capabilities.present_modes`，运行时切换仅置脏表面配置并在下一次 `acquire()` 前 `wait_indefinitely()` 重配 Swapchain，不支持模式按 `Immediate → Mailbox → VSync(Fifo)` 确定性回退。
- **高精度帧控策略**：Windows 原生播放器启用作用域 `timeBeginPeriod(1)` 守卫，主消息线程以 `MsgWaitForMultipleObjects` 替代固定 `sleep(8ms)`，游戏线程采用截止时间混合调度（`max_fps == 0` 时不人为睡眠而由 `sync_channel(1)` 与 RHI Swapchain 反压自然节拍；有限帧率或失焦降帧时按剩余时间分段睡眠 + 短自旋；最小化 `size == 0` 时降频休眠）；Android 渲染主循环在收到待呈现帧时以 `Duration::ZERO` 排空事件，彻底消除 `poll_events(16ms)` 叠加延迟。
- **UI 组件版本与持久化兼容**：`falx.hit_test` 以 `VERSION = 1` 命名字段结构体 `HitTest { mode: UiHitTestMode }` 注册进 `scene/components`，不修改任何现有组件 `VERSION`，依托 `compact_toml` 默认裁剪保证零破坏兼容；运行时在 `loader.rs` 同步挂载 `UiHitTest`。
- **多指针与事件路由模型**：引入 `PointerId::{Mouse, Touch(u64)}` 与 `TouchPhase`，将 `UiFocus` 拆分为通用键盘焦点 + 文本输入焦点 + `HashMap<PointerId, PointerCapture>`；逆序命中表与事件冒泡分离——逆序 Z 栈定位最顶层命中目标（遇有效阻断立即停止下探），随后沿 `ChildOf` 向上执行冒泡分发并允许 `ctx.stop_propagation()` 截断传播；鼠标锁定期间跳过 UI 指针命中测试。
- **Windows 编辑器异步输入**：`falx-editor-win` 将 `editor_push_input` 从阻塞式同步 XHR 改为批量异步提交（保留 `flush` 语义或随帧前排空，确保顺序严格保序且不阻塞 WebView2 UI 线程）。
- **Gameplay 源码扫描与 WASM 强制符号**：使用轻量无外部依赖的词法/注释剥离扫描器识别 `gameplay/**/*.rs` 行为入口（避免误匹配注释或字符串）；`web_host()` 在 `falx-editor` 与 `falx-web` 共用同一份标准 `libm` / `compiler_builtins` 符号清单并通过链接器 `--undefined=<sym>` / `--export-if-defined=<sym>` 拉取并导出，确保 `web_symbols::host` 对两端产出一致的内建导出集合。

## 设计视图

### 功能设计

1. **启动窗口配置与四端表现**：
   - 工程存在 `settings/window.toml` 时，Cook/Export 将其归一化并写入 `boot.json` 的 `window` 字段；缺省时使用默认值（标题取 `project.toml` 名称、窗口化 `1280×720` 逻辑尺寸、最小 `320×240`、可调整大小、`vsync`、`max_fps = 0`、`unfocused_fps = 30`、开启 `F11`/`Alt+Enter`）。
   - **Windows 独立播放器**：创建窗口前激活 `Per-Monitor V2` DPI 感知，按目标显示器 DPI 通过 `AdjustWindowRectExForDpi` 计算外框使客户区精确匹配配置逻辑尺寸；窗口化/无边框全屏往返自动保存并恢复窗口位置与样式；跨不同缩放比显示器拖动时响应 `WM_DPICHANGED` 重算逻辑尺寸与指针缩放；最小化时不渲染且低功耗休眠，失焦自动切入 `unfocused_fps`。
   - **Web 独立播放器**：加载 `boot.json` 后同步 `document.title`；响应游戏全屏命令调用 `requestFullscreen`/`exitFullscreen`（浏览器策略拒绝用户手势外调用时安全降级并维持实际状态）；锁定光标时调用 `requestPointerLock` 并消费 `movementX`/`movementY`，监听 `pointerlockchange`、`fullscreenchange` 与 `visibilitychange` 同步状态；读取 CSS `safe-area-inset-*` 上报安全区。
   - **Android 独立播放器**：配置沉浸式系统栏与 `shortEdges` 刘海模式，将系统安全区（逻辑像素）与旋转后的窗口尺寸实时同步至 `WindowState`；游戏调用 `request_exit` 时有序停止工作线程并结束 Activity。
   - **双编辑器 PIE**：启动试玩时将 `WindowState.is_pie_embedded` 置为 `true`；仅光标隐藏/锁定与 `request_exit`（停止试玩）生效，停玩或按 `Esc` 立即解锁并恢复光标；其余窗口级命令静默忽略，确保编辑器主窗口与布局不受干扰。

2. **光标锁定与相对位移**：
   - 游戏调用 `ctx.set_cursor_locked(true)`（通常配合 `set_cursor_visible(false)`）后：Windows 注册鼠标 RawInput 并将光标限制于客户区中心，输出相对位移至 `InputState.pointer_delta`；Web 请求 Canvas Pointer Lock 并将 `movementX/Y` 写入 `pointer_delta`。
   - 光标锁定期间，ECS-UI 自动清除悬停态并暂停鼠标命中（`pointer_captured_by_ui = false`），避免屏幕中央准星或隐藏鼠标误触发 HUD 悬停；窗口失焦或用户按 `Esc` 解除锁定时，宿主立即同步 `WindowState.cursor_locked = false` 并恢复光标。

3. **ECS-UI 点击穿透、多指操作与键盘焦点**：
   - 节点无 `falx.hit_test` 时按 `Auto` 判定：所有交互控件、`ScrollView`、打开的 `Modal`、以及非透明 `UiBackgroundColor` 面板阻断命中；纯装饰 `UiImage`、`UiText`、`UiProgressBar`、边框与无背景布局容器自动穿透。
   - 单个指针按下命中不透明非交互面板时，不会穿透点击其下方的按钮或 3D 场景；点击打开的 `Modal` 卡片内部不会误触发遮罩关闭。
   - 移动端或多指触控下，每根手指独立参与 UI 命中、按压、滑杆拖动与滚动区拖动；仅命中 UI 拦截节点的手指标记 `touch.captured_by_ui = true`，其余手指仍可供 3D 镜头旋转或虚拟摇杆读取，且不再改写鼠标左键与鼠标坐标。
   - 桌面端鼠标移出视口（`PointerLeave`）立即清空所有 `Hovered` 视觉态并置 `pointer_captured_by_ui = false`；滚轮在四端保持统一方向（下滚内容下移、上滚内容上移）与一致滚动幅度；`UiTextInput` 在 Web、双编辑器与 Windows 原生下均支持中文 IME 与 Emoji 输入。
   - 按 `Tab` / `Shift+Tab` 在当前活跃范围（存在打开的 `Modal` 时限定在模态子树内，否则在可见未禁用的可聚焦控件间）按栈序循环移动焦点，并触发 `FocusLost`/`FocusGained`；对聚焦的按钮/复选框/开关/单选框按 `Enter`/`Space` 触发对应交互，对聚焦的 `TextInput` 维持现有键盘编辑。
   - 交互产生的 `PointerDown`/`PointerUp`/`Click`/`HoverEnter`/`HoverExit` 等事件携带 `pointer: PointerId` 与 `target`，按父链向绑定在页面或祖先节点上的行为派发，任意回调调用 `ctx.stop_propagation()` 即终止向更上层冒泡；本帧消费完毕后自动清空 `UiEventQueue`。

4. **多文件 Gameplay 与 Web Play 构建体验**：
   - 开发者可在 `gameplay/` 下自由创建辅助 `.rs` 模块（如 `gameplay/math.rs`、`gameplay/combat/state.rs`）及静态数据文件（如 `gameplay/data/weapons.json`、`gameplay/table.inc`）并通过 `mod`、`include_str!`、`include_bytes!` 或 `include!` 引用，无需为辅助文件维护 `.meta` 或空 `Behavior` 壳。
   - 任意辅助 `.rs` 或数据文件修改后均会触发内容哈希变更与增量热编译；在 Web 编辑器 PIE、Web 独立发布与云端 Web 包中调用标准 `f32`/`f64` 数学函数（如 `expf`/`powf`/`asinf`/`atanf`/`log2f`/`cbrtf` 等）与 `i128` 运算均可正常链接运行，不再出现 `unavailable exports`。

### 技术设计

#### 整体方案

系统划分为四条低耦合协作链路，全部接口契约收敛在 `falx-runtime` 与 `falx-build` / `falx-cli` 边界内：

```mermaid
flowchart LR
    subgraph Config["配置与构建层 (falx-build / falx-cli)"]
        WT["settings/window.toml"] --> BM["BootManifest.window"]
        GP["gameplay/** (自动识别 Behavior + 全文件镜像)"] --> WB["web_host 统一 libm/builtins 导出"]
    end

    subgraph Runtime["核心运行时 (falx-runtime)"]
        WS["WindowState (ECS Resource)"]
        WC["WindowCommand Queue"]
        RHI["gpu::Surface (PresentMode + 回退)"]
        IN["InputState (Mouse + TouchPoint[delta/phase/captured])"]
        UI["ECS-UI (UiHitTest + Multi-Pointer UiFocus + 冒泡 + Tab焦点)"]
    end

    subgraph Hosts["四端宿主 (Native / Web / Android / Editor PIE)"]
        H1["Windows Native: DPI V2 / Borderless / RawInput / 混合帧控"]
        H2["Web & Web Editor: Fullscreen / PointerLock / IME / SafeArea"]
        H3["Windows Editor PIE: 异步输入批送 + PIE 窗口隔离"]
        H4["Android: 沉浸全屏 / SafeArea / 非阻塞出帧"]
    end

    BM --> Hosts
    Hosts -- "InputEvent + WindowMetrics + SafeArea" --> IN
    Hosts -- "同步权威显示状态" --> WS
    IN --> UI
    UI -- "UiEvent (冒泡 / stop_propagation) + 逐指针捕获" --> Gameplay["GameplayHost / GameplayContext"]
    Gameplay -- "WindowCommand" --> WC
    WC -- "Application::take_window_commands" --> Hosts
    Hosts -- "set_present_mode" --> RHI
```

- **数据与状态所有权**：
  - 宿主拥有 OS/浏览器窗口、光标锁与 Swapchain 的真实状态，每帧同步给 `Application`，由 `Application` 写入只读 `WindowState`；Gameplay 仅通过 `GameplayContext` 发出意图命令（`WindowCommand`），不直接持有平台句柄。
  - `InputState` 拥有本帧规范化的键鼠与触控状态；`process_ui_interaction` 拥有每帧回写 `pointer_captured_by_ui`、`keyboard_captured_by_ui` 与每个 `TouchPoint.captured_by_ui` 的唯一写入权。
  - `AssetRegistry` 拥有 `gameplay/` 行为资产索引权；`gameplay::source()` 拥有基于 `WorkspaceStore::list_files()` 的全目录编译快照权。

#### 关键结构

- **窗口配置与状态（`falx-runtime::window` / `fileloader::ui_asset`）**：
  - `WindowMode`: `Windowed` | `BorderlessFullscreen`
  - `PresentMode`: `VSync` | `Mailbox` | `Immediate`（同步暴露于 `rhi::gpu::PresentMode`）
  - `WindowConfig`（`settings/window.toml` 与 `BootManifest.window`，`#[serde(default)]`）：`title: Option<String>`、`mode: WindowMode`、`width: u32`（默认 `1280`）、`height: u32`（默认 `720`）、`min_width: u32`（默认 `320`）、`min_height: u32`（默认 `240`）、`resizable: bool`（默认 `true`）、`present_mode: PresentMode`（默认 `VSync`）、`max_fps: u32`（默认 `0`）、`unfocused_fps: u32`（默认 `30`）、`fullscreen_shortcuts: bool`（默认 `true`）。
  - `WindowState`（ECS `Resource`）：`title`、`mode`、`logical_size: [f32; 2]`、`physical_size: [u32; 2]`、`dpi_scale: f32`、`safe_area_insets: [f32; 4]`（`[top, right, bottom, left]` 逻辑像素）、`focused: bool`、`minimized: bool`、`cursor_visible: bool`、`cursor_locked: bool`、`present_mode: PresentMode`、`supported_present_modes: Vec<PresentMode>`、`max_fps: u32`、`unfocused_fps: u32`、`is_pie_embedded: bool`。
  - `WindowCommand`: `SetMode(WindowMode)`、`ToggleFullscreen`、`SetSize { width: u32, height: u32 }`、`SetTitle(String)`、`SetCursorVisible(bool)`、`SetCursorLocked(bool)`、`SetPresentMode(PresentMode)`、`SetFrameRateLimit { max_fps: u32, unfocused_fps: u32 }`、`RequestExit`。
- **多指针输入与 UI 路由（`falx-runtime::input` / `ui` / `scene::components`）**：
  - `PointerId`: `Mouse` | `Touch(u64)`
  - `TouchPhase`: `Started` | `Moved` | `Stationary` | `Ended` | `Cancelled`
  - `TouchPoint`: `{ id: u64, start: [f32; 2], prev_pos: [f32; 2], pos: [f32; 2], delta: [f32; 2], phase: TouchPhase, captured_by_ui: bool }`
  - `InputEvent` 扩展：新增 `PointerDelta { dx: f32, dy: f32 }`（锁定光标相对位移）、`WindowFocusChanged { focused: bool }`（保留 `FocusLost` 兼容语义）、`SafeAreaChanged { top: f32, right: f32, bottom: f32, left: f32 }`、`CursorLockChanged { locked: bool }`。
  - `UiHitTestMode`（`#[serde(rename_all = "snake_case")]`）：`Auto`（默认）| `Block` | `PassThrough` | `Ignore`；持久化 v1 组件 `HitTest { mode: UiHitTestMode }`（key = `"falx.hit_test"`），运行时组件 `UiHitTest(pub UiHitTestMode)`。
  - `UiFocus`（ECS `Resource`）：`focused_entity: Option<Entity>`、`focused_text_input: Option<Entity>`、`hovered_entity: Option<Entity>`、`pointer_captures: HashMap<PointerId, PointerCapture>`（记录各指针独立的 `pressed_entity` / `active_slider` / `active_scroll` / `touch_scroll_start`）。
  - `UiEvent` 扩展：保留原有 7 种变体并新增 `PointerDown { entity, id, pointer, button, pos }`、`PointerUp { entity, id, pointer, button, pos }`、`HoverEnter { entity, id }`、`HoverExit { entity, id }`、`FocusGained { entity, id }`、`FocusLost { entity, id }`；`GameplayContext` 提供 `stop_propagation(&mut self)` 及焦点/窗口控制便捷方法。

#### 实现流程

1. **启动与单帧窗口同步流程**：
   - 宿主读取 `BootManifest.window`（缺失回退默认），初始化窗口/Canvas/Activity 与 `WgpuDevice`（按 `WindowConfig.present_mode` 回退解析实际 `PresentMode`），将初始 `WindowState` 写入 `Application`。
   - 每帧开始：宿主排空系统消息（Windows 处理 `WM_DPICHANGED`、`WM_INPUT`、`WM_MOUSELEAVE`、`WM_MOUSEHWHEEL`、`WM_CHAR` 代理对与 `F11`/`Alt+Enter` 拦截；Web 排空异步事件含 `compositionend` 与 `movementX/Y`；Android 以非阻塞方式轮询 `MotionEvent`/`KeyEvent` 与 insets），推送 `InputEvent` 并同步最新窗口指标。
   - `Application::game(dt)` 顺序执行：① `InputState::begin_frame` 与事件入栈（本帧结束态触点如 `Ended`/`Cancelled` 保留一帧供读取，下帧 `begin_frame` 清理） → ② 预布局 `update_ui_layout` → ③ `process_ui_interaction` → ④ `PlaySession::step_gameplay`（含冒泡与 `stop_propagation`）并清空 `UiEventQueue` → ⑤ 最终布局与渲染提取。
   - 帧末宿主调用 `Application::take_window_commands()` 消费窗口命令：独立宿主执行全屏/尺寸/标题/光标/`PresentMode`/帧率更新或退出循环；PIE 宿主仅执行光标命令与 `StopPlay`；RHI 线程在 `PresentMode` 变化时于下次 `acquire()` 前静默重配 Swapchain。
2. **ECS-UI 多指针命中与冒泡流程**：
   - `build_ui_stack` 维持现有 Z 序与模态屏障，同时标记子树 `Ignore` 剪枝状态（跳过 `Ignore` 节点的整棵子树）。
   - 对当前活跃指针集（若 `!cursor_locked` 且 `pointer_in_viewport` 含 `PointerId::Mouse`，加上全部 `InputState.touches`）分别执行独立逆序命中：沿 `stack.entities[min_index..].rev()` 查找首个 `clipped_contains` 且有效阻断（`Block` 或 `Auto` 阻断类型）的实体即**立即终止下探**（解决不透明面板无法阻断下层按钮缺陷），同时记录祖先链中首个 `UiScrollView` 供滚轮与触控拖动滚动。
   - 仅当目标有效阻断（或存在打开的 `Modal`、展开的 `Dropdown`、进行中的滑杆/滚动拖拽）时标记该指针已被 UI 捕获（鼠标写 `pointer_captured_by_ui`，触点写 `touch.captured_by_ui`）；鼠标移出视口或锁定光标时立即触发 `HoverExit` 并清除悬停。
   - 键盘阶段：`focused_text_input` 优先消费编辑键与 `text_chars`（含中文 IME）；未聚焦文本输入或按 `Tab`/`Shift+Tab` 时在当前活跃域的可聚焦控件序列表中切换 `focused_entity` 并派发 `FocusLost`/`FocusGained`；`Enter`/`Space` 激活当前聚焦控件。
   - `PlaySession::step_gameplay` 派发 `UiEvent` 时，对可冒泡指针/交互事件沿 `target → ChildOf 祖先 → 所属页面宿主` 顺序投递，若任一行为调用 `ctx.stop_propagation()` 则中断后续祖先/页面投递，全部投递完成后清空 `UiEventQueue`。
3. **Gameplay 全目录扫描与 Web Play 符号链接流程**：
   - `AssetRegistry` 扫描 `gameplay/**/*.rs` 时经词法注释剥离检查是否包含行为入口特征（`impl ... GameplayHost for Behavior` 或显式 `// @behavior`），仅入口文件生成 `.rs.meta` 与 `Behavior` 记录。
   - `gameplay::source()` 通过 `WorkspaceStore::list_files()` 收集 `gameplay/` 下所有非 `.meta`、非隐藏文件，按路径排序并计算联合 SHA-256 哈希，全量同步写入 `target/gameplay/<hash>/`；生成 `project.rs` 时仅为行为入口生成 `behavior_i` 挂载与 `create()` 分支，顶层辅助模块与子目录模块/数据文件均按原始相对路径保留，确保 `mod` 与 `include*!` 路径与工程目录一致。
   - `web_host()` 在编译 `falx-editor` 与 `falx-web` 时注入同一份完整 `libm`（`f32`/`f64` 常用初等/三角/指数/对数/取整函数）与 `compiler_builtins`（`i128` 移位/乘除/浮点转换、`memcpy`/`memset`/`memmove`/`memcmp`/`bcmp`）强制符号表，使 `web_symbols::host` 对两宿主产出一致的内建导出。

### 预估改动面

- **运行时核心（`engine/runtime/`）**：`rhi`（`PresentMode` 与 Surface 重配）、`input`（`PointerId`、`TouchPoint` 扩展、滚轮归一化、新增事件与鼠标/触控解耦）、`ui`（`UiHitTest`、多指针 `UiFocus`、命中截断、冒泡与 `Tab` 焦点、修复 4 处现网 bug）、`scene/components`（注册 `falx.hit_test`）、`fileloader`（`WindowConfig`、`BootManifest.window`、`UiNodeDef` 投影）、`application`（`WindowState`、`WindowCommand`、`UiEventQueue` 清空）、`gameplay`（`GameplayContext` 窗口/焦点/冒泡 API）。
- **四端启动器（`engine/launchers/`）**：`native`（DPI V2、窗口模式/全屏、RawInput 光标锁、高精度帧控、Win32 输入补齐、优雅退出）、`web`（Fullscreen/PointerLock/IME/SafeArea/标题同步/滚轮归一化）、`android`（沉浸全屏、安全区、`poll_events` 非阻塞帧控、按键映射补齐、退出处理）、`editor-win`（PIE 异步输入批送、光标锁与 PIE 窗口隔离）。
- **编辑器与前端（`engine/editor/`）**：Web/Windows 编辑器 PIE 桥接（异步输入、`compositionend` IME、光标锁释放与 PIE 窗口命令隔离、滚轮归一化）。
- **构建与 CLI（`engine/tools/resource-build/`、`engine/tools/cli/`）**：`settings/window.toml` 解析/紧凑落盘/导出至 `boot.json`、`AssetRegistry` 行为入口自动识别、`gameplay::source()` 全目录镜像与哈希、`web_host()` 统一强制符号导出、Android 清单刘海模式配置。
- **自动化测试与示例回归**：`falx-runtime`（input/ui/window 单元测试）、`falx-build` / `falx-cli`（`window.toml` 紧凑序列化、多文件 `gameplay/` 编译与 Web 符号一致性测试）、Web/桌面端集成测试、以及 5 个受控样例与 `examples/starfall-front` 实测回归。
- **Wiki 更新目标**：实施验证完成后同步更新 `docs/wiki/engine/gameplay-and-ui.md`、`docs/wiki/engine/architecture.md` 与 `docs/wiki/engine/roadmap.md`。

## 验收

- Windows 独立播放器高 DPI 与窗口模式：在 125%/150% 系统缩放或跨屏环境下启动含 `settings/window.toml` 的工程，并交替使用 `F11`、`Alt+Enter` 与 Gameplay `toggle_fullscreen`/`set_window_size`/`set_window_title` → 客户区与 Swapchain 精确按物理像素渲染无缩放模糊，UI 布局与点击命中坐标与视觉严格对齐，全屏与窗口往返位置尺寸正确恢复且快捷键不再触发游戏内绑定；以 Windows 实窗验证脚本与 `cargo test` 窗口配置单测为证据。
- RHI `PresentMode` 回退与高精度帧控：分别配置 `vsync`/`mailbox`/`immediate`、有限 `max_fps`（如 `60`）、`max_fps = 0`、失焦 `unfocused_fps`（如 `15`）及最小化窗口 → 不支持的 `PresentMode` 无崩溃回退至 `Fifo` 并同步至 `WindowState`，前台帧率贴合目标无 16ms 粗休眠抖动，失焦/最小化显著降频降占用，Android 渲染循环不再因 16ms 输入轮询阻塞出帧；以 RHI 单测、Windows 帧间隔采样与 Android 导出构建检查为证据。
- 光标隐藏/锁定与 PIE 隔离：在独立 Windows/Web 播放器及双编辑器 PIE 中开启光标隐藏与锁定并移动鼠标、按 `Esc` 或停止试玩，并在 PIE 中调用全屏/改尺寸/改标题/`request_exit` → 锁定期间 `InputState.pointer_delta` 持续输出相对位移且 UI 不触发悬停捕获，`Esc` 或停玩无条件恢复光标显示与解锁；PIE 中 `request_exit` 仅退出试玩且编辑器外框窗口与标题零改动；以 Web/Windows 编辑器与独立包交互测试为证据。
- UI 点击穿透与现网 4 处缺陷修复：构造包含全屏装饰 `UiImage`、实心背景面板叠在按钮上方、打开的 `Modal` 卡片、可滚动列表及显式 `Block`/`PassThrough`/`Ignore` 节点的 `.ui.toml` 场景 → 全屏装饰图不阻塞 3D 输入（`pointer_captured_by_ui == false`），实心背景面板严格阻断穿透点击下方按钮，点击 `Modal` 卡片内部不关闭弹窗，鼠标离开视口立即清除悬停态，连续运行多帧 `UiEventQueue` 无残留累积，四端滚轮方向与步长一致，既有全部 `.ui.toml` 零迁移加载通过；以 `falx-runtime` UI 单元测试与 `gameplay-ui.test.mjs` 为证据。
- 多指独立 UI 路由、事件冒泡与键盘焦点：同时输入两根手指（一指按住 UI 按钮或滑杆，另一指在空白区拖动旋转视角），并在桌面端执行 `Tab`/`Shift+Tab` + `Enter`/`Space` 导航、父子行为 `stop_propagation()` 以及中文 IME 输入进 `UiTextInput` → 两指各自按 `PointerId` 独立命中与拖拽且仅命中 UI 的触点 `captured_by_ui == true`，触控不污染鼠标左键状态，键盘焦点按规则循环切换并派发 `FocusGained`/`FocusLost`，`stop_propagation()` 阻断父链投递，Web 与原生端中文 IME 正常写入文本框；以 `falx-runtime` 多指/焦点/冒泡单测与浏览器自动化测试为证据。
- Gameplay 多文件镜像与 Web Play 符号一致性：在测试工程 `gameplay/` 中同时放置行为入口 `.rs`、非行为辅助 `.rs` 模块与 `include_str!`/`include_bytes!` 数据文件，并在行为中调用 `expf`/`powf`/`asinf`/`atanf`/`log2f`/`cbrtf` 与 `i128` 运算，分别构建运行 Web 编辑器 PIE、独立 Web 包、Windows 与 Android → `AssetRegistry` 仅对行为入口生成 `.meta`，辅助模块与数据文件变更均正确触发重编并成功编译通过，`falx-editor` 与 `falx-web` 导出一致的标准数学/内建符号集且 Web Play 加载零 `unavailable exports`；以 `falx-build`/`falx-cli` 集成测试、WASM 导出表校验与四端打包回归为证据。
- 四端全量回归与 Wiki 同步：执行 Rust Release 全工作区测试与双目标 Clippy（含 `wasm32-unknown-unknown`）、前端单测与四端导出校验（WebGPU、Windows DX12、Windows PC Vulkan、Android ARM64 Vulkan APK），并同步更新目标 Wiki → 所有测试、Clippy 与四端验证全绿，且 `wiki-tool.mjs validate docs/wiki` 通过；以命令执行结果与日志为证据。
