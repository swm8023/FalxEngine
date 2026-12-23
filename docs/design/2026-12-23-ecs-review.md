# Falx ECS 代码规模与简化评估

2026-12-23 · 仓库 `FalxEngine-KS` · 基线 `main / aa4d341` · Windows 本机默认运行时配置

第一次接触 ECS 建议从 [ECS 入门与实现指南](../wiki/engine/ecs.md) 的小球案例读起。本文回答另外三个问题。代码究竟有多少？实际跑一帧会发生什么？如果要降低维护成本，先动哪里？

**建议继续使用现有 Bevy ECS。** 五个 Falx 核心文件排除测试、空行与整行注释后，刚好是 1,000 行。更值得投入的是把换父节点、销毁、输入事件和暂停的行为规定清楚，并用测试保证。以下建议只用于评估，未修改运行时代码。

## 1. 先选统计口径

只统计 Git 跟踪的 Rust 源文件。物理行含注释、空行、测试和条件编译分支。目录大小不能换算成包体、实际编译指令、运行内存、帧耗时或维护工时。

| 范围 | .rs 文件 | 物理行 | 如何解读 |
| --- | ---: | ---: | --- |
| `engine/runtime/` 全部 | 339 | 201,229 | 含 Bevy、旧 ECS、渲染、RHI、资源加载等 |
| `engine/runtime/ecs/` 全部 | 226 | 136,255 | 8 个本地 Bevy 包加 1 个 Falx 文件 |
| 其中 `ecs/bevy_*/` | 225 | 136,160 | 占 ecs 目录 99.93%，占 runtime 67.66% |
| 其中 `ecs/ecs.rs` | 1 | 95 | 类型导出、世界实例号、三个扩展方法与测试 |
| `engine/runtime/ecs_deprecated/` | 1 | 334 | 旧手写 ECS，仍公开，另计 |
| runtime 扣掉 Bevy 和旧 ECS | 113 | 64,735 | 全部其余运行时，包含大量非 ECS 功能 |
| **Falx 核心阅读范围** | **5** | **1,403** | 封装、场景定义与实例化、动画、层级、渲染同步 |
| **Falx 相关功能范围** | **26** | **12,034** | 包含上述五个核心文件，另含 UI、输入、Gameplay、帧循环等，明细见下 |

**不要把表中各行相加。** 最后两行是按用途挑选的阅读范围，存在包含关系。26 个文件中有 24 个在 runtime，合计 11,659 行，另 2 个在独立的 `engine/gameplay/`。UI 排版、字体、脚本桥接、网格资源及绘制都算进相关文件整文件行数，因此 12,034 行不能称为“自研 ECS 内核”。

### Falx 的五个核心文件

| 相对 `engine/runtime/` 的文件 | 物理行 | 测试区 | 去测试后 | 净行 | 读什么 |
| --- | ---: | ---: | ---: | ---: | --- |
| [ecs/ecs.rs](../../engine/runtime/ecs/ecs.rs) | 95 | 30 | 65 | 49 | 哪些能力是直接借用的 |
| [scene/scene.rs](../../engine/runtime/scene/scene.rs) | 426 | 84 | 342 | 310 | 关键组件、World、映射、相机、挂父子关系 |
| [scene/animation.rs](../../engine/runtime/scene/animation.rs) | 88 | 0 | 88 | 83 | 找目标、前进时间、采样写入 |
| [scene/hierarchy.rs](../../engine/runtime/scene/hierarchy.rs) | 76 | 0 | 76 | 68 | 根查询、递归、矩阵更新条件 |
| [render/sync.rs](../../engine/runtime/render/sync.rs) | 718 | 188 | 530 | 490 | 变化与移除提取、代理、包围盒、快照 |
| **合计** | **1,403** | **302** | **1,101** | **1,000** | 其中渲染同步占净行的 49% |

“净行”是阅读量近似值。先剔除文件尾部 `#[cfg(test)] mod tests` 区域及单独的测试函数，再去掉空行和以 `//` 起始的整行注释。保留大括号、宏、数据声明和行尾注释所在行。只在下列选定的 Falx 文件中按此规则计算，复核方法见文末。

### 26 个相关文件，按职责互斥分组

