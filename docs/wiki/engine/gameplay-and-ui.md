> 摘要：场景与 UI 的 ECS 资产格式、多源反射驱动的属性检查器（Inspector）框架、跨平台窗口/光标/帧控模型、多指针 ECS-UI 命中路由与事件冒泡/键盘焦点/IME、多文件 Rust 行为与对称 Web Play 导出、独立 UI 预览、书房漫游、跨地图状态和双编辑器 Play。

# Gameplay、ECS-UI 与 Editor Play Mode

场景、屏幕空间 UI 和实体行为都运行在 `falx-runtime` 的 ECS World 中。Web 和 Windows 编辑器通过独立的 `WORLD_PLAY` 试玩当前场景，发布包从 `boot.json` 读取入口场景。挂载与保存规则见 [ECS World、组件持久化与场景编辑规格](../../scope/2026-12-23-ecs-world-and-component-persistence.md)。

## ECS 底座与归档策略

- [Bevy ECS 0.20.1](../../../engine/runtime/ecs/ecs.rs) 已直接扁平化进 `engine/runtime/ecs/` 并与共用基础模块编入同一个 `falx-runtime` 库（不含场景组件、序列化或流送逻辑）。组件派生宏在编译时单独构建，源码独立存放于 `engine/macros/` 下的[过程宏清单](../../../engine/macros/bevy_ecs_macros/Cargo.toml)、[派生逻辑清单](../../../engine/macros/bevy_ecs_macro_logic/Cargo.toml)和[宏工具清单](../../../engine/macros/bevy_macro_utils/Cargo.toml)。原生端默认启用 ECS 并行调度，Web 保持单线程。系统之间有先后要求时要[声明依赖](ecs.md)。
- [场景 World](../../../engine/runtime/scene/scene.rs) 通过 `falx_runtime::ecs::EcsWorld` 持有当前已挂载的场景实体、`ChildOf`/`Children` 关系与系统资源，向 `RenderScene` 输出 `Transform` 和 `RenderState` 两类增量。资产热更新使用间接句柄 `AssetHandle<T>`。
- [场景 World](../../../engine/runtime/scene/scene.rs) 里的 `Entity` 只在所属世界中使用。Rust 代码若要跨回调或换图保留引用，在来源世界调用 `entity_handle`，使用时通过 `resolve_entity` 核对实例和实体是否仍有效。

## 跨平台输入与资产管线

- **标准化输入与窗口模型**：
  - [engine/runtime/input/input.rs](../../../engine/runtime/input/input.rs) 定义跨平台 `InputEvent`（键盘按下/抬起、鼠标移动/按键/离开/滚轮、锁定光标相对位移 `PointerDelta`、独立多指触控、Unicode/IME 文本输入、窗口焦点 `WindowFocusChanged`、`SafeAreaChanged` 与 `CursorLockChanged`）与每帧 ECS 资源 `InputState`。
  - 触控通过 `PointerId::{Mouse, Touch(u64)}` 与完整 `TouchPoint`（`id`/`start`/`prev_pos`/`pos`/`delta`/`phase`/`captured_by_ui`）彻底与鼠标左键解耦（`Ended`/`Cancelled` 保留一帧供读取并在下帧清理）；滚轮在 Win32、Web 与编辑器宿主统一归一化为「行/格，向上为正」；中文与多语种 IME 分别经浏览器 `compositionend` 与 Win32 `WM_CHAR` UTF-16 代理对输入。
  - [engine/runtime/window/window.rs](../../../engine/runtime/window/window.rs) 定义 `WindowConfig`（`settings/window.toml` 紧凑配置并随导出写入 `boot.json` 的 `window` 字段）、只读 ECS 资源 `WindowState`（标题、模式、逻辑/物理尺寸、DPI、安全区四边、焦点/最小化、光标可见/锁定、`PresentMode` 及支持列表、前后台帧率上限、`is_pie_embedded`）与单向命令队列 `WindowCommand`。Gameplay 通过 `GameplayContext` 发出窗口/光标/退出意图，PIE 嵌入式宿主仅放行光标显示/锁定与退出试玩（`RequestExit` → `StopPlay`），绝不改动编辑器外框窗口。
