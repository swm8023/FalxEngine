> 摘要：场景与 UI 的 ECS 资产格式、实体脚本的公开属性和生命周期、独立 UI 预览、书房漫游、跨地图状态和双编辑器 Play。

# Gameplay、ECS-UI 与 Editor Play Mode

场景、屏幕空间 UI 和实体脚本都运行在 `falx-runtime` 的 ECS World 中。Web 和 Windows 编辑器通过独立的 `WORLD_PLAY` 试玩当前场景，发布包从 `boot.json` 读取入口场景。挂载与保存规则见 [ECS World、组件持久化与场景编辑规格](../../scope/2026-12-23-ecs-world-and-component-persistence.md)。

## ECS 底座与归档策略

- **最小化内联 `bevy_ecs 0.20.1`**：位于 [engine/runtime/ecs/](../../../engine/runtime/ecs/ecs.rs)，以内联目录方式收敛 `bevy_ecs` 及其 7 个必需子 crate（`bevy_ecs_macros`、`bevy_ecs_macro_logic`、`bevy_macro_utils`、`bevy_platform`、`bevy_ptr`、`bevy_tasks`、`bevy_utils`），关闭 `bevy_reflect`、`backtrace`、`trace`、`serialize`、`multi_threaded` 等特性并加入根 `Cargo.toml` 的 `workspace.exclude`，避免与引擎其他 crate 双份编译。
- **场景桥接与零回归**：`World`（`engine/runtime/scene/scene.rs`）以 `bevy_ecs::world::World` 持有全部场景实体、`ChildOf`/`Children` 关系与系统资源，继续向 `RenderScene` 输出严格的两桶增量（`Transform` + `RenderState`），保持间接句柄 `AssetHandle<T>` 热更新模型不变。
- [场景 World](../../../engine/runtime/scene/scene.rs) 里的 `Entity` 只在所属世界中使用。Rust 代码若要跨回调或换图保留引用，在来源世界调用 `entity_handle`，使用时通过 `resolve_entity` 核对实例和实体是否仍有效。

## 跨平台输入与资产管线

- **标准化输入模型**：[engine/runtime/input/input.rs](../../../engine/runtime/input/input.rs) 定义跨平台 `InputEvent`（键盘按下/抬起、鼠标移动/按键/滚轮、触摸、Unicode 文本输入与失焦）与每帧 ECS 资源 `InputState`，并记录 UI 拦截状态 `pointer_captured_by_ui` 与 `keyboard_captured_by_ui`。浏览器 Canvas、Windows 原生编辑器、Win32 `window_proc` 与 Android `android_activity` 均归一化到同一事件流。
- **新增资产与版本兼容**：
  - `assets/**/*.ui.toml`（内嵌 `uid`）与 `scripts/**/*.rhai`（伴生 `.meta`）及 `.ttf`/`.otf` 字体（伴生 `.meta`）统一纳入目录扫描、`AssetUid` 注册、`DiskCooker` 懒构建缓存（`FLXUIL01` v2 / `FLXSCR01` v2 / `FLXFNT01` v1）与多 `.fpak` v3 打包。 [UI 与脚本资产格式](../../../engine/runtime/fileloader/ui_asset.rs)
  - 工程清单保留 `entry_scene`、`editor_startup_scene`、`default_font`。脚本与 UI 的挂载关系由各自的场景保存。构建前请重新生成旧格式资产，读取器仅支持当前实体文档。

## 编辑态 World 与持久化

打开场景时，[工程服务](../../../engine/editor/project/project.rs)用组件注册表把资产装入独立的编辑态 World。用户在层级树选择实体，Inspector 按实际组件显示字段。“添加组件”可将网格、灯光、相机和脚本组合到同一实体。网格可独立存在。层级树行上、下边缘用于同级排序，行中间用于建立父子关系。复制子树时内部引用随新 ID 重映射，主相机的副本不会抢占主机位。

场景和 UI 共用 [Document](../../../engine/runtime/ecs/document.rs)。文档头含 `format = "falx.ecs"`、版本 1、种类、UID、名称和 `next_id`。每条实体记录以 `id` 保存持久身份，`components` 以类型键索引版本化字段。名称允许重复。层级由 `falx.hierarchy` 的 `parent` 和 `order` 恢复，根节点省略父 ID。场景实体保存 `falx.transform`，UI 控件保存 `falx.layout`。示例见[标题场景](../../../examples/gameplay-ui-demo/assets/scenes/title.scene.toml)和[标题界面](../../../examples/gameplay-ui-demo/assets/ui/title.ui.toml)。