| 目录或文件 | 文件 | 物理行 | 测试区 | 净行 | 主要职责 |
| --- | ---: | ---: | ---: | ---: | --- |
| 上表五个核心文件 | 5 | 1,403 | 302 | 1,000 | 3D 主路径 |
| [scene/assets.rs](../../engine/runtime/scene/assets.rs) | 1 | 627 | 50 | 545 | 句柄、资产槽、热更新、内建模型 |
| [application/application.rs](../../engine/runtime/application/application.rs) | 1 | 814 | 201 | 541 | 多世界、帧顺序、切图、相机、提取 |
| [input/](../../engine/runtime/input/input.rs) | 1 | 624 | 84 | 508 | 键鼠、触摸、每帧输入快照 |
| [ui/](../../engine/runtime/ui/ui.rs) | 8 | 5,240 | 1,250 | 3,564 | 组件、挂载、布局、层叠、交互、文字、绘制提取 |
| [runtime/gameplay/](../../engine/runtime/gameplay/gameplay.rs) | 6 | 2,310 | 719 | 1,394 | 会话、世界操作、脚本宿主和桥接 |
| [engine/gameplay/](../../engine/gameplay/lib.rs) | 2 | 375 | 0 | 347 | 独立 Rhai 模块与共享接口声明 |
| [render/skinning.rs](../../engine/runtime/render/skinning.rs) | 1 | 204 | 0 | 197 | SkinPose 与蒙皮计算 |
| [render/features/ui.rs](../../engine/runtime/render/features/ui.rs) | 1 | 437 | 36 | 358 | UI 准备与合成 |
| **合计** | **26** | **12,034** | **2,642** | **8,454** | 去掉测试但保留空行和注释为 9,392 行 |