- **新增资产与版本兼容**：
  - `assets/**/*.ui.toml`（内嵌 `uid`）、`settings/window.toml`、`gameplay/**/*.rs`（仅行为入口自动生成伴生 `.meta`）及 `.ttf`/`.otf` 字体（伴生 `.meta`）统一纳入目录扫描、`AssetUid` 注册、`DiskCooker` 懒构建缓存（`FLXUIL01` v2 / `FLXBHV01` v2 / `FLXFNT01` v1）与多 `.fpak` v3 打包。 [UI 与行为资产格式](../../../engine/runtime/fileloader/ui_asset.rs)
  - 工程清单保留 `entry_scene`、`editor_startup_scene`、`default_font`。行为与 UI 的挂载关系由各自的场景保存。构建前请重新生成旧格式资产，读取器仅支持当前实体文档。

## 编辑态 World 与持久化

打开场景时，[工程服务](../../../engine/editor/project/project.rs)用组件注册表把资产装入独立的编辑态 World。用户在层级树选择实体，Inspector 按实际组件显示字段。“添加组件”可将网格、灯光、相机和行为组合到同一实体。网格可独立存在。层级树行上、下边缘用于同级排序，行中间用于建立父子关系。复制子树时内部引用随新 ID 重映射，主相机的副本不会抢占主机位。

场景和 UI 共用 [Document](../../../engine/runtime/fileloader/ecs_asset.rs)。文档头含 `format = "falx.ecs"`、版本（场景 2、UI 1）、种类、UID、名称和 `next_id`。每条实体记录以 `id` 保存持久身份，`components` 以类型键索引组件字段（组件内 `version` 解析时缺省按 `1` 处理，仅 `version != 1` 显式落盘）。名称允许重复。层级由 `falx.hierarchy` 的 `parent` 和 `order`（默认 `0`）恢复，根节点省略父 ID。默认可见性 `falx.visibility = true` 落盘省略，仅 `false` 写出。场景实体保留 `falx.transform`，UI 控件保留 `falx.layout`（全默认字段时缩为 `{}`）。示例见本机 `examples/gameplay-ui-demo/assets/scenes/title.scene.toml` 和同工程的 `assets/ui/title.ui.toml`。

全引擎所有源资产与工程配置 TOML（`.scene.toml`、`.ui.toml`、`.material.toml`、`*.meta`、`settings/render.toml`、`project.toml`、`.anim.toml`）统一经 [compact_toml.rs](../../../engine/tools/resource-build/compact_toml.rs) 与 `prune_serde_defaults` 落盘：以各类型的 `serde` 反序列化默认值为基准递归裁剪所有默认字段（含 `UiStyleDef`、`UiWidgetDef`、`PostProcessSettings`、`WorldPartitionSettings` 与 `.meta` 默认项），输出标准 TOML 1.0 紧凑格式（标量数组与 `[entities.components]` / `[params]` / `[texture.platforms]` 条目保持单行内联表，顶层文件头键保持显式），并 100% 兼容读取历史显式默认值与多行写法。内存中 `Document::normalize()` 与 `Record::capture()` 仍自动补齐完整规范字段，确保编辑态 World 与 Inspector 始终读取完整属性。

编辑器保存时从原始组件生成紧凑 TOML。运行中的姿态、临时相机、UI 实例、焦点和行为实例都留在各自的运行 World。挂上 `falx.editor_only` 会保留源实体，Play 与发布时剔除它及所有后代。可见性和行为启用开关独立生效。如果其余组件仍引用剔除的目标，修复引用后才能运行。

### 注册一个可保存的组件

在[组件定义与注册表](../../../engine/runtime/scene/components/components.rs)（核心组件位于 [core.rs](../../../engine/runtime/scene/components/core.rs)，流送与 LOD 组件位于 [streaming.rs](../../../engine/runtime/scene/components/streaming.rs)）里为普通数据结构派生 `Component`、`FalxComponent`、`Serialize` 和 `Deserialize`。声明 `#[falx(key = "game.example", version = 1, addable, label = "示例组件", category = "通用", icon = "sparkles", order = 50)]`，再在 `register` 里调用 `r.register::<Example>()?`。稳定键一旦写入资产就要保持一致。注册时会拒绝重复键和保留字段名 `version`。

[属性元数据结构](../../../engine/runtime/foundation/property_meta.rs)与[组件派生宏](../../../engine/macros/component/lib.rs)支持结构体级与字段级声明，并自动提取 `///` 文档注释作为组件 `description` 或字段 `tooltip`（显式 `description`/`tooltip` 优先）。Inspector 在 Web 和 Windows 上读取同一份描述。

