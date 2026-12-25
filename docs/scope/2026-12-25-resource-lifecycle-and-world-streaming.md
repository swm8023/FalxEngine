> 由 scope skill 于 2026-12-25 生成
> 状态：已批准 2026-12-25
> 读者：实施 Agent 与审阅者

# 资源生命周期管理与世界流送分区架构

## 目标

当前 FalxEngine 的资源管理与场景加载体系在大场景与多地图实战（如 `examples/starfall-front` 与 `examples/college-office`）中存在六类结构性缺口：[streamer.rs](../../engine/runtime/fileloader/streamer.rs) 在收到 `SceneAsset` 后无条件把全部实体依赖（含 `Visible(false)` 隐藏图鉴实体）一次性塞进队列，造成首页白拉 78 MiB+ 冗余数据；状态机仅止步于 CPU `Loaded` 而缺少 `GpuReady` 屏障与在途请求取消；[assets.rs](../../engine/runtime/scene/assets.rs) 的 `AssetStore` 与 [cache.rs](../../engine/runtime/render/cache.rs) 的 `GpuResourceCache` 只有写入与纹理上传后丢弃 CPU 载荷，没有引用计数、单资产卸载、`MaterialLayoutPool` 空槽复用或 CPU/VRAM 预算淘汰，跨地图切换或远离区域后显存只增不减；[cooked.rs](../../engine/runtime/fileloader/cooked.rs) 的 `SceneAsset` 与 [scene.rs](../../engine/runtime/scene/scene.rs) 的 `World::from_scene_asset` 仅支持单片整世界替换，且销毁实体时 [sync.rs](../../engine/runtime/render/sync.rs) 不会清理 `RenderScene.transforms` 残留；[platform.rs](../../engine/runtime/platform/platform.rs) 对浏览器宿主响应硬编码 `16 MiB` 上限且缺少依赖/包体分析工具；编辑器编辑态尚不支持按视口相机流送与手动固定大世界区域。

本次改造统一建立 **Layer 1 确定性资源生命周期（P0-3）+ Layer 2 三阶段数值距离分桶流送 + Layer 3 无树化 LOD / 远景 Level Proxy（HLOD）协同体系**：在不破坏既有单 `.scene.toml` 零迁移兼容的前提下，把“世界空间目录 → 轻量实体与 LOD 元数据 → 逐档重资产流送”彻底解耦；通过纯数值距离分桶（如 `64m / 128m / 256m / 512m / 1024m` + 常驻 `Section 0`）隔离不同视距物体的加载时机；以扁平 ECS `LodCutNode` 与 `GroupResidency` 锁存表消除异步流送黑洞与边界闪烁；打通 CPU/GPU 确定性引用计数、宽限队列、平台预算 LRU 淘汰、帧安全 GPU 销毁、编辑态流送面板与四端（WebGPU / Windows DX12 / Windows PC Vulkan / Android Vulkan 含云包）一致行为。

## 决策基线

### 需求决策

- **三层统一架构与分阶段交付边界**：以本 spec 统一锁定三层契约并分里程碑实施——**Layer 1（资源生命周期、软引用、状态机、预算淘汰、解除 16 MiB 限制与包体分析）→ Layer 2（三阶段加载、数值距离分桶与 World 增量挂卸载）→ Layer 3（无树化物体 LOD + 显式远景 Level Proxy / HLOD 原子切换 + 编辑器 `Streaming` 面板）**。
- **严格三阶段加载（挂载 Level 不拉全量 LOD 资源）**：
  - **Stage 1（World Manifest）**：进入世界时常驻加载，仅保存数值距离分桶、SubLevel 与 DataLayer 空间目录。
  - **Stage 2（`SectionAsset` 实体与 LOD 元数据）**：进入盒加载距或手动 Pin 时下载并增量挂载轻量 ECS 实体与 `LodCutNode` / `SoftAssetRef` 路由信息，**零重型 Mesh/Texture 加载**。
  - **Stage 3（逐档重资产流送与提前回收）**：单物体的多级 `LOD0 / LOD1 / LOD2` 归属**同一个 ECS 实体**（保证变换、行为脚本、物理、动态材质与选中态身份唯一不撕裂），由流送系统按相机距离/屏幕占比与预载提前量逐档申请和提前释放 `AssetLease`（远离后实体仍显示粗 LOD，高精 `LOD0` 显存可提前淘汰）。
- **纯数值距离分桶与双 authoring 入口**：
  - 既有单 `.scene.toml` 零迁移作为常驻 `Section 0` 运行，所有存量样例行为不回退。
  - 不使用硬编码 `Near / Mid / Far` 语义分组，改用项目可配置的**有序数值距离桶**（默认 `[64, 128, 256, 512, 1024]` 米 + 常驻 `Section 0`），Cook 期按每个实体（或 Proxy）的最远活跃距 `max_range` 自动向上匹配最小分桶（例如 `64m` 道具入 `64m` 桶、`200m` 建筑入 `256m` 桶、`800m` 远景 Proxy 入 `1024m` 桶）。
  - 同时支持**显式 `SubLevel`（主场景通过组件引用独立子 `.scene.toml`）**与**单场景开启自动空间分桶**两种 authoring 方式；显式 `SubLevel` 在 Cook 期同样支持按内部实体 `max_range` 自动拆桶，确保混放 `64m` 道具与 `200m` 建筑时不提前下载近景元数据。
- **无树化 LOD / HLOD 协同与零闪烁约束**：
  - 物体级多档 LOD 与多物体聚合的远景 `Level Proxy / HLOD` 共用同一套扁平 `own/next` 切分契约，不构建运行时树结构；多物体聚合 Proxy 作为独立静态代理实体按自身远景视距进入更大数值桶，其替换组仅绑定真正替换它的中景实体及**入场 LOD 档位**（绝不被近景 `64m` 道具或近距 `LOD0` 阻塞切换）。
  - 无论异步加载耗时、DataLayer 动态开关还是编辑器手动 Pin，粗细两级切换严禁出现瞬时黑洞、双重绘制或边界闪烁；高精 LOD 未就绪时自动回退至当前已 `GpuReady` 的最细档。
