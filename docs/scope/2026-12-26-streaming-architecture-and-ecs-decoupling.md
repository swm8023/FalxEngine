> 由 scope skill 于 2026-12-26 生成
> 状态：已批准 2026-12-26
> 读者：实施 Agent 与审阅者

# 场景流送架构解耦、纯 ECS 内核化与统一 LOD / Section Box 重构

## 目标

重构 FalxEngine 当前相互侵入的流送、资产驻留与 ECS 模块边界，消除概念割裂与目录杂糅，达成四项核心结果：

1. **`ecs/` 回归纯 ECS 内核**：将 `bevy_ecs/` 扁平提到 `engine/runtime/ecs/` 一级，宏源码归位到 `engine/macros/`，移除 `ecs/` 下全部场景/UI 组件、文档模型与流送策略。
2. **清晰的五层单向架构（全部保留在 `engine/runtime/` 内）**：`ecs/`（纯 ECS 内核）→ `fileloader/`（纯资产格式与异步 IO）→ `residency/`（独立 Layer 1 资产驻留与 CPU/VRAM 预算）→ `scene/`（完整场景管理：场景/UI 持久化组件 + World + `scene/streaming/` 场景流送与统一 LOD/HLOD）→ `render/`（纯 GPU 驻留同步 `sync_gpu_residency()`，零流送概念侵入）。
3. **统一 `falx.lod` 组件**：废除割裂的 `falx.lod_group`、`falx.hlod_proxy` 及 `SubLevel` 上的 `proxy_*` 绑定，将 HLOD 还原为“可覆盖多个子节点的更粗一级 LOD”，支持任意多级 1→N HLOD 与单体多级 LOD。
4. **显式层级域驱动 + 通用 `Section Box`**：彻底删除“按组件类型（Camera/Light/UI/Behaviors）猜谁进 Section 0”的硬编码逻辑，改为编辑器层级树中显式的 `Persistent Section` 域、`Streaming` 组织域与可选自定义 `Section Box`（任意 `Section Box` 均可单独标 `always_loaded`）；逻辑子关卡 `falx.level_ref` 仅作场景拆分引用并自然共享主 Level 的常驻光照，运行时与 Cooked 协议彻底统一为 `Persistent Section` + 通用 `Section Box`。

## 决策基线

### 需求决策

- **纯 ECS 目录边界**：`engine/runtime/ecs/` 仅包含扁平化后的纯 ECS 内核实现与 `monitor.rs`；原 `engine/runtime/ecs/bevy_ecs_{macros,macro_logic}` 与 `bevy_macro_utils` 源码归位至 `engine/macros/`。
- **组件与资产格式归属**：
  - 全部场景与 UI 持久化组件定义迁入 `engine/runtime/scene/components/`；
  - 组件反射注册基础类型（`FalxComponent` / `Registry` / `Descriptor` / `prune_serde_defaults`）与 `.scene.toml`/`.ui.toml` 实体资产结构（`EntityDocument` / `Record`）迁入 `engine/runtime/fileloader/ecs_asset.rs`，外部文件格式标识（`format = "falx.ecs"`, `version = 1`）与紧凑 TOML 规则保持不变。
- **资产驻留与场景流送边界**：
  - `engine/runtime/residency/` 作为独立顶层模块负责资产引用计数、租约（`AssetLease`）、`SoftAssetRef<T>`、加载模式与 CPU/VRAM 预算 LRU 淘汰；具体读写与解包由 `fileloader/` 执行；
  - 场景流送与 LOD/HLOD 切分归属场景管理，放入 `engine/runtime/scene/streaming/` 子目录，不再另设与 `scene/` 职责冲突的顶层 `streaming/` 目录。