| 声明 | 作用范围与用途 |
| --- | --- |
| `#[falx(label = "...", category = "渲染", icon = "cube", order = 10, description = "...")]` | 结构体级显示名、添加面板分类、图标、排序与说明 |
| `#[falx(label = "速度", group = "运动", group_order = 10, order = 20, tooltip = "...", unit = "m/s")]` | 字段展示标签、分组、排序、悬停/内联说明与单位后缀 |
| `#[falx(widget = "slider", min = 0, max = 32, step = 0.1, speed = 0.05, logarithmic)]` | 控件类型（`slider`/`drag`/`int`/`angle`/`vector`/`color`/`color_hdr`/`toggle`/`segmented`/`select`/`bitflags`/`asset_ref`/`entity_ref`/`text`/`multiline` 或自定义键）、数值边界、步长与拖拽速度 |
| `#[falx(choices = "walk,run")]` / `#[falx(flags = "默认层,角色,特效")]` | 枚举候选项（≤4 短项自动分段控件，否则可搜索下拉）或 32 位位掩码标签 |
| `#[falx(color)]` / `#[falx(color, hdr)]` | 三或四通道颜色选择器（支持 HDR 强度滑杆），修改 RGB 时保留透明度 |
| `#[falx(kind = "asset:Texture", nullable)]` | 按资产类型筛选、收集、拖放校验与允许清空的 UID 引用 |
| `#[falx(visible_if = "kind == spot", read_only, hidden)]` | 条件显隐表达式、只读展示与界面隐藏 |
| `#[falx(transient)]` | 临时字段在加载时恢复默认值。标到结构体上时整种组件都跳过持久化 |

网格的材质槽按索引保存。中间没有覆盖材质的槽位用空字符串占位，读回时恢复为 `None`。新建和组织实体仍使用同一套层级操作，新增数据组件无需改动场景实体的文件结构。

### 统一反射属性检查器（Inspector）

编辑器右侧检查器采用「多源前端 → 统一属性 IR → 单一渲染管线与注册表」架构，详见[属性检查器框架规格](../../scope/2026-12-25-properties-inspector-framework.md)：

- **三源归一化 IR**：ECS 组件（`ComponentMeta` + `FieldHint`）、Rust 行为（`// @property` + `// @ui {...}`）与 Shader/Material 2.0（`UiParamSchema` + 可选 `ui_meta`）在 [propertySchema.ts](../../../engine/editor/ui/src/core/propertySchema.ts) 统一适配为带 `source` 标签的 `PropertyFieldSpec`，无需更改 `.scene.toml`、`.ui.toml` 或 `.wesl` 持久化格式。
- **双层可扩展注册表**：[propertyRegistry.ts](../../../engine/editor/ui/src/core/propertyRegistry.ts) 提供字段级 `PropertyWidgetRegistry` 与组件/材质级 `CustomizationRegistry`；内置基础控件位于 [components/properties/](../../../engine/editor/ui/src/components/properties/registerDefaultWidgets.tsx)，仅对耦合交互（`MeshRenderer` 多材质槽与就地材质编辑、`Light` 锥角联动、`Camera` 裁剪面校验、`Environment` 反射探针与 `UiDocument` 快捷预览）在 [registerBuiltinCustomizations.tsx](../../../engine/editor/ui/src/panels/inspector/registerBuiltinCustomizations.tsx) 注册定制绘制器。
- **平铺卡片与交互约定**：实体属性页平铺展示 `Transform`、各已挂载内置/自定义组件及每条 Rust 行为卡片，底部通过分类可搜索的 `+ 添加组件` 浮层挂载组件；顶部提供实时搜索过滤与一键 `"说明"` 开关（切换全局内联说明行，默认悬停标签显示 `RichTooltip`）。资产/实体引用统一使用 `AssetRefInput` / `EntityRefInput`（缩略图、搜索选择器、从资源浏览器 `application/x-falx-asset` 拖放与定位/打开）；数值滑杆、拖拽数值与颜色编辑在拖拽期间仅走实时预览，松手提交合并为单步 Undo，按 `Esc` 回滚。

## Bevy 风格屏幕空间 ECS-UI

ECS-UI 全部组件作为普通 `bevy_ecs` 组件直接挂在活动 `World` 中，支持从 `.ui.toml` 实例化并与 3D 场景共享同一世界与生命周期：