- **软引用、隐藏实体、失败语义与预算保护**：
  - 引入 `SoftAssetRef<T>`、`AssetGroup` 与实体级 `LoadMode`（`Auto` / `AlwaysResident` / `OnDemand`）：`Auto` 仅对活跃流送盒内且 `Visible(true)` 的实体建立重型渲染资产租约（隐藏实体默认不拉 Mesh/Texture）；需零延迟瞬时显隐的玩法对象通过 `AlwaysResident` 或 `AssetGroup::preload()` 显式固定。
  - 必需资源（入口场景、Section 0 行为/UI、显式等待的必需 `AssetGroup`）加载失败时必须上报明确错误，严禁误报 `Settled`；非必需流送视觉资产失败时回退占位图或已就绪粗 LOD 并上报诊断指标。
  - 租约归零进入宽限队列（Grace TTL）防抖动；触达平台可配 CPU/VRAM 预算水印按 LRU 淘汰最久未用零引用资源；切主场景（`load_scene`）可立即触发全量零引用回收。
- **编辑器编辑态流送、安全保存与工具链**：
  - Web 与 Windows 编辑器共用独立 `Streaming` 工作台面板：默认以视口相机为 `StreamingSource` 实时流送，支持开关相机流送、查看各 `SubLevel` / 分桶单元 / `DataLayer` 状态、一键**手动 Pin（强行加载）/ Unpin / 强制卸载**、实时观测 CPU/VRAM 预算水位与依赖摘要。
  - 编辑态保存严格保证未加载 `SubLevel` 与未流送区域零数据丢失。
  - 解除 Web 端 `16 MiB` 单响应硬上限，提供 `falx-cli analyze` 输出依赖树、首屏清单、重复/孤儿资产与包体占比 Top-N 报告。
- **双基准四端验收范围**：保持 5 个既有 Git 跟踪样例零迁移通过；以 `examples/starfall-front/` 验证隐藏图鉴首屏零拉取与切图显存回落，并新建 `examples/world-streaming-demo/`（覆盖数值距离分桶、显式 SubLevel、多级物体 LOD、远景 Level Proxy 与 DataLayer）完成 WebGPU、Windows DX12、Windows PC Vulkan、Android ARM64 Vulkan APK 与云包全链路验证。
- **明确不做**：本期不做离线自动网格合并/减面/图集烘焙的 HLOD 编译器（由显式/手工制作的 Proxy 网格或 Proxy 子场景验证全链路）；不做 Unreal 式 OFPA 每实体单文件存储；不做 Nanite 式 128-tri 软光栅 64-bit Visibility Buffer 与本期 GPU Compute Indirect 管线重写（但扁平数据布局保留向 GPU-Driven 剔除与粗粒度硬件 `ClusterChunk` 的平滑演进能力）。

### 技术决策

- **确定性引用计数租约（无 GC）**：在 `falx-runtime` 建立 `AssetLifecycleManager` 与句柄式 `AssetLease`（按 `(AssetUid, ResourceKind)` 维护强引用计数、`pin_count`、`ResidencyState`、最后活跃帧号与估算 CPU/GPU 字节数）；所有流送段、实体组件、`AssetGroup` 与编辑器预览统一通过 `AssetLease` 声明驻留需求，借用 Rust 确定性 Drop / 显式释放语义杜绝 UObject 式 GC 停顿与隐式泄漏。
- **多阶段异步状态机与在途取消**：升级 `AsyncAssetStreamer` 状态为 `Unloaded → Queued(Priority) → Fetching → Decoded → CpuReady → GpuReady → Evicting / Failed`，为在途请求分配单调 `RequestTicket`；当 `AssetLease` 归零或相机远离导致优先级撤回时，Native I/O 池与 Web `AbortController` / 队列可直接取消未开始或丢弃晚到的低优读取，避免无效解压与 GPU 上传。
- **GPU 帧安全延迟销毁与 `MaterialLayoutPool` 空槽复用**：
  - `GpuResourceCache` 记录每个 `GpuMesh`、`GpuTexture`、`GpuIbl` 的估算 VRAM 字节数，淘汰请求进入带帧栅栏的 `GpuRetireQueue`（保留至 `retire_frame + IN_FLIGHT_FRAMES` 后正式释放 RHI 句柄，默认 `IN_FLIGHT_FRAMES = 3`），并同步按受影响纹理/池版本精确失效 `material_groups_v2` 对应 BindGroup。
  - `MaterialLayoutPool` 引入 `free_slots: Vec<u32>` 与单槽版本追踪，材质淘汰时归还槽位而不重建整块 SSBO，新材质优先复用空槽并走现有脏槽区间 `upload_buffer`。
- **三阶段二进制协议与数值距离分桶规则**：
  - 新增 `FLXWLD01`（`WorldManifest`）与 `FLXSEC01`（`SectionAsset`），沿用既有 `FLXZ0001` 无损 zstd 封装、`.fpak` v3 与云包对象内容寻址，保持现有 `FLXSCN*` 完整可读。
  - 数值分桶配置 `StreamingBucketConfig { max_range: f32, cell_size: f32, preload_margin: f32, hysteresis: f32 }` 按 `max_range` 升序排列（默认 `cell_size = max_range` 使每桶相机活动环维持常数级稀疏格数）；每个 Box 的实际流送边界收紧为 `actual_load_range = actual_max_entity_range.min(bucket.max_range) + bucket.preload_margin`、`actual_unload_range = actual_load_range + bucket.hysteresis`。
  - 自动分桶以**根实体子树**为原子单元计算合并 AABB 与 `max_range`（不拆断父子层级），标记 `always_loaded`、全局光/环境/相机、UI 根与未声明空间范围的逻辑实体默认归入 `Section 0 (Persistent)`。
