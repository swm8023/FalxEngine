> 摘要：场景文件的 ECS 挂载单位、编辑态与 Play 的区别、Level 放置、Cell 分区、流送源、数据层、LOD、资源租约与回收。

# 世界流送与资源生命周期

打开一份场景文件时，世界为这个文件里的每条实体定义创建 Entity。一个 Entity 可以持有其他文件的 UID。是否打开下一个文件由负责该组件的系统决定。资源的读取、解码、GPU 上传和绑定各有独立的完成条件。

## 一个场景在三种入口中的形态

| 操作 | 创建的内容 | 后续读取 |
| --- | --- | --- |
| 在编辑器直接打开源场景 | 当前文件的全部 Entity，包括相机远处的对象和 Level 放置点 | 编辑视口通过 [SourceActivity](../../../engine/runtime/scene/streaming/source.rs)、LOD 和组件状态选择生效内容。移动相机保留主文件里的 Entity |
| 在编辑器 Play | 独立的 `WORLD_PLAY`。当前文件包含未保存修改，剔除仅编辑器子树 | [Play 快照](../../../engine/editor/web/editor_web.rs) 调用发布所用的 [分区器](../../../engine/tools/resource-build/partition/partition.rs)。有分区时先挂清单及 Cell 0，其他临时 Cell 根据请求装入 |
| 发布播放器 | 从启动清单的场景 UID 查找入口。已分区入口指向世界清单与常驻 Cell，普通入口直接指向场景 | 通过平台读取器取得命中的文件。切换场景和放置子 Level 复用同一份入口映射 |

未配置分区的场景整文件挂载，没有配置距离规则的远景保留。编辑器不会为了展示远处对象的层级而请求预切分 Cell。相机进入范围会激活已存在的对象，或使另一个文件的挂载条件成立。

## Level、Cell 与数据层

