> 由 scope skill 于 2026-12-25 生成
> 状态：已批准 2026-12-25
> 读者：实施 Agent 与审阅者

# 右侧 Properties 属性检查器与统一反射属性框架

## 目标

当前 FalxEngine 右侧属性检查器（Web 与 Windows 原生编辑器通过 WebView2 共用同一套 React UI）以及背后的组件/行为反射链路存在四类核心痛点：

1. **组件列表双轨割裂与重复渲染**：[InspectorPanel.tsx](../../../engine/editor/ui/src/panels/InspectorPanel.tsx) 与 [ComponentInspector.tsx](../../../engine/editor/ui/src/panels/ComponentInspector.tsx) 将 `Camera`、`Light`、`Environment`、`MeshRenderer`、`Animator` 一方面挤入统一的 `"组件"` 卡片，另一方面又在下方硬编码各自独立的 `<PropCard>`；普通自定义组件缺少独立卡片结构，`添加组件` 仅是不可搜索的原生 `<select>`。
2. **材质与资产/实体引用体验薄弱**：`MeshRenderer` 仅硬编码暴露 `材质槽 0` 且 `Mesh UID` 只显示截断十六进制；全站材质、网格、贴图、IBL、动画、UI、行为等资产引用均使用裸 `<select>`，无缩略图、无搜索过滤、不支持承接资源浏览器已发出的 `application/x-falx-asset` 拖放载荷、无定位/打开编辑器/恢复默认操作，也无法在场景中就地微调材质参数。
3. **属性解释与排布粗糙**：标签列固定 `78px` 导致中文标签高频截断；说明信息隐藏在延迟慢、无视觉提示的浏览器原生 `title` 中，或散落成破坏行节奏的内联小字，整体信息层级与视觉精致度不足。
4. **基础控件匮乏且缺少统一扩展框架**：数值与整型大量退化为原生 `<input type="number">`，颜色为简陋原生 `<input type="color">`，缺少 Slider 轨道联动、Int 精准步进/拖拽、位掩码、分段枚举与拖拽单步撤销；Rust 组件宏 `#[falx(...)]` 仅支持 6 个基础项，行为脚本 `// @property` 无任何 UI 元数据，与 Shader/材质 2.0 反射体系彼此孤立，前端缺少类似 Unity `PropertyDrawer` / Unreal `IDetailCustomization` 的可注册扩展框架。

本次改造建立 **“多源声明前端 → 唯一统一字段 IR（带 `source` 标识）→ 唯一渲染与扩展注册引擎”** 的通用属性体系，全面迭代右侧 Properties 检查器（场景实体/组件、行为脚本，并同步升级同面板内的 Material 2.0 / Model / Texture 检查器），使其兼顾高密度美观、专业引擎级交互与低成本长期扩展能力。

## 决策基线

### 需求决策

- **覆盖范围与明确不做**：
  - **纳入本次改造**：沉淀共享基础属性控件库、统一字段 IR 与两级扩展注册框架；全面重构右侧场景实体与组件检查器（Transform、全部内置组件、自定义 `FalxComponent`、Rust 行为及材质/资产/实体引用）；同步将右侧同一 Inspector 面板内的 **Material 2.0、Model、Texture 检查器** 升级到新版共享基础控件与统一视觉排布（保留各自原有业务功能）。
  - **明确不做**：不改造右侧其他同级标签页（`RenderSettingsPanel`、`RenderDiagnosticsPanel`、`ProfilerSidebarPanel`）；不改变 `.scene.toml` 与 `.ui.toml` 持久化文件格式；不改动 `.wesl` 2.0 着色器源码注解语法，也不破坏现有 `FLXSHD02` / `FLXBHV01` 资产兼容。
- **三源作者语法与双端注解升级**：
  - **Rust ECS 组件（内置与自定义）**：继续使用原生过程宏 `#[derive(FalxComponent)]` + `#[falx(...)]`，并自动读取字段标准 `///` 文档注释作为默认说明（显式 `tooltip` 优先）。
  - **Rust 行为脚本（`gameplay/**/*.rs`）**：向后兼容现有裸 `// @property name kind = default` 语法；扩展支持 `asset:<Kind>`、`vec2`、`vec4`、`color` 类型，并支持在 `// @property` 紧邻上方书写严格 JSON 格式的 `// @ui {...}` 注解。
  - **Shader 2.0（`.wesl`）**：保持现有 WESL 2.0 注解语法与 `shader-build` 管线不变。