- **ECS 扁平化控制面与 `World` 增量挂载**：
  - 流送控制面全部以 `bevy_ecs` 组件与资源组织：`StreamingSource`、`StreamingBoxState`、`SectionMembership(SectionId)`、`LodCutNode`、`AssetLoadMode`、`DataLayerMembership` 与资源表 `WorldStreamingState`、`GroupResidencyTable`。
  - `World` 补齐 `mount_section` / `unmount_section` / `despawn_entity_tree` 统一入口；`source_id_to_entity` 升级为 `(SectionId, u32) -> Entity`（保留 `SectionId(0)` 兼容查询）；[sync.rs](../../engine/runtime/render/sync.rs) 扩展 `RenderStateDelta::RemoveEntity(Entity)` 同步清理 `RenderScene.transforms` 与代理表，消除实体反复挂卸载带来的矩阵缓存泄漏。
- **无树化 `LodCutNode` + 扁平 `GroupResidency` 锁存表（CPU 并行判定）**：
  - 每个可流送渲染节点携带扁平 `LodCutNode`（自身 `own_bounds/range`、粗级 `next_bounds/range`、`group_id`、`parent_group_id` 与每档 `LodTierRef { mesh, materials, enter_threshold, exit_threshold, preload_margin }`）。
  - 扁平数组 `GroupResidencyTable`（按 `group_id: u32` 索引）由 `GpuReady` / 卸载事件 $O(1)$ 维护 `ready_children`、`total_children`、`self_ready`、`manual_pin_count` 与唯一滞回锁存位 `is_split`；每帧由 CPU ECS 并行系统按滞回公式更新 `is_split`（进场需 `ready_children == total_children`，退场需 `self_ready == true`），粗级读取 `!is_split`、细级读取 `is_split`，无需任何树遍历即可严格保证原子互斥且四端 100% 一致；组件缓冲与 `is_split` 位图布局直接兼容未来 GPU Compute 剔除与粗粒度硬件 `ClusterChunk`。
- **浏览器分片拷贝解除 `16 MiB` 上限**：升级 `platform::browser::Request` 与 `file-system.js` 的 `fs_copy(id, offset, out, len)` 按 `4 MiB` 分片把响应字节拷入 Wasm 线性内存，移除 `16 * 1024 * 1024` 硬报错，同时在 `falx-build` / `falx-cli analyze` 保留可配置的超大单资产预警阈值（默认 `16 MiB` Warning，不阻断合法高精资源）。

## 设计视图

### 功能设计

1. **三阶段按需流送与数值距离分桶体验**
   - **普通小场景零迁移**：未配置 `SubLevel` 或 `[world_partition]` 的现有 `.scene.toml` 行为与目录结构保持不变，全部实体运行在常驻 `Section 0`，并自动享受隐藏实体默认不预载重资产与切图卸载收益。
   - **显式 `SubLevel` 组织**：策划可在主场景实体上添加 `falx.sub_level` 组件指向任意子 `.scene.toml`，配置局部变换偏移、包围盒（可自动估算或手工覆写）、所属 `DataLayer`、`max_range` 及可选远景 `Level Proxy`（代理网格或轻量代理子场景）。
   - **大场景数值距离分桶**：主场景或大型 `SubLevel` 开启 `[world_partition]` 并配置数值距离桶（默认 `64 / 128 / 256 / 512 / 1024` 米）后，Cook 自动将实体按 `max_range` 分入对应桶的稀疏空间盒（例如 `64m` 碎石入 `64m` 桶、`200m` 建筑入 `256m` 桶、`800m` Proxy 入 `1024m` 桶），云包与 Web 端仅按位置增量下载命中桶的轻量 `.fsec` 与所需 LOD 资产。
   - **物体 LOD 与远景 Proxy 无缝衔接**：玩家从远及近移动时，先渲染远景桶内的 `Level Proxy / HLOD`；进入中景桶预载距后仅拉取轻量实体表与中景入场档（如 `LOD2`）重资产；入场档全部 `GpuReady` 后同帧原子隐藏 Proxy、显示中景 `LOD2`；继续靠近再逐档预载并切换 `LOD1 → LOD0`；远离后先释放高精 `LOD0/LOD1` 显存，退过滞回距且确认 Proxy 已 `GpuReady` 后原子切回 Proxy 并卸载中景段。
2. **软引用、隐藏实体、资源分组与 Gameplay API**
   - 场景与行为属性支持声明 `SoftAssetRef<T>`；任何 `MeshRenderer` / `LodGroup` 实体可设置 `LoadMode`（默认 `Auto`：活跃盒内且 `Visible(true)` 时拉取；`AlwaysResident`：所在段活跃即常驻预热；`OnDemand`：仅脚本/分组显式请求时拉取）。
   - 向 `GameplayContext` 与 Rust 系统暴露统一流送与生命周期 API：`preload_group(group)`、`release_group(group)`、`group_progress(group)`、`is_group_gpu_ready(group)`、`set_data_layer(layer, active)`、`pin_sub_level(id)`、`unpin_sub_level(id)`、`set_streaming_source(entity, radius_scale)` 与 `evict_unused_now()`；切地图（`load_scene`）默认自动触发旧地图零引用资产立即回收（常驻与跨图 `AssetGroup` 保留）。
   - 加载进度面板与就绪查询清晰区分 `CpuReady` 与 `GpuReady`；任一 `Required` 资产失败时状态转为 `Failed(reason)` 并暴露失败 UID 与原因，绝不误报 `Settled`。
