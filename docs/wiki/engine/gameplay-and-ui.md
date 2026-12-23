> 摘要：本页记录 FalxEngine 迁入最小化 `bevy_ecs`（保留 `ecs_deprecated` 归档）、Bevy 风格屏幕空间 ECS-UI 系统、UE 风格集中式 Rhai `GameMode` 与持久化 `GameInstance`、独立玩法模块与四端多地图切换，以及双编辑器原地 Play Mode（PIE）的架构与约束。

# Gameplay、ECS-UI 与 Editor Play Mode

FalxEngine 在同一 `falx-runtime` 内统一承载新 ECS 底座、屏幕空间 ECS-UI 与集中式 Gameplay 运行时，并通过独立 `WORLD_PLAY` 槽位与统一 `boot.json` 启动清单实现双编辑器原地运行（PIE）及四端一致导出。设计背景与决策约束见[玩法、ECS-UI 与 Play Mode 规格](../../scope/2026-12-22-gameplay-ecs-ui-and-play-mode.md)。

## ECS 底座与归档策略

- **最小化内联 `bevy_ecs 0.20.1`**：位于 [engine/runtime/ecs/](../../../engine/runtime/ecs/ecs.rs)，以内联目录方式收敛 `bevy_ecs` 及其 7 个必需子 crate（`bevy_ecs_macros`、`bevy_ecs_macro_logic`、`bevy_macro_utils`、`bevy_platform`、`bevy_ptr`、`bevy_tasks`、`bevy_utils`），关闭 `bevy_reflect`、`backtrace`、`trace`、`serialize`、`multi_threaded` 等特性并加入根 `Cargo.toml` 的 `workspace.exclude`，避免与引擎其他 crate 双份编译。
- **场景桥接与零回归**：`World`（`engine/runtime/scene/scene.rs`）以 `bevy_ecs::world::World` 持有全部场景实体、`ChildOf`/`Children` 关系与系统资源，继续向 `RenderScene` 输出严格的两桶增量（`Transform` + `RenderState`），保持间接句柄 `AssetHandle<T>` 热更新模型不变。
- **旧 ECS 归档**：原手写 `SparseSet` ECS 完整保留在 [engine/runtime/ecs_deprecated/ecs.rs](../../../engine/runtime/ecs_deprecated/ecs.rs) 并保留原有单元测试，待后续稳定周期后统一清理，不再承担主运行路径。

## 跨平台输入与资产管线

- **标准化输入模型**：[engine/runtime/input/input.rs](../../../engine/runtime/input/input.rs) 定义跨平台 `InputEvent`（键盘按下/抬起、鼠标移动/按键/滚轮、触摸、Unicode 文本输入与失焦）与每帧 ECS 资源 `InputState`，并记录 UI 拦截状态 `pointer_captured_by_ui` 与 `keyboard_captured_by_ui`。浏览器 Canvas、Windows 原生编辑器、Win32 `window_proc` 与 Android `android_activity` 均归一化到同一事件流。
- **新增资产与版本兼容**：
  - `assets/**/*.ui.toml`（内嵌 `uid`）与 `scripts/**/*.rhai`（伴生 `.meta`）及 `.ttf`/`.otf` 字体（伴生 `.meta`）统一纳入目录扫描、`AssetUid` 注册、`DiskCooker` 懒构建缓存（`FLXUI001` / `FLXSCR01` / `FLXFNT01`）与多 `.fpak` v3 打包。 [UI 与脚本资产格式](../../../engine/runtime/fileloader/ui_asset.rs)
  - `SceneAsset` 在携带 `[gameplay]`（`game_mode` / `initial_ui`）时升级写入 `FLXSCN03` v7；无 Gameplay 绑定时保持 v1–v6 字节兼容。
  - `project.toml` 扩展可选 `editor_startup_scene`（仅编辑器启动默认打开场景，缺省回退 `entry_scene`）、`default_game_mode`、`default_ui` 与 `default_font`。

## Bevy 风格屏幕空间 ECS-UI