- **组件列表组织与定制策略**：
  - 彻底移除嵌套的 `"组件"` 汇总卡片，改为平级可折叠组件卡片栈：`Transform`、各内置/自定义组件、各 Rust 行为均独立成卡（含图标、中文/规范标题、菜单/移除/重置等头操作），底部提供支持搜索与分类的 `+ 添加组件` 浮层。
  - 所有内置组件补齐 `#[falx(...)]` 注解后，常规字段统一走反射引擎渲染；仅对含跨字段约束或复杂交互的字段/区块（如 `MeshRenderer` 多材质槽与平面反射、`Light` 类型切换与锥角/角直径换算、`Camera` 裁剪面与眼位校验、`Environment` 局部反射探针）通过统一扩展注册表挂载定制器，严禁继续在 `InspectorPanel` 整卡硬编码。
- **材质、资产与实体引用体验**：
  - 全部资产引用统一升级为对象引用槽：缩略图/类型色标 + 资产短名与路径提示 + 搜索筛选弹窗 Picker + 资源浏览器 `application/x-falx-asset` 拖放（按目标类型校验与高亮反馈）+ 一键定位到资源浏览器 + 一键打开独立编辑器 + 清除/恢复默认。
  - 实体与组件引用升级为带搜索过滤、组件类型约束与定位选中的选择器，失效引用清晰高亮提示。
  - `MeshRenderer` 自动按绑定网格解析全部材质槽（内置网格默认 1 槽），逐槽展示“模型默认材质 / 实体覆写材质”状态，支持单槽替换、拖放、重置与打开独立材质标签页；对独立可编辑的 `.material.toml` 材质槽额外提供折叠展开按钮，支持在主场景选中实体时就地内联编辑 Material 2.0 参数并实时预览场景光照效果（清晰标注所编辑的共享材质资产；内嵌只读材质提供提取入口）。
- **属性解释、检索与信息排布**：
  - 采用 UE Details 风格自适应双栏比例布局（防止中文标签截断）；带说明的字段在标签上呈现轻微点状下划线/提示图标，悬停或键盘聚焦立即展示统一设计系统的 **Rich Tooltip 浮层**（显示名、字段键与类型、中文说明、取值范围/单位与交互快捷键）。
  - Inspector 顶栏提供 **属性/组件快速搜索框** 与一键 **“显示说明”开关**（默认关闭保持高密度，开启后在对应属性行下展开精炼内联辅助说明）。
  - 仅对状态诊断、警告或错误（如 sRGB 色彩空间不匹配、引用失效、Shader 编译失败、内嵌只读提示）展示精炼内联提示条。

### 技术决策

- **多源前端 → 唯一统一字段 IR（带 `source` 标识）→ 唯一渲染与扩展层**：
  - **Rust 侧共享模型**：在 `falx-runtime` 内沉淀唯一共享元数据模型 `PropertyUiMeta`（及零分配常量版 `FieldHint` 与结构体级 `ComponentMeta`），保证 `#[derive(FalxComponent)]` 与 `gameplay::properties` 产出 100% 一致的 JSON 协议与一致的后端值域/枚举校验规则。
  - **Shader 2.0 零破坏接入**：`FLXSHD02` 内的 `ShaderUiSchema` 保持既有 JSON 编码格式完全向后兼容，仅在 `UiParamSchema` 预留可选 `#[serde(default, skip_serializing_if = "Option::is_none")]` 扩展位供未来透传新 widget；前端通过纯函数适配器将 `component`、`behavior`、`material` 三者全部归一化为同一个 `PropertyField` IR（携带 `source: "component" | "behavior" | "material"` 与可选来源状态槽），交由唯一的 `PropertySheet` 渲染。
- **行为脚本 `// @ui {...}` 严格解析方案**：
  - 解析器位于 `falx-runtime::gameplay::properties`，不引入 `syn` 等重型依赖，直接复用 `falx-runtime` 已有 `serde_json` 并对 `PropertyUiMeta` 启用 `#[serde(deny_unknown_fields)]`。
  - 只识别 `// @ui` 指令前缀，完全忽略普通 `//` 与 `///` 注释；支持单行 `// @ui {...}` 与连续 `//` 前缀的多行 JSON 块（按字符串转义感知的 `{`/`}` 深度配对闭合）；闭合后的 `@ui` 必须紧邻下一条 `// @property`，遇到空行、普通注释、代码、重复 `@ui`、未知键、非法范围或 EOF 均返回带精确行号的错误。