3. **编辑器编辑态流送工作台与安全保存**
   - Web 与 Windows 编辑器底部/侧栏新增共享 `Streaming` 面板，核心交互包括：
     - **流送模式开关**：默认启用“视口相机流送”（视口相机即 `StreamingSource`），支持暂停流送、切换预览流送倍率，以及一键“全量加载当前世界”便于整图检查。
     - **分区与层清单**：按 `SubLevel`、`DataLayer` 与数值距离桶分组列出全部流送单元的实时状态（`Unloaded` / `Stage2Loaded` / `Loading` / `Proxy` / `GpuReady` / `Pinned`）、实体数与估算显存；支持单击或框选**手动 Pin（强行加载）/ Unpin / 卸载**，手动 Pin 自动触发对应远景 Proxy 让位（同套 `is_split` 互斥）。
     - **资源驻留与预算监视器**：实时显示当前 CPU 缓存字节、GPU 估算 VRAM 字节、平台预算水位条、宽限队列待淘汰数、在途请求与失败列表，提供“立即回收零引用资源”按钮与跳转 `Analyze` 依赖构成视图。
   - **安全保存与编辑边界**：编辑态允许直接编辑当前已加载/Pinned 的 `SubLevel` 或主场景实体；未加载的 `SubLevel` 在层级树以折叠占位节点呈现，保存主场景时严禁覆盖或清空未加载的 `.scene.toml`；开启自动分桶的单场景保存时始终保留全部未流送区域实体，仅流送控制重资产驻留与视口渲染代理。
4. **包体依赖分析 CLI 与诊断**
   - `falx-cli analyze --project <dir> [--platform web|pc|android] [--json]` 输出：全工程资产引用 DAG、入口场景首屏必载清单与压缩/未压缩字节估算、各 `SubLevel` / 数值距离桶与 `DataLayer` 资源占比、重复内容哈希与未引用孤儿资产、超阈值大资产列表（Top-N）。

### 技术设计

#### 整体方案

系统沿既有单向依赖边界 `falx-build / falx-cli`（离线与懒 Cook 分桶、依赖分析）→ `falx-runtime::fileloader`（三阶段协议、多阶段状态机、取消调度）→ `falx-runtime::{scene, render, application, gameplay}`（ECS 流送控制面、`AssetLifecycleManager`、`World` 增量挂载、`GpuResourceCache` 预算回收与 `RenderScene` 清理）→ `falx-editor / launchers`（编辑态流送面板、四端传输取消与分片拷贝）贯通：

```mermaid
flowchart TB
    subgraph Build["构建与分析层 (falx-build / falx-cli)"]
        Src["主 .scene.toml + 子 SubLevel .scene.toml\n[world_partition] 数值分桶 (64/128/256/512/1024m)"] --> Split["根子树 AABB 与 max_range 归桶\n校验 group_id / 绑定入场 LOD"]
        Split --> Out["FLXWLD01 WorldManifest\n+ FLXSEC01 SectionAssets (FLXZ0001)"]
        Src --> Ana["falx-cli analyze\n首屏清单 / 分桶占比 / 重复与孤儿资产"]
    end

    subgraph Control["ECS 流送与切分控制面 (falx-runtime::scene)"]
        Out --> S1["Stage 1: WorldManifest 常驻目录"]
        Cam["StreamingSource (主相机/玩家/编辑器视口)"] --> Eval["StreamingBucketSystem\n计算实际盒距 + 滞回 + DataLayer + ManualPin"]
        S1 --> Eval
        Eval -- "Stage 2: 挂/卸载轻量 SectionAsset" --> Mount["World::mount_section / unmount_section\nSectionMembership + (SectionId, u32) 作用域"]
        Mount --> Lod["Flat LodCutNode + LodResidencySystem\nStage 3: 逐档预载/提前释放 AssetLease"]
        Lod --> Latch["Flat GroupResidencyTable\n(ready_children / self_ready / is_split)"]
    end

    subgraph L1["Layer 1: 确定性资源生命周期"]
        Mgr["AssetLifecycleManager\nAssetLease RefCount + AssetGroup + SoftAssetRef"]
        SM["AsyncAssetStreamer\nQueued -> Fetching -> Decoded -> CpuReady -> GpuReady + Cancel"]
        Budget["Grace TTL + CPU/VRAM LRU 预算淘汰\nload_scene 零引用即时回收"]
        Mgr --> SM --> Budget
    end

    subgraph Render["渲染与平台宿主层"]
        Store["AssetStore (支持单 UID 卸载)"]
        Gpu["GpuResourceCache\nVRAM 记账 + 帧安全 RetireQueue + MaterialLayoutPool Free-List"]
        Sync["RenderScene 增量同步\nRemoveEntity 清理 transforms & proxies"]
        Host["四端宿主 (Web 分片 fs_copy / AbortController / Native IoTaskPool 取消)"]
        Host --> SM --> Store --> Gpu --> Sync
    end

    Lod -- "申请/释放逐档 Lease" --> Mgr
    Gpu -- "GpuReady / Evicted O(1) 事件" --> Latch
    Latch -- "共享 is_split 互斥可见性" --> Sync
```

#### 关键结构

##### 1. Layer 1 资源生命周期核心结构

- **`SoftAssetRef<T>` & `AssetLoadMode`**：
  - `SoftAssetRef<T> { uid: AssetUid, _marker: PhantomData<T> }`：可持久化组件/行为属性类型，Cook 保留依赖可打包性但不计入 Stage 2/启动强制拉取闭包。
  - `AssetLoadMode`（ECS 组件 `falx.load_mode`）：`Auto`（默认：活跃盒内且 `Visible(true)` 建租约）、`AlwaysResident`（所在段挂载即建租约，忽略 `Visible(false)`）、`OnDemand`（仅 `AssetGroup` 或脚本显式申请租约）。
