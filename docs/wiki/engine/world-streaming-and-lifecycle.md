> 摘要：本页记录 FalxEngine 严格五层无环架构下的资源驻留管理与世界流送分区体系，涵盖纯净扁平化 `ecs/`、`fileloader/{ecs_asset,world_format}` 纯格式与 `FLXWLD01`/`FLXSEC01` v2 协议、独立 `residency/` 确定性 `AssetLease` 引用计数与 CPU/VRAM 预算 LRU 淘汰、`scene/{components,streaming}` 显式 `Persistent`/`Streaming`/`Manual Section Box` 层级域与统一 `falx.lod` 多级 1→N HLOD 零闪烁原子切分、`PbrRenderer::sync_gpu_residency()` 帧安全 GPU 同步、模块化离线分区器 `resource-build/partition/`、`falx-cli analyze` 依赖分析与编辑态 `Streaming` 工作台。

# 资源生命周期与世界流送分区架构

FalxEngine 将资产驻留控制（Layer 1，`engine/runtime/residency/`）、显式层级域与空间 `Section Box` 增量挂载（Layer 2，`engine/runtime/scene/streaming/`）以及统一 `falx.lod` 单体多级 LOD / 多级 HLOD 零闪烁切分（Layer 3）组织在严格五层无环运行时架构中（`ecs` → `fileloader` → `residency` → `scene` → `render` / `application`），同时保持既有单 `.scene.toml` 工程的零迁移兼容（运行于常驻 `Section 0`）。完整设计决策见[流送架构、资产驻留与纯 ECS 分层解耦规格](../../scope/2026-12-26-streaming-architecture-and-ecs-decoupling.md)与[资源生命周期管理与世界流送分区规格](../../scope/2026-12-25-resource-lifecycle-and-world-streaming.md)。

## 五层无环架构与三层流送数据流

```mermaid
flowchart TB
    Build["falx-build/partition (collect / bucketing / groups) + falx-cli analyze\n显式 Persistent/Streaming/Manual 域 + LevelRef 展开 + 多级 falx.lod 校验"] --> Proto["fileloader/world_format.rs\nFLXWLD01 WorldManifest + FLXSEC01 SectionAsset v2"]
    Proto --> Stage1["Stage 1: WorldManifest + Section 0 常驻挂载 + always_loaded 盒"]
    Stage1 --> Stage2["Stage 2: scene/streaming/section_box.rs\n统一 Section Box 按数值桶 (64/128/256/512/1024m) + DataLayer + Pin 挂卸载"]
    Stage2 --> Stage3["Stage 3: scene/streaming/lod_cut.rs\n统一 LodCutNode + 多级父门控 GroupResidencyTable (fine -> HLOD0 -> HLOD1)"]
    Stage3 --> L1["Layer 1: residency/ (AssetLifecycleManager / AssetBudgetConfig)\nAssetLease RefCount + Grace TTL + CPU/VRAM Soft/Hard LRU"]
    L1 --> Stream["fileloader/streamer.rs (RequestTicket 取消 / 必需失败语义)\n+ Web 4 MiB 分片 fs_copy_chunk / Native IoTaskPool"]
    Stream --> Store["AssetStore (单 UID 卸载) -> PbrRenderer::sync_gpu_residency()\nGpuResourceCache + GpuRetireQueue (IN_FLIGHT_FRAMES=3) + MaterialHeap Free-List"]
    Store -. "GpuResidencyEvent::Ready / Evicted" .-> Stage3
```

## Layer 1：独立 `residency/` 确定性资产驻留与预算淘汰