编辑器保存时从原始组件生成 TOML。运行中的姿态、临时相机、UI 实例、焦点和脚本作用域都留在各自的运行 World。挂上 `falx.editor_only` 会保留源实体，Play 与发布时剔除它及所有后代。可见性和脚本启用开关独立生效。如果其余组件仍引用剔除的目标，修复引用后才能运行。

### 注册一个可保存的组件

在[组件定义与注册表](../../../engine/runtime/ecs/fields.rs)里为普通数据结构派生 `Component`、`FalxComponent`、`Serialize` 和 `Deserialize`。声明 `#[falx(key = "game.example", version = 1, addable)]`，再在 `register` 里调用 `r.register::<Example>()?`。稳定键一旦写入资产就要保持一致。注册时会拒绝重复键和保留字段名 `version`。

[组件派生宏](../../../engine/macros/component/lib.rs)支持以下字段声明。Inspector 在 Web 和 Windows 上读取同一份描述。

| 声明 | 用途 |
| --- | --- |
| `#[falx(label = "速度", min = 0, max = 32)]` | 数值控件和取值校验 |
| `#[falx(choices = "walk,run")]` | 字符串或序列化枚举的候选项 |
| `#[falx(color)]` | 三或四通道颜色，修改 RGB 时保留透明度 |
| `#[falx(kind = "asset:Texture")]` | 按资产类型筛选、收集和校验 UID |
| `#[falx(transient)]` | 临时字段在加载时恢复默认值。标到结构体上时整种组件都跳过持久化 |

网格的材质槽按索引保存。中间没有覆盖材质的槽位用空字符串占位，读回时恢复为 `None`。新建和组织实体仍使用同一套层级操作，新增数据组件无需改动场景实体的文件结构。

## Bevy 风格屏幕空间 ECS-UI

ECS-UI 全部组件作为普通 `bevy_ecs` 组件直接挂在活动 `World` 中，支持从 `.ui.toml` 实例化并与 3D 场景共享同一世界与生命周期：

- **组件与布局**：[components.rs](../../../engine/runtime/ui/components.rs) 与 [loader.rs](../../../engine/runtime/ui/loader.rs) 定义 `UiId`、`UiNode`、`UiVisible`、`UiZIndex`、`UiGlobalZIndex`、`UiBackgroundColor`、`UiBorder`、`UiImage`（含 `Stretch` 与 `Sliced` 九宫格）、`UiText`、`UiComputedNode` 与全部主流控件（`UiButton`、`UiProgressBar`、`UiSlider`、`UiCheckbox`、`UiToggle`、`UiRadioGroup` / `UiRadioButton`、`UiScrollView` / `UiScrollPosition`、`UiTextInput`、`UiDropdown`、`UiModal`）。[layout.rs](../../../engine/runtime/ui/layout.rs) 通过 `taffy 0.17.0` 驱动 Flexbox / Grid / Block 布局并结合 DPI 缩放与滚动偏移计算绝对矩形和裁剪框。
- **文本排版与字形图集**：[glyph_atlas.rs](../../../engine/runtime/ui/glyph_atlas.rs) 基于 `cosmic-text 0.19.0`（`swash` 光栅化）提供自动换行、对齐与多语种整形，内置 OFL 回退字体且零系统字体目录扫描，保证 WebGPU、Windows 与 Android 离线一致。
- **栈序、焦点与 UI 优先拦截**：[stack.rs](../../../engine/runtime/ui/stack.rs) 按 `UiGlobalZIndex` / `UiZIndex` / 树序维护全局绘制与命中栈 `UiStack`（含活动 `UiModal` 屏障与展开的 `UiDropdown` 浮层）。[interaction.rs](../../../engine/runtime/ui/interaction.rs) 执行逆序裁剪命中测试、滚动条/滑杆拖拽、文本编辑与模态框 `Escape`/遮罩关闭，产出 `UiEvent` 并优先设置 `InputState::pointer_captured_by_ui` 与 `keyboard_captured_by_ui`，玩法代码查询原始输入时应先判断这两个标记，以免按键或点击同时触发场景操作。
- **单通道 2D UI 渲染**：[extract.rs](../../../engine/runtime/ui/extract.rs) 将可见节点、九宫格、控件视觉与字形合批为按纹理与裁剪矩形分段的 `UiDrawBatch`。[UiRenderFeature](../../../engine/runtime/render/features/ui.rs) 注册在 `MainPbrPipeline` 的 `FeaturePoint::AfterOutput`，使用 [ui.wesl](../../../engine/assets/shaders/ui.wesl)（离线编译为 WGSL / SM6 DXIL / SPIR-V）直接在 `DisplayOutput` 上执行 Alpha 混合与硬件 Scissor 裁剪；RenderGraph 编译器将其与紧邻的 `ToneMap` / 输出 Pass 自动合并。

