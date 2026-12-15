> 由 scope skill 于 2026-12-15 生成
> 状态：已批准 2026-12-15
> 读者：实施 Agent 与审阅者

# 场景模型渲染流程重构：RendererList、RenderGraph 深度集成与分频 Shader 绑定

## 目标

- **受影响对象**：`falx-runtime` 的 RHI 接口与 `wgpu` 后端、`falx-shader-build` 离线反射/编译层、内置与示例 WESL Shader、`scene` 与 `render/sync` 持久化场景表、`render/graph` 内核、新建 `render/scene_draw` 场景绘制调度层，以及 `render/features` 与 `render/pipeline` 全部几何渲染通道与扩展点。
- **当前问题**：
  1. `render_frame` 每帧把 `RenderScene`（`HashMap<Entity, MeshProxy>`）全量展平为 `Vec<PbrDrawItem>`，缺乏持久化连续原语表与缓存世界包围盒；帧内 `FrameQueue::collect`、`planar::prepare_captures` 与 `prepare_view_draws` 多次重复全场景遍历。
  2. `features/forward/forward.rs` 中的 `prepare_view_draws` 高度耦合，在单循环内混杂主相机、PrePass、Shadow Tile、Planar 捕获的剔除、逐对象 Uniform 上传、材质解析与 5 类绘制列表构建；除透明队列外其余通道完全无排序，且 `FeatureExtensions` 无法声明自定义场景绘制过滤。
  3. RenderGraph 不感知 `RendererList`，无法在编译期根据「无物体可画」裁剪 Pass 及级联裁掉上游瞬态资源（如 `OpaqueSnapshot`、`PlanarCapture`），所有绘制数据在图编译前即全量构造。
  4. 几何 Shader 将 View、Object、Material 与贴图全部混绑在 `@group(0)`，每 Draw 均通过 `DrawResources` 维护整套混合绑定与独立对象 Uniform Buffer，制约状态复用并阻碍未来向 BRG Batch / Indirect / Nanite 演进。
- **预期结果**：建立以「早期两段粗粒度剔除 → Setup 期 `Filter` 与 `RgHandle<RendererListTag>` → RenderGraph 编译期空列表 Pass Culling → 存活列表并行构建与分平台排序 → 三组 BindGroup + `UniformSlab` Dynamic Offset 提交」为核心的场景模型渲染框架；同步完成聚焦版 Shader 框架迭代与默认 Pass 回退机制；保持 `RenderGraph` 纯内核单向依赖、四端（WebGPU / DX12 / PC Vulkan / Android Vulkan）视觉等价，并为未来演进至 GPU 持久化 Batch / Indirect Draw / Nanite Meshlet 保留稳定抽象边界。

## 决策基线

### 需求决策

1. **三组标准 BindGroup 拆频与 Uniform Dynamic Offset**：
   - 所有场景几何 Shader 统一升级为三组标准绑定协议：`@group(0)` Pass/View、`@group(1)` Material、`@group(2)` Object（保留 `@group(3)` 供未来 BRG Batch / Meshlet / 用户扩展使用），不保留旧单组 `@group(0)` 混绑兼容层；遇到旧混绑格式自定义 Shader 时在构建或加载期显式报错提示升级。
   - RHI 与离线编译器补齐 `has_dynamic_offset` 与 `set_bind_group` 动态偏移支持；每帧将可见对象统一打包进连续 `ObjectUniformSlab` 单次上传，绘制时通过动态偏移切换对象，避免逐对象创建与上传独立 Uniform Buffer。
2. **聚焦版 Shader 框架迭代与默认 Pass 回退**：
   - 在引擎 `falx::*` WESL 公共命名空间提取标准绑定结构（`View`、`Object`、`Material`、`PunctualLight`、标准顶点输入）与常用阴影/IBL/PBR/平面反射/光照图辅助函数，同步重构内置几何 Shader（`lit`、`shadow`、`velocity`）与仓库示例自定义 Shader（`tiengen_stylized`）。
   - 建立类 Unity 的默认 Pass 回退路由：材质 Shader 按请求的 `PassTag` 优先匹配自身声明的 Pass；未覆写 `ShadowDepth`、`ShadowMask`、`PreDepth`、`Velocity` 时自动回退引擎内置默认 Pass，覆写则自动路由到自定义 Pass。