- **`AssetResidencyState` & `AssetLifecycleEntry`**：
  - 状态枚举：`Unloaded`、`Queued { priority, ticket }`、`Fetching { ticket }`、`Decoded`、`CpuReady { version }`、`GpuReady { version, vram_bytes }`、`Evicting { retire_after_frame }`、`Failed { message, required }`。
  - 记账项：`uid: AssetUid`、`kind: ResourceKind`、`ref_count: u32`、`pin_count: u32`、`cpu_bytes: u64`、`gpu_bytes: u64`、`last_active_frame: u64`、`zero_ref_since_frame: Option<u64>`、`dependent_groups: SmallVec<[GroupId; 2]>`。
- **`AssetLease` & `AssetBudgetConfig`**：
  - `AssetLease { lease_id: u64, uid: AssetUid, kind: ResourceKind }`：确定性租约令牌，持有者释放或实体/段销毁时调用 `release_lease` 递减 `ref_count`，归零且 `pin_count == 0` 时打上 `zero_ref_since_frame` 并取消仍在队列/传输中的请求。
  - `AssetBudgetConfig`（按平台配置，存于 `settings/render.toml` 的 `[streaming.budget]`）：`soft_vram_bytes`、`hard_vram_bytes`、`soft_cpu_bytes`、`hard_cpu_bytes`、`grace_ttl_frames`（默认 `300`）、`max_evictions_per_frame`（防止单帧集中回收卡顿）。
- **`MaterialLayoutPool` 空槽复用与 `GpuRetireQueue`**：
  - `MaterialLayoutPool` 新增 `free_slots: Vec<u32>` 与 `evict(&mut self, uid: AssetUid) -> Option<u32>`：回收槽位索引压入 `free_slots` 并清零版本，下一次 `upsert` 优先弹出空槽复用。
  - `GpuRetireQueue` 保存 `(retire_frame: u64, RetiredGpuObject)`（涵盖 `SharedGpuMesh`、`GpuTexture`、`GpuIbl`、`gfx::Bindings`），每帧渲染结束 `advance_frame(frame_id)` 释放到期对象并递减 `total_vram_bytes`。

##### 2. Layer 2 三阶段世界清单与数值距离分桶结构

- **`StreamingBucketConfig`（数值距离分桶配置）**：
  - 世界可选配置 `[world_partition]`：`buckets: Vec<StreamingBucketConfig>`，默认 `[(64.0, 64.0, 16.0, 16.0), (128.0, 128.0, 24.0, 24.0), (256.0, 256.0, 32.0, 32.0), (512.0, 512.0, 64.0, 64.0), (1024.0, 1024.0, 96.0, 96.0)]`（依次为 `max_range`、`cell_size`、`preload_margin`、`hysteresis`，单位米）；`spatial_axes: XZ | XYZ`（默认 `XZ`）。
- **`WorldManifest`（二进制魔数 `FLXWLD01`）**：
  - `world_uid: AssetUid`、`name: String`、`lighting_path`、`post_process`、`buckets: Vec<StreamingBucketConfig>`、`data_layers: Vec<DataLayerDef { id, name, default_active }>`、`persistent_section: AssetUid`（Section 0）、`sections: Vec<StreamingBoxDesc>`、`groups: Vec<GroupDesc>`。
  - `StreamingBoxDesc`：`section_id: SectionId`、`source_sub_level: Option<AssetUid>`、`bucket_range: f32`、`cell_coord: [i32; 3]`、`aabb_min: [f32; 3]`、`aabb_max: [f32; 3]`、`load_range: f32`（收紧后的实际盒加载距）、`unload_range: f32`、`data_layers: Vec<u16>`、`section_uid: AssetUid`、`entity_count: u32`、`estimated_gpu_bytes: u64`。
- **`SectionAsset`（二进制魔数 `FLXSEC01`）**：
  - `section_id: SectionId`、`entities: Vec<Record>`（复用 `falx.ecs` v1 组件记录格式，仅存轻量元数据与 `SoftAssetRef` UID）、`local_offset: Transform`、`asset_summary: Vec<(AssetUid, ResourceKind, u64)>`（供预估与分析，不触发自动加载）。
- **新增持久化 ECS 组件（注册于 `ecs/fields.rs`）**：
  - `falx.sub_level`：`scene: AssetUid`、`bounds_override: Option<([f32; 3], [f32; 3])>`、`max_range: f32`、`data_layers: Vec<String>`、`proxy_mesh: Option<AssetUid>`、`proxy_materials: Vec<Option<AssetUid>>`、`proxy_scene: Option<AssetUid>`、`proxy_max_range: Option<f32>`、`partition_buckets: bool`。
  - `falx.lod_group`：`metric: ScreenSize | Distance`、`max_range: f32`、`hysteresis_ratio: f32`、`preload_margin_ratio: f32`、`levels: Vec<LodLevelSpec { mesh: AssetUid, materials: Vec<Option<AssetUid>>, threshold: f32 }>`、`replaces_group: Option<u32>`、`entry_lod: u8`（替换远景 Proxy 时只需该档位达 `GpuReady`）。
  - `falx.hlod_proxy`：`group_id: u32`、`own_bounds: ([f32; 3], f32)`、`split_threshold: f32`、`max_range: f32`、`next_group_id: Option<u32>`、`next_bounds: Option<([f32; 3], f32)>`、`next_threshold: Option<f32>`。
  - `falx.data_layers`：`layers: Vec<String>`；`falx.load_mode`：`mode: Auto | AlwaysResident | OnDemand`；`falx.streaming_source`（运行时组件）：`radius_scale: f32`、`priority: u8`、`enabled: bool`。

##### 3. Layer 3 无树化切分与 `GroupResidencyTable`

