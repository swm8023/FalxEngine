> 由 scope skill 于 2026-12-18 生成
> 状态：已批准 2026-12-18
> 读者：实施 Agent 与审阅者

# PSO 优化、Canonical Layout 与类 Unity SRP Batcher 持久化合批

## 目标

- **受影响对象**：`falx-runtime` 的 RHI 接口与 `wgpu` 后端、`falx-shader-build` 离线反射/编译层、引擎内置 WESL 着色器与清单（`scene_common`、`lit`、`shadow`、`velocity`）、`render/graph` 内核、`render/scene_draw` 场景绘制调度层、`render/cache`、`render/draw_resources`、`render/features`（`features`、`forward`、`shadow`、`planar`）、`render/pipeline`（`pipeline`、`render`、`sync`）以及 `falx-cli` Shader 构建入口。
- **当前问题**：
  1. **PSO 变体冗余与 Early-Z 失效**：内置 `lit` 仍把 `USE_BASE_COLOR_TEXTURE` 作为编译期变体，把有/无贴图材质拆成两份 PSO；`USE_ALPHA_MASK = false` 时 `lit.wesl` 仍存在运行期 `(material.texture_flags & 256u) != 0u` 触发的 `discard`，关闭了纯不透明物体的硬件 Early-Z / Hi-Z；`PrePass` 与 `Velocity` 对纯不透明物体同样带有运行期 `discard` 并强制绑定 `@group(1)`。
  2. **PipelineLayout 未共享与 Layout 碎片化**：`WgpuDevice::graphics_pipeline` 为每个 PSO 新建 `wgpu::PipelineLayout`（DX12 下对应独立 `ID3D12RootSignature`），切换同布局 PSO 仍会刷新根签名；按单个 Shader 稀疏反射生成 `BindGroupLayout` 和 DX12/SPIR-V 寄存器映射，导致自定义 Shader 与内置 `lit` 破坏 `@group(0)`/`@group(2)` 兼容性，被迫在 Draw 循环内重绑 `@group(0)`。
  3. **排序与管理瓶颈**：桌面端 IMR 在 `!reuse_depth` 时把 10-bit（1024 级）线性深度桶放在 `PipelineId` 之上，直接打碎 PSO/材质合批；`PbrShaders::resolve_pass` 在热循环内逐 Draw 做字符串分配与线性查找；`PassTag::Custom` 与扩展 Pass 未接入预热/按需建管线且受 5 个硬编码 `role` 字符串限制而被静默丢弃。
  4. **每帧重打包与逐 Draw 绑定开销**：`ObjectUniformSlab` 每帧清空并全量序列化/上传所有存活可见物体，且 272B 溢出 256B UBO 对齐导致 512B/物体（近半带宽浪费）；每材质分配独立 816B UBO 导致贴图相同的材质也必须切换 `@group(1)`；每 Draw 必须调用 `set_bind_group_with_offsets(2, ...)` 且 `RenderCommand::Binding` 每次都会堆分配 `Vec<u32>`。
  5. **审查发现的正确性与性能隐患**：RenderGraph 混绑 `KeepPassIfEmpty` 与空 `CullPassIfEmpty` 列表会误裁 Pass；`CachedMaterialGroup` 仅凭 `resource_key()` 裸指针校验存在贴图热更新 ABA 风险且 `reset_shaders()` 未清理；方向光阴影视锥 `eye` 漏加 `center`；`RgResolvedResources::texture_view` 沿 `ping_pong_source` 反向回溯；`ParallelRunner` 在 `threshold = 2` 时每帧动态创建销毁 OS 线程；裁剪前后仍存在多次全场景 `O(N)` 遍历。
- **预期结果**：在四端（WebGPU / Windows DX12 离线 DXIL / PC Vulkan / Android Vulkan）视觉等价的前提下，建立面向 **Unity SRP Batcher** 效果的渲染内层循环——最少 PSO 切换、同布局零 RootSignature 刷新、Pass 级 `@group(0)` 严格每 Pass 绑定 1 次、物体与材质数据跨帧常驻 GPU 仅按脏槽位增量上传、同贴图材质做到 0 PSO / 0 `@group(1)` / 0 `@group(2)` 切换；同时完整保留外部工程已有三组 Uniform 自定义 `.wesl` 的兼容回退路径，并修复全部已识别的正确性与性能缺陷。

## 决策基线

### 需求决策

