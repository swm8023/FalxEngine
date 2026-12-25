> 摘要：本页记录 FalxEngine 三层统一资源生命周期管理与世界流送分区架构，涵盖确定性 `AssetLease` 引用计数与 CPU/VRAM 预算 LRU 淘汰、帧安全 `GpuRetireQueue` 与全局 `MaterialHeap` 分级空块复用、多阶段异步状态机与浏览器 `4 MiB` 分片读取、三阶段纯数值距离分桶协议（`FLXWLD01` / `FLXSEC01`）、扁平无树化 `LodCutNode` 与 `GroupResidencyTable` 零闪烁原子切分、`falx-cli analyze` 依赖分析工具、编辑态 `Streaming` 工作台与四端（含云包）全链路验证。

# 资源生命周期与世界流送分区架构

FalxEngine 将资产驻留控制（Layer 1）、空间分桶与增量世界挂载（Layer 2）以及无树化物体 LOD / 远景 Level Proxy（HLOD）零闪烁切分（Layer 3）统一在同一套 ECS 与二进制流送协议中，同时保持既有单 `.scene.toml` 工程的零迁移兼容（运行于常驻 `Section 0`）。完整设计决策见[资源生命周期管理与世界流送分区规格](../../scope/2026-12-25-resource-lifecycle-and-world-streaming.md)。

## 三层架构与数据流

```mermaid
flowchart TB
    Build["falx-build / falx-cli\n数值距离分桶 + SubLevel 展开 + group_id 闭环校验 + analyze"] --> Proto["FLXWLD01 WorldManifest\n+ FLXSEC01 SectionAsset (FLXZ0001)"]
    Proto --> Stage1["Stage 1: WorldManifest + Section 0 常驻挂载"]
    Stage1 --> Stage2["Stage 2: StreamingBucketSystem\n按数值桶 (64/128/256/512/1024m) + DataLayer + Pin 增量挂卸载 Section"]
    Stage2 --> Stage3["Stage 3: LodResidencySystem + GroupResidencyTable\n逐档申请/提前释放 AssetLease + 滞回原子互斥 is_split"]
    Stage3 --> L1["Layer 1: AssetLifecycleManager\nAssetLease RefCount + Grace TTL + CPU/VRAM Soft/Hard LRU"]
    L1 --> Stream["AsyncAssetStreamer (RequestTicket 取消 / 必需失败语义)\n+ Web 4 MiB 分片 fs_copy_chunk / Native IoTaskPool"]
    Stream --> Store["AssetStore (单 UID 卸载) -> GpuResourceCache\nVRAM 记账 + GpuRetireQueue (IN_FLIGHT_FRAMES=3) + MaterialHeap Free-List"]
    Store -. "GpuResidencyEvent::Ready / Evicted" .-> Stage3
```

## Layer 1：确定性资源生命周期与预算淘汰

- **无 GC 确定性租约**：[lifecycle.rs](../../../engine/runtime/scene/lifecycle.rs) 中的 `AssetLifecycleManager` 按 `(AssetUid, ResourceKind)` 维护强引用计数 `ref_count`、`pin_count`、状态 `AssetResidencyState`、估算 CPU/GPU 字节与最近活跃帧号。所有流送段、实体渲染组件、`AssetGroup` 与编辑器预览通过 `AssetLease` 声明驻留需求；引用归零且未 Pin 时进入宽限队列（`zero_ref_since_frame`），并在途请求立即发出 `LifecycleAction::CancelLoad`。
- **软引用与加载模式**：`SoftAssetRef<T>` 保留打包与分析可达性但不进入启动强拉闭包；ECS 组件 `falx.load_mode`（`AssetLoadMode`）支持三种语义：
  - `auto`（默认）：仅活跃流送盒内且 `Visible(true)` 的实体建立重资产租约，默认隐藏实体（如未打开的图鉴角色）首屏为 0 字节重资产请求；
  - `always_resident`：所在段挂载即建立租约（忽略隐藏状态），用于需零延迟瞬时显示的玩法对象；
  - `on_demand`：仅当 Gameplay `AssetGroup` 或脚本显式预载时建立租约。
