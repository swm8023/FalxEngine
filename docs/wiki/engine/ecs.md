> 摘要：从 Arena 小球和按钮入手，解释 Falx 的 ECS 数据、场景加载、帧顺序、Volume 参数绑定、渲染增量、Rust 操作，以及如何用 ECS Monitor 查看存储和系统耗时。

# Falx ECS 入门与实现指南

打开 本机工程 `examples/gameplay-ui-demo/assets/scenes/arena.scene.toml` 会看到一个叫 `OrbitOrb` 的小球。文件写的是它的初始位置，运行时它会绕圈。**谁保存位置，谁修改位置，谁把结果画出来？** 理解这三个问题，就能读懂 Falx 的主流程。

第一次读可以先看第 1 至 5 节。写玩法看第 6 节，接入 Rust 系统看第 7 节，排查问题看第 9 节。底层实现和阅读路径在第 8、10 节。配套的 [代码规模与简化评估](../../design/2026-12-23-ecs-review.md)记录了 Arena 连续五帧的数据和几个容易复现的问题。

## 1. 从一颗球认识 ECS

ECS 是 Entity、Component、System 的缩写。把场景想成几张有关联的表。每个物体有一个编号，各列记录数据，处理程序选出符合条件的行并更新它们。下面是便于理解的合并视图。真实存储会按组件组合拆表。

| 示例对象 | 名字 | 局部位置 | 网格与材质 | 灯光 | 界面按钮 |
| --- | --- | --- | --- | --- | --- |
| 小球 | OrbitOrb | [2.4, 1.4, 0] | 有 | 无 | 无 |
| 太阳 | Sun Light | [0, 7, 0] | 无 | 强度 3.5 | 无 |
| 加分按钮 | 用 UiId 标识 | 用布局定位 | 无 | 无 | btn_pulse |

- **实体 Entity** 是运行时编号。拿着编号才知道要改哪颗球。单独创建一个编号，屏幕上不会出现东西。
- **组件 Component** 是挂在编号上的一种数据。`Pose` 存位置、旋转和缩放，`MeshRenderer` 说明画哪个模型、用哪些材质。同一实体每种组件至多一份，行为组件内部可以存放多个独立实例。
- **系统 System** 在 Schedule 中处理实体或资源。应用的帧系统负责执行次序，场景可以注册针对自己实体的查询系统。宿主通过有类型的命令提交编辑和异步结果，玩法回调由 `GameUpdateSystem` 驱动。
- **查询 Query** 描述“我要哪些数据”。要求同时具备位置和网格，就能选中小球，同时跳过太阳和按钮。
- **资源 Resource** 放一整个世界共用的数据。同一世界同一资源类型至多一份，比如本帧按下的键保存在 `InputState`，用不着给每个物体复制一份。
- **世界 World** 划定一组实体、组件和资源的范围。编辑器里播放时修改的小球和正在编辑的小球分属不同世界。

小球的运动来自 本机工程 `examples/gameplay-ui-demo/gameplay/arena_mode.rs` 的 `on_update`。行为按名字查找实体，再用 `ctx.world.ecs.get_mut::<Pose>(entity)` 修改局部坐标。层级传播得到世界矩阵后，渲染器才知道该把小球画在哪里。

## 2. 一张图看懂谁拥有谁

```text
Application                           整个应用
├─ driver              Schedule       应用帧调度和按类型复用的命令调度
├─ assets              AssetStore     模型、动画、UI、行为等共享资产
├─ worlds[WorldId]     scene::World   每个槽位的场景
│  ├─ ecs              EcsWorld       3D 实体、UI 实体、玩法数据和世界资源
│  ├─ systems          Schedule       当前场景的扩展系统
│  ├─ views            GameView[]     视口、相机名单和主相机
│  ├─ source_id_to_entity             资源文件编号 → 当前实体
│  └─ instance_id / last_sync_tick / needs_full_sync
├─ play_session        PlaySession    可选，持有玩法宿主、跨图状态和切图请求
├─ render_scenes[id]   RenderScene    渲染端保留的矩阵、网格、灯光、环境
└─ pipelines / targets                用哪条渲染管线，画到哪个目标
```