1. **单次统一交付与外部自定义 Shader 兼容**：
   - 将 P0（变体与 Early-Z 清理、`PipelineLayout` 缓存、Canonical Layout）、P1（`ShaderIndex`、`PipelineCache`、IMR 排序优化与审查缺陷修复）及 P2（持久化 GPU 物体/材质缓冲与 Vertex Slot 1 无重绑提交）合并为一个迭代完整交付。
   - 内置几何 Shader 一次性升级至新 Storage + Vertex Slot 1 协议；外部工程已有三组 `@group(1) var<uniform> material` / `@group(2) var<uniform> object` 的自定义 `.wesl` 以及在 `.shader.toml` 声明 `USE_BASE_COLOR_TEXTURE` 的自定义材质清单均保留自动兼容回退路径（当场景无旧自定义 Shader 时零额外分配与上传开销）。
   - 继续在构建期与加载期显式拒绝未升级的旧单 `@group(0)` 混绑几何 Shader。
2. **最少 PSO 切换与纯不透明 Early-Z 保障**：
   - 内置 `lit` 移除 `USE_BASE_COLOR_TEXTURE` 编译变体，使有/无基础色贴图的不透明材质共享同一 PSO；`USE_ALPHA_MASK = false` 保证编译产物无任何可达 `discard`，恢复硬件 Early-Z / Hi-Z。
   - `PrePass` 与 `Velocity` 拆分为纯不透明（无 `discard`、无 `@group(1)`，`pre_depth_opaque` 无 Fragment 阶段）与 Mask 裁剪双通道。
3. **四端一致的持久化 GPU 物体与材质缓冲**：
   - 物体数据与材质参数均跨帧常驻 GPU 显存，仅在变换、渲染状态、活跃平面接收者或材质版本号变化时增量脏更新对应槽位，静态场景下零全量重打包与重上传。
   - 贴图、采样器与 `layer_texels` 组合完全一致的材质共享同一个跨帧缓存 `@group(1)` BindGroup，在它们之间切换不触发 PSO、`@group(1)` 或 `@group(2)` 重绑；不同贴图材质仍按跨帧缓存切换 `@group(1)`，不引入 Bindless 以保持 WebGPU 与 Android 基线一致。
4. **桌面 IMR 无 PrePass 排序规则**：
   - 桌面 IMR 在 `reuse_depth == false` 的不透明、深度预通道与阴影通道采用 **PSO 绝对优先 + 同 PSO 内 6-bit 对数粗深度由近及远**，绝不因深度桶打断 PSO 批次，同时在同 PSO 批次内抑制 Overdraw。
   - `reuse_depth == true` 与移动 TBDR 保持纯状态优先；Transparent 全平台保持严格由远及近 + 稳定平局键；`SortMode` 显式覆写继续生效。
5. **扩展 Pass 与 RenderGraph 语义完整**：
   - `FeatureExtensions` 通过 `RendererListFilter` 使用 `PassTag::Custom` 或自定义目标格式时，管线能够按需构建对应 PSO 并正确参与绘制，不再静默丢弃 Draw。
   - RenderGraph 混绑 `KeepPassIfEmpty` 与 `CullPassIfEmpty` 列表时，只要存在任意 `KeepPassIfEmpty` 绑定即保留该 Pass。
6. **明确不做**：
   - 本轮不实现自动 GPU Instancing 合批、MultiDrawIndirect / GPU Compute Culling、Bindless 贴图数组，也不修改 `FLXRG001` 快照二进制线格式版本或编辑器前端 UI。

### 技术决策

- **RHI 顶点实例槽位与零堆分配命令录制**：
  - `rhi::gpu` 扩展 `VertexStepMode::{Vertex, Instance}`、`VertexFormat::{Uint32, Uint32x2}` 与 `VertexBufferLayout::step_mode`；`RenderState` 同时去重顶点缓冲槽位 0 与槽位 1。
  - `RenderCommand::Binding` 将动态偏移从堆分配 `Vec<u32>` 替换为内联小定长存储（最多 4 个 `u32` + 长度字节），彻底消除命令录制期每 Draw 堆分配。
  - `WgpuDevice::Cache` 增加 `pipeline_layouts: HashMap<Vec<wgpu::BindGroupLayout>, wgpu::PipelineLayout>` 缓存并共享 `wgpu::PipelineLayout`（DX12 共享 `ID3D12RootSignature`）；测试桩 `FakeDevice` 同步实现 `BindGroupLayout` 与 `PipelineLayout` 去重及计数统计。