- **Render 层去流送术语**：将 `PbrRenderer::apply_streaming_gpu_ops` 重命名为 `sync_gpu_residency`，仅接收来自 `residency` 的预上传列表与淘汰列表并回传 `GpuResidencyEvent`，`render/` 不引入任何场景流送概念。
- **统一 LOD / 多级 HLOD 模型（干净切换）**：
  - 废除旧组件 `falx.lod_group`、`falx.hlod_proxy` 与 `falx.sub_level`，直接切换为 `falx.lod`、`falx.section_box` 与精简 `falx.level_ref`（经查全仓仅 `examples/world-streaming-demo` 使用过旧流送组件，本次同步迁移该示例，不影响其他任何已有工程与未跟踪工程）；
  - `falx.lod` 同时表达实体自身 `lod_range`、可选单体多级 `levels`、以及可选多级 HLOD 组关系（`represents_group` / `parent_group` / `split_threshold` / `bounds_override`），不与 `SubLevel` 绑定，支持 1→N 任意多级链式替换（如建筑物 → HLOD0 → HLOD1），运行时维持扁平 O(1) 驻留表零闪烁切分。
- **显式层级域驱动的 `Persistent Section` 与 `Section Box`**：
  - 通过统一组件 `falx.section_box`（`mode = persistent | auto_partition | manual`，支持 `always_loaded` 与 `data_layers`）在场景层级树中显式划分：
    - `Persistent Section` 域节点（`mode = persistent`）：子树内所有实体默认强制常驻加载，不做任何组件类型猜测；
    - `Streaming` 组织域节点（`mode = auto_partition`）：子树内所有实体（无论网格、局部灯光、局部脚本、局部 UI、次级相机或 LOD/HLOD）按位置与 `lod_range` 自动切分到对应数值距离桶的 `Section Box`（局部光源未挂 `falx.lod` 时回退到光源 `range`，其余回退到 `world_partition.default_entity_range`）；
    - 自定义 `Section Box` 节点（`mode = manual`）：手动将整棵子树聚为一个独立 `Section Box`，且任意 `Section Box` 都可独立标记 `always_loaded = true` 强制常驻；
  - 启用 `[world_partition]` 时，未挂在任何域节点下的游离实体默认按 `auto_partition` 处理（除非显式挂了 `falx.load_mode = AlwaysResident`）；未启用 `[world_partition]` 且不含 `falx.level_ref` / `falx.section_box` 的固定单场景整体直接作为唯一 `Persistent Section`，保持存量单场景零迁移兼容；
  - `falx.level_ref` 仅含 `scene` 与可选 `data_layers`，引用的子关卡可不含灯光与环境，加载后自动共享主 Level `Persistent Section` 里的全局灯光与环境；构建完成后运行时与 Cooked 协议中不再保留 `SubLevel` 概念，全部统一表示为 `Persistent Section` + 通用 `Section Box`。
- **编辑器体验对齐**：
  - `HierarchyPanel` 直观展示 `Persistent Section`、`Streaming` 与自定义 `Section Box` 域节点，支持快捷创建与拖动归属；
  - `StreamingPanel` 统一面向 `Section Box`（手动 Pin / Unload、距离桶筛选、DataLayer、全局距离倍率、全量加载、预算遥测、零引用回收与 Analyze 报告）及多级 `falx.lod` 切分组。
- **明确不做**：
  - 不新增独立 Cargo crate（模块重组全部在既有 `falx-runtime` 与 `falx-build` crate 内完成）；
  - 不在本次范围中新增预算参数的编辑表单 UI（保留现有 `StreamingPanel` 只读监控与 `settings/render.toml` 配置入口）；
  - 不修改未跟踪目录 `examples/starfall-front/` 及主仓库工作树中已有的未提交本地改动。

### 技术决策

- **单向无环模块依赖**：
  - `ecs` 仅依赖 `foundation` / `platform`；
  - `residency` 仅依赖 `foundation` 与 `fileloader::uid`；
  - `fileloader` 负责纯二进制编解码（`world_format.rs` 仅含 `FLXWLD01` / `FLXSEC01` 协议，移除分桶数学与作者配置）、实体资产结构（`ecs_asset.rs`）与异步流读（`streamer.rs`）；
  - `scene` 汇总 `scene/components/`（组件定义与内置注册表初始化）、`World` 核心原语（`mount_section` / `unmount_section`）与 `scene/streaming/`（分桶数学、依赖分类、Section Box 调度、统一 `falx.lod` 切分与单入口 `step_world_streaming`）；
  - `application` 通过单点调用串联 `scene::streaming::step_world_streaming()`、`residency.pump_evictions()` 与 `render.sync_gpu_residency()`，不直接介入内部 Pass。