- **组件与布局**：[components.rs](../../../engine/runtime/ui/components.rs) 与 [loader.rs](../../../engine/runtime/ui/loader.rs) 定义 `UiId`、`UiNode`、`UiVisible`、`UiZIndex`、`UiGlobalZIndex`、`UiBackgroundColor`、`UiBorder`、`UiImage`（含 `Stretch` 与 `Sliced` 九宫格）、`UiText`、`UiComputedNode` 与全部主流控件（`UiButton`、`UiProgressBar`、`UiSlider`、`UiCheckbox`、`UiToggle`、`UiRadioGroup` / `UiRadioButton`、`UiScrollView` / `UiScrollPosition`、`UiTextInput`、`UiDropdown`、`UiModal`）。[layout.rs](../../../engine/runtime/ui/layout.rs) 通过 `taffy 0.17.0` 驱动 Flexbox / Grid / Block 布局并结合 DPI 缩放与滚动偏移计算绝对矩形和裁剪框。
- **文本排版与字形图集**：[glyph_atlas.rs](../../../engine/runtime/ui/glyph_atlas.rs) 基于 `cosmic-text 0.19.0`（`swash` 光栅化）提供自动换行、对齐与多语种整形，内置 OFL 回退字体且零系统字体目录扫描，保证 WebGPU、Windows 与 Android 离线一致。
- **栈序、多指针命中、事件冒泡与键盘焦点**：
  - [components.rs](../../../engine/runtime/ui/components.rs) 与 [core.rs](../../../engine/runtime/scene/components/core.rs) 提供持久化 v1 组件 `falx.hit_test`（`UiHitTestMode::{Auto, Block, PassThrough, Ignore}`，默认 `Auto` 紧凑落盘省略）与运行时组件 `UiHitTest`。
  - [stack.rs](../../../engine/runtime/ui/stack.rs) 按 `UiGlobalZIndex` / `UiZIndex` / 树序维护全局绘制与命中栈 `UiStack`（含活动 `UiModal` 屏障、展开的 `UiDropdown` 浮层与子树 `Ignore` 剪枝）。
  - [interaction.rs](../../../engine/runtime/ui/interaction.rs) 针对当前活跃指针集（未锁定光标且在视口内时的 `PointerId::Mouse` 与全部 `InputState.touches`）按 `UiFocus.pointer_captures` 执行独立逆序裁剪命中：命中首个阻断节点即终止下探（不透明背景面板阻断下层按钮，装饰性 `UiImage` 默认穿透，点击 `UiModal` 内部卡片不关闭弹窗），按指针回写 `InputState::pointer_captured_by_ui` 与逐触点 `TouchPoint.captured_by_ui`；鼠标离开视口或光标锁定时立即清除悬停并派发 `HoverExit`；支持触控拖动滚动 `UiScrollView`、`Tab`/`Shift+Tab` 循环切换焦点（派发 `FocusLost`/`FocusGained`）与 `Enter`/`Space` 激活当前聚焦控件；`UiEventQueue` 每帧覆盖清空无跨帧累积。
  - [session.rs](../../../engine/runtime/gameplay/session.rs) 派发可冒泡 `UiEvent`（含 `PointerDown`/`PointerUp`/`HoverEnter`/`HoverExit`/`FocusGained`/`FocusLost` 与控件事件）时沿目标实体 → `ChildOf` 祖先 → 页面宿主顺序投递，任一行为调用 `ctx.stop_propagation()` 即中断后续投递；玩法代码仍可通过 `ctx.set_ui_focus` / `ctx.clear_ui_focus` 管理焦点，并优先检查 `pointer_captured_by_ui` / `keyboard_captured_by_ui` 或逐触点 `captured_by_ui`。
- **单通道 2D UI 渲染**：[extract.rs](../../../engine/runtime/ui/extract.rs) 将可见节点、九宫格、控件视觉与字形合批为按纹理与裁剪矩形分段的 `UiDrawBatch`。[UiRenderFeature](../../../engine/runtime/render/features/ui.rs) 注册在 `MainPbrPipeline` 的 `FeaturePoint::AfterOutput`，使用 [ui.wesl](../../../engine/assets/shaders/system/ui.wesl)（离线编译为 WGSL / SM6 DXIL / SPIR-V）直接在 `DisplayOutput` 上执行 Alpha 混合与硬件 Scissor 裁剪；RenderGraph 编译器将其与紧邻的 `ToneMap` / 输出 Pass 自动合并。

同一个 UI 可以挂到多个实体。每次挂载分别索引控件、焦点和事件，通过 `UiDocument` 类型的属性指向所需的挂载实体。单击资源浏览器中的 UI 资产会打开只读预览。预览独占一个 World，仅做布局和绘制。返回场景标签页即可继续编辑。

## 编写 Rust 行为