- **跨四端零陷阱的 Vertex Slot 1 索引机制**：
  - 鉴于 Windows DX12 离线 `PASSTHROUGH_SHADERS` DXIL 下硬件 `SV_InstanceID` 恒从 0 起步且不含 `first_instance`，新路径不依赖 `@builtin(instance_index)` 承载 Draw 偏移，而是通过 **Vertex Buffer Slot 1（`VertexStepMode::Instance`，`@location(7) draw_ids: vec2<u32>`）** 携带 `(object_index, material_index)`（每 Draw 8 字节），经 `draw_indexed(indices, base_vertex, draw_slot..(draw_slot + 1))` 在 WebGPU / DX12 DXIL / PC Vulkan / Android Vulkan 四端原生一致地索引 `objects[object_index]` 与 `materials[material_index]`；需要片元读取时通过 `@interpolate(flat) @location(8)` 透传。
  - 新内置 Shader 最多使用 2 个顶点只读 Storage Buffer（Cutout 通道）、3 个片元只读 Storage Buffer（`materials`、`layer_texels`、`objects`）、8 个顶点属性（`0..=7`）与 9 个阶段间变量（`0..=8`），全部严格低于四端 WebGPU/Vulkan 1.1 最小硬件基线。
- **Canonical PipelineLayout ABI（构建期与运行期单一真相源）**：
  - 定义几何 Pass 的标准布局表：
    - `@group(0)`：按 Pass 类型固定——`ForwardPassGroup0`（11 项：`view`..`reflection_history`）、`ShadowPassGroup0`（`shadow`）、`PrePassGroup0`（`geometry`）；所有内置与自定义几何 Shader 均统一对齐其所属 Pass 的 Canonical `@group(0)`，即使只引用子集（如仅读 `view`）也复用同一布局，彻底删除 `list_group0_pipes` / `DrawItem::pass_group_idx` / `multi_pass_group` 逐 Draw 重绑逻辑。
    - `@group(1)`：新 Storage 路径按 Pass 固定为 `ForwardMaterialStorageGroup1`（`materials` SSBO + 6 张 PBR 贴图 + `base_color_sampler` + `layer_texels`）或 `CutoutMaterialStorageGroup1`（`materials` SSBO + `albedo` + `linear_sampler`）；纯不透明深度/速度通道使用共享 `empty_layout` + `empty_bind_group`；旧自定义 `@group(1) var<uniform> material` 走反射布局兼容路径。
    - `@group(2)`：新 Storage 路径按 Pass 固定为 `ForwardObjectStorageGroup2`（`objects` SSBO + `lightmap` + `planar_color`）或 `MinimalObjectStorageGroup2`（`objects` SSBO）；旧自定义 `@group(2) var<uniform> object` 走反射动态偏移 UBO 兼容路径。
  - `falx-shader-build`（`dx12_options`、`spirv_options`、`buffer_fields` 展开运行时数组元素类型）与运行时 `PipelineCache` 共享同一套 Canonical 槽位与寄存器映射规则，保证离线 DXIL/SPIR-V 与 `wgpu-hal 30.0.1` 的 RootSignature / DescriptorSetLayout 100% 一致。
- **数据驱动的 `ShaderIndex` 与 `PipelineCache`**：
  - 加载或重载 `ShaderLibrary` 时预建只读 `ShaderIndex`（`AssetUid -> ShaderId` 及按 `(ShaderId, PassTag, AlphaMode, use_base_color_texture)` 查表的 O(1) 路由），移除热循环内 `to_canonical()` 堆分配与 `variants` 线性扫描。
  - 以数据驱动的 `PipelineKey`（`variant`、目标格式/样本数、光栅/混合/深度状态）和 `Pipeline` 预计算能力标记（`pipeline_layout_id`、`material_abi`、`object_abi`、`uses_lightmap`、`uses_planar_color`）取代硬编码 `role` 字符串分支；`PipelineCache::get_or_create` 同时支持预热与 `prepare_alive_lists` 按需补建，并以 `(pipeline_layout_id, shader_program_id, raster_state_id)` 编码 `pso_sort_id`。