- **ECS 扁平化与宏路径收敛**：将 `engine/runtime/ecs/bevy_ecs/*` 提升至 `engine/runtime/ecs/` 并把 `crate::ecs::bevy_ecs::` 路径统一收敛为 `crate::ecs::`；保留必要的 facade 重导出（含 `prelude` 与 `EcsWorld` 等），并同步更新 `engine/macros/bevy_ecs_*{Cargo.toml,lib.rs}` 中的本地源码路径与 `bevy_ecs` 路径解析，确保玩法宏与 `#[derive(Component)]` 在原生和 Wasm 端一致工作。
- **多级 HLOD 扁平切分与防闪回锁**：离线 `partition/groups.rs` 对所有带 `represents_group` / `parent_group` 的 `falx.lod` 实体执行环检测、孤立组检测与自引用检测，生成扁平 `GroupDesc` 列表（记录 `group_id`、`parent_group_id`、`proxy_section`、`expected_member_count`、滞回切分阈值与参考包围球）；运行时 `GroupResidencyTable` 按 `group_id` 以 O(1) 跟踪子成员 `GpuReady` 状态与父级切分门控（仅当自身 `parent_group` 处于已切分或无父级时，当前 HLOD 节点才可展示或进一步向下切分），确保多级 HLOD 逐级无缝展开/回退且零闪烁。
- **离线分区器模块化拆分**：将原单文件 `engine/tools/resource-build/world_partition.rs` 拆分为 `partition/{partition,collect,bucketing,groups}.rs`，分别承担入口编排、显式域收集与 `falx.level_ref` 展开、`lod_range` 分桶生成 `SectionBoxDesc` / `FLXSEC01`、以及统一 `falx.lod` 多级组校验与 `GroupDesc` 生成。
- **二进制协议兼容演进**：`FLXWLD01`（`WorldManifest`）升级协议字段以移除 `SubLevel` 专属字段、统一 `SectionBoxDesc`（含 `always_loaded`、`manual_box` 标记）并支持 `GroupDesc.parent_group_id` 多级链式关系，同时同步递增魔数版本或结构版本号以拒绝旧版畸形缓存。

## 设计视图

### 功能设计

1. **作者侧组织工作流**：
   - 在固定单场景（未开启 `[world_partition]`）中，保持现有开箱即用体验，所有实体天然属于 `Persistent Section`。
   - 开启 `[world_partition]` 后，可在编辑器 Hierarchy 中组织一个 **`Persistent Section`** 域节点（放主相机、全局太阳光、天空盒、全局控制器、全局 HUD 等常驻对象）和一个 **`Streaming`** 组织域节点（放普通建筑、道具、局部点光/聚光、局部触发脚本、局部 UI 与逻辑子关卡 `falx.level_ref`），也可按需添加自定义 **`Section Box`** 节点并独立勾选 `always_loaded`。
   - 任意实体挂 `falx.lod` 设置自己的 `lod_range`（决定自动归入哪个数值距离桶），需要多级模型时在同一 `falx.lod` 中补充 `levels`，需要构建多级 HLOD 时用另一实体挂 `falx.lod` 声明 `represents_group`（必要时再挂 `parent_group` 链向更粗一层 HLOD）。
   - 子关卡（`.scene.toml`）无需重复摆放全局灯光与环境；通过主 Level 中的 `falx.level_ref` 引入后，自动共享主 Level `Persistent Section` 的光照并按各自域和 `lod_range` 切分为统一 `Section Box`。
2. **离线构建与分析**：
   - `DiskCooker` 与多 `.fpak` 打包调用 `partition::partition_scene_document()` 生成 `FLXWLD01`（`WorldManifest`）与若干 `FLXSEC01`（`Persistent Section` + 各空间 `Section Box`）。
   - `falx-cli analyze` 与编辑器 `Analyze` 面板基于 `scene/streaming/dependency.rs` 输出启动必载（仅 `Persistent Section` 与 `AlwaysResident` 依赖）、初始流送、隐藏/延迟节省量、重复资产与孤立资产报告。