同一个 UI 可以挂到多个实体。每次挂载分别索引控件、焦点和事件，通过 `UiDocument` 类型的属性指向所需的挂载实体。单击资源浏览器中的 UI 资产会打开只读预览。预览独占一个 World，仅做布局和绘制。返回场景标签页即可继续编辑。

## Rhai 实例和 Play 帧循环

[脚本组件](../../../engine/runtime/ecs/fields.rs)保存有序的 `bindings`。每项的 `key` 在所属实体内唯一，调序时保持不变。`script` 对应脚本的伴生元数据 UID。`enabled` 和 `overrides` 分别保存启用状态及显式参数。[属性解析器](../../../engine/runtime/gameplay/properties.rs)读取声明时不执行脚本。默认值采用 JSON 字面量。

```rhai
// @property move_speed float = 1.65
// @property camera component(Camera)
// @property tour_ui component(UiDocument)
```

支持 `int`、`float`、`bool`、`string`、`vec3`、`asset`、`entity` 和 `component(...)`。引用保存为包含 `asset` 或 `entity` 字段的对象，组件引用另含 `component` 类型键。实例运行时从 `ctx.entity` 获取所属实体，从 `ctx.properties.move_speed` 读取参数。Inspector 的恢复按钮清除当前字段的覆盖值。同一脚本可以重复挂载，各自拥有独立作用域。[PlaySession](../../../engine/runtime/gameplay/session.rs)按实体和挂载顺序启动，禁用、卸载或停止时清理已启动实例。

- **跨地图持久化 `GameInstance`**：`PlaySession` 在多次 `game.load_scene(...)` 切换之间持久保存 `GameInstance` 键值状态与地图路由表，重建新地图 `World`（分配全新 `WorldInstanceId`）并按序执行旧 `on_stop` → 新场景与初始 UI 加载 → 新 `on_start`。换图后，存入 `GameInstance` 的旧实体整数会失效。请用新世界的 `ctx.world.find_entity` 或脚本绑定重新查找。
- **五阶段 Play 帧循环**（[application.rs](../../../engine/runtime/application/application.rs)）：
  1. `Input`：采集归一化 `InputEvent` 并更新 `InputState`。
  2. `UiLayout`（预布局）：调用 `update_ui_layout`，由 `UiSurface::sync_and_compute` 计算节点区域。
  3. `UiInteract`：调用 `build_ui_stack`，执行命中测试、控件状态转移、产出 `UiEvent` 并更新 UI 输入拦截标志。
  4. `Gameplay`：在 `max_operations`（默认 `200_000` 步/回调）沙箱限额内回调 `on_start` / `on_ui_event` / `on_update`，通过 `ctx.world`、`ctx.ui`、`ctx.input`、`ctx.game` 安全读写 ECS 实体（含 `GameplayTags`、`GameplayProps`、TRS、显隐、灯光与相机）与 UI 控件，脚本异常或死循环自动转入 `PlayStatus::Faulted` 冻结玩法而不崩溃宿主。
  5. 执行 `World::update` 后再布局一次，提取 `UiDrawList`，非空时产生 `UiPass`。3D 增量和相机另行提取。完整时序见 [ECS 入门与实现指南](ecs.md)。

## 触控与大学书房漫游