- **前端两级注册扩展框架**：
  - **字段级 `PropertyWidgetRegistry`**（对应 Unity `PropertyDrawer`）：按 `field.widget` 显式键 → `field.valueKind` 类型 → 默认兜底解析控件，注册一次后组件、行为、材质三处即刻通用。
  - **组件/区块级 `CustomizationRegistry`**（对应 UE `IDetailCustomization`）：按 `(source, targetKey)` 注册局部字段覆写 `fieldDrawers`、额外区块 `extraSections`、头操作或整卡定制，支撑内置组件特化交互与未来自定义扩展。
- **拖拽实时预览与撤销合并**：
  - 滑块、数值拖拽（Scrubber/DragNumber）与拾色器拖动期间触发实时渲染预览但不逐帧写入撤销栈，仅在松手/确认时提交单条 Undo 事务，按 `Esc` 取消拖拽则无痕回退至拖动前状态。
- **测试钩子与可访问性兼容**：
  - 保留关键 DOM 锚点与无障碍语义（如 `#inspector-body`、`.ins-hero-main`、`#delete-object`、`#mat2-param-*`、`#mat2-kw-*` 及语义 `aria-label`），对从原生 `<select>` 升级为自定义 Picker 的交互点同步更新对应 Playwright 回归用例。

## 设计视图

### 功能设计

1. **实体检查器整体布局与顶栏工具**
   - 选中场景实体后，顶部保持实体 Hero 卡片（图标、可编辑名称、Entity ID / 父节点信息、可见性切换、删除按钮），紧随其后为轻量化 Inspector 工具条：**属性/组件即时搜索框**（同时匹配组件显示名、组件键、字段显示名与字段键，空结果给出明确提示）和 **“显示说明”切换按钮**。
   - 下方为平级可折叠组件卡片栈：固定首位为 `Transform`（带位置/旋转/缩放与缩放等比锁），其后按稳定顺序展示实体已挂载的内置/自定义组件卡片，再展示实体挂载的 Rust 行为卡片（每条行为绑定带启用开关、行为资产引用槽、上移/下移/移除与错误诊断条）。
   - 卡片栈底部为全宽 `+ 添加组件` 按钮，点击弹出支持中文/英文关键词搜索与按 `category`（如渲染、灯光与环境、相机、动画、界面与脚本、工具）分组的组件选择器；已挂载的单例组件自动过滤或置灰，缺少前置资产（如工程中无网格/动画/UI/行为资产）的组件给出禁用原因提示。
   - Play Mode 运行期间维持只读锁态横幅与交互屏蔽，停止后立即恢复编辑。

2. **统一基础属性控件与交互规范**
   - **浮点与拖拽数值（`DragNumberInput`）**：支持在标签或输入框左侧手柄左右拖拽连续调值，`Shift` 0.1× 精细微调、`Alt` 10× 快速调整、`Esc` 取消恢复原值，点击直接输入精确数值（`Enter` 提交），支持单位后缀展示（如 `m`、`°`、`m/s`、`s`）。
   - **整型专用交互**：在 `DragNumberInput` 基础上强制整数步长（默认 `1`）、提供紧凑 `−` / `+` 步进微调按钮、支持聚焦后键盘 `↑` / `↓`（`Shift` ±10）与鼠标滚轮精准步进，避免浮点小数抖动。
   - **滑块联动（`SliderInput`）**：当字段声明 `widget = "slider"` 或配置有界 `min..max` 且适合滑轨调节时，呈现 UE 风格内嵌轨道进度填充滑块 + 右侧联动精确数值框；支持线性与对数刻度（`logarithmic`）、输入超界钳制或报错回滚。
   - **向量（`VectorInput`）**：`vec2` / `vec3` / `vec4` 统一采用带色标轴（`X` 红 / `Y` 绿 / `Z` 蓝 / `W` 紫）的紧凑多列拖拽输入框，Transform `Scale` 额外提供等比缩放锁。
   - **颜色与 HDR（`ColorInput`）**：替换原生 `<input type="color">`，展示带棋盘格底纹的颜色预览条 + Hex/强度摘要；点击弹出统一深色拾色浮层（SV 二维拾色板、Hue 色相条、可选 Alpha 透明度条、Hex / RGB(0-1 & 0-255) 数值切换、以及 HDR 模式的强度滑块与曝光倍率调节）。
   - **枚举、位掩码与布尔**：
     - 2~4 项短枚举或声明 `widget = "segmented"` 时使用紧凑分段按钮组（`SegmentedControl`）；其余枚举使用统一深色可搜索下拉选择器（`SelectInput`）。
     - 声明 `flags` 或 `widget = "bitflags"` 的整型（如 `MeshRenderer.render_layer_mask`）渲染为多选位掩码下拉/胶囊控件，支持逐层勾选与 `全选 / 清空` 快捷操作。
     - `bool` 渲染为统一风格的紧凑开关（`ToggleSwitch`）。
   - **资产引用与实体引用（`AssetRefInput` / `EntityRefInput`）**：
     - `AssetRefInput` 展示资产缩略图（复用既有 `thumbnailPipeline`，无缩略图时显示类型色标图标）、资产短名、次级路径/来源标签，以及快捷按钮组（打开带缩略图与关键词过滤的搜索 Picker 弹窗、在资源浏览器中定位高亮、打开独立编辑标签页、清空/恢复默认）；作为拖放目标承接 `ContentBrowserPanel` 拖出的 `application/x-falx-asset`，类型匹配时蓝色边框高亮，不匹配时拒绝投放并提示预期类型。
     - `EntityRefInput` 支持按目标组件类型过滤场景实体、搜索选择、一键跳转选中目标实体、清除引用，失效实体引用显示醒目告警态。

