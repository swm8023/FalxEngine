> 由 scope skill 于 2026-12-25 生成
> 状态：已批准 2026-12-25
> 读者：实施 Agent 与审阅者

# Shader、材质与渲染运行时架构重构

## 目标

面向 FalxEngine 的内置着色器目录、RHI 管线层、Shader/材质 2.0 编译器与运行时渲染子系统，解决四个在 2.0 落地后暴露出的结构与显存效率问题：

1. `engine/assets/shaders/` 平铺 32 个文件，公共 include 库、材质可选 Surface 着色器与系统内部 Pass 混放；同时材质检查器的 Shader 下拉框仅按 `ResourceKind::ShaderLibrary` 过滤，导致 `shadow`、`skybox`、`tone-map`、`ui` 等非表面着色器混入 3D 材质选项。
2. 运行时模块边界混杂：`DynamicMaterial` 滞留在 `scene/`；`render/cache.rs` 与 `render/features/pso.rs` 职责过载；前/延迟共用视图调度滞留在 `render/features/forward/`；已退役的 `slab.rs` 与 `storage.rs` 分离；RHI 缺少一等 `ShaderModule` 句柄导致后端线性扫描比对源码与字节码。
3. 每个不同 `MaterialLayout` 独占一块持久化 `MaterialLayoutPool` SSBO（最小 32 槽），着色器数量增长时会造成 GPU Buffer 数量线性膨胀、空槽显存浪费与多池扩容抖动。
4. `falx::scene_common::Object` 当前 304 字节，其中 32 字节平面反射字段在绝大多数普通物体上恒为零，16 字节 `flags: vec4<f32>` 仅使用少量标志位，三个 4×4 矩阵存在仿射冗余行。

预期结果：在不破坏现有单文件 `.wesl` 2.0 编写语法、`.material.toml` v2 资产格式及 `Cargo.lock`（零新增外部依赖）的前提下，完成目录与模块边界整理、RHI `ShaderModule` 抽象、全局单一 `MaterialHeap` 材质堆与 192 字节 `Object` 瘦身，并通过四端（WebGPU、Windows DX12、Windows PC Vulkan、Android ARM64 Vulkan APK）全量回归。

## 决策基线

### 需求决策

- **内置着色器四分目录**：将 `engine/assets/shaders/` 拆分为 `include/`（公共库，无 `.shader.toml`）、`surface/`（材质可选 Surface 2.0 着色器）、`system/`（渲染管线内部 Pass）与 `internal/`（GPU 自检探针）；用户工程侧同样通过「无 `.shader.toml` 的 `.wesl` 即为 include 模块」区分。
- **用户导入路径零破坏**：`include/` 目录由编译器直接挂载到 `falx::*` 根命名空间，现有与新建 `.wesl` 源码继续使用 `import falx::surface::*;`、`import falx::scene_common::*;` 等短路径，内置 `StandardLit`/`Unlit` 的 `AssetUid` 保持不变。
- **`ShaderDomain` 驱动的材质选择器与校验**：3D 材质检查器的 Shader 下拉框仅展示反射结果为 `domain == Surface && !hidden` 的着色器，并按内置/工程分类呈现；编辑器后端保存与修改材质 Shader 时拒绝绑定非 `Surface` 域着色器；若历史材质指向非 `Surface` 着色器，面板保留当前值并给出错误提示。
- **加载层与运行时层职责边界**：`engine/runtime/fileloader/` 保持纯资产加载与二进制格式层，不做整体改名；所有运行时 Shader、Material、GPU 资源与视图调度对象归位到 `engine/runtime/render/` 对应子目录。
- **不做的范围**：不修改 `.material.toml` v2 文本格式、`FLXMAT02` 二进制格式、`.fpak` v3 容器格式，不引入 Bindless GPU 扩展依赖，不改动主仓库中未跟踪的 `examples/starfall-front/`，不新增任何外部 Cargo/npm 依赖。

### 技术决策