3. **运行时流送与零闪烁多级切分**：
   - 启动仅挂载 `WorldManifest` 与 `Persistent Section`（及任何标了 `always_loaded = true` 的 `Section Box`）。
   - 相机或玩法 `StreamingSource` 移动时，`Section Box` 按 `load_range / unload_range` 滞回与 `DataLayer` / 手动 Pin 状态动态挂载或卸载；卸载时自动释放全部实体租约并受 `residency` 宽限 TTL 与 CPU/VRAM 水印 LRU 管理，GPU 资源经 `render::sync_gpu_residency()` 延迟帧安全销毁并复用 `MaterialHeap`。
   - 进入某个 `falx.lod` 组预加载带时，提前申请目标 LOD 级或子成员租约并通过 `sync_gpu_residency()` 预上传至 GPU；全部可见子成员 `GpuReady` 后在同一帧原子隐藏粗级 HLOD 并显示精细子成员（回退时先确保粗级 HLOD `GpuReady` 再原子合拢）。
4. **编辑态预览与 Safe-Save**：
   - 编辑器 `WORLD_MAIN` 通过 `StreamingPanel` 实时操控相机流送、距离倍率、全量加载、单个 `Section Box` 的 Pin/Unload 与 `DataLayer` 开关；进入 Play 独立运行于 `WORLD_PLAY`；保存主场景绝不丢弃当前未加载的自动分桶实体，也绝不覆写未加载的 `falx.level_ref` 子关卡文件。

### 技术设计

#### 整体方案

运行时按严格单向无环的五层边界组织：`ecs` 仅提供纯 ECS 内核与调度基础设施，`fileloader` 负责全部资产协议编解码与异步 IO，`residency` 独立承担单资产租约、状态机与 CPU/VRAM 预算 LRU 淘汰，`scene` 统管场景/UI 持久化组件、World 同步及场景流送/LOD 切分，`render` 仅通过 `sync_gpu_residency()` 与 `residency` 交换预上传、退役回收及 `GpuResidencyEvent`，`application` 作为薄编排层串联三者；离线构建侧将分区器拆为四个单一职责子模块，编辑器前端统一围绕显式域节点与 `Section Box` 交互。