- **平台预算与回收策略**：`settings/render.toml` 支持可选 `[streaming.budget.{default,pc,web,android}]` 配置 `soft_vram_bytes`、`hard_vram_bytes`、`soft_cpu_bytes`、`hard_cpu_bytes`、`grace_ttl_frames` 与 `max_evictions_per_frame`，打包时随 `boot.json` 下发至四端播放器。每帧 `pump_evictions` 按宽限 TTL 或 Soft/Hard 水印执行 LRU 淘汰（超 Hard 水印忽略 TTL 立即淘汰，仍受每帧上限平滑限流）；`load_scene` 切图或 `GameplayContext::evict_unused_now()` 立即回收旧场景全部零引用资源。
- **单 UID CPU/GPU 卸载与安全延迟销毁**：
  - [assets.rs](../../../engine/runtime/scene/assets.rs) 提供 `AssetStore::evict_uid(kind, uid)`，清除非内置资产载荷同时保持槽位稳定与版本号严格单调递增；
  - [resource.rs](../../../engine/runtime/render/resource/resource.rs) 中的 `GpuResourceCache` 为 `GpuMesh`/`GpuTexture`/`GpuIbl` 记录 VRAM 字节数，淘汰对象进入 `GpuRetireQueue`（延后 `IN_FLIGHT_FRAMES = 3` 帧经 `advance_frame` 安全释放），同步精确失效受影响的 `@group(1)` BindGroup，并通过 `GpuResidencyEvent::{Ready, Evicted}` 回写生命周期管理器；
  - [heap.rs](../../../engine/runtime/render/material/heap.rs) 中的 `MaterialBindGroupCache` / `MaterialHeap` 在材质淘汰时将 qword 块归还分级 `free_lists`，供后续材质 O(1) 复用而不重建全局 SSBO；
  - [sync.rs](../../../engine/runtime/render/sync.rs) 扩展 `RenderStateDelta::RemoveEntity(Entity)`，段卸载或实体销毁时彻底清理 `RenderScene.transforms` 与代理表，消除残留泄漏。
- **多阶段异步状态机、取消与解除 Web 16 MiB 上限**：
  - [streamer.rs](../../../engine/runtime/fileloader/streamer.rs) 状态升级为 `Unloaded -> Queued -> Fetching -> Decoded -> CpuReady -> GpuReady -> Evicting / Failed`，分配单调 `RequestTicket`；`Required` 资产失败时永不误报 `is_settled()`，取消或过时票据的晚到结果直接丢弃；
  - [native_stream.rs](../../../engine/runtime/fileloader/native_stream.rs) 提供 `StreamCommand::{LoadScene, Enqueue, Cancel}` 与 `stream_world_with_commands`；
  - [file-system.js](../../../engine/launchers/web/host/file-system.js) 与 [platform.rs](../../../engine/runtime/platform/platform.rs) 通过 `4 MiB` 分片 `fs_copy_chunk` 将响应拷贝至 Wasm 线性内存（单文件上限提升至 `128 MiB`），彻底解除原 `16 MiB` 硬报错，同时在 `AbortController` 上接入请求取消。

## Layer 2：三阶段加载与纯数值距离分桶

### 三阶段二进制协议与零迁移兼容

- [world_streaming.rs](../../../engine/runtime/fileloader/world_streaming.rs) 新增 `FLXWLD01`（`WorldManifest`）与 `FLXSEC01`（`SectionAsset`），沿用 `FLXZ0001` 无损 zstd 封装、`.fpak` v3 与云包对象内容寻址，不破坏既有 `FLXSCN03` 场景。
- **Stage 1（WorldManifest）**：进入分区世界时仅加载 `FLXWLD01` 空间目录与常驻 `Section 0`（相机、全局光源、环境、控制器、UI 与 `AlwaysResident` 实体）；未配置 `[world_partition]` 或 `falx.sub_level` 的存量 `.scene.toml` 自动走零迁移单场景路径。
- **Stage 2（轻量 SectionAsset）**：相机接近某个分桶盒或用户手动 Pin 时下载对应 `FLXSEC01`，经 `World::mount_section` 以 `(SectionId, u32)` 作用域增量生成轻量 ECS 实体与 `LodCutNode`，**零重型 Mesh/Texture 加载**；离开退场滞回距且安全闭环后由 `World::unmount_section` 与 `despawn_entity_tree` 清理实体、释放租约并移除渲染变换槽。
- **Stage 3（逐档重资产流送）**：同一实体的 `LOD0 / LOD1 / LOD2` 保持单一 ECS 实体身份，由 `step_lod_residency_and_cut` 按距离或屏幕占比逐档预载并在远离高精档后提前释放 `LOD0` 租约（粗 LOD 继续显示，`LOD0` 显存提前淘汰）。

### 纯数值距离分桶与双 Authoring 入口