3. **内置组件迁移与 `MeshRenderer` 多材质槽 + 内联材质编辑**
   - `MeshRenderer`：网格资产通过 `AssetRefInput` 展示与切换（不再显示截断 UID）；`materials` 由 `MaterialSlotsDrawer` 接管，通过 `inspectModel(meshUid)` 自动读取当前网格全部分组子材质槽（内置基础网格自动回退 1 个默认槽），逐槽显示槽位序号与子网格名、“模型默认 / 实体覆写”状态徽章、材质 `AssetRefInput`（可搜索/拖放/定位/打开/恢复模型默认）；当该槽当前生效材质为独立 `.material.toml` 时，行内提供展开切换按钮，展开后在槽位下方就地渲染嵌入模式 `MaterialInspector2`（顶部显示所编辑共享材质路径与“打开材质球预览”快捷按钮，修改即时反映到主场景视口）；若为内嵌只读材质，提示并引导一键提取。投影/接收阴影、`render_layer_mask`（位掩码）走通用反射字段，光照图只读徽标与平面反射区块通过局部定制器挂载。
   - `Light`、`Camera`、`Environment`、`Animator`、`UiDocument`、`EditorOnly`：全部补齐中文显示名、分组、顺序、说明、范围、单位与条件显隐注解；常规字段由通用反射引擎直接渲染，仅跨字段联动/换算（如 `Light` 方向光角直径换算与聚光灯内外锥角互斥、`Camera` 垂直视野角度换算与近远裁剪/眼位目标校验、`Environment` 反射探针边界盒不变量）注册为局部字段/区块定制器。
   - 修改偏离默认值的组件属性、行为覆盖属性与子材质覆写属性，统一在行侧提供视觉变更标记与单字段重置按钮 `↺`；组件卡片头提供“恢复默认”与“移除组件”操作（移除前沿用 `confirmRemoval` 引用安全确认）。

4. **属性解释与右侧其他检查器升级**
   - 任意带说明的属性在标签下方/右侧呈现轻视觉提示，悬停或聚焦标签即弹出统一 `RichTooltip`（含中文名、原始字段键与类型徽标、详细说明正文、范围与单位、快捷键提示）；开启顶栏“显示说明”后，所有含说明的可见属性行下方同步展开精炼辅助说明。
   - `MaterialInspector2`（独立标签页与内联嵌入双模式）重构为经由 `materialSchemaAdapter` 驱动的 `PropertySheet` 渲染，统一采用新版 `SliderInput`、`ColorInput`（含 HDR）、`AssetRefInput`（带缩略图、拖放与 `@bind_keyword` 自动联动）、`VectorInput`、`BitflagsInput`/`ChannelMask`、`PropertyRow` 与 `RichTooltip`，完整保留母子继承覆写勾选、重置到父材质、静态开关锁态、幽灵贴图一键清理与 sRGB 失配一键修复。
   - `ModelInspectorSection`（材质槽重定向）与 `TextureMetaInspectorSection` 同步采用新版 `AssetRefInput`、`PropertyRow`、`ToggleSwitch`、`SelectInput` 与 `RichTooltip`，保持右侧 Properties 面板整体视觉和交互语言一致。

### 技术设计

#### 整体方案