直接在工程目录中编辑 Rust 文件。普通工程保存接口拒绝写入 `.rs`，避免把网页提交的代码签名后交给本机执行。每个行为入口文件提供一个公开的 `Behavior`，实现 `Default` 和 [GameplayHost](../../../engine/runtime/gameplay/session.rs)。[资产注册表](../../../engine/tools/resource-build/registry.rs)经词法注释/字符串剥离自动识别行为入口（存在 `impl ... GameplayHost for Behavior` 或显式 `// @behavior` 注释指令，或已有历史 `.rs.meta`），仅行为入口生成 `.rs.meta` 与 `ResourceKind::Behavior` 记录，同目录与子目录中的辅助 `.rs` 模块和数据文件不生成 `.meta`。[构建工具](../../../engine/tools/cli/gameplay.rs)通过 `WorkspaceStore::list_files()` 将 `gameplay/` 下全部非 `.meta`、非隐藏文件按原相对路径全量镜像并参与联合 SHA-256 哈希快照，支持在行为中直接使用 `mod helper;`、子目录 `mod sub;` 以及 `include_str!`/`include_bytes!`；`project.rs` 仅为行为入口生成工厂分支，每次挂载创建新实例。

[原生玩法](../../../engine/gameplay/lib.rs) 和 Web 玩法统一从 `falx_runtime` 导入。旧工程使用 `bevy_ecs::prelude::Component` 和 `bevy_ecs::prelude::Query` 时，可改成 `use falx_runtime::ecs::{Component, Query};`，再直接写 `#[derive(Component)]` 和 `Query<&mut T>`。需要完整的 Bevy 预导入集合时可用 `use falx_runtime::ecs::prelude::*;`。Falx 在 `falx_runtime::ecs` 中把内核的 `World` 命名为 `EcsWorld`。

下面的文件给所属实体增加一个旋转行为，并通过 `// @ui` 为属性提供滑杆范围、单位与说明。

```rust
// @ui { "label": "旋转速度", "widget": "slider", "min": 0, "max": 6.28, "unit": "rad/s", "tooltip": "每秒绕 Y 轴旋转的弧度" }
// @property speed float = 0.5
use falx_runtime::{
    foundation::Result,
    gameplay::{GameplayContext, GameplayHost},
    scene::Pose,
};

#[derive(Default)]
pub struct Behavior;

impl GameplayHost for Behavior {
    fn on_update(&mut self, ctx: &mut GameplayContext<'_>, dt: f32) -> Result<()> {
        let speed = ctx.properties["speed"].as_f64().unwrap_or(0.5) as f32;
        if let Some(entity) = ctx.owner
            && let Some(mut pose) = ctx.world.ecs.get_mut::<Pose>(entity)
        {
            pose.rotation[1] += speed * dt;
        }
        Ok(())
    }
}
```

[行为组件](../../../engine/runtime/scene/components/core.rs) `falx.behaviors` 保存有序的 `bindings`。每条记录的 `behavior` 指向 `.rs.meta` 的 UID，`key` 在实体内唯一，调序时保持不变。`enabled` 和 `overrides` 控制启用状态和覆盖值。迁移已有项目时保留 UID 和挂载顺序，在场景及 UI 文档中同步修改组件键和绑定字段，并把逻辑改写成 Rust。旧代码没有运行时兼容入口。

[属性解析器](../../../engine/runtime/gameplay/properties.rs)从 `// @property` 声明提取类型和 JSON 默认值，支持 `int`、`float`、`bool`、`string`、`vec2`、`vec3`、`vec4`、`color`、`asset`、`asset:<Kind>`、`entity` 和 `component(...)`。紧邻 `// @property` 上方可选写单行或多行 `// @ui { ... }` 严格 JSON（`serde_json` + `deny_unknown_fields`），支持 `label`、`group`、`group_order`、`order`、`tooltip`、`unit`、`widget`、`min`、`max`、`step`、`speed`、`logarithmic`、`choices`、`flags`、`color`、`hdr`、`nullable`、`read_only`、`hidden`、`visible_if` 与 `custom_props`；普通 `//` 与 `///` 注释自动忽略，孤立/重复/非法 JSON 或未知字段会带精确 1-based 行号报错。Inspector 重置会清除覆盖值。`ctx.owner` 是当前 World 内的可选实体，`ctx.bound_entity("camera")` 把文档中的引用解析到当前实例。Cook 产物包含属性定义（含可选 `ui` 元数据）和包路径，逻辑编译进代码模块。

## Play 的启动和帧循环

[GameUpdateSystem](../../../engine/runtime/application/world_frame.rs) 是行为更新的统一入口，原有 `GameplayHost` 回调签名保持不变。输入、UI 预布局与交互排在它之前，延迟切图、动画、变换、流送与提取排在它之后。开始一帧时还会尝试完成上一帧等待文件的切图。切图与停止命令在释放旧世界前执行 `on_stop`。