```text
engine/
├── macros/
│   ├── bevy_ecs_macros/                # 源码从 runtime/ecs/ 归位，本地路径无跨目录引用
│   ├── bevy_ecs_macro_logic/
│   └── bevy_macro_utils/
├── runtime/
│   ├── ecs/                            # 纯 ECS 内核（原 bevy_ecs/* 扁平展开至此）+ monitor.rs
│   ├── fileloader/
│   │   ├── ecs_asset.rs                # FalxComponent / Registry / Descriptor / prune_serde_defaults / EntityDocument / Record
│   │   ├── world_format.rs             # 纯 FLXWLD01 (WorldManifest) / FLXSEC01 (SectionAsset) 二进制编解码
│   │   └── streamer.rs / cooked.rs / assets.rs / mount.rs / ...
│   ├── residency/                      # Layer 1：独立资产驻留与生命周期层
│   │   ├── residency.rs                # AssetLifecycleManager / AssetLease / Pin / PreloadGroup / pending_gpu_uploads
│   │   ├── budget.rs                   # AssetBudgetConfig / Grace TTL + Soft-Hard LRU / LifecycleStats
│   │   └── types.rs                    # SoftAssetRef<T> / AssetLoadMode / AssetResidencyState / GpuResidencyEvent / LifecycleAction
│   ├── scene/                          # 完整场景管理层
│   │   ├── scene.rs / hierarchy.rs / animation.rs / assets.rs
│   │   ├── components/
│   │   │   ├── components.rs           # 内置组件统一注册表初始化 registry()
│   │   │   ├── core.rs                 # Name/Hierarchy/Transform/Visible/Mesh/Light/Camera/Env/Animator/EditorOnly/UI/Behaviors
│   │   │   └── streaming.rs            # falx.lod / falx.section_box / falx.level_ref / falx.data_layers / falx.load_mode + WorldPartitionSettings
│   │   └── streaming/
│   │       ├── streaming.rs            # 统一编排入口 step_world_streaming()
│   │       ├── section_box.rs          # Persistent Section + SectionBoxState / WorldStreamingState / 挂卸载调度
│   │       ├── lod_cut.rs              # LodCutNode + GroupResidencyTable（单级/多级 LOD + 多级 HLOD 原子切分 + 普通实体门控）
│   │       ├── partition_math.rs       # 数值距离桶选择、cell 坐标与收紧范围数学（runtime 与 falx-build 共享）
│   │       └── dependency.rs           # 三档依赖分类（startup / initial_stream / all_package）
│   ├── render/
│   │   ├── pipeline/pipeline.rs        # sync_gpu_residency()（原 apply_streaming_gpu_ops 改名）
│   │   ├── resource/resource.rs        # GpuRetireQueue + VRAM 估算 + 单 UID 淘汰
│   │   └── material/heap.rs            # MaterialHeap 分级空块复用 + BindGroup 失效
│   └── application/application.rs      # 薄编排层：串联 scene::streaming、residency 与 render::sync_gpu_residency
├── tools/
│   ├── resource-build/partition/
│   │   ├── partition.rs                # partition_scene_document() 入口
│   │   ├── collect.rs                  # 显式域遍历 + falx.level_ref 递归展开（零组件类型硬编码）
│   │   ├── bucketing.rs                # 按 falx.lod.lod_range 分桶 + 手动 SectionBox 封盒 -> FLXSEC01
│   │   └── groups.rs                   # 多级 falx.lod 组拓扑与环检测 -> GroupDesc
│   └── cli/analyze.rs                  # 接入 scene::streaming::dependency
├── editor/                             # Hierarchy 显式域支持 + StreamingPanel 统一面向 Section Box + Safe-Save
└── launchers/{web,native,android}/     # 更新至 sync_gpu_residency() 与新模块路径
```

#### 关键结构

- **统一 LOD 组件 `falx.lod`（`LodSpec`）**：
  - `lod_range: f32`（默认 `128.0`，实体可视与分桶距离）；
  - `metric: LodMetric`（`distance` | `screen_size`）、`hysteresis_ratio: f32`、`preload_margin_ratio: f32`；
  - `levels: Vec<LodLevelSpec>`、`entry_lod: u8`（单体多级 LOD 网格/材质/阈值）；
  - `represents_group: Option<u32>`、`split_threshold: Option<f32>`、`bounds_override: Option<([f32; 3], f32)>`（当该实体充当某组 HLOD 粗级代表时填写）；
  - `parent_group: Option<u32>`（当该实体归属更粗一级 HLOD 组时填写，允许 HLOD0 链向 HLOD1 实现多级 HLOD）。
- **显式域与流送盒组件 `falx.section_box`（`SectionBoxSpec`）**：
  - `mode: SectionBoxMode`（`persistent` | `auto_partition` | `manual`）；
  - `always_loaded: bool`（默认 `false`，`persistent` 模式下始终视为常驻，`manual`/`auto_partition` 下可显式覆写为强制常驻）；
  - `data_layers: Vec<String>`（向下继承至子树）；
  - `bounds_override: Option<([f32; 3], [f32; 3])>`、`load_range: Option<f32>`、`unload_range: Option<f32>`（`manual` 模式可选边界与距离覆盖）。
- **精简逻辑子关卡组件 `falx.level_ref`（`LevelRefSpec`）**：
  - `scene: AssetUid`、`data_layers: Vec<String>`（仅逻辑引用与层级变换叠加，零流送/proxy 字段）。
- **通用运行时流送盒 `SectionBoxDesc`（`fileloader/world_format.rs`）**：
  - `section_id: SectionId`、`section_uid: AssetUid`、`label: String`、`bucket_range: f32`、`aabb_min / aabb_max: [f32; 3]`、`load_range / unload_range: f32`、`always_loaded: bool`、`is_manual: bool`、`data_layers: Vec<u16>`、`entity_count: u32`、`estimated_bytes: u64`（彻底去除 `source_sub_level`）。