ECS-UI 全部组件作为普通 `bevy_ecs` 组件直接挂在活动 `World` 中，支持从 `.ui.toml` 实例化并与 3D 场景共享同一世界与生命周期：

- **组件与布局**：[components.rs](../../../engine/runtime/ui/components.rs) 与 [loader.rs](../../../engine/runtime/ui/loader.rs) 定义 `UiId`、`UiNode`、`UiVisible`、`UiZIndex`、`UiGlobalZIndex`、`UiBackgroundColor`、`UiBorder`、`UiImage`（含 `Stretch` 与 `Sliced` 九宫格）、`UiText`、`UiComputedNode` 与全部主流控件（`UiButton`、`UiProgressBar`、`UiSlider`、`UiCheckbox`、`UiToggle`、`UiRadioGroup` / `UiRadioButton`、`UiScrollView` / `UiScrollPosition`、`UiTextInput`、`UiDropdown`、`UiModal`）。[layout.rs](../../../engine/runtime/ui/layout.rs) 通过 `taffy 0.17.0` 驱动 Flexbox / Grid / Block 布局并结合 DPI 缩放与滚动偏移计算绝对矩形和裁剪框。
- **文本排版与字形图集**：[glyph_atlas.rs](../../../engine/runtime/ui/glyph_atlas.rs) 基于 `cosmic-text 0.19.0`（`swash` 光栅化）提供自动换行、对齐与多语种整形，内置 OFL 回退字体且零系统字体目录扫描，保证 WebGPU、Windows 与 Android 离线一致。
- **栈序、焦点与 UI 优先拦截**：[stack.rs](../../../engine/runtime/ui/stack.rs) 按 `UiGlobalZIndex` / `UiZIndex` / 树序维护全局绘制与命中栈 `UiStack`（含活动 `UiModal` 屏障与展开的 `UiDropdown` 浮层）。[interaction.rs](../../../engine/runtime/ui/interaction.rs) 执行逆序裁剪命中测试、滚动条/滑杆拖拽、文本编辑与模态框 `Escape`/遮罩关闭，产出 `UiEvent` 并优先设置 `InputState::pointer_captured_by_ui` 与 `keyboard_captured_by_ui`，玩法代码查询原始输入时应先判断这两个标记，以免按键或点击同时触发场景操作。
- **单通道 2D UI 渲染**：[extract.rs](../../../engine/runtime/ui/extract.rs) 将可见节点、九宫格、控件视觉与字形合批为按纹理与裁剪矩形分段的 `UiDrawBatch`。[UiRenderFeature](../../../engine/runtime/render/features/ui.rs) 注册在 `MainPbrPipeline` 的 `FeaturePoint::AfterOutput`，使用 [ui.wesl](../../../engine/assets/shaders/ui.wesl)（离线编译为 WGSL / SM6 DXIL / SPIR-V）直接在 `DisplayOutput` 上执行 Alpha 混合与硬件 Scissor 裁剪；RenderGraph 编译器将其与紧邻的 `ToneMap` / 输出 Pass 自动合并。

## 集中式 Rhai `GameMode` 与 Play 帧循环