- **RHI 一等 `gpu::ShaderModule` 句柄**：RHI 新增可复用 `ShaderModule` 资源句柄与 `Device::create_shader_module`，由 `render/shader/` 按 `FLXSHD02` StageBlob 的 32 字节 Blake3 摘要 O(1) 缓存并传入 `GraphicsPipelineDesc`/`ComputePipelineDesc`；删除 `WgpuDevice` 内部的 `Vec<ShaderModule>` 线性源码/字节码比对。
- **全局单一 `MaterialHeap`（`array<vec4<u32>>` SSBO）**：取代按 `layout_hash` 拆分的多 `MaterialLayoutPool`。全引擎所有材质参数均按 16 字节 `vec4<u32>` 块粒度（Segregated Free-List）分配在同一块持久化 SSBO 中；`DrawInstance.material_index` 携带起始 `qword_offset`；编译器按 `MaterialLayout` 自动生成类型安全的 `falx_load_material(base_qword: u32) -> MaterialParams` 向量解包函数。
- **`Object` 瘦身至精确 192 字节**：从 `Object` 中移除 32 字节平面反射字段与 16 字节 `flags: vec4<f32>`；平面反射接收器移入 `View` 内的 `planar_receivers: array<PlanarReceiver, 8>` 侧表，由 `Object` 内 8-bit 索引寻址；`model` 与 `previous_model` 改为 3×4 行主序仿射矩阵（各 48 B），`normal_to_world` 存 3×3 列向量并将 `baked_scale`、`flags_bits: u32`、`excluded_lights: u32` 打包进三个 `.w` 分量。
- **`FLXSHD02` 协议版本升级至 v3**：因 `ShaderDomain`/`hidden`/`category` 元数据扩展及 `material_heap` / 192 B `Object` ABI 变更，将 `SHADER_LIB_V2_VERSION` 从 `2` 升至 `3`，解码器显式拒绝旧版 v2 二进制库，防止 ABI 静默错读。

## 设计视图

### 功能设计

- **编辑器材质检查器（`MaterialInspector2`）**：
  - `#mat-shader` 下拉框仅显示反射表里 `domain === "surface" && !hidden` 的着色器，按「内置着色器」与「工程自定义（支持 `@shader(category("..."))` 或目录分组）」分组展示。
  - 彻底排除 `/engine/shaders/shadow`、`skybox`、`tone-map`、`ui` 以及任何非 Surface 系统/后处理/计算着色器。
  - 若已有材质引用了非 `Surface` 着色器，检查器仍展示当前只读项并显示明确错误提示；通过编辑接口切换材质 Shader 时，后端校验目标必须为 `Surface` 域，否则拒绝并返回结构化错误。
- **编辑器 Shader 检查器（`ShaderInspector`）**：
  - 反射概览卡片补充展示 `ShaderDomain`、`category`（如有）与 `hidden` 标记；其余增量热编译、`.wesl` 行列诊断与 Pass 作用域展示保持一致。
- **运行时动态材质（`DynamicMaterial`）**：
  - 对外玩法 API（`create_dynamic_material`、`set_param`、`set_texture`、`set_render_state`、`swap_material_copying_params`）行为与签名保持 100% 兼容，底层参数写入统一落入全局 `MaterialHeap` 的对应 16 B 块。

### 技术设计

#### 整体方案

重构后，引擎源码与运行时严格遵循四层单向依赖：`fileloader/`（纯加载与二进制资产）← `rhi/`（纯 GPU 原语含 `ShaderModule`）← `render/`（按 `shader` / `material` / `resource` / `view` / `scene_draw` / `graph` / `features` / `pipeline` 分层）← `application/` / `editor/`。

```text
engine/assets/shaders/
├── include/      # scene_common / surface / gbuffer / shading / lighting / passes (挂载为 falx::*)
├── surface/      # lit.{wesl,shader.toml} / unlit.{wesl,shader.toml}
├── system/       # deferred_lighting / shadow / velocity / skinning / light_tiles / skybox / post / tone_map / ui
└── internal/     # primitive / texture_check / compute_check

engine/runtime/
├── fileloader/   # 保持纯加载/编解码层（FLXSHD02 v3、FLXMAT02、.fpak v3、VFS/Streamer）
├── rhi/          # Buffer / Texture / Sampler / ShaderModule / Bindings / GraphicsPipeline / ComputePipeline
└── render/
    ├── shader/     # ShaderIndex、PipelineCache、Blake3 索引的 ShaderModule 缓存
    ├── material/   # 全局单一 MaterialHeap、@group(1) BindGroup 缓存、DynamicMaterial
    ├── resource/   # GpuMesh / GpuTexture / GpuIbl 缓存 + BC/ASTC CPU 软解
    ├── view/       # 前/延迟共用 view_pass、queue、RendererList setup
    ├── scene_draw/ # object_storage（192 B Object + PersistentObjectStorage + Slot 1）+ cull/filter/sort/draw
    ├── graph/      # RenderGraph v2 内核
    ├── features/   # deferred / forward（仅前向几何）/ shadow / planar / skybox / tiles / post / tonemap / ui
    └── pipeline/   # MainPbrPipeline / PreviewPipeline / PbrRenderer
```

#### 关键结构