3. **全量场景几何通道覆盖与扩展开放**：
   - 覆盖 `MainPbrPipeline` 与 `PreviewPipeline` 的全部场景几何通道：`ShadowMap`（方向光与局部光源 Cube 瓦片）、`PrePass`（纯深度与深度+速度）、`PlanarCapture`（镜面与双投影透镜的裁剪深度/不透明/透明）、`ForwardOpaque` 与 `Transparent`。
   - 向 `FeatureExtensions` 开放 `RendererList` 创建、绑定与提交能力，并在 `MeshRenderer` / `MeshProxyDesc` / 场景资产增加向后兼容的 `render_layer_mask: u32`（默认 `1`，兼容既有 `.scene.toml` 与 `.fpak`）。
   - 彻底移除旧 `prepare_view_draws`、`ForwardDraw`、`DeferredForwardDraw` 与 `DrawResources` 混绑逻辑，保留 GPU 蒙皮计算通道与 RG 顶点缓冲读写跟踪。
4. **RenderGraph 深度集成与空列表裁剪策略**：
   - `render/graph` 引入一等句柄 `RgHandle<RendererListTag>` 与 `RendererListCullPolicy`：
     - `CullPassIfEmpty`（默认，用于 `Transparent`、`ShadowMap`、`Planar*` 及扩展几何 Pass）：绑定的必需 `RendererList` 全为空时，RG 编译期直接裁剪该 Pass，不产生上游 RAW 需求，自动级联裁掉仅服务于它的上游 Pass 与瞬态资源（如 `OpaqueSnapshot`、`PlanarCapture`）。
     - `KeepPassIfEmpty`（用于承担 `WriteClear` 清屏语义的 `ForwardOpaque`、`PrePass`，以及含 Skybox 等非列表绘制的 `PlanarBackground`）：列表为空时保留 Pass 的附件清屏、同 RT 合并与非列表绘制语义，防止下游读取未初始化目标，但跳过该列表的 DrawList 构建、排序与绘制提交。
   - 仅存活 Pass 引用且非空的 `RendererList` 才会执行 DrawList 构建、排序与对象缓冲打包。
   - `FLXRG001` 调试快照二进制协议保持 v1 向后兼容（被裁剪 Pass 继续通过现有 `is_culled` 字段呈现）。
5. **早期两段粗粒度剔除与跨端并行**：
   - `RenderScene` 升级为持久化连续原语表，增量维护缓存的世界空间 AABB、渲染层掩码与对象状态。
   - 在 `PbrRenderer` 确认精确视口尺寸、TAA 抖动 `view_proj` 与 `ShadowAtlas` 脏状态后立即执行两段粗裁剪：Stage 1 裁剪主相机视锥与（仅脏时）阴影 Tile 视锥；Stage 2 基于主相机可见镜面/透镜派生并裁剪 Planar 捕获视锥；后续所有 `Filter` 仅在各自粗裁剪可见集内筛选。
   - Native 端通过标准库轻量阈值并行线程池（零新增外部 Crate 依赖）并行执行粗裁剪与存活 `RendererList` 的构建排序；`wasm32` 通过同一无共享可变状态接口顺序执行。
6. **分平台 64-bit `SortKey` 策略**：
   - `gpu::Capabilities` 暴露 `is_tile_based` 区分桌面 IMR 与移动 TBDR。
   - 不透明几何通道全平台严格保证 `Opaque` 先于 `AlphaTest`；IMR 在无 `PrePass` 时按「粗深度桶（Front-to-Back）→ PSO → Material → Mesh → ObjectGroup」排序，当 `ForwardOpaque` 处于 `reuse_depth = true` 时自动切换为「PSO → Material → Mesh → ObjectGroup」状态最小化；TBDR 默认所有不透明与阴影通道走状态最小化优先；Transparent 全平台严格按「渲染队列优先级 → 视空间深度从远到近（Back-to-Front）→ 稳定次级键」排序；`RendererListFilter` 允许显式覆写排序模式。
7. **明确不做**：
   - 本轮不实现 GPU 持久化 Batch Chunk（GPU 驻留实例数组）、自动 Instancing 合批、Indirect Draw、GPU Compute Culling、Meshlet 或 Nanite 管线。
   - 本轮不修改 `FLXRG001` 快照二进制线格式版本或编辑器前端 RenderGraph 面板 UI。