- **持久化 GPU 缓冲与按脏增量上传**：
  - `MaterialStorageBuffer` 归属 `GpuResourceCache`（全设备共享，按 `AssetUid -> MaterialSlot(u32)` 分配与复用），仅在 `MaterialAsset` 版本变化时上传 816B 脏槽位；`MaterialTextureGroupCache` 使用单调 `(GpuTexture::version, sampler_key, map_buffer_version)` 替代裸指针地址校验以根治热更新 ABA 并在 `reset_shaders()` 时同步清理。
  - `SceneObjectBuffer` 归属 `PbrRenderer`（按 `view_key` 持久管理，随 `retire_missing_view_histories` 同步回收离场视图），按 `(object_key, receiver_submesh)` 分配 16B 对齐的 272B 槽位，保留每槽位上次上传字节快照，帧内仅合并连续脏槽位做最少次 `upload_buffer`；利用 GPU 队列上 `write_buffer` 相对后续 `submit` 的严格提交序，跨在途帧安全无竞态。
  - `DrawInstanceBuffer` 归属每 `FrameSlot`（与在途帧隔离），每帧按排序后的存活列表顺序打包 8B/Draw 的 `DrawInstance` 并单次上传。
- **轻量常驻并行执行器与早期裁剪去重**：
  - `ParallelRunner` 在 Native 端改为可复用的常驻标准库轻量线程池（零外部 Crate 依赖，由 `PbrRenderer` 持有），列表编译并行阈值改为按**总命中 Draw 数（默认 `>= 512`）**门控，`wasm32` 保持确定性顺序执行。
  - `RenderScene` 维护按场景变更版本失效的不可变 `Arc<[PbrDrawItem]>` 快照，静态/漫游帧零全量克隆；`FrameQueue::collect` 复用 `ScenePrimitive` 缓存的世界包围盒；`FrameRendererLists::prepare_view` 在 Stage 1 + Stage 2 粗裁剪后仅针对可见对象并集执行轻量化准备（lightmap 查询、`excluded_lights`、子网格世界中心），并将 Pass 级 View/Sky/Planar Uniform 准备从 `FrameRendererLists` 拆离。

## 设计视图

### 功能设计

- **四端视觉与特性等价**：`MainPbrPipeline`、`PreviewPipeline`、方向光/点/聚光立方体软阴影、预深度与物体运动向量、GTAO、镜面平面反射与双投影光学透镜折射、前向多光源 PBR、天空盒、玻璃折射快照、透明物体由远及近混合、完整后处理与 TAA/自动曝光、GPU 蒙皮动画与扩展特征在 WebGPU / DX12 / PC Vulkan / Android Vulkan 上保持视觉等价。
- **SRP Batcher 级合批与状态切换收敛**：
  - 同一场景内混合无贴图与有贴图内置 `Lit` 不透明物体时，全部共享同一 Opaque PSO（双面材质最多增加 1 个 `CullMode::None` PSO，Mask 材质最多增加 1~2 个 AlphaTest PSO），且同布局 PSO 共享同一 `PipelineLayout` / DX12 RootSignature。
  - 每个存活几何 RenderPass 内 `@group(0)` 与 Vertex Slot 1 均严格绑定 1 次；纯不透明材质之间贴图组合相同时（含全部无贴图 PBR 材质及共享贴图调参变体）连续 `draw_indexed` 不触发 `@group(1)` 或 `@group(2)` 切换；仅当贴图组合变化时切 `@group(1)`，仅当 `lightmap`/`planar_color` 变化时切 `@group(2)`。
  - 场景静止或仅移动少量物体（含镜头漫游）时，静态物体与未修改材质零序列化、零 GPU 缓冲上传；仅移动物体、运动停止后收敛 `previous_model` 的 1 帧过渡物体、以及活跃平面接收面触发对应槽位的增量上传。
  - 桌面 IMR 未开 PrePass 时，不透明物体严格留在连续 PSO 批次内，同 PSO 批次内部按 6-bit 对数粗深度由近及远排序；开 PrePass（`reuse_depth = true`）与移动 TBDR 自动切纯状态优先；`PrePass` / `Velocity` 中纯不透明物体不绑定 `@group(1)` 且不执行 `discard`。
- **外部自定义 Shader 与扩展 Pass 行为**：
  - 外部工程自定义 `.wesl` 若升级为 Storage ABI，自动享受完整 SRP Batcher 零重绑路径；若保持旧三组 `@group(1) var<uniform> material` / `@group(2) var<uniform> object`（及可选 `USE_BASE_COLOR_TEXTURE`），构建与运行均自动透明兼容，且仍共享 Pass 级 Canonical `@group(0)` Layout；旧单 `@group(0)` 混绑几何 Shader 继续返回明确升级错误。
  - `FeatureExtensions` 声明 `PassTag::Custom` 或非默认附件格式的 `RendererListFilter` 时，正常编译 PSO、参与 RG 裁剪并绘制，不再静默丢弃；在同一 Pass 混绑 `KeepPassIfEmpty` 与空 `CullPassIfEmpty` 列表时，Pass 保持存活。