- **零场景耦合的确定性租约**：[residency.rs](../../../engine/runtime/residency/residency.rs)、[budget.rs](../../../engine/runtime/residency/budget.rs) 与 [types.rs](../../../engine/runtime/residency/types.rs) 构成独立的资产驻留层（仅依赖 `foundation` 与 `fileloader::uid`，不反向依赖 `scene/`）。`AssetLifecycleManager` 按 `(AssetUid, ResourceKind)` 维护强引用计数 `ref_count`、`pin_count`、状态 `AssetResidencyState`、估算 CPU/GPU 字节与最近活跃帧号。所有流送段、实体渲染组件、`AssetGroup` 与编辑器预览通过 `AssetLease` 声明驻留需求；引用归零且未 Pin 时进入宽限队列（`zero_ref_since_frame`），并在途请求立即发出 `LifecycleAction::CancelLoad`。
- **软引用与加载模式**：`SoftAssetRef<T>` 保留打包与分析可达性但不进入启动强拉闭包；ECS 组件 `falx.load_mode`（`AssetLoadMode`，定义于 [streaming.rs](../../../engine/runtime/scene/components/streaming.rs)）支持三种语义：
  - `auto`（默认）：仅活跃流送盒内且 `Visible(true)` 的实体建立重资产租约，默认隐藏实体（如未打开的图鉴角色）首屏为 0 字节重资产请求；
  - `always_resident`：无论位于哪个域均进入常驻加载，挂载即建立租约（忽略隐藏状态），用于需零延迟瞬时显示的玩法对象；
  - `on_demand`：仅当 Gameplay `AssetGroup` 或脚本显式预载时建立租约。
- **平台预算与回收策略**：`settings/render.toml` 支持可选 `[streaming.budget.{default,pc,web,android}]` 配置 `soft_vram_bytes`、`hard_vram_bytes`、`soft_cpu_bytes`、`hard_cpu_bytes`、`grace_ttl_frames` 与 `max_evictions_per_frame`，打包时随 `boot.json` 下发至四端播放器。每帧 `pump_evictions` 按宽限 TTL 或 Soft/Hard 水印执行 LRU 淘汰（超 Hard 水印忽略 TTL 立即淘汰，仍受每帧上限平滑限流）；`load_scene` 切图或 `GameplayContext::evict_unused_now()` 立即回收旧场景全部零引用资源。
- **单 UID CPU/GPU 卸载与 `PbrRenderer::sync_gpu_residency()`**：
  - [assets.rs](../../../engine/runtime/scene/assets.rs) 提供 `AssetStore::evict_uid(kind, uid)`，清除非内置资产载荷同时保持槽位稳定与版本号严格单调递增；
  - [pipeline.rs](../../../engine/runtime/render/pipeline/pipeline.rs) 暴露 `PbrRenderer::sync_gpu_residency()`，由 Web / Windows / Android / 编辑器宿主每帧将 `residency` 的预上传队列与淘汰队列同步至 [resource.rs](../../../engine/runtime/render/resource/resource.rs) 中的 `GpuResourceCache`；淘汰对象进入 `GpuRetireQueue`（延后 `IN_FLIGHT_FRAMES = 3` 帧经 `advance_frame` 安全释放），同步精确失效受影响的 `@group(1)` BindGroup，并通过 `GpuResidencyEvent::{Ready, Evicted}` 回写生命周期管理器；
  - [heap.rs](../../../engine/runtime/render/material/heap.rs) 中的 `MaterialBindGroupCache` / `MaterialHeap` 在材质淘汰时将 qword 块归还分级 `free_lists`，供后续材质 O(1) 复用而不重建全局 SSBO；
  - [sync.rs](../../../engine/runtime/render/sync.rs) 扩展 `RenderStateDelta::RemoveEntity(Entity)`，段卸载或实体销毁时彻底清理 `RenderScene.transforms` 与代理表，消除残留泄漏。
- **多阶段异步状态机、取消与解除 Web 16 MiB 上限**：
  - [streamer.rs](../../../engine/runtime/fileloader/streamer.rs) 状态机为 `Unloaded -> Queued -> Fetching -> Decoded -> CpuReady -> GpuReady -> Evicting / Failed`，分配单调 `RequestTicket`；`Required` 资产失败时永不误报 `is_settled()`，取消或过时票据的晚到结果直接丢弃；
  - [native_stream.rs](../../../engine/runtime/fileloader/native_stream.rs) 提供 `StreamCommand::{LoadScene, Enqueue, Cancel}` 与 `stream_world_with_commands`；
  - [file-system.js](../../../engine/launchers/web/host/file-system.js) 与 [platform.rs](../../../engine/runtime/platform/platform.rs) 通过 `4 MiB` 分片 `fs_copy_chunk` 将响应拷贝至 Wasm 线性内存（单文件上限提升至 `128 MiB`），同时在 `AbortController` 上接入请求取消。

## Layer 2：显式层级域、通用 `Section Box` 与纯数值距离分桶