编辑态和只读预览会跳过行为。暂停或玩法故障时，UI 交互和行为系统跳过，动画步长归零，布局、资源回执、Cell 挂卸与渲染仍可继续。系统有独立的运行条件，扩展系统应自行处理其暂停条件。

所有场景使用[组件事务](../../../engine/editor/service/editor_changes.rs)保存改动前后的字段。启动 Play 时从当前编辑结果生成独立快照。例如，角色局部 X 从 5 编辑到 8，未保存时点 Play，游戏从 8 移动到 30。脚本此时查 `Pose` 得到 30。停止后回到 8，撤销回到 5，重做并保存后重开得到 8。若游戏需要出生点，应在玩法中显式记录。

`falx.transform` 直接序列化为 [Pose](../../../engine/runtime/scene/components/core.rs)。玩法改 `pose.translation`、`pose.rotation` 或 `pose.scale`，层级系统随后派生世界变换。行为和页面由 [PlaySession](../../../engine/runtime/gameplay/session.rs) 根据当前已挂载实体和活动条件协调。远处的层级记录只用于编辑导航。自定义查询若要跳过已挂载但处于休眠的实体，使用 [streaming::active](../../../engine/runtime/scene/streaming/activity.rs)。

[角色动画](character-animation.md)使用三种可持久化的组件。`CharacterAnimator` 指向动画图，`SkinPart` 选取蒙皮，`SocketBinding` 让子实体跟随挂点。Cell 中角色列每行 10 B，含 4 B 依赖序号、根运动开关、4 B 采样步长与关键标记。v8 地图引用的动画图使用独立版本的姿态计划。播放进度、求解历史和事件留在 `RuntimeAnimator` 里。`animation_demand` 按活动角色声明动画图需求。图就绪后，[Program::assets](../../../engine/runtime/animation/mod.rs) 枚举骨架和图中全部非空片段引用。一次激活可能加载尚未播放的动作。新旧图切换时会保留当前播放所依赖的资源，待新图就绪再切换。`bind_characters` 在依赖齐备后绑定共享数据。`step_characters` 推进播放并按控制器结果修改 `Pose`。停用的子实体暂停挂点写入，蒙皮提交同时检查角色与部件的活动状态。

[Play 动画检查器](../../../engine/runtime/animation/character.rs)把录制放在当前 World 的 `PlayInspection` 资源中。选中角色后按固定步采集，读取记录时续期 24 步。角色卸载、绑定更换或录制超时后会丢弃旧记录。检查器通过只读查询获取播放器状态，读取检查器不会把其他角色标为已修改。

1. 点击 Play 后才取路径映射并编译或复用匹配版本的玩法模块。准备期间可以停止。取消后到达的异步回调不得启动会话。
2. [地图会话](../../../engine/editor/service/map_session.rs)将未保存的改动交给独立的 Play Cook，编辑和运行各自持有地图版本。运行时以独立键安装成品，向服务端请求时仍使用文件 UID 校验。[公共分区器](../../../engine/tools/resource-build/partition/partition.rs)为普通场景生成常驻 Cell，按配置为分区场景生成流送 Cell。游戏实体只进入 `WORLD_PLAY`。远处未挂载 Cell 的实体无法被玩法查询，跳转链接仍只记录 UID。

   [层级事件](../../../engine/editor/service/world_events.rs)按 World、实例、地图版本和序号传递快照与增量。运行时层级按实际存在的实体显示，只读且暂停时仍可查看。切图、丢序时重取快照，关闭面板即可取消订阅。停止后恢复编辑态选择。
3. [PlaySession](../../../engine/runtime/gameplay/session.rs) 按生效的实体和 UI 实例查找行为。页面按放置实例生成身份。找不到某个布局时，依赖它的行为等到就绪再进入 `on_start`，其他行为继续更新。退出时执行 `on_stop`，重新挂载后可以创建新实例。
4. 每帧处理输入、布局、控件事件、行为和延迟命令。最终布局决定当前可见图片和字体需求。渲染与动画在数据到达后更新绑定。运行时可以单独请求页面，卸载时撤回需求。
5. `ctx.load_scene(...)` 保留现有世界直至目标入口准备好。替换时旧行为退出，新的世界实例拥有独立的实体身份，`GameInstance` 跨地图保留。停止 Play 后回到编辑世界，相机、选择和撤销历史保持独立。

### 行为如何声明需求