1. **`ShaderDomain` 与注解扩展**（`fileloader/shader_v2.rs`、`shader-build/frontend.rs`）：
   - `ShaderDomain`：`Surface` | `System` | `PostProcess` | `Ui` | `Skybox` | `Compute`。
   - `@shader(...)` 新增可选参数 `domain(...)`、`hidden`、`category("...")`；含 `eval_surface` 时默认推导为 `Surface`，系统清单按 Pass role 自动推导为 `PostProcess`/`Ui`/`Skybox`/`Compute`/`System`。
   - `ShaderEntry` 与 `ShaderUiSchema` 持久化 `domain`、`hidden`、`category`。
2. **RHI `gpu::ShaderModule`**：
   - 新增资源句柄 `gpu::ShaderModule`（内部持有 `DeviceId` + 后端模块，支持 `same_resource` 与 `resource_key`）及 `Device::create_shader_module(&self, desc: &ShaderModuleDesc<'_>) -> Result<ShaderModule>`。
   - `GraphicsPipelineDesc` 与 `ComputePipelineDesc` 接收已编译的 `ShaderModule`（加入口名与 override constants），`WgpuDevice` 管线缓存键直接以 `ShaderModule::resource_key()` 构成，彻底移除字节码线性扫描与源码驻留。
3. **全局单一 `MaterialHeap`**（`render/material/heap.rs`、`shader-build/frontend.rs`）：
   - GPU 侧：`@group(1) @binding(0) public var<storage, read> material_heap: array<vec4<u32>>;`。
   - 编译器为每个 Surface Shader 生成 `public fn falx_load_material(base_qword: u32) -> MaterialParams`，按 `MaterialLayout` 字段偏移从 `material_heap[base_qword + q]` 执行连续向量加载与 `bitcast`；空参数结构体直接返回默认常量，无需访存。
   - CPU 侧：`MaterialHeap` 维护单一初始预留缓冲（如 16384 qwords = 256 KiB，按 2× 扩容至 `max_buffer_size`）、按 `qword_count` 分桶的 Segregated Free-List（支持 O(1) 分配、材质切换不同步长时旧块立即回收复用）以及连续脏区间合并上传；`@group(1)` BindGroup 缓存键收敛为 `(heap_gen, active_textures, active_custom_samplers)`。
4. **192 字节 `Object` 与 `View.planar_receivers`**（`include/scene_common.wesl`、`render/scene_draw/object_storage.rs`）：
   - `View` UBO 末尾新增 `planar_receivers: array<PlanarReceiver, 8>`（共 256 B，总 `VIEW_UNIFORM_BYTES = 3136`），每视图写入一次。
   - `Object` 严格 192 B（3 × 64 B Cache Line 对齐）：
     - `0..48`：`model_rows: array<vec4<f32>, 3>`（3×4 行主序仿射变换）
     - `48..96`：`normal_meta: array<vec4<f32>, 3>`（`[0..2].xyz` 为 `normal_to_world` 三列；`[0].w = baked_scale`，`[1].w = bitcast<f32>(flags_bits)`，`[2].w = bitcast<f32>(excluded_lights)`）
     - `96..144`：`prev_model_rows: array<vec4<f32>, 3>`（3×4 上一帧仿射变换）
     - `144..160`：`lightmap_uv: vec4<f32>`
     - `160..192`：`custom_data: array<vec4<f32>, 2>`
   - `flags_bits: u32` 位域定义：`bit 0 = prev_transform_valid`、`bit 1 = standard_vertex_path`、`bit 2 = receive_shadow`、`bits 15:8 = planar_receiver_index`（`0` 表示非平面接收面，`1..=8` 对应 `view.planar_receivers[idx - 1]`）。

#### 实现流程

1. **编译与模块缓存链路**：`frontend.rs` 解析 `.wesl` 注解、推导 `ShaderDomain`、生成 `material_heap` 声明与 `falx_load_material` → `synthesize.rs` 合成各 Pass（读取 `falx_load_material(draw_ids.y)` 与 192 B `objects[draw_ids.x]` 辅助函数）→ `scope.rs` 完成自动作用域推算与 Blake3 去重，写入 `FLXSHD02` v3。运行时 `render/shader/` 按 Blob 的 Blake3 摘要懒创建并缓存 `gpu::ShaderModule`，再交 `PipelineCache` 装配 PSO。
2. **帧级材质与对象同步链路**：帧准备期 `render/view/` 打包 `View`（含本帧最多 8 个 `planar_receivers`）与 `UserGlobals`；`render/material/` 将变更材质打包并 `upsert` 到全局单一 `MaterialHeap` 取得 `qword_offset`，全帧单次 `heap.flush()` 合并上传脏块并解析共享 `@group(1)`；`render/scene_draw/` 将可见物体写入 192 B `PersistentObjectStorage`，并在 Slot 1 `DrawInstance` 中写入 `(object_index, material_qword_offset)`。
3. **编辑器过滤与热重载链路**：`ShaderUiSchema` 携带 `domain`/`hidden`/`category` 经 Wasm/Native 桥传入前端；`MaterialInspector2` 过滤下拉选项并按内置/工程分组；单 Shader 热编译 `/api/shaders/compile-one` 同步更新 `ShaderDomain` 与布局，切换材质步长时由 `MaterialHeap` 无缝回收旧块并重新分配。