- **Level** 由放置 Entity 上的 `falx.level` 组件表示。它给出子场景 UID 和数据层。普通跳转属性只保留 UID。两个位置指向同一场景可以共享一次读取，各自有变换、内部实体和行为实例。
- **Cell** 是可独立挂载的完整文件。`falx.cell_box` 定义常驻域、自动分桶域或手动聚合域。分区器按层级和配置收集单元并生成清单。跨出范围后卸载该 Cell 的内部 Entity。重新进入会产生新的 ECS 身份。
- **Streaming Source** 提供世界位置、半径缩放和优先级。多个来源一起参与判定。预载边界早于生效边界，退出边界包含滞回。移除一个来源时，其余来源和手动请求继续有效。
- **Data Layer** 表示昼夜、任务阶段等可切换集合。未指定层的内容遵循原规则。指定多个层时任一层激活即可。固定 Level 仍遵守数据层。
- **LOD** 依据距离或屏占比选择目标档。HLOD 的代理和子组由 [lod_cut.rs](../../../engine/runtime/scene/streaming/lod_cut.rs) 协调。在替换表示就绪前保留上一份有效绑定。材质解析见[跨档材质](shader-and-material.md#网格档位与材质槽)。
  - [选档](../../../engine/runtime/scene/streaming/lod_cut/selection.rs)区分档位需求和整组显隐。相机移动后，目标档、预取档、依赖和输入均稳定的成员可以复用原有租约。
  - [提交](../../../engine/runtime/scene/streaming/lod_cut/commit.rs)先汇总本帧的就绪情况，再从父到子决定各组是否展开。最后一个成员就绪时，其余已就绪成员和代理同帧切换。需要重新取回的代理仍然优先申请。

[挂载实现](../../../engine/runtime/scene/streaming/level.rs) 把源文件内的 ID 映射到当前 World 的 Entity。通过放置路径和文件内 ID 解析本地引用，路径中包含祖先放置点。检测循环只检查当前祖先链。同一文件在两处独立放置是合法的。编辑器显示已流入的子层级，双击聚焦移动视点。聚焦本身不取得固定请求。

## 加载、固定与撤回

| 操作 | 持有范围 | 对应撤回 |
| --- | --- | --- |
| `load_level` | 打开目标 Level 入口，内部内容仍按配置流送 | `unload_level` |
| `pin_level` | 保持目标实例的可用 Cell 和 Entity，申请已安装组件的 Hard 引用 | `unpin_level` |
| `pin_cell` | 保持指定 Cell | `unpin_cell` |
| `pin_entity` | 保持实体所在文件的挂载关系 | `unpin_entity` |

例如，哨站有 1,000 个内容 Entity，其中常驻和近处 Cell 共含 80 个。直接打开源文件会创建 1,000 个。按分区规则普通加载创建 80 个。固定整个哨站后保留全部符合数据层条件的内容。两个请求者分别持有时，一方撤回不会解除另一方的请求。固定也不会遍历所有候选贴图和网格档位。

## 同一帧内怎样选择和挂载 Cell

[帧调度](../../../engine/runtime/application/world_frame.rs)只采集一次 Streaming Source。编辑态的[范围和层](../../../engine/runtime/scene/streaming/source.rs)、[Level](../../../engine/runtime/scene/streaming/level.rs) 与 [Cell](../../../engine/runtime/scene/streaming/section_box.rs) 共用快照。普通文件中的实体随文件创建，分区世界的 Cell 只有挂载后才产生内部实体。

每个分区的只读清单由实例共享。[空间索引](../../../engine/runtime/scene/streaming/spatial.rs)按分区的局部坐标选出候选。范围、来源、所属 Level 变换、数据层、固定请求和代理组变化都会使判定失效。重新判定时还要合入常驻、已挂载、等待和需要退出的 Cell。静止时仍处理文件完成事件与等待队列，避免全量距离计算。

`evaluate_levels` 和 `evaluate_cells` 计算意图。`commit_levels` 和 `commit_cells` 在独占访问期间修改结构，按文件原子提交。新挂载的子树在选档前补算变换。新来源从下帧参与，玩法的下一次查询能看到完整文件。

同一 Level 实例的各个 Cell 共享文件组号到世界组号的映射，创建 LOD 节点时直接填入目标组号。另一个实例有独立的映射。锚点的世界变换没有变化时可复用 HLOD 组的世界边界。移动或缩放锚点需要从文件局部边界重新投影。同一 ECS tick 内的连续改动不能仅凭相同的变化标记跳过。文件换版、活动状态、失败回执和手动请求独立检查。

每个世界的 `WorldStreamingState.mount_budget` 默认允许每帧新挂 256 个文件内实体、累计提交时间 2,000 微秒。两项都属于软限制，任一项设为 0 可单独关闭。判断发生在文件之间。队首即使单独超限也能整批提交，耗时计入统计，玩法查询只看到完整文件。首次打开主文件和编辑态整文件创建不消耗这份运行中预算。动态子 Level 的常驻 Cell 和普通分区 Cell 共享预算。

文件可提前请求。等待提交期间来源移走或请求撤回，已失效的候选不会继续挂载。就绪队列先看等待帧数，再看代理和固定优先级。单个来源移动时，已延后的普通 Cell 用两帧后的位置打破同优先级的平局。预测位移达到加载半径、存在多个来源或缩放变化时使用当前位置。申请、取消和卸载始终按当前来源判断。

原生多线程环境可以用计算线程池并行[解码组件](../../../engine/runtime/fileloader/cooked.rs)。校验、父子关系和 ECS 提交保持文件顺序。挂载后补算新子树的世界矩阵。`mount_stats` 记录本帧提交的 Cell 和实体数、延后数、单个超限数以及累计与最长提交时间，统计范围不含网络 IO。

[卸载](../../../engine/runtime/scene/scene.rs)时，同一放置点的连续 Cell 共用一次兄弟列表整理和动态成员查询。系统跨批次复用查询和临时缓冲区，按当前成员关系核对实体，同一原型下的相邻实体共用组件存在性判断。嵌套 Level 单独处理，仍通过 ECS 的销毁路径触发移除钩子和代际回收。退出与租约释放在当帧完成。

## 资产驻留与帧同步

1. [需求系统](../../../engine/runtime/scene/streaming/demand.rs) 在各 World 中收集组件声明、动画使用、布局结果和行为需求。渲染需求来自实际选中的网格、材质槽和纹理。Hard 随组件持有，Soft 在使用或明确预备时持有。
2. [驻留管理器](../../../engine/runtime/residency/residency.rs) 为同一 UID 和类型合并读取。租约分别记录是否必需、是否需要 GPU。高优先级使用者可以提升排队任务。最后一个请求撤回后，宿主取消在途读取，过期票据无法安装数据。
3. 宿主提交 CPU 成品和版本，命令系统安装成品。CPU 采样无需等待几何上传。渲染侧按 GPU 租约预上传并回报就绪、失败和回收。重新导入时旧版本的成功或失败回执不能覆盖新版本。
4. 切换绑定时先取得新需求，再撤回旧需求。停止 Play 会销毁独立世界并释放其持有权。无持有者的成品进入宽限期，按 CPU 和显存预算回收。手动清理闲置缓存仍可主动触发。

[选档](../../../engine/runtime/scene/streaming/lod_cut/selection.rs)读取来源、相机视角、世界变换和组件变化。[材质需求](../../../engine/runtime/scene/streaming/lod_cut/binding.rs)按稳定槽位解析网格默认值、跨档复用和实例覆盖。共享不可变档位与槽表，单个实例改装不改写其他实例。[绑定提交](../../../engine/runtime/scene/streaming/lod_cut/commit.rs)等待新依赖就绪后切换，期间保留旧表现。[移除处理](../../../engine/runtime/scene/streaming/lod_cut/removal.rs)回收失效持有者。几何进度按持有者增量更新，同一资源被多个实体引用时只算一次。

距离选档会记录包含当前距离的[有效区间](../../../engine/runtime/scene/streaming/lod_cut/filter.rs)。区间左开右闭，边界取自每档进入、滞回退出、预取距离和最大范围。移动后若距离仍在区间内，组件、资源状态和父组要求也保持不变，可以复用上次决策。屏占比选档和 HLOD 代理按原规则求值。组切换等所有成员报告就绪后统一决定，只有切换组内的稳定成员需要复查绑定。仅网格发生变更时先按短键筛选候选，命中后仍核对完整 UID。

`select_lod` 维护 HLOD 组到实体的索引，同帧先删除旧成员再加新成员。[绑定提交](../../../engine/runtime/scene/streaming/lod_cut/commit.rs)等所有组的展开状态确定后才检查切换组。嵌套代理可同时出现在父组和子组中，每帧只提交一次。

动静分离取决于每个系统的输入。车辆移动需要传播变换，网格和槽位没变时无需重建材质。静态建筑在镜头移动时仍参与距离判断。来源、组和全局配置稳定时，[选档系统](../../../engine/runtime/scene/streaming/lod_cut/selection.rs)按连续的变化标记筛选出局部编辑、移动或依赖变化的节点。候选很多时恢复顺序遍历。固定网格在没有资源事件和全局变化时只访问输入变化的实体。组件移除有单独的事件路径。

[`material_demand`](../../../engine/runtime/scene/streaming/lod_cut/binding.rs) 在一次系统调用内复用同一份依赖图的就绪结果。每个使用者仍独立持有租约，下一次调用重新检查有变化的需求。目标档已经就绪且旧档无需继续预取或保底时，可以接用旧档的共用材质和贴图租约。新档尚未就绪时保留旧绑定，`OnDemand` 仍由显式请求持有资源。

## 检查与排障

[Streaming 面板](../../../engine/editor/ui/src/panels/StreamingPanel.tsx) 分别记录工程连接、引擎初始化、场景、Play 和切图。首帧时间取自首次有绘制调用的 HUD 采样，精度受采样间隔影响。场景必要项、后台传输和 Shader 分开显示。Web 端区分 Shader 下载、就绪与回退，Windows 原生端由宿主管理 Shader。

排查等待时，展开文件查看 UID、版本、当前阶段、目标阶段、持有者和最近活动帧。操作进度只统计当前世界的必要项，持有者覆盖共享该资源的其他世界。已取得网格仍可能需要等待当前槽位的材质和纹理。单项重试只恢复对应的失败项。模型替换过程中保留上一组网格、材质与骨骼姿势。没有可用的 UI 图片时跳过该图的绘制，其他控件仍能显示。

[世界格式](../../../engine/runtime/fileloader/world_format.rs) 使用 `FLXWLD01`、`FLXSEC01` 和版本 3。旧二进制签名和部分 Rust 别名保留，格式版本不匹配时需要重新 Cook。用于检查打包可达范围的 `falx-cli analyze` 给出静态估计，实际流量取决于相机、操作顺序和命中的缓存。可在 [world-streaming-demo](../../../examples/world-streaming-demo/) 检查主文件和两个哨站。

相关资料包括[资源加载](asset-loading.md)、[玩法与 UI](gameplay-and-ui.md)、[ECS 世界流送与资源按需加载规格](../../scope/2026-12-26-ecs-cell-streaming.md)及[挂载回归测试](../../../engine/runtime/scene/streaming/level_tests.rs)。