- **纯 UE 风格集中控制**：不提供挂在单个场景实体上的脚本组件。每个场景通过 `[gameplay]` 绑定一个集中式 `GameMode` 脚本（`scripts/**/*.rhai`）与可选 `initial_ui`，并由实现 [GameplayHost](../../../engine/runtime/gameplay/session.rs) trait 的宿主驱动（[RhaiGameplayHost](../../../engine/runtime/gameplay/rhai_host.rs)）。
- **跨地图持久化 `GameInstance`**：`PlaySession` 在多次 `game.load_scene(...)` 切换之间持久保存 `GameInstance` 键值状态与地图路由表，重建新地图 `World`（分配全新 `WorldInstanceId`）并按序执行旧 `on_stop` → 新场景与初始 UI 加载 → 新 `on_start`。
- **五阶段 Play 帧循环**（[application.rs](../../../engine/runtime/application/application.rs)）：
  1. `Input`：采集归一化 `InputEvent` 并更新 `InputState`。
  2. `UiLayout`（预布局）：调用 `update_ui_layout`，由 `UiSurface::sync_and_compute` 计算节点区域。
  3. `UiInteract`：调用 `build_ui_stack`，执行命中测试、控件状态转移、产出 `UiEvent` 并更新 UI 输入拦截标志。
  4. `Gameplay`：在 `max_operations`（默认 `200_000` 步/回调）沙箱限额内回调 `on_start` / `on_ui_event` / `on_update`，通过 `ctx.world`、`ctx.ui`、`ctx.input`、`ctx.game` 安全读写 ECS 实体（含 `GameplayTags`、`GameplayProps`、TRS、显隐、灯光与相机）与 UI 控件，脚本异常或死循环自动转入 `PlayStatus::Faulted` 冻结玩法而不崩溃宿主。
  5. 执行 `World::update` 后再布局一次，提取 `UiDrawList`，非空时产生 `UiPass`。3D 增量和相机另行提取。完整时序见 [ECS 入门与实现指南](ecs.md)。

## 触控与大学书房漫游