### 技术决策

- **严格单向模块分层**：保持 `rhi` ← `render/graph` ← `render/scene_draw` ← `render/features` ← `render/pipeline` 单向依赖。`render/graph` 仅持有 `RendererListTag`、`RendererListNode`、`RendererListCullPolicy` 与编译后批处理回调钩子，绝不反向依赖材质、网格或 PBR 类型。
- **动态偏移与跨端寄存器对齐**：
  - `gpu::BindingLayoutEntry` 增加 `has_dynamic_offset: bool`（默认 `false`），`gpu::Capabilities` 暴露 `min_uniform_buffer_offset_alignment: u32` 与 `is_tile_based: bool`，`gpu::RenderPass` 增加 `set_bind_group_with_offsets` 并在 `RenderState` 按 Group 槽位去重冗余绑定（含偏移比对）。
  - 几何 Pass 的 `@group(2) @binding(0)`（`object` / `instance`）统一采用动态 Uniform 偏移；`Pipeline` 改为持有按组索引对齐的 `Vec<gpu::BindGroupLayout>`，当某 Pass（如纯不透明 `shadow_depth`）跳过 `@group(1)` 时以缓存空布局占位，保持 `@group(2)` 槽位号恒定。
  - `falx-shader-build` 的 DX12 (`dx12_options`) 与 Vulkan (`spirv_options`) 寄存器映射与 `wgpu-hal` 30.0.1 多 Group + 动态偏移规则严格对齐，并通过原生后端实测校验。
- **统一 `Object` 布局与单次 Slab 打包**：将 `lit.wesl` 中逐接收者的 `planar_receiver_plane` / `planar_receiver_transform` 从 `View` 迁入 `Object`（`View` 仅保留捕获 Pass 的 `capture_plane` / `capture_params`），并合并 `previous_model` 与 `object_flags` 为统一 `Object` 结构体。同一可见对象在 `Shadow`、`PrePass`、`PlanarCapture`、`ForwardOpaque`、`Transparent` 间共享同一份按设备对齐（通常 256B 对齐至 512B 步长）的 `ObjectUniformSlab` 偏移，帧内最多打包一次、整块 `upload_buffer` 一次；其中 `Shadow`/`PrePass`/`Velocity` 全场景共享 1 个 `Group 2` BindGroup，`Forward`/`Planar` 按 `(slab_buffer, lightmap_view, planar_view)` 跨帧/帧内复用 `Group 2` BindGroup。
- **材质 BindGroup 跨帧缓存**：`GpuResourceCache` 按 `(MaterialUid, version, texture_versions)` 缓存 `@group(1)` 材质 BindGroup（区分为完整 PBR 前向材质组与仅含基础色/采样的 Cutout 组），资产热更新触发版本号递增时自动失效重建，零每帧重绑构造。
- **两阶段筛选与构建（Filter-First, Build-Alive-Only）**：Setup 阶段执行轻量的 `RendererListFilter` 匹配（仅遍历对应 `CullViewId` 的粗裁剪索引，不排序、不分配 GPU 缓冲），即时得出精确命中集合与附加统计（如 `has_transmissive`、命中的 `planar_indices`），供 RG 精确声明 `OpaqueSnapshot` / `PlanarColor_i` 读取依赖与执行空列表 Pass Culling；图编译完成后再通过批处理钩子仅为存活的 `RendererList` 执行并行构建与排序。
- **零外部依赖的阈值并行执行器**：在 `render/scene_draw` 封装 `ParallelRunner`，Native 端基于 `std::thread::scope`（仅当待裁剪对象数或存活列表任务量超过阈值时分片调度，避免小场景线程开销），`wasm32` 直接顺序执行，保证两侧逻辑与排序结果完全一致。
- **向 Nanite / BRG 演进的抽象接缝**：`CompiledRendererList` 以 `DrawPayload` 枚举封装绘制载荷（当前提供 `DrawPayload::Indexed(Vec<DrawItem>)`，其中 `DrawItem` 通过 `DrawGeometry::IndexedMesh` 描述几何范围），并通过独立 `DrawSubmitter` 提交命令；未来扩展 `DrawPayload::Indirect` / `DrawGeometry::MeshletCluster` 与 GPU 驱动提交器时，上层 `RendererListFilter`、`RgHandle<RendererListTag>`、RG Pass Culling 与 `RenderFeature` 接口均无需变更。