- 放弃硬编码 `Near / Mid / Far` 分组，在 `.scene.toml` 通过 `[world_partition]` 配置严格递增的数值距离桶 `StreamingBucketConfig { max_range, cell_size, preload_margin, hysteresis }`，默认 `[64, 128, 256, 512, 1024]` 米 + 常驻 `Section 0`，支持 `XZ`（默认）或 `XYZ` 空间轴。
- [world_partition.rs](../../../engine/tools/resource-build/world_partition.rs) 在 Cook 期以**根实体子树**为原子单元计算合并世界 AABB 与 `max_range`，向上匹配最小数值桶（例如 `64m` 道具入 `64m` 桶、`200m` 建筑入 `256m` 桶、`800m` Proxy 入 `1024m` 桶），并将每盒的实际流送半径收紧为 `actual_max_entity_range.min(bucket.max_range) + preload_margin`。
- 支持两种 authoring 入口与五类持久化组件（注册于 [fields.rs](../../../engine/runtime/ecs/fields.rs)）：
  - `falx.sub_level`：主场景引用独立子 `.scene.toml`，支持 `partition_buckets = true` 对子场景内部实体同样按数值距离拆桶、叠加 `data_layers` 与可选远景 `proxy_mesh` / `proxy_scene`；
  - `falx.lod_group`：多档 LOD 网格/材质、阈值、`hysteresis_ratio`、`preload_margin_ratio`、`replaces_group` 与 `entry_lod`；
  - `falx.hlod_proxy`：独立远景静态代理实体的 `group_id`、`own_bounds`、`split_threshold`、`max_range` 与可选多级链式 `next_*`；
  - `falx.data_layers` 与 `falx.load_mode`：动态内容层与实体驻留模式。

## Layer 3：扁平无树化 `LodCutNode` 与零闪烁原子切分

- [streaming.rs](../../../engine/runtime/scene/streaming.rs) 不构建任何运行时 HLOD 树结构：普通多档 `LodGroup` 实体与远景 `HlodProxy` 实体统一投影为扁平 ECS 组件 `LodCutNode`，多物体聚合替换组统一汇总为按 `group_id` $O(1)$ 索引的扁平数组 `GroupResidencyTable`。
- Cook 期强制校验 `group_id` 无环且细级绑定合法，且**仅将中景替换成员的入场档 `entry_lod` 计入 `total_children`**（`64m` 近景道具与近距 `LOD0` 绝不阻塞远景 Proxy 切入）。
- **零黑洞、零双绘、零闪烁协议**：
  - 进场：相机越过 `enter_threshold`（或收到手动 Pin）且 `ready_children == total_children`（全部替换成员入场档已由渲染器通过 `PbrRenderer::apply_streaming_gpu_ops` 预上传达 `GpuReady`）时，唯一滞回锁存位 `is_split` 才原子翻转为 `true`；
  - 退场：相机退过 `exit_threshold` 且无手动 Pin 时，仅当粗级 Proxy `self_ready == true` 才将 `is_split` 原子翻回 `false`；若 Proxy 曾被显存淘汰，系统保持 `is_split = true` 并拉起 `wants_proxy_reload` 高优先级重载 Proxy 直至 `GpuReady` 再切回；
  - 粗级读 `!is_split`、细级读 `is_split`，单物体高档未就绪时无缝回退当前已 `GpuReady` 的最细档，确保四端行为 100% 确定一致。

## Gameplay API、编辑器 `Streaming` 工作台与 `falx-cli analyze`

- **Gameplay 控制接口**：[api.rs](../../../engine/runtime/gameplay/api.rs) 暴露 `preload_group`、`release_group`、`group_progress`、`is_group_gpu_ready`、`set_data_layer`、`pin_sub_level`、`unpin_sub_level`、`set_streaming_source` 与 `evict_unused_now`。
- **编辑器编辑态流送与安全保存**：
  - [editor_service.rs](../../../engine/editor/service/editor_service.rs)、[editor_web.rs](../../../engine/editor/web/editor_web.rs) 与 [streaming.rs](../../../engine/launchers/editor-win/streaming.rs) 将视口相机注册为 `WORLD_MAIN` 的 `StreamingSource`（与 `WORLD_PLAY` 完全隔离），通过 Web 与 Windows 共用的 [StreamingPanel.tsx](../../../engine/editor/ui/src/panels/StreamingPanel.tsx) 与 [streamingStore.ts](../../../engine/editor/ui/src/core/streamingStore.ts) 提供流送模式开关、分桶/SubLevel 列表、一键手动 Pin/Unpin/Unload（自动触发远景 Proxy 让位）、DataLayer 开关、CPU/VRAM 预算水位条、立即回收按钮与 `Analyze` 依赖构成视图。
  - 保存工程时：对显式 `SubLevel` 仅写回存在编辑修改且已加载的子场景文件，未加载 SubLevel 原文件完全不触碰；对自动分桶单场景始终以源文档全量实体为持久化真相源，绝不丢失未流送区域实体。