- **扁平多级组描述 `GroupDesc`**：
  - `group_id: u32`、`parent_group_id: Option<u32>`、`proxy_section: Option<SectionId>`、`bounds_center: [f32; 3]`、`bounds_radius: f32`、`metric: LodMetric`、`enter_threshold / exit_threshold / preload_threshold: f32`、`expected_member_count: u32`、`data_layers: Vec<u16>`。

#### 实现流程

1. **离线分区流程（`partition::partition_scene_document`）**：
   - `collect.rs` 自顶向下遍历主 Level 实体树，维护当前继承的域上下文（`Persistent` / `AutoPartition` / `ManualBox(box_id)` + `always_loaded` + `data_layers`）；遇 `falx.level_ref` 时递归展开其引用的子 `.scene.toml`（做环检测、局部→世界变换叠加并继承父域与 `data_layers`）；不根据 `Camera` / `Light` / `UiDocument` / `Behaviors` 做任何隐式常驻猜测。
   - `bucketing.rs` 将所有落在 `Persistent` 域或显式 `AlwaysResident` 的实体放入 `Section 0`（`Persistent Section`）；将每个 `Manual` 盒独立打包为一个 `SectionBoxDesc`（保留其 `always_loaded` 标记）；将其余 `AutoPartition` 实体按 `falx.lod.lod_range`（局部光源缺省回退 `light.range`，其余回退 `default_entity_range`）选桶并按 `(bucket_index, cell_coord, data_layers, always_loaded)` 聚合、收紧范围，编码为 `FLXSEC01`。
   - `groups.rs` 扫描所有展开后实体的 `falx.lod`，收集 `represents_group` 与 `parent_group`，校验无孤立组、无重复代表、无自引用或环链，产出扁平 `GroupDesc` 列表并随 `SectionBoxDesc` 编码为 `FLXWLD01`。
2. **运行时每帧调度流程**：
   - `Application::game(dt)` 单点调用 `scene::streaming::step_world_streaming(world, &assets, &mut residency)`：
     - `section_box.rs` 采集 `StreamingSource`，对每个 `SectionBoxDesc` 判定 `always_loaded` / 手动 Pin / `load_all_override` / `DataLayer` / 滞回距离，申请或释放 `Section` 租约，并调用 `World::mount_section / unmount_section`（同时保护正处于已切分组的精细 Section 与等待回退重建的 Proxy Section）。
     - `lod_cut.rs` 执行四阶段扁平切分：更新单实体多级 LOD 租约 → 汇总各 `group_id` 的可见子成员 `GpuReady` 计数并按父级链门控原子翻转 `GroupResidencyTable.is_split` → 同帧原子切换粗级 HLOD 与子成员可见性及 `MeshRenderer` 档位 → 同步非 LOD 普通实体的 `Auto`/`AlwaysResident`/`OnDemand` 租约。
   - `residency.pump_evictions(frame_id)` 按 Grace TTL 与 Soft/Hard 水印 LRU 淘汰零引用资产；`Application::take_frame_gpu_ops()` 产出 `preuploads` 与 `evictions` 交由四端宿主调用 `PbrRenderer::sync_gpu_residency()`，再将返回的 `GpuResidencyEvent` 回写 `residency`。

### 预估改动面