### 预估改动面

- **内置着色器与编译器**：`engine/assets/shaders/`（目录重排、`scene_common.wesl`、`passes.wesl`、`lighting.wesl`、`velocity.wesl`、`deferred_lighting.wesl` 等）、`engine/tools/shader-build/`（`include/` 挂载、`ShaderDomain`、`falx_load_material` 生成、192 B `Object` 合成模板）。
- **资产格式与 CLI**：`engine/runtime/fileloader/`（`FLXSHD02` v3、`ShaderDomain`、`effective_layout_groups_v2`）、`engine/tools/cli/`（内置路径常量、`project_assets`、`shader_audit`、`project_server`）、`engine/tools/resource-build/`（内置注册与校验）。
- **RHI 与运行时渲染**：`engine/runtime/rhi/`（`gpu::ShaderModule` 与 `WgpuDevice` 缓存重构）、`engine/runtime/render/`（拆分 `shader/`、`material/`、`resource/`、`view/`，合并 `scene_draw/object_storage.rs`，落地全局 `MaterialHeap` 与 192 B `Object`）、`engine/runtime/scene/`（移除 `dynamic_material.rs` 迁入 `render/material/` 并保留 `gameplay` 兼容导出）。
- **编辑器与测试**：`engine/editor/`（后端 `Surface` 域校验、前端 `MaterialInspector2` / `ShaderInspector` / `materialSchema` 过滤与单测）、`engine/tools/`（`post-processing.test.mjs`、`browser.test.mjs`、`host.test.mjs`、`pc-vulkan.test.mjs`、`android.test.mjs`）。
- **项目 Wiki 目标**：更新 `docs/wiki/engine/shader-and-material.md` 与 `docs/wiki/engine/architecture.md`。

## 验收

- 内置 `engine/assets/shaders/` 按 `include/`、`surface/`、`system/`、`internal/` 重排后编译全部内置与工程自定义 `.wesl`（保持 `import falx::*` 不变） → 根目录无平铺残留且所有示例零改动通过编译；`cargo test -p falx-shader-build` 与 `falx shader-audit --project examples/shader-material-v2-demo` 均通过
- 在材质检查器打开任意 3D 材质并尝试通过编辑 API 绑定非 `Surface` 域着色器 → `#mat-shader` 下拉框仅显示 `domain == Surface && !hidden` 的着色器（彻底排除 `shadow`/`skybox`/`tone-map`/`ui`），后端拒绝非 `Surface` 域赋值并返回错误；`materialSchema.test.mjs`、`cargo test -p falx-editor` 与 `browser.test.mjs` 对应断言通过
- 使用 RHI `gpu::ShaderModule` 句柄构建与复用全部图形与计算管线 → `WgpuDevice` 无线性源码/字节码比对代码，`render/shader/` 按 Blake3 摘要 O(1) 复用模块句柄且零新增外部依赖；`cargo test --workspace` 全绿且 `git diff Cargo.lock` 为空
- 场景同时加载不同参数步长的多个 Shader 材质（48 B / 80 B / 256 B）并执行动态修改、步长切换与静态帧渲染 → 全引擎仅分配唯一一块 `MaterialHeap` GPU SSBO，支持 16 B 块释放复用、连续脏区间合并上传与静态帧 0 上传，且代码库零 `MaterialLayoutPool` 残留；`render/material` 单元测试与全局 grep 审计通过
- 渲染包含平面镜面/透镜接收面、TAA 速度、阴影与逐实体 `RenderCustomData` 的场景 → `OBJECT_UNIFORM_BYTES == 192` 编译期断言生效，所有几何与后处理像素响应与重构前保持一致；`cargo test -p falx-runtime` 与 `npm run test:post` 30 项测试全部通过
- 对迁移示例与 `examples/shader-material-v2-demo` 执行四端构建、运行与 Wiki 同步 → WebGPU、Windows DX12、Windows PC Vulkan 离屏/窗口渲染与 Android ARM64 Vulkan APK 导出全部成功，项目 Wiki 同步更新；`npm run test:host`、`npm run test:browser`、`npm run test:vulkan`、`npm run test:android`、DX12/Vulkan `--verify-offscreen` 与 `wiki-tool.mjs validate docs/wiki` 全绿