- **失败、边界与热更新处理**：
  - 材质参数或贴图热更新时，`MaterialStorageBuffer` 仅更新变更材质的槽位，`MaterialTextureGroupCache` 通过单调版本号精确失效重建，不发生指针地址复用误命中；`reset_shaders()` 同步重置 `ShaderIndex`、`PipelineCache` 与材质绑定组缓存。
  - 物体或材质数量超过当前持久化缓冲容量时按 2 倍受 `capabilities.max_buffer_size` 保护扩容，并在缓冲句柄变更时自动刷新依赖它的 `@group(1)` / `@group(2)` BindGroup；任一帧内错误继续保持 `FrameSlot` 与 `HistoryRegistry` 回滚语义。

### 技术设计

#### 整体方案

在既有五层单向依赖 `rhi ← render/graph ← render/scene_draw ← render/features ← render/pipeline` 内，围绕“Canonical Layout + `PipelineLayout` 共享 + 持久化 Storage 缓冲 + Vertex Slot 1 实例索引 + 旧三组 Uniform 兼容回退”重整 PSO 与数据提交流：

```text
rhi::gpu & wgpu_backend
  ├─ VertexStepMode::{Vertex, Instance} / VertexFormat::{Uint32, Uint32x2}
  ├─ RenderState: Slot 0/1 顶点缓冲去重 + RenderCommand::Binding 内联偏移(零堆分配)
  └─ WgpuDevice::Cache: BindGroupLayout + PipelineLayout 共享缓存 (FakeDevice 对齐)
         ▲
falx-shader-build & engine/assets/shaders
  ├─ Canonical Pass Layout 映射表 (dx12_options / spirv_options / reflection 数组字段展开)
  ├─ lit: 移除 USE_BASE_COLOR_TEXTURE，USE_ALPHA_MASK=false 零 discard，Storage ABI
  ├─ shadow_mask / pre_depth_{opaque,mask} / velocity_{opaque,mask}: 共享 materials_ssbo & Opaque 零 Group 1
  └─ 兼容层: 允许外部自定义 .wesl 使用三组 uniform ABI 及可选 USE_BASE_COLOR_TEXTURE
         ▲
render/graph (纯内核)
  ├─ compute_empty_list_culled_passes: 存在 KeepPassIfEmpty 绑定即保留 Pass
  └─ RgResolvedResources: 按正向重定向解析 Fetch 降级后的最终纹理视图
         ▲
render/scene_draw
  ├─ PersistentObjectStorage (每 view_key 272B 槽位 + 脏区间合并上传) + DrawInstanceBuffer (Slot 1, 8B/Draw)
  ├─ ObjectUniformSlab (仅旧自定义 uniform Shader 存在时按需启用)
  ├─ SortKey: IMR(!reuse_depth) PSO优先 + 6-bit 对数粗深度；Material位按 @group(1) ID 编码
  ├─ RendererListFilter: 增加可选目标格式 (color_format / depth_format) 支持 PassTag::Custom
  ├─ DrawPayload / IndexedDrawSubmitter: StorageIndexed(Slot 1 first_instance) + UniformDynamic 兼容提交
  └─ ParallelRunner: Native 常驻轻量线程池 + 按总 Draw 数阈值并行
         ▲
render/cache + render/features + render/pipeline
  ├─ GpuResourceCache: 持久化 MaterialStorageBuffer + 版本号键 MaterialTextureGroupCache + 懒建 legacy material UBO
  ├─ ShaderIndex (O(1) 路由) + PipelineCache (Canonical Layout + 按需构建 + Layout聚合 pso_sort_id)
  ├─ ViewPassPrep 拆离出 FrameRendererLists；prepare_view 仅处理 Stage 1+2 可见对象并集
  └─ RenderScene 缓存不可变 Arc<[PbrDrawItem]> 快照；PbrRenderer 托管每视图 PersistentObjectStorage 生命周期
```

#### 关键结构