## 设计视图

### 功能设计

- **场景渲染端到端行为**：
  - `MainPbrPipeline` 与 `PreviewPipeline` 渲染的所有视觉效果（方向光与点/聚光立方体软阴影、预深度与物体运动向量、GTAO、镜面平面反射与双投影光学透镜折射、前向多光源 PBR、天空盒、玻璃折射快照、透明物体从远到近混合、完整后处理与 TAA/自动曝光历史、GPU 骨骼蒙皮预览、自定义项目 Shader）与改造前保持视觉等价。
  - 所有几何通道均获得确定性、平台适配的绘制排序（消除旧 `HashMap` 迭代导致的帧间随机提交顺序）。
- **空列表裁剪与级联行为**：
  - 当视锥内无任何透明物体时，`Transparent` Pass 在 RenderGraph 编译期被裁剪，连带 `OpaqueSnapshot` Pass 自动级联裁剪。
  - 当视锥内存在透明物体但无可见透射（玻璃）物体时，`Transparent` Pass 不声明读取 `OpaqueSnapshot`，`OpaqueSnapshot` 自动被裁剪且 `ForwardOpaque + Skybox + Transparent` 合并为单个物理 RenderPass。
  - 当视锥内无可见不透明物体（如相机朝向纯天空）时，`ForwardOpaque`（与启用的 `PrePass`）按 `KeepPassIfEmpty` 保留附件清屏与同 RT 合并语义，不触发未初始化瞬态资源错误，同时跳过不透明 `RendererList` 的构建、排序与绘制。
  - 当 `ShadowAtlas` 未脏时，跳过阴影粗裁剪与 `ShadowMap` Pass 调度；当脏但某瓦片或全部瓦片无可见投射体时，空瓦片零绘制、全空时 `ShadowMap` Pass 被裁剪。
  - 当镜面/透镜被主相机粗裁剪剔除时，不生成对应 `PlanarCapture` 视锥与 Pass；当捕获视锥内无可见几何时，对应平面绘制 Pass 被裁剪。
- **扩展与自定义 Shader 行为**：
  - 第三方或业务 `RenderFeature` 扩展可在 `add_passes` 中基于当前视图的粗裁剪结果提交自定义 `RendererListFilter`（按 `PassTag`、渲染队列、层掩码 `render_layer_mask` 与排序模式筛选），绑定 `RgHandle<RendererListTag>` 参与 RG 裁剪，并在执行期提交绘制。
  - 自定义 Shader 仅需导入 `falx::*` 并声明需要覆写的 Pass（例如仅写 `[passes.forward]`）；参与阴影与预深度/速度通道时自动回退引擎内置默认 Pass；若自定义 Shader 显式声明了 `shadow_depth` / `shadow_mask` / `pre_depth` / `velocity` Pass，则自动路由至其自定义 Pass。
  - 若加载到未升级的旧式单 `@group(0)` 混绑几何 Shader，系统返回明确的诊断错误，不静默产生错乱绑定或 GPU 校验崩溃。
- **失败与边界处理**：
  - 流式加载尚未就绪的网格继续静默跳过，不阻塞粗裁剪与其余对象绘制；蒙皮网格与自定义顶点着色器对象保守跳过静态 AABB 剔除（不误裁）。
  - 帧构建、图编译、Shader 绑定校验或队列提交任一步骤失败时，沿用既有 `FrameSlot` 与 `HistoryRegistry` 回滚保证，下一帧可干净恢复。
  - 帧内提交超过 `ObjectUniformSlab` 当前容量时自动按 2 倍增长扩容（上限受设备 `max_buffer_size` 校验保护）。

### 技术设计

#### 整体方案

整体架构在既有单向分层中插入独立的场景绘制调度层 `render/scene_draw`，串联持久化场景原语、粗粒度裁剪、RenderGraph `RendererList` 生命周期与分频绘制提交：

