> 摘要：场景如何构建成 v8 地图、按 Level 和 Cell 挂载，编辑保存如何更新数据层与 HLOD，以及模型选档、资源租约与回收。

# 世界流送与资源生命周期

打开工程场景时，客户端先读地图入口和常驻 Cell 0。每挂载一个 Cell，World 就一次性创建该文件中的全部 Entity。组件可以引用其他文件的 UID，是否打开下一个文件由对应的系统决定。文件挂载、资产读取、GPU 上传和显示绑定各有独立的完成条件。

## 一个场景在三种入口中的形态

| 操作 | 创建的内容 | 后续读取 |
| --- | --- | --- |
| 编辑器打开地图 | [地图会话](../../../engine/editor/service/map_session.rs)取 Edit 入口和常驻 Cell，保留仅编辑器可见的实体 | 层级面板单独取轻量索引。未挂载项显示灰色，单击只选中，双击或 F 移动相机。需要持续保留时显式固定 |
| 编辑器 Play | 将当前未保存的改动送入单独的 Play 构建，剔除仅编辑器子树，挂入 `WORLD_PLAY` | 使用同一套入口、Cell 和资源流送规则，运行期间的移动不写回编辑世界 |
| 发布播放器 | 从启动清单的场景 UID 查找 Release 入口，再读取它指向的常驻 Cell | 通过平台读取器取得命中的文件。切换场景和放置子 Level 复用同一份入口映射 |

[地图构建](../../../engine/tools/resource-build/partition/partition.rs)对普通工程场景也生成 v8 入口。未开启 `world_partition` 且没有 `falx.cell_box` 时，全部实体放入常驻 Cell 0。配置分区后，其他 Cell 随来源和手动请求挂卸。两者使用同一套文件、组件和选档规则。层级索引只保存导航所需的信息，未挂载的实体不会出现在玩法查询里。

[工程服务](../../../engine/tools/cli/project_server/map_cache.rs)在 `.falx/cache/maps-v8` 下按平台、用途和地图管理版本。每个版本指向确定的文件哈希，客户端按该版本读取。Edit 和 Play 分开构建，发布时由[打包器](../../../engine/tools/resource-build/cook/map.rs)把入口、Cell 和可达资源写入包。运行时的 `SceneAsset`、`CellAsset` 仍可用于程序化场景和预览。

[编辑事务](../../../engine/editor/service/editor_changes.rs)通过[游离与归回](../../../engine/runtime/scene/streaming/detached.rs)保留正在编辑的分支。拖动期间原 Cell 退出不会销毁该分支，也无需逐帧 Cook。保存时服务端将改动合并到源文件，重新计算归属。客户端校验新入口、更新变化的驻留文件并确认归回。目标 Cell 未挂载时，确认后释放临时实体，下次挂入目标文件时从已保存的值恢复。

## Level、Cell 与数据层

[源场景](../../../engine/runtime/scene/components/streaming.rs)里的 `falx.cell_box` 描述分区规则。[Cook](../../../engine/tools/resource-build/partition/bucketing.rs) 生成常驻 Cell 0 和独立的流送 Cell。入口 `WorldManifest.persistent_cell` 指向常驻文件，`cells` 列出其他文件。`CellDesc.cell_uid` 标识文件，`cell_id` 是地图内编号。同一 Level 放置多次时共享文件，在 World 中各自拥有独立的运行时编号。实体通过 `CellMembership` 记录归属。

构建器用 `falx.cell` 命名空间生成文件 UID。[编辑和 Play 的缓存键](../../../engine/tools/cli/project_server/map_cache.rs)与[发布版本](../../../engine/tools/cli/release.rs)都包含这个命名空间。升级后首次打开地图会按需重建派生数据。跨版本保存选择时使用源实体身份，运行时编号从当前入口解析。