系统沿单向分层架构贯通 Rust 过程宏/运行时、编辑器服务与 React 前端，核心原则是 **“三端源码各守其自然语法 → 中间元数据与前端 IR 彻底单一化 → 渲染与扩展注册只实现一次”**：

```mermaid
flowchart TB
    subgraph Sources["作者端源码层（保留各语言最自然语法）"]
        S1["Rust ECS 组件\n#[derive(FalxComponent)] + #[falx(...)] + ///"]
        S2["Rust 行为脚本\n// @ui {...} JSON + // @property"]
        S3["Shader 2.0\n.wesl 注解（现有语法不变）"]
    end

    subgraph Runtime["共享元数据与校验层（falx-runtime / falx-editor）"]
        PM["唯一共享 PropertyUiMeta / FieldHint / ComponentMeta\n统一范围/枚举/位掩码语义校验"]
        SH["ShaderUiSchema（FLXSHD02 兼容）\n可选 #[serde(default)] 扩展位"]
        ED["Editor Service\n状态快照下发 + 拖拽预览/单步 Undo 合并"]
        S1 --> PM
        S2 --> PM
        S3 --> SH
        PM --> ED
        SH --> ED
    end

    subgraph Frontend["前端统一 IR 与可扩展渲染引擎（engine/editor/ui）"]
        AD["三源适配器\ncomponentAdapter / behaviorAdapter / materialSchemaAdapter"]
        IR["唯一统一字段 IR: PropertyField (source = component | behavior | material)"]
        REG1["PropertyWidgetRegistry\n按 widget 键 / valueKind 分发基础与自定义控件"]
        REG2["CustomizationRegistry\n按 source + targetKey 挂载局部字段 Drawer 与特化区块"]
        SHEET["唯一 PropertySheet 渲染管线\n搜索过滤 → 分组排序 → visibleIf → PropertyRow + RichTooltip"]
        ED --> AD --> IR --> SHEET
        REG1 --> SHEET
        REG2 --> SHEET
    end
```

状态与数据所有权边界：
- **场景实体与组件状态**：仍以 `Editor`（Rust `editor_service.rs`）为唯一权威源，前端只保留局部拖拽草稿态（`draft`）与展开/折叠/搜索/显示说明等纯视图 UI 状态。
- **材质 2.0 与模型槽位元数据**：`MaterialInspector2` 与 `MaterialSlotsDrawer` 通过现有 `bridge.inspectMaterial` / `bridge.updateMaterial` / `bridge.inspectModel` 读取与提交，不引入前端平行持久化副本。
- **扩展注册表所有权**：`PropertyWidgetRegistry` 与 `CustomizationRegistry` 在编辑器启动时注册内置控件与内置组件定制器，并导出稳定注册 API 供引擎后续模块或自定义工具扩展。

#### 关键结构

1. **Rust 共享元数据协议（`falx-runtime`）**
   - `ComponentMeta`（常量静态结构，随 `Descriptor` 序列化至 `componentTypes[]`）：
     - `label: &'static str`（显示名，默认回退 `key`）
     - `category: &'static str`（添加组件菜单分类，如 `"渲染"`、`"灯光与环境"`、`"相机"`、`"动画"`、`"脚本与界面"`、`"工具"`）
     - `icon: &'static str`（前端 `IconName` 键）
     - `description: &'static str`（组件简介，采集自结构体 `///` 或 `#[falx(description = "...")]`）
     - `order: i32`（组件在卡片栈中的推荐排序权重）
   - `PropertyUiMeta`（Owned，用于 `gameplay::properties` JSON 反序列化，启用 `#[serde(deny_unknown_fields)]`）与 `FieldHint`（`const` 静态版，用于 `FalxComponent::HINTS`，序列化为完全一致的 JSON 结构）：
     - `label` / `group` / `group_order` / `order` / `tooltip`（JSON 支持 `alias = "tip"`）
     - `widget`: 字符串键（内置 `"default"` / `"slider"` / `"drag"` / `"angle"` / `"color"` / `"color_hdr"` / `"segmented"` / `"select"` / `"bitflags"` / `"channel_mask"` / `"mix_vec"` / `"asset_ref"` / `"entity_ref"` / `"multiline"`，以及任意已注册自定义键）
     - `min` / `max` / `step` / `speed` / `logarithmic` / `unit`
     - `color` / `hdr` / `choices` / `flags`（最多 32 项位掩码标签）
     - `read_only` / `hidden` / `visible_if` / `nullable` / `custom_props`
   - `gameplay::properties::Property`：保留 `name`、`kind`、`default`，追加 `#[serde(default, skip_serializing_if = "Option::is_none")] pub ui: Option<PropertyUiMeta>`；`kind` 在现有类型上新增 `"vec2"`、`"vec4"`、`"color"` 与 `"asset:<ResourceKind>"`（如 `"asset:Material"`、`"asset:Texture"`、`"asset:Scene"`）。
   - `ShaderUiSchema`（`engine/runtime/fileloader/shader_v2.rs`）：保留现有 `UiParamSchema` / `UiTextureSchema` / `UiKeywordSchema` 序列化契约不变，在 `UiParamSchema` 新增可选 `#[serde(default, skip_serializing_if = "Option::is_none")] pub ui_meta: Option<PropertyUiMeta>` 供后续 `.wesl` 扩展平滑透传。