- **RHI 顶点步进与内联绑定偏移（`rhi::gpu`）**：
  - `VertexStepMode { Vertex, Instance }` 与 `VertexFormat::{..., Uint32, Uint32x2}`；`VertexBufferLayout { stride, step_mode, attributes }`。
  - `InlineDynamicOffsets { data: [u32; 4], len: u8 }` 替代 `RenderCommand::Binding` 中的 `Vec<u32>`；`RenderState` 维护 `vertex_buffers: [Option<usize>; 2]` 去重。
  - `WgpuDevice::Cache` 增加 `pipeline_layouts: HashMap<Vec<wgpu::BindGroupLayout>, wgpu::PipelineLayout>`。
- **Canonical ABI 枚举与 `PipelineCache`（`render/features`）**：
  - `MaterialAbi { None, StorageForward, StorageCutout, LegacyUniform }` 与 `ObjectAbi { StorageForward, StorageMinimal, LegacyUniform }`，由 Shader 反射决定。
  - `ShaderIndex` 在 `ShaderLibrary` 绑定/重置时一次性构建，提供 O(1) 的 `resolve_pass(shader_uid, pass_tag, alpha_mode, use_base_color_texture, double_sided, target_format, reuse_depth)`。
  - `PipelineKey { variant, color, depth, samples, cull, blend, depth_write, depth_compare }`；`Pipeline` 附带 `pipeline_layout_id: u16`、`shader_program_id: u16`、`material_abi`、`object_abi`、`uses_lightmap`、`uses_planar_color`，使 `pso_sort_id` 严格按 `(pipeline_layout_id, shader_program_id, raster_id)` 聚合。
- **持久化 GPU 缓冲与 Slot 1 实例表（`render/cache` + `render/scene_draw`）**：
  - `MaterialStorageBuffer`：`uid_to_slot: HashMap<AssetUid, u32>`、复用空闲槽位表、连续 CPU 镜像与脏槽位集合、持久化 `STORAGE | COPY_DST` GPU Buffer；每槽位 816B（16B 对齐）。
  - `MaterialTextureGroupCache`：以 `(layout_key, ssbo_key, tex_keys_and_versions, sampler_key, layer_texels_key_and_version)` 缓存共享 `@group(1)` BindGroup，贴图组合相同的不同材质命中同一条记录并分配同一 `material_group_sort_id`。
  - `PersistentObjectStorage`（按 `view_key` 持有）：`key_to_slot: HashMap<(u64, Option<u16>), u32>`、每槽位 272B CPU 镜像与帧活跃标记、脏槽位列表与连续脏段合并上传、持久化 `STORAGE | COPY_DST` GPU Buffer；视图离场或长时间未见对象自动回收槽位。
  - `DrawInstance { object_index: u32, material_index: u32 }`（8B，`#[repr(C)]`），每帧按存活已排序 `CompiledRendererList` 顺序连续写入 `FrameSlot::draw_instances` 并单次上传。
- **扩展提交项与排序键（`render/scene_draw`）**：
  - `DrawBindingMode { Storage { instance_slot: u32 }, LegacyUniform { object_offset: u32 } }` 取代 `DrawItem` 上硬编码的 `object_offset` 与 `pass_group_idx`。
  - IMR（`!is_tile_based && !reuse_depth`）`SortKey` 编码：`[AlphaTest(1b) | Pipeline(15b) | CoarseLogDepth(6b) | MaterialGroup(18b) | Mesh(16b) | ObjGroup(8b)]`，其中 `CoarseLogDepth(6b)` 使用 `log2` 对数分桶，近处分辨率高于远处。

#### 实现流程

1. **场景同步与不可变快照**：
   - `RenderScene::apply_delta` 增量维护连续 `ScenePrimitive` 与世界 AABB，仅在图元或变换实际变动时重建缓存的 `Arc<[PbrDrawItem]>` 快照；`render_frame` 直接复用快照零克隆组装 `PbrPass`。
2. **视图准备与两段早期粗裁剪**：
   - 确认精确尺寸、TAA 抖动 `view_proj`、`ShadowAtlas` 脏状态（方向光 `Page::eye` 使用 `center + sun_dir * 20.0`）与 `ShaderIndex`。
   - 仅收集活跃相机与脏阴影瓦片并执行 Stage 1 粗裁剪，随后按主相机可见集派生 Planar 捕获并执行 Stage 2 粗裁剪。
   - **仅对 Stage 1 + Stage 2 可见对象并集**解析 GPU 网格、蒙皮任务、材质摘要、lightmap 与 `excluded_lights`（彻底跳过视锥外物体）；拆离后的 `ViewPassPrep` 构造 Pass 级 `@group(0)` Uniform 与 Skybox/Planar 数据。