- `// @property destination asset` 和 `soft_asset:Mesh` 等属性用于保存引用。指向其他地图的属性不会自动触发切图。显式声明为 `hard_asset:Mesh` 的属性由行为持有对应的 CPU 资源。属性值仍使用 `{"asset":"…"}`。
- 游戏通过组件决定要播放哪个动作。[准备系统](../../../engine/runtime/scene/streaming/demand.rs)申请数据并维护持有权，[动画采样](../../../engine/runtime/scene/animation.rs)只读取已经绑定的片段。需要从隐藏模型手动采样骨骼时，在采样帧调用 `ctx.prepare_pose(source, mesh_uid, clip_uid)`。该意图只申请 CPU 网格和片段。
- `preload_group`、`preload_cpu_group` 可以提前申请一组资源。命名组按世界和请求者隔离。通过 `group_progress` 查询，通过 `release_group` 释放。在切换动作或换装时可以保留旧表现，等待目标就绪。
- `ctx.scene_progress()` 统计当前场景准备所需的目标，排除页面图片、隐藏 Rig 采样和无关预取。确实需要阻塞的玩法可以检查 `required_failed` 并调用 `retry_scene_assets()`。单独文件可调用 `retry_asset(uid, kind)`。见[玩法接口](../../../engine/runtime/gameplay/api.rs)。

## 触控与大学书房漫游

[输入接口](../../../engine/runtime/gameplay/api.rs)中的 `ctx.input().touch_enabled` 在 Android、浏览器主指针为粗指针或收到过触摸时返回真。`ctx.input().touches` 按按下顺序返回当前活跃触点，每个 `TouchPoint` 含稳定 `id`、按下位置 `start`、上帧位置 `prev_pos`、当前位置 `pos`、本帧位移 `delta`、生命周期 `phase`（`Started`/`Moved`/`Stationary`/`Ended`/`Cancelled`，结束态保留一帧后清理）与独立 UI 拦截标记 `captured_by_ui`，位置为视口逻辑像素坐标 `[x, y]`。触控与鼠标左键彻底解耦，UI 控件按 `PointerId` 独立命中与捕获各触点，支持一指操作 UI 按钮/滑杆的同时另一指拖动 3D 视角；抬起或取消只影响对应触点，失焦清空所有触点。

本机 `examples/college-office/gameplay/roam.rs` 用 `ctx.ui_entity(id)` 在当前 UI 实例中定位摇杆。`UiComputedNode::rect()` 返回预布局后的逻辑像素区域。行为修改 `UiNode` 的 `left` 和 `top` 移动摇杆，缺失或隐藏的节点不处理触摸。

大学书房的[场景生成器](../../../engine/tools/ecs_scene.py)从 `gameplay/roam.rs.meta` 和 `assets/ui/roam.ui.toml` 读取 UID。生成时须将行为及伴生文件、布局和字体放在输出工程的对应目录。`Tour UI` 负责显示界面。`Tour Controller` 挂载漫游行为，用 `camera` 指向主相机，用 `tour_ui` 指向前者，速度覆盖值为 1.65。移除行为仍会显示初始布局。

进入 Play 后，左摇杆移动，右摇杆环视，两个触点可以独立拖动和松开。PC 用 WASD 平移，按住右键拖动环视，Q 下降、E 上升，Shift 加速，H 切换界面。顶部箭头或数字键 1–6 切换机位，复位按钮或 Home 回到启动时的场景相机。移动会从当前机位开始，行为限制室内活动范围和俯仰角，未检测家具碰撞。[集成测试](../../../engine/tools/resource-build/tests/college_roam.rs)使用示例的实际行为和界面，无需导入场景美术资源。

### 导出书房的移动版

对已烘焙光照的书房，运行[移动版生成行为](../../../engine/tools/ue_office_mobile.py)创建独立目录，再用当前版本的 CLI 导出。每次生成需指定尚不存在的目录。副本沿用原项目的漫游行为、界面和模型，原项目的编辑器渲染设置保持不变。

```powershell
python engine/tools/ue_office_mobile.py --output build/college-office-mobile
cargo run --locked --release -p falx-cli -- export --platform android --project build/college-office-mobile --output dist/college-roam-lighting.apk
```

移动版材质 `mobile/office.wesl` 在前向渲染中叠加烘焙光、太阳光、点光源、矩形灯和房间反射探针。已有光照贴图的表面只补上局部灯尚未烘焙的漫反射分量。网格保留原有的投影和接收阴影标记，太阳使用 2048 像素阴影图，窗边光束复用同一张阴影图。法线、金属度、粗糙度、环境遮蔽和细节纹理均保留。Android 使用 RGBA8，光照贴图最长边上限为 2048 像素，颜色贴图为 1024 像素，其余为 512 像素。