```text
rhi::gpu (has_dynamic_offset / set_bind_group_with_offsets / Capabilities::{is_tile_based, min_uniform_buffer_offset_alignment})
   ▲
render/graph (纯内核，零上层 PBR 耦合)
   ├─ handle.rs: RendererListTag / RgHandle<RendererListTag> / RgRendererListToken
   ├─ pass.rs: RendererListCullPolicy::{CullPassIfEmpty, KeepPassIfEmpty} / PassBuilder::use_renderer_list
   ├─ compile.rs: 空列表 Pass 剔除 + 反向 RAW 级联裁剪 → 产出 alive_renderer_lists
   └─ execute.rs: compile_and_execute_with_lists → 触发存活列表批处理构建钩子 → RgPassResources::renderer_list_id
   ▲
render/scene_draw (新增独立场景绘制核心层)
   ├─ primitive.rs: 持久化 ScenePrimitive 表、增量世界 AABB、RenderLayerMask
   ├─ cull.rs: CullViewId / CullFrustum / CullResult / CoarseCuller (两段粗裁剪 + ParallelRunner)
   ├─ filter.rs: PassTag / RenderQueueRange / SortMode / RendererListFilter / MatchedDrawRefs
   ├─ sort.rs: 64-bit SortKey 编码器 (IMR 粗深度桶+状态 / TBDR 状态优先 / reuse_depth 切换 / Back-to-Front)
   ├─ slab.rs: ObjectUniformSlab (设备对齐连续缓冲 + 单次上传) 与 ObjectBindGroupCache
   ├─ draw.rs: DrawGeometry / DrawItem / DrawPayload / CompiledRendererList / DrawSubmitter
   └─ registry.rs: RendererListSystem (Setup 过滤注册 + Post-Cull 并行构建排序 + Execute 查表提交)
   ▲
render/features & render/pipeline
   ├─ features.rs: 多 Group Pipeline (Vec<BindGroupLayout>)、PassTag 默认回退路由、Pass 级 Group 0 绑定
   ├─ cache.rs: GpuMaterial 跨帧 Group 1 BindGroup 缓存 (forward + cutout)
   ├─ shadow / forward / planar / skybox: 全面改写为 Filter → use_renderer_list → Group 0 + DrawSubmitter
   └─ pipeline.rs: ViewCull(两段粗裁剪) → BuildGraph(Setup Filter) → compile_and_execute_with_lists(Post-Cull 并行构建)
```

#### 关键结构

- **RHI 扩展（`rhi::gpu`）**：
  - `BindingLayoutEntry { binding: u32, visibility: ShaderStages, kind: BindingKind, has_dynamic_offset: bool }`。
  - `Capabilities` 增加 `min_uniform_buffer_offset_alignment: u32` 与 `is_tile_based: bool`。
  - `RenderPass::set_bind_group_with_offsets(&mut self, index: u32, bindings: &Bindings, dynamic_offsets: &[u32])`，并在 `RenderState` 维护每槽位最近一次绑定句柄与动态偏移实现冗余跳过。
- **RenderGraph 列表契约（`render/graph`）**：
  - `RgHandle<RendererListTag>` 与 `RgRendererListToken` 复用 `generation` + `pass_id` 校验体系。
  - `RendererListCullPolicy { CullPassIfEmpty, KeepPassIfEmpty }` 挂在 `PassNode` 的列表引用记录上。
  - `RenderGraph::compile_and_execute_with_lists(device, encoder, env, prepare_lists)` 在 `compile_graph` 完成后、`Execute` 前回调 `prepare_lists(device, &alive_list_ids, env)`；原有 `compile_and_execute` 委托为无操作回调保持兼容。
- **持久化场景原语（`render/sync.rs` + `render/scene_draw`）**：
  - `RenderScene` 内部维护连续 `primitives: Vec<ScenePrimitive>` 与 `entity_to_slot: HashMap<Entity, u32>`（swap-remove O(1) 删除），`MeshProxyDesc` 增加 `render_layer_mask: u32`（默认 `1`）；在 `apply_delta` 增量更新变换与静态世界 AABB（或于网格可用时补算），`PbrPass` 直接携带紧凑只读快照供视图消费。