- **`LodCutNode`（运行时扁平 ECS 组件）**：
  - 无论是普通多档 `LodGroup` 实体还是独立 `HlodProxy` 实体，挂载进 `World` 后均统一投影为扁平 `LodCutNode`：`own_center: Vec3`、`own_radius: f32`、`own_split_threshold: f32`、`next_center: Option<Vec3>`、`next_radius: f32`、`next_split_threshold: f32`、`group_id: Option<u32>`（自身作为粗级被细分时的组号）、`parent_group_id: Option<u32>`（自身作为细级替换粗级时的组号）、`is_proxy: bool`、`active_lod: Option<u8>`、`leased_lods: SmallVec<[(u8, Vec<AssetLease>); 2]>`。
- **`GroupResidencyState`（扁平 `Vec<GroupResidencyState>`，按 `group_id` $O(1)$ 寻址）**：
  - `center: Vec3`、`radius: f32`、`enter_threshold: f32`、`exit_threshold: f32`、`total_children: u16`、`ready_children: u16`、`self_ready: bool`、`is_split: bool`、`manual_pin_count: u16`、`data_layer_active: bool`。

#### 实现流程

1. **Cook 期分桶、组校验与包体分析流程**
   - `DiskCooker` / `falx-build` 读取主 `.scene.toml` 及其引用的 `SubLevel`：若未启用 `world_partition` 且无 `SubLevel`，直接生成单 `Section 0`（兼容路径，零额外开销）；否则展开所有待分桶根实体子树，计算合并世界 AABB 与实体 `max_range`（取 `LodGroup.max_range`、`HlodProxy.max_range` 或默认桶）。
   - 每个根实体子树按 `max_range` 匹配最小数值距离桶（如 `64m → 64m 桶`、`200m → 256m 桶`、`800m Proxy → 1024m 桶`），按世界坐标映射到稀疏格坐标 `cell_coord`，生成独立 `FLXSEC01`（经 `FLXZ0001` 压缩落盘至 `.falx/cache/<platform>/<uid>.fcook` 或打入 `.fpak` v3 / 云包对象）。
   - 同步校验 `group_id` 闭环：统计每个 `HlodProxy` 对应的替换细级数量写入 `GroupDesc.total_children`，验证无环、细级 `next_bounds/threshold` 与粗级 `own_bounds/threshold` 完全一致，并记录每个细级的入场档位 `entry_lod`；确保 `64m` 非替代道具不进入 `200m` Proxy 的 `total_children`。
   - `falx-cli analyze` 复用同一依赖扫描器，遍历 `WorldManifest`、`SectionAsset`、`SoftAssetRef` 与材质/纹理闭包，输出首屏必载、按桶/SubLevel 占比、重复哈希与超阈值资产报表。
2. **Stage 1 → Stage 2 → Stage 3 运行时每帧闭环**
   - **Stage 1（世界初始化）**：加载 `WorldManifest` 与 `Section 0 (Persistent)`；在 ECS 中初始化 `WorldStreamingState`、`GroupResidencyTable` 与所有 `StreamingBox` 状态槽位；仅对 `Section 0` 内必需资产（行为、UI、可见必载渲染资产）申请 `AssetLease` 并设定 `Required` 标记。
   - **Stage 2（空间盒与 SubLevel 调度）**：`StreamingBucketSystem` 每帧收集活跃 `StreamingSource`（主相机/玩家/编辑器视口相机）位置与视野，对照各 `StreamingBoxDesc` 的 `aabb`、`load_range / unload_range`、激活 `DataLayer` 与 `manual_pin_count`：
     - 命中加载条件且未加载 → 以高优先级异步请求 `FLXSEC01`（进入 `LoadingSection`）；到达后调用 `World::mount_section` 增量生成轻量 ECS 实体（带 `SectionMembership` 与 `LodCutNode`），**不触发重型 Mesh/Texture 加载**。
     - 离开 `unload_range` 且无 `manual_pin` → 仅当该 Box 内含细级替换成员的对应 `GroupResidency.is_split` 已安全退回 `false`（或无 Proxy 依赖）后，调用 `World::unmount_section` 销毁实体、撤销未完成 `FLXSEC01`/资产请求、释放所有 `AssetLease` 并发出 `RenderStateDelta::RemoveEntity` 清理 `RenderScene.transforms` 与代理。
   - **Stage 3（逐档重资产流送与 `GroupResidency` 原子互斥）**：
     - `LodResidencySystem` 扫描已挂载的 `LodCutNode`：跳过 `LoadMode::Auto && !Visible` 与禁用 `DataLayer` 的实体；对活跃实体按相机距/屏幕占比计算目标显示档位与预载窗口：
       - **入场预载**：当相机进入某档（如 `LOD2` 在 `230m`、`LOD0` 在 `50m`）的 `preload_margin` 内，立即为该档网格及其材质/贴图依赖建立 `AssetLease`（按 `Section 0/必需 > Proxy/HLOD > 粗 LOD > 细 LOD0` 优先级入队）；远离某档超过滞回退出线后，立即释放该档 `AssetLease`（高精 `LOD0` 提前回收，粗 `LOD2` 继续留存）。
       - **事件回写**：渲染线程上传完网格/纹理并达 `GpuReady` 后，向 Game/ECS 侧回传 `GpuResidencyEvent::Ready(uid, vram_bytes)` / `Evicted(uid)`；系统 $O(1)$ 检查所属实体入场档是否全部 `GpuReady` 并更新 `GroupResidencyState.ready_children` / `self_ready`。
       - **零闪烁原子切分**：每帧对所有 `GroupResidencyState` 按滞回阈值统一求值唯一布尔位 `is_split`——进场要求 `(metric > enter_threshold || manual_pin_count > 0) && ready_children == total_children`；退场要求 `metric < exit_threshold && manual_pin_count == 0 && self_ready`（若粗级 Proxy 曾被淘汰，则先保持 `is_split = true` 并以高优先级重载 Proxy 直至 `self_ready == true` 再切回）。随后粗级按 `!is_split`、细级按 `is_split` 输出最终可见档位（单物体多档 LOD 若目标高档尚未 `GpuReady` 则无缝显示当前已 `GpuReady` 的最细档），写入 `RenderScene` 增量同步。