### 纯二进制格式与三阶段协议

- [world_format.rs](../../../engine/runtime/fileloader/world_format.rs) 仅承载无逻辑耦合的 `FLXWLD01`（`WorldManifest` v2）与 `FLXSEC01`（`SectionAsset` v2）线协议与编解码器；`SectionBoxDesc` 以统一的 `section_id`、`label`、`always_loaded`、`is_manual`、`bucket_range`、包围盒和加载/卸载距离表达全部流送盒，彻底解除运行期与 `SubLevel` 的耦合；`GroupDesc` 新增 `parent_group_id: Option<u32>` 支持任意深度多级 HLOD 链并在加载期执行无环校验。
- **Stage 1（WorldManifest + Persistent）**：进入分区世界时仅加载 `FLXWLD01` 空间目录、常驻 `Section 0`（`Persistent` 域及 `LoadMode::AlwaysResident` 实体）以及标记 `always_loaded = true` 的手动 `Section Box`；未配置 `[world_partition]`、`falx.section_box` 或 `falx.level_ref` 的存量 `.scene.toml` 自动走零迁移单场景路径。
- **Stage 2（轻量 `SectionAsset`）**：相机接近某个 `Section Box` 或收到手动 Pin 时下载对应 `FLXSEC01`，经 `World::mount_section` 以 `(SectionId, u32)` 作用域增量生成轻量 ECS 实体与统一 `LodCutNode`，**零重型 Mesh/Texture 加载**；离开退场滞回距且安全闭环后由 `World::unmount_section` 与 `despawn_entity_tree` 清理实体、释放租约并移除渲染变换槽。
- **Stage 3（逐档重资产流送）**：同一实体的 `LOD0 / LOD1 / LOD2` 保持单一 ECS 实体身份，由 `step_world_streaming()` 驱动 [lod_cut.rs](../../../engine/runtime/scene/streaming/lod_cut.rs) 按距离或屏幕占比逐档预载，并在远离高精档后提前释放 `LOD0` 租约（粗 LOD 继续显示，`LOD0` 显存提前淘汰）。

### 显式层级域、零组件类型猜测与模块化离线分区器

- **彻底移除隐式组件类型猜测**：离线分区器拆分为 4 个单一职责模块——[partition.rs](../../../engine/tools/resource-build/partition/partition.rs)（门面）、[collect.rs](../../../engine/tools/resource-build/partition/collect.rs)（显式域归类与 `falx.level_ref` 递归展开）、[bucketing.rs](../../../engine/tools/resource-build/partition/bucketing.rs)（纯数值距离分桶，复用 [partition_math.rs](../../../engine/runtime/scene/streaming/partition_math.rs)）与 [groups.rs](../../../engine/tools/resource-build/partition/groups.rs)（多级 `falx.lod` 拓扑校验）。
- 场景作者通过 [streaming.rs](../../../engine/runtime/scene/components/streaming.rs) 中的 5 个核心持久化组件显式组织空间与 LOD：
  - `falx.section_box`（`SectionBoxSpec`）：支持三种域模式——`persistent`（常驻域，子树进入 `Section 0`）、`auto_partition`（默认流送域 `Streaming`，子树内**一切实体**包括局部点光源、区域触发脚本与局部 UI 均按 `lod_range` 或 `light.range` 归入对应数值距离桶，绝不强行塞入 `Section 0`）与 `manual`（手动聚合为一个独立 `Section Box`，支持 `always_loaded`、`bounds_override` 与显式加载/卸载距离）；
  - `falx.level_ref`（`LevelRefSpec`）：纯逻辑子关卡场景引用（可复用独立 `.scene.toml` 并叠加 `data_layers`），Cook 期递归展开并拒绝循环引用；子关卡无需自带环境或全局光，挂载后自然复用主关卡 `Persistent` 域的光照与环境；
  - `falx.lod`（`LodSpec`）：统一取代旧 `falx.lod_group` 与 `falx.hlod_proxy`，同时表达 `lod_range`、可选多档 `levels`/`entry_lod` 以及多级 HLOD 链字段 `represents_group` / `parent_group` / `split_threshold` / `bounds_override`；
  - `falx.data_layers` 与 `falx.load_mode`：动态内容层与实体驻留模式。