[Application](../../../engine/runtime/application/application.rs) 管理多个 [scene::World](../../../engine/runtime/scene/scene.rs)。最外层的 `World` 是 Falx 的场景对象。它的 `ecs` 字段才是 [Bevy World](../../../engine/runtime/ecs/world/mod.rs#L98)，工程里叫 `EcsWorld`。`RenderScene` 保存绘制所需的副本，玩法只改场景一侧。UI 和 3D 共用实体容器，使用各自的布局与绘制路径。

这里有两种中文都叫“资源”的东西。`InputState` 属于 ECS 的单例资源，按类型拿。模型和贴图属于资产，按 `AssetUid` 或 `AssetHandle<T>` 拿，多个世界可以共用同一份内容。`GameInstance` 则由会话持有，生命周期更长。

### 这些编号不能混用

| 名称 | 用途 | 多久有效 |
| --- | --- | --- |
| `WorldId` | Falx 的逻辑槽位。编辑器 1 是主场景，2 是模型预览，3 是材质预览，4 是 Play | 槽位可以装入新场景。独立播放器默认用 1 |
| `WorldInstanceId` | 一次新建的场景实例，由原子计数器分配 | 同槽位重载也会变化。适合检查缓存归属 |
| `PersistentId` | [源文件记录](../../../engine/runtime/fileloader/ecs_asset.rs)中的正整数 `id`，如小球为 5 | 结合放置路径解释。`resolve_instance_path` 可找已挂载的对象，同一 Level 的多次放置各有独立的 Entity |
| `Entity` | 当前 ECS 世界中的索引和代数。代数用于区分同一位置前后两任实体 | 销毁后失效。不同世界可能产生完全相同的编号 |
| `EntityHandle` | [来源世界的实例号和 Entity](../../../engine/runtime/scene/scene.rs) | 由来源 `World::entity_handle` 创建。用 `World::resolve_entity` 解析时，世界不匹配或实体已销毁都会返回 `None` |
| `ctx.owner` | 本次行为挂载到的 `Option<Entity>` | [绑定解析](../../../engine/runtime/gameplay/api.rs)使用当前 World，销毁实体或换图后须重新查找 |
| `UiId` | 例如 `btn_pulse`，经 `UiIdIndex` 查找控件 | 在对应的挂载实例内有效。两个实例可使用相同的控件名 |
| `AssetUid` 和 `AssetHandle<T>` | 前者标识资产，后者带类型、槽号和 UID | 持久引用用 UID。槽号由相应的 `AssetStore` 解释 |
| `MeshHandle` | [共享模型描述符](../../../engine/runtime/scene/mesh_descriptors.rs)的槽号和代际 | 只在注册它的 World 和该代际有效。不能把文件内的模型序号、几何 UID 或另一个世界的句柄填到这里 |

跨帧使用实体时，在来源世界调用 `world.entity_handle(entity)` 保存句柄。需要读写组件时，先在目标世界调用 `world.resolve_entity(handle)`。裸 `Entity` 只带索引和代数，两个世界的值可以恰好相同。跨图可保存分数、任务标识等业务值，进入新图后重新查找实体。

参见[槽位定义](../../../engine/editor/web/editor_web.rs)、[实例号与扩展方法](../../../engine/runtime/ecs/ecs.rs)、[实体编码](../../../engine/runtime/ecs/entity/mod.rs#L560)和[行为绑定](../../../engine/runtime/gameplay/api.rs)。

## 3. 从场景文件到第一帧

1. [falx.ecs](../../../engine/runtime/fileloader/ecs_asset.rs) 的场景源文件使用版本 2，UI 文件使用版本 1。实体用 `id` 保存身份，`components` 保存独立版本的组件。场景节点有 `falx.transform`，控件用 `falx.layout`。加载时检查 ID、引用、组件版本和父子关系。Play 和发布构建剔除 `falx.editor_only` 子树并检查剩余引用。单份场景资产的实体校验上限是 65,536，单份 [UI 布局资产](../../../engine/runtime/fileloader/ui_asset.rs)的节点上限是 8,192。
2. Edit、Play 和 Release 共用 [v8 地图入口与 Cell](../../../engine/runtime/fileloader/world_format/cell_codec.rs)。[World::from_column_map](../../../engine/runtime/scene/streaming/cell_install.rs) 从常驻 Cell 0 创建世界和视图。未分区地图的实体都在这里。其他 Cell 按需整批挂卸。每次放置都有独立的源 ID 到 Entity 的映射。程序生成的场景和预览还可以用 `World::from_scene_asset`。
3. `falx.hierarchy` 记录父节点的持久 ID 和同级顺序 `order`。Cook 可以重排批次。挂载时先为各批创建 Entity，再将文件内的父引用解析到本次放置，按父节点和顺序[一次连接](../../../engine/runtime/scene/hierarchy.rs)。文件中子在父前也能正确挂接。运行时沿 `Parent` 和 `Children` 查询，未挂载的兄弟只在源层级中占位置。
4. 收集相机，优先选择标为主相机的相机，未指定时取第一台，没有相机时补建 `MainCamera`。自动补建的相机不对应源 ID。创建视图，传播一次世界矩阵，校验视口、相机归属和投影。
5. Play 模式安装输入与 UI 资源。[PlaySession](../../../engine/runtime/gameplay/session.rs) 从 `falx.ui_document` 创建 UI 实例，并按实体和挂载顺序调度 `falx.behaviors` 中启用的行为。一个实体可以多次挂载同一行为。每次挂载有独立的参数、状态和生命周期。

| 组件 | 数据内容与常见用途 |
| --- | --- |
| `Name`、`Visibility` | 查询用名字、当前网格可见性。名字不保证唯一 |
| `Pose`、`WorldTransform` | 前者是可写的局部平移、旋转和缩放，36 B。后者是派生的世界仿射变换，48 B。需要四阶矩阵时调用 `matrix()` |
| `ChildOf`、`Children` | 从子到父和从父到子。场景模块把 `ChildOf` 也导出为 `Parent` |
| `MeshRenderer` | 16 B，保存模型句柄、命名槽覆盖索引、阴影开关和渲染层掩码 |
| `Lightmap`、`PlanarReflection` | 光照贴图与平面反射各自可选。脚本可以单独查询、增删或替换 |
| `RenderCustomData` | 独立可选 32 B 固定列（`falx.render_custom_data`，`[[f32; 4]; 2]`），未挂载实体 0 字节开销。直接写入 `Object.custom_data` 而不破坏连续 Draw GPU 实例合批；编辑器按 Shader `@custom_data` 渲染中文控件，与玩法 `set_entity_custom_data` 共用同一组件 |
| `PostProcessStack` | 独立可选相机/视图组件（`falx.post_process_stack`），按序挂载自定义 `eval_post` 后处理材质条目（`{ material, weight, enabled }`），与 Volume `custom_post` 合并求值 |
| `StreamingActivity` | 有流送条件时用 1 B 合并关卡、源域和数据层的阻塞位。普通实体无需额外标记 |
| `WorldBounds` | 选档使用的世界球，中心和半径共 16 B。`FixedBounds` 指定固定球。分区用的 AABB 独立保留 |
| `Lod` | 规则槽和代际、范围和距离倍率。单档且没有范围和分组的模型跳过选档 |
| `LodState` | 当前、目标和预取档位，区间上下界，以及可见性、请求策略和范围判定标志 |
| `HlodMember`、`HlodProxy` | 各持有一个组号。中间层代理可以同时属于父组并代表子组 |
| `LodLeases` | 绑定系统持有的分档资源租约和向组报告的就绪状态 |
| `MeshBinding` | 当前提交的几何、按绘制顺序解析的材质及相关绑定。等待首个可用档位时可以为空 |
| `Light`、`Environment` | 光源参数、环境贴图、天空与环境强度、环境色、反射探针 |
| `Camera` | 观察点、目标、视野、近远裁剪面、曝光、管线和目标 |
| `TransformAnimator`、`SkinPose` | 前者驱动节点变换轨道，后者提供骨骼蒙皮矩阵。它们走不同路径 |
| `GameplayTags`、`GameplayProps` | 运行时标签集合和键值属性。可保存布尔、整数、浮点、字符串与三维向量 |

### 一个模型在磁盘和内存里分别有什么

`falx.mesh_renderer` 在文件中用 `mesh` 指向逻辑模型，用 `material_overrides` 记录按槽名设置的实例覆盖。模型的[源定义](../../../engine/tools/resource-build/mesh_source.rs)在 `assets/meshes/<uid>.mesh.toml`，集中保存默认规则、包围盒、共享材质槽，以及每档的几何和槽位映射。场景只保存实例设置。场景加载会拒绝旧版组件的按位置材质数组、内联几何和逐档几何数组。

[解析模型列](../../../engine/runtime/scene/components/columns/models.rs)时把 Cell 内的模型序号映射到当前世界的 `MeshHandle`。`MeshDescriptors` 对相同版本、相同平台的同一模型共享定义，对相同的覆盖列表也只存一份。`MeshRenderer` 占 16 字节，包括 8 字节的模型句柄、4 字节的覆盖列表索引与阴影标记、4 字节的渲染层掩码。这个数字不含可选组件、共享表和资产载荷。`MeshRendererSpec` 是序列化字段，读取它不会在 Entity 上多建一列。

例如同一座塔的 LOD0 使用墙、窗、墙三个绘制范围，LOD1 使用窗、墙两个。给“墙”设置一次金色覆盖，两档的墙面都会更新。再给 LOD1 的“窗”指定磨砂材质，LOD0 的窗保留原值。实例换档时只改变需要的几何和材质，逻辑模型 UID 保持不变。`MeshRenderer::project(&descriptors)` 读回持久字段，`MeshRenderer::projection` 提供显示用的只读 UID 投影。访问已加载的几何时使用 `AssetStore::get_mesh_by_uid`，或先在目标 `AssetStore` 中取得本地句柄。

### 位置如何传给孩子

假设父节点在 x=10，孩子在父节点右边 1 个单位，且两者都没有旋转、缩放。世界坐标就是 11。把父节点移动到 20，孩子局部坐标仍为 1，世界坐标变成 21。有旋转或缩放时要用矩阵相乘。

[层级传播](../../../engine/runtime/scene/hierarchy.rs)从有 `Pose` 且无 `Parent` 的根出发，沿子树计算 `父世界变换 × 本地变换`。`WorldTransform.model` 的 12 个浮点数保留非均匀缩放和层级组合产生的剪切。[渲染同步](../../../engine/runtime/render/sync.rs)在绘制需要时由线性部分求法线矩阵并缓存。

[`Pose`](../../../engine/runtime/scene/components/core.rs) 的旋转用弧度，绕固定 X、Y、Z 轴按顺序应用。90° 约为 1.5708。变换校验要求分量有限且绝对值不超过 100,000，每轴缩放绝对值大于 0.0001。数学接口的 [`Transform`](../../../engine/runtime/foundation/math.rs) 是同一类型的别名。行为直接写字段时没有自动执行这套完整校验。

在玩法回调或世界命令内调用 `world.set_parent(child, new_parent)?` 后，层级传播会重新计算该子树。父子两端原来都静止也会刷新。新挂载 Cell 只补算新文件的根和后代，使同帧 LOD 判断读到正确位置。

帧内的 [`propagate_dirty_transforms`](../../../engine/runtime/scene/hierarchy.rs) 先检查有子节点的实体及解除父子关系的事件。只有叶节点变化时，系统按组件存储顺序直接更新叶节点，相邻兄弟共用刚读取的父矩阵。有变化的父节点时，系统沿祖先链排除已被上级覆盖的变化项，再遍历受影响的子树。纯平移只改世界变换的平移列，渲染端可以复用法线。重复写入相同局部位置时，若最终矩阵没变，`WorldTransform` 的变更标记也保持不变。

换挂保留原来的局部坐标。若目标是保持世界位置不变，还要用新父矩阵的逆来求新的局部变换。普通 3D 层级的每一层都应有 `Pose`，访问到缺失它的节点时递归会停止。编辑时移动的分支进入游离状态，保存确认后更新所属 Cell。

## 4. 一帧的先后顺序

一帧推进一次状态，再准备绘制。每秒 60 帧时 `dt` 约为 0.0167 秒。[Application::game 和 render](../../../engine/runtime/application/application.rs) 由 `frame` 串联。[应用调度](../../../engine/runtime/application/systems.rs)负责选世界、切图和跨世界交接。[世界调度](../../../engine/runtime/application/world_frame.rs)直接访问当前场景的 ECS。

| 顺序 | Play 世界执行的工作 | 为什么排在这里 |
| --- | --- | --- |
| 1 | 检查此前等候的切图请求，更新 `InputState`，清理上一帧的瞬时按键并应用新输入 | 区分一直按住、本帧按下和本帧松开 |
| 2 | 合并流送活动条件，资产就绪时挂初始 UI，预布局，计算层叠顺序、命中、焦点和控件事件 | 先知道按钮在哪，才能判断指针是否点中了它 |
| 3 | 首次就绪时 `on_start`，逐条 `on_ui_event`，最后 `on_update(ctx, dt)` | 行为能读到刚变化的控件和输入捕获标记 |
| 4 | 成功的回调返回后处理延迟命令。目标场景已就绪时可在本帧切图 | 切图或停止请求可能提前结束本轮回调。旧世界不会在回调中途被替换 |
| 5 | 发布活动状态，推进世界时钟，绑定和采样变换动画，运行扩展、角色动画和挂点系统，传播变换并校验世界 | 动画与扩展写入的局部姿态本帧传给子树 |
| 6 | 开始流送，更新源域，依次评估、提交 Level 和 Cell，再合并活动条件 | 选择与挂卸共用来源快照和本世界的预算 |
| 7 | 按需挂载页面并更新 UI，提取 `UiDrawList`，采样新流入的动画，收集绑定变化、单次发布 [Volume](volume-and-binding.md) 并增量传播派生姿态 | 按视口和实体单次求值并原地更新 `Resolved<T>`，随后仅对 `Resolved<Pose>` 变更或移除的子树传播世界变换，让 LOD 和渲染读取本帧结果 |
| 8 | `apply_lod_rules` → `select_lod` → `mesh_demand` → `material_demand` → `commit_bindings` → `lightmap_demand`，提交骨骼调色板，各用途的需求系统与 `reconcile` 更新持有者，`end_streaming_frame` 释放快照 | 需求变化时先持有新资源，满足条件后提交表现 |
| 9 | `extract_world_delta` 提取增量与相机，最后一个世界之后 `pump_evictions` 统一回收 | 先汇总所有世界的持有者，渲染端按快照绘制 |

只推进模拟时调用 `Application::simulate(dt)`。它复用上述调度并推进帧号，保留 UI 布局和交互、流送、绑定与回收，跳过第 7 步的绘制列表和第 9 步的绘制数据提取。宿主仍需处理资源完成和驻留回执。恢复 `frame` 时首帧全量同步，清除暂停绘制期间消失的对象。参见[纯 ECS 漫游](profiler.md#百万建筑和分层-hlod)。

设置了 `active_world` 时，普通世界循环跳过其他槽位。没有指定活动槽位时会遍历所有世界。场景预览不执行玩法行为。单击 UI 资产会在独立的只读预览 World 中运行布局和绘制，既不运行行为也不处理游戏输入。

**谁最后写入，谁的值生效。** [动画采样](../../../engine/runtime/scene/animation.rs#L8)在玩法行为之后，能覆盖行为刚写的同一位置或旋转。轨道支持平移、欧拉角、四元数和缩放。时间按 `dt × speed` 推进，循环时回绕，非循环到达边界时停止。查找会在自身和子树内按名字匹配，路径取末段，ASCII 忽略大小写，未命中回退到动画根。重名或拼错可能动错对象。可让行为控制父节点、动画控制子节点。

**暂停仍有更新工作。** 暂停或玩法故障时跳过交互处理和玩法回调，3D 更新收到的 `dt` 为 0。播放中的动画仍可能按当前时间采样，`Schedule` 仍会运行。自行注册的系统需要自己处理暂停、时间和运行条件。

### 一帧中各个 System 的工作

下表按调度顺序列出会访问的主要组件与资源。同一行中的系统按名称顺序执行，需求收集组可以独立运行。系统是否执行、查询匹配多少实体、实际改了多少实体需要分开看。

| System | 输入和过滤条件 | 输出与可以跳过的工作 |
| --- | --- | --- |
| `begin_frame` | 帧号，第一个世界 | 设置驻留帧号，清空 UI 提交队列 |
| `resume_scene_switch` | Play 的待切场景和就绪状态 | 继续未完成的切图，随后选择要推进的世界 |
| `begin_input` | 窗口、输入事件、会话状态 | 更新 `InputState`、视口和窗口，暂停时清理事件 |
| `StreamingActivitySystem` | 改变的 `LevelActivity`、`SourceActivity`、数据层成员和层开关 | 在 Play 输入之后、场景模拟之前和 Cell 提交后合并阻塞位。结果相同则跳过写入 |
| `advance_environment` | World 的模拟步长、时钟和预览命令 | 每个 World 推进一次。各视图共享时刻和天气权重 |
| `reconcile_ui`、`pre_layout` | Play 的 UI 文档、资源和视口 | 先挂载已就绪界面，再算出交互所需的布局 |
| `process_ui_interaction`、`GameUpdateSystem` | 运行中的会话，命中结果、输入和行为 | 产生控件事件，驱动玩法，提交命令。暂停时跳过 |
| `apply_scene_switch` | 回调返回后的切图请求 | 切换或等待，避免回调中途换世界 |
| `preview_viewport` | 编辑器预览目标 | 提供工作区视口，跳过 Play 输入和玩法回调 |
| `bind_clips` | `TransformAnimator`、`BoundClip`、活动状态和片段版本 | 只在绑定变化时增删或替换片段 |
| `step_animations` | 动画器和已绑定片段，通过名称、子节点定位轨道 | 推进播放时间，写目标的 `Pose` |
| `scene_extensions` | 当前世界另行注册的系统 | 在层级传播前执行。城市测试在这里运动车辆 |
| `bind_characters`、`step_characters`、`attach_sockets` | 活动角色、动画图、姿态与挂点 | 更新角色播放、根运动和子物体的局部变换 |
| `propagate_dirty_transforms` | 局部变换或父关系变化、缺少世界矩阵、解除父子关系 | 单独处理叶子，父级移动时更新后代的 `WorldTransform`。静止子树仍有变化检测成本 |
| `validate_world` | 当前世界及其视图 | 失败时中止后续布局和流送 |
| `begin_streaming_frame`、`step_domains` | 相机、独立来源、编辑域及数据层 | 共享本帧来源快照，更新源文件中实体活动状态。没有域成员时提前返回 |
| `evaluate_levels`、`commit_levels` | Level 引用、距离、加载模式、手动持有、成品版本和锚点变换 | 先求出意图，再挂卸和更新状态。稳定放置复用组边界，仍检查失败和请求变化 |
| `evaluate_cells`、`commit_cells` | 空间索引、来源、层、固定需求、HLOD 和等待队列 | 选择候选，按预算整批挂载文件，撤回持有和卸载。相机静止时仍可收到文件 |
| `collect_changes`、`publish_volumes`、`propagate_resolved_poses` | 已挂载的 Volume、Listener、绑定、当前姿态和 Profile 资产 | 脏驱动跳过静止帧，按需更新采样缓存并通过 `TargetRegistry` 原地更新 `Resolved<T>`，最后仅对 `Resolved<Pose>` 变化或移除的子树传播世界变换 |
| `reconcile_ui`、`update_ui_layout`、`extract_ui_draw_list` | 已提交的页面和视口 | 页面变化时重新协调，按新状态布局。纯模拟跳过绘制列表 |
| `bind_clips::<true>`、`step_streamed` | 本轮新流入且已绑定的轨道 | 初始化新实体的变换动画 |
| `apply_lod_rules` | 模型挂载、规则变更、实体移除和规则持有回执 | 按受影响的成员更新 `Lod`，回收无引用的规则槽 |
| `update_world_bounds` | 已移动或刚挂载的选档实体，排除 `FixedBounds` | 用世界仿射变换更新模型包围球的中心和半径 |
| `prepare_lod` | 渲染层、可见性、活动状态、资源通知、分组变更与流送来源 | 更新请求条件与组成员索引，记录需要重查的实例 |
| `select_lod` | `WorldBounds`、`Lod`、`LodState` 和可选组号 | 计算目标档与预取档。命中有效距离区间时跳过读表 |
| `queue_lod_demand` | 选档结果、组切换需求和已有绑定 | 合并目标档、相邻预取档与组入口档，给出优先级 |
| `mesh_demand` | 选档结果、`MeshRenderer` 和共享模型描述符 | 按实际目标和预取档取得几何 UID。没有 `Lod` 的固定模型只需解析单档 |
| `material_demand` | 变化的需求、槽覆盖、成品版本、旧绑定和租约 | 解析实际槽位并协调租约，保留尚在显示的旧资源 |
| `commit_bindings` | 最终 HLOD 切分、候选档和就绪回执 | 提交完整的 `MeshBinding`，只有显示内容变化才写入 |
| `lightmap_demand` | 活动模型的 `Lightmap` 与贴图就绪状态 | 协调光照贴图的独立租约 |
| `commit_palettes` | 当前已绑定的蒙皮模型和骨骼姿态 | 将当前姿态交给匹配的蒙皮部件 |
| `hard_demand`、`environment_demand` | `RequiredAssets` 与活动的 `Environment` | 分别收集明确要求的资源和环境贴图 |
| `animation_demand`、`play_demand`、`behavior_demand` | 变换与角色动画器、玩法请求、页面和活动行为 | 申请片段或动画图的依赖、玩法资源与脚本，采样系统只消费已绑定数据 |
| `ui_demand` | 布局结果、图片和文字组件 | 按实际使用更新图片、字体需求 |
| `geometry_progress`、`reconcile` | 网格租约变化、卸载记录和上述各类请求 | 更新唯一目标集，无法确认增量时重数。统一协调非几何租约 |
| `end_streaming_frame`、`extract_world_delta` | 帧内来源和已提交的世界状态 | 结束流送快照，启用提取时才生成绘制增量 |
| `pump_evictions` | 最后一个世界结束，检查全局持有、宽限期、内存预算 | 选择闲置资源，移除成品并向宿主提交回收请求 |

`apply_deferred` 是命令生效的同步点。添加组件可能让实体迁到另一张表，成本可能出现在同步点。父调度的耗时包含子系统，不能与子系统耗时相加。没有动画器或 UI 的漫游不能代表大量角色和复杂界面的成本。

## 5. 从组件变化到画面

普通 `MeshRenderer` 和运行时 [InstancedMeshRenderer](../../../engine/runtime/scene/instanced.rs) 共用渲染同步。批量接口的 `add` 返回带代际的子实体，`set_transforms`、`set_visible` 和 `remove` 核对所有者。各实例可独立移动、显隐和切档。静态分段复用流送 Cell 的成员关系，移动对象绕过静态 Cell 筛选。详见[从模型到视图](gpu-driven-rendering.md#从模型到视图)。

### 两组增量各装什么

`SceneDelta` 是发给渲染端的一次更新。可以把它理解为两张变更清单。第一帧或 `needs_full_sync` 为真时带 `reset`，渲染端先清空旧记录。后续由 [extract_world_delta](../../../engine/runtime/render/sync.rs#L94) 收集相对于上次提取的变化。

| 操作 | `transforms` 矩阵清单 | `render_states` 状态清单 | 其他路径 |
| --- | --- | --- | --- |
| 移动一颗已有网格的小球 | 小球的世界变换 | 空 | 有子节点时可以连带更新后代 |
| 换材质句柄、切阴影开关、隐藏网格 | 无须改矩阵 | `UpsertMesh` | 同一网格的多项变化会合并 |
| 改骨骼矩阵或移除 `SkinPose` | 无须改物体矩阵 | 有网格时重新提交网格状态 | 蒙皮数据随描述传递 |
| 改灯光强度、环境亮度 | 无须改矩阵 | `UpsertLight` 或 `UpsertEnvironment` | 灯光位置由变换清单更新 |
| 移除网格、灯光或环境组件 | 没有专门删除矩阵的条目 | 对应的 `Remove...` | 移除组件后实体可以继续存在 |
| 换同一材质 UID 的内容 | 空 | 空 | `AssetStore` 版本和 GPU 缓存处理 |
| 改相机观察点或 UI 文字 | 单独改这两项时为空 | 空 | `RenderCamera` 或 `UiPass` |

`Upsert` 的意思是已有记录就替换，没有就新增。`Visibility` 的变化或移除会触发网格重提取。**隐藏父网格不会自动隐藏孩子，也不会关掉灯光。** 渲染端对缺少 `Visibility` 的网格按可见处理。要隐藏，显式设置 `Visibility(false)`。

### 引擎如何知道哪些数据变了

1. Bevy 用 [Tick](../../../engine/runtime/ecs/change_detection/tick.rs#L55) 记录组件新增、最近写入的先后。它不是秒数，也不要求每帧只加一。Falx 通过 `Ref<T>.last_changed().is_newer_than(last_sync_tick, this_run)` 比较，避免直接用整数大小处理回绕。
2. 移除之后已经查不到组件，因此另外读 `world.ecs.removed::<T>()`。对网格、蒙皮、可见性等变化，用集合去重后组装当前网格描述。
3. [提取末尾](../../../engine/runtime/render/sync.rs#L263)记录新的 `last_sync_tick`，调用 `clear_trackers()` 推进变更跟踪并轮换移除记录。不要在业务逻辑里提前清理，也不要为了调试再提取一遍。拿到增量后要交给渲染端，丢掉一帧增量可能使两侧状态不一致。
4. [RenderScene::apply_delta](../../../engine/runtime/render/sync.rs#L404) 先更新矩阵，再增删网格、灯光和环境。网格用连续数组保存，以实体查槽位。删除时把末尾项挪来填洞并修正索引，因此不能长期缓存数组下标。

`get_mut` 产生的是可跟踪的可变访问。仅取得它与真正进行可变解引用有区别。即使最终值相同，直接写入也可能标记变化。可比较的组件可以引入 `DetectChangesMut`，使用 `set_if_neq`。只读时优先用 `get`。

**增量传输仍有遍历成本。** 传播会走访层级，提取会遍历各类匹配组件再看 Tick。[绘制快照](../../../engine/runtime/render/sync.rs#L375)在静止帧可以共享同一份 `Arc`，一旦可绘制对象变化，重建时会重新遍历网格。空的两张清单也不代表没有相机、UI 或绘制工作。

### 换材质、修改材质与逐实体参数覆写

给球从红材质换到蓝材质时，编辑器更新实体的命名槽覆盖，玩法也可用 `InstanceMaterialOverrides` 临时指定。`material_demand` 解析当前档实际使用的槽并取得新资源，`commit_bindings` 在就绪后切换绑定，渲染提取再发出 `UpsertMesh`。如果仍引用红材质，只把红色调深，[AssetStore](../../../engine/runtime/scene/assets.rs)会原位更新对应槽位、递增版本，共享该句柄的物体都能读到新内容（编辑器嵌入修改共享材质时会弹出提示并支持一键派生稀疏子材质）。需要给单个实体做高频或轻量参数差异（如色偏、受击闪白、随机相移）时，优先给实体挂载 32 B 的 `RenderCustomData`（仅刷新对应 `Object.custom_data` 槽位，不新建材质、不破坏连续 Draw 合批）；需要运行时独立修改完整材质参数或贴图时使用 RAII 强校验 `DynamicMaterial`（`MaterialInstanceHandle`），对象释放时帧末同步自动回收 CPU 槽位与 GPU `MaterialHeap` 块。[缓存](../../../engine/runtime/render/resource/resource.rs)按版本更新，网格数据到达时还会更新世界空间包围盒。

## 6. 写玩法和 UI 时能做什么

Arena 场景把 `arena_hud.ui.toml` 挂在实体 #7 上，把 `arena_mode.rs` 挂在 Controller #8 上。实例的 `ui` 参数引用 #7 的 `falx.ui_document`。行为通过 `ctx.owner` 获取所属实体，通过 `ctx.properties` 读取参数。下面的函数可以替换控制器的 `on_ui_event`，演示一次点击如何更新分数和 HUD。

```rust
fn on_ui_event(&mut self, ctx: &mut GameplayContext<'_>, event: &UiEvent) -> Result<()> {
    if let UiEvent::Click { id, .. } = event
        && id == "btn_pulse"
    {
        let score = ctx.instance.get("score").and_then(V::as_int).unwrap_or(0) + 1;
        ctx.instance.set("score", V::Int(score));
        refresh(ctx);
    }
    Ok(())
}
```

`V` 是示例中 `GameplayValue` 的别名。`refresh` 读取 `GameInstance` 并同步文字和进度。切换场景后，分数在同一 Play 会话中保留。

### 行为接口速查

| 目的 | Rust 入口 |
| --- | --- |
| 查找实体 | `ctx.find_entity("Sun Light")`、`ctx.bound_entity("camera")` |
| 读写组件 | `ctx.world.ecs.get::<Light>(e)`、`ctx.world.ecs.get_mut::<Light>(e)` |
| 自定义组件与系统 | `#[derive(Component)]`、`ctx.world.ecs.spawn(...)`、`ctx.world.systems.add_systems(...)` |
| 当前 UI 实例 | `ctx.ui_entity(id)`、`ctx.set_text(id, text)`、`ctx.set_visible(id, visible)`、`ctx.set_progress(id, value)` |
| 查看输入 | `ctx.input()`，包括 `keyboard_captured_by_ui`、`pointer_captured_by_ui` 和 `touches` |
| 切换场景 | `ctx.load_scene(path)`，在回调结束后处理 |
| 输出日志 | `ctx.log(message)` |

[上下文](../../../engine/runtime/gameplay/session.rs)提供对真实 World 的可变借用。调用 [UI 和查找方法](../../../engine/runtime/gameplay/api.rs) 前，先结束其他对 World 的可变借用。项目代码和引擎共用组件、向量和 UI 类型。

### 按钮是怎样收到点击的

每帧预布局先计算控件区域，再按绘制顺序和焦点命中控件。按钮通常在有效松开时产生 `UiEvent::Click`，行为的 `on_ui_event` 使用事件的 `id` 判断目标。控件可以捕获鼠标和键盘，操作相机前需检查捕获标志。触点位置和 `UiComputedNode::rect()` 都使用逻辑像素。

## 7. 用 Rust 操作 ECS

以下两个例子可在依赖 `falx-runtime` 的 Rust 代码中使用。用 `falx_runtime::ecs::Component` 派生自定义组件即可。[派生宏](../../../engine/macros/bevy_macro_utils/src/bevy_manifest.rs)会找到运行时内置的 ECS 类型。`use` 是导入类型，`&` 表示只读借用，`&mut` 表示可写借用，`?` 把错误返回给调用者。

### 实体和组件的增删改查

```rust
fn basic_ops() -> falx_runtime::foundation::Result<()> {
    use falx_runtime::ecs::{EcsWorld, EcsWorldExt, Entity, With};
    use falx_runtime::scene::{Name, Visibility};
    let mut ecs = EcsWorld::new();
    let e = ecs.spawn(Name("Lamp".into())).id();
    ecs.try_insert_component(e, Visibility(true))?;
    let mut q = ecs.query_filtered::<(Entity, &Name), With<Visibility>>();
    assert_eq!(q.iter(&ecs).count(), 1);
    if let Some(mut v) = ecs.get_mut::<Visibility>(e) {
        v.0 = false;
    }
    assert!(!ecs.get::<Visibility>(e).unwrap().0);
    assert!(ecs.try_remove_component::<Visibility>(e));
    assert!(ecs.contains_entity(e));
    assert!(ecs.despawn(e));
    assert!(!ecs.contains_entity(e));
    Ok(())
}
```

`.id()` 取出实体编号，`.0` 访问只有一个数据字段的包装类型。示例中的 `unwrap` 只用于刚刚确认过的条件，业务里遇到可能被删除的实体，应使用 `if let Some(...)` 或返回错误。这个例子没有场景视图，不会画出灯。

| 任务 | Rust 接口与语义 |
| --- | --- |
| 创建 | `spawn_empty()` 在 Bevy 层只建空实体。`spawn((A, B))` 一次放入一组组件，称为 Bundle。同构批量可用 `spawn_batch` |
| 判断、读取 | `contains_entity`、`get_entity`、`get::<T>`。外部传入的编号优先走可失败的接口 |
| 添加或替换 | `try_insert_component(e, bundle)?`，同类型会覆盖。`get_mut::<T>` 只改已有组件 |
| 移除、销毁 | `try_remove_component::<T>(e)` 返回之前是否存在。`despawn(e)` 删除整个实体，默认父子关系会连同后代删除 |
| 选取 | `query::<(Entity, &Name, Option<&Light>)>()` 允许灯光缺失。`query_filtered` 配合 `With`、`Without`、`Or` 约束组合。`With<Visibility>` 只检查有没有组件，不看组件的布尔值 |
| 监控变化 | `Added<T>`、`Changed<T>`、`Ref<T>`、`RemovedComponents<T>`。新增也会满足 Changed。系统的比较区间和 Falx 渲染同步的比较区间可以不同 |
| 世界级数据 | `insert_resource`、`init_resource`、`get_resource`、`get_resource_mut`、`remove_resource`。系统参数可写成 `Res<T>`、`ResMut<T>` |
| 组织执行 | `world.systems.add_systems(...)` 注册，`.chain()` 或 `.before()`、`.after()` 声明顺序。系统内用 `Commands` 排队增删，等延迟命令应用后再依赖结果 |

不要一边遍历同一世界的查询结果，一边对世界随意增删组件。可先收集要处理的编号，结束借用后统一操作，或者在系统中排队。[动画更新](../../../engine/runtime/scene/animation.rs#L8)就是先收集播放器，再改目标。对同一组件发起重叠的读写查询时，要用明确互斥的过滤条件，或分步借用。

### 给带速度的对象加一个移动系统

```rust
use falx_runtime::{
    ecs::{Component, Query, Res, Resource},
    foundation::WorldId,
    application::{Application, WorldCommand},
    fileloader::cooked::SceneAsset,
    scene::{Pose, WorldTransform},
};

#[derive(Component)]
struct SpeedX(f32);

#[derive(Resource)]
struct StepSeconds(f32);

fn move_x(dt: Res<StepSeconds>, mut q: Query<(&SpeedX, &mut Pose)>) {
    for (speed, mut local) in &mut q {
        let dx = speed.0 * dt.0;
        if dx != 0.0 {
            local.translation[0] += dx;
        }
    }
}

struct InstallMovement;
impl WorldCommand for InstallMovement {
    type Reply = falx_runtime::ecs::Entity;

    fn apply(self, app: &mut Application) -> Self::Reply {
        let world = app.worlds.get_mut(&WorldId(1)).unwrap();
        world.ecs.insert_resource(StepSeconds(0.5));
        world.systems.add_systems(move_x);
        world.ecs.spawn((Pose::default(), SpeedX(3.0))).id()
    }
}

fn run_example() {
    let mut app = Application::default();
    app.load_scene_asset(&SceneAsset::default(), 640, 480).unwrap();
    let e = app.dispatch(InstallMovement);
    app.frame(0.5).unwrap();
    let world = &app.worlds[&WorldId(1)];
    assert_eq!(world.ecs.get::<WorldTransform>(e).unwrap().matrix().w_axis.x, 1.5);
}
```

`SpeedX` 只属于会动的实体。`StepSeconds` 为这个世界的所有运动实体共享。`move_x` 只拿到同时具备速度和局部变换的对象。调用 `run_example()` 后，3 × 0.5 = 1.5，断言读到的是层级传播后的世界坐标。要在画面里看到它，可以给现有网格实体加 `SpeedX`。

`StepSeconds` 是这个例子自定义的资源。`step_animations` 会把 `dt` 交给节点动画，**不会自动填充自定义系统的时间资源**。接入真实循环时要在调度前刷新时间，暂停时归零或设运行条件。系统按世界实例安装一次，切图后在新世界重新安装。

### 三种“稍后处理”要分清

- [Bevy Commands](../../../engine/runtime/ecs/system/commands/mod.rs#L40)用于系统里的结构修改。排队后不会立刻改变当前查询。
- [Bevy Messages](../../../engine/runtime/ecs/message/messages.rs#L17)是带读者游标的消息缓冲。自行接入时要初始化 `Messages<T>` 并安排每帧一次更新。库另有观察者、事件触发和组件生命周期钩子。Falx 没有装配完整 Bevy App 的自动维护流程。
- Falx 的 UI 事件和 `DeferredGameplayCmd` 由自己的帧循环传递。写行为时不需要创建 Bevy 消息读者。

## 8. 数据在内存里怎样组织

从 [ecs.rs](../../../engine/runtime/ecs/ecs.rs) 可以看到，Falx 将随仓库维护的 `bevy_ecs 0.20.1` 纯内核直接扁平化为 `engine/runtime/ecs/`（无 `bevy_ecs/` 二级嵌套，也无任何场景组件或序列化逻辑），重新导出常用类型，并补充 `WorldInstanceId`、`EcsWorldExt` 与 `monitor.rs`；整个纯 ECS 模块编入 [falx-runtime](../../../engine/runtime/Cargo.toml)，配套过程宏源码独立位于 `engine/macros/bevy_ecs_*`。变更检测、世界、存储和调度沿用 Bevy ECS 0.20.1 源码。[构建脚本](../../../engine/runtime/build.rs)保留原有条件编译选项。

查通用容器时看 [foundation/collections](../../../engine/runtime/foundation/collections/collections.rs)。例如组件注册表使用的 `TypeIdHashMap` 根据 Rust 类型查注册信息。查某个实体的组件时，才需要下面的实体位置和存储结构。

[查询访问冲突检查](../../../engine/runtime/ecs/query/access_iter.rs)在访问项上限超过 4 或上限未知时，用 [BloomFilter](../../../engine/runtime/foundation/collections/bloom_filter.rs) 初筛组件 ID。它把一个 ID 映射到 512 位中的两个位置。只要有一位没设过，就能排除重复。两位都设过时，可能只是其他 ID 占用了相同的位置，ECS 会再逐项核对读写是否冲突。

### 从 Entity 找到具体数据

1. **登记类型。** 世界内给组件类型分配 `ComponentId`。把若干组件一次插入时，Bundle 描述这组类型。实体带有索引和代数，世界维护它当前在哪个原型、表和行。
2. **按组合分组。** [Archetype](../../../engine/runtime/ecs/archetype.rs) 表示精确相同的一组组件类型。小球、地板和信标可以属于同一组，灯光属于另一组。给球加一个新类型 `SpeedX`，它就转入另一组。只改已有位置的数值不改变分组。
3. **按列存值。** [Table](../../../engine/runtime/ecs/storage/table/mod.rs) 是默认存储。同一张表里，一列存一类组件，同行对应同一实体。遍历位置时可连续读同一列。如果增删了表存储组件，可能需要搬行、填洞和更新位置记录。行号不稳定。
4. **可选稀疏存储。** [SparseSet](../../../engine/runtime/ecs/storage/sparse_set.rs) 通过稀疏索引定位紧凑数据，适合某些频繁增删的组件。只差稀疏组件的原型可以共用一张表。引擎自定义组件沿用默认表存储。
5. **查询匹配。** [QueryState](../../../engine/runtime/ecs/query/state.rs#L79) 记录匹配的表和原型。复用它可以省去反复构造查询状态的工作。`With` 等结构条件能排除整组实体，检查字段值或变化 Tick 通常还要看每个候选。查询顺序不应当作游戏逻辑的固定顺序。

写自定义组件时要注意，当前版本的 `Component` 要求 `Send + Sync + 'static`。通俗地说，组件要能安全地在线程间传递和共享，不能借用一个即将离开作用域的临时对象。通常用自有的 `String`、数值、集合或有效的资产句柄存数据。把每帧都要变化的生命值存成 `Health(f32)` 的字段，可避免为了变更一次数值反复拆装组件。

相同的道理也适用于资源。[该版本的 Resource](../../../engine/runtime/ecs/resource.rs#L86) 由专用实体和类型索引支持，从业务角度仍按每个世界一份使用。统计游戏对象时，按 `MeshRenderer`、`UiNode` 或自己的业务标记查询会比数 ECS 内部全部实体更准确。

### 应用调度与场景调度

[应用帧调度](../../../engine/runtime/application/systems.rs)持有跨世界状态。`play_systems` 只在当前 Play 世界运行。安全点处理切图后，`world_systems` 在目标场景中运行本帧系统。调度和查询状态跟随各自世界复用。切图销毁旧世界时，依赖实体编号的缓存随之释放。

启动、换相机、暂停、编辑和异步结果通过 `Application::dispatch` 进入按命令类型复用的同步 Schedule，返回处理结果。帧间命令不会额外推进玩法或动画。在系统内触发的嵌套命令属于当前执行过程。通用操作见 [commands.rs](../../../engine/runtime/application/commands.rs)，编辑器的流送控制见 [streaming_commands.rs](../../../engine/editor/service/streaming_commands.rs)。

[世界帧系统](../../../engine/runtime/application/world_frame.rs)默认单线程执行。原生端开启 `multi_threaded` 后，可在帧间命令中用 `World::set_parallel_frame_systems(true)` 让读写互不冲突的需求系统并行。文件挂卸、绑定提交和玩法回调仍有明确顺序。[场景扩展调度](../../../engine/runtime/ecs/schedule/executor/mod.rs)独立选择执行器。业务上要求先移动再检查碰撞时，用 `.chain()` 或 `.after(...)` 明确先后。

普通 `iter()` 仍然顺序遍历。需要在一个系统内拆分大量独立计算时可用 `par_iter()` 或 `par_iter_mut()`，共享[计算池](../../../engine/runtime/foundation/tasks/usages.rs)会在首次使用时创建。不要在并行回调里依赖实体处理顺序。Web 和关闭 `multi_threaded` 的原生 ECS 使用单线程调度。原生资源读取和图形管线编译有独立的工作线程，关闭 ECS 并行后这两类工作仍可在后台运行。场景序列化范围仍由 Falx 的资源格式决定。

### 用 ECS Monitor 看存储和耗时

在 Web 或 Windows 编辑器底部打开 **ECS Monitor**，也可以点 **弹出**，边试玩边观察。面板跟随本机当前视口的运行时世界。世界名称后的数字是实例号。进入 Play、切图或重建预览后，先核对实例号，再比较读数。

- **性能分析** 在 `Schedule::run` 下展开 `play_systems`、`world_systems` 和 `scene_extensions`。可以区分实际执行、条件跳过与自动插入的 `apply_deferred`。总耗时取外层实测区间，嵌套系统只展开一次。帧间命令、渲染提交和 GPU 执行另计。
- **找慢帧** 时先按平均或峰值排序，再点某行的峰值、顶部峰值或柱形图，冻结并查看对应帧。暂停监视器不影响游戏。历史窗口最多保留 120 帧，P95 取实际执行样本升序排列后第 `ceil(0.95 × 样本数)` 项。条件跳过的帧不参与平均值和 P95。浏览器可能测得 0.000 ms，短任务建议结合多帧平均看。暂停 Play 后，执行阶段变化会重新开始统计。
- **Archetype** 显示精确组件组合。`S` 代表 SparseSet。点表号可跳到 **Table**，点关联原型数量可反查。**组件** 页按类型合计实体数，支持按名称或 `#组件编号` 查找。总实体数包含资源实体、UI 和引擎内部实体，通常大于层级树中的对象数。
- **Table** 是可扩容的列式存储。当前实现没有固定尺寸的 Chunk。总容量按表累加槽位，共用表只算一次。顶部 Table 和 Archetype 显示非空数与总数。勾选 **含空项** 并按空槽最多排序，可找到实体已经迁走、仍保留容量的表。列宽之和只统计密集组件每行的内联字节，不包含堆分配、实体 ID 和变更标记。

[监视器](../../../engine/editor/ui/src/panels/EcsMonitorPanel.tsx)约每 250 ms 读取一次[运行时快照](../../../engine/runtime/ecs/monitor.rs)。选中历史帧只回看耗时，存储页保留冻结时最近的快照。冻结、切走或收起面板会停止计时，继续后重新积累样本。[单线程执行器](../../../engine/runtime/ecs/schedule/executor/single_threaded.rs)和[多线程执行器](../../../engine/runtime/ecs/schedule/executor/multi_threaded.rs)都按调度表中的位置记录耗时。跳过的系统显示“跳过”，测得零时长仍算执行。流送世界另列当前帧挂载、延后和超预算 Cell 的数量，悬停可看挂载实体数与耗时。并行系统的执行区间可能重叠，不能把各系统耗时相加当作整帧耗时。编辑器默认的 `profiler` 功能启用运行时 `ecs-monitor`，普通播放器构建不带此功能。

## 9. 编辑、试玩、切图与排错

[地图会话](../../../engine/editor/service/map_session.rs)单独读取层级索引。未挂载的实体可以在层级树上灰显和定位，移动视点会触发正常流送。编辑态 World 持有已挂载的实体。保存时提交改动和来源身份，工程服务将其合并到源文件，保留未挂载的内容。运行时缓存、选择与预览状态不写入场景。参见[组件注册和持久化](gameplay-and-ui.md#编辑态-world-与持久化)。

[版本化地图命令](../../../engine/editor/web/editor_web.rs)按 World 和放置路径定位实体。修改前只读取涉及的组件，拖动期间保留对象身份，保存结构回执与组件撤销分别处理。加载[文件内模型表](../../../engine/runtime/scene/streaming/cell_models.rs)时，局部序号只在安装期间使用。运行时的 [MeshDescriptors](../../../engine/runtime/scene/mesh_descriptors.rs) 以模型身份、版本和平台区分共享定义。卸载只释放该实例的引用。

[选档规则表](../../../engine/runtime/scene/streaming/lod_cut/rules.rs)属于单个 World。`Lod` 保存规则槽位与代际、有效距离范围和距离倍率。源组件 `falx.lod` 的 `levels` 留空会沿用模型默认规则，`lod_range` 省略会继承模型范围。`distance_scale` 缺省为 1，调成 2 可把距离分界从 30 米推至 60 米，同时保留原来的最大范围。编译后的度量方式、入口档和各档边界相同即可共享规则，距离倍率按实例计算。编辑地图为保存与撤销保留 `LodSpec`，Play 和发布的普通模型实体仅挂运行所需的组件。Level 锚点仍可用 `LodSpec` 表达流送范围。选档系统决定目标和预取，已显示的几何与材质由绑定提交更新。

[编辑事务](../../../engine/editor/service/editor_changes.rs)支持新增、重命名、复制子树、级联删除、换父节点、修改组件、撤销与重做。保存后[流送系统](../../../engine/runtime/scene/streaming/cell_box.rs)在结构提交阶段更新目录。数据层按名称保留开关，HLOD 按新分组重建并保留现有组的切换状态。普通地图和分区地图共用这套保存流程，修改层定义或代理组无需重开场景。

[进入 Play](../../../engine/runtime/application/application.rs) 会在指定槽位加载新世界，编辑器使用独立的 `WORLD_PLAY`。停止时调用已启动宿主的 `on_stop`，删除播放世界和对应渲染场景，恢复主场景。Play 内的移动、生成和属性修改不会自动回写场景文件。

[切图](../../../engine/runtime/application/application.rs)会等目标场景就绪，停止旧宿主，重建同槽位世界、输入和 UI，重新绑定行为。新行为就绪后调用 `on_start`。`ctx.instance.set` 的状态在这次会话中跨图保留，停止 Play 后不再保留。需要跨进程存档时还要自己设计持久化。

| 现象 | 先检查什么 |
| --- | --- |
| 实体存在但画面没有 | 有无网格、可用资产、可见性、有效视图、合适的相机与渲染层。`World::new` 自身不会补视图 |
| 位置改了又跳回去 | 有没有动画或后续系统覆盖同一字段。换父节点后有没有让子树重算 |
| 按下移动键时输入框也在打字 | 是否读取键盘捕获标记。按住用 `key_down`，一次触发用 `key_pressed` |
| 同样的界面 ID 操作错对象 | 检查行为实例绑定的是哪个 `UiDocument` 实体，以及控件是否仍在该实例中 |
| 删除后出现 `Camera entity missing` | 视图仍持有被删相机。删除其祖先也会触发。先调整相机名单和主相机，再销毁 |
| 删除过的对象还能从某处查到 | ECS 销毁、源 ID 映射、渲染矩阵缓存分开维护。确认实体仍然存活，别把索引命中当作存活证明 |
| 游戏停住，编辑器仍能响应 | 先看编译诊断，再查 [PlayStatus](../../../engine/runtime/gameplay/session.rs)、`fault_message()` 和控制台。行为回调返回错误可进入 Faulted，原生代码死循环可能阻塞整个进程 |
| 新加的组件保存后消失 | 核对场景 TOML、Cooked 结构与编解码、实例化和编辑器写回。仅派生 `Component` 不会接入这些步骤 |

## 10. 推荐阅读顺序与小练习

1. 从 `arena.scene.toml` 中的小球和灯光到 控制器行为 `arena_mode.rs`，先找出哪两行代码每帧改了小球和信标。
2. 在 [api.rs](../../../engine/runtime/gameplay/api.rs) 追踪 `find_entity`、`world_set_position`，回到 [scene.rs](../../../engine/runtime/scene/scene.rs) 查看实际数据类型。
3. 连着读 [帧循环](../../../engine/runtime/application/application.rs)、[动画](../../../engine/runtime/scene/animation.rs)、[层级](../../../engine/runtime/scene/hierarchy.rs)和[同步](../../../engine/runtime/render/sync.rs#L94)。猜一猜静止场景只改灯的强度会发出哪些变化，再看[分桶单测](../../../engine/runtime/application/application.rs)。
4. 想给一群敌人加血量，先试用 `GameplayProps` 保存单个对象的数值，再考虑写 `Health` 组件和批量查询。要跨图保存的是玩家分数时，用 `GameInstance`。要改血条时，用 `ctx.set_progress` 传入 0 到 1 的比例。
5. 需要进一步读引擎时，先看[架构总览](architecture.md)、[Gameplay 与 UI](gameplay-and-ui.md)、[资源加载](asset-loading.md)，最后按问题进入 Bevy 的具体模块。

从仓库根目录可以运行以下聚焦测试。第一项检查变更与移除，第二项检查层级和动画，第三项验证渲染同步，后两项覆盖真实行为和编辑器试玩隔离。

```powershell
cargo test --release --locked -p falx-runtime --lib ecs::tests
cargo test --release --locked -p falx-runtime --lib hierarchy_propagates
cargo test --release --locked -p falx-runtime --lib two_bucket_sync
cargo test --release --locked -p falx-build --test college_roam
cargo test --release --locked -p falx-editor --lib editor_startup_scene_gameplay_edit_and_world_play_isolation
```