2. **前端统一字段 IR 与注册表接口（TypeScript）**
   ```ts
   export type PropertySource = "component" | "behavior" | "material" | "asset";

   export interface PropertyFieldSpec {
     id: string;
     name: string;
     path: string[];
     source: PropertySource;
     valueKind: string; // float | int | bool | string | vec2 | vec3 | vec4 | color | asset:<Kind> | entity | component:<Key> | enum | bitflags | object | array
     label: string;
     group: string;
     groupOrder: number;
     order: number;
     tooltip?: string;
     unit?: string;
     widget: string;
     min?: number;
     max?: number;
     step?: number;
     speed?: number;
     logarithmic?: boolean;
     hdr?: boolean;
     choices?: Array<{ value: string | number; label: string }>;
     flags?: string[];
     mixChannels?: Array<{ label: string; min?: number; max?: number }>;
     assetKind?: string;
     nullable?: boolean;
     readOnly?: boolean;
     hidden?: boolean;
     visibleIf?: string;
     defaultValue?: unknown;
     customProps?: Record<string, unknown>;
     domId?: string;
     // 来源专有增强槽（无强制耦合）
     overrideState?: { overridden: boolean; canToggle?: boolean; onReset?: () => void; onToggleOverride?: (next: boolean) => void };
     lockedReason?: string;
     diagnostic?: { level: "warn" | "error" | "info"; message: string; actionLabel?: string; onAction?: () => void };
     metaBadges?: string[];
   }
   ```
   - `PropertyWidgetRegistry`: `registerWidget(key: string, renderer: PropertyWidgetRenderer)` 与 `resolveWidget(field: PropertyFieldSpec)`。
   - `CustomizationRegistry`: `registerCustomization(source: PropertySource, targetKey: string, customization: InspectorCustomization)`，支持 `fieldDrawers`（替换单字段渲染）、`hiddenFields`、`extraSections`、`headerActions`、`customBody`。

3. **拖拽预览与撤销合并协议**
   - `editor_edit_component` 命令 JSON 与相关实体属性更新接口支持可选 `commit: boolean`（默认 `true`，完全向后兼容）；当 `commit === false` 时仅更新活动编辑场景与实时渲染预览、在首次预览时缓存拖动前快照且不压入 `undo` 栈，当拖动结束收到 `commit === true` 时以缓存的拖动前快照为基准压入单条 `UndoDelta`；收到取消/恢复预览时直接还原拖动前快照且保持 `undo` 与 `dirty` 状态洁净。
   - `MaterialInspector2` 的拖拽调参复用同等防刷栈机制（拖动中实时热更新预览材质，松手或失焦时收敛为单条撤销记录）。

#### 实现流程

1. **编译/解析与快照下发流程**
   - **ECS 组件**：`#[derive(FalxComponent)]` 解析结构体与字段级 `#[falx(...)]` 和 `///` 文档属性 → 编译期检查属性合法性（如 `transient` 字段不可带编辑注解、选项非空不重复、`flags` 不超 32 项）→ `Registry::register` 校验 `min <= max`、`step > 0`、`speed > 0` → `Editor::state_json()` 随 `componentTypes` 下发 `meta` 与扩展后的 `hints`。
   - **Rust 行为**：`Editor::state_json()` 与 `BehaviorAsset::from_rust()` 调用 `properties::schema(source)` → 逐行状态机严格扫描紧邻 `// @property` 上方的 `// @ui {...}` JSON 并经 `serde_json` 反序列化与语义校验 → 成功随 `behaviors[uid].properties` 下发，失败将精确行号错误写入 `behaviors[uid].error` 并在行为卡片中告警显示。
   - **Shader / Material 2.0**：沿用既有 `getShaderSchemas()` 与 `inspectMaterial(uid)`，由前端 `materialSchemaAdapter` 将存活反射集、`UiParamSchema`、`UiTextureSchema`、`UiKeywordSchema` 转换为统一 `PropertyFieldSpec[]` 与分组结构。