- **包体与依赖分析 CLI**：[analyze.rs](../../../engine/tools/cli/analyze.rs) 提供 `falx-cli analyze --project <dir> [--platform web|pc|android] [--json]` 及编辑器服务端 `/api/project/analyze`，输出全工程资产 DAG、首屏必载/初始流送/隐藏延迟字节、数值距离分桶与 SubLevel/DataLayer 占比、重复内容哈希、孤儿资产与 `> 16 MiB` 超大单资产告警。

## 基准实测与四端验证汇总（2026-12-25）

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

### 2. `examples/world-streaming-demo`（四端 + 云包全链路基准）

[world-streaming-demo](../../../examples/world-streaming-demo/project.toml) 包含 `[64, 128, 256, 512, 1024]` 米数值分桶、中央塔 `800m` 远景 Proxy + `200m` 3 档 `LodGroup`（`LOD0/1/2`）、`64m` 近景道具、东/西双显式 `SubLevel`（各自自动拆桶并合成远景 Proxy）、`night_lights` / `outpost_detail` 双 `DataLayer`、隐藏 `Auto` 展示实体与 `AlwaysResident` 预热实体，以及确定性漫游脚本 [world_tour.rs](../../../examples/world-streaming-demo/gameplay/world_tour.rs)。

| 平台 / 产物 | 分区与容器校验 | 硬件 / 运行时验证结果 |
| --- | --- | --- |
| **WebGPU 完整包** | `game.fpak`（target `1`，35 项）：`1 × FLXWLD01` + `14 × FLXSEC01`，`boot.json` 含 `world_manifests` 与 Web 预算（`soft_vram = 256 MiB`） | `falx-cli export --platform web` 构建与打包通过；浏览器 `20 MiB` 分片 `fs_copy_chunk` 与取消单测通过 |
| **Cloud 云包（Web）** | 签名 `web.manifest`（`6,758 B`）发布 `34` 个独立内容寻址对象（含 `1 × FLXWLD01` + `14` 个逐桶 `FLXSEC01` 按需对象） | `falx-cli build-cloud --platform web` 通过 |
| **Windows DX12** | `game.fpak`（target `2`，34 项）：`1 × FLXWLD01` + `14 × FLXSEC01`，PC 预算（`soft_vram = 512 MiB`） | RTX 5070 `--verify-gpu` 与 `--verify-offscreen` 通过（`unique_colors=41 frames_differ=true warmed=true`，`WORLD_STREAMING_TOUR` 正常推进，`mounted_boxes=3`，零验证错误） |
| **Windows PC Vulkan** | `game.fpak`（target `4`，34 项）：`1 × FLXWLD01` + `14 × FLXSEC01`，PC 预算（`soft_vram = 512 MiB`） | RTX 5070 `--verify-gpu` 与 `--verify-offscreen` 通过（`unique_colors=41 frames_differ=true warmed=true`，与 DX12 像素数及挂载盒数完全一致） |
| **Android ARM64 Vulkan APK** | 签名 APK `assets/game.fpak`（target `3`，34 项）：`1 × FLXWLD01` + `14 × FLXSEC01`，Android 预算（`soft_vram = 192 MiB`），`libfalx_android.so` 16 KiB 对齐 | `falx-cli export --platform android` 构建、对齐与签名校验通过 |

## 相关文档与代码索引

- 规格文档：[资源生命周期管理与世界流送分区规格](../../scope/2026-12-25-resource-lifecycle-and-world-streaming.md)
- 相关 Wiki：[公共架构与数据流](architecture.md) · [资源加载流程、优化与多平台处理](asset-loading.md) · [实施阶段与路线图](roadmap.md)
- 核心代码：[lifecycle.rs](../../../engine/runtime/scene/lifecycle.rs) · [streaming.rs](../../../engine/runtime/scene/streaming.rs) · [world_streaming.rs](../../../engine/runtime/fileloader/world_streaming.rs) · [world_partition.rs](../../../engine/tools/resource-build/world_partition.rs) · [analyze.rs](../../../engine/tools/cli/analyze.rs) · [StreamingPanel.tsx](../../../engine/editor/ui/src/panels/StreamingPanel.tsx)