- 数值距离桶通过 `[world_partition]` 配置严格递增的 `StreamingBucketConfig { max_range, cell_size, preload_margin, hysteresis }`，默认 `[64, 128, 256, 512, 1024]` 米 + 常驻 `Section 0`，支持 `XZ`（默认）或 `XYZ` 空间轴；三档依赖分类（`startup` / `initial_stream` / `all_package`）集中于 [dependency.rs](../../../engine/runtime/scene/streaming/dependency.rs)。

## Layer 3：统一扁平 `LodCutNode` 与多级父门控零闪烁原子切分

- [lod_cut.rs](../../../engine/runtime/scene/streaming/lod_cut.rs) 与 [streaming.rs](../../../engine/runtime/scene/streaming/streaming.rs)（统一入口 `step_world_streaming()`）不构建任何运行时 HLOD 树结构：普通单体多档 LOD、中间层 `HLOD0`（同时设置 `represents_group = Some(G0)` 与 `parent_group = Some(G1)`）与顶层 `HLOD1` 统一投影为扁平 ECS 组件 `LodCutNode`（保留 `MeshRenderFlags` 防止换网格覆盖阴影/光照图/层掩码），多物体聚合组统一汇总为按拓扑序排列、O(1) 索引的 `GroupResidencyTable`。
- Cook 期 `groups.rs` 强制校验 `represents_group` 唯一、`parent_group` 非孤儿、组内成员非空且多级链无环，且**仅将直接子成员的入场档 `entry_lod` 计入 `total_children`**（`64m` 近景道具与近距 `LOD0` 绝不阻塞远景 HLOD 切入）。
- **多级自顶向下父门控 + 零黑洞、零双绘、零闪烁协议**：
  - 进场：父级组已切分（或无父级）且相机越过 `enter_threshold`（或收到手动 Pin），且 `ready_children == total_children`（全部子成员入场档经 `PbrRenderer::sync_gpu_residency()` 预上传达 `GpuReady`）时，唯一滞回锁存位 `is_split` 才原子翻转为 `true`；
  - 退场：相机退过 `exit_threshold` 且无手动 Pin（且无子级仍锁定），且当前 HLOD 自身 `self_ready == true` 时才原子翻回 `false`；若 HLOD 曾被显存淘汰，系统保持 `is_split = true` 并拉起 `wants_proxy_reload` 高优先级重载直至 `GpuReady` 再安全合并；
  - 中间层节点显示条件精确为 `parent_allows && !self_is_split`，单物体高档未就绪时无缝回退当前已 `GpuReady` 的最细档，确保四端行为 100% 确定一致。

## Gameplay API、编辑器 `Streaming` 工作台与 `falx-cli analyze`

- **Gameplay 控制接口**：[api.rs](../../../engine/runtime/gameplay/api.rs) 暴露 `preload_group`、`release_group`、`group_progress`、`is_group_gpu_ready`、`set_data_layer`、`pin_section`、`unpin_section`、`pin_section_by_label`、`unpin_section_by_label`、`set_streaming_source` 与 `evict_unused_now`。
- **编辑器层级域与统一 `Streaming` 工作台**：
  - [HierarchyPanel.tsx](../../../engine/editor/ui/src/panels/HierarchyPanel.tsx) 识别并高亮展示 `Persistent`、`Streaming`、`SectionBox` / `Box·Always`、`LevelRef` 与 `HLOD` 节点，并在 `+ 添加` 菜单及右键菜单支持直接创建 `Persistent Section`、`Streaming 域` 与 `Manual Section Box`；
  - [editor_service.rs](../../../engine/editor/service/editor_service.rs)、[editor_web.rs](../../../engine/editor/web/editor_web.rs) 与 [streaming.rs](../../../engine/launchers/editor-win/streaming.rs) 将视口相机注册为 `WORLD_MAIN` 的 `StreamingSource`（与 `WORLD_PLAY` 完全隔离），通过 Web 与 Windows 共用的 [StreamingPanel.tsx](../../../engine/editor/ui/src/panels/StreamingPanel.tsx) 与 [streamingStore.ts](../../../engine/editor/ui/src/core/streamingStore.ts) 统一管理 `Section Box`（含 `Always`/`Manual` 标识、Pin/Unpin/Unload）、多级 HLOD 切分组（展示 `parent_group_id` 链）、DataLayer 开关、CPU/VRAM 预算水位条、立即回收按钮与 `Analyze` 报告；
  - Safe-Save 不变量：对显式 `falx.level_ref` 子场景仅在被实际编辑时才写回，未加载子场景原文件零触碰；对自动分桶单场景始终以源文档全量实体为持久化真相源，绝不丢失未流送区域实体。