3. **RenderGraph Setup 与 Compile**：
   - 内置特性与 `FeatureExtensions` 调用 `view.create_renderer_list` 筛选并绑定到 RG；`PrePass` / `Velocity` 与 `Shadow` 均利用 `AlphaMode` 路由至 Opaque（无 `@group(1)`）或 Mask 变体。
   - `compile_graph` 执行空列表裁剪（尊重 `KeepPassIfEmpty` 优先保留语义）与反向 RAW 级联裁剪，分配物理瞬态池，向 post-cull 钩子提供 `alive_list_ids` 与按正向重定向解析的 `RgResolvedResources`。
4. **Post-Cull 持久化脏更新与并行列表编译**：
   - 遍历存活列表涉及的唯一物体与材质：
     - 对 Storage 路径材质，若版本变更则写入 `MaterialStorageBuffer` 脏槽位并合并上传；对 Storage 路径物体，仅比对/写入 `PersistentObjectStorage` 变更槽位（静态物体零写入、零上传）并合并连续脏区间上传。
     - 仅当存活列表命中旧自定义 Uniform Shader 时，才懒建该材质的 `uniform_buffer` 并向 `ObjectUniformSlab` 打包对应物体。
   - 通过 `PipelineCache`（O(1) `ShaderIndex` + 按需构建）解析 PSO 与 `pso_sort_id`，从 `MaterialTextureGroupCache`（共享同贴图 `@group(1)`）与 `ObjectBindGroupCache`（按 `(layout, objects_ssbo, lightmap, planar_color)` 共享 `@group(2)`）解析绑定组。
   - `ParallelRunner` 按总 Draw 数阈值（Native 常驻线程池，`wasm32` 顺序）构建并排序所有存活 `CompiledRendererList`，随后将全部 `Storage` 路径的已排序 Draw 连续写入 `FrameSlot::draw_instances`（8B/Draw）并单次 `upload_buffer`。
5. **RenderGraph Execute 与提交回收**：
   - 每个存活几何 Pass 在开始时严格绑定 1 次 Canonical `@group(0)`，并在存在 `Storage` Draw 时绑定 1 次 Vertex Slot 1 `DrawInstanceBuffer`。
   - `IndexedDrawSubmitter` 遍历排序后 Draw：按需切换 PSO / `@group(1)` / `@group(2)` / VB / IB（全部由 RHI `RenderState` 去重，零堆分配）；Storage Draw 直接发射 `draw_indexed(first..end, base_vertex, instance_slot..instance_slot+1)`，旧自定义 Shader Draw 切回动态偏移 UBO 并 `draw_indexed(..., 0..1)`。
   - 队列提交成功后同步提交 `HistoryRegistry`、回收离场视图的 `PersistentObjectStorage` 与历史纹理、清理 `FrameSlot` 临时状态；失败则完整回滚。

### 预估改动面

- **RHI 层（`engine/runtime/rhi/`）**：顶点步进模式与整型属性格式、双槽位顶点去重、`RenderCommand::Binding` 内联偏移、`WgpuDevice` 的 `PipelineLayout` 缓存。
- **离线 Shader 构建与着色器资产（`engine/tools/shader-build/`、`engine/assets/shaders/`、`engine/tools/cli/`）**：Canonical Layout 寄存器映射与数组字段反射、内置 `scene_common`/`lit`/`shadow`/`velocity` 升级至 Storage + Slot 1 ABI 与 Early-Z / Opaque-Mask 拆分、保留外部自定义三组 Uniform Shader 及可选 `USE_BASE_COLOR_TEXTURE` 的构建兼容。
- **RenderGraph 与场景绘制调度层（`engine/runtime/render/graph/`、`engine/runtime/render/scene_draw/`）**：混绑 `KeepPassIfEmpty` 裁剪修复、`RgResolvedResources` 正向重定向、持久化 `PersistentObjectStorage`、`DrawInstanceBuffer`、IMR PSO 优先 + 6-bit 对数深度 `SortKey`、`RendererListFilter` 目标格式字段、双模式 `IndexedDrawSubmitter` 与常驻线程池 `ParallelRunner`。
- **缓存、特性与管线层（`engine/runtime/render/`、`engine/runtime/render/features/`、`engine/runtime/render/pipeline/`）**：`MaterialStorageBuffer`、版本号键 `MaterialTextureGroupCache`、`ShaderIndex`、`PipelineCache`、拆分 `ViewPassPrep`、`RenderScene` 不可变快照、可见集并集准备、方向光阴影视锥 `eye` 修复、`reset_shaders` 清理与每视图对象存储回收。
- **测试范围**：`falx-shader-build`（Canonical DX12/Vulkan 寄存器映射、Storage 与旧 Uniform 双 ABI、无 `USE_BASE_COLOR_TEXTURE` 的 `lit` 与 `pre_depth_opaque`/`velocity_opaque` 编译单测）、`falx-runtime`（`PipelineLayout` 复用计数、零堆分配绑定录制、RG 混绑策略、持久化 Object/Material 脏更新与零上传验证、同贴图材质零 `@group(1)`/`@group(2)` 切换断言、IMR PSO 优先排序矩阵、`PassTag::Custom` 扩展绘制与旧三组 Uniform 自定义 Shader 兼容回退集成测试）、`wasm32-unknown-unknown` 编译校验、离线 DXIL/SPIR-V/WGSL 重建与可用硬件渲染回归验证。
- **Wiki 目标**：更新 `docs/wiki/engine/architecture.md`（同步 Canonical Layout、`PipelineLayout` 缓存、持久化 `MaterialStorageBuffer`/`SceneObjectBuffer`、Vertex Slot 1 实例索引、新 `SortKey` 规则与旧自定义 Shader 兼容边界）。