3. **Layer 1 卸载、预算淘汰与跨平台取消流程**
   - 每帧末尾 `AssetLifecycleManager::pump_evictions(frame_id, &budget)` 扫描零引用队列：
     - 超过 `grace_ttl_frames` 或当前总 CPU/VRAM 超过 `soft` 水印时，按 LRU 顺序（超 `hard` 水印时无视 TTL 立即触发，仍受每帧上限平滑限流，`load_scene` 切主场景时可执行全量立即回收）从 `AssetStore` 移除 CPU 载荷、向 `GpuResourceCache` 投递淘汰指令进入 `GpuRetireQueue`、从 `MaterialLayoutPool` 归还空槽并清理关联 BindGroup；同时回传 `Evicted(uid)`。
   - 取消流送：`EditorStream`、Web 播放器（`AbortController`）与 Native `IoTaskPool` 按 `RequestTicket` 支持撤销排队与丢弃在途晚到结果；Web 端通过分片 `fs_copy` 完整读取超过 `16 MiB` 的单个 `.fcook`。
4. **编辑器编辑态流送与安全保存流程**
   - 编辑器视口相机自动注册为 `WORLD_MAIN` 的 `StreamingSource`，复用与运行态同一套 `StreamingBucketSystem` 与 `GroupResidencyTable`（`WORLD_PLAY` 隔离运行游戏相机自己的流送态）。
   - 用户在 `Streaming` 面板点击 Pin / Unpin / Unload 或切换 `DataLayer` 时，修改对应单元的 `manual_pin_count` / 层激活态，驱动实时挂卸载与 Proxy 互斥让位；编辑器后端定时汇总流送与预算快照推送至 `Streaming` 面板。
   - 保存工程时：对显式 `SubLevel` 仅将存在编辑修改（Dirty）且已加载的 SubLevel 序列化写回各自 `.scene.toml`，未加载 SubLevel 源文件完全不触碰；对自动分桶单场景，编辑态维护源文档完整实体列表作为持久化真相源（仅重资产租约与视口渲染受流送控制），确保任何保存操作永不丢失未流送区域实体。

### 预估改动面

- **`engine/runtime/fileloader/`**：扩展 `cooked.rs` 新增 `FLXWLD01`（`WorldManifest`）、`FLXSEC01`（`SectionAsset`）与 `SoftAssetRef` 编码（保留 `FLXSCN*` 兼容）；升级 `streamer.rs` 为多阶段状态机（含 `GpuReady`、`Evicting`、取消票据与分级优先级策略）并改造 `native_stream.rs` 支持取消与动态段/资产增删请求。
- **`engine/runtime/platform/` & `engine/launchers/web/host/`**：升级浏览器 `Request` 与 `file-system.js` 为分片 `fs_copy` 解除 `16 MiB` 单响应上限，接入请求取消（`AbortController`）与云包按段拉取。
- **`engine/runtime/ecs/` & `engine/runtime/scene/`**：在 `ecs/fields.rs` 注册 `falx.sub_level`、`falx.lod_group`、`falx.hlod_proxy`、`falx.data_layers`、`falx.load_mode`；升级 `assets.rs` 支持单资产移除、字节统计与 `AssetLifecycleManager` / `AssetLease` / `AssetGroup` / 宽限 LRU 淘汰；重构 `scene.rs` 与 `application.rs` 支持 Persistent `World` 增量 `mount_section` / `unmount_section`、作用域化 `source_id`、统一子树销毁、`load_scene` 零引用回收及新增 ECS 流送与 `LodCutNode` / `GroupResidencyTable` 系统。
- **`engine/runtime/render/`**：升级 `cache.rs` 实现 VRAM 字节记账、`GpuRetireQueue` 帧安全延迟销毁、`MaterialLayoutPool` Free-List 空槽复用、BindGroup 精确失效与 `GpuReady / Evicted` 事件回传；升级 `sync.rs` 新增 `RenderStateDelta::RemoveEntity` 同步清理 `RenderScene.transforms` 与代理表。
- **`engine/runtime/gameplay/`**：扩展 `GameplayContext` 与 `PlaySession` 暴露 `AssetGroup` 预加载/释放/就绪查询、`DataLayer` 开关、`SubLevel` Pin、自定义 `StreamingSource` 与立即回收接口。
- **`engine/tools/resource-build/` & `engine/tools/cli/`**：实现数值距离分桶 Cooker（支持单场景自动分桶与显式 `SubLevel` 分桶、`group_id` 闭环校验、`FLXWLD01`/`FLXSEC01` 打包与云包清单生成）；在 `settings/render.toml` 扩展平台流送预算配置；新增 `falx-cli analyze` 命令与大资产构建预警。
- **`engine/editor/` & `engine/launchers/editor-win/`**：接入编辑态视口相机流送、手动 Pin/Unload API、安全保存保护与依赖分析接口；在 React 工作台新增 Web 与 Windows 共用的 `Streaming` 面板（分区/桶/层状态、Pin 控制、CPU/VRAM 水位与 `Analyze` 视图），同步优化 `EditorStream` 支持取消与淘汰回写。
- **`examples/`**：保持 5 个既有 Git 跟踪样例兼容回归；在 `examples/starfall-front/` 接入 `Auto` 隐藏不预载与切图卸载复测；新建 `examples/world-streaming-demo/`（涵盖 `64/128/256/1024m` 数值分桶、显式 SubLevel、多级物体 LOD、远景 Level Proxy 与 DataLayer 动态切换）。
- **测试范围**：生命周期单测（`AssetLease` 计数、宽限 TTL、Soft/Hard LRU 淘汰、`MaterialLayoutPool` 空槽复用、`GpuRetireQueue` 延迟安全释放、必需失败不报 `Settled`、取消晚到丢弃）、三阶段与分桶单测（`64m` vs `200m` 分桶隔离、Stage 2 零重资产下载、Stage 3 逐档 LOD 流送与提前释放 `LOD0`、增量挂卸载与 `RenderScene.transforms` 零残留、`GroupResidency` 原子互斥与滞回零闪烁）、编辑态流送与未加载分区保存不丢数据集成测试、浏览器超 `16 MiB` 分片读取测试、`falx-cli analyze` 输出断言，以及 `examples/starfall-front/` 与 `examples/world-streaming-demo/` 的 WebGPU / Windows DX12 / Windows PC Vulkan / Android APK（含云包）四端验证。
- **wiki 目标**：新建 `docs/wiki/engine/world-streaming-and-lifecycle.md`，并同步更新 `docs/wiki/engine/asset-loading.md`、`docs/wiki/engine/architecture.md`、`docs/wiki/engine/engine.md` 与 `docs/wiki/engine/roadmap.md` 的索引与摘要。