- **过程宏与 ECS 核心**：`engine/macros/bevy_ecs_*` 与 `engine/runtime/ecs/`（扁平化与宏路径收敛）、`Cargo.toml`。
- **运行时核心模块**：`engine/runtime/fileloader/`（新增 `ecs_asset.rs`、`world_format.rs`，删除旧 `world_streaming.rs`）、新增 `engine/runtime/residency/`、重组 `engine/runtime/scene/{components,streaming}/`（删除旧 `scene/lifecycle.rs` 与巨石 `scene/streaming.rs`）、`engine/runtime/render/`（`sync_gpu_residency`）、`engine/runtime/application/`、`engine/runtime/gameplay/`。
- **构建与 CLI**：`engine/tools/resource-build/partition/`（替换旧 `world_partition.rs`）、`cook.rs`、`pak.rs`、`project.rs`、`engine/tools/cli/analyze.rs` 及调用点。
- **编辑器与四端启动器**：`engine/editor/`（Rust 服务、实时分区、Safe-Save）与 `engine/editor/ui/src/panels/{HierarchyPanel,StreamingPanel}.tsx`、`engine/launchers/{web,native,android,editor-win}/`。
- **示例与测试**：迁移 `examples/world-streaming-demo/` 到显式 `Persistent` / `Streaming` 域 + 统一 `falx.lod`（含多级 HLOD 演示）+ `falx.level_ref`，补齐各层单元测试与回归套件。
- **Wiki 目标**：更新 `docs/wiki/engine/world-streaming-and-lifecycle.md`、`docs/wiki/engine/architecture.md`、`docs/wiki/engine/gameplay-and-ui.md`、`docs/wiki/engine/ecs.md`。

## 验收

- **纯 ECS 与五层单向边界** → `engine/runtime/ecs/` 不存在 `bevy_ecs/` 二级子目录，不存在 `fields.rs`、`document.rs` 或任何场景/流送逻辑；`engine/macros/bevy_ecs_*` 源码归位至 `engine/macros/`；`residency/`、`scene/{components,streaming}/`、`fileloader/{ecs_asset,world_format}.rs` 职责单一且无循环导入；`render/` 无 `apply_streaming_gpu_ops` 残留，四端统一调用 `sync_gpu_residency()`；验证证据：目录核查、全仓符号检索与 Release 编译/Clippy（含 `wasm32-unknown-unknown`）零告警通过。
- **显式层级域驱动与零类型硬编码** → `Persistent Section` 域与 `always_loaded = true` 盒中的任意实体进入常驻加载，`Streaming` 域中的局部点光、局部脚本、局部 UI 与网格按 `lod_range` 落入空间 `Section Box` 而非强塞进 `Section 0`，不含灯光的 `falx.level_ref` 子关卡正常复用主 Level 常驻光照，未启用分区的既有单场景（`small-scene`、`pbr`、`gameplay-ui-demo`、`shader-material-v2-demo`）零迁移通过；验证证据：`falx-build` 分区单测与存量示例 Cook/加载回归全绿。
- **统一 `falx.lod` 单级/多级 LOD 与多级 HLOD 零闪烁切分** → 同一 `falx.lod` 组件支持纯 `lod_range` 分桶、单体多级 `levels` 切换以及至少两级链式 1→N HLOD（精细物体 → HLOD0 → HLOD1），与 `SubLevel` 零绑定，切分与回退均在目标 `GpuReady` 后同帧原子切换且无单帧空白或重叠，孤立组与环引用在校验期被拒绝；验证证据：`falx-runtime` 与 `falx-build` 多级 LOD/HLOD 单元测试与负向校验测试全绿。
- **编辑器域管理、流送控制与 Safe-Save** → 编辑器 `HierarchyPanel` 能区分并操作 `Persistent` / `Streaming` / `Section Box` 域节点，`StreamingPanel` 统一面向 `Section Box` 支持手动 Pin/Unload、DataLayer、全量加载、预算监控、零引用回收与 Analyze 报告，保存主场景不丢失未加载的自动分桶实体且不覆写未加载的 `falx.level_ref` 文件；验证证据：`falx-editor`（默认及 `native-editor`）测试套件全绿，编辑器前端 `tsc --noEmit` 与 `vite build` 通过。
- **基准示例与文档同步** → `examples/world-streaming-demo` 完整迁移至新 schema（含显式 `Persistent` / `Streaming` 域、`falx.lod` 多级 LOD+HLOD、`falx.level_ref` 子关卡且子关卡不重复放全局光），`falx-cli` 与工作区全量 Release 测试通过，4 篇 Wiki 校验零错误；验证证据：`cargo test --workspace --release --locked` 与 `wiki-tool.mjs validate docs/wiki` 全绿。