- **粗裁剪与筛选结构（`render/scene_draw`）**：
  - `CullViewId(u16)` 标识视图内各个裁剪相机（`Primary`、`ShadowTile(i)`、`PlanarCapture(i)`、`PlanarDiverging(i)`）。
  - `RendererListFilter` 完整表达筛选与排序意图：`cull_view: CullViewId`、`pass_tag: PassTag`、`queue: RenderQueueRange`、`layer_mask: u32`、`require_cast_shadow: bool`、`require_transmissive: Option<bool>`、`exclude_slot: Option<(u64, usize)>`、`reuse_depth: bool`、`sort_mode: SortMode`。
  - `SortKey(u64)` 统一 64-bit 升序键：
    - `PlatformOpaque`（IMR 且 `!reuse_depth`）：`[AlphaTest(1b) | NearToFarBucket(10b) | PipelineId(14b) | MaterialId(16b) | MeshId(15b) | ObjectGroupId(8b)]`。
    - `PlatformOpaque`（TBDR 或 `reuse_depth`）：`[AlphaTest(1b) | PipelineId(16b) | MaterialId(18b) | MeshId(18b) | ObjectGroupId(11b)]`。
    - `DepthPrePass` / `Shadow`：`AlphaTest(1b)` 居最高位，其余按 IMR（粗深度 + PSO + Mesh）或 TBDR（PSO + Mesh）编码。
    - `BackToFront`：`[QueuePriority(8b) | FarToNearDepth(24b) | PipelineId(12b) | StableTieBreaker(20b)]`。
- **紧凑绘制载荷与提交器（`render/scene_draw`）**：
  - `DrawGeometry::IndexedMesh { vertex_buffer, vertex_bytes, index_buffer, index_bytes, first_index, index_count, base_vertex }`（未来可扩 `Indirect` / `MeshletCluster`）。
  - `DrawItem { sort_key: u64, pipeline_key: PipelineKey, material_group: Option<u32>, object_group: u32, object_offset: u32, geometry: DrawGeometry }`。
  - `CompiledRendererList { payload: DrawPayload }`（`DrawPayload::Indexed(Vec<DrawItem>)`），由 `DrawSubmitter` 在执行期绑定 Group 1 / Group 2（含 dynamic offset）并提交 `draw_indexed`。
- **标准 Shader 三组绑定协议（`engine/assets/shaders/`）**：
  - `@group(0)`：Pass/View 级资源（`view` / `shadow` / `geometry` Uniform 及 Pass 级只读贴图/采样器），整 Pass 恒定。
  - `@group(1)`：Material 级资源（`material` Uniform、`layer_texels`、`base_color/normal/mr/occlusion/emissive/detail` 贴图与材质采样器；Cutout Pass 仅需 `material` + `base_color_texture` + `base_color_sampler`）。
  - `@group(2)`：`@binding(0)` 动态偏移 `object` Uniform（含 `model`、`normal_to_world`、`lightmap_uv`、`lighting`、`previous_model`、`object_flags`、`planar_receiver_plane`、`planar_receiver_transform`）；前向 Pass 附加 `@binding(1) lightmap` 与 `@binding(2) planar_color`。
  - 公共 WESL 模块（如 `falx::scene_common`、`falx::pbr_lighting`）向内置及工程自定义 Shader 提供可复用结构、绑定与着色函数。

#### 实现流程

1. **场景同步与视图准备**：
   - `RenderScene::apply_delta` 增量维护连续 `ScenePrimitive` 数组与世界 AABB；`PbrRenderer::draw` 获取 `FrameSlot`、解析驻留 GPU 网格/材质与蒙皮任务并预热所需多 Group `Pipeline`（含 PassTag 默认回退变体）。
   - 计算视图精确尺寸、`view_proj`（含后处理 TAA 抖动与命名历史导入）、光照打包与 `ShadowAtlas` 脏检测。
2. **早期两段粗粒度剔除（`ViewCull`）**：
   - Stage 1：确定主相机视锥与（仅当 `ShadowAtlas` 脏时）所有阴影 Tile 视锥，通过 `ParallelRunner` 在 Native 端并行分片剔除（`wasm32` 顺序），产出各 `CullViewId` 的 `CullResult`。
   - Stage 2：若管线启用 `PlanarFeature`，仅遍历主相机 `CullResult` 识别可见镜面与透射透镜，派生 Planar 捕获视锥（含发散透镜远场投影）并粗裁剪，分配对应瞬态颜色/深度 RG 句柄。