- `ui/` 与两个 Gameplay 目录合计 7,925 行，占这 26 个文件物理行的 65.9%。其中 [ui/interaction.rs](../../engine/runtime/ui/interaction.rs) 的 1,475 行有 688 行在测试区，[ui/extract.rs](../../engine/runtime/ui/extract.rs) 的 1,142 行有 242 行在测试区，[gameplay/gameplay.rs](../../engine/runtime/gameplay/gameplay.rs) 的 741 行有 719 行在测试区。只看文件长度容易选错重构对象。
- 按非测试源码里显式派生的类型统计，Falx 定义 **38 个 Component**，场景 9、蒙皮 1、玩法 2、UI 26。另有 **6 个 Resource**，即 `InputState`、`UiSurface`、`UiIdIndex`、`UiFocus`、`UiStack`、`UiEventQueue`。不含引入的 Bevy 类型，也不把 Resource 宏生成的实现再算一遍。
- [脚本接口声明表](../../engine/gameplay/abi.rs#L20) 有 **63 项**，包括 world 21、ui 25、input 12、game 5。`ctx.log` 是额外便利入口，不重复计算。`abi.rs` 虽被两边使用，只按磁盘文件计一次。
- 按目录直看，`scene/` 四个文件合计 1,217 行，其中 627 行是资产存储。`application/` 两个文件合计 1,881 行，其中 1,067 行是浏览器等宿主的装配代码。上表按用途拆开以免混入完整宿主。

### 接口相邻的代码，未并入 26 个文件

| 路径 | 物理行 | 出现问题时查什么 |
| --- | ---: | --- |
| [tools/resource-build/project.rs](../../engine/tools/resource-build/project.rs) | 1,014 | 编辑格式、TOML 和 Cooked 转换 |
| [runtime/fileloader/cooked.rs](../../engine/runtime/fileloader/cooked.rs) | 2,942 | 场景资产、校验、版本和编解码 |
| [runtime/fileloader/ui_asset.rs](../../engine/runtime/fileloader/ui_asset.rs) | 964 | UI、脚本、字体资产格式 |
| [runtime/application/browser.rs](../../engine/runtime/application/browser.rs) | 1,067 | 预览装配与世界切换 |
| [runtime/foundation/math.rs](../../engine/runtime/foundation/math.rs) | 211 | TRS、相机、投影 |
| [runtime/render/render.rs](../../engine/runtime/render/render.rs) | 109 | 应用增量、生成相机绘制帧 |
| [editor/service/editor_service.rs](../../engine/editor/service/editor_service.rs) | 1,834 | 编辑事务、复制、删除、换父节点 |
| [editor/web/editor_web.rs](../../engine/editor/web/editor_web.rs) | 1,588 | 编辑器调用入口、预览同步和 Play |
| [editor/viewport.rs](../../engine/editor/viewport.rs) | 493 | 拾取、定位与可见性判断 |
| [editor/web/animation_preview.rs](../../engine/editor/web/animation_preview.rs) | 354 | 预览专用的骨骼姿态、直接写世界矩阵 |

表中的文件同时承担其他职责。编辑器前端、启动器、着色器、其他渲染模块、工具链、示例资产和生成目录也没有折算成 ECS 行数。

### 为什么底层有 13 万多行

| `engine/runtime/ecs/` 下的本地依赖 | .rs 文件 | 物理行 | 职责 |
| --- | ---: | ---: | --- |
| `bevy_ecs` | 153 | 120,095 | 世界、存储、查询、系统、调度、消息与关系 |
| `bevy_ecs_macros` | 8 | 2,673 | 派生宏入口 |
| `bevy_ecs_macro_logic` | 3 | 988 | 派生宏实现逻辑 |
| `bevy_macro_utils` | 12 | 865 | 编译期宏辅助 |
| `bevy_platform` | 27 | 5,206 | 平台、集合、同步抽象 |
| `bevy_ptr` | 1 | 1,625 | 底层指针工具 |
| `bevy_tasks` | 11 | 3,493 | 任务执行的配套能力 |
| `bevy_utils` | 10 | 1,215 | 共享工具 |
| **合计** | **225** | **136,160** | 包含库文档、测试源码以及未启用的功能 |

光是 `bevy_ecs/src/` 的 `system/`、`query/`、`world/`、`schedule/`、`entity/` 五个子目录，物理行就分别有 19,139、17,988、17,231、16,043、13,796。它们覆盖通用场景。查业务问题通常从上面的五个 Falx 文件开始就够了。

实际执行 `cargo tree --offline --locked -e features -i bevy_ecs -p falx-runtime`，默认运行时依赖指向仓库内的 `bevy_ecs v0.20.1`，该包只启用 `std`。根工作区通过本地路径引用，同时把内联源码包从常规工作区成员中排除。[本地库清单](../../engine/runtime/ecs/bevy_ecs/Cargo.toml)还关闭了该库自身的 lib 测试和 doctest。不能把命中的上游 `#[test]` 标记数当成本次运行的测试数。

## 2. 把真实场景推进五帧

本机临时 Rust 程序读取仓库的 [Arena 场景](../../examples/gameplay-ui-demo/assets/scenes/arena.scene.toml)、[HUD](../../examples/gameplay-ui-demo/assets/ui/arena_hud.ui.toml) 和 [GameMode 原脚本](../../examples/gameplay-ui-demo/scripts/arena_mode.rhai)。用 `SceneToml::to_cooked` 转场景，注入对应布局和脚本，直接启动 Arena，使用默认 `WorldId(1)`，视口 1280 × 720，每步 1/60 秒。第 3、4 帧在 `btn_pulse` 的布局矩形中心模拟鼠标左键按下和抬起，第 5 帧暂停。

下表读的是 `Application::game` 返回的增量、ECS 里的值和 `Application::render` 创建的 CPU 绘制帧。坐标保留四位小数。没有启动完整编辑器或 GPU，也没有做帧率测试。

| 帧 | 矩阵条数 | 状态条数 | 小球 x / z | 太阳强度 | 分数 |
| --- | ---: | ---: | --- | ---: | ---: |
| 1 初次同步 | 6 | 5 | 2.4991 / 0.0667 | 3.5 | 0 |
| 2 正常运行 | 2 | 0 | 2.4964 / 0.1333 | 3.5 | 0 |
| 3 按下按钮 | 2 | 0 | 2.4920 / 0.1998 | 3.5 | 0 |
| 4 松开按钮 | 2 | 1 | 2.4858 / 0.2662 | 4.3 | 1 |
| 5 暂停 | 0 | 0 | 2.4858 / 0.2662 | 4.3 | 1 |

**如何读第一帧的 6 和 5？** 文件里有环境、太阳、相机、信标、小球、地板六个场景实体，都会得到世界矩阵。只有三个网格、一个灯、一个环境进状态清单。相机单独提交。另有六个 UI 节点，走 UI 绘制路线。

**为什么持续有两条矩阵？** 对照源 ID，4 是自转的信标，5 是绕圈的小球。点击松开时原脚本把太阳强度从 3.5 调到 4.3，新增一条灯光状态，同时更新计分文字。五帧都提交了 1 台相机，绘制帧都有 3 个网格对象、1 个 UI 通道。暂停时两组增量皆空，仍能生成显示当前状态的帧。

另一次用同一份场景只调用 `load_scene_asset`，没有启动玩法。初次同步后的静止帧得到 0 条矩阵和 0 条状态。把小球 x 重复写成原值 2.4，得到 1 条矩阵。改用同值 `set_if_neq` 并隐藏小球，得到 0 条矩阵、1 条状态，快照对象从 3 个变为 2 个。

## 3. 复现到的边界与风险

以下以当前版本直接操作运行时的结果为准。每项都给出可以转成回归测试的条件，便于和编辑器重建预览、正常关卡切换区分。

### A. 静止时直接换父节点，子物体仍在旧位置

1. 在 `World::new` 内创建两个只有平移的父节点 A、B，x 分别为 10、20。孩子局部 x 为 1，挂在 A 下。
2. 运行 `update`、`extract_world_delta`，得到世界 x=11。然后只调用 `set_parent(child, b)`，保持三者的局部变换不变。
3. 再次更新得到 x=11、矩阵增量 0 条，按新父节点计算应为 21。手工 `set_changed()` 标记孩子的 `LocalTransform` 后再更新得到 21、增量 1 条。

[关系更新](../../engine/runtime/scene/scene.rs#L179)成功了，[重算条件](../../engine/runtime/scene/hierarchy.rs#L35)只考虑上级矩阵变化、本地变换变化和世界矩阵缺失。建议覆盖换挂和解除父关系两种情形，处理关系新增、替换及移除。测试还应确保下一帧恢复静止后不再发矩阵。编辑器的常规换挂会[重建主预览](../../engine/editor/web/editor_web.rs#L192)，本实验不能推出该操作也必然显示错误。

### B. 销毁实体时，不同地方清理的内容不同

- 从已同步的 Arena 世界销毁小球，下一帧网格代理已移除，但 `source_id_to_entity[5]` 仍指向已删除编号，`RenderScene.transforms` 仍保留矩阵。不要把这种残留描述成“画面仍在绘制小球”。
- 单独创建三个变换实体，让其中一个成为另一个的孩子。删除该父节点后，子实体也已在 ECS 中消失。渲染矩阵表仍有 3 条。一次全量重置后只剩 1 条。重复生成再销毁的长会话有缓存增长风险，全量重置也不会修复源 ID 映射。
- 直接销毁 `GameView` 引用的主相机，`world.validate()` 返回 `Camera entity missing`。[脚本销毁](../../engine/runtime/gameplay/api.rs#L193)直接走 ECS，没有同时更新视图名单或检查被删子树是否含相机。

建议把 3D 销毁集中到一处，先处理相机与源映射，再处理子树销毁。渲染端可在既有状态清单里增加清理矩阵的生命周期操作，区分“仅拆掉网格”和“变换或整个实体消失”。同一帧先移除再插入还应以最后的有效状态为准。[现有清单和缓存](../../engine/runtime/render/sync.rs#L62)

### C. UI 事件有两份，资源队列在连续点击后保留历史

[process_ui_interaction](../../engine/runtime/ui/interaction.rs#L538)返回当前事件，同时向 `UiEventQueue.events` 追加克隆。[应用循环](../../engine/runtime/application/application.rs#L472)把返回值交给脚本，仓库内没有找到在主路径上对资源队列的 `drain` 或清空。

使用原 Arena 脚本，累计点击 2、3、4 次后各等一帧，队列长度仍分别为 2、3、4。此结果表明历史事件留在资源里，未观察到每次都把历史事件重新投递给脚本。高频滑杆和文本输入是值得补测的场景。

建议先确认外部 Rust 使用者是否需要独立读取。若约定只保存本帧事件，在帧开始时轮换或清空，覆盖暂停和空闲帧。若只有一处消费，直接保留单一通道即可。验收要同时检查内存有界、一次点击只计一次和自定义消费者还能在约定时机读取。

### D. 暂停和跨世界句柄需要显式处理

- 在单独的暂停实验中，注册一个无条件将小球 x 加 1 的自定义系统。暂停后仍从 2.4 变为 3.4。默认演示的脚本确实停了。两者可同时成立，因为 [Play 分支](../../engine/runtime/application/application.rs#L483)把模拟步长设为 0，[World::update](../../engine/runtime/scene/scene.rs#L173)仍调用调度器。后续引入自定义系统时可区分始终运行的维护工作和随 Play 暂停的模拟工作。
- 新建两个同槽位世界，实例号不同，依次创建的第一个普通实体却有相同的 `Entity`。把第一个世界的编号交给第二个世界的 `contains_entity`，结果为真。缓存时应捆绑实例号。切图后按业务标识重新查找。

## 4. 简化建议与优先级

| 优先级 | 改动 | 价值和代价 | 怎么知道改对了 |
| --- | --- | --- | --- |
| 先保证行为 | 给 A、B、C 补失败用例，再修关系变更、销毁清理和队列生命周期 | 减少错误状态，可能会增加代码。要覆盖删除子树和同帧重加 | 换挂 11→21，删除后映射与矩阵回到存活数，空闲帧不积压事件 |
| 接入更多系统前 | 给时间、暂停和切图后的系统安装规定统一入口 | 降低自定义系统在暂停时继续推进的概率 | 正常帧移动、暂停帧不动、切图后系统恰好安装一次 |
| 低风险去重复 | [sync.rs](../../engine/runtime/render/sync.rs#L94) 的全量和增量共用网格、环境描述构造函数 | 减少加字段时只改一条路径的风险，避免为统一接口多复制材质数组 | 相同最终世界经全量或增量得到相同的代理和包围盒 |
| 低风险去重复 | [启动与切图](../../engine/runtime/application/application.rs#L300)共用输入、DPI、UI 初始化。抽出 [session.rs](../../engine/runtime/gameplay/session.rs#L292) 重复的回调上下文构造 | 缩短流程函数，保留初次启动与异步切图的时机差异 | 脚本异常、停止、立即切图、延迟切图和 UI 就绪顺序保持一致 |
| 明确兼容要求后 | 清理 `ecs_deprecated`，或先改为兼容特性 | 删除该文件最多移走 334 行，其中 63 行是测试。仍有公开接口，外部使用者要核查 | 迁移仍有价值的 3 个旧测试，确认没有外部调用，并通过运行时和编辑器测试 |
| 有性能数据再做 | 复用查询状态，缓存动画目标，控制同值写入和临时分配 | 可降低 CPU 和分配成本，但会引入缓存失效责任 | 对比相同场景下静止、少量运动、大量运动三类帧的 CPU 时间、分配和结果一致性 |
| 单独决策 | 把本地依赖换成外部包或调整托管位置 | 可以改变仓库显示的源码量，不能据此认定包体更小或帧率提升。先比对本地裁剪、依赖、离线构建及平台兼容性 | 四端构建、测试、编译耗时和产物实测都满足目标 |

### 哪些地方值得测，哪些不用急着改

- [脚本查名字](../../engine/runtime/gameplay/api.rs#L157)遍历匹配项，每次[脚本到宿主](../../engine/gameplay/lib.rs#L137)还会编码和解码调用数据。少量对象继续用简单写法。大量同类对象优先在 Rust 做一次查询批处理，缓存编号时要能处理换图和销毁。
- [动画查目标](../../engine/runtime/scene/animation.rs#L67)可能每条轨道都搜索子树。若有 T 条轨道、N 个候选节点，最坏会访问约 T × N 个节点。缓存后必须处理改名、换父、销毁和换片段。
- [层级传播](../../engine/runtime/scene/hierarchy.rs#L8)会遍历可达节点并临时收集子节点，静止时省下的是矩阵重算和写入。[渲染同步](../../engine/runtime/render/sync.rs#L158)会扫描多类组件。先测 `Game::WorldUpdate`、`Game::SceneSync`、`Render::ApplySceneDelta` 和 `Render::CullingAndCollect`，不要直接另建一套全局脏标记。
- [UI 布局](../../engine/runtime/ui/layout.rs#L119)每次收集活跃节点，预布局服务于命中，第二次布局反映本帧脚本和控件修改。若想省掉第二遍，先证明本帧没有影响尺寸、可见性、滚动或层级的修改。拆分大测试文件可以减少翻阅成本，项目总行数不会因此减少。

**建议保留的边界**包括同世界中的 UI 和 3D、编辑与 Play 实例隔离、跨图会话、场景和渲染端分离、版本化资产句柄。仅为减少仓库行数恢复旧 SparseSet，需要重新承担资源、组合查询、命令、关系和变更语义的实现与验证。现有证据不足以支持这项重写。

## 5. 验证与复算

本次在仓库根目录运行以下命令。运行时库 180 项通过，独立玩法库没有单独的库测试，大学书房集成测试 2 项通过，编辑器筛选的 Play 隔离测试 1 项通过。合计 183 项，包含非 ECS 测试。第 2、3 节的临时实验另计。它们不代表完整平台验证或性能基准。

```powershell
cargo test --offline --locked -p falx-runtime -p falx-gameplay --lib
cargo test --offline --locked -p falx-build --test college_roam
cargo test --offline --locked -p falx-editor --lib editor_startup_scene_gameplay_edit_and_world_play_isolation
```

### 如何复现换挂问题

下面的函数使用 `falx_runtime` 的公开接口。运行时先把旧状态同步一次，这一步很重要。如果直接用初始 Tick 计算，所有本地坐标都像刚刚写过，会掩盖这个边界。

```rust
use falx_runtime::{
    foundation::{Transform, WorldId},
    render::extract_world_delta,
    scene::{AssetStore, LocalTransform, World, WorldTransform},
};

fn inspect_reparent() {
    let store = AssetStore::default();
    let mut w = World::new(WorldId(1));
    let at = |x| LocalTransform(Transform {
        translation: [x, 0.0, 0.0],
        ..Default::default()
    });
    let a = w.ecs.spawn(at(10.0)).id();
    let b = w.ecs.spawn(at(20.0)).id();
    let child = w.ecs.spawn(at(1.0)).id();
    w.set_parent(child, a).unwrap();
    w.update(&store, 0.0);
    let _initial = extract_world_delta(&mut w, &store);
    w.set_parent(child, b).unwrap();
    w.update(&store, 0.0);
    let delta = extract_world_delta(&mut w, &store);
    let x = w.ecs.get::<WorldTransform>(child).unwrap().model.w_axis.x;
    println!("x={x}, changes={}", delta.transforms.len());
}
```

### 如何复算代码行数

在基线版本的干净工作区根目录，使用 Python 3 执行下列脚本。目录行输出文件数、物理行。`core` 和 `wide` 另列测试行、净行，随后打印 26 个文件的明细。测试区的识别针对本次核对过的文件结构，文件组织变化时需相应调整。

```python
from pathlib import Path
from subprocess import check_output
from collections import Counter
import re

paths = check_output(["git", "ls-files", "*.rs"]).decode().splitlines()
r = "engine/runtime/"
core = [r + f for f in ("ecs/ecs.rs", "scene/scene.rs", "scene/animation.rs",
                         "scene/hierarchy.rs", "render/sync.rs")]
extra = [r + f for f in ("scene/assets.rs", "application/application.rs",
                          "render/skinning.rs", "render/features/ui.rs")]
other = [p for p in paths if p.startswith((r+"input/", r+"ui/", r+"gameplay/", "engine/gameplay/"))]
wide = core + extra + other

def lines(p):
    return Path(p).read_text(encoding="utf8").splitlines()

def owned(p):
    raw = lines(p)
    body = []
    for i, s in enumerate(raw):
        if s == "#[cfg(test)]" and raw[i+1:i+2] == ["mod tests {"]:
            break
        body.append(s)
    if p == r+"render/features/ui.rs":
        start = body.index("#[test]")
        del body[start:body.index("}", start)+1]
    net = sum(bool(s.strip()) and not s.lstrip().startswith("//") for s in body)
    return len(raw), len(raw)-len(body), net

for prefix in (r, r+"ecs/", r+"ecs/bevy_", r+"ecs_deprecated/"):
    group = [p for p in paths if p.startswith(prefix)]
    print(prefix, len(group), sum(len(lines(p)) for p in group))

for label, group in [("core",core), ("wide",wide)]:
    assert len(set(group)) == len(group)
    print(label, len(group), *map(sum, zip(*(owned(p) for p in group))))
for p in sorted(wide):
    print(p, *owned(p))
abi = Path("engine/gameplay/abi.rs").read_text(encoding="utf8")
print(Counter(re.findall(r"^\s*(\w+Api) ", abi, re.M)))
```