- **Level** 由放置 Entity 上的 `falx.level` 组件表示。它给出子场景 UID 和数据层。普通跳转属性只保留 UID。两个位置指向同一场景可以共享一次读取，各自有变换、内部实体和行为实例。
- **Cell** 是可独立挂载的完整文件。`falx.cell_box` 定义常驻域、自动分桶域或手动聚合域。分区器按层级和配置收集单元并生成清单。跨出范围后卸载该 Cell 的内部 Entity。重新进入会产生新的 ECS 身份。
- **Streaming Source** 提供世界位置、半径缩放和优先级。多个来源一起参与判定。预载边界早于生效边界，退出边界包含滞回。移除一个来源时，其余来源和手动请求继续有效。
- **Data Layer** 表示昼夜、任务阶段等可切换集合。未指定层的内容遵循原规则。指定多个层时任一层激活即可。固定 Level 仍遵守数据层。
- **LOD** 依据距离或屏占比选择目标档。HLOD 的代理和子组由 [lod_cut.rs](../../../engine/runtime/scene/streaming/lod_cut.rs) 协调。在替换表示就绪前保留上一份有效绑定。材质解析见[跨档材质](shader-and-material.md#网格档位与材质槽)。
  - [组构建](../../../engine/runtime/scene/streaming/groups.rs)优先采用代理指定的 `split_threshold`。省略时，距离模式取成员有效范围的最大值，最低为 1 米。成员未覆盖范围时继承模型的设置，实例选档倍率不改变整组的展开范围。屏占比模式默认分界为 0.1。
  - [选档](../../../engine/runtime/scene/streaming/lod_cut/selection.rs)区分档位需求和整组显隐。相机移动后，目标档、预取档、依赖和输入均稳定的成员可以复用原有租约。
  - [提交](../../../engine/runtime/scene/streaming/lod_cut/commit.rs)先汇总本帧的就绪情况，再从父到子决定各组是否展开。最后一个成员就绪时，其余已就绪成员和代理同帧切换。需要重新取回的代理仍然优先申请。

[挂载实现](../../../engine/runtime/scene/streaming/level.rs)把文件内的 ID 映射到当前 World 的 Entity。通过放置路径和文件内 ID 解析本地引用，路径中包含祖先放置点。检测循环只检查当前祖先链。同一文件在两处独立放置是合法的。编辑器显示已流入的子层级，双击聚焦移动视点。聚焦本身不取得固定请求。

### 保存后怎样更新数据层和 HLOD

[目录发布](../../../engine/runtime/scene/streaming/cell_box.rs)先校验地图 UID、常驻 Cell、文件身份和组号，等到结构提交阶段应用新目录。修改数据层或 HLOD 分组后可继续使用当前 World，无需重开地图。

- 数据层开关按名称保留。已有层即使编号变化也继续沿用当前开关，新增层使用 `default_active`。放置 Level 的局部编号遇到冲突时重新分配，并更新实体和 Cell 上的层引用。
- HLOD 组表按新目录重建。已有组沿用展开状态和回取代理的意图，放置 Level 的独立组继续保留。新根组与已放置 Level 的运行时组号冲突时拒绝该目录，避免错误接管其他实例。

## 加载、固定与撤回

| 操作 | 持有范围 | 对应撤回 |
| --- | --- | --- |
| `load_level` | 打开目标 Level 入口，内部内容仍按配置流送 | `unload_level` |
| `pin_level` | 保持目标实例的可用 Cell 和 Entity，申请已安装组件的 Hard 引用 | `unpin_level` |
| `pin_cell` | 保持指定 Cell | `unpin_cell` |
| `pin_entity` | 保持实体所在文件的挂载关系 | `unpin_entity` |

例如，某哨站共有 1,000 个 Entity，常驻和近处 Cell 含 80 个。普通加载这张分区地图时先创建这 80 个。固定整个哨站后保留全部符合数据层条件的内容。未分区的哨站把 1,000 个 Entity 全部放在常驻 Cell，两种操作都会创建全部实体。各实体仍按当前档位请求资源。两个请求者分别持有时，一方撤回不会解除另一方的请求。

## 同一帧内怎样选择和挂载 Cell

[帧调度](../../../engine/runtime/application/world_frame.rs)每帧采集一次 Streaming Source。[源场景范围和层](../../../engine/runtime/scene/streaming/source.rs)、[Level](../../../engine/runtime/scene/streaming/level.rs) 与 [Cell](../../../engine/runtime/scene/streaming/cell_box.rs) 共用这份快照。只有挂载的文件才向 World 提供内部实体。

[StreamingActivitySystem](../../../engine/runtime/scene/streaming/activity.rs) 在 Play 输入后、场景模拟前和 Cell 提交后发布统一判定。`StreamingActivity` 用三个位记录 Level、源域和数据层是否阻止活动，任一位有效就暂停相关消费。层开关通过成员索引找到受影响的实体。未受限制的实体默认活动。移除最后一个条件时已有结果清零，可以避免为此迁移实体。

例如，固定一座仓库所在的 Cell 后再关闭夜景层，灯光实体仍然存在。重新打开夜景层时，若所属 Level 仍未激活，灯光继续休眠。查询者应使用 `streaming::active` 判断是否参与活动。是否挂载、能否看见和仍持有哪些资源，分别查实体成员关系、可见性和租约。

每个分区的只读清单由实例共享。[空间索引](../../../engine/runtime/scene/streaming/spatial.rs)按分区的局部坐标选出候选。范围、来源、所属 Level 变换、数据层、固定请求和代理组变化都会使判定失效。重新判定时还要合入常驻、已挂载、等待和需要退出的 Cell。静止时仍处理文件完成事件与等待队列，避免全量距离计算。

`evaluate_levels` 和 `evaluate_cells` 计算意图。`commit_levels` 和 `commit_cells` 在独占访问期间修改结构，按文件原子提交。新挂载的子树在选档前补算变换。新来源从下帧参与，玩法的下一次查询能看到完整文件。

[文件交付](../../../engine/runtime/scene/streaming/column_delivery.rs)先核对 World 实例、放置路径、地图、目录和租约。迟到的响应无法覆盖新请求。替换目录时同时准备已经驻留的子 Cell。任一文件失败，[提交事务](../../../engine/runtime/scene/streaming/column_commit.rs)回滚本次准备的实体和持有，原有版本继续服务。成功后再发布新目录和激活范围。

同一 Level 实例的各个 Cell 共享文件组号到世界组号的映射，创建 LOD 节点时直接填入目标组号。另一个实例有独立的映射。锚点的世界变换没有变化时可复用 HLOD 组的世界边界。移动或缩放锚点需要从文件局部边界重新投影。同一 ECS tick 内的连续改动不能仅凭相同的变化标记跳过。文件换版、活动状态、失败回执和手动请求独立检查。

每个世界的 `WorldStreamingState.mount_budget` 默认允许每帧新挂 256 个文件内实体、累计提交时间 2,000 微秒。两项都属于软限制，任一项设为 0 可单独关闭。判断发生在文件之间。队首即使单独超限也能整批提交，耗时计入统计，玩法查询只看到完整文件。首次打开根地图的常驻 Cell 不消耗这份运行中预算。动态子 Level 的常驻 Cell 和普通分区 Cell 共享预算。

文件可提前请求。等待提交期间来源移走或请求撤回，已失效的候选不会继续挂载。就绪队列先看等待帧数，再看代理和固定优先级。单个来源移动时，已延后的普通 Cell 用两帧后的位置打破同优先级的平局。预测位移达到加载半径、存在多个来源或缩放变化时使用当前位置。申请、取消和卸载始终按当前来源判断。

[列解码](../../../engine/runtime/fileloader/world_format/column_install.rs)根据文件里的稳定组件键和版本准备类型化数据。[批量创建](../../../engine/runtime/ecs/world/column_batch.rs)按最终组合预留行，解析本次放置的实体引用，处理组件钩子和持有值。挂载后只补算新子树的世界变换。`mount_stats` 分别记录准备、结构写入、整批提交、延后和单文件超限。整批耗时包含前面的工作，不能把这些列相加。

[卸载](../../../engine/runtime/scene/scene.rs)时，同一放置点的连续 Cell 共用一次兄弟列表整理和动态成员查询。系统跨批次复用查询和临时缓冲区，按当前成员关系核对实体，同一原型下的相邻实体共用组件存在性判断。嵌套 Level 单独处理，仍通过 ECS 的销毁路径触发移除钩子和代际回收。退出与租约释放在当帧完成。

## 从模型定义到当前档位

使用[驱动路径](gpu-driven-rendering.md)时要区分驻留需求和绘制选择。[段需求](../../../engine/runtime/scene/streaming/lod_cut/ranges.rs)合并来源中心范围，主相机也参与计算可能使用的档。`MeshBinding::committed_level()` 记录 CPU 已交接的档号，不能从共享几何或材质依赖倒推。对带距离候选的实例，实际绘制档需按视图读取 `FrameReport::selections`。HLOD 代理和子项仍由 CPU 成组互斥交接。

[逻辑模型源文件](../../../engine/tools/resource-build/mesh_source.rs)位于 `assets/meshes/<uid>.mesh.toml`。模型包含包围盒、稳定材质槽、各档几何 UID、每档按绘制顺序排列的槽名、逐档例外和默认 LOD 规则。场景的 `falx.mesh_renderer.mesh` 指向该模型。实例用 `material_overrides` 指定跨档覆盖或某一档的覆盖。

每个模型的 `[lod]` 是默认规则的来源。单档模型可以用空阈值。单档模型没有距离上限且不参与 HLOD 时直接绑定第 0 档，即便源文件写了一个阈值也跳过选档。多档模型在 [World 规则表](../../../engine/runtime/scene/streaming/lod_cut/rules.rs)共享编译后的数值边界。默认值修改只传播到继承实例。即使显式覆盖的数值恰好与默认值相同，实例也会保留覆盖身份。清除覆盖后重新继承。实例和延迟回执都释放后，规则槽才能回收，槽重用时递增代际。

以 本机 `world-streaming-demo` 的中央塔为例，`CentralTower_Detail` 只设置模型 UID 和 HLOD 父组 10。塔的 `assets/meshes/c4ab358f-efeb-541f-b963-91865d21f273.mesh.toml` 定义 40、100、200 米三个阈值，入口档为 LOD2。LOD1 和 LOD2 复用几何，分别覆盖 `main` 槽的材质。多座塔可以共享规则和模型，实例各自记录目标档与显示档。

[构建器](../../../engine/tools/resource-build/partition/partition.rs)先解析逻辑模型和实例例外，按最终组件组合生成批次。举例来说，192 个相同组合的模型、48 盏灯、16 个纯逻辑实体会形成三批。灯光和逻辑批次不需要逐行的模型索引。只有使用某项共享数据的列才引用对应表。[模型列](../../../engine/runtime/scene/components/columns/models.rs)把文件内的模型、覆盖和规则映射到 World，在多个文件之间共享相同定义。下载请求使用目标档的几何 UID、实际材质和贴图，逻辑模型无需单独下载。

[实例 LOD](../../../engine/runtime/scene/components/streaming.rs)的 `levels` 留空时继承模型默认阈值，给出阈值时档数必须和模型一致。`lod_range` 优先取实例值，其次取模型值。两者都未填写时，带 `falx.lod` 的实体使用 128 米，未挂该组件且模型也没有范围的实体不另外设置距离上限。

`distance_scale` 默认是 1，必须为正的有限值。距离选档将来源距离除以该倍率后比较共享阈值，最大范围仍按实际距离判断。比如原始分界为 30 米，倍率设为 2 后分界为 60 米，若 `lod_range` 为 100 米，最大范围依然是 100 米。屏占比选档使用屏占比阈值。

## 资产驻留与帧同步

当工程没有设置流送预算或旧启动清单省略 `streaming_budget` 时，[资产驻留预算](../../../engine/runtime/residency/budget.rs)按运行目标选择。显式配置优先。下表只统计资产驻留，整帧显存还要考虑附件、历史纹理和其他设备分配。

| 目标 | 显存软上限 / 硬上限（MiB） | CPU 内存软上限 / 硬上限（MiB） |
| --- | --- | --- |
| 桌面 | 1536 / 2048 | 1024 / 1536 |
| Web | 512 / 768 | 256 / 384 |
| Android | 384 / 512 | 256 / 384 |

1. [需求系统](../../../engine/runtime/scene/streaming/demand.rs) 在各 World 中收集组件声明、动画使用、布局结果和行为需求。渲染需求来自实际选中的网格、材质槽和纹理。Hard 随组件持有，Soft 在使用或明确预备时持有。
2. [驻留管理器](../../../engine/runtime/residency/residency.rs) 为同一 UID 和类型合并读取。租约分别记录是否必需、是否需要 GPU。高优先级使用者可以提升排队任务。最后一个请求撤回后，宿主取消在途读取，过期票据无法安装数据。
3. 宿主提交 CPU 成品和版本，命令系统安装成品。CPU 采样无需等待几何上传。渲染侧按 GPU 租约预上传并回报就绪、失败和回收。重新导入时旧版本的成功或失败回执不能覆盖新版本。
4. 切换绑定时先取得新需求，再撤回旧需求。停止 Play 会销毁独立世界并释放其持有权。无持有者的成品进入宽限期，按 CPU 和显存预算回收。手动清理闲置缓存仍可主动触发。

[包围球和选档](../../../engine/runtime/scene/streaming/lod_cut/selection.rs)由多个 System 顺序完成。世界变换变化时先更新可移动包围球，渲染和资源通知更新请求条件。选档阶段按来源、包围球和组状态计算档位，不解析网格或材质。选择目标档后，需求阶段合并预取与 HLOD 入口保底。[材质需求](../../../engine/runtime/scene/streaming/lod_cut/binding.rs)按稳定槽位解析网格默认值、跨档复用和实例覆盖。共享不可变档位与槽表，单个实例改装不改写其他实例。[绑定提交](../../../engine/runtime/scene/streaming/lod_cut/commit.rs)等待新依赖就绪后切换，期间保留旧表现。[移除处理](../../../engine/runtime/scene/streaming/lod_cut/removal.rs)回收失效持有者。几何进度按持有者增量更新，同一资源被多个实体引用时只算一次。

距离选档会记录包含当前距离的[有效区间](../../../engine/runtime/scene/streaming/lod_cut/filter.rs)。区间左开右闭，区间边界取自每档进入、滞回退出和预取的距离平方。最大范围单独比较，以免倍率造成舍入误判。移动后若距离仍在区间内，组件、资源状态和父组要求也保持不变，可以复用上次决策。屏占比选档和 HLOD 代理按原规则求值。组切换等所有成员报告就绪后统一决定，只有切换组内的稳定成员需要复查绑定。仅网格发生变更时先按短键筛选候选，命中后仍核对完整 UID。

`prepare_lod` 维护 HLOD 组到实体的索引，同帧先删除旧成员再加新成员。[绑定提交](../../../engine/runtime/scene/streaming/lod_cut/commit.rs)等所有组的展开状态确定后才检查切换组。嵌套代理可同时出现在父组和子组中，每帧只提交一次。

动静分离取决于每个系统的输入。车辆移动需要传播变换，网格和槽位没变时无需重建材质。静态建筑在镜头移动时仍参与距离判断。来源、组和全局配置稳定时，[选档系统](../../../engine/runtime/scene/streaming/lod_cut/selection.rs)按连续的变化标记筛选出局部编辑、移动或依赖变化的节点。候选很多时恢复顺序遍历。固定网格在没有资源事件和全局变化时只访问输入变化的实体。组件移除有单独的事件路径。

[`material_demand`](../../../engine/runtime/scene/streaming/lod_cut/binding.rs) 在一次系统调用内复用同一份依赖图的就绪结果。每个使用者仍独立持有租约，下一次调用重新检查有变化的需求。目标档已经就绪且旧档无需继续预取或保底时，可以接用旧档的共用材质和贴图租约。新档尚未就绪时保留旧绑定，`OnDemand` 仍由显式请求持有资源。

## 检查与排障

[Streaming 面板](../../../engine/editor/ui/src/panels/StreamingPanel.tsx) 分别记录工程连接、引擎初始化、场景、Play 和切图。首帧时间取自首次有绘制调用的 HUD 采样，精度受采样间隔影响。场景必要项、后台传输和 Shader 分开显示。Web 端区分 Shader 下载、就绪与回退，Windows 原生端由宿主管理 Shader。

排查等待时，展开文件查看 UID、版本、当前阶段、目标阶段、持有者和最近活动帧。操作进度只统计当前世界的必要项，持有者覆盖共享该资源的其他世界。已取得网格仍可能需要等待当前槽位的材质和纹理。单项重试只恢复对应的失败项。模型替换过程中保留上一组网格、材质与骨骼姿势。没有可用的 UI 图片时跳过该图的绘制，其他控件仍能显示。

[地图入口和 Cell](../../../engine/runtime/fileloader/world_format/cell_codec.rs)统一使用 v8。入口包含文件哈希和常驻 Cell 身份。Cell 包含实体、文件内模型表、覆盖、规则和批次。读取时核对版本、所属地图、文件 UID 和内容哈希。旧版本地图和混用版本的文件均会被拒绝，需要从新格式的源场景重新构建。`falx-cli analyze` 估计静态可达范围，实际下载量由相机、操作与缓存决定。可在 本机的 `examples/world-streaming-demo/` 检查主文件和子关卡。

相关资料包括[资源加载](asset-loading.md)、[玩法与 UI](gameplay-and-ui.md)、[ECS 世界流送 2.0 规格](../../scope/2026-12-28-ecs-world-streaming-v2.md)和[挂载回归测试](../../../engine/runtime/scene/streaming/level_tests.rs)。