2. **前端渲染与编辑闭环流程**
   - 选中实体 → `InspectorPanel` 渲染 Hero + 搜索/显示说明工具条 → `EntityInspector` 遍历 Transform、实体已挂组件与行为绑定生成平级 `ComponentCard` 栈。
   - 每张 `ComponentCard` 通过对应适配器产出 `PropertyFieldSpec[]` → `PropertySheet` 统一执行：
     1. `visibleIf` 求值（基于当前组件/行为/材质上下文键值，复合并兼容现有 `evalVisibleIf` 表达式能力）；
     2. 顶栏关键词搜索过滤（命中组件标题时保留整卡，仅命中字段时过滤非匹配字段并自动展开分组）；
     3. 按 `groupOrder` / `order` 分组排序；
     4. 逐字段查找 `customization.fieldDrawers[field.name]` → 否则走 `PropertyWidgetRegistry.resolveWidget(field)` → 包裹统一 `PropertyRow`（自适应双栏、Rich Tooltip、按需内联说明行、覆写高亮与单字段重置 `↺`）。
   - 用户操作控件：
     - 拖拽滑块 / DragNumber / 拾色器：实时派发 `onPreview(next)`（`commit: false`）驱动视口平滑反馈；按 `Esc` 派发 `onCancel()` 还原原值；松手派发 `onCommit(next)`（`commit: true`）落盘单条 Undo 并触发 `syncFromBridge()`。
     - 拖放资产到 `AssetRefInput`：读取 `DataTransfer("application/x-falx-asset")`，校验 `asset.kind` 与字段 `assetKind` 匹配后提交资产 UID；点击“定位”切换资源浏览器目录并选中高亮该资产；点击“打开”调用 `openAssetTab(asset)`；点击材质槽“内联展开”挂载 `<MaterialInspector2 uid={effectiveUid} embedded />`。
     - 后端校验失败（如越界、引用无效、Camera `near >= far`）：捕获错误推送至 `consoleStore` 并在控件回滚至最新权威快照值，避免 UI 与引擎状态漂移。

### 预估改动面

- **Rust 过程宏与运行时元数据**：`engine/macros/component/`（扩展 `#[falx(...)]` 结构体与字段级解析及 `///` 提取）、`engine/runtime/foundation/` 或 `engine/runtime/ecs/`（统一 `PropertyUiMeta` / `FieldHint` / `ComponentMeta` 与语义校验，为 `engine/runtime/ecs/fields.rs` 内置组件补齐注解）、`engine/runtime/gameplay/`（扩展 `properties.rs` 支持 `// @ui {...}` 严格解析与新属性类型）、`engine/runtime/fileloader/`（`shader_v2.rs` 预留可选向后兼容 `ui_meta` 扩展位）。
- **编辑器服务与桥接层**：`engine/editor/service/`、`engine/editor/web/`、`engine/launchers/editor-win/`（拖拽预览与单步 Undo 合并支持、状态快照透出新增组件/行为元数据）、`engine/editor/ui/src/core/`（`types.ts`、`engineBridge.ts`、`wasmBridge.ts`、`nativeEngine.ts`、`mockBridge.ts`、资源定位状态与统一属性 IR/适配器/注册表）。
- **编辑器 UI 控件库与检查器**：`engine/editor/ui/src/components/`（共享属性控件库：`DragNumberInput`、`SliderInput`、`VectorInput`、`ColorInput`、`SegmentedControl`、`SelectInput`、`BitflagsInput`、`ToggleSwitch`、`AssetRefInput`、`EntityRefInput`、`RichTooltip`、`ComponentCard`、`PropertySheet`）、`engine/editor/ui/src/panels/`（重构 `InspectorPanel.tsx`、`ComponentInspector.tsx`、内置组件 Customization 模块、`MaterialInspector2.tsx` 嵌入与统一渲染升级、`ModelInspectorSection` 与 `TextureMetaInspectorSection` 控件统一、资源浏览器定位联动）、`engine/editor/ui/src/styles/`（属性检查器与新控件样式系统）。
- **测试与文档**：
  - Rust 单测：过程宏与组件注册/校验单测、`gameplay::properties` 严格 JSON 解析与错误行号单测、`editor_service` 拖拽预览与单步撤销单测。
  - 前端单测：统一字段 IR 适配器、注册表分发、`visibleIf` 求值与搜索过滤单测（`node --test`）。
  - 端到端与类型检查：`npm run editor:typecheck`、`npm run editor:build`、更新并跑通既有浏览器/Gameplay E2E 回归（`browser.test.mjs`、`gameplay-ui.test.mjs`）。
  - **Wiki 目标**：更新 `docs/wiki/engine/gameplay-and-ui.md`（更新组件 `#[falx(...)]` 注解清单、行为 `// @property` + `// @ui {...}` 语法与前端属性扩展注册机制说明）。