- **包体与依赖分析 CLI**：[analyze.rs](../../../engine/tools/cli/analyze.rs) 提供 `falx-cli analyze --project <dir> [--platform web|pc|android] [--json]` 及编辑器服务端 `/api/project/analyze`，基于显式 `Persistent` 域与 `always_loaded` 盒精确统计首屏必载/初始流送/隐藏延迟字节、数值距离分桶与 DataLayer 占比、重复内容哈希、孤儿资产与 `> 16 MiB` 超大单资产告警。

## 基准实测与四端验证汇总

### 1. `examples/starfall-front`（存量非分区大工程首屏过滤分析）

通过 `falx-cli analyze --project examples/starfall-front --platform web` 实测（未修改场景源文件）：

| 指标 | 实测数值 |
| --- | --- |
| 可达资产总数 | `1,067` |
| 全量 Cooked / 未压缩体积 | `393.40 MiB` / `1,331.74 MiB` |
| 首屏必载（`Startup Required`） | `12.25 MiB` |
| 初始流送（`Initial Stream`，仅可见首页 + UI/行为） | `25.96 MiB` |
| 隐藏图鉴与延迟资产节省（`Hidden/Deferred Saved`） | **`367.44 MiB`（93.4%）** |
| 重复内容哈希组 / 孤儿资产检出 | `28` 组 / `820` 个 |

### 2. `examples/world-streaming-demo`（显式域 + 多级 HLOD + `falx.level_ref` 基准）

[world-streaming-demo](../../../examples/world-streaming-demo/project.toml) 使用显式 `Persistent`（环境、太阳光、主相机、地表、漫游控制器与预热隐藏信标）与 `Streaming` 域，内置 `[64, 128, 256, 512, 1024]` 米五档数值距离桶、两级 HLOD 链（`WorldDistrict_HLOD1 [group 100]` → `CentralTower_HLOD0 [group 10]` / `OutpostEast_HLOD0 [group 20]` / `OutpostWest_HLOD0 [group 30]` → 3 档 `CentralTower_Detail` 及两个无灯光 `falx.level_ref` 子关卡）、`64m` 近景道具、`night_lights` / `outpost_detail` 双 `DataLayer`、隐藏 `Auto` 展示实体，以及确定性漫游脚本 [world_tour.rs](../../../examples/world-streaming-demo/gameplay/world_tour.rs)。通过 `falx-cli analyze --project examples/world-streaming-demo --platform web` 实测产出 `35` 个可达资产、零重复、零孤儿、`14` 个按 5 档数值桶分布的流送 `Section Box`（`64m: 4` / `128m: 3` / `256m: 3` / `512m: 3` / `1024m: 1`）。

## 相关文档与代码索引

- 规格文档：[流送架构、资产驻留与纯 ECS 分层解耦规格](../../scope/2026-12-26-streaming-architecture-and-ecs-decoupling.md) · [资源生命周期管理与世界流送分区规格](../../scope/2026-12-25-resource-lifecycle-and-world-streaming.md)
- 相关 Wiki：[公共架构与数据流](architecture.md) · [ECS 入门与实现指南](ecs.md) · [资源加载流程、优化与多平台处理](asset-loading.md) · [实施阶段与路线图](roadmap.md)
- 核心代码：[residency.rs](../../../engine/runtime/residency/residency.rs) · [world_format.rs](../../../engine/runtime/fileloader/world_format.rs) · [components/streaming.rs](../../../engine/runtime/scene/components/streaming.rs) · [scene/streaming/streaming.rs](../../../engine/runtime/scene/streaming/streaming.rs) · [lod_cut.rs](../../../engine/runtime/scene/streaming/lod_cut.rs) · [partition.rs](../../../engine/tools/resource-build/partition/partition.rs) · [analyze.rs](../../../engine/tools/cli/analyze.rs) · [StreamingPanel.tsx](../../../engine/editor/ui/src/panels/StreamingPanel.tsx)