[Rhai 接口](../../../engine/runtime/gameplay/api.rs#L632)中的 `ctx.input.touch_enabled()` 在 Android、浏览器主指针为粗指针或收到过触摸时返回真。`ctx.input.touches()` 按按下顺序返回仍在接触屏幕的点。每个点含稳定的 `id`、按下位置 `start` 和当前位置 `pos`，位置为视口逻辑像素坐标 `[x, y]`。抬起或取消只移除对应触点，失焦清空所有触点。普通 UI 控件沿用主触点模拟的鼠标事件。

`ctx.ui.get_rect(id)` 返回预布局后的 `[x, y, width, height]`，与触点坐标同单位。节点不可见或不存在时返回空数组。`ctx.ui.set_offset(id, x, y)` 设置逻辑像素单位的 `left` 和 `top`，本帧的第二次布局会应用修改。摇杆可以根据触点的按下位置确定归属，再根据当前位置计算方向和偏移。

大学书房示例的[漫游脚本](../../../examples/college-office/scripts/roam.rhai)和[界面](../../../examples/college-office/assets/ui/roam.ui.toml)随仓库提供。场景模型、贴图和生成的场景文件保留在本地。[导入脚本](../../../engine/tools/ue_import_office.py)与[电影机位脚本](../../../engine/tools/ue_office_cinematic.py)重建场景时会在这两项资源存在时写入绑定。已有的 `examples/college-office/assets/scenes/main.scene.toml` 可在首个 `[[entities]]` 前加入以下配置。

```toml
[gameplay]
game_mode = "887d3d2a-4347-5954-8e18-916bf9cce0c3"
initial_ui = "cb29f87f-778f-5db3-926b-d1d079a70741"
```

进入 Play 后，左摇杆移动，右摇杆环视，两个触点可以独立拖动和松开。PC 用 WASD 平移，按住右键拖动环视，Q 下降、E 上升，Shift 加速，H 切换界面。顶部箭头或数字键 1–6 切换机位，复位按钮或 Home 回到启动时的场景相机。移动会从当前机位开始，脚本限制室内活动范围和俯仰角，未检测家具碰撞。[集成测试](../../../engine/tools/resource-build/tests/college_roam.rs)使用示例的实际脚本和界面，无需导入场景美术资源。

### 导出书房的移动版

对已烘焙光照的书房，运行[移动版生成脚本](../../../engine/tools/ue_office_mobile.py)创建独立目录，再用当前版本的 CLI 导出。每次生成需指定尚不存在的目录。副本沿用原项目的漫游脚本、界面和模型，原项目的编辑器渲染设置保持不变。

```powershell
python engine/tools/ue_office_mobile.py --output build/college-office-mobile
cargo run --locked --release -p falx-cli -- export --platform android --project build/college-office-mobile --output dist/college-roam-lighting.apk
```

[移动版材质](../../../examples/college-office/mobile/office.wesl)在前向渲染中叠加烘焙光、太阳光、点光源、矩形灯和房间反射探针。已有光照贴图的表面只补上局部灯尚未烘焙的漫反射分量。网格保留原有的投影和接收阴影标记，太阳使用 2048 像素阴影图，窗边光束复用同一张阴影图。法线、金属度、粗糙度、环境遮蔽和细节纹理均保留。Android 使用 RGBA8，光照贴图最长边上限为 2048 像素，颜色贴图为 1024 像素，其余为 512 像素。

移动版关闭局部灯的实时阴影、平面反射与玻璃折射，用半透明混合近似玻璃。室内雾、室外雾和高光压缩在材质中近似计算。Android 兼容路径没有运行 PC 的完整后处理，泛光、时域抗锯齿和屏幕空间反射效果仍有差异。可用[生成脚本回归测试](../../../engine/tools/test_ue_office_mobile.py)检查贴图引用、阴影标记和漫游绑定。

[Android 导出器](../../../engine/tools/cli/android_build.rs)使用所选 NDK 的 `shader-tools` 中的 `spirv-opt` 离线优化内置 Lit 片元着色器。NDK 缺少该工具时会警告并沿用未优化模块，Mali-G710 可能在创建前向渲染管线时崩溃。

## 四端统一 `boot.json` 与双编辑器 PIE

- **完整包和编辑器** 静态链接 [falx-gameplay](../../../engine/gameplay/lib.rs)，由同一套脚本绑定处理启动、逐帧更新、UI 事件、停止与销毁。完整包从本地 `boot.json` 进入 Play，兼容旧包和 `paks.json`。
- **[云包](asset-loading.md#完整包和云包)** 的入口、光照设置、默认玩法、UI、字体和地图映射来自签名清单。Windows 双后端读取 DLL，Android 内部分发读取 SO，Web 读取独立 WASM 和匹配的绑定代码。宿主先检查清单签名与对象摘要，再加载模块并校验接口版本。Rhai 解释器和脚本实例由模块管理，项目脚本与 UI 资源随场景按需加载。
- **[宿主边界](../../../engine/runtime/gameplay/bridge.rs)** 使用[带版本的调用接口](../../../engine/gameplay/abi.rs)传递实例句柄、值和回调。引擎保有世界、输入、UI 和 `GameInstance`，模块通过[宿主方法](../../../engine/runtime/gameplay/api.rs)访问它们。一次运行只使用选定清单内的内容，`load_scene` 不切换版本。重新构建后新启动器会话才会读取新版本。断网时只能进入已经缓存了全部必要依赖的地图。
- **双编辑器原地 Play Mode（PIE）**：浏览器 WebGPU 编辑器与 Windows 原生编辑器共享 [editor_web.rs](../../../engine/editor/web/editor_web.rs) 的 `editor_play_start` / `editor_play_pause` / `editor_play_stop` / `editor_play_state` / `editor_push_input` / `editor_set_scene_gameplay` 与前端 [ViewportStage.tsx](../../../engine/editor/ui/src/panels/ViewportStage.tsx) / [SceneToolbar.tsx](../../../engine/editor/ui/src/panels/SceneToolbar.tsx)。进入 Play 时热重载最新磁盘 `scripts/`（`GET /api/project/scripts`）并在独立 `WORLD_PLAY`（`WorldId(4)`）实例化活动场景；运行期间隐藏 Gizmo 与漫游导航、锁定 Hierarchy 与 Inspector 为只读并将脚本日志与异常转发至控制台；按 `Shift+Esc`（或未被 UI 捕获时的 `Esc`）或点击 Stop 即销毁 `WORLD_PLAY`、无损恢复 `WORLD_MAIN`、编辑相机与完整 Undo/Redo 栈。
- **完整多地图示例**：[examples/gameplay-ui-demo/](../../../examples/gameplay-ui-demo) 提供 `title` 与 `arena` 双场景、全部主流 ECS-UI 控件、九宫格面板与 Rhai `GameMode` 剧本，可通过 `engine/tools/gameplay-ui.test.mjs` 验证编辑器 PIE、控件交互、热脚本异常恢复与独立发布包运行。