## 验收

- Rust 组件注解与编译期校验 → 为 `FalxComponent` 结构体和字段配置 `label`/`category`/`icon`/`group`/`order`/`widget`/`min`/`max`/`step`/`speed`/`unit`/`flags`/`visible_if`/`read_only`/`hidden` 及 `///` 文档注释后，`Registry` 与 `state_json()` 输出完整 `meta` 与扩展 `hints`，非法范围/重复枚举/`transient` 冲突在编译期或注册期被拒绝；通过 `cargo test -p falx-runtime -p falx-editor` 单测验证。
- 行为脚本 `// @ui {...}` 严格解析与向后兼容 → 既有裸 `// @property` 脚本与老 `FLXBHV01` 资产正常加载，新增单/多行 `// @ui {...}` 与 `asset:<Kind>`/`vec2`/`vec4`/`color` 正确生成共享 `PropertyUiMeta` 并执行值域校验，孤立 `@ui`、未知 JSON 键、非法范围与错行均返回带准确行号的错误并在行为卡片红框呈现，普通 `//` 与 `///` 注释完全不受影响；通过 `falx-runtime` 行为解析单测与编辑器 UI 回归验证。
- 三源统一字段 IR 与单点扩展能力 → Component、Behavior、Material 三个来源全部经适配器归一化为统一 `PropertyFieldSpec`（含 `source`），在 `PropertyWidgetRegistry` 注册一个自定义 `widget` 键后，三类来源中标注该键的字段均可直接复用该控件渲染而无需修改各自面板代码；通过前端 `node --test` 单元测试验证。
- 扁平组件卡片栈与内置组件迁移 → 选中包含 `MeshRenderer`、`Light`、`Camera`、`Environment`、`Animator`、自定义组件与 Rust 行为的实体时，不再出现重复的 `"组件"` 汇总卡片，每个组件以独立可折叠卡片呈现，支持顶部实时搜索过滤与底部可搜索分类 `+ 添加组件` 浮层，且内置组件原有交互（光照类型切换与锥角/角直径联动、相机裁剪面校验、平面反射、反射探针）全部完整工作；通过 Playwright 浏览器测试与人工核验验证。
- 材质与资产/实体引用全链路体验 → `AssetRefInput` 正确显示资产缩略图/短名、支持搜索弹窗、从资源浏览器拖放并校验资产类型高亮、点击定位到资源浏览器、打开独立编辑器与清除恢复；`MeshRenderer` 展示所绑模型全部分组材质槽并区分模型默认/实体覆写，独立 `.material.toml` 槽位可就地折叠展开 `MaterialInspector2` 并实时驱动主场景渲染；通过 Playwright 端到端测试验证。
- 基础控件交互、拖拽撤销合并与属性解释体验 → Float/Int 支持拖拽调值（`Shift` 精细/`Alt` 快速/`Esc` 取消）与 Int 步进微调，Slider 呈现轨道填充并联动数值框，Color 支持弹出式 SV/Hue/Alpha/Hex/HDR 拾色器，位掩码支持多选层位；连续拖动滑块或数值框仅产生 1 条 Undo 记录且 `Esc` 取消不产生脏状态；悬停带说明属性弹出统一 Rich Tooltip，顶栏“显示说明”开关可全局展开/收起内联说明行；通过 Rust 撤销单测与 Playwright 交互测试验证。
- 右侧 Material 2.0 / Model / Texture 检查器一致性与零回归 → 打开独立材质、模型、贴图标签页时均复用新版基础控件与 `PropertyRow`/`RichTooltip`，原有母子材质继承覆写、锁定静态开关、幽灵贴图清理、sRGB 一键修复、模型变体与子资产提取及贴图 `.meta` 应用全部正常；通过 `npm run editor:typecheck`、`npm run editor:build` 及既有 `test:browser` / `gameplay-ui.test.mjs` 回归验证。