3. **RenderGraph Setup（`Filter` → `RendererListHandle`）**：
   - `Recipe::build_view` 执行各内置 Feature 与 `FeatureExtensions` 的 `prepare` 与 `add_passes`。
   - 每个几何通道调用 `view.create_renderer_list(graph, name, filter)` 在对应 `CullResult` 内做轻量匹配，得到 `RgHandle<RendererListTag>` 与即时命中特征（如是否命中透射材质、命中的平面捕获索引列表），并仅按实际命中声明 `OpaqueSnapshot` / `PlanarColor_i` 读取依赖；随后调用 `pass.use_renderer_list(handle, cull_policy)` 注册到 RenderGraph。
4. **RenderGraph Compile（空列表裁剪与级联）**：
   - `compile_graph` 先校验句柄代数并执行 Fetch 降级与同 Pass 访问合法性检查，构建依赖边。
   - `cull_dead_passes` 结合 `RendererListCullPolicy` 将所有必需 `CullPassIfEmpty` 列表皆为空的 Pass 排除出活跃集合，再做反向 RAW 传播（自动级联裁掉 `OpaqueSnapshot`、`PlanarCapture`、`ShadowMap` 等无消费方上游 Pass），最后汇总所有存活 Pass 引用且非空的 `alive_renderer_lists`。
   - 正常完成相邻同 RT RenderPass 合并（`ForwardOpaque + Skybox + Transparent` 仍可合并为 1 个物理 RenderPass）、Load/Store 推导、Memoryless 判定与物理池分配。
5. **Post-Cull 并行构建与排序（仅存活列表）**：
   - `compile_and_execute_with_lists` 调用 `RendererListSystem::prepare_alive_lists(device, &alive_list_ids, env)`：
     - 收集所有存活列表去重后的可见对象，统一写入帧级 `ObjectUniformSlab`（设备对齐偏移，每对象仅打包一次）并单次 `upload_buffer` 上传。
     - 通过 `ParallelRunner` 并行处理各存活列表：解析 `PassTag` 路由（自定义优先、内置回退）、查找跨帧缓存的 Group 1 材质组与 Group 2 对象组索引、按设备 `is_tile_based` 与 `Filter` 配置编码 64-bit `SortKey` 并排序，生成 `CompiledRendererList`。
6. **RenderGraph Execute（分频绑定与提交）**：
   - 每个存活几何 Pass 通过 RG `FrameBindGroupCache` 绑定 `@group(0)`（Pass/View 绑定一次），随后调用 `DrawSubmitter` 提交 `CompiledRendererList`：仅在材质变化时切 `@group(1)`，按 `object_group` 与 `object_offset` 切 `@group(2)` 动态偏移，由 `gpu::RenderPass` 去重冗余状态并录制 `draw_indexed`（ShadowMap 多 Tile 各自设置 viewport/scissor 并提交对应 Tile 的 `RendererList`）。
   - 队列提交成功后同步推进 `rg_cache.commit_frame_submission`、`ObjectUniformSlab` 帧槽位复位与历史提交；出错则完整回滚。

### 预估改动面

- **RHI 层**：`engine/runtime/rhi/api/`（`gpu.rs` 动态偏移与能力位、冗余绑定去重）与 `engine/runtime/rhi/wgpu/`（`wgpu_device.rs`、`gpu_device.rs`）。
- **离线 Shader 编译与着色器资产**：`engine/tools/shader-build/`（多 Group / 动态偏移 DX12 & Vulkan 映射与单测）、`engine/runtime/fileloader/shader.rs`、`engine/assets/shaders/`（新增公共 `falx::*` WESL 模块、重构 `lit` / `shadow` / `velocity`）与 `examples/tiengen-demo/assets/shaders/`（迁移自定义 Shader）。
- **场景与同步层**：`engine/runtime/scene/`、`engine/runtime/fileloader/cooked.rs`（向后兼容 `render_layer_mask`）与 `engine/runtime/render/sync.rs`、`engine/runtime/render/render.rs`、`engine/runtime/render/pbr.rs`。
- **RenderGraph 内核**：`engine/runtime/render/graph/`（`handle.rs`、`pass.rs`、`graph.rs`、`compile.rs`、`execute.rs` 与核心单测）。
- **新增场景绘制调度层**：`engine/runtime/render/scene_draw/`（原语表、粗裁剪、Filter、SortKey、UniformSlab、DrawItem/DrawSubmitter、并行执行器与完整单测）。
- **渲染缓存、特性与管线层**：`engine/runtime/render/cache.rs`、`engine/runtime/render/draw_resources.rs`（大幅精简/替换为 Slab 与对象组缓存）、`engine/runtime/render/features/`（`features.rs`、`forward/`、`shadow/`、`planar/`、`post/setup.rs`、`skybox.rs`）与 `engine/runtime/render/pipeline/`（`pipeline.rs`、`composition.rs`、`tests/`）。
- **测试范围**：`falx-runtime` 与 `falx-shader-build` 全量单测与集成测试（覆盖 RG 空列表裁剪与级联、粗裁剪两段流程、IMR/TBDR 与 `reuse_depth` 排序键、动态偏移与三组绑定、默认 Pass 回退与自定义覆写、Native 并行与顺序结果一致性）、`wasm32-unknown-unknown` 编译校验、离线 DXIL/SPIR-V/WGSL Shader 重建，以及四端或可用本地硬件（WebGPU / DX12 / PC Vulkan）场景渲染回归验证。
- **Wiki 目标**：实施验证完成后更新 `docs/wiki/engine/architecture.md` 的场景同步、RenderGraph、场景绘制调度与 Shader 绑定章节。