## 验收

- 确定性租约、宽限回收与显存预算闭环：创建挂载网格与贴图的动态/流送实体，随后卸载段或切换地图（`load_scene`）并在低 VRAM 预算配置下漫游多个区域 → 实体销毁后 `AssetStore` 计数归零、经宽限期或预算水印触发 CPU 与 `GpuResourceCache` 帧安全释放、`MaterialLayoutPool` 空槽被后续材质复用且 `RenderScene.transforms` 无残留条目，漫游全程显存有界回落不单调增长；以运行时单测、GPU 缓存计数断言与 `examples/starfall-front` 反复切图显存统计为证据。
- 隐藏实体不污染首屏与必需资源失败语义：在场景中放置默认 `Visible(false)` 的重型展示实体、标记 `AlwaysResident` 的预热实体及一个缺失的 `Required` 资产 → `Auto` 模式启动首屏仅下载并上传可见与 `AlwaysResident` 实体资产（隐藏实体为 0 字节重资产请求，切换 `Visible(true)` 后按需到达），`Required` 资产失败时状态停留在 `Failed` 且绝不上报 `Settled`；以流送集成测试与 `examples/starfall-front` 首页实测下载量对照为证据。
- 三阶段解耦与数值距离分桶隔离（64m vs 200m）：构造同一区域同时含 `64m` 道具（进 `64m` 桶）、`200m` 多档 LOD 建筑（进 `256m` 桶，含 `LOD0: 0..40m` / `LOD1: 40..100m` / `LOD2: 100..200m`）与 `800m` 远景 Proxy（进 `1024m` 桶）的世界，相机从 `800m` 推进至 `20m` 再退回 `800m` → `800m` 处仅挂载 Proxy，`230m` 处仅下载 `256m` 桶轻量元数据并仅拉取建筑 `LOD2`（`64m` 桶 0 下载、`LOD0/LOD1` 0 下载），走近至 `50m` 才预拉 `LOD0`，退回 `120m` 后建筑仍显示 `LOD2` 但 `LOD0/LOD1` 租约释放并从显存淘汰；以三阶段流送集成测试与 `examples/world-streaming-demo` 分距抓包/状态日志为证据。
- 无树化 `LodCutNode` 与 `GroupResidency` 零闪烁原子互斥：人为给中景建筑入场档 `LOD2` 与远景 Proxy 注入 500 ms 异步加载延迟，并在阈值边界做微幅往复相机抖动及切换 `DataLayer` → 进场时在所有替代子项入场档达到 `GpuReady` 前远景 Proxy 持续保持可见，就绪瞬间同帧原子隐藏 Proxy 显示细级；退场时若 Proxy 已被淘汰则先重载至 `GpuReady` 再切回；边界抖动期间滞回锁存无帧间闪烁，全程任意帧无黑洞、无双重绘制；以延迟注入确定性单测与逐帧渲染状态断言为证据。
- 浏览器解除 `16 MiB` 上限、在途取消与 `falx-cli analyze`：在 Web 端请求单条超过 `16 MiB`（如 `20 MiB`）的 `.fcook` 资源，并在大世界快速移动时离开正在排队的远区盒子，同时执行 `falx-cli analyze` → 浏览器经分片 `fs_copy` 完整解码上传无 `host response exceeds limit` 报错，远离盒子的低优在途请求被及时取消且晚到响应被丢弃，`falx-cli analyze` 准确产出首屏清单、分桶占比、重复/孤儿资产与大资产告警；以 Web 集成测试、取消单测与 CLI JSON 输出校验为证据。
- 编辑器编辑态流送、手动 Pin 与安全保存不丢数据：在 Web 与 Windows 编辑器打开 `examples/world-streaming-demo`，移动视口相机观察自动流送，在 `Streaming` 面板手动 Pin 一个远区 `SubLevel`（远景 Proxy 自动让位）与切换 `DataLayer`，编辑已加载实体并执行保存后重新打开工程 → 视口按相机与手动 Pin 实时挂卸载且面板正确展示驻留与 VRAM 水位，保存后所有未加载 `SubLevel` 与未流送分桶的实体完整保留零丢失；以编辑器前后端集成测试及浏览器/Windows 原生编辑器实测检查为证据。
- 存量样例零迁移与双基准四端全链路回归：不修改既有 5 个 Git 跟踪样例的 `.scene.toml`，并构建导出 `examples/starfall-front` 与 `examples/world-streaming-demo` 至 WebGPU、Windows DX12、Windows PC Vulkan、Android ARM64 Vulkan APK 与云包 → 全部既有样例零退化通过，`world-streaming-demo` 在四端与云包按需拉取路径均正常完成远景 Proxy ↔ 近景 LOD 漫游切换、无验证错误且显存有界；以 `cargo test`、CLI `export`、云包按需请求日志与四端离屏/APK 验证为证据。