移动版关闭局部灯的实时阴影、平面反射与玻璃折射，用半透明混合近似玻璃。室内雾、室外雾和高光压缩在材质中近似计算。Android 兼容路径没有运行 PC 的完整后处理，泛光、时域抗锯齿和屏幕空间反射效果仍有差异。可用[生成脚本回归测试](../../../engine/tools/test_ue_office_mobile.py)检查贴图引用、阴影标记和漫游绑定。

[Android 导出器](../../../engine/tools/cli/android_build.rs)使用所选 NDK 的 `shader-tools` 中的 `spirv-opt` 离线优化内置 Lit 片元着色器。NDK 缺少该工具时会警告并沿用未优化模块，Mali-G710 可能在创建前向渲染管线时崩溃。

## 编辑器和发行包怎样加载玩法

- Windows 编辑器与项目 DLL 共享 Rust 引擎库。工程服务用同一组 Cargo 依赖和特性生成模块并签名。编辑器核对签名、引擎 DLL 指纹和[加载接口](../../../engine/runtime/gameplay/bridge.rs)版本，再安装 Rust 工厂。更换编译器、引擎或编译特性时应整体重建。
- Web 编辑器的[加载器](../../../engine/launchers/web/host/gameplay.js)把独立的 Wasm 模块链接到本次引擎构建，共用内存和函数表。构建产物记录引擎摘要，缺少符号或版本不符会拒绝启动。新增依赖或未导出的引擎函数可能需要重建宿主。
  - [构建工具](../../../engine/tools/cli/gameplay.rs)为 Web 编辑器（`falx-editor`）和 Web 云包宿主（`falx-web`）共用 [Play 配置](../../../Cargo.toml) 与统一强制导出表 `WEB_PLAY_FORCED_EXPORTS`（`falx-play-v5`），向 `wasm-ld` 注入同一套完整标准 `f32`/`f64` `libm` 数学函数与 `compiler_builtins`（`i128` 移位/乘除/浮点转换及 `memcpy`/`memset`/`memmove`/`memcmp`/`bcmp`/`strlen`），并在 `wasm-bindgen` 后自动校验零缺失导出，消除两宿主间因惰性归档导致的 `unavailable exports` 差异。编译玩法脚本时保留原有的 `cfg(debug_assertions)` 分支选择。
  - [符号转换](../../../engine/tools/cli/gameplay/web_symbols.rs)把 Rust 长符号替换为当前宿主专用的短编号，同步转换玩法模块的导入、导出和函数表引用。原名表保存在构建机的 `target/gameplay/` 中，与宿主字节一起参与版本校验。交付的 Wasm 移除 `name` 和 `producers` 段，浏览器原生堆栈会少一些可读名称。编辑器的 Profiler 和 ECS Monitor 通过引擎采集接口工作。
- 完整发行包把工程代码和 [falx-gameplay](../../../engine/gameplay/lib.rs) 一起静态链接到播放器，从 `boot.json` 的入口场景开始；多线程原生与 Android 启动器通过 [EntryWorld](../../../engine/runtime/fileloader/native_stream.rs) 自动把在入口线程捕获的 `GameplayFactory` 传递至 Game 线程。Web 播放器只需一个主玩法引擎 Wasm，资源解码器仍单独构建。
- [云包](asset-loading.md#完整包和云包)使用签名清单和按内容寻址的独立模块。Windows 使用 DLL，Android 使用 SO，Web 使用 Wasm。一个会话固定清单版本和项目工厂。后续发布在下次启动时生效。离线时需要预先缓存所用依赖。

当前加载接口为 ABI 3。已有云包需要重新导出一次播放器，后续只改工程行为可以单独构建并发布模块。原生云包的播放器和模块使用相同的依赖特性，并关闭跨 crate 的链接时优化，以保持运行库的类型标识一致。

只在可信工程上运行项目代码。加载接口版本和构建校验用于发现不兼容情况，Rust 类型的二进制布局仍依赖构建环境。代码运行在宿主内，无指令配额，死循环或 panic 可能影响整个编辑器。Bevy 的全局缓存可能持有旧模块的函数指针，编辑器保留已加载的不同版本，关闭进程或刷新页面后统一释放。

本机多地图示例 `examples/gameplay-ui-demo/` 覆盖菜单、游戏界面和跨图状态。[编辑器与导出测试](../../../engine/tools/gameplay-ui.test.mjs)覆盖编译错误恢复、重新 Play、自定义系统和独立播放器。[云包测试](../../../engine/tools/cloud-player.test.mjs)检查懒加载、离线缓存和会话版本固定。