## 验收

- **内置 `lit` PSO 减半且纯不透明恢复 Early-Z** → 内置 `lit.shader.toml` 移除 `USE_BASE_COLOR_TEXTURE` 后有/无贴图不透明材质命中同一 PSO，`USE_ALPHA_MASK = false` 产物不含任何 `discard` 指令，`PrePass`/`Velocity` 拆分为无 `@group(1)`、无 `discard` 的 Opaque 变体与 Mask 变体；`falx-shader-build` 反射/字节码校验单测与离线 WGSL/DXIL/SPIR-V 编译通过。
- **`PipelineLayout` 共享与 Canonical `@group(0)` 单次绑定** → 相同布局的多个 PSO（单面/双面/混合/深度复用）在 `WgpuDevice` 与 `FakeDevice` 共享同一 `PipelineLayout`，同一几何 RenderPass 内（含混用仅读 `view` 子集的自定义 Shader）`@group(0)` 严格绑定 1 次且零 `multi_pass_group` 重绑；RHI 与管线集成测试中通过 `FakeDevice` 布局计数与严格 WebGPU 绑定校验。
- **持久化 GPU 物体/材质缓冲仅脏更新且同贴图材质零绑定切换** → 静态场景连续渲染多帧时 `PersistentObjectStorage` 与 `MaterialStorageBuffer` 触发 0 次数据上传，仅修改单个物体变换或单个材质参数时仅上传对应脏槽位；贴图组合相同的不同内置材质连续绘制时提交记录包含 1 次 PSO、1 次 `@group(1)`、1 次 `@group(2)` 与连续 `draw_indexed(..., slot..slot+1)`，无逐 Draw `@group(2)` 切换；`scene_draw` 与 `pipeline` 录制命令断言测试通过。
- **外部旧三组 Uniform 自定义 Shader 无缝兼容且旧单组混绑仍被拒绝** → 外部自定义 `.wesl` 声明 `@group(1) var<uniform> material` / `@group(2) var<uniform> object`（及可选 `USE_BASE_COLOR_TEXTURE`）可正常编译并与内置 Storage 物体在同一 RenderPass 混合渲染且通过严格绑定校验，无旧 Shader 时不分配/打包 `ObjectUniformSlab`；旧单 `@group(0)` 混绑几何 Shader 仍返回明确错误；`falx-shader-build` 与 `pipeline` 混合兼容测试通过。
- **桌面 IMR PSO 优先排序、`PassTag::Custom` 与全部审查缺陷修复生效** → 桌面 IMR `!reuse_depth` 下不同深度但同 PSO 的不透明物体聚合为连续 PSO 批次且批次内按 6-bit 对数粗深度由近及远排序；`FeatureExtensions` 使用 `PassTag::Custom` 及自定义目标格式可正确建管线并提交绘制；RG 混绑 `KeepPassIfEmpty` 与空 `CullPassIfEmpty` 列表不误裁 Pass；材质贴图热更新按版本号精确失效重建且 `reset_shaders()` 清空缓存；方向光阴影视锥 `eye` 居中；全量 `cargo test`、`wasm32` 编译与可用原生/无头渲染回归测试通过。