## 验收

- **三组 BindGroup 拆频与 Uniform Dynamic Offset 生效** → 所有内置几何 Shader（`lit`/`shadow`/`velocity`）与 `tiengen_stylized` 均按 `@group(0)` Pass、`@group(1)` Material、`@group(2)` Object 编译且在 RenderPass 内 `@group(0)` 仅绑定 1 次、可见对象通过连续 `ObjectUniformSlab` 单次上传与动态偏移提交，旧单组混绑几何 Shader 明确报错；`falx-shader-build` 与 `falx-runtime` 绑定反射/录制单测及离线 DXIL/SPIR-V/WGSL 编译通过。
- **默认 Pass 回退与自定义 Pass 覆写路由正确** → 仅声明 `forward` 的自定义 Shader（如 `tiengen_stylized`）在阴影与预深度/速度通道自动回退引擎内置默认 Pass，声明了自定义 `shadow`/`velocity` Pass 的 Shader 优先路由到自定义 Pass；`PassTag` 路由单测与渲染管线集成测试通过。
- **RenderGraph 空 `RendererList` 触发 Pass Culling 与级联裁剪** → 无透明物体时 `Transparent` 与 `OpaqueSnapshot` 均在编译期被裁且零 DrawList 构建，存在非透射透明物体时 `OpaqueSnapshot` 被裁且 `ForwardOpaque + Skybox + Transparent` 合并为 1 个物理 RenderPass，无不透明物体时 `ForwardOpaque`（`KeepPassIfEmpty`）保留清屏语义且跳过 DrawList 构建与绘制，无可见镜面时跳过对应 `PlanarCapture` Pass；RenderGraph 单元测试与 `pipeline/tests` 集成测试通过。
- **早期两段粗粒度剔除与 Native 阈值并行一致** → 主相机与脏阴影瓦片在 Stage 1 完成粗裁剪（阴影未脏时跳过阴影粗裁剪），镜面/透镜在 Stage 2 按主相机可见集派生粗裁剪；Native 并行模式与单线程顺序模式产出的可见集、排序结果与渲染命令完全一致；`scene_draw` 单测与多线程一致性测试通过。
- **分平台 64-bit `SortKey` 排序规则准确** → 全平台不透明通道 `Opaque` 严格排在 `AlphaTest` 之前；IMR 无 `PrePass` 时按粗深度桶由近及远并兼顾 PSO/Material 局部性，`reuse_depth = true` 与 TBDR 下切换为状态最小化优先；Transparent 全平台严格从远到近且平局稳定；Filter 显式覆写排序模式生效；`SortKey` 排序矩阵单测通过。
- **扩展点开放与全量几何通道功能/视觉回归无退化** → `FeatureExtensions` 可声明自定义 `RendererListFilter`（含 `render_layer_mask`）并参与 RG 裁剪与绘制；`MainPbrPipeline`、`PreviewPipeline`、阴影、预深度/速度、平面镜面/透镜、蒙皮动画与后处理在可用平台（`cargo test`、`wasm32` 编译、无头/硬件渲染回归）视觉与快照行为无退化且 `FLXRG001` 快照解码兼容；全量测试与构建验证证据齐全。