[Rhai 接口](../../../engine/runtime/gameplay/api.rs)中的 `ctx.input.touch_enabled()` 在 Android、浏览器主指针为粗指针或收到过触摸时返回真。`ctx.input.touches()` 按按下顺序返回仍在接触屏幕的点。每个点含稳定的 `id`、按下位置 `start` 和当前位置 `pos`，位置为视口逻辑像素坐标 `[x, y]`。抬起或取消只移除对应触点，失焦清空所有触点。普通 UI 控件沿用主触点模拟的鼠标事件。

`ctx.ui.get_rect(id)` 返回预布局后的 `[x, y, width, height]`，与触点坐标同单位。节点不可见或不存在时返回空数组。`ctx.ui.set_offset(id, x, y)` 设置逻辑像素单位的 `left` 和 `top`，本帧的第二次布局会应用修改。摇杆可以根据触点的按下位置确定归属，再根据当前位置计算方向和偏移。

大学书房的[场景生成器](../../../engine/tools/ecs_scene.py)从[脚本元数据](../../../examples/college-office/scripts/roam.rhai.meta)和[界面资产](../../../examples/college-office/assets/ui/roam.ui.toml)读取 UID。生成时须将脚本及伴生文件、布局和字体放在输出工程的对应目录。`Tour UI` 负责显示界面。`Tour Controller` 挂载[漫游脚本](../../../examples/college-office/scripts/roam.rhai)，用 `camera` 指向主相机，用 `tour_ui` 指向前者，速度覆盖值为 1.65。移除脚本仍会显示初始布局。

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

- **完整包和编辑器** 静态链接 [falx-gameplay](../../../engine/gameplay/lib.rs)，由同一套脚本绑定处理启动、逐帧更新、UI 事件、停止与销毁。完整包从本地 `boot.json` 进入 Play，通过入口场景实体挂载 UI 与脚本。
- **[云包](asset-loading.md#完整包和云包)** 的入口、光照设置、可达 UI、字体和地图映射来自签名清单。Windows 双后端读取 DLL，Android 内部分发读取 SO，Web 读取独立 WASM 和匹配的绑定代码。宿主先检查清单签名与对象摘要，再加载模块并校验接口版本。Rhai 解释器和脚本实例由模块管理，项目脚本与 UI 资源随场景按需加载。
- **[宿主边界](../../../engine/runtime/gameplay/bridge.rs)** 使用[带版本的调用接口](../../../engine/gameplay/abi.rs)传递实例句柄、值和回调。接口版本 2 增加 `ctx.entity` 和 `ctx.properties`，由宿主在当前实例中解析实体引用。旧版模块需要随播放器重新构建。引擎保有世界、输入、UI 和 `GameInstance`，模块通过[宿主方法](../../../engine/runtime/gameplay/api.rs)访问它们。一次运行只使用选定清单内的内容，`load_scene` 不切换版本。重新构建后新启动器会话才会读取新版本。断网时只能进入已经缓存了全部必要依赖的地图。
- **双编辑器原地 Play Mode（PIE）**：浏览器 WebGPU 编辑器与 Windows 原生编辑器共享 [editor_web.rs](../../../engine/editor/web/editor_web.rs) 的 `editor_play_start` / `editor_play_pause` / `editor_play_stop` / `editor_play_state` / `editor_push_input` / `editor_component_command` 与前端 [ViewportStage.tsx](../../../engine/editor/ui/src/panels/ViewportStage.tsx) / [SceneToolbar.tsx](../../../engine/editor/ui/src/panels/SceneToolbar.tsx)。进入 Play 时热重载磁盘上的脚本和 UI（`GET /api/project/scripts`）并在独立 `WORLD_PLAY`（`WorldId(4)`）实例化活动场景；运行期间隐藏 Gizmo 与漫游导航、锁定 Hierarchy 与 Inspector 为只读并将脚本日志与异常转发至控制台；按 `Shift+Esc`（或未被 UI 捕获时的 `Esc`）或点击 Stop 即销毁 `WORLD_PLAY`、无损恢复 `WORLD_MAIN`、编辑相机与完整 Undo/Redo 栈。
- **完整多地图示例**：[examples/gameplay-ui-demo/](../../../examples/gameplay-ui-demo) 提供 `title` 与 `arena` 双场景、全部主流 ECS-UI 控件、九宫格面板与实体上的 Rhai 脚本，可通过 `engine/tools/gameplay-ui.test.mjs` 验证编辑器 PIE、控件交互、热脚本异常恢复与独立发布包运行。
