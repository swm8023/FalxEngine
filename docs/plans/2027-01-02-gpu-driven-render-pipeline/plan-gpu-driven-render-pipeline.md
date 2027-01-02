# GPU 驱动渲染管线 V1 Implementation Plan

> **For agentic workers:** REQUIRED SKILL: Use implement to execute this plan task-by-task. Respect the handed-off git_state: inherit prepared, otherwise prepare; use git-workflow for checkpoint/finalize. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** 在保持材质、可见性和主影一致性的前提下降低从 ECS 到 GPU 的高密度场景提交成本。
**Scope Source:** `docs/scope/2027-01-02-gpu-driven-render-pipeline.md`
**Architecture:** 沿用流送 Cell 和模型表，CPU 维护候选段、资源与可用档快照，GPU 对实例统一选档后逐视图筛选。Hybrid 几何共享完整范围与同档 Cluster，CPU 直接实例绘制保底，GPU 按绑定兼容批次填充索引间接参数。
**Tech Stack:** Rust、wgpu、WESL、React 与 TypeScript，Windows DX12/Vulkan、Android Vulkan、Web。
**Verification:** 运行 `cargo test --release --locked -p falx-runtime --features pc-vulkan` 和下列原生离屏、跨端与场景检查。按规格验收表逐项报告，保持原样例只读，本任务新增验证临时输出限 `build/verification/gpu-driven-render-v1/`。工作区既有测试将运行于隔离树中，沿用其 `build/verification/<task>/` 固定目录并在验后核对清理，系统临时路径定向到本任务验证目录。 A/B/C 使用同一个同步后提交和相同配置，分离 16:9 旧路径百万三角形镜头与独立实例阶梯。城市基准串行等待仅作正确性与串行延迟诊断。

---

### Task 1: 提交基线与验证环境

**Files:**
- Test/Verify: `engine/runtime/render/view/setup.rs`、`engine/runtime/render/scene_draw/draw.rs`、`engine/tools/shader-build/tests/city_gpu.rs`
- Modify: `engine/runtime/render/graph/params.rs`、`engine/runtime/render/shader/index.rs`、`engine/runtime/render/pipeline/tests/skinning.rs`、`engine/tools/shader-build/tests/system_contracts.rs`、`engine/runtime/render/pipeline/tests/tests.rs`

**Acceptance:** 记录旧管线相邻合并条件、真实设备和可运行的基线。

- [x] **Step 1:** 核对已批准稿及 Git 基线，检查本机样例、Rust 目标与独立工作树隔离。 记录与远端未同步的 main 差异，分支切基线后重采三路。
- [x] **Step 2:** 运行 `cargo test --release --locked -p falx-runtime --features pc-vulkan --lib render::view::setup` 与 `cargo test --release --locked -p falx-shader-build --features city-gpu --test city_gpu -- --ignored --exact city_gpu --nocapture`，记录既有测试、GPU 适配器、像素读回与计时结果或具体环境失败。 首次 Vulkan 基线暴露同名 shadow_depth 的材质绑定误入系统契约。用 `cargo test --release --locked -p falx-shader-build --features city-gpu --test system_contracts` 验证混合库正确匹配和错误系统绑定拒绝。
- [x] **Step 3:** 验证通过后通过 git-workflow 单独 checkpoint，限定本单元文件并记录 baseline 结果。

验证记录（独立工作树，origin/main `3b64367`，不含本地主树另行提交的 `615c4da`）。已核对相邻连续实例合并。`render::view::setup` 通过 1 项。修复同名阴影通道匹配后，Web/Vulkan 混合库与系统契约 2 项通过。Intel(R) Graphics，Windows Vulkan，1280×720 Deferred，`city_gpu` 通过，still 阶段 100 帧串行墙钟中位数 3.983 ms、P95 5.002 ms，GPU 1.592 / 1.864 ms。该数据只用于基线诊断，不作 A/B/C 性能结论。

### Task 2: RHI 单批索引间接绘制

**Files:**
- Create: `engine/tools/shader-build/tests/indirect_gpu.rs`
- Modify: `engine/runtime/rhi/api/gpu.rs`、`engine/runtime/rhi/wgpu/gpu_device.rs`、`engine/runtime/rhi/wgpu/wgpu_device.rs`、`engine/runtime/render/graph/tests.rs`、`engine/runtime/profiler/collector.rs`、`engine/runtime/profiler/tests.rs`
- Test/Verify: `engine/runtime/render/graph/resource.rs`、`engine/tools/shader-build/Cargo.toml`

**Acceptance:** Compute 写入的索引间接参数能够在原生后端驱动可核对的离屏三角形和空批。

- [x] **Step 1:** 对现有命令编码、设备能力、参数范围和图资源使用建立测试，验证缺失命令。
- [x] **Step 2:** 实现单批 Indexed Indirect 的记录、能力检查、后端执行和计数区分。运行 `cargo test --release --locked -p falx-shader-build --features city-gpu --test indirect_gpu -- --ignored --nocapture`，从真实渲染读回验证绘制与零计数。 逐条读回五字段，验证非零 firstIndex、正负基址语义、实例差异和连续帧零计数，区分各 Pass 录制数、实际非空数与提交面数。
- [x] **Step 3:** 验证通过后通过 git-workflow 单独 checkpoint，限定本单元文件并记录 indexed indirect 结果。

验证记录。`cargo test --release --locked -p falx-runtime --features pc-vulkan,profiler --lib -- indexed_indirect profiler::tests render::graph::tests render::pipeline::tests::skinning` 46 项通过。Intel(R) Graphics Vulkan 和 DX12 各通过两帧 32×8 离屏读回，每帧逐像素检查 256 点。两条命令 `indexCount=6`，`instanceCount` 从 0/2 变为 1/0，`firstIndex=7/1`，`baseVertex=4/-1`，`firstInstance=0`。基顶点通过真实 VB 取数验证，原生 DXIL 使用内建顶点号的拉取路径须限定基址为零。RHI 只记已录制间接命令，分 Pass 非空及三角数由 Task 5 采集。

### Task 3: Hybrid 几何与模型开关

**Files:**
- Create: `engine/runtime/fileloader/hybrid.rs`、`engine/tools/resource-build/hybrid_cache.rs`
- Modify: `engine/runtime/fileloader/cooked.rs`、`engine/runtime/scene/components/mesh_definition.rs`、`engine/runtime/scene/components/columns/models.rs`、`engine/tools/resource-build/mesh_source.rs`、`engine/tools/resource-build/cook.rs`、`engine/editor/ui/src/core/types.ts`、`engine/editor/ui/src/panels/inspector/MeshDefinitionEditor.tsx`、`engine/runtime/render/resource/resource.rs`
- Modify: `engine/runtime/fileloader/fileloader.rs`、`engine/tools/resource-build/resource_build.rs`、`engine/runtime/render/scene_draw/shadow_blocks.rs`、`engine/runtime/scene/assets.rs`、`engine/runtime/render/sync.rs`、`engine/runtime/scene/streaming/demand.rs`、`engine/runtime/animation/tests.rs`、`engine/runtime/scene/mesh_descriptors.rs`、`engine/runtime/scene/streaming/level_tests.rs`、`engine/runtime/tests/cell_commit.rs`、`engine/tools/resource-build/partition/map_tests.rs`、`engine/tools/resource-build/import_gltf.rs`、`engine/tools/resource-build/import_fbx.rs`、`engine/tools/cli/cli.rs`、`engine/tools/cli/animation_thumbnail.rs`、`engine/editor/service/animation_graph/terrain.rs`、`engine/tools/resource-build/tests/cell_cook.rs`

**Acceptance:** 源导入和平台 Cook 共享一次派生，完整 SubMesh 和同档 BVH 可并用，开关隔离、重导保留。

- [x] **Step 1:** 检查旧 Mesh 格式、源模型覆盖、缓存命中与失效。先测试旧模型缺省、三角覆盖及按原序恢复。
- [x] **Step 2:** 按 section 分簇并重映射关联流，校验层次和范围，贯通缓存、预览和版本。运行 `cargo test --release --locked -p falx-build --lib hybrid`，验证退化、损坏数据、跨档共享及往返。 用 `cargo test --release --locked -p falx-build --test cell_cook final_layout_uses_inherited_lod_and_preserves_explicit_defaults` 验证两模型共享几何时开关独立。以同构三灯记录替代该测试对私有示例的编译期依赖。
- [x] **Step 3:** 验证通过后通过 git-workflow 单独 checkpoint，限定本单元文件并记录 hybrid geometry 结果。

验证记录。真实 GLB 根记录与首个子网格别名导致 2 份缓存，改用源几何序号识别后只写 1 份。`falx-build --lib hybrid` 3 项通过，覆盖三平台同字节、删除和损坏修复、禁用后重导、负基顶点、原序和属性恢复。`cell_cook` 指定测试通过，`node ../../node_modules/typescript/bin/tsc --noEmit -p engine/editor/ui/tsconfig.json` 通过。三平台 Cook 在 Windows 宿主执行，不代表真机验证。

### Task 4: 实例段、距离选档与 CPU 对照

**Files:**
- Create: `engine/runtime/render/driven.rs`、`engine/runtime/render/driven/ranges.rs`、`engine/runtime/render/driven/lod.rs`、`engine/runtime/render/driven/diagnostics.rs`、`engine/runtime/render/driven/submit.rs`（与 Task 5 共用）、`engine/tools/shader-build/tests/driven_scene.rs`（验收入口提前）、`engine/runtime/render/driven/selection.rs`、`engine/assets/shaders/system/select_lod.shader.toml`、`engine/assets/shaders/system/select_lod.wesl`、`engine/runtime/scene/instanced.rs`、`engine/runtime/scene/streaming/lod_cut/ranges.rs`
- Modify: `engine/runtime/scene/streaming/lod_cut.rs`、`engine/runtime/scene/streaming/lod_cut/rules.rs`、`engine/runtime/scene/streaming/lod_cut/selection.rs`、`engine/runtime/scene/streaming/lod_cut/commit.rs`、`engine/runtime/scene/mesh_descriptors.rs`、`engine/runtime/render/sync.rs`、`engine/runtime/render/render.rs`、`engine/runtime/render/pbr.rs`、`engine/runtime/render/view/setup.rs`、`engine/runtime/scene/components/core.rs`、`engine/runtime/render/pipeline/pipeline.rs`、`engine/runtime/render/scene_draw/draw.rs`、`engine/runtime/render/scene_draw/scene_draw.rs`、`engine/runtime/scene/scene.rs`、`engine/runtime/render/pipeline/tests/tests.rs`、`engine/runtime/render/features/planar/mirror_tests.rs`、`engine/tools/shader-build/tests/dual_state_lightmap.rs`、`engine/runtime/render/frame.rs`、`engine/runtime/application/systems.rs`、`engine/runtime/render/scene_draw/cull.rs`、`engine/assets/shaders/system/instance_cull.wesl`、`engine/runtime/render/features/features.rs`、`engine/runtime/fileloader/uid.rs`、`engine/tools/shader-build/tests/system_contracts.rs`、`engine/runtime/scene/streaming/lod_cut/compact_tests.rs`、`engine/runtime/application/application.rs`、`engine/launchers/native/native_launcher.rs`、`engine/launchers/android/android_launcher.rs`、`engine/runtime/scene/streaming/cell_box.rs`

**Acceptance:** 稳定代际身份、跨段约束及增量上传同时服务普通与批量实例。CPU 与 GPU 主影共享可画档。

- [x] **Step 1:** 先贯通 A/B/C 入口、严格状态分组、单档刚性 GPU 实例剔除、索引间接提交和分 Pass 观测。提前使用 Task 5 清单、注册文件和 Task 8 原生入口。运行 `cargo test --release --locked -p falx-shader-build --features city-gpu --test driven_scene --test system_contracts --no-fail-fast -- --include-ignored --nocapture`。传统直接绘制不提供 GPU 间接参数。
- [x] **Step 2:** 经 git-workflow checkpoint 提交已验证的固定档入口，继续本任务的多档与分段。
- [x] **Step 3:** 以跨 Cell、常驻、动态、风动、负缩放、历史失效、60/100/105/110 米和空集为输入编写回归。
- [x] **Step 4:** 实现两级保守段筛选、候选快照与等待档规则、预解析模板、批量操作和 CPU 并行可见表。运行 `cargo test --release --locked -p falx-runtime driven` 与 `cargo test --release --locked -p falx-runtime lod_cut`，检查保留旧档和历史交接。 提供逐帧实际档号观测和 A/B/C 切换。包含 65,537 实例及 {2} 与 {1,2} 跨 Cell 同批，确认每个来源依旧按自身约束选档。 选档使用独立 Compute，在所有阴影及主视图消费前只派发一次。按 Task 5 的实际契约测试与离屏测试核实选择结果。 真实流送表验证同段单次距离区间计算、静止时零成员重选、跨档和异步就绪刷新，兼容入口仍按实体选。
- [x] **Step 5:** 验证通过后通过 git-workflow 单独 checkpoint，限定本单元文件并记录 instance ranges 结果。

单档入口验证。`driven_scene` 在 Intel(R) Graphics 的 Windows Vulkan、DX12 均通过 Forward 和 Deferred 的 A/B/C 对照。160×90，2 个可见立方体与 1 个离屏立方体，主着色共 24 个三角形。C 路径主色和阴影各读回 `[36,2,0,0,0]`，全部出界时实例数归零。与 A 逐通道偏差 ≤ 1，`system_contracts` 7 项通过。此单元只覆盖固定档刚性实例，保留 Legacy 缺省直至其余硬约束验证。

距离档与实例段验证。运行 `cargo test --release --locked -p falx-runtime --features pc-vulkan,profiler --lib -- driven lod_cut render::sync render::scene_draw`，66 项通过，1 项忽略。包含普通与显式实例共用模型、槽位复用、负缩放、静态成员并界和不可信界放行。Windows DX12/Vulkan 的 `driven_scene` 以同一场景的不同来源 {2}、{1,2} 及离屏候选验证实际档号。60 米临时等待保留 0，永久缺档选 2。105 米 B/C 双向交接可区分旧 1 和旧 2，110 米仍保留 1，111 米转 2。65,537 个对象仅末项可见，B/C 主色均为 12 个三角形且图像相同。当前流送沿用既有实体需求计算，选档输入、模板及段级驻留优化继续随 Task 5 实施。

来源段驻留单元。`cargo test --release --locked -p falx-runtime --features pc-vulkan,profiler --lib -- driven lod_cut render::sync render::scene_draw` 通过 67 项，忽略 1 项。使用 ECS 真实安装和资源租约，同 Cell 128 个静态对象，相机从 10 米到 11 米。改前访问 128 行，改后计算 1 个距离区间，访问 0 个成员。移动一项到另一个 Cell 后得到 2 个区间。覆盖 200 米目标、301 米超距和切回传统逐实体选档。动态成员保守保留所有档，未据此推断内存节省。

流送与动静迁移回归。Windows Release 执行 `cargo test --release --locked -p falx-runtime --features pc-vulkan,profiler --lib -- render:: lod_cut scene::instanced hybrid`，257 通过、1 忽略。普通单档以 CellMembership 判归属，变换帧直送、静止后按新位置入段，移除归属后直送。显式批量实例和普通对象复用距离规则挂载。静止帧的段需求缓存与实际 GPU 选档独立验证，整帧 CPU 开销由 Task 8 对照。

实景修正。挂载但没有 Play 会话的世界也按渲染模式提交段需求。绘制相机参与驻留范围，流送源继续管理 Cell 和 HLOD。依赖图允许跨档共享，实际提交的档号单独写入 `MeshBinding`。完整运行 `cargo test --release --locked -p falx-runtime --features pc-vulkan,profiler --lib`，806 通过，3 忽略。`world-streaming-demo` 在 Windows 两后端所有模式下看到塔楼宽度与档号 (14,0/1/2)、(16,0)、(24,0)，B/C 往返轨迹一致，实际材质按站点核对。

### Task 5: GPU Scene、批次与主影提交

**Files:**
- Create: `engine/runtime/render/driven/submit.rs`、`engine/assets/shaders/system/instance_cull.wesl`、`engine/assets/shaders/system/instance_cull.shader.toml`、`engine/runtime/render/driven/resident.rs`、`engine/runtime/render/view/retained.rs`
- Modify: `engine/runtime/render/view/queue.rs`、`engine/runtime/render/view/setup.rs`、`engine/runtime/render/scene_draw/draw.rs`、`engine/runtime/render/scene_draw/object_storage.rs`、`engine/runtime/render/pipeline/pipeline.rs`、`engine/runtime/render/features/shadow/shadow.rs`、`engine/runtime/render/features/forward/forward.rs`、`engine/runtime/render/graph/compile.rs`、`engine/runtime/render/graph/execute.rs`、`engine/runtime/render/shader/index.rs`、`engine/tools/shader-build/synthesize.rs`、`engine/runtime/render/features/features.rs`、`engine/tools/shader-build/tests/system_contracts.rs`、`engine/tools/shader-build/build.rs`、`engine/tools/shader-build/tests/dual_state_lightmap.rs`、`engine/runtime/fileloader/uid.rs`、`engine/runtime/render/scene_draw/scene_draw.rs`、`engine/runtime/render/draw_resources.rs`、`engine/tools/shader-build/tests/driven_scene.rs`、`engine/runtime/render/view/view.rs`、`engine/runtime/render/driven/selection.rs`、`engine/runtime/render/resource/resource.rs`、`engine/runtime/render/scene_draw/filter.rs`、`engine/runtime/render/scene_draw/registry.rs`、`engine/runtime/render/features/post/post.rs`、`engine/runtime/render/features/post/setup.rs`

**Acceptance:** GPU 距离选择只写一次，刚性 Opaque 和 Masked 在两条主色路径及离屏投影均能按实际档间接提交。

- [x] **Step 1:** 记录不同来源同模型的候选和动态状态，检查 CPU 空 RendererList、灯光变化和同几何异材质是否漏画。
- [x] **Step 2:** 实现常驻更新、模板兼容键、候选页命令、视图过滤和阴影旧页清除。运行 `cargo test --release --locked -p falx-runtime --features pc-vulkan render::` 及真实 `indirect_gpu`、`city_gpu`，检查主影、旧路径和 CPU 对照。 在 Task 5–7 每次新增 Compute 时用 `cargo test --release --locked -p falx-shader-build --test system_contracts` 核对 manifest 发现、Naga 双向绑定、精确契约数、ShaderIndex 角色和 Web、DXIL、SPIR-V Cook。用 GPU 档号读回核对 105 米双向交接、60 米等待和永久缺档。离屏投影、同候选跨阈值、仅改光源或 Masked 纹理与 cutoff 对照强制全绘。 检查复用模板、队列过滤、光照图和动态模板参考值拆批，扩展 SubMesh 和组索引，驱动路径在当帧提交前确认刚性主影关联管线。 同时运行 `cargo test --release --locked -p falx-runtime --features pc-vulkan,profiler --lib -- render:: lod_cut scene::instanced hybrid`，核对无效 shadow_clear 反射拒绝与修复重试、归属及移动。按实际可绑定大小分配对象页并使用页内索引，65,537 例只让越界后的第一个对象可见。镜面或透镜额外视图不可重复消费多档。 静止单视图仅在对象页代际、成员、视图、资源和筛选契约一致时复用已完成帧槽的批与剔除调度。用移动相机、跨距离档及换页验证仍按本帧选档、复位计数和重算可见性。
- [x] **Step 3:** 验证通过后通过 git-workflow 单独 checkpoint，限定本单元文件并记录 GPU scene 结果。

常驻剔除输入页单元。Windows Vulkan、DX12 跑 `cargo test --release --locked -p falx-shader-build --features city-gpu --test driven_scene -- --ignored` 均通过。固定视图、无灯、3 个实例，第 8 帧剔除输入和命令模板上传为 0 字节。随后移动 1 个可见物体出界，主色三角形数从 24 变为 12。参数由 GPU 拷贝模板复位，静态页按 32 字节区间比对更新。此处未统计整帧其他资源。

Windows 实机扩大回归。`FALX_VERIFY_SWEEP=1` 运行 `cargo test --release --locked -p falx-shader-build --features city-gpu --test driven_scene --test system_contracts --no-fail-fast -- --include-ignored --nocapture --test-threads=1`，DX12、Vulkan 各 1 项及契约 7 项通过。65,537 项只让末项可见，C 使用两个对象页、两条命令、一条非空，B/C 画面一致。Masked 纹理、灯图分别令批次数从 1 变 2，仅移动灯光、换纹理、改 cutoff 均触发阴影更新，8 帧对照重新生成 Atlas 最大通道差为 0。1,024 与 8,192 物体的静态、动态及多 Cell 组合通过选择数与图像核对。

阴影反射回归。系统与材质 Shader 必须按域分开验证，材质还会派生预深度和速度入口。修正测试库将内置 Shadow 标为默认 Surface 的错误，保留 `shadow_clear` 错误绑定、重试和修复断言。上述运行时组合重跑 257 通过、1 忽略。`city_gpu`、`city_hlod_gpu`、`dual_state_lightmap`（DX12 与 Vulkan）和 `indirect_gpu`（DX12 与 Vulkan）6 项内置 GPU 对照通过。`city_hlod_files_gpu` 依赖独立磁盘 Cook，未计入。

静态批次复用和投影回归。Windows DX12 与 Vulkan 下串行运行 `driven_scene`、`dual_state_lightmap`、`indirect_gpu`、`city_gpu` 与 `city_hlod_gpu` 共 8 例通过。两端复用在途帧槽时相机 3→4 米，1,024 个实例仍全部按本帧切至远档，与 CPU 对照一致。1,024/8,192 的压力数据另记。仅在单主视图、不可变成员、筛选段及对象存储代际不变、无脏投影等条件满足时复用批列表和调度，计数、实际档与视锥每帧更新。全量提取和重排在动态及脏投影情况下仍有开销。

### Task 6: 同档 Cluster 与跨 Mesh 批次

**Files:**
- Create: `engine/runtime/render/driven/clusters.rs`、`engine/assets/shaders/system/cluster_cull.wesl`、`engine/assets/shaders/system/cluster_cull.shader.toml`、`engine/runtime/render/driven/arena.rs`、`engine/tools/shader-build/v2/cluster.rs`
- Modify: `engine/runtime/render/driven/submit.rs`、`engine/runtime/render/resource/resource.rs`、`engine/runtime/render/scene_draw/draw.rs`、`engine/tools/shader-build/synthesize.rs`、`engine/tools/shader-build/tests/indirect_gpu.rs`、`engine/runtime/render/features/features.rs`、`engine/runtime/render/shader/index.rs`、`engine/tools/shader-build/tests/system_contracts.rs`、`engine/runtime/render/view/setup.rs`、`engine/runtime/render/driven.rs`、`engine/runtime/render/scene_draw/scene_draw.rs`、`engine/runtime/render/pipeline/pipeline.rs`、`engine/runtime/render/driven/diagnostics.rs`、`engine/runtime/fileloader/uid.rs`、`engine/runtime/fileloader/shader_v2.rs`、`engine/runtime/render/shader/pipeline_cache.rs`、`engine/runtime/render/shader/shader.rs`、`engine/tools/shader-build/v2.rs`、`engine/tools/shader-build/scope.rs`、`engine/tools/shader-build/tests/driven_scene.rs`

**Acceptance:** 实际执行跨网格单批间接绘制。不同实例的同编号顶点可追溯，页溢出只使未获配单元整段降级。

- [x] **Step 1:** 以局部索引重合、不同材质槽、灯图和模板参考值做正反例，对照跳过层次、禁用细筛和 BVH。
- [x] **Step 2:** 接入同档遍历、计数、扫描、紧排、临时 IB 及顶点拉取。运行真实 `indirect_gpu`，检查读回图像、页内引用、访问与跳过量，覆盖 65,536 边界。 65,537 实例联合验证 CPU RendererList 空、GPU 有输出，先 Count/Scan 核定 IB 与顶点引用容量，后一段溢出时保留前段和 GPU 实际档。保持单批跨 Mesh 正例及纹理、灯图、StencilRef 反例。 实景压力下核验跨 Pass、跨在途帧总量。通过临时索引编码页内引用与局部顶点，复用同一物体内顶点。超出编码或当帧预算时保留完整实例命令，不以显存耗尽为降级条件。 验证 Cluster 计数阶段产生独立的可见叶区间，多工作组并行写索引。修改缓冲布局时同步更新反射名称，旧库必须被拒绝。所有压力测试在配套的程序和 Shader 上执行，不在测试中途替换源。
- [x] **Step 3:** 验证通过后通过 git-workflow 单独 checkpoint，限定本单元文件并记录 cluster draws 结果。

原生 Cluster 提交单元。运行 `cargo test --release --locked -p falx-shader-build --features city-gpu --test driven_scene --test system_contracts --no-fail-fast -- --include-ignored`，双后端 2 项和反射契约 7 项均通过。Windows DX12/Vulkan，160×90，两份几何共用页，三个变换、两种材质参数，局部编号重叠。Forward、Deferred、Velocity 和 ShadowDepth 均见 0 个直接项、9 次节点访问、6 次叶子测试。容量充足时各 Pass 的单个非空命令为 `[108,1,0,0,0]`，另有两条零实例备用命令。限制索引或顶点引用数为 72 时，非空输出分别为 72 个索引和 36 个完整实例索引，仍共 36 个三角形。零容量、禁用细筛、直扫叶子和启用 BVH 对照主色通道误差 ≤ 1。仅验证固定样本，不推断帧时收益。绑定拆分和真实场景仍需另验。

层次与容量验证。前述两后端的三叶用例在逐叶和 BVH 下分别访问 5 与 3 个节点，后者跳过 2 个节点，叶测试 3 降至 1，主色均为 12 个三角形。写入阶段改为消费计数阶段产生的区间，完整覆盖时按原序多工作组复制。旧测试程序与新 Shader 混用曾导致一次 Vulkan 设备丢失，废弃该轮，更新反射绑定名并对步长设非零下界后配套重建。IB 与引用各限 72 和完全回退均通过。

三端联合验证。实际两网格的三个实例单批 `[108,1,0,0,0]`。限制索引或引用容量为 72 时仍保留首批 `[72,1,0,0,0]` 和后段完整 `[36,1,0,0,0]`，限制为 0 时全部走实例，像素通过。BVH 边缘例在直接遍历和层次遍历中访问节点、跳过节点、测试叶子分别为 5/0/3 与 3/2/1，主色均 12 面。纹理和灯图单项变化实测拆批，StencilRef 另有完整状态键单测。

在 4,096 项页内改为每个工作组 64 线程分片扫描，按原顺序分配，合计超限时沿用逐单元回退。GPU 计时取各自 8 帧。8,192 静态实例强制细筛时，DX12 / Windows Vulkan / Android Vulkan 的 ClusterScan 中位数由 14.32 / 12.34 / 23.07 ms 降至 1.17 / 1.03 / 0.94 ms。额外开启 Hi-Z 的对应阶段由 64.93 / 45.57 / 30.21 ms 降至 1.95 / 1.34 / 1.46 ms。阶段变化不直接等于帧时收益。三端容量充分和限制 72 项的植被档号、三角形和像素均通过，Windows 着色器契约 7 项通过。

### Task 7: 双阶段 Hi-Z 与历史

**Files:**
- Create: `engine/runtime/render/driven/hiz.rs`、`engine/assets/shaders/system/hiz.wesl`、`engine/assets/shaders/system/hiz.shader.toml`、`engine/assets/shaders/system/hiz_test.wesl`、`engine/assets/shaders/system/hiz_test.shader.toml`
- Modify: `engine/runtime/render/features/forward/forward.rs`、`engine/runtime/render/pipeline/main_pbr.rs`、`engine/runtime/render/graph/history.rs`、`engine/runtime/render/driven/submit.rs`、`engine/runtime/render/features/features.rs`、`engine/tools/shader-build/tests/indirect_gpu.rs`、`engine/runtime/render/shader/index.rs`、`engine/tools/shader-build/tests/system_contracts.rs`、`engine/runtime/render/driven.rs`、`engine/runtime/render/driven/clusters.rs`、`engine/runtime/render/view/setup.rs`、`engine/runtime/render/pipeline/pipeline.rs`、`engine/runtime/render/driven/diagnostics.rs`、`engine/runtime/rhi/api/gpu.rs`、`engine/runtime/fileloader/uid.rs`、`engine/assets/shaders/system/cluster_cull.wesl`、`engine/assets/shaders/system/instance_cull.wesl`、`engine/tools/shader-build/tests/common/driven.rs`

**Acceptance:** 历史仅预测，当前帧深度确认与补绘先于依赖完整深度的工作，主着色一次。

- [x] **Step 1:** 对照局部遮挡移除、历史失效、Masked 孔洞、近面和奇数边缘，检查背景与父节点复核。 同一运动序列用每帧丢弃预测历史的单次预深度作基准。提交后按需读回主深度零级、阴影图集及 Velocity 调试输出，比较局部遮罩变化、穿越近面、快速转向及恢复帧。
- [x] **Step 2:** 接入常规 Z 最大值层次、第二批深度和速度、主色并集。运行 `cargo test --release --locked -p falx-runtime render::` 及真实 `indirect_gpu`，对比关闭时的覆盖和各 Pass 计数。 在首批输出前为补绘预留 IB 和顶点引用上界，局部遮挡移除时检查灯光读取时序与两批并集。
- [x] **Step 3:** 验证通过后通过 git-workflow 单独 checkpoint，限定本单元文件并记录 Hi-Z 结果。

主视图两阶段单元。Windows Vulkan / DX12 在 TiledForward、Deferred 分别执行完整实例和 Cluster，经 `cargo test --release --locked -p falx-shader-build --features city-gpu --test driven_scene --test system_contracts --no-fail-fast -- --include-ignored` 通过。窗口 159×91，两立方体首帧主色提交 24 三角形，静止遮挡后 12，移走前景同帧补绘 12，主色仍为 12。变更为 161×91 后不使用补绘列表。各帧与关闭 Hi-Z 的主色逐通道偏差 ≤ 1。当前按实例包围体预测，再对放行的树做视锥细筛。相机矩阵任意变化保守失效。节点级遮挡、裁剪孔和单独深度、速度对照仍待验证。

在 Windows DX12、Vulkan 及 Android Vulkan 实际执行 `driven_scene` 同源断言。TiledForward 与 Deferred 的 159×91 奇数尺寸、切到 161×91、完整实例与 Cluster 都验证了移除前景当帧补深度 12 面，主色仅 12 面。另用每帧丢弃预测历史的单次预深度作对照，7 帧遮罩、近面和转向序列中，主深度零级和投影图集差异以及速度调试图差异均在断言精度内，揭开遮罩帧确有 12 面补绘。诊断读回只在提交之后显式调用。

### Task 8: 跨端回归、证据与文档

**Files:**
- Create: `docs/wiki/engine/gpu-driven-rendering.md`、`engine/tools/shader-build/tests/driven_scene.rs`、`engine/launchers/android/examples/driven_probe.rs`、`engine/tools/shader-build/tests/common/driven.rs`、`engine/tools/cli/driven_verify.rs`、`engine/tools/shader-build/tests/common/shader_workspace.rs`
- Modify: `engine/runtime/profiler/collector.rs`、`engine/tools/shader-build/tests/city_gpu.rs`、`docs/wiki/engine/architecture.md`、`docs/wiki/engine/ecs.md`、`docs/wiki/engine/asset-loading.md`、`docs/wiki/engine/world-streaming-and-lifecycle.md`、`docs/wiki/engine/shader-and-material.md`、`docs/wiki/engine/profiler.md`、`engine/runtime/rhi/wgpu/wgpu_device.rs`、`engine/tools/cli/cli.rs`、`engine/tools/cli/Cargo.toml`、`engine/tools/shader-build/build.rs`

**Acceptance:** 逐条记录规格 12 项验收，硬件未验项目保留明确缺口。仅同步已验证事实。

- [x] **Step 1:** 汇集 Windows DX12、Windows Vulkan、Android Vulkan 的真实 A/B/C 和 Web 的兼容检查。核对百万级主视图和独立实例递增序列，分别保留图像、性能和失败信息。
- [x] **Step 2:** 重跑完整工作区、目标平台检查和编辑器类型检查，验证阶段计数、带宽与帧时口径后按已验证事实同步 wiki。
- [x] **Step 3:** 验证每个单元后独立 checkpoint，只提交对应的验证入口、证据和文档。保留未达标项。

#### 复现与判定

1. 使用独立工作树的 Release 构建。令 `TEMP`、`TMP` 指向 `build/verification/gpu-driven-render-v1/runtime-temp`。验证各场景时只在 `build/verification/gpu-driven-render-v1/projects/<项目名>` 放源数据副本。不要在原始样例目录生成任何文件。
2. 运行 `cargo test --release --locked -p falx-shader-build --features city-gpu --test driven_scene -- --ignored --nocapture --test-threads=1`。打开 `FALX_VERIFY_SWEEP=1` 追加 1,024 和 8,192 个独立物体、1 和 8 个 Cell、每 8 个移动 1 个的轨迹。逐后端串行，另测 `indirect_gpu`、`city_gpu`、`city_hlod_gpu` 和 `dual_state_lightmap`。不把逐帧读回的正确性检查用于流水帧时。
3. 由 Windows 验证输出可信的 Vulkan 库，使用 NDK 27.2 API 24 clang 和 `cargo build --release --locked -p falx-android --example driven_probe --features profiler --target aarch64-linux-android` 生成 ARM64 离屏程序。在已授权设备的独占临时目录由 adb shell 执行，核对适配器、剔除、跨 Mesh IB、间接五字段和像素。退出后清除本次目录，不安装 APK。
4. 运行 `cargo test --release --locked -p falx-cli --features driven-verify --bin falx-cli -- driven_verify::project --ignored --nocapture --test-threads=1`。用 `FALX_VERIFY_PROJECT` 选择 `college-office`、`after-the-rain` 或 `world-streaming-demo`，`FALX_VERIFY_BACKEND` 设为 `Vulkan` 或 `Dx12`，一组一进程。前两者固定初始相机和 16:9，后者固定高度 14 米往返 25–510 米。首轮 After the Rain 的 Vulkan 在第十组额外冷建时耗尽设备内存。后改为冻结图像的每组单独打开同后端、同物理适配器，`FALX_VERIFY_SMOKE=1` 可跳过计时复核图像。A/A、B/A、C/A 分别比较完整光照和 BaseColor。
5. 运行 `cargo check --release --locked --workspace --tests`、`cargo check --release --locked -p falx-native --features pc-vulkan,profiler`、`cargo check --release --locked -p falx-web --target wasm32-unknown-unknown` 和 `cargo check --release --locked -p falx-android --target aarch64-linux-android`。最后一条需设置上述 NDK 的 CC、AR 和链接器。编辑器执行 TypeScript 的 `tsc --noEmit -p engine/editor/ui/tsconfig.json`。设置 `FALX_TEST_EXAMPLES_DIR` 指向隔离目录下含 `pbr`、`small-scene` 的 `examples`，`FALX_TEST_VERIFICATION_DIR` 指向本次验证目录。运行 `cargo test --release --locked --workspace --jobs 3 --no-fail-fast`。核对校验器、wiki 引用和 git diff。

#### 验证中修正的入口

- `engine/tools/shader-build/tests/common/driven.rs` 增加四 Cell 镜像遮罩植被、最大距离、每批 72 项预算与 60 米旧档失效。互斥回退仍要求 B/C 档号、像素、面数一致。`engine/tools/shader-build/tests/common/timing.rs` 供 Windows 和 Android 共享 8 帧标记采样。另开投影单列 ShadowMap。原生启动器对单叶同几何组优先用实例，强制细筛和 Hi-Z 分列。多块扫描、零项和容量回退的实现与结果见 Task 6。
- `engine/runtime/rhi/wgpu/gpu_device.rs` 增加时间戳查询容量。早期 C 实景超过原先 256 个带计时的 Pass，旧的截断记录未用于分阶段总计。
- 首轮全库验证因独立树没有私有样例而失败。`engine/tools/cli/cli.rs` 的多平台压缩测试可从上述隔离目录取样，默认目录、真实 Cook、打包及格式断言保持不变。第二轮定位到 `engine/tools/shader-build/v2.rs` 插入顶点拉取入口破坏传统 VS、FS 槽位。改为两类编译器都将可选顶点入口放在传统阶段之后。`engine/tools/shader-build/assets/tests.rs` 补充入口名、类型与平台约束。原先失败的 Early-Z、Masked 和速度片元复用测试均恢复。着色器库 27 个用例及 7 个系统反射契约通过，库中另有 3 项忽略。
- 直送中心分离涉及 `engine/runtime/render/driven/selection.rs`、`engine/runtime/render/pbr.rs`、`engine/runtime/render/view/view.rs`、`engine/runtime/render/view/queue.rs`、`engine/assets/shaders/system/select_lod.wesl` 与 `engine/tools/shader-build/tests/system_contracts.rs`。`engine/runtime/render/driven/diagnostics.rs` 与 `engine/runtime/render/pipeline/pipeline.rs` 区分选档上传与列表上传。

同步前工作区测试通过 1,233 项，失败 0 项，忽略 34 项。Windows、Web、Android 目标编译检查和编辑器类型检查均通过。Web 验证覆盖 Wasm 编译与 Shader 契约，未在真实浏览器测帧时。

三端离屏验证入口。先运行 `cargo test --release --locked -p falx-shader-build --features city-gpu --test driven_scene -- --ignored` 产生同源 Vulkan 库，再通过上述 ARM64 构建命令和 NDK 27.2 的 API 24 clang 链接，使用 adb 在独占临时目录执行，验后移除。PA2373（API 34，Mali-G710 MC10）实机退出码 0。阴影、Velocity、Deferred 的跨网格非空参数均为 `[108,1,0,0,0]`，限制任一容量为 72 后由 72 和 36 两条非空命令覆盖。Forward、逐通道图像对照、实际档交接、65,537 个实例末项可见均通过。此入口逐帧读回用于核对正确性，不能用作正常流水帧时。 重新构建的 Android Vulkan 探针也已在同一设备复核两种主色和两种粒度的补绘，遮挡移开补绘 12 个三角形，主色 12 个。Web `cargo check --release --locked -p falx-web --target wasm32-unknown-unknown` 通过。

直送成员移动。先在旧 Shader 上确认 `system_contracts` 缺少 `direct_centers` 绑定的断言失败。新库与程序的 7 个契约全部通过。Windows 原生 8 项（`driven_scene`、`indirect_gpu`、`dual_state_lightmap`、`city_gpu` 与 `city_hlod_gpu`），Android PA2373 的同源验证均通过。固定另外两个静态段，直送对象按 100、111、105、100 米往返，实际档依次为 1、2、2、1，稳定后选档上传每帧 48 B。8,192 项中 1,024 项持续移动，三端末帧选档上传由 655,392 B 降至 16,416 B（页头 32 B 和每个直送中心 16 B），静态仅 32 B。总上传还含各帧槽的剔除输入。与静止帧不同，发生变化时仍核对快照成员、更新世界界和重建受影响的视图列表。移动路径耗时仍高于 A。

#### 合入远端已提交的主线更新

同步前任务提交基于 `3b64367`。2027-01-02 13:43 刷新后 `origin/main` 前进至 `1031254`，包含新的各视图灯光预算、1×1 空图集、太阳级联、物理系统和测试入口。本工作树独立 rebase，不改动主工作树。以下为同步复核点。 刷新至 `0da9e0d` 后在独立分支执行 rebase，共 25 个新主线提交。为 `engine/runtime/render/light_budget.rs` 的测试相机填默认距离倍率，为 `engine/tools/resource-build/cook/map/collision.rs` 的只读预处理提供不发布缓存的写回参数，执行 `engine/tools/resource-build/tests/physics_geometry.rs`。 同步后全库初测 1,330 项通过、2 项失败。`engine/tools/resource-build/cook.rs` 和 `engine/tools/resource-build/tests/gltf_material.rs` 仍断言旧的 `mesh-slots4`。按已生效的新几何版本改为精确断言 `mesh-hybrid1`，保持动画、材质和纹理失效范围及所有平台检查。

- 检查 `engine/runtime/render/features/shadow/shadow.rs`、`engine/runtime/render/pipeline/pipeline.rs`、`engine/runtime/render/shader/index.rs`、`engine/runtime/render/graph/params.rs`。沿用主线的接收器与投影视口区分、空图集和级联选择，保留 C 的保守失效与统计。以主线更细的深度材质绑定校验覆盖 Surface，不跳过材质域。若反射与提交状态不一致须定位修正。
- 核对 `engine/runtime/render/features/shadow/cascades/tests.rs`、`engine/tools/shader-build/tests/csm.rs`、`engine/tools/shader-build/tests/local_shadow_cache.rs`、`engine/tools/shader-build/tests/orthographic_fog.rs`、`engine/tools/shader-build/tests/sky_atmosphere.rs`、`engine/tools/shader-build/tests/dual_state_lightmap.rs`、`engine/tools/shader-build/tests/system_contracts.rs`、`engine/tools/cli/Cargo.toml`、`engine/tools/cli/cli.rs`。补齐新增构造点的实例来源、视图距离倍率和候选范围，保留原有场景测试开关。
- 在同一个同步后提交基础上重跑工作区、Web、Android、Windows 真实 GPU、HLOD 与 A/B/C 场景。检查能力查询、库契约、原生间接参数和主影图像。不同基线的轮次分开记录。 用 `node --test engine/tools/render-depth.test.mjs` 单独检查浏览器能否在渲染后读主深度与阴影深度。

**同步结果。** 以 `0da9e0d` 为提交基线，保留主线的级联和光源预算，空图集不因多档投影者重复失效。CLI 的 `scene-gpu` 和 `driven-verify` 两个入口并存。执行工作区测试、`city-gpu`、`driven-verify,scene-gpu` 的编译检查和前述各目标检查，均通过。完整 `cargo test --release --locked --workspace --jobs 4 --no-fail-fast` 通过 1,332 项，0 项失败、39 项忽略。物理几何 4 项及两个此前失败的缓存测试全部通过。

Windows 以 `--features city-gpu` 单线程运行 `driven_scene`、`indirect_gpu`、`dual_state_lightmap`、`csm`、`local_shadow_cache`、`city_gpu`、`orthographic_fog`、`sky_atmosphere` 和 `system_contracts`，含忽略项，排除需要单独磁盘数据的 `city_hlod_files_gpu`。9 个目标共 26 项通过，包括 9 个系统契约。城市测试依赖有两个既有死代码告警。Edge 实际 WebGPU 读回 D24S8 主深度 0.25、D32F 阴影深度 0.75，Intel Xe LPG 硬件适配器。这是 Web 设备能力验证，未执行浏览器完整场景渲染。PA2373 使用本轮生成的 Vulkan 库，ARM64 探针全部通过，验证临时目录已删除。

`world-streaming-demo` 在 DX12 与 Vulkan 分别完成 12 站往返，B、C 相同。宽度 14 的塔楼在 25、60、100、105、111、150 米对应 0、1、1、1、2、2 档，230、510 米切到宽度 16、24 的代理。1、2 档使用同几何不同材质。该实景使用 CPU 的 HLOD 交接，GPU 逐实例档位断言来自独立的植被和直送测试。

#### 验收证据索引

A、B、C 分别指 Legacy、Cpu、Gpu。各组使用对应的同一提交基础与同一份内置 Shader 库，不跨基线比较 A/B/C。未采用主工作树的未提交变更。图像读回、参数诊断和单独的 Profiler 采样均不参与当帧选档。下列序号对应规格验收。

| 项 | 覆盖与边界 |
| --- | --- |
| 1 | `falx-build --lib hybrid` 的 GLB 别名、重导、平台派生与损坏缓存测试，运行时旧布局、属性、原序与模型开关。FBX 的解码后入口相同，未单列 FBX 人工重导。 |
| 2 | `scene::instanced`、`render::sync` 及段测试检查身份复用、批量修改、移动、跨界和不可靠范围。四 Cell 遮罩卡片包含镜像缩放。真实多 Cell 批量组件与普通组件混用的整场播放未独立量时。 |
| 3 | `verify_bvh` 对照关闭、逐叶与层次路径，访问 / 跳过 / 测试叶子从 5/0/3 到 3/2/1。深度与 Atlas 另用 `verify_surfaces` 对照。 |
| 4 | `world-streaming-demo` 实际塔楼档号、材质和 HLOD 互斥。另用 4 个 Cell 的 1,024 株刚性遮罩卡片，近档两片、远档一片，实际绘制距离上限 3.36 米。相机 Z 为 3、3.24、3 米时，近 / 远 / 隐藏依次为 412/496/116、0/452/572、412/496/116，主色为 2,640、904、2,640 面，B/C 一致。卡片是构造的功能样本，不作真实植被性能数据。 |
| 5 | `driven_scene` 同批两来源集合、105 米双向历史、100/110 米等号、111 米退档和 60 米缺档 / 等待。真实 GPU 额外核对第 3 个离屏对象在 60 米的无历史入口、旧档失效、空集、就绪及规则版本变化。 |
| 6 | `verify_splits` 比较仅移动光源、换纹理、改 cutoff、停投和冷建 Atlas。CPU 对潜在多档投影者整图保守失效。 |
| 7 | `verify_surfaces` 比较主深度零级、影图和速度图。两个 Windows 后端和 Android 的局部遮挡与恢复序列通过。透明、镜面、蒙皮和变形另有运行时测试，未把它们计入刚性间接命令。 |
| 8–9 | `driven_scene` 同页不同几何与相同局部编号，主色无直接项，充分容量 108 索引，受限时 72 与 36，纹理和灯图变更拆批。StencilRef 由状态键单测覆盖。三端植被用例同时限制每批 72 项，确有容量回退，档号、像素与面数仍与 B 一致。 |
| 10 | `indirect_gpu` 两帧核对五字段、偏移、负基点和像素。原生 65,537 项只显示最后一项，B 为 1 条直接命令，C 为 2 条间接命令且仅 1 条非空，均 12 面。Web 使用兼容路径。 |
| 11–12 | 分别记录实景和独立实例规模、帧时、图像差异、上传和可观测内存。帧时反映离屏工作量，不包含窗口呈现、桌面合成和屏幕刷新。 |

#### 独立实例压力（同步后 0da9e0d）

Windows 为 Intel(R) Graphics，驱动 32.0.101.8724。Android 为 PA2373、API 34、Mali-G710 MC10，未采到 GPU 驱动版本。两台设备均获授 8 个阶段存储绑定、128 MiB 绑定上限。以 `FALX_VERIFY_SWEEP=1` 串行运行 `driven_scene`，Android 运行 Release 版 `driven_probe`。固定 320×180 正交镜头，无灯，12 面立方体，含一对同几何异材质距离档。A 用预先求得的同档快照。每个组合预热 16 帧、3 轮各 16 帧，轮末排空。帧样本从准备本帧变换到 `PbrRenderer::draw` 提交，含等待可用帧槽，不含游戏世界更新。P95 按最近秩在 16 帧中为最大值。Windows 有并行开发活动，极端峰值保留，不能认定来自单个渲染阶段。

移动间隔 0 表示全静态，8 表示每 8 个实例沿 Z 移动 1 个。C 为单叶同几何组自动走完整实例，C+F 强制细筛，C+H 再开启 Hi-Z。1,024 / 8,192 例的主色分别为 12,288 / 86,016 面，B/C 与 A 的图像通道差均不超过 1。C 的静态 8 Cell 拒绝 1 个 Cell，命中 7 个段，复用帧槽时可见性与选档输入仅上传 32 B。此处上传量不含普通对象缓冲、纹理和全局参数。

| GPU 与实例数 / Cell 数 / 移动间隔 | 模式 | 中位数 3 轮（ms） | P95 3 轮（ms） | 含排空均时 3 轮（ms） | 峰值剔除页（B） |
| --- | --- | --- | --- | --- | ---: |
| Dx12 1024/1/0 | A | 2.50/2.34/2.28 | 2.70/2.64/2.46 | 2.55/2.40/2.35 | 0 |
| Dx12 1024/1/0 | B | 3.00/2.98/2.97 | 3.25/3.07/3.05 | 3.06/3.04/3.02 | 0 |
| Dx12 1024/1/0 | C | 0.71/0.72/0.71 | 0.87/1.02/0.90 | 0.75/0.77/0.77 | 590368 |
| Dx12 8192/8/0 | A | 15.03/14.81/14.92 | 15.39/15.78/17.22 | 14.97/14.94/15.36 | 0 |
| Dx12 8192/8/0 | B | 23.30/23.92/23.28 | 24.81/24.82/24.47 | 23.44/23.80/23.39 | 0 |
| Dx12 8192/8/0 | C | 0.82/0.81/0.78 | 1.40/1.10/1.12 | 0.93/0.89/0.88 | 4129312 |
| Dx12 8192/8/0 | C+F | 1.88/1.91/1.90 | 2.70/2.65/2.60 | 2.09/2.10/2.08 | 20647424 |
| Dx12 8192/8/0 | C+H | 53.98/53.51/54.05 | 492.25/56.91/499.71 | 81.80/82.32/82.18 | 36476160 |
| Dx12 8192/8/8 | A | 28.64/31.16/29.18 | 38.19/36.59/38.64 | 30.16/31.95/31.75 | 0 |
| Dx12 8192/8/8 | B | 36.96/35.33/35.12 | 43.09/41.43/38.70 | 38.48/36.74/37.27 | 0 |
| Dx12 8192/8/8 | C | 94.52/52.46/53.50 | 608.57/131.82/675.04 | 129.81/63.06/126.01 | 4129312 |
| Vulkan 1024/1/0 | A | 2.31/2.25/2.22 | 2.46/2.50/2.56 | 2.31/2.29/2.27 | 0 |
| Vulkan 1024/1/0 | B | 3.10/3.08/3.09 | 3.65/3.25/3.64 | 3.17/3.09/3.17 | 0 |
| Vulkan 1024/1/0 | C | 0.51/0.49/0.49 | 0.55/0.57/0.53 | 0.54/0.53/0.52 | 590368 |
| Vulkan 8192/8/0 | A | 16.09/15.81/16.11 | 17.55/16.83/17.26 | 16.17/15.93/16.16 | 0 |
| Vulkan 8192/8/0 | B | 24.07/24.29/24.20 | 26.11/32.13/34.62 | 24.32/24.79/25.37 | 0 |
| Vulkan 8192/8/0 | C | 0.72/0.64/0.70 | 1.04/1.07/0.97 | 0.78/0.71/0.78 | 4129312 |
| Vulkan 8192/8/0 | C+F | 1.11/1.07/1.16 | 1.92/1.65/1.73 | 1.25/1.25/1.29 | 20647424 |
| Vulkan 8192/8/0 | C+H | 53.13/53.11/53.59 | 57.18/513.12/54.66 | 53.52/82.11/53.47 | 36476160 |
| Vulkan 8192/8/8 | A | 22.74/22.82/22.88 | 23.82/23.49/23.71 | 22.89/23.03/23.08 | 0 |
| Vulkan 8192/8/8 | B | 30.08/29.81/30.06 | 31.00/30.44/31.02 | 30.24/29.97/30.28 | 0 |
| Vulkan 8192/8/8 | C | 46.35/45.40/47.67 | 57.39/50.07/67.86 | 47.25/45.84/84.24 | 4129312 |
| Android Vulkan 1024/1/0 | A | 5.74/5.98/6.76 | 7.61/9.53/9.14 | 6.22/7.03/7.17 | 0 |
| Android Vulkan 1024/1/0 | B | 10.04/9.55/9.94 | 13.15/12.96/13.26 | 10.94/10.30/10.92 | 0 |
| Android Vulkan 1024/1/0 | C | 3.65/3.57/3.86 | 5.39/5.36/4.87 | 4.02/4.05/4.10 | 590368 |
| Android Vulkan 8192/8/0 | A | 60.59/61.24/61.19 | 63.01/63.72/63.51 | 61.48/61.72/61.63 | 0 |
| Android Vulkan 8192/8/0 | B | 92.98/92.91/92.77 | 94.89/96.03/94.44 | 93.18/93.03/92.63 | 0 |
| Android Vulkan 8192/8/0 | C | 8.59/8.30/8.27 | 11.17/9.71/9.50 | 9.68/8.77/8.65 | 4129312 |
| Android Vulkan 8192/8/0 | C+F | 11.53/11.82/11.78 | 15.89/14.07/13.03 | 12.69/12.67/12.52 | 20647424 |
| Android Vulkan 8192/8/0 | C+H | 160.50/160.39/160.10 | 163.17/170.78/162.02 | 161.55/161.90/161.12 | 36476160 |
| Android Vulkan 8192/8/8 | A | 80.83/81.05/80.57 | 83.58/82.59/83.05 | 86.39/86.51/86.30 | 0 |
| Android Vulkan 8192/8/8 | B | 108.02/108.28/107.89 | 111.06/111.25/109.11 | 112.83/113.03/112.24 | 0 |
| Android Vulkan 8192/8/8 | C | 162.82/158.52/158.77 | 387.88/163.56/163.55 | 193.17/163.40/163.42 | 4129312 |

对三轮中位数取中位数，以下为耗时变化百分比，负值代表耗时下降。

| GPU 与规模 | B/A | C/A | C/B |
| --- | ---: | ---: | ---: |
| Dx12 1024/1/0 | 27.3 | -69.6 | -76.1 |
| Dx12 8192/8/0 | 56.2 | -94.6 | -96.5 |
| Dx12 8192/8/8 | 21.1 | 83.3 | 51.4 |
| Vulkan 1024/1/0 | 37.6 | -78.0 | -84.0 |
| Vulkan 8192/8/0 | 50.4 | -95.7 | -97.1 |
| Vulkan 8192/8/8 | 31.7 | 103.1 | 54.2 |
| Android Vulkan 1024/1/0 | 66.3 | -38.9 | -63.3 |
| Android Vulkan 8192/8/0 | 51.8 | -86.4 | -91.1 |
| Android Vulkan 8192/8/8 | 33.6 | 96.4 | 47.0 |

静止样本 C 明显提升，B 及移动 1/8 时的 C 均慢于 A。1/8 移动时，普通 C 末帧选档与可见性总上传在 Windows DX12、Vulkan 和 Android 分别为 16,416、147,488 和 16,416 B，其中选档都是 16,416 B。帧槽中保留的旧值不同，候选页上传量也会不同。

8,192 个静态实例时 Android C / C+F / C+H 的三轮 P50 中位数分别为 8.30 / 11.78 / 160.39 ms。相对 C，强制细筛增加 3.48 ms，强制细筛再开双阶段 Hi-Z 共增加 152.09 ms，整帧还含重新准备列表、录制等 CPU 成本。临时输出分配上界 0 / 4,587,520 / 6,881,280 B 每帧，仅反映缓冲压力，没有采到外部内存总线流量。完整实例优先和关闭 Hi-Z 适合本样本。

原生路径和压力单元。Windows 默认及 `--features pc-vulkan,profiler` 的 `falx-native`、Web Wasm、Android ARM64 和 `cargo check --release --locked --workspace --tests` 均通过。Android 先用默认构建验证，再由同源 probe 开启 `--features profiler`，通过新建的临时 ADB shell 目录执行，无 APK 写入。Windows 的 `driven_scene` 与 `system_contracts` 分别通过 2 / 7 项。补充 8 帧独立采样，以下以微秒表示按同名标记逐帧合计后的中位数，Hi-Z 列为各子项中位数之和。破折号表示无对应标记，整段复用会跳过部分 CPU 工作。此处无投影光源。

| 后端与模式 | Pass 覆盖 | CPU 段筛 / 排序 / 编码 / 提交 | GPU 选档 / 实例 / Count / Scan / Scatter | GPU Hi-Z / 预深度速度 / 主色 |
| --- | --- | --- | --- | --- |
| Dx12 A | 4/4 | —/—/309.9/222.1 | —/—/—/—/— | —/157.8/128.2 |
| Dx12 B | 4/4 | 71.3/206.2/346.9/179.4 | —/—/—/—/— | —/163.0/130.1 |
| Dx12 C | 7/7 | —/—/262.7/80.3 | 28.4/77.8/—/—/— | —/138.7/126.6 |
| Dx12 C+F | 29/29 | —/—/850.2/111.1 | 15.1/—/149.7/436.4/249.8 | —/163.5/326.4 |
| Dx12 C+H | 74/74 | 193.8/789.6/2810.2/510.8 | 31.6/—/316.9/572.2/357.6 | 425.3/187.6/332.4 |
| Vulkan A | 4/4 | —/—/221.1/155.9 | —/—/—/—/— | —/157.4/125.3 |
| Vulkan B | 4/4 | 88.7/234.8/249.4/165.8 | —/—/—/—/— | —/165.0/128.1 |
| Vulkan C | 7/7 | —/—/148.3/87.3 | 29.1/78.3/—/—/— | —/129.1/126.3 |
| Vulkan C+F | 29/29 | —/—/378.8/66.5 | 17.7/—/164.3/241.8/164.4 | —/105.0/142.9 |
| Vulkan C+H | 74/74 | 219.3/893.8/1091.5/523.3 | 39.2/—/210.2/315.6/227.8 | 361.3/156.4/153.4 |
| Android Vulkan A | 4/4 | —/—/758.6/2320.3 | —/—/—/—/— | —/1753.7/1405.4 |
| Android Vulkan B | 4/4 | 201.7/779.4/756.7/2320.9 | —/—/—/—/— | —/1662.2/1693.7 |
| Android Vulkan C | 7/7 | —/—/412.9/334.1 | 5.1/282.3/—/—/— | —/624.3/953.6 |
| Android Vulkan C+F | 29/29 | —/—/1306.0/720.5 | 7.4/—/127.0/956.1/1249.0 | —/782.9/1091.7 |
| Android Vulkan C+H | 74/74 | 424.7/3537.9/4558.5/8086.1 | 61.8/—/1045.3/1441.9/1887.3 | 412.2/1408.3/1292.0 |

投影专项使用 1,024 株四 Cell 植被，256×256 阴影设置。多档投影者整图保守重绘。每组为 ShadowMap 的 8 帧 GPU 中位耗时（μs）和非零标记帧数，未计入额外的 Compute。Dx12 Cpu 36.9（8/8）、Dx12 Gpu 39.1（7/8）、Vulkan Cpu 29.7（8/8）、Vulkan Gpu 24.5（8/8）、Android Vulkan Cpu 85.8（8/8）、Android Vulkan Gpu 181.1（8/8）。

#### 实景主视图与计时（同步后 0da9e0d）

对隔离副本执行 `driven_verify::project`，`FALX_VERIFY_PROJECT` 与 `FALX_VERIFY_BACKEND` 选择单一场景和后端，每种组合启动独立进程。固定地图初始相机、1280×720、Deferred、原光照、关闭时序后处理，使用同一份 Cook 数据和 Shader 库。College Office 相机位置约为 (-4.016, 1.594, 2.870)，After the Rain 为 (-0.88, 1.28, 4.62)。每路径独立建世界，预热 12 帧，3 轮各 32 帧，每轮末排空。测量从 `Application::frame` 到本帧提交，含在途等待。P50 和 P95 按最近秩取第 16、31 个样本。百分比按各轮 P50 的中位数比较。内存来自引擎统计，各列独立取峰值，几何与资产重叠，不相加。

| 场景与后端 | 模式 | 主色已录 / 非空 / 面数 | 中位数 3 轮（ms） | P95 3 轮（ms） | 含排空均时 3 轮（ms） | 提取中位（ms） |
| --- | --- | --- | --- | --- | --- | ---: |
| college-office Vulkan | A | 159/159/1711371 | 44.96/40.22/40.15 | 47.03/43.61/42.65 | 45.16/40.80/40.50 | 0.213 |
| college-office Vulkan | B | 144/144/1711371 | 39.78/39.75/39.70 | 40.96/41.91/41.21 | 40.20/40.20/40.13 | 0.169 |
| college-office Vulkan | C | 289/125/1702471 | 52.24/52.52/51.95 | 55.28/55.20/55.03 | 53.56/53.35/53.35 | 0.215 |
| college-office Dx12 | A | 159/159/1711371 | 42.86/39.96/39.42 | 46.73/44.13/46.41 | 42.97/40.58/40.25 | 0.316 |
| college-office Dx12 | B | 144/144/1711371 | 38.83/37.66/37.44 | 41.75/41.28/40.44 | 39.27/38.30/38.12 | 0.278 |
| college-office Dx12 | C | 289/125/1702471 | 56.09/54.54/55.60 | 60.43/57.57/66.49 | 57.81/56.43/57.64 | 0.249 |
| after-the-rain Vulkan | A | 171/171/3186187 | 56.17/55.80/55.29 | 61.38/60.58/61.22 | 57.09/56.56/56.39 | 0.326 |
| after-the-rain Vulkan | B | 171/171/3186187 | 74.74/74.00/74.24 | 78.22/78.79/77.56 | 75.17/74.92/74.84 | 0.269 |
| after-the-rain Vulkan | C | 316/167/3009712 | 87.96/87.33/86.53 | 103.84/93.65/98.53 | 90.25/88.61/89.04 | 0.293 |
| after-the-rain Dx12 | A | 171/171/3186187 | 59.34/55.16/54.99 | 68.44/62.96/60.31 | 60.34/56.10/56.50 | 0.311 |
| after-the-rain Dx12 | B | 171/171/3186187 | 85.46/84.83/84.68 | 87.62/86.26/89.02 | 85.83/85.07/85.51 | 0.266 |
| after-the-rain Dx12 | C | 316/167/3009712 | 88.89/88.76/88.78 | 109.44/95.03/98.48 | 93.95/90.67/90.91 | 0.283 |

| 场景与后端 | B/A | C/A | C/B | C 活跃 / 退役 / 几何 / 剔除 / 图临时峰值（MiB） |
| --- | ---: | ---: | ---: | --- |
| college-office Vulkan | -1.2 | 29.9 | 31.4 | 1586.4/0.0/85.0/37.8/74.0 |
| college-office Dx12 | -5.7 | 39.1 | 47.6 | 1586.4/0.0/85.0/37.8/74.0 |
| after-the-rain Vulkan | 33.0 | 56.5 | 17.6 | 1146.2/0.0/403.1/41.3/51.8 |
| after-the-rain Dx12 | 53.8 | 61.0 | 4.7 | 1146.2/0.0/403.1/41.3/51.8 |

下表按实景 8 帧中的第 4 个升序样本报告标记时间（μs）。相同标记在同一帧合计，包含额外视图。三角形数和 Draw 对照只计主色。空白标记用破折号表示。上传单列可见性和选档输入。图像差异按 RGBA8 任一通道绝对差超过 1 统计，独立重建列计通道，冻结列计像素。

| 实景设备 | CPU 收集 / 初筛 / 段筛 / 排序 / 编码 / 提交 | GPU 实例 / Count / Scan / Scatter / 预深度与速度 / GBuffer | GPU Pass 覆盖 | Cluster 批 / 上传 B / 容量回退 |
| --- | --- | --- | --- | --- |
| college-office Vulkan A | 348/37/—/—/1603/94 | —/—/—/—/1883/3384 | 29/29 | 0/0/0 |
| college-office Vulkan B | 309/40/—/21/1548/96 | —/—/—/—/1834/3355 | 29/29 | 0/0/0 |
| college-office Vulkan C | 327/31/—/49/16520/717 | 208/3270/876/1324/2790/3664 | 554/554 | 160/0/0 |
| college-office Dx12 A | 710/57/—/—/3464/308 | —/—/—/—/2309/3881 | 29/29 | 0/0/0 |
| college-office Dx12 B | 493/52/—/23/2583/228 | —/—/—/—/1883/3660 | 29/29 | 0/0/0 |
| college-office Dx12 C | 362/35/—/53/32015/3472 | 293/4167/1581/1799/2562/4458 | 554/554 | 160/0/0 |
| after-the-rain Vulkan A | 314/14/—/—/1088/116 | —/—/—/—/7937/10426 | 11/11 | 0/0/0 |
| after-the-rain Vulkan B | 304/14/—/13/1027/116 | —/—/—/—/13506/16426 | 11/11 | 0/0/0 |
| after-the-rain Vulkan C | 242/5/—/16/23896/891 | 188/8935/740/1613/12327/14919 | 517/517 | 156/0/0 |
| after-the-rain Dx12 A | 372/15/—/—/1904/231 | —/—/—/—/9443/12781 | 11/11 | 0/0/0 |
| after-the-rain Dx12 B | 325/13/—/13/1411/191 | —/—/—/—/15395/19012 | 11/11 | 0/0/0 |
| after-the-rain Dx12 C | 238/5/—/24/37053/3063 | 256/10286/1297/2081/12359/15579 | 517/517 | 156/0/0 |

| 实景设备 | 独立重建 B、C 对 A 差异通道数 | 冻结光照图差异像素 A 重复 / B / C 关闭细筛 / C | 冻结 BaseColor 同序 | C 光照图最大通道差 |
| --- | --- | --- | --- | ---: |
| college-office Vulkan | 21977 / 41719 | 22/29/29/34 | 3/8/11/9 | 168 |
| college-office Dx12 | 33331 / 60475 | 0/4/6/12 | 0/4/4/5 | 168 |
| after-the-rain Vulkan | 65508 / 66848 | 55/61/58/67 | 42/58/55/56 | 75 |
| after-the-rain Dx12 | 67001 / 66273 | 0/0/0/4 | 0/0/0/4 | 48 |

**百万级几何。** 两端 A 主色都达到预定量级。College Office 的 C 有 12 个直接项、277 条间接命令，后者 113 条非空、164 条空命令。主色有 108 个 Cluster 批，访问 1,189 个 BVH 节点，跳过 9,979 个节点，测试 622 个叶子。After the Rain 的 C 有 23 个直接项、293 条间接命令，后者 144 条非空、149 条空命令。主色有 123 个 Cluster 批，访问 3,838 个节点，跳过 7,994 个节点，测试 1,786 个叶子。保留原材质绑定与完整实例备用命令，间接命令不能等同于非空 Draw。

**帧时判定。** 在这组实景下 C 相对 A 与 B 均回退。College Office 的 B 相对 A 的变化落在或接近跨轮波动，不能确认稳定提升。低复用 After the Rain 的 B 相对 A 回退。C 的 CPU 编码升至 16.52–37.05 ms，GPU 时间戳覆盖的 Pass 数增加到 554 或 517，Count、Scan、Scatter 各有开销。与无灯静态实例的帧槽复用条件不同。不能根据三角形或非空 Draw 减少认定提速。

**图像判定。** 单独重建时存在场景差异，另用同一个冻结帧对照。在 1280×720 的 DX12 上，A/A 在两个场景均 0 个差异像素，C 相对 A 分别有 12、4 个，最大通道差为 168、48。关闭细筛后分别剩 6、0 个。Vulkan 的 A/A 已有差异，C 的差异数量分别为 34、67 个。未把这种差异归因于具体材质、精度或顺序，也未设事后容差。单独的主影、遮挡、容量和选档功能样本通过，但实景严格等图仍未通过。

**验收边界。** 真实物体负载与百万级主视图分开测量。仅对上述已核对图像的静止实例样本报告确定的性能改善，移动和实景的回退保留。Android 没有外部带宽计数器读数，Web 未运行完整实景。批量组件和普通组件混用覆盖到 ECS 与提取测试，未单独实测整场播放。StencilRef 的拆批只在状态键单元中核对。

### Task 9: 追踪冻结帧与光栅化次序

**Files:**
- Modify: `engine/tools/cli/driven_verify.rs`、`engine/runtime/render/driven/diagnostics.rs`、`engine/runtime/render/view/setup.rs`、`engine/runtime/render/driven/resident.rs`、`engine/runtime/render/scene_draw/sort.rs`、`engine/runtime/render/driven/hiz.rs`、`engine/runtime/render/pipeline/pipeline.rs`、`engine/assets/shaders/system/instance_cull.wesl`、`engine/assets/shaders/system/cluster_cull.wesl`、`engine/runtime/render/driven/arena.rs`、`engine/assets/shaders/include/gbuffer.wesl`、`engine/assets/shaders/include/passes.wesl`、`engine/runtime/rhi/wgpu/gpu_device.rs`、`engine/runtime/render/shader/pipeline_cache.rs`、`engine/runtime/rhi/api/gpu.rs`、`engine/runtime/rhi/wgpu/wgpu_device.rs`
- Test: `engine/tools/shader-build/tests/common/driven.rs`、`engine/tools/shader-build/tests/driven_scene.rs`、`engine/tools/cli/driven_verify.rs`、`engine/tools/shader-build/tests/indirect_gpu.rs`

**Acceptance:** 同一份不可变对象和资源、同一镜头与渲染参数下比较 A/A、B/B、C/C 以及 B/A、C/A。定位固定差异在深度、材质、照明或其它阶段的首个证据。判定仍用原 1280×720、通道误差大于 1 的差异像素，不改源场景、画质、采样点或容差。

- [x] **Step 1:** 从已推送的 `045351f` 开始。仅把源文件复制到既有验证目录。按 Task 8 的 `driven_scene`、`driven_verify::project` 入口，分离三路重复性和冻结后的差异点，保留关闭细筛与打开细筛的独立对照。诊断组不计入流水帧时。
- [x] **Step 2:** 按首个差异建立原生回归。修正可重排边界、同深度写入或实际查明的根因。用原来的两个实景、两个 PC 后端、双阶段深度和跨 Mesh 样本复核。 用相同深度的双层索引图元验证五附件下全屏和视口边缘裁切时的直接、间接顺序，隔离对象、Compute 和材质。 在复现故障的 Windows Vulkan 适配器上校验完整预通过后的等价比较，保留一般 Equal，检查相同覆盖和更远图元拒绝。
- [x] **Step 3:** 将验证过的图像诊断与修复分别 checkpoint，记录仍未解决的差异。

**冻结诊断入口。** 在 Task 8 的实景命令上同时指定 `FALX_VERIFY_SMOKE=1` 与 `FALX_VERIFY_TRACE=1`。按 A、B、仅 Instance 的 C、含 Cluster 的 C、含 Cluster 与 Hi-Z 的 C 各自重复建相同输入并抓取主色、BaseColor、主深度和可采阴影。诊断像素按屏幕中心列出候选三角形，不能以 CPU 浮点交点代替实际遮挡结果。初始 DX12 College 各自重复均为零差异，后四路相对 A 主色依次为 4、6、12、12 像素，BaseColor 依次为 4、4、5、5，主深度逐位相同。保留失败结果继续定位。

**四组初始重放。** 以 A 为参照，顺序为 A/A、A/B、A/仅实例、A/C、A/含 Hi-Z 的 C。主色像素差异为 College DX12 0/4/6/12/12、After the Rain DX12 0/0/0/4/4、College Vulkan 25/15/37/18/33、After the Rain Vulkan 56/60/53/60/58。Vulkan 的 B/B 和 C/C 也分别有 12/8、52/53 个差异像素，不能归因于 Cluster。所有可采主深度逐位一致。

**共面回归。** Intel Graphics 同一对象同深度红绿两层，几何原序与 BVH 叶序相反。GPU 返回的临时 IB 按原序写入，改成串行 Scatter 仍在 Vulkan 两次仅实例绘制观察到 66、68 个错误绿色像素。短暂增加非正 w 丢弃条件后小样本得到 1,575 红、0 绿，但工作区测试发现它改变了 Opaque 的 `has_alpha_clip` 反射。已移除此试验，重新执行 `render_platform` 通过 2 项，忽略 1 项旧档案测试。该试验不作为验收。关细筛提交 48 个三角形，遍历叶子与 BVH 均提交 24 个，访问节点 7→5，跳过 2 个节点，测试叶子 4→2。实景需独立判定。

**重试时钟。** 旧逻辑在取得在途槽和预热成功前已累加着色器时间。After the Rain 的水面使用该值。新时钟只有命令提交成功才推进。实景在 12 帧提交后核对累计时间，压力测试在 64 帧后核对，保持每帧原 `dt`。

**时钟与顺序的定向复测。** 同一 Intel Graphics 的 DX12，按 Task 8 的实景命令设置 `FALX_VERIFY_TRACE=1`，不设置 SMOKE。College Office 和 After the Rain 在第 12 个成功提交帧 A/B、A/C 各通道最大差均为 0。两个项目冻结输入的 A/A、B/B、I/I、C/C、H/H、A/B、A/I、A/C、A/H 以及每份快照复画的主色与 BaseColor 超差像素都为 0，主深度逐位相同。I 只测 GPU 实例，H 同时测 Cluster 和 Hi-Z。无阴影样本的空 Atlas 不作为投影覆盖证据。Vulkan 的单路定向入口为 `driven_verify::legacy_repeatability`。用临时副本单独输出 UV 仍见同深度不同 UV，强制输出片元深度未消除差异。两者均未作为修复。

**设备隔离。** Intel Graphics 32.0.101.8724 下，零常量混合、模板读取和 Equal 回写相同深度的定向试验均未消除 Vulkan 共面错误。后两项分别出现 43/66/73/58 与 66/58/72/72 个绿色像素，已撤回试验。DX12 与 Android Vulkan 保持原判定。对同机另一适配器的复测单列，不以换卡覆盖失败。

**片元身份诊断。** 在临时着色器副本中，仅在 `pack_gbuffer` 后写入标记，`gb_b.rg` 各表示对象槽号的 5 位，B 表示正反面。固定 Intel Vulkan、`driven_verify::legacy_repeatability`，通道阈值不变。College A/A 主色 21、标记 21，(231,8) 深度同为 0.99434394，标记 (72,215,232)→(96,215,232)。CPU 候选为实体 4294967233 与 4294967234、相同 `0418bbb4` 几何与 `mi_blackthames_ceiling001_b161e21f`，三角形 102、107。Rain A/A 主色 49、标记 4，(414,341) 深度同为 0.99815935，标记 (219,40,0)→(219,40,232)，同一对象正反面变化。附近几何 `9ba49231` 对应 Masked 双面 `potted_plant_01_leaves`，cutoff 0.32。前者证实对象槽变化，后者证实朝向变化。每个视图的标记和主色在独立提交取得，不逐像素推断两帧命中同一图元。

另在副本试验非正 w 丢弃，原始 A/A 主色与基础色在 College 仍有 17、6 个超差像素，Rain 仍有 49、55。两项诊断均移除，原始 `passes.wesl` 和临时副本的 SHA-256 同为 `D15F9827F037112AAF567A5349B0FB573B99917E01C51313D74A6B19F1B51FDB`。

**硬件深度比较复现与限定。** 将五附件测试扩展到 160×90 视口，取左界裁切后 35×44 的两个重合四边形，先写预深度，再按绿、红顺序着色，直接和间接各重复 4 次。索引显式包含全局顶点号，避免把 DXIL 中的顶点号是否包含基顶点当作测试条件。初版用非零基顶点派生测试几何，两个 DX12 设备各有 51,440 个像素不符，等于四帧的背景像素数，已改用第二段 firstIndex=12、baseVertex=0。负基顶点与非零首索引的实际 VB 读取继续由 Compute 生成参数的测试单独验证。

Intel Vulkan 旧 `Equal` 下直接/间接错误绿色像素 2,181/1,627。去掉模板、改为两次直接绘制、改成完全位于视口内的小矩形、改为 32 位浮点深度分别仍有错误。排除材质、场景顺序及计算 Shader 后，单改物理深度比较为 `LessEqual` 或 `GreaterEqual` 则归零。只在完整的最小深度预通过后，对所有按相同覆盖重画的片元才有 D ≤ z，因此硬件判断 z ≤ D 与 z = D 等价。不能使用 `GreaterEqual`，因为后方样本也会通过。逻辑键保持 `Equal`。物理兼容处理限 Windows Vulkan 的 `8086:7D67`、单样本只读、复用预深度、无 WPO/PDO 的不透明 Forward 和 Deferred。通用比较、其它卡和所有其它 Pass 不变。

最终加入更远的第三层绿色遮挡反例。运行 `cargo test --release --locked -p falx-shader-build --features city-gpu --test indirect_gpu --test driven_scene --no-fail-fast -- --include-ignored --nocapture --test-threads=1`，Intel 6 项通过，共面样本每次 1,575 红、0 绿。RTX 两种后端的独立 RHI 4 项也通过。在同一个测试程序仅加 `FALX_VERIFY_RAW_EQUAL=1` 并运行 `vulkan_equal_depth_export`，Intel 原始比较仍报 2,430/558 个错误绿色像素并返回非零。该变量只作用于原生小样本。正常配置两张卡、两个后端的直接与间接绘制对全屏、裁切区和背景共四组各 57,600 像素，均无错误。Intel Vulkan 两个原始实景 `driven_verify::legacy_repeatability` 的主色与基础色 A/A 及各自热重放都归零，主深度不变。

**原场景通过。** 原样恢复着色器后，Intel Vulkan 的 `college-office` 与 `after-the-rain` 分别用 Task 12 的完整 `driven_verify::project` 重新运行。保持 1280×720 与原画质，两者均通过。除原始 A/A 外，冻结输入的 B/B、仅实例、跨 Mesh 细筛、双阶段 Hi-Z 及相对 A 的全部严格断言通过。异常仍可由上文的物理比较控制组独立复现。

### Task 10: 动态增量与合并计算

**Files:**
- Modify: `engine/runtime/render/driven/selection.rs`、`engine/runtime/render/driven/ranges.rs`、`engine/runtime/render/driven/resident.rs`、`engine/runtime/render/driven/submit.rs`、`engine/runtime/render/driven/clusters.rs`、`engine/runtime/render/driven/diagnostics.rs`、`engine/runtime/render/pbr.rs`、`engine/runtime/render/view/queue.rs`、`engine/runtime/render/view/retained.rs`、`engine/runtime/render/view/setup.rs`、`engine/runtime/render/pipeline/pipeline.rs`、`engine/runtime/render/scene_draw/object_storage.rs`、`engine/runtime/render/scene_draw/draw.rs`、`engine/runtime/rhi/api/gpu.rs`、`engine/runtime/rhi/wgpu/gpu_device.rs`、`engine/assets/shaders/system/cluster_cull.wesl`、`engine/assets/shaders/system/instance_cull.wesl`、`engine/runtime/render/driven/hiz.rs`
- Test: `engine/tools/shader-build/tests/common/driven.rs`、`engine/tools/shader-build/tests/common/timing.rs`、`engine/tools/cli/driven_verify.rs`

**Acceptance:** 在原生路径继续执行剔除与真实间接绘制。按需更新变化的输入，复用不变模板。减少重复编码和按批计算工作，不丢备用能力，不使主影、历史、容量、动静归属与槽位失效。

- [x] **Step 1:** 对照 Task 8 的 29/554、11/517 个 Pass 与每帧 Dispatch 及空命令。根据开销分离页面、绑定和 Compute 的工作单位，测同几何、跨几何、容量溢出和 65,537 项。
- [x] **Step 2:** 按原有 1,024、8,192、1/8 移动以及两个实景核验提交、上传、可见覆盖和逐段耗时。以同一命令 `FALX_VERIFY_SWEEP=1` 重跑 `driven_scene`，用图像和跨档验证约束增量复用。 在独显上核对稀疏姿态更新产生的候选上传调用数与字节数。使用移动 1,024 个实例出视锥的固定轨迹复核两个帧槽。 另用 `FALX_VERIFY_UNIQUE_POSES=1` 补测每帧均改变剔除页的 1/8 移动，避免两位置交替恰好对应帧槽。
- [x] **Step 3:** 按单元验证后 checkpoint，单列收益、退化和轮间波动。

**定位。** 旧 College 的 29→554、After the Rain 的 11→517 包含 160×3+45 和 156×3+38 个按批次重复的计算阶段。按帧中全部列表另计页数，不能把它与单次主色或单一 RenderGraph 的 Pass 数相混。现在每个合格序列内按几何缓冲汇集各状态，按原秩恢复绘制顺序。共享页保留独立的索引上界和 16 B 引用槽，整组容量足够时省掉永远为空的备用命令。动态 8,192 的 1/8 移动样本包含仅实例 C（主动选择单叶整模实例）及显式细筛 C+F 两组。旧 C 细筛输出为 0，不能把它的变化耗时归因于 Cluster。首轮增量断言两端均发现变化补丁为 0，已追踪共享对象缓冲在另一槽写入时使记录失效的问题。

**动态定位。** 同时开启运行时观测，移动阶段后另跑 8 帧同样的轨迹采集 CPU、GPU 分段。PA2373 直送 1,024 个源实例形成 2,048 条候选，16416 B 选档数据、393216 B 对象常量，后者分成 1,024 次上传。旧的物体槽排列在第一帧就已确定，等缓存命中后再分组无效。按首次分配区分直送成员，并按原序消费准备好的绘制项。切档历史按带代际 ID、几何和规则档位建立索引，引用上一已提交快照的变换，布局一致时避免为所有候选重建映射。

**快照回归。** `cargo test --release --locked -p falx-runtime --lib -- render::sync driven scene::streaming::lod_cut` 通过 52 项，忽略 1 项。新增测试先暴露了按出生顺序核对快照的错误假设，改为按带代际实体标识查找。十二帧轮流移动三名成员，对照每一份在用快照和更新后的快照，确认只复用已退役内存，隐藏成员时重新建立范围。

**驻留补丁与筛选页。** 同一个缓冲上的兼容候选按计算页分配，保留绘制秩和图形批次边界。中间穿插直绘时仍为 1 条直绘、2 条间接，共 1 页，开启或关闭细筛均与参考画面相同。单叶整模按配置选择实例模式，不隐藏细筛组。复用 Hi-Z 时只重用帧槽内的候选存储与管线，每次绑定本帧的投影、历史、当前深度和补绘编码器。移动姿态重写边界，不能重用旧可见性。

PA2373 的 `driven_probe` 在同样的 8,192 实例、每 8 个移动 1 个的轨迹上通过。姿态常量上传 1,024 次降到 1 次，仍为 393,216 B。选档数据另计 16,416 B。普通 C 的 P50/P95 从 87.57/91.37 到 22.27/26.20 ms，随后复用双阶段命令时复测 21.60/24.88 ms。强制细筛加 Hi-Z 从 245.72/975.98 到 30.97/32.66 ms。两次均重新计算可见性，移动 1,024 个实例离开视域后实际减少 12,288 个三角形。这些为不同修订的定向观测，最终同轮 A/B/C 数据另列。

**稀疏姿态上传。** RTX 5070 在 DX12 和 Vulkan 的 `DRIVEN_PATCH` 首先都以 4,096 条变化、2,048 次上传失败。只合并近邻写入后，C 为 2 次、C+F 为 8 次，但 C+H 仍有 3,072 次。定位到仅按普通页的调试名识别 Cluster 记录，漏掉探测页的模型矩阵和视锥更新。改为在注册姿态时记录明确布局。重放时同时重写 Cluster 的边界和矩阵，同页合写限定间隙和写入跨度。RTX 5070 两后端与 PA2373 的 `DRIVEN_PATCH` 现均为 C 4,096/2，C+F 4,096/8，C+H 6,144/12（变化条数/上传次数）。相应报告中的上传量为 1,849,824 / 4,131,360 / 8,931,360 B，含合写空隙与选档数据，另计对象常量。此处是 1,024 个成员移出视锥首帧，非流水平均值。两槽四帧主色各 73,728 个三角形，减少 12,288，像素与 A 相同。动态写入以额外字节换取较少的 API 调用。

`DRIVEN_REPLAY` 增加开启 Hi-Z 的镜头移动，最初假设移动第一帧仍能重放，在两种后端均失败。核对 `hiz.rs` 与 `math.rs`，旧深度按完整视图投影矩阵判有效。镜头 Z 从 3 移至 4 时，1,024 个对象全部切至远档，四次均为 12,288 个三角形并与 B 像素一致。实测启用 Hi-Z 的重放标记依次为否、否、是、是。首帧新建无复核的列表，镜头不再移动时恢复双阶段。

### Task 11: 混合实例和兼容回归

**Files:**
- Modify: `engine/runtime/scene/instanced.rs`、`engine/runtime/render/sync.rs`、`engine/tools/shader-build/tests/common/driven.rs`、`engine/tools/shader-build/tests/driven_scene.rs`、`engine/launchers/android/examples/driven_probe.rs`、`engine/tools/shader-build/tests/system_contracts.rs`、`engine/runtime/scene/streaming/lod_cut/commit.rs`、`engine/runtime/scene/streaming/lod_cut/compact_tests.rs`、`engine/runtime/render/driven/selection.rs`、`engine/runtime/render/features/post/setup.rs`、`engine/runtime/render/view/setup.rs`、`engine/runtime/render/shader/index.rs`、`engine/runtime/rhi/wgpu/gpu_device.rs`、`engine/runtime/rhi/api/gfx.rs`、`engine/runtime/render/features/post/post.rs`、`engine/runtime/rhi/api/gpu.rs`、`engine/runtime/render/pipeline/pipeline.rs`、`engine/tools/shader-build/synthesize.rs`、`engine/assets/shaders/system/velocity.wesl`、`engine/assets/shaders/system/select_lod.wesl`、`engine/assets/shaders/system/instance_cull.wesl`、`engine/assets/shaders/system/cluster_cull.wesl`、`engine/runtime/render/driven/submit.rs`、`engine/runtime/render/driven/clusters.rs`、`engine/runtime/render/scene_draw/object_storage.rs`、`engine/tools/shader-build/tests/indirect_gpu.rs`、`engine/tools/resource-build/import_fbx.rs`、`engine/tools/resource-build/hybrid_cache.rs`、`engine/runtime/scene/streaming/lod_cut/selection.rs`
- Create: `engine/tools/driven-web.test.mjs`
- Verify: `engine/launchers/web/Cargo.toml`、`engine/tools/render-depth.test.mjs`、`engine/runtime/render/driven.rs`

**Acceptance:** 普通与显式实例同场增删、显隐、移动、代际及分区归属可以核对。实际模板参考值有可观察的拆批证据。Web 检查兼容入口，Android 运行当前库的真实 GPU 验证。

- [x] **Step 1:** 运行 `cargo test --release --locked -p falx-runtime --lib -- driven render::sync` 和原生 `driven_scene`。对照增删前后实例、材质与主影可见量，检查真实命令拆批。 增加三档仅中档先就绪及异步到达、临时兼容切换双向 105 米、历史速度、单面负缩放与阴影和独立引用容量的失败回归。 验证同一稳定 ID 在备用档增加或移除透镜、普通透射材质后的交接、105 米历史丢失重选，以及屏幕占比资产在主色和阴影的一次 CPU 决策。
- [x] **Step 2:** 按 Task 8 的安全约束验证 Web 与 Android。设备验证后清理本次临时目录，记录缺失的能力与指标。 将 Web 导出包解压到本次验证目录的 `player`，执行 `node --test engine/tools/driven-web.test.mjs`，检查运行状态、实际 WebGPU 命令、连续提交和画布。
- [x] **Step 3:** 独立 checkpoint 可复现入口及证据。

**首次加载。** `cargo test --release --locked -p falx-runtime --lib -- scene::streaming::lod_cut render::sync` 通过 46 项，忽略 1 项。在 `driven_initial_middle_tier_is_extracted_before_anchor_and_entry_arrive` 中，目标 0、入口 2 均未就绪，只有 1 可用时，修复前提取为 0 个实例。完整绑定作提取载体后，按 1、2、0 到达的三次提交均有同一实例，投影标记、材质和候选档可查。此处只覆盖流送到 RenderScene。

**自动交接。** 原生 `driven_scene` 的 `DRIVEN_AUTO_TRANSFER` 在 Vulkan 上先复现 100→105 米自动转直绘时旧 1 错选 2。修复后 DX12 与 Vulkan 的 B/C 各跑 11 帧交替增删镜面，覆盖 100→105 和 111→105 以及双向转回后的上一实际档，主色三角形数不变。按相同视图、对象代际、模型、规则匹配。GPU 转兼容只异步复制当次需要的档号，映射期间保留上一提交。

**静态段首载。** 在真实混合用例中确认 Cell 中两个成员均只得到未就绪的 0、2，已驻留的 1 在距离区间外。初次无绑定且区间没有已知可画档时补查模型的已驻留几何，其材质仍走原有依赖判定。上述 `driven_initial_middle_tier_is_extracted_before_anchor_and_entry_arrive` 现同时覆盖无 Cell 和静态 Cell。相同命令通过 46 项，忽略 1 项。

**资产回归。** `cargo test --release --locked -p falx-build --lib -- hybrid_ fbx_axes_unit_scale --nocapture` 通过 5 项。内存工程真实导入 GLB 和 FBX，去除或保留旧版本缓存后补建，对照三端 Cook 编码，FBX 修改坐标重导得到新键和新内容，显式关闭开关仍保留。GLB 球的基础编码 43,991 B，增加 3,332 B（11 个节点、720 个顺序索引），FBX 单三角为 518 B 加 52 B。重复解析同源只产生一条缓存，克隆共享派生数据。这是编码增量，不代表显存或整工程内存。

**动态模板参考值。** `cargo test --release --locked -p falx-shader-build --features city-gpu --test indirect_gpu -- --include-ignored --nocapture --test-threads=1` 在 Intel Graphics 的 DX12、Vulkan 各通过 1 项。Compute 连续两帧产生 `[6,0,7,4,0]` 和 `[6,2,1,-1,0]` 再互换非空项，验证参数和顶点身份。写入模板 1、2 后，读取阶段保持 PSO、绑定、视口、裁剪及间接命令相同，仅切换 `StencilRef`，两次各 256 像素均命中指定半区。该测试验证动态状态真正作用于间接绘制，合批键另由 `driven_state_keeps_stencil_and_reuses_only_an_identical_order` 覆盖。

**三端回归。** 在 Intel Graphics DX12 和 Vulkan 运行 `$env:FALX_VERIFY_SWEEP='1'` 与 `cargo test --release --locked -p falx-shader-build --features city-gpu --jobs 4 --test driven_scene -- --include-ignored --nocapture --test-threads=1`，两项通过。用同批次 Vulkan 库在 PA2373（Mali-G710 MC10）运行 `driven_probe`，通过且清理独立目录。十帧 `verify_streamed_members` 从实际 World、流送、ECS 提取到主色与 Atlas，按 1、2、0 到达，实际档 1→1→0。单面正负尺度保持颜色、深度、投影，分成两个批次。跨 Cell 迁移、显隐和代际复用的成员数依次为 2、2、2、2、2、1、2、1、2、1。每帧与全绘比较。移动切档 `verify_tier_motion` 在 90/105/111/105/100/80 米核对 B/C 速度、深度和阴影。

同页两来源的索引/引用容量分别设为 72/3 与 108/2，单位分别为 u32 和 16 B 引用。两种情况读回命令均为 `[72,1,0,0,0]`、`[36,0,0,0,0]`、`[36,1,0,0,0]`，像素匹配。容量充足时检查三份对象引用、两个几何和两份材质，CPU 直接列表为空仍执行跨 Mesh 非空间接绘制。65,537 个候选仅最后一项可见时，C 编码 3 条、非空 1 条、12 个三角形。

**Web 完整场景。** 对验证目录内的 `small-scene` 副本，运行 `target/release/falx-cli.exe export --platform web --project build/verification/gpu-driven-render-v1/examples/small-scene --output build/verification/gpu-driven-render-v1/player.zip`。解包至同级 `player`，设置 `FALX_VERIFY_WEB=1` 运行 `node --test engine/tools/driven-web.test.mjs`，缺包即失败。普通静态服务器不能解析包内的 Cook 路径。测试使用导出时构建的 `falx-web-server`，仅在本机回环地址提供资源，结束后关闭。Edge 159.0.4402.78、Intel Xe-LPG、1280×720，通过。加载 29 个资源路径，状态 2，实际排队次数从 4 增至 24，同一窗口内累计 drawIndexed 从 8 到 240，间接绘制为 0，画布 22,951 色，没有 WebGPU 或页面错误。该计数覆盖页面所有 Pass，只验证兼容绘制。另运行 `node --test engine/tools/render-depth.test.mjs`，读得场景、阴影深度 0.25、0.75。

**补充复测。** PA2373 的完整程序包含单面、异步切档、绑定变化、光源移动、投影停用和共面顺序，用新查询回放再通过一次。四次共面命中均为红 1,575、绿 0。Intel DX12 同样通过，Intel Vulkan 有相同深度下的颜色反例，见 Task 9。重新排序断言的报告时机，使独立的分页、剔除和帧时检查先完成，共面错误依然会使测试失败。

**补齐交接。** 同一 `driven_scene` 与 `driven_probe` 在 RTX 5070 DX12/Vulkan 和 PA2373 Vulkan 实际通过。加入或撤掉镜面、透镜、普通透射材质时，用相同稳定 ID 在 100→105 与 111→105 米验证两种历史。单独重建渲染器模拟丢失历史，105 米得到 2，保留旧 1 时得到 1。屏幕占比入口实际由 CPU 在源距离 1、8、80 选出 0、1、2，主色与 Atlas 对照完整提交。设备忙或交接未完成时保持同一帧重试。

### Task 12: 复跑批准稿验收

**Files:**
- Modify: `docs/wiki/engine/gpu-driven-rendering.md`、`docs/wiki/engine/profiler.md`、`docs/plans/2027-01-02-gpu-driven-render-pipeline/plan-gpu-driven-render-pipeline.md`、`engine/runtime/rhi/wgpu/wgpu_device.rs`、`engine/tools/shader-build/tests/local_shadow_cache.rs`、`engine/tools/shader-build/tests/common/driven.rs`、`engine/tools/shader-build/tests/common/timing.rs`、`engine/runtime/render/pipeline/pipeline.rs`、`engine/runtime/render/pipeline/tests/offscreen_output.rs`
- Verify: `docs/scope/2027-01-02-gpu-driven-render-pipeline.md`

**Acceptance:** 对照批准稿 12 项，保留失败、部分通过和实测范围。比较同一设备、质量、视角、预热和重复轮次下的 P50、P95、计数和上传。

- [x] **Step 1:** 复跑 Task 8 所列工作区、三端原生验证、实景、Wasm 及受影响的目标检查。禁止跨基线混算 A/B/C。 通过 `FALX_VERIFY_ADAPTER` 在 Windows 离屏验证中指定适配器全名，找不到或不满足要求则报错。保留默认卡 Intel 与 RTX 5070 的独立实测。 单独在点光加聚光的七页 Atlas 上验证 C 离屏投影者。固定物体和光源，跨越同一档集合的阈值、等待与就绪、删除，逐页与固定实际档的强制全绘作比较，检查间接命令和主色。 在 Windows 连续运动组换序复测，`FALX_VERIFY_FRAME_TRACE=1` 单独诊断逐帧修改、帧槽等待、成功调用与 CPU 分段。诊断运行不得代替正常流水结果。 对照同一帧号、两在途槽都退役的场景，检查完成槽的复用次序、物体历史和新目标发布。复跑连续运动与常规运动，并保留修订前的数据。
- [x] **Step 2:** 同步已验证行为，运行 plan 与 wiki 校验和差异检查，按单元 checkpoint。
- [x] **Step 3:** 核对已推送基点、远端和主工作树隔离状态。按实际验收结果执行 finalize，保留未合入分支，禁止强推、重置或处理其他工作树。

**同机选卡。** Windows Core Ultra 9 285，默认适配器 `Intel(R) Graphics` 32.0.101.8724，另有 `NVIDIA GeForce RTX 5070` 32.0.16.2101。对 `city-gpu` 和 `driven-verify` 启用的 Windows profiler 离屏测试，将 `FALX_VERIFY_ADAPTER` 设为上述任一全名；不设时保留原选择。两张卡的 `indirect_gpu` 中 `compute_indexed_indirect` 各自跨两后端通过，指定不存在的设备时以 `adapter not found` 失败，无隐式替换。窗口、Web 和 Android 不受选卡参数影响。

#### 复跑计量

以 Task 8 的命令和场景为准，使用同一工作树 Release。运行 `driven_scene` 时开启 `FALX_VERIFY_SWEEP=1`，离屏低面数压力为 320×180，固定物体、档表和运动轨迹，先跑 16 帧，再跑 3×16 帧。A 旧路径，B CPU，C 默认 GPU，C+F 强制细筛，C+H 另开双阶段。移动间隔 0 表示静止，8 表示每 8 个移动 1 个。每帧计入输入变更与 draw 重试，隔轮排空。P95 取 16 帧排序的第 16 项。遍历和上传受来源分段影响，此项直接使用构造好的帧，不包含从实景 ECS 提取的成本。

帧时为正常流水的 CPU 提交间隔，另列排空均时，均不包括窗口呈现。统计、取图及深度读回在计时外。阶段表为另一段 8 帧同轨迹采样的中位数，GPU 同名阶段先按帧汇总。Hi-Z 列是相关阶段中位数之和，不能与端到端耗时相加。横线表示未执行或没有该计时事件。下表的每一项均列出三轮值，百分比按三轮 P50 的中位数计算，必须结合区间和排空均时解读。

#### PA2373 实例压力

| GPU 与实例数 / Cell 数 / 移动间隔 | 模式 | 中位数 3 轮（ms） | P95 3 轮（ms） | 含排空均时 3 轮（ms） | 峰值剔除页（B） |
| --- | --- | --- | --- | --- | ---: |
| Android Vulkan 1024/1/0 | A | 6.04/6.71/8.30 | 8.43/10.77/10.99 | 6.76/7.30/8.37 | 0 |
| Android Vulkan 1024/1/0 | B | 9.11/9.94/9.37 | 12.76/13.62/13.60 | 9.93/10.84/10.62 | 0 |
| Android Vulkan 1024/1/0 | C | 4.07/3.85/3.88 | 4.65/4.28/5.39 | 4.22/4.21/4.32 | 590368 |
| Android Vulkan 1024/1/0 | C+F | 4.39/4.46/4.50 | 4.90/5.11/5.68 | 4.65/4.81/4.89 | 2949856 |
| Android Vulkan 1024/1/0 | C+H | 7.87/8.28/8.05 | 9.20/9.88/9.91 | 8.81/9.19/8.63 | 5211216 |
| Android Vulkan 8192/8/0 | A | 62.10/61.85/61.63 | 63.63/64.65/63.39 | 62.46/62.66/62.17 | 0 |
| Android Vulkan 8192/8/0 | B | 91.92/92.21/92.07 | 96.85/93.93/93.62 | 92.58/92.19/92.33 | 0 |
| Android Vulkan 8192/8/0 | C | 10.36/9.44/10.10 | 14.23/11.97/11.82 | 11.44/10.36/10.41 | 4129312 |
| Android Vulkan 8192/8/0 | C+F | 12.49/12.30/12.29 | 13.88/14.15/13.84 | 13.17/12.95/13.03 | 20646784 |
| Android Vulkan 8192/8/0 | C+H | 18.21/18.61/18.13 | 20.19/19.90/19.56 | 19.78/19.90/19.66 | 36475200 |
| Android Vulkan 8192/8/8 | A | 80.36/81.06/80.50 | 85.78/88.21/83.43 | 86.37/86.64/86.53 | 0 |
| Android Vulkan 8192/8/8 | B | 107.47/107.83/107.12 | 110.01/110.16/108.36 | 112.41/112.21/111.64 | 0 |
| Android Vulkan 8192/8/8 | C | 21.07/21.60/21.61 | 24.10/24.88/26.88 | 22.41/22.44/22.69 | 4129312 |
| Android Vulkan 8192/8/8 | C+F | 24.75/24.60/25.70 | 27.59/28.27/26.86 | 25.72/25.49/26.36 | 20646784 |
| Android Vulkan 8192/8/8 | C+H | 30.15/30.97/30.98 | 32.66/32.41/34.80 | 31.65/31.73/32.38 | 36475200 |

对三轮中位数取中位数，以下为耗时变化百分比，负值代表耗时下降。

| GPU 与规模 | B/A | C/A | C/B |
| --- | ---: | ---: | ---: |
| Android Vulkan 1024/1/0 | 39.6 | -42.2 | -58.6 |
| Android Vulkan 8192/8/0 | 48.9 | -83.7 | -89.0 |
| Android Vulkan 8192/8/8 | 33.5 | -73.2 | -79.9 |

以下为移动组的阶段观测，单位 µs。

| 后端与模式 | Pass 覆盖 | CPU 段筛 / 排序 / 编码 / 提交 | GPU 选档 / 实例 / Count / Scan / Scatter | GPU Hi-Z / 预深度速度 / 主色 |
| --- | --- | --- | --- | --- |
| Android Vulkan A | 4/4 | —/—/750.4/444.1 | —/—/—/—/— | —/791.1/769.9 |
| Android Vulkan B | 4/4 | 193.6/839.2/764.8/5293.3 | —/—/—/—/— | —/795.0/768.4 |
| Android Vulkan C | 7/7 | —/—/849.3/2203.9 | 25.8/3466.8/—/—/— | —/1250.7/1708.1 |
| Android Vulkan C+F | 29/29 | —/—/2199.5/5468.4 | 20.5/—/249.5/1991.6/2048.5 | —/970.3/1381.5 |
| Android Vulkan C+H | 74/74 | —/—/4027.5/6758.1 | 46.9/—/1145.4/1577.2/1772.9 | 470.9/898.8/1364.7 |

PA2373 运行 Android API 34，`adb shell cmd gpu vkjson` 返回 Mali-G710 MC10、驱动 `v1.r32p1-01eac0.b1c355f1ca75ee340751fc2d07d2e153`。设备报告每阶段 8 个存储缓冲、单绑定上限 128 MiB。8,192 移动组静态部分测试 7 个 Cell，拒绝 1 个，段筛 6 段，另有 2,048 条直送候选。C、C+F、C+H 主色都为 86,016 个三角形，非空命令 1、4、4。C+F 比 C 多 3.15 ms，C+H 比 C+F 多 6.22 ms。该负载上额外细筛和遮挡均无帧时收益。C 的 1,024 与 8,192 静态、8,192 移动三组相对 A、B 均有提升。

没有采到物理总线读写量。按实际索引数估算，C+F 主色可见 IB 为 86,016×3×4 = 1,032,192 B，每帧写一次再读取一次为 2,064,384 B 逻辑数据。移动组 C+F 和 C+H 的输出分配为 4,587,520 B 和 6,881,280 B，包含备用范围。这些数字未计算缓存命中、压缩、纹理及其它 Pass 的带宽。独立程序没有安装应用，已清除本次设备临时目录。

#### 静态画面复核

固定 1280×720、Deferred、后处理关，保留通道误差大于 1 的原判据。使用 Task 8 的 `driven_verify::project`，加 `FALX_VERIFY_TRACE=1`、`FALX_VERIFY_SMOKE=1`。在 `cf8ac834` 的对应渲染路径复测。Intel DX12 和 RTX 5070 Vulkan 在两个实景第 12 个成功提交帧 A/B、A/C 的最大差值均为 0，九组冻结对照的主色、BaseColor、深度均为 0 差异。Intel Vulkan 下主深度相同，以下为超差像素数，不做扣除。

| Intel Vulkan | 第 12 帧 A/B、A/C | 冻结主色 A/A、B/B、I/I、C/C、H/H | 冻结主色 A/B、A/I、A/C、A/H | 冻结基础色 A/A、B/B、I/I、C/C、H/H |
| --- | --- | --- | --- | --- |
| College Office | 42、78 | 16、28、28、10、16 | 33、35、16、16 | 7、7、6、3、4 |
| After the Rain | 139、160 | 53、55、53、58、51 | 51、64、55、56 | 44、48、53、58、49 |

例如 College 的 A/A 在 (1096,131) 读取同样的深度 0.9950704，基础色 R 从 91 变 96。附近 CPU 候选为 `6195299f` 网格的 `mi_curtainset01c_570c6ec9`，交点与实读深度不完全重合。Rain 的 (539,56) 在 A/B 深度同为 0.99760526，基础色从 (185,183,34) 变为 (171,183,38)，候选为 `e2ecb824` 下 `tree_small_02_leaves` 的三角形 542845、542831。二者均为双面且使用基色图，后者为 Masked。候选名称由 CPU 几何交点与资产表推得，不能认定为 GPU 最终命中。关闭细筛、Hi-Z 或重放同一 Legacy 输入都未消除差异。

两个实景的 C 在整个采样帧分别为 8 个细筛计算页加 2 个实例页、22 个细筛计算页加 2 个实例页，对应 26、68 次调度。单次主 GBuffer 分别直接 12、23 条，间接录制 157、168 条，其中非空 120、147 条。访问节点 1,183、3,837 个，跳过节点 9,979、7,994 个，叶测试 616、1,785 次。

#### 单独验证

`cargo test --release --locked -p falx-shader-build --features city-gpu --test indirect_gpu -- --include-ignored --nocapture --test-threads=1` 在两张卡各通过 4 项。新增 `dx12_equal_depth_export` 与 `vulkan_equal_depth_export` 清深度至 0，再以 Equal 和模板写入，在五个颜色附件绘制完全重叠的两个四边形。直接和间接各重放 4 次，复制第 3 个 sRGB 附件的原始字节，两种方式分别检查 57,600 个像素，非红均为 0。这个最小双层控制不含真实表面着色器，不能代替上面的真实共面失败，也不能据此断定设备故障。

`world-streaming-demo` 在两张卡、两种后端均通过。B 与 C 往返均观察到中心宽度 14 的 0、1、2 档，以及宽度 16、24 的 HLOD 代理。100/105/111 米分别为 1/1/2。从 60 到 150 米的 1→2 复用 `d7b6e9ed` 几何。中心互斥检查覆盖过渡帧。

`cargo test --release --locked --workspace --jobs 4 --no-fail-fast` 通过 1,335 项，忽略 39 项。显式特性测试另计。Task 8 的 Windows、Wasm、Android 和工作区检查通过，另有 `city-gpu` 测试目标已有的两条未使用函数警告。编辑器 `tsc --noEmit -p engine/editor/ui/tsconfig.json` 通过。运行 `node --test --test-concurrency=1 engine/tools/local-shadows.test.mjs engine/tools/render-depth.test.mjs` 通过 3 项，含 WebGPU Atlas 分区清除与全绘逐位一致。

#### ec51891 复测口径

保留 Task 8 用例和分辨率。Windows 均按适配器全名设置 `FALX_VERIFY_ADAPTER`，分别使用 `Intel(R) Graphics` 和 `NVIDIA GeForce RTX 5070`。CLI 使用 `cargo test --release --locked -p falx-cli --features driven-verify,scene-gpu --bin falx-cli -- driven_verify::project --ignored --nocapture --test-threads=1`。实景计时与诊断设 `FALX_VERIFY_TRACE=1`，不设置 SMOKE。四组 `world-streaming-demo` 行程在同一渲染器版本再通过，B、C 均为宽度/档位 14/0、14/1、14/2、16/0、24/0。

实例压力为 320×180，预热 16 帧，随后三轮各 16 帧，P50 与 P95 取各轮结果再取中位数，末帧排空另列。C 允许退化为整模的单叶优先实例化，C+F 强制同档细筛，C+H 启用细筛及双阶段 Hi-Z。每条路径在 64 帧后检查画面、选择和非空提交，另测移动出视锥后的覆盖。性能窗口内无诊断同步读回。下表保留原轨迹，移动对象的 Z 在 0 与 0.0001 之间交替，出现同一帧槽再次命中相同值的可能性。变化记录上传和姿态常量上传的计数独立。

#### PA2373 Mali-G710 MC10 实例压力

| GPU 与实例数 / Cell 数 / 移动间隔 | 模式 | 中位数 3 轮（ms） | P95 3 轮（ms） | 含排空均时 3 轮（ms） | 峰值剔除页（B） |
| --- | --- | --- | --- | --- | ---: |
| Android Vulkan 1024/1/0 | A | 8.11/5.91/8.04 | 9.62/8.30/10.18 | 7.86/6.57/7.96 | 0 |
| Android Vulkan 1024/1/0 | B | 10.83/10.71/10.66 | 13.04/12.77/13.12 | 11.22/11.03/11.01 | 0 |
| Android Vulkan 1024/1/0 | C | 4.15/3.90/3.96 | 5.76/5.05/5.19 | 4.48/4.20/4.35 | 590368 |
| Android Vulkan 1024/1/0 | C+F | 4.85/4.28/4.46 | 5.55/5.04/5.31 | 5.06/4.70/4.65 | 2949856 |
| Android Vulkan 1024/1/0 | C+H | 8.14/7.78/7.97 | 10.61/9.28/9.34 | 8.82/8.40/8.68 | 5211216 |
| Android Vulkan 8192/8/0 | A | 61.42/61.84/62.82 | 71.13/63.15/64.66 | 62.78/62.31/63.27 | 0 |
| Android Vulkan 8192/8/0 | B | 92.11/91.79/92.12 | 93.86/93.41/93.61 | 92.18/91.91/92.11 | 0 |
| Android Vulkan 8192/8/0 | C | 9.67/9.35/9.35 | 11.67/11.29/11.57 | 10.64/10.28/9.94 | 4129312 |
| Android Vulkan 8192/8/0 | C+F | 11.93/12.17/11.79 | 13.88/14.56/12.82 | 12.95/12.98/12.55 | 20646784 |
| Android Vulkan 8192/8/0 | C+H | 17.61/17.80/18.31 | 19.27/18.99/19.64 | 18.93/18.95/19.58 | 36475200 |
| Android Vulkan 8192/8/8 | A | 80.40/81.03/81.13 | 83.36/83.11/87.34 | 86.38/86.57/86.48 | 0 |
| Android Vulkan 8192/8/8 | B | 107.12/107.42/107.39 | 108.05/108.63/110.14 | 111.74/112.00/111.59 | 0 |
| Android Vulkan 8192/8/8 | C | 22.43/20.48/21.02 | 25.88/25.07/24.40 | 23.07/21.63/22.26 | 4129312 |
| Android Vulkan 8192/8/8 | C+F | 25.34/25.07/25.49 | 28.31/29.32/28.27 | 26.18/26.30/26.39 | 20646784 |
| Android Vulkan 8192/8/8 | C+H | 32.03/31.41/32.16 | 35.72/33.24/34.64 | 33.18/32.52/33.33 | 36475200 |

对三轮中位数取中位数，以下为耗时变化百分比，负值代表耗时下降。

| GPU 与规模 | B/A | C/A | C/B |
| --- | ---: | ---: | ---: |
| Android Vulkan 1024/1/0 | 33.3 | -50.7 | -63.0 |
| Android Vulkan 8192/8/0 | 49.0 | -84.9 | -89.8 |
| Android Vulkan 8192/8/8 | 32.5 | -74.1 | -80.4 |

以下为移动组的阶段观测，单位 µs。

| 后端与模式 | Pass 覆盖 | CPU 段筛 / 排序 / 编码 / 提交 | GPU 选档 / 实例 / Count / Scan / Scatter | GPU Hi-Z / 预深度速度 / 主色 |
| --- | --- | --- | --- | --- |
| Android Vulkan A | 4/4 | —/—/778.6/462.2 | —/—/—/—/— | —/772.0/778.0 |
| Android Vulkan B | 4/4 | 202.3/813.4/756.3/5477.2 | —/—/—/—/— | —/856.0/754.8 |
| Android Vulkan C | 7/7 | —/—/963.9/2937.7 | 36.5/3646.5/—/—/— | —/1063.4/1480.5 |
| Android Vulkan C+F | 29/29 | —/—/2110.4/4919.2 | 37.2/—/207.9/2107.4/2155.9 | —/1001.7/1334.1 |
| Android Vulkan C+H | 74/74 | —/—/4094.9/6919.4 | 32.2/—/1059.9/1520.6/1689.8 | 459.1/889.0/1429.8 |

上述 PA2373 的探针 SHA-256 为 `71FC77FCBA0481575E17DED6B816EDE86FE7A6FFCFA046F8B4CDC130E09770C3`，运行后清理本次独占设备目录。移动组 C 的中位数比 C+F 低 4.32 ms，C+H 又比 C+F 高 6.69 ms。C 的主色为整模实例，细筛两组仍有 4 条非空间接命令、86,016 个三角形。可见 IB 逻辑读写估算仍为 2,064,384 B，不代表物理带宽。原轨迹上 B 耗时高于 A，C 三组均低于 A。

#### 每帧位置均变化的补测

同样 8,192 个对象、8 个 Cell、每 8 个成员移动一个，固定画质、镜头和 LOD。原命令额外设置 `FALX_VERIFY_UNIQUE_POSES=1`，保留原组作为基线，另取每帧 Z 为 `(frame.number % 97) × 0.0001 / 97` 的组。64 帧内位置不重复。三条 GPU 路径在测量结尾均断言有实际候选上传。设备端用 `adb shell env FALX_VERIFY_UNIQUE_POSES=1 <独占目录>/driven_probe`。PA2373 探针 SHA-256 为 `52C34ACDB555947B4E97A00EB0F087C8E3BB3D98210AFCA3DCCCCA81160DDD92`，通过且清理。C、C+F、C+H 末帧确有 4,096、4,096、6,144 条剔除记录变化，分别执行 2、8、12 次上传。C 24.27/27.52 ms，相对原轨迹的 21.02/25.07 ms 一并保留。两次运行不能将所有差值单独归因于传输。无物理带宽计数。

#### PA2373 连续移动 实例压力

| GPU 与实例数 / Cell 数 / 移动间隔 | 模式 | 中位数 3 轮（ms） | P95 3 轮（ms） | 含排空均时 3 轮（ms） | 峰值剔除页（B） |
| --- | --- | --- | --- | --- | ---: |
| Android Vulkan 8192/8/8 | A | 80.28/80.90/81.11 | 83.57/84.17/83.10 | 85.92/86.29/86.06 | 0 |
| Android Vulkan 8192/8/8 | B | 103.14/102.42/102.06 | 107.08/104.20/104.30 | 108.05/107.11/106.95 | 0 |
| Android Vulkan 8192/8/8 | C | 24.47/23.65/24.27 | 27.84/25.11/27.52 | 25.30/23.94/24.76 | 4129312 |
| Android Vulkan 8192/8/8 | C+F | 28.43/27.91/27.68 | 29.90/32.22/31.15 | 29.23/29.33/28.70 | 20646784 |
| Android Vulkan 8192/8/8 | C+H | 33.58/33.58/33.49 | 35.00/35.53/46.01 | 34.89/34.79/35.54 | 36475200 |

对三轮中位数取中位数，以下为耗时变化百分比，负值代表耗时下降。

| GPU 与规模 | B/A | C/A | C/B |
| --- | ---: | ---: | ---: |
| Android Vulkan 8192/8/8 | 26.6 | -70.0 | -76.3 |

以下为移动组的阶段观测，单位 µs。

| 后端与模式 | Pass 覆盖 | CPU 段筛 / 排序 / 编码 / 提交 | GPU 选档 / 实例 / Count / Scan / Scatter | GPU Hi-Z / 预深度速度 / 主色 |
| --- | --- | --- | --- | --- |
| Android Vulkan A | 4/4 | —/—/753.4/404.0 | —/—/—/—/— | —/843.6/721.8 |
| Android Vulkan B | 4/4 | 192.4/800.2/778.6/5117.8 | —/—/—/—/— | —/828.6/756.8 |
| Android Vulkan C | 7/7 | —/—/828.7/2661.7 | 28.4/3538.7/—/—/— | —/1108.5/1490.1 |
| Android Vulkan C+F | 29/29 | —/—/1993.3/4253.8 | 13.3/—/195.5/1621.0/1788.4 | —/976.0/1426.9 |
| Android Vulkan C+H | 74/74 | —/—/3560.7/6532.2 | 70.5/—/1119.3/1521.8/1803.4 | 469.6/970.1/1424.0 |

#### Windows 复测环境

`69e9f53`，Core Ultra 9 285，Intel 驱动 32.0.101.8724，NVIDIA 驱动 32.0.16.2101。停止本次任务的编译与其他 PC 图形测试后逐卡串行执行。按 Task 12 的命令运行 `driven_scene`，两种运动方式拆成独立进程，使用相同场景和采样设置。各组两个后端均通过。C 的普通运动组仍优于 A 和 B。连续运动附加组保留 Intel Vulkan 第 2 轮 P95 570.15 ms、RTX DX12 第 1、2 轮 P95 102.28、84.10 ms 的长尾。每轮 16 帧的 P95 为最大样本，单次抖动会直接进入该值。没有从统计中剔除。

#### Intel Graphics (8086:7D67) 实例压力

| GPU 与实例数 / Cell 数 / 移动间隔 | 模式 | 中位数 3 轮（ms） | P95 3 轮（ms） | 含排空均时 3 轮（ms） | 峰值剔除页（B） |
| --- | --- | --- | --- | --- | ---: |
| Dx12 1024/1/0 | A | 2.34/2.28/2.27 | 2.71/2.38/2.40 | 2.38/2.28/2.29 | 0 |
| Dx12 1024/1/0 | B | 3.14/3.04/3.12 | 3.30/3.55/3.40 | 3.16/3.09/3.17 | 0 |
| Dx12 1024/1/0 | C | 0.74/0.73/0.75 | 0.96/1.02/0.93 | 0.81/0.81/0.81 | 590368 |
| Dx12 1024/1/0 | C+F | 0.82/0.94/0.82 | 1.03/1.03/0.93 | 0.87/0.96/0.88 | 2949856 |
| Dx12 1024/1/0 | C+H | 1.44/1.44/1.45 | 1.59/1.63/1.69 | 1.52/1.53/1.55 | 5211216 |
| Dx12 8192/8/0 | A | 15.72/16.39/16.06 | 17.11/17.41/17.23 | 15.90/16.42/16.21 | 0 |
| Dx12 8192/8/0 | B | 24.64/24.99/24.16 | 26.09/27.09/25.71 | 24.82/25.07/24.37 | 0 |
| Dx12 8192/8/0 | C | 1.65/1.66/1.67 | 2.27/2.35/2.33 | 1.80/1.80/1.80 | 4129312 |
| Dx12 8192/8/0 | C+F | 2.04/1.97/2.08 | 2.83/2.74/2.74 | 2.20/2.22/2.22 | 20646784 |
| Dx12 8192/8/0 | C+H | 3.14/3.06/3.10 | 4.13/3.88/3.87 | 3.50/3.40/3.40 | 36475200 |
| Dx12 8192/8/8 | A | 28.20/28.32/28.13 | 32.27/32.58/31.64 | 29.34/30.25/29.11 | 0 |
| Dx12 8192/8/8 | B | 34.22/34.52/34.48 | 39.20/497.89/38.36 | 36.19/65.64/35.46 | 0 |
| Dx12 8192/8/8 | C | 4.65/5.16/4.97 | 5.04/5.94/5.76 | 4.87/5.34/5.10 | 4129312 |
| Dx12 8192/8/8 | C+F | 6.36/6.26/5.75 | 6.97/7.03/6.18 | 6.57/6.50/5.96 | 20646784 |
| Dx12 8192/8/8 | C+H | 7.63/7.46/7.82 | 8.23/7.85/9.22 | 7.95/7.76/8.14 | 36475200 |
| Vulkan 1024/1/0 | A | 2.18/2.17/2.20 | 2.27/2.51/2.51 | 2.18/2.20/2.23 | 0 |
| Vulkan 1024/1/0 | B | 2.82/2.88/2.87 | 3.16/3.43/3.37 | 2.85/2.92/2.99 | 0 |
| Vulkan 1024/1/0 | C | 0.49/0.50/0.48 | 0.77/0.61/0.52 | 0.56/0.54/0.53 | 590368 |
| Vulkan 1024/1/0 | C+F | 0.53/0.52/0.52 | 0.59/0.60/0.80 | 0.56/0.56/0.56 | 2949856 |
| Vulkan 1024/1/0 | C+H | 0.80/0.81/0.84 | 1.26/1.03/0.92 | 0.89/0.86/0.90 | 5211216 |
| Vulkan 8192/8/0 | A | 15.56/15.48/15.51 | 17.13/16.89/16.04 | 15.69/15.72/15.47 | 0 |
| Vulkan 8192/8/0 | B | 23.18/22.92/22.98 | 27.02/23.86/24.19 | 23.60/23.03/23.14 | 0 |
| Vulkan 8192/8/0 | C | 1.50/1.40/1.47 | 1.91/2.00/1.94 | 1.56/1.56/1.55 | 4129312 |
| Vulkan 8192/8/0 | C+F | 1.15/1.15/1.16 | 1.73/1.81/1.71 | 1.28/1.28/1.28 | 20646784 |
| Vulkan 8192/8/0 | C+H | 1.80/1.84/1.85 | 2.64/2.65/3.18 | 2.00/2.00/2.01 | 36475200 |
| Vulkan 8192/8/8 | A | 22.55/22.01/22.19 | 23.97/24.77/23.20 | 22.81/22.43/22.56 | 0 |
| Vulkan 8192/8/8 | B | 28.50/29.23/28.82 | 29.53/31.46/30.04 | 28.73/29.59/28.89 | 0 |
| Vulkan 8192/8/8 | C | 3.70/3.90/3.93 | 4.01/4.24/4.38 | 3.85/4.03/4.09 | 4129312 |
| Vulkan 8192/8/8 | C+F | 4.37/4.46/4.50 | 4.77/5.22/5.47 | 4.52/4.70/4.76 | 20646784 |
| Vulkan 8192/8/8 | C+H | 5.67/5.59/5.60 | 6.90/6.54/6.10 | 5.95/5.88/5.75 | 36475200 |

对三轮中位数取中位数，以下为耗时变化百分比，负值代表耗时下降。

| GPU 与规模 | B/A | C/A | C/B |
| --- | ---: | ---: | ---: |
| Dx12 1024/1/0 | 36.7 | -67.4 | -76.2 |
| Dx12 8192/8/0 | 53.5 | -89.7 | -93.3 |
| Dx12 8192/8/8 | 22.3 | -82.4 | -85.6 |
| Vulkan 1024/1/0 | 31.7 | -77.5 | -82.9 |
| Vulkan 8192/8/0 | 48.2 | -90.5 | -93.6 |
| Vulkan 8192/8/8 | 29.8 | -82.4 | -86.5 |

以下为移动组的阶段观测，单位 µs。

| 后端与模式 | Pass 覆盖 | CPU 段筛 / 排序 / 编码 / 提交 | GPU 选档 / 实例 / Count / Scan / Scatter | GPU Hi-Z / 预深度速度 / 主色 |
| --- | --- | --- | --- | --- |
| Dx12 A | 4/4 | —/—/369.3/1306.3 | —/—/—/—/— | —/128.0/129.8 |
| Dx12 B | 4/4 | 88.0/269.4/394.9/1340.6 | —/—/—/—/— | —/127.0/128.8 |
| Dx12 C | 7/7 | —/—/574.8/257.8 | 32.4/1242.5/—/—/— | —/221.3/128.1 |
| Dx12 C+F | 29/29 | —/—/1353.4/336.3 | 30.4/—/240.3/571.7/261.4 | —/232.9/332.7 |
| Dx12 C+H | 74/74 | —/—/2455.4/458.8 | 30.9/—/307.2/684.1/357.0 | 426.1/231.2/333.5 |
| Vulkan A | 4/4 | —/—/210.9/1124.8 | —/—/—/—/— | —/121.4/124.3 |
| Vulkan B | 4/4 | 76.8/267.5/222.8/1125.5 | —/—/—/—/— | —/121.0/124.3 |
| Vulkan C | 7/7 | —/—/219.9/155.7 | 31.6/1057.3/—/—/— | —/207.6/126.1 |
| Vulkan C+F | 29/29 | —/—/434.3/221.0 | 30.9/—/200.8/294.0/165.2 | —/221.6/152.4 |
| Vulkan C+H | 74/74 | —/—/836.3/375.4 | 30.8/—/203.4/377.0/232.4 | 351.0/218.9/152.4 |

#### Intel Graphics (8086:7D67) 连续移动 实例压力

| GPU 与实例数 / Cell 数 / 移动间隔 | 模式 | 中位数 3 轮（ms） | P95 3 轮（ms） | 含排空均时 3 轮（ms） | 峰值剔除页（B） |
| --- | --- | --- | --- | --- | ---: |
| Dx12 8192/8/8 | A | 30.72/29.23/30.00 | 500.73/35.96/33.93 | 62.36/30.38/31.03 | 0 |
| Dx12 8192/8/8 | B | 38.68/36.71/36.09 | 485.94/41.72/44.14 | 69.48/36.77/38.53 | 0 |
| Dx12 8192/8/8 | C | 6.11/5.82/5.82 | 6.94/6.14/6.45 | 6.21/5.97/5.94 | 4129312 |
| Dx12 8192/8/8 | C+F | 9.75/8.65/6.94 | 10.59/9.74/7.63 | 9.84/8.57/7.05 | 20646784 |
| Dx12 8192/8/8 | C+H | 10.18/10.34/11.99 | 11.51/11.91/13.96 | 10.50/10.62/12.10 | 36475200 |
| Vulkan 8192/8/8 | A | 23.77/23.59/23.76 | 25.78/26.89/24.98 | 23.62/23.98/23.90 | 0 |
| Vulkan 8192/8/8 | B | 29.97/29.36/29.68 | 31.91/509.82/31.25 | 30.29/59.84/29.56 | 0 |
| Vulkan 8192/8/8 | C | 14.71/14.01/14.20 | 59.31/570.15/56.44 | 23.96/56.11/23.75 | 4129312 |
| Vulkan 8192/8/8 | C+F | 5.54/5.72/5.96 | 5.75/6.41/6.56 | 5.61/5.85/6.04 | 20646784 |
| Vulkan 8192/8/8 | C+H | 8.74/8.41/7.81 | 11.25/10.12/9.09 | 9.21/8.71/8.10 | 36475200 |

对三轮中位数取中位数，以下为耗时变化百分比，负值代表耗时下降。

| GPU 与规模 | B/A | C/A | C/B |
| --- | ---: | ---: | ---: |
| Dx12 8192/8/8 | 22.4 | -80.6 | -84.2 |
| Vulkan 8192/8/8 | 24.9 | -40.3 | -52.2 |

以下为移动组的阶段观测，单位 µs。

| 后端与模式 | Pass 覆盖 | CPU 段筛 / 排序 / 编码 / 提交 | GPU 选档 / 实例 / Count / Scan / Scatter | GPU Hi-Z / 预深度速度 / 主色 |
| --- | --- | --- | --- | --- |
| Dx12 A | 4/4 | —/—/436.9/1359.2 | —/—/—/—/— | —/129.4/134.0 |
| Dx12 B | 4/4 | 85.3/305.4/442.3/1440.3 | —/—/—/—/— | —/130.5/137.1 |
| Dx12 C | 7/7 | —/—/441.5/228.9 | 31.5/1155.4/—/—/— | —/226.8/132.9 |
| Dx12 C+F | 29/29 | —/—/1295.3/363.4 | 33.2/—/240.6/571.8/260.5 | —/237.1/337.0 |
| Dx12 C+H | 74/74 | —/—/3195.3/724.6 | 32.4/—/338.2/709.6/365.9 | 362.2/240.7/338.2 |
| Vulkan A | 4/4 | —/—/232.6/1054.3 | —/—/—/—/— | —/121.9/125.1 |
| Vulkan B | 4/4 | 96.3/296.7/240.1/1086.3 | —/—/—/—/— | —/121.5/126.1 |
| Vulkan C | 7/7 | 0.0/0.0/315.2/105.9 | 28.7/964.0/—/—/— | —/205.9/126.1 |
| Vulkan C+F | 29/29 | —/—/532.7/300.8 | 37.0/—/198.6/294.2/165.2 | —/220.1/149.8 |
| Vulkan C+H | 74/74 | —/—/1021.8/473.6 | 36.5/—/211.8/371.3/230.1 | 294.3/221.1/148.2 |

#### GeForce RTX 5070 (10DE:2F04) 实例压力

| GPU 与实例数 / Cell 数 / 移动间隔 | 模式 | 中位数 3 轮（ms） | P95 3 轮（ms） | 含排空均时 3 轮（ms） | 峰值剔除页（B） |
| --- | --- | --- | --- | --- | ---: |
| Dx12 1024/1/0 | A | 2.44/2.52/2.50 | 2.69/3.10/2.70 | 2.44/2.58/2.48 | 0 |
| Dx12 1024/1/0 | B | 3.36/3.26/3.35 | 3.71/3.49/3.54 | 3.39/3.25/3.35 | 0 |
| Dx12 1024/1/0 | C | 0.68/0.69/0.66 | 1.51/1.23/0.70 | 0.73/0.77/0.67 | 590368 |
| Dx12 1024/1/0 | C+F | 0.83/0.72/0.73 | 1.11/1.01/0.84 | 0.80/0.73/0.75 | 2949856 |
| Dx12 1024/1/0 | C+H | 1.36/1.02/1.20 | 1.74/1.45/1.37 | 1.34/1.12/1.18 | 5211216 |
| Dx12 8192/8/0 | A | 17.70/17.41/17.54 | 19.10/18.73/18.94 | 17.70/17.37/17.07 | 0 |
| Dx12 8192/8/0 | B | 24.70/25.64/24.63 | 26.17/29.93/25.86 | 24.96/25.70/24.66 | 0 |
| Dx12 8192/8/0 | C | 0.83/0.79/0.80 | 0.97/0.97/0.95 | 0.90/0.86/0.86 | 4129312 |
| Dx12 8192/8/0 | C+F | 1.32/1.31/1.40 | 2.11/1.48/1.48 | 1.54/1.34/1.42 | 20646784 |
| Dx12 8192/8/0 | C+H | 1.75/2.33/2.23 | 2.98/2.76/2.42 | 2.10/2.40/2.22 | 36475200 |
| Dx12 8192/8/8 | A | 34.66/34.64/34.42 | 35.57/41.91/38.78 | 34.74/35.53/34.88 | 0 |
| Dx12 8192/8/8 | B | 41.32/41.42/42.19 | 48.29/47.96/50.99 | 41.72/42.20/42.78 | 0 |
| Dx12 8192/8/8 | C | 4.71/5.31/5.99 | 6.58/7.30/6.63 | 4.96/5.29/5.73 | 4129312 |
| Dx12 8192/8/8 | C+F | 5.64/6.21/5.55 | 6.65/6.85/6.41 | 5.70/6.19/5.58 | 20646784 |
| Dx12 8192/8/8 | C+H | 8.21/8.92/8.66 | 10.56/9.80/14.60 | 8.41/8.72/8.99 | 18237600 |
| Vulkan 1024/1/0 | A | 2.15/2.24/2.15 | 2.33/2.48/2.23 | 2.16/2.25/2.15 | 0 |
| Vulkan 1024/1/0 | B | 2.90/2.93/2.94 | 3.14/3.30/3.25 | 2.91/2.96/2.99 | 0 |
| Vulkan 1024/1/0 | C | 0.44/0.47/0.48 | 4.83/0.59/3.49 | 0.74/0.49/0.69 | 590368 |
| Vulkan 1024/1/0 | C+F | 0.49/0.54/0.50 | 0.56/5.75/0.56 | 0.51/0.89/0.52 | 1474928 |
| Vulkan 1024/1/0 | C+H | 0.84/0.83/0.83 | 0.89/1.01/1.04 | 0.87/0.87/0.88 | 5211216 |
| Vulkan 8192/8/0 | A | 16.79/16.75/16.33 | 17.29/17.97/16.97 | 16.77/16.73/16.22 | 0 |
| Vulkan 8192/8/0 | B | 25.88/24.79/26.02 | 29.23/26.64/30.52 | 25.86/24.75/26.00 | 0 |
| Vulkan 8192/8/0 | C | 0.69/0.71/0.68 | 1.37/0.84/0.84 | 0.80/0.79/0.76 | 4129312 |
| Vulkan 8192/8/0 | C+F | 1.06/0.99/1.22 | 1.32/1.27/1.58 | 1.13/1.08/1.31 | 20646784 |
| Vulkan 8192/8/0 | C+H | 2.25/2.15/2.12 | 2.45/2.35/2.57 | 2.33/2.24/2.21 | 36475200 |
| Vulkan 8192/8/8 | A | 21.20/21.55/21.31 | 22.20/24.30/22.64 | 21.30/21.70/21.09 | 0 |
| Vulkan 8192/8/8 | B | 28.00/27.44/27.40 | 29.56/44.55/29.49 | 27.82/29.32/27.61 | 0 |
| Vulkan 8192/8/8 | C | 4.16/4.34/3.82 | 4.74/4.94/4.53 | 4.22/4.33/3.98 | 4129312 |
| Vulkan 8192/8/8 | C+F | 5.53/6.13/6.06 | 6.76/8.34/6.77 | 5.57/6.08/5.97 | 20646784 |
| Vulkan 8192/8/8 | C+H | 7.52/7.56/7.40 | 8.16/7.94/7.97 | 7.58/7.63/7.30 | 18237600 |

对三轮中位数取中位数，以下为耗时变化百分比，负值代表耗时下降。

| GPU 与规模 | B/A | C/A | C/B |
| --- | ---: | ---: | ---: |
| Dx12 1024/1/0 | 34.1 | -73.0 | -79.8 |
| Dx12 8192/8/0 | 40.8 | -95.5 | -96.8 |
| Dx12 8192/8/8 | 19.6 | -84.7 | -87.2 |
| Vulkan 1024/1/0 | 36.3 | -78.3 | -84.1 |
| Vulkan 8192/8/0 | 54.5 | -95.9 | -97.3 |
| Vulkan 8192/8/8 | 28.7 | -80.5 | -84.8 |

以下为移动组的阶段观测，单位 µs。

| 后端与模式 | Pass 覆盖 | CPU 段筛 / 排序 / 编码 / 提交 | GPU 选档 / 实例 / Count / Scan / Scatter | GPU Hi-Z / 预深度速度 / 主色 |
| --- | --- | --- | --- | --- |
| Dx12 A | 4/4 | —/—/333.3/178.9 | —/—/—/—/— | —/28.3/52.5 |
| Dx12 B | 4/4 | 97.4/302.6/349.9/184.3 | —/—/—/—/— | —/28.3/52.1 |
| Dx12 C | 7/7 | —/—/307.4/134.2 | 2.2/616.0/—/—/— | —/24.5/58.0 |
| Dx12 C+F | 29/29 | —/—/768.7/198.1 | 2.2/—/21.8/342.2/35.4 | —/9.0/9.6 |
| Dx12 C+H | 74/74 | —/—/1611.2/314.3 | 2.2/—/26.0/424.8/50.0 | 50.4/7.5/9.5 |
| Vulkan A | 4/4 | —/—/333.1/174.3 | —/—/—/—/— | —/24.4/58.1 |
| Vulkan B | 4/4 | 84.0/280.4/293.2/161.2 | —/—/—/—/— | —/24.5/58.1 |
| Vulkan C | 7/7 | —/—/277.9/91.2 | 1.2/1.9/—/—/— | —/24.6/58.1 |
| Vulkan C+F | 29/29 | —/—/736.3/151.8 | 1.1/—/7.4/7.4/29.1 | —/9.6/10.7 |
| Vulkan C+H | 74/74 | —/—/1582.9/206.6 | 1.0/—/11.1/11.1/44.6 | 29.7/9.7/10.7 |

#### GeForce RTX 5070 (10DE:2F04) 连续移动 实例压力

| GPU 与实例数 / Cell 数 / 移动间隔 | 模式 | 中位数 3 轮（ms） | P95 3 轮（ms） | 含排空均时 3 轮（ms） | 峰值剔除页（B） |
| --- | --- | --- | --- | --- | ---: |
| Dx12 8192/8/8 | A | 35.66/35.11/34.88 | 42.38/43.25/38.19 | 35.97/36.22/35.23 | 0 |
| Dx12 8192/8/8 | B | 40.60/42.25/40.92 | 43.69/47.49/48.75 | 40.77/42.54/41.64 | 0 |
| Dx12 8192/8/8 | C | 7.39/5.93/4.63 | 102.28/84.10/6.53 | 30.88/11.42/4.76 | 4129312 |
| Dx12 8192/8/8 | C+F | 5.32/6.04/5.48 | 6.37/10.14/6.58 | 5.48/6.58/5.60 | 20646784 |
| Dx12 8192/8/8 | C+H | 8.34/8.94/7.74 | 10.29/82.52/8.75 | 8.49/13.28/7.87 | 18237600 |
| Vulkan 8192/8/8 | A | 21.23/21.85/21.47 | 23.77/24.23/22.95 | 20.75/21.26/21.15 | 0 |
| Vulkan 8192/8/8 | B | 27.29/27.34/28.11 | 31.35/28.52/29.52 | 27.24/27.49/28.10 | 0 |
| Vulkan 8192/8/8 | C | 4.22/4.30/4.41 | 5.74/4.96/4.93 | 4.33/4.38/4.45 | 4129312 |
| Vulkan 8192/8/8 | C+F | 6.15/6.73/6.28 | 11.49/7.82/7.29 | 6.87/6.73/6.37 | 20646784 |
| Vulkan 8192/8/8 | C+H | 7.72/7.88/7.78 | 8.55/68.44/12.55 | 7.74/11.78/8.02 | 18237600 |

对三轮中位数取中位数，以下为耗时变化百分比，负值代表耗时下降。

| GPU 与规模 | B/A | C/A | C/B |
| --- | ---: | ---: | ---: |
| Dx12 8192/8/8 | 16.5 | -83.1 | -85.5 |
| Vulkan 8192/8/8 | 27.4 | -80.0 | -84.3 |

以下为移动组的阶段观测，单位 µs。

| 后端与模式 | Pass 覆盖 | CPU 段筛 / 排序 / 编码 / 提交 | GPU 选档 / 实例 / Count / Scan / Scatter | GPU Hi-Z / 预深度速度 / 主色 |
| --- | --- | --- | --- | --- |
| Dx12 A | 4/4 | —/—/337.4/186.6 | —/—/—/—/— | —/28.9/53.4 |
| Dx12 B | 4/4 | 101.8/284.4/343.4/181.8 | —/—/—/—/— | —/28.2/52.4 |
| Dx12 C | 7/7 | —/—/409.9/155.1 | 2.2/617.5/—/—/— | —/24.9/59.6 |
| Dx12 C+F | 29/29 | —/—/745.0/207.3 | 2.2/—/21.7/344.8/35.4 | —/9.2/9.7 |
| Dx12 C+H | 74/74 | —/—/1570.5/284.9 | 2.2/—/26.2/433.0/49.8 | 49.8/7.1/9.7 |
| Vulkan A | 4/4 | —/—/282.3/154.3 | —/—/—/—/— | —/24.6/58.2 |
| Vulkan B | 4/4 | 78.8/270.1/316.1/162.3 | —/—/—/—/— | —/26.3/62.5 |
| Vulkan C | 7/7 | —/—/316.0/114.7 | 1.2/1.9/—/—/— | —/24.7/58.3 |
| Vulkan C+F | 29/29 | —/—/1021.5/211.3 | 1.0/—/7.4/7.3/28.9 | —/9.7/10.8 |
| Vulkan C+H | 74/74 | —/—/1501.6/189.4 | 1.0/—/11.1/11.1/41.0 | 29.7/9.8/10.8 |

#### Intel 实景

CPU 与 GPU 分段单位为 µs。用 8 帧独立采样，表中破折号表示未采到非零时段。不存在独立影子阶段的场景不能据此推断阴影成本。Cluster 批次和剔除上传 B 取整个提交的报告。Culling Pass 的抽样覆盖包含 RenderGraph 外的计数和紧排。

| 场景与后端 | 模式 | 主色已录 / 非空 / 面数 | 中位数 3 轮（ms） | P95 3 轮（ms） | 含排空均时 3 轮（ms） | 提取中位（ms） |
| --- | --- | --- | --- | --- | --- | ---: |
| college-office Dx12 | A | 148/148/1711371 | 45.35/43.89/43.37 | 50.30/47.24/49.44 | 46.38/44.52/43.92 | 0.283 |
| college-office Dx12 | B | 148/148/1711371 | 49.73/48.98/49.11 | 51.41/50.05/50.27 | 50.16/49.41/49.46 | 0.256 |
| college-office Dx12 | C | 169/132/1702471 | 57.37/57.29/57.31 | 58.37/59.15/58.26 | 57.87/57.89/57.86 | 0.262 |
| college-office Vulkan | A | 148/148/1711371 | 48.72/48.86/48.91 | 49.98/50.49/50.93 | 49.03/49.20/49.38 | 0.283 |
| college-office Vulkan | B | 148/148/1711371 | 49.85/49.83/49.37 | 51.13/52.11/52.70 | 50.23/50.47/50.13 | 0.308 |
| college-office Vulkan | C | 169/132/1702471 | 50.27/50.29/50.28 | 52.14/51.88/52.14 | 50.77/50.79/50.75 | 0.260 |
| after-the-rain Dx12 | A | 171/171/3186187 | 56.87/53.17/52.93 | 67.56/59.13/54.06 | 58.52/54.02/53.33 | 0.305 |
| after-the-rain Dx12 | B | 171/171/3186187 | 52.03/51.26/51.18 | 59.76/56.34/57.88 | 52.79/51.82/52.12 | 0.304 |
| after-the-rain Dx12 | C | 191/170/3009712 | 65.80/66.15/65.83 | 72.51/72.35/69.84 | 67.27/67.22/66.43 | 0.193 |
| after-the-rain Vulkan | A | 171/171/3186187 | 54.15/54.34/53.86 | 57.18/55.95/55.44 | 54.63/54.71/54.31 | 0.292 |
| after-the-rain Vulkan | B | 171/171/3186187 | 54.52/55.06/55.92 | 55.77/56.82/76.34 | 55.03/55.41/58.28 | 0.312 |
| after-the-rain Vulkan | C | 191/170/3009712 | 68.42/67.61/68.55 | 72.04/72.31/71.76 | 69.74/69.67/69.72 | 0.236 |

| 场景与后端 | B/A | C/A | C/B | C 活跃 / 退役 / 几何 / 剔除 / 图临时峰值（MiB） |
| --- | ---: | ---: | ---: | --- |
| college-office Dx12 | 11.9 | 30.6 | 16.7 | 1586.4/0.0/88.0/37.6/74.0 |
| college-office Vulkan | 2.0 | 2.9 | 0.9 | 1586.4/0.0/88.0/37.6/74.0 |
| after-the-rain Dx12 | -3.6 | 23.8 | 28.4 | 1146.2/0.0/396.2/41.3/51.8 |
| after-the-rain Vulkan | 1.7 | 26.3 | 24.3 | 1146.2/0.0/396.2/41.3/51.8 |

| 实景设备 | CPU 收集 / 初筛 / 段筛 / 排序 / 编码 / 提交 | GPU 实例 / Count / Scan / Scatter / 预深度与速度 / GBuffer | GPU Pass 覆盖 | Cluster 批 / 上传 B / 容量回退 |
| --- | --- | --- | --- | --- |
| college-office Dx12 A | 559/56/—/—/2952/214 | —/—/—/—/2467/4909 | 29/29 | 0/0/0 |
| college-office Dx12 B | 445/48/—/19/2498/235 | —/—/—/—/3320/5318 | 29/29 | 0/0/0 |
| college-office Dx12 C | 379/33/—/38/4191/372 | 33/1646/76/1056/3715/6192 | 55/55 | 262/0/0 |
| college-office Vulkan A | 398/45/—/—/1782/125 | —/—/—/—/2746/4805 | 29/29 | 0/0/0 |
| college-office Vulkan B | 407/52/—/20/1861/136 | —/—/—/—/2840/4933 | 29/29 | 0/0/0 |
| college-office Vulkan C | 374/37/—/36/2708/173 | 24/1516/55/927/2551/4674 | 55/55 | 262/0/0 |
| after-the-rain Dx12 A | 310/13/—/—/1412/166 | —/—/—/—/8338/11140 | 11/11 | 0/0/0 |
| after-the-rain Dx12 B | 333/14/—/10/1478/188 | —/—/—/—/7878/10030 | 11/11 | 0/0/0 |
| after-the-rain Dx12 C | 202/4/—/11/4517/407 | 19/6039/194/6908/7480/10532 | 79/79 | 236/0/0 |
| after-the-rain Vulkan A | 283/13/—/—/954/97 | —/—/—/—/7496/9870 | 11/11 | 0/0/0 |
| after-the-rain Vulkan B | 325/15/—/11/1021/111 | —/—/—/—/7806/10045 | 11/11 | 0/0/0 |
| after-the-rain Vulkan C | 241/6/—/12/2584/179 | 19/5583/116/5451/8108/10351 | 79/79 | 236/0/0 |

四组实景各自第 12 帧 A/B 与 A/C 最大差为 0。36 组冻结对照的主色、基础色超差像素为 0，深度逐位一致，80 组热重放均为 0。按整个采样帧，College 和 Rain 为 29→55、11→79 个计时区间，A 不含剔除调度。旧 C 为 554、517。对应 26、68 次计算任务均有实际提交，零容量回退。与旧 C 同机数据对照，College DX12 由 55.60 到 57.31 ms，Vulkan 由 52.24 到 50.28 ms，不能断言跨版本的稳定提升。Rain 两端由 88.78、87.33 到 65.83、68.42 ms。与本次 A 对照，C 在 College DX12 和 Rain 两端回退，College Vulkan 不能确认提升。Rain 的 Cluster Count 与 Scatter 合计在 DX12 和 Vulkan 分别约 12.95 和 11.03 ms。即使减少了指令数，原序压紧、临时 IB 和提交仍有成本。

#### RTX 5070 实景

| 场景与后端 | 模式 | 主色已录 / 非空 / 面数 | 中位数 3 轮（ms） | P95 3 轮（ms） | 含排空均时 3 轮（ms） | 提取中位（ms） |
| --- | --- | --- | --- | --- | --- | ---: |
| college-office Dx12 | A | 148/148/1711371 | 6.67/6.72/7.14 | 7.46/7.45/7.67 | 6.84/6.97/7.26 | 0.183 |
| college-office Dx12 | B | 148/148/1711371 | 7.21/6.84/8.47 | 7.99/7.89/10.73 | 7.35/7.01/8.38 | 0.166 |
| college-office Dx12 | C | 169/132/1702471 | 11.59/11.44/10.95 | 14.39/13.56/11.58 | 11.86/11.74/11.11 | 0.216 |
| college-office Vulkan | A | 148/148/1711371 | 5.07/4.94/5.61 | 5.34/5.42/6.47 | 5.21/5.10/5.68 | 0.106 |
| college-office Vulkan | B | 148/148/1711371 | 5.23/6.11/6.14 | 5.67/6.83/7.12 | 5.38/6.14/6.28 | 0.175 |
| college-office Vulkan | C | 169/132/1702471 | 9.36/10.62/11.00 | 10.05/13.04/12.29 | 9.57/10.72/11.21 | 0.222 |
| after-the-rain Dx12 | A | 171/171/3186187 | 4.39/4.33/4.30 | 4.72/4.82/4.95 | 4.50/4.45/4.46 | 0.079 |
| after-the-rain Dx12 | B | 171/171/3186187 | 4.35/4.29/4.32 | 4.77/5.01/5.00 | 4.49/4.47/4.48 | 0.114 |
| after-the-rain Dx12 | C | 191/170/3009712 | 12.22/11.76/11.84 | 14.47/14.28/13.20 | 12.26/12.33/12.32 | 0.233 |
| after-the-rain Vulkan | A | 171/171/3186187 | 4.48/4.54/4.53 | 5.09/5.40/4.99 | 4.66/4.65/4.65 | 0.119 |
| after-the-rain Vulkan | B | 171/171/3186187 | 4.45/4.51/4.49 | 5.17/4.93/4.84 | 4.67/4.66/4.64 | 0.130 |
| after-the-rain Vulkan | C | 191/170/3009712 | 11.68/11.97/11.91 | 21.72/13.36/14.19 | 12.52/12.36/12.36 | 0.210 |

| 场景与后端 | B/A | C/A | C/B | C 活跃 / 退役 / 几何 / 剔除 / 图临时峰值（MiB） |
| --- | ---: | ---: | ---: | --- |
| college-office Dx12 | 7.4 | 70.3 | 58.6 | 1586.4/0.0/88.0/37.6/74.0 |
| college-office Vulkan | 20.3 | 109.4 | 74.0 | 1586.4/0.0/88.0/37.6/74.0 |
| after-the-rain Dx12 | -0.4 | 173.4 | 174.5 | 1146.2/0.0/396.2/41.3/51.8 |
| after-the-rain Vulkan | -0.9 | 163.0 | 165.3 | 1146.2/0.0/396.2/41.3/51.8 |

| 实景设备 | CPU 收集 / 初筛 / 段筛 / 排序 / 编码 / 提交 | GPU 实例 / Count / Scan / Scatter / 预深度与速度 / GBuffer | GPU Pass 覆盖 | Cluster 批 / 上传 B / 容量回退 |
| --- | --- | --- | --- | --- |
| college-office Dx12 A | 327/41/—/—/2108/290 | —/—/—/—/144/274 | 29/29 | 0/0/0 |
| college-office Dx12 B | 422/46/—/19/2583/399 | —/—/—/—/144/274 | 29/29 | 0/0/0 |
| college-office Dx12 C | 379/36/—/36/3829/644 | 13/641/23/413/154/288 | 55/55 | 262/0/0 |
| college-office Vulkan A | 374/45/—/—/1659/271 | —/—/—/—/146/281 | 29/29 | 0/0/0 |
| college-office Vulkan B | 244/39/—/13/1260/211 | —/—/—/—/144/281 | 29/29 | 0/0/0 |
| college-office Vulkan C | 263/25/—/29/2757/493 | 1/7/7/44/146/279 | 55/55 | 262/0/0 |
| after-the-rain Dx12 A | 91/9/—/—/777/96 | —/—/—/—/523/809 | 11/11 | 0/0/0 |
| after-the-rain Dx12 B | 121/10/—/8/840/110 | —/—/—/—/522/810 | 11/11 | 0/0/0 |
| after-the-rain Dx12 C | 207/4/—/13/3457/433 | 5/2471/61/4851/534/780 | 79/79 | 236/0/0 |
| after-the-rain Vulkan A | 190/11/—/—/731/114 | —/—/—/—/514/824 | 11/11 | 0/0/0 |
| after-the-rain Vulkan B | 96/10/—/7/515/70 | —/—/—/—/514/821 | 11/11 | 0/0/0 |
| after-the-rain Vulkan C | 186/3/—/11/3132/241 | 1/20/20/21/496/782 | 79/79 | 236/0/0 |

每个后端均通过两个场景的严格像素和路径检查。与 Intel 相同，36 组冻结对照和 80 组热重放均为 0 个超差像素。B 在 Rain 两端与 A 的差异落在波动内，不能确认提速。C 的四组端到端 P50 均慢于 A、B。DX12 下 Rain 的 Count 和 Scatter 分别为 2.47、4.85 ms，CPU 编码由 0.78 增至 3.46 ms。Vulkan 的计算计时区间很短，不能用区间之和推断队列等待或解释整帧耗时。Rain Vulkan 的 C 首轮 P95 21.72 ms，其间机器另有编译活动，保留所有轮次。

两张卡四种组合的实际几何量一致。College 主色 A 148 条非空、1,711,371 面，C 录制 169 条、非空 132 条，其中 120 条为间接，1,702,471 面。Rain A 171 条非空、3,186,187 面，C 录制 191 条、非空 170 条，其中 147 条为间接，3,009,712 面。与 A 相比各减少 8,900、176,475 面，未取得实景帧时收益。以上均按单次 GBuffer 主视图统计，不能与整帧记录的 262、236 个 Cluster 批次相加。

#### 录制、筛选与覆盖

同一 Intel 机器按 Task 8 的独立 8 帧 Profiler 对照 `RHI::Encode` 中位数。该范围从 RHI 命令到 wgpu 录制完成，包含查询记录，不含随后 `RHI::Submit` 的时间。下表计算任务按实际编码，每个 Cluster 页执行 Count、Scan、Scatter 各一次，每个传统实例页执行一次实例筛选。光栅批次继续按原次序分开，不能用批次乘三估算合页后的派发。CPU 与 GPU 可重叠，分段差值不会等量反映到端到端帧时。

| 场景 | 旧 C → 当前 C 计算派发 | 主色 C 已录间接 / 空间接 | C 主色 Cluster 批 / 访问 / 跳过节点 / 叶测试 | DX12 编码 ms | Vulkan 编码 ms |
| --- | --- | --- | --- | --- | --- |
| College Office | 160×3+45 → 8×3+2 | 157 / 37 | 104 / 1,183 / 9,979 / 616 | 32.015 → 4.191 | 16.520 → 2.708 |
| After the Rain | 156×3+38 → 22×3+2 | 168 / 21 | 127 / 3,837 / 7,994 / 1,785 | 37.053 → 4.517 | 23.896 → 2.584 |

旧 C 两者空命令 164、149 条。只有能按上界证明整个页容量足够时才省去备用命令。其它情形保留独立输出位置及备用绘制，未用的命令计数归零。实景此处剔除上传为零，并不表示帧常量和其它资源无上传。移动样本用七个静态 Cell 和一组动态直送对象，剔掉一格后测试六段。动态直送 2,048 个候选对应两个档的 1,024 个实例。静止样本八格剔掉一格后测试七段。

**有投影的独立负载。** 同一多 Cell 植被近、远、返回三步，B、C、限制容量的 C 的近档/远档可见数依次为 412/496、0/452、412/496，主色 2,640、904、2,640 面。单列 `ShadowMap` 的 B/C 中位数（µs），Intel DX12 37.81/37.42、Vulkan 27.92/22.37，RTX DX12 4.43/3.36、Vulkan 4.32/2.56，PA2373 86.12/167.04。Intel DX12 的 C 为 7 条有效计时，其余为 8 条。主色、物体选择与端到端帧时须另看，不能从单个 Pass 结论外推。

**固定行程。** `69e9f53` 上设置 `FALX_VERIFY_PROJECT=world-streaming-demo`，逐卡、逐后端执行完整 CLI 测试。四次的 A、B、C 均观测到宽度和档号 (14,0)、(14,1)、(14,2)、(16,0)、(24,0)。从 25、60、100、105 到 111 米 B、C 为 0、1、1、1、2，随后在 230、510 米交接至不同 HLOD 代理。中央塔是 HLOD 组成员，站点报告 `selected=0` 表示 GPU 选档表无条目，按 CPU 组交接读取 `source.committed`。60 和 111 米均为 `d7b6e9ed` 几何版本 2，材质尾号分别为 4、3，材质版本均为 1。该行程验证同几何异材质及 HLOD 互斥，不能证明 GPU 逐实例选档。实际候选约束、处于加载中的档与非距离资产由原生固定输入另测，不能用这段行程代替。

**原生目标复跑。** 使用 Task 8 的临时目录约束，运行下列命令。第一行的 9 个目标合计通过 28 项，主动排除的磁盘行程由后续三行独立准备、运行和回查。按 `city_cook` 和 `city_hlod_files_gpu` 约定，验证前确认当前树的 `build/verification/ecs-v2-h-validation` 尚不存在，专用于本次磁盘行程。

```powershell
cargo test --release --locked -p falx-shader-build --features city-gpu --jobs 4 --test driven_scene --test system_contracts --test indirect_gpu --test dual_state_lightmap --test csm --test local_shadow_cache --test city_gpu --test orthographic_fog --test sky_atmosphere --no-fail-fast -- --include-ignored --nocapture --test-threads=1 --skip city_hlod_files_gpu
cargo test --release --locked -p falx-build --test city_cook -- city_cook --exact --ignored --nocapture --test-threads=1
cargo test --release --locked -p falx-shader-build --features city-gpu --test city_gpu -- city_hlod_files_gpu --exact --ignored --nocapture --test-threads=1
cargo test --release --locked -p falx-build --test city_cook -- city_verify --exact --ignored --nocapture --test-threads=1
```

**工作区。** 本次 `cargo test --release --locked --workspace --jobs 4 --no-fail-fast` 通过 1,336 项，0 失败，39 项原有忽略项，未把另行显式启用的 GPU、Cook 目标重复相加。执行时的两个 FALX_TEST 目录、TEMP、TMP 按 Task 8 隔离。编辑器 `tsc --noEmit -p engine/editor/ui/tsconfig.json` 通过。`node --test --test-concurrency=1 engine/tools/local-shadows.test.mjs engine/tools/render-depth.test.mjs` 三项通过，包括局部投影、逐页清除和实读深度 0.25、0.75。

#### PA2373 帧槽修正前构建复核

按 Task 8 重新生成 Vulkan 库、链接 ARM64 Release 离屏程序并在同一台设备执行。程序 SHA-256 为 `1B11DABBA6026C764F5FC89A1565BE3A9B59D63045CDCDD7ABB8A96C4D9F48C1`。真机执行成功，保留全部五组模式。末项 65,537 只画最后一个实例通过，主色 12 面，三条命令一条非空。设备临时文件与目录已清除。

| GPU 与实例数 / Cell 数 / 移动间隔 | 模式 | 中位数 3 轮（ms） | P95 3 轮（ms） | 含排空均时 3 轮（ms） | 峰值剔除页（B） |
| --- | --- | --- | --- | --- | ---: |
| Android Vulkan 1024/1/0 | A | 7.72/7.77/8.06 | 9.79/10.06/9.84 | 7.61/7.94/7.99 | 0 |
| Android Vulkan 1024/1/0 | B | 10.59/11.07/11.99 | 13.91/13.25/13.59 | 11.05/10.96/11.77 | 0 |
| Android Vulkan 1024/1/0 | C | 4.19/4.18/3.96 | 4.74/4.63/5.33 | 4.32/4.25/4.33 | 590368 |
| Android Vulkan 1024/1/0 | C+F | 4.40/4.42/4.15 | 5.51/5.08/5.83 | 4.72/4.63/4.61 | 2949856 |
| Android Vulkan 1024/1/0 | C+H | 8.07/7.81/7.97 | 9.17/9.74/8.66 | 8.61/8.59/8.85 | 5211216 |
| Android Vulkan 8192/8/0 | A | 62.05/61.80/62.23 | 65.78/63.01/63.58 | 62.62/62.18/62.73 | 0 |
| Android Vulkan 8192/8/0 | B | 91.23/90.43/91.21 | 93.56/92.97/93.16 | 91.54/90.91/91.59 | 0 |
| Android Vulkan 8192/8/0 | C | 9.72/9.67/9.34 | 11.86/12.78/10.66 | 10.51/10.20/9.82 | 4129312 |
| Android Vulkan 8192/8/0 | C+F | 12.08/11.85/12.01 | 14.33/13.66/13.78 | 13.00/12.91/12.89 | 20646784 |
| Android Vulkan 8192/8/0 | C+H | 18.30/18.23/18.34 | 19.74/19.98/19.47 | 19.39/19.38/19.51 | 36475200 |
| Android Vulkan 8192/8/8 | A | 79.41/80.36/80.75 | 82.47/104.92/83.28 | 85.59/88.03/86.47 | 0 |
| Android Vulkan 8192/8/8 | B | 105.30/105.73/105.39 | 107.15/106.94/107.63 | 109.91/110.27/110.16 | 0 |
| Android Vulkan 8192/8/8 | C | 21.53/20.04/21.91 | 26.90/26.11/25.74 | 22.73/21.20/23.13 | 4129312 |
| Android Vulkan 8192/8/8 | C+F | 23.36/25.60/25.24 | 25.57/27.29/27.08 | 24.64/26.28/25.93 | 20646784 |
| Android Vulkan 8192/8/8 | C+H | 30.19/30.72/31.13 | 32.52/33.04/33.67 | 31.58/31.94/32.11 | 36475200 |

对三轮中位数取中位数，以下为耗时变化百分比，负值代表耗时下降。

| GPU 与规模 | B/A | C/A | C/B |
| --- | ---: | ---: | ---: |
| Android Vulkan 1024/1/0 | 42.4 | -46.2 | -62.2 |
| Android Vulkan 8192/8/0 | 47.0 | -84.4 | -89.4 |
| Android Vulkan 8192/8/8 | 31.1 | -73.2 | -79.6 |

移动组相对 C，C+F 中位数增加 3.71 ms，再加 Hi-Z 增加 5.48 ms。选档与几何覆盖不变。植被 `ShadowMap` 的 B/C 抽样中位数为 85.38/155.39 µs。稀疏姿态变化 4,096/4,096/6,144 条，仍只合写 2/8/12 次。移动组主色可见 IB 的逻辑读写估计仍为 2,064,384 B，没有物理带宽读数。

同一版 ARM64 程序再次用 `FALX_VERIFY_UNIQUE_POSES=1` 独立运行，退出码 0 并清理专用目录。连续移动组的 P50/P95 和逐轮变化如下。

| GPU 与实例数 / Cell 数 / 移动间隔 | 模式 | 中位数 3 轮（ms） | P95 3 轮（ms） | 含排空均时 3 轮（ms） | 峰值剔除页（B） |
| --- | --- | --- | --- | --- | ---: |
| Android Vulkan 8192/8/8 | A | 80.25/80.54/81.62 | 85.98/83.94/83.78 | 86.21/86.80/86.41 | 0 |
| Android Vulkan 8192/8/8 | B | 103.46/103.80/103.48 | 104.88/105.58/105.21 | 108.45/108.41/107.98 | 0 |
| Android Vulkan 8192/8/8 | C | 21.98/22.45/21.49 | 25.95/26.27/26.59 | 22.86/23.54/22.71 | 4129312 |
| Android Vulkan 8192/8/8 | C+F | 28.07/27.43/27.70 | 30.64/31.73/29.47 | 29.17/28.67/28.75 | 20646784 |
| Android Vulkan 8192/8/8 | C+H | 33.51/32.69/32.85 | 35.05/35.09/35.80 | 34.77/33.88/34.56 | 36475200 |

对三轮中位数取中位数，以下为耗时变化百分比，负值代表耗时下降。

| GPU 与规模 | B/A | C/A | C/B |
| --- | ---: | ---: | ---: |
| Android Vulkan 8192/8/8 | 28.5 | -72.7 | -78.8 |

#### 多页局部阴影

`cargo test --release --locked -p falx-shader-build --features city-gpu --test local_shadow_cache -- --ignored --nocapture --test-threads=1`。Windows Vulkan 两张卡各通过 1 项。已有保守局部更新对照显示静止复用 0/7、移动和移出更新 1/7，删除清绘 7/7，均与强制全绘 0 像素差异。

新增 `check_driven_pages` 在同一 512×768 Atlas 保留另一盏灯的投影，受测对象只参与投影。固定模型、相机、光源，只改主相机距离参考点、就绪与存在状态。检测 C 真实档号、投影间接命令、主色、主深度与每页 f32 深度。对照组不使用读回档号，按预期档固定几何并强制全部重画。

两张卡均得到下表。页号从 0 计，点光页 5、聚光页 6。变化页指内容实际不同的页。**多档 C 在该用例保守清绘整图**，每步附件 load=2，不能由只有一页内容变化推断只重画一页。另五个立方体面及另一盏灯的投影与参考逐位一致，主色最大差为 0。

| 距离和就绪 | 生效档 | 点光测试变化页 | 聚光测试变化页 | 非空投影间接 |
| --- | --- | --- | --- | ---: |
| 100，两档可用 | 0 | 首帧 | 首帧 | 2 |
| 110，两档可用 | 0 | 无 | 无 | 2 |
| 111，两档可用 | 1 | 5 | 6 | 2 |
| 105，两档可用 | 1 | 无 | 无 | 2 |
| 100，近档等待 | 1 | 无 | 无 | 2 |
| 100，近档到达 | 0 | 5 | 6 | 2 |
| 删除受测投影者 | 无 | 5 | 6 | 1 |

#### 导出与兼容验证

- 磁盘行程三个命令各通过 1 项。Intel Vulkan 1280×720 Deferred 的 12 个区间共 1,149 个采样帧都提交了非空画面。回查 4,224 个 Cell，20,589 个资源，20,552 个 Mesh，1,048,576 栋建筑、524,288 辆车与 4,160 个代理。这是独立合成城市场景的内容及流送回归，不能当作单帧可见物体、三角形或 C 性能证据。
- 重新导出隔离副本 `small-scene`，执行 Task 11 的完整 Web 入口。Edge 159.0.4402.78，WebGPU Intel Xe-LPG，29 个资源，状态 2，1280×720，颜色数 22,725，窗口内队列提交 5→24、累计 `drawIndexed` 12→244、间接 0，页面及设备错误均为空。此处不要求 Web 启用 C。
- 下列检查全部通过。最后一条沿用 Task 8 的 NDK 27.2 API 24 环境。城市工具引用的 `metro.rs::start`、`metro_audit.rs::observe_ecs` 有既存未使用告警。

```powershell
cargo check --release --locked --workspace --tests --keep-going --message-format short
cargo check --release --locked -p falx-shader-build --features city-gpu --tests --message-format short
cargo check --release --locked -p falx-cli --features driven-verify,scene-gpu --tests --message-format short
cargo check --release --locked -p falx-web --target wasm32-unknown-unknown
cargo check --release --locked -p falx-native --features pc-vulkan,profiler
cargo check --release --locked -p falx-android --target aarch64-linux-android
```

**原轨迹的版本差异。** 与 Task 8 同设备同配置的 C 对照，8,192 个对象、每八个移动一个，Intel DX12 的 P50/P95 由 53.50/608.57 降至 4.97/5.76 ms，Vulkan 由 46.35/57.39 降至 3.90/4.24 ms，PA2373 由 158.77/163.56 降至 21.53/26.11 ms。静止 8,192 的 C 仍比本次 A、B 快，但与旧 C 相比出现回退，P50 分别由 0.81、0.70、8.30 变为 1.66、1.47、9.67 ms。原子无序压紧不可用作正确性对照，当前版本为同深度的稳定顺序保留了额外扫描工作。实测包含多项变化，不能将差异全部归于同一因素。

#### 连续运动长尾排查

同一代码与原先的每帧不同位置，在释放所有本轮编译与图形进程后，先 Intel 再 NVIDIA，继而反序。没有丢弃第一轮。下表是每次三轮各 16 帧的中位 P50/P95（ms），只看 8,192 个对象、每八个移动一个的补充轨迹。

| 适配器及后端 | 第几次 | A | B | C | C+F | C+H |
| --- | --- | --- | --- | --- | --- | --- |
| Intel Dx12 | 1 | 30.00/35.96 | 36.71/44.14 | 5.82/6.45 | 8.65/9.74 | 10.34/11.91 |
| Intel Vulkan | 1 | 23.76/25.78 | 29.68/31.91 | 14.20/59.31 | 5.72/6.41 | 8.41/10.12 |
| Intel Dx12 | 2 | 29.06/54.35 | 37.81/62.60 | 5.30/6.00 | 6.21/7.08 | 8.82/9.16 |
| Intel Vulkan | 2 | 22.77/23.43 | 29.42/32.40 | 4.26/4.78 | 5.36/6.12 | 6.82/7.25 |
| Intel Dx12 | 3 | 27.67/31.89 | 34.03/54.78 | 4.11/4.86 | 5.63/6.24 | 8.70/9.74 |
| Intel Vulkan | 3 | 22.02/23.11 | 28.24/28.89 | 4.03/4.89 | 4.80/5.32 | 6.66/7.05 |
| RTX Dx12 | 1 | 35.11/42.38 | 40.92/47.49 | 5.93/84.10 | 5.48/6.58 | 8.34/10.29 |
| RTX Vulkan | 1 | 21.47/23.77 | 27.34/29.52 | 4.30/4.96 | 6.28/7.82 | 7.78/12.55 |
| RTX Dx12 | 2 | 32.19/37.17 | 38.86/41.71 | 3.72/82.41 | 4.41/5.79 | 6.45/7.56 |
| RTX Vulkan | 2 | 20.30/21.56 | 25.26/26.63 | 3.18/3.68 | 4.60/5.67 | 6.32/8.24 |
| RTX Dx12 | 3 | 31.64/35.25 | 39.92/42.84 | 3.33/83.37 | 4.36/5.66 | 7.16/8.64 |
| RTX Vulkan | 3 | 18.85/19.56 | 25.03/26.26 | 4.33/5.59 | 4.48/5.17 | 7.06/7.84 |

Intel Vulkan 的 570 ms 单帧没有复现，RTX DX12 的 C 每次都有明显长尾。对 `driven_scene` 另设 `FALX_VERIFY_SWEEP=1`、`FALX_VERIFY_UNIQUE_POSES=1`、`FALX_VERIFY_FRAME_TRACE=1`，仅运行 `dx12_submission_modes`。诊断只记录 CPU scope、姿态编辑、失败调用与重试、成功调用的时间，不用它代替正常帧时。48 个计时帧里，15 帧成功调用超过 25 ms。第 21 帧姿态编辑 0.778 ms，重试 0，成功调用 92.366 ms，其中 `RenderGraph::PrepareRendererLists` 81.91 ms。第 24、37、40、43 帧同样在此阶段约 70 ms。25 ms 只用于定位异常样本，不是验收门槛。

`cargo test --release --locked -p falx-runtime --lib -- render::pipeline::tests::offscreen_output --nocapture` 在第一个成功帧之后加入第二槽，两槽都已退役。原来再次取槽 0，回归期望槽 1，得到 3 通过、1 失败。旧代码按槽号找空位，GPU 很快时第二槽可连续失用。姿态历史最多保留在途槽数加一份编辑，过期后 `take_scene` 必须放弃已缓存列表。

原生请求 Gpu 且已有两个槽时，按队列提交顺序使用较早的槽。初次重叠仍按需分配，槽忙仍由宿主重试，不同步读回。相同外部帧号也按实际提交轮换，失败时仍发布原目标。`cargo test --release --locked -p falx-runtime --lib -- render:: scene::instanced lod_cut` 通过 282 项，1 忽略，覆盖目标发布、失败、跳帧和两槽交替。

同一 RTX DX12 诊断复跑，C 计时 48 帧成功调用最长 4.334 ms，零重试，超过 25 ms 的帧为 0，列表阶段最大 1.21 ms。C+F 最长 6.806 ms。C+H 在第 36 帧仍有一次 77.803 ms 的峰值，其中列表准备 56.55 ms。该观测不能保证以后不发生冷建或其它慢帧。

#### 帧槽修复后复测（a17f933）

下方使用 `a17f9339cfa5a0f7e83580a24c14295621dd49c6` 作为最终代码对照，沿用 Task 8 的验证副本、设备、画质与计时规则。常规压力设置 `FALX_VERIFY_SWEEP=1`，连续移动另加 `FALX_VERIFY_UNIQUE_POSES=1`。正式帧时不设 `FALX_VERIFY_FRAME_TRACE`。分段耗时由计时区间外的 8 帧采样取得，单位 µs，破折号表示没有可用的非零计时。Hi-Z 列只含测试，不含建层与补绘。百分比均按三轮 P50 的中位数计算。

Windows 原生 9 个目标使用上文命令去掉 `--skip city_hlod_files_gpu`，复用已核验的磁盘数据。Intel 共通过 29 项，0 失败，0 忽略。RTX 上另外复跑 4 项 `indirect_gpu` 和 1 项七页投影，全部通过。四组 `world-streaming-demo` 的 B/C 和各站几何、材质对照仍通过。原始源文件未修改。

##### Android 同设备复核

PA2373，Android 34，Mali-G710 MC10，驱动和系统能力见上文。Vulkan 库 SHA-256 为 `4D1920336F670C2A0A4981A3C07D21C80AA9EA78887F3ABD68B87812179D95CA`，ARM64 程序为 `EB6330C0899D661D5B95EB4B8E8F74363D2DA6042F3EAF470AE352B27C352BCD`。两个独立目录的程序均通过完整覆盖与提交断言，退出码均为 0，已清理。离屏程序验证实际设备及渲染管线，不代表 APK 启动、显示链路和原始大型实景的手机帧时。

| GPU 与实例数 / Cell 数 / 移动间隔 | 模式 | 中位数 3 轮（ms） | P95 3 轮（ms） | 含排空均时 3 轮（ms） | 峰值剔除页（B） |
| --- | --- | --- | --- | --- | ---: |
| Android Vulkan 1024/1/0 | A | 6.00/6.00/8.11 | 10.44/8.93/9.93 | 7.30/7.10/7.97 | 0 |
| Android Vulkan 1024/1/0 | B | 10.45/12.02/10.93 | 14.22/13.22/13.10 | 11.10/12.16/11.10 | 0 |
| Android Vulkan 1024/1/0 | C | 4.22/3.94/3.86 | 5.28/4.42/4.41 | 4.44/4.21/4.26 | 590368 |
| Android Vulkan 1024/1/0 | C+F | 4.61/4.50/4.31 | 5.75/5.62/5.68 | 4.87/4.92/4.76 | 2949856 |
| Android Vulkan 1024/1/0 | C+H | 8.08/7.99/8.01 | 9.69/9.74/9.29 | 8.88/8.73/8.97 | 5211216 |
| Android Vulkan 8192/8/0 | A | 62.13/62.13/61.99 | 72.13/64.48/63.42 | 63.24/62.10/62.56 | 0 |
| Android Vulkan 8192/8/0 | B | 92.45/92.14/91.81 | 94.16/93.93/93.64 | 92.60/92.30/91.95 | 0 |
| Android Vulkan 8192/8/0 | C | 10.04/9.49/9.19 | 11.91/11.16/10.58 | 10.69/10.03/9.64 | 4129312 |
| Android Vulkan 8192/8/0 | C+F | 11.99/12.09/11.80 | 13.74/13.11/13.01 | 12.80/12.71/12.62 | 20646784 |
| Android Vulkan 8192/8/0 | C+H | 18.08/17.96/17.98 | 20.03/20.08/19.41 | 19.18/19.43/19.25 | 36475200 |
| Android Vulkan 8192/8/8 | A | 80.03/80.95/80.91 | 83.86/82.78/84.40 | 86.35/86.18/86.44 | 0 |
| Android Vulkan 8192/8/8 | B | 107.18/107.16/106.81 | 109.47/109.03/108.40 | 112.13/111.74/111.36 | 0 |
| Android Vulkan 8192/8/8 | C | 21.94/22.23/23.39 | 27.20/24.79/24.51 | 23.09/22.93/23.65 | 4129312 |
| Android Vulkan 8192/8/8 | C+F | 26.47/25.47/25.55 | 27.89/27.21/28.21 | 27.03/26.76/26.67 | 20646784 |
| Android Vulkan 8192/8/8 | C+H | 30.27/30.97/30.02 | 31.75/34.11/32.62 | 31.33/32.15/31.61 | 36475200 |

对三轮中位数取中位数，以下为耗时变化百分比，负值代表耗时下降。

| GPU 与规模 | B/A | C/A | C/B |
| --- | ---: | ---: | ---: |
| Android Vulkan 1024/1/0 | 82.1 | -34.4 | -64.0 |
| Android Vulkan 8192/8/0 | 48.3 | -84.7 | -89.7 |
| Android Vulkan 8192/8/8 | 32.4 | -72.5 | -79.3 |

| 后端与模式 | 计时覆盖 | CPU 段筛 / 排序 / 编码 / 提交 | GPU 选档 / 实例 / Count / Scan / Scatter | GPU Hi-Z 测试 / 预深度速度 / 主色 |
| --- | --- | --- | --- | --- |
| Android Vulkan A | 4/4 | —/—/766.2/478.3 | —/—/—/—/— | —/789.1/751.2 |
| Android Vulkan B | 4/4 | 194.3/831.8/753.1/5198.0 | —/—/—/—/— | —/827.8/758.6 |
| Android Vulkan C | 7/7 | —/—/877.4/2031.8 | 29.3/4387.2/—/—/— | —/1116.8/1505.4 |
| Android Vulkan C+F | 29/29 | —/—/2108.0/4765.1 | 17.9/—/253.6/2027.4/1990.0 | —/1018.2/1506.9 |
| Android Vulkan C+H | 74/74 | —/—/4070.0/6910.7 | 30.7/—/1053.8/1546.3/1696.8 | 234.2/870.6/1292.6 |

移动组普通 C 的中位数 22.23 ms，强制 Cluster 增加 3.32 ms，再开双阶段增加 4.72 ms。末帧三组 86,016 面，非空命令 1、4、4。C+F 主色索引逻辑写加读估计 2,064,384 B，未采到物理带宽。独立植被 ShadowMap 的 B/C 为 90.81/156.50 µs。

连续运动独立复测如下。C、C+F、C+H 的末帧分别修改 4,096、4,096、6,144 条记录，实际合写 2、8、12 次，选档和剔除上传量 1,849,824、4,131,360、8,931,360 B，另有 393,216 B 姿态常量各 1 次。

| GPU 与实例数 / Cell 数 / 移动间隔 | 模式 | 中位数 3 轮（ms） | P95 3 轮（ms） | 含排空均时 3 轮（ms） | 峰值剔除页（B） |
| --- | --- | --- | --- | --- | ---: |
| Android Vulkan 8192/8/8 | A | 79.54/81.11/80.28 | 82.91/83.23/84.74 | 85.33/86.39/86.14 | 0 |
| Android Vulkan 8192/8/8 | B | 104.10/104.03/103.03 | 109.28/105.71/104.93 | 109.06/108.35/107.94 | 0 |
| Android Vulkan 8192/8/8 | C | 23.59/22.43/21.26 | 25.15/25.70/24.52 | 24.22/23.76/22.35 | 4129312 |
| Android Vulkan 8192/8/8 | C+F | 28.51/27.57/26.93 | 30.79/33.99/29.05 | 29.51/28.75/27.93 | 20646784 |
| Android Vulkan 8192/8/8 | C+H | 33.93/32.85/33.54 | 35.55/35.08/35.24 | 35.23/34.26/34.67 | 36475200 |

对三轮中位数取中位数，以下为耗时变化百分比，负值代表耗时下降。

| GPU 与规模 | B/A | C/A | C/B |
| --- | ---: | ---: | ---: |
| Android Vulkan 8192/8/8 | 29.6 | -72.1 | -78.4 |

##### Intel Graphics 实例压力

| GPU 与实例数 / Cell 数 / 移动间隔 | 模式 | 中位数 3 轮（ms） | P95 3 轮（ms） | 含排空均时 3 轮（ms） | 峰值剔除页（B） |
| --- | --- | --- | --- | --- | ---: |
| Dx12 1024/1/0 | A | 2.31/2.36/2.35 | 2.68/2.90/2.48 | 2.35/2.42/2.35 | 0 |
| Dx12 1024/1/0 | B | 3.00/3.13/3.05 | 3.13/3.51/3.24 | 3.04/3.15/3.13 | 0 |
| Dx12 1024/1/0 | C | 0.72/0.69/0.67 | 1.17/1.12/0.95 | 0.84/0.80/0.76 | 590368 |
| Dx12 1024/1/0 | C+F | 0.78/0.80/0.77 | 0.92/0.92/0.94 | 0.84/0.86/0.83 | 2949856 |
| Dx12 1024/1/0 | C+H | 1.40/1.41/1.40 | 1.58/1.48/1.59 | 1.51/1.49/1.50 | 5211216 |
| Dx12 8192/8/0 | A | 15.71/15.87/15.80 | 16.69/16.62/17.01 | 15.89/15.85/15.92 | 0 |
| Dx12 8192/8/0 | B | 23.07/23.13/23.54 | 23.86/24.64/24.72 | 23.14/23.31/23.66 | 0 |
| Dx12 8192/8/0 | C | 1.68/1.64/1.60 | 2.32/2.23/2.32 | 1.79/1.77/1.78 | 4129312 |
| Dx12 8192/8/0 | C+F | 2.02/2.05/2.00 | 2.65/2.90/2.81 | 2.21/2.19/2.21 | 20646784 |
| Dx12 8192/8/0 | C+H | 3.07/3.10/3.17 | 4.18/4.35/4.04 | 3.39/3.48/3.41 | 36475200 |
| Dx12 8192/8/8 | A | 27.81/28.77/28.14 | 37.85/33.48/33.08 | 29.94/30.71/28.97 | 0 |
| Dx12 8192/8/8 | B | 33.96/33.86/34.19 | 37.17/41.26/37.94 | 35.73/35.40/36.08 | 0 |
| Dx12 8192/8/8 | C | 3.96/3.83/3.71 | 4.59/4.74/4.52 | 4.12/4.01/4.00 | 4129312 |
| Dx12 8192/8/8 | C+F | 5.08/5.02/5.27 | 5.54/6.07/5.79 | 5.29/5.30/5.42 | 20646784 |
| Dx12 8192/8/8 | C+H | 7.26/7.28/7.49 | 7.54/7.75/8.02 | 7.52/7.60/7.80 | 36475200 |
| Vulkan 1024/1/0 | A | 2.19/2.19/2.13 | 2.33/2.27/2.36 | 2.20/2.20/2.17 | 0 |
| Vulkan 1024/1/0 | B | 2.85/2.85/2.87 | 2.91/2.96/3.01 | 2.85/2.88/2.88 | 0 |
| Vulkan 1024/1/0 | C | 0.48/0.46/0.48 | 0.69/0.57/0.83 | 0.53/0.52/0.56 | 590368 |
| Vulkan 1024/1/0 | C+F | 0.51/0.53/0.53 | 0.78/0.94/0.58 | 0.55/0.58/0.56 | 2949856 |
| Vulkan 1024/1/0 | C+H | 0.81/0.81/0.79 | 0.88/0.87/1.04 | 0.87/0.86/0.86 | 5211216 |
| Vulkan 8192/8/0 | A | 15.60/15.29/15.67 | 16.24/15.79/16.64 | 15.60/15.36/15.73 | 0 |
| Vulkan 8192/8/0 | B | 23.00/23.13/22.72 | 24.80/25.23/24.17 | 23.14/23.48/22.88 | 0 |
| Vulkan 8192/8/0 | C | 1.49/1.49/1.46 | 2.09/1.91/1.94 | 1.55/1.55/1.58 | 4129312 |
| Vulkan 8192/8/0 | C+F | 1.16/1.15/1.15 | 1.92/1.75/1.75 | 1.29/1.30/1.29 | 20646784 |
| Vulkan 8192/8/0 | C+H | 1.80/1.86/1.83 | 2.75/2.79/2.72 | 2.02/2.01/2.01 | 36475200 |
| Vulkan 8192/8/8 | A | 22.05/22.20/22.88 | 23.59/24.69/24.54 | 22.48/22.61/22.93 | 0 |
| Vulkan 8192/8/8 | B | 28.67/28.25/28.27 | 32.19/30.74/30.47 | 29.15/28.57/28.76 | 0 |
| Vulkan 8192/8/8 | C | 3.70/3.79/3.72 | 3.98/4.96/4.16 | 3.87/3.98/3.86 | 4129312 |
| Vulkan 8192/8/8 | C+F | 4.31/4.30/4.30 | 4.50/5.88/4.64 | 4.42/4.56/4.44 | 20646784 |
| Vulkan 8192/8/8 | C+H | 5.58/5.46/5.46 | 6.70/5.83/6.22 | 5.85/5.63/5.74 | 36475200 |

对三轮中位数取中位数，以下为耗时变化百分比，负值代表耗时下降。

| GPU 与规模 | B/A | C/A | C/B |
| --- | ---: | ---: | ---: |
| Dx12 1024/1/0 | 29.6 | -70.9 | -77.5 |
| Dx12 8192/8/0 | 46.4 | -89.6 | -92.9 |
| Dx12 8192/8/8 | 20.7 | -86.4 | -88.7 |
| Vulkan 1024/1/0 | 30.3 | -78.2 | -83.3 |
| Vulkan 8192/8/0 | 47.4 | -90.5 | -93.5 |
| Vulkan 8192/8/8 | 27.4 | -83.2 | -86.8 |

| 后端与模式 | 计时覆盖 | CPU 段筛 / 排序 / 编码 / 提交 | GPU 选档 / 实例 / Count / Scan / Scatter | GPU Hi-Z 测试 / 预深度速度 / 主色 |
| --- | --- | --- | --- | --- |
| Dx12 A | 4/4 | —/—/366.9/1384.5 | —/—/—/—/— | —/128.0/128.0 |
| Dx12 B | 4/4 | 68.7/278.2/364.3/1315.9 | —/—/—/—/— | —/126.6/127.7 |
| Dx12 C | 7/7 | —/—/431.2/192.3 | 31.0/1141.4/—/—/— | —/222.7/128.1 |
| Dx12 C+F | 29/29 | —/—/1126.8/248.4 | 31.0/—/237.7/553.4/257.2 | —/231.8/332.1 |
| Dx12 C+H | 74/74 | —/—/2477.9/471.3 | 32.7/—/306.9/683.2/356.5 | 297.9/232.5/333.4 |
| Vulkan A | 4/4 | —/—/205.7/998.9 | —/—/—/—/— | —/121.7/124.4 |
| Vulkan B | 4/4 | 76.5/290.4/223.9/1037.0 | —/—/—/—/— | —/122.5/125.4 |
| Vulkan C | 7/7 | —/—/185.7/149.4 | 31.4/1061.7/—/—/— | —/208.3/126.8 |
| Vulkan C+F | 29/29 | —/—/466.1/238.7 | 31.1/—/203.6/294.3/165.0 | —/217.8/152.4 |
| Vulkan C+H | 74/74 | —/—/770.4/349.6 | 30.4/—/193.6/371.9/229.9 | 263.4/216.5/150.9 |

连续运动轨迹单独统计。

| GPU 与实例数 / Cell 数 / 移动间隔 | 模式 | 中位数 3 轮（ms） | P95 3 轮（ms） | 含排空均时 3 轮（ms） | 峰值剔除页（B） |
| --- | --- | --- | --- | --- | ---: |
| Dx12 8192/8/8 | A | 27.46/27.64/27.15 | 33.34/1039.20/32.29 | 28.52/93.58/28.41 | 0 |
| Dx12 8192/8/8 | B | 33.81/33.53/33.31 | 38.73/38.81/38.86 | 34.85/35.87/34.34 | 0 |
| Dx12 8192/8/8 | C | 4.33/4.36/4.33 | 4.92/4.64/4.78 | 4.57/4.50/4.48 | 4129312 |
| Dx12 8192/8/8 | C+F | 5.66/5.74/5.65 | 6.29/6.69/6.31 | 5.90/6.02/5.89 | 20646784 |
| Dx12 8192/8/8 | C+H | 8.61/8.65/8.65 | 9.57/9.17/9.10 | 9.00/9.01/8.97 | 36475200 |
| Vulkan 8192/8/8 | A | 22.29/22.39/22.60 | 25.01/23.02/24.62 | 22.57/22.54/22.82 | 0 |
| Vulkan 8192/8/8 | B | 28.61/28.46/29.18 | 38.24/38.20/30.51 | 29.39/29.93/29.43 | 0 |
| Vulkan 8192/8/8 | C | 4.04/4.12/4.06 | 5.07/4.85/4.57 | 4.25/4.35/4.26 | 4129312 |
| Vulkan 8192/8/8 | C+F | 5.01/4.96/4.83 | 6.16/5.75/5.13 | 5.23/5.10/4.96 | 20646784 |
| Vulkan 8192/8/8 | C+H | 6.75/6.90/6.69 | 7.60/8.56/7.15 | 7.05/7.17/6.91 | 36475200 |

对三轮中位数取中位数，以下为耗时变化百分比，负值代表耗时下降。

| GPU 与规模 | B/A | C/A | C/B |
| --- | ---: | ---: | ---: |
| Dx12 8192/8/8 | 22.1 | -84.2 | -87.1 |
| Vulkan 8192/8/8 | 27.8 | -81.9 | -85.8 |

##### Intel Graphics 实景

| 场景与后端 | 模式 | 主色已录 / 非空 / 面数 | 中位数 3 轮（ms） | P95 3 轮（ms） | 含排空均时 3 轮（ms） | 提取中位（ms） |
| --- | --- | --- | --- | --- | --- | ---: |
| college-office Dx12 | A | 148/148/1711371 | 58.70/56.44/55.58 | 61.22/58.92/56.94 | 59.12/56.84/56.11 | 0.253 |
| college-office Dx12 | B | 148/148/1711371 | 42.55/41.92/42.26 | 43.76/43.89/51.27 | 42.90/42.38/42.37 | 0.192 |
| college-office Dx12 | C | 169/132/1702471 | 49.91/49.90/49.95 | 50.85/50.88/50.86 | 50.27/50.36/50.30 | 0.202 |
| college-office Vulkan | A | 148/148/1711371 | 46.31/46.44/46.37 | 47.47/47.67/47.38 | 46.70/46.75/46.69 | 0.147 |
| college-office Vulkan | B | 148/148/1711371 | 45.46/45.35/45.08 | 47.19/46.62/46.43 | 45.94/45.60/45.57 | 0.184 |
| college-office Vulkan | C | 169/132/1702471 | 49.16/49.27/49.28 | 51.50/51.79/51.07 | 49.99/50.00/49.96 | 0.194 |
| after-the-rain Dx12 | A | 171/171/3186187 | 55.38/52.58/52.47 | 62.43/58.55/53.57 | 56.73/53.38/52.84 | 0.185 |
| after-the-rain Dx12 | B | 171/171/3186187 | 61.07/60.94/60.87 | 63.52/63.05/62.52 | 61.61/61.32/61.23 | 0.167 |
| after-the-rain Dx12 | C | 191/170/3009712 | 67.66/68.03/67.79 | 72.89/73.17/72.92 | 69.24/68.98/68.51 | 0.191 |
| after-the-rain Vulkan | A | 171/171/3186187 | 53.73/53.63/53.67 | 55.59/55.51/54.67 | 54.16/54.15/54.09 | 0.160 |
| after-the-rain Vulkan | B | 171/171/3186187 | 54.32/53.74/53.71 | 58.44/54.90/54.75 | 54.90/54.16/54.15 | 0.168 |
| after-the-rain Vulkan | C | 191/170/3009712 | 68.49/67.75/68.37 | 71.69/73.14/71.94 | 69.78/69.92/69.83 | 0.229 |

| 场景与后端 | B/A | C/A | C/B | C 活跃 / 退役 / 几何 / 剔除 / 图临时峰值（MiB） |
| --- | ---: | ---: | ---: | --- |
| college-office Dx12 | -25.1 | -11.6 | 18.1 | 1586.4/0.0/88.0/37.6/74.0 |
| college-office Vulkan | -2.2 | 6.2 | 8.6 | 1586.4/0.0/88.0/37.6/74.0 |
| after-the-rain Dx12 | 15.9 | 28.9 | 11.2 | 1146.2/0.0/396.2/41.3/51.8 |
| after-the-rain Vulkan | 0.1 | 27.4 | 27.2 | 1146.2/0.0/396.2/41.3/51.8 |

CPU 与 GPU 分段单位为 µs。

| 实景设备 | CPU 收集 / 初筛 / 段筛 / 排序 / 编码 / 提交 | GPU 实例 / Count / Scan / Scatter / 预深度与速度 / GBuffer | GPU Pass 覆盖 | Cluster 批 / 上传 B / 容量回退 |
| --- | --- | --- | --- | --- |
| college-office Dx12 A | 329/40/—/—/2179/157 | —/—/—/—/3997/6068 | 29/29 | 0/0/0 |
| college-office Dx12 B | 394/43/—/18/2326/183 | —/—/—/—/2698/4797 | 29/29 | 0/0/0 |
| college-office Dx12 C | 308/25/—/36/3829/365 | 31/1645/76/1022/3170/5892 | 55/55 | 262/0/0 |
| college-office Vulkan A | 290/40/—/—/1387/82 | —/—/—/—/2633/4606 | 29/29 | 0/0/0 |
| college-office Vulkan B | 321/40/—/19/1531/93 | —/—/—/—/2503/4486 | 29/29 | 0/0/0 |
| college-office Vulkan C | 269/24/—/37/2145/125 | 24/1519/56/903/2404/4512 | 55/55 | 262/0/0 |
| after-the-rain Dx12 A | 191/11/—/—/1087/112 | —/—/—/—/8146/10979 | 11/11 | 0/0/0 |
| after-the-rain Dx12 B | 263/11/—/9/1170/114 | —/—/—/—/11755/14318 | 11/11 | 0/0/0 |
| after-the-rain Dx12 C | 197/4/—/11/4609/394 | 19/6066/183/6921/8197/11595 | 79/79 | 236/0/0 |
| after-the-rain Vulkan A | 210/11/—/—/698/69 | —/—/—/—/7483/9961 | 11/11 | 0/0/0 |
| after-the-rain Vulkan B | 150/11/—/9/624/64 | —/—/—/—/7462/9731 | 11/11 | 0/0/0 |
| after-the-rain Vulkan C | 223/4/—/11/2559/171 | 19/5581/116/5439/8010/10335 | 79/79 | 236/0/0 |

##### RTX 5070 实例压力

| GPU 与实例数 / Cell 数 / 移动间隔 | 模式 | 中位数 3 轮（ms） | P95 3 轮（ms） | 含排空均时 3 轮（ms） | 峰值剔除页（B） |
| --- | --- | --- | --- | --- | ---: |
| Dx12 1024/1/0 | A | 2.38/2.50/2.55 | 2.81/2.88/2.94 | 2.45/2.52/2.57 | 0 |
| Dx12 1024/1/0 | B | 3.05/2.98/3.04 | 3.19/3.24/3.18 | 3.06/3.02/3.06 | 0 |
| Dx12 1024/1/0 | C | 0.66/0.62/0.65 | 0.72/0.72/0.81 | 0.67/0.65/0.67 | 590368 |
| Dx12 1024/1/0 | C+F | 0.68/0.69/0.68 | 0.72/0.90/0.75 | 0.69/0.73/0.70 | 2949856 |
| Dx12 1024/1/0 | C+H | 1.17/1.16/1.19 | 1.34/1.23/1.27 | 1.21/1.19/1.21 | 5211216 |
| Dx12 8192/8/0 | A | 15.86/15.73/15.49 | 17.02/17.09/16.32 | 15.86/15.79/15.60 | 0 |
| Dx12 8192/8/0 | B | 24.07/24.02/24.25 | 25.73/24.61/26.86 | 24.00/23.98/24.36 | 0 |
| Dx12 8192/8/0 | C | 0.73/0.72/0.71 | 1.00/0.92/0.91 | 0.85/0.82/0.81 | 4129312 |
| Dx12 8192/8/0 | C+F | 1.08/1.07/1.13 | 1.11/1.26/1.44 | 1.12/1.16/1.19 | 20646784 |
| Dx12 8192/8/0 | C+H | 2.06/2.19/1.96 | 2.46/2.64/2.15 | 2.19/2.28/2.03 | 36475200 |
| Dx12 8192/8/8 | A | 32.07/32.60/32.03 | 36.41/33.41/37.45 | 32.44/32.49/32.45 | 0 |
| Dx12 8192/8/8 | B | 38.66/38.94/38.75 | 42.02/44.77/43.83 | 39.05/39.06/39.03 | 0 |
| Dx12 8192/8/8 | C | 3.89/3.80/3.79 | 5.64/4.18/4.04 | 4.13/3.86/3.85 | 4129312 |
| Dx12 8192/8/8 | C+F | 4.79/4.78/4.58 | 6.71/5.80/4.85 | 4.95/4.88/4.60 | 20646784 |
| Dx12 8192/8/8 | C+H | 6.80/6.62/6.72 | 9.27/7.78/7.81 | 6.96/6.83/6.92 | 18237600 |
| Vulkan 1024/1/0 | A | 2.17/2.14/2.17 | 2.57/2.38/2.54 | 2.21/2.18/2.19 | 0 |
| Vulkan 1024/1/0 | B | 2.76/2.82/2.85 | 2.96/3.13/3.45 | 2.80/2.86/2.92 | 0 |
| Vulkan 1024/1/0 | C | 0.44/0.43/0.44 | 0.58/0.54/2.52 | 0.48/0.47/0.60 | 590368 |
| Vulkan 1024/1/0 | C+F | 0.48/0.47/0.48 | 5.27/0.52/0.59 | 0.80/0.49/0.50 | 2949856 |
| Vulkan 1024/1/0 | C+H | 0.79/0.80/0.78 | 0.85/0.92/1.11 | 0.83/0.83/0.84 | 5211216 |
| Vulkan 8192/8/0 | A | 15.70/15.74/15.60 | 16.22/16.81/16.07 | 15.57/15.81/15.50 | 0 |
| Vulkan 8192/8/0 | B | 23.05/23.12/23.42 | 23.85/25.05/25.26 | 22.91/23.34/23.47 | 0 |
| Vulkan 8192/8/0 | C | 0.70/0.72/0.65 | 0.82/0.84/0.84 | 0.78/0.78/0.75 | 4129312 |
| Vulkan 8192/8/0 | C+F | 0.96/0.97/0.93 | 1.16/1.20/1.00 | 1.04/1.04/0.99 | 20646784 |
| Vulkan 8192/8/0 | C+H | 1.82/1.74/1.82 | 1.94/1.90/2.02 | 1.88/1.85/1.92 | 36475200 |
| Vulkan 8192/8/8 | A | 19.81/19.52/19.73 | 23.81/20.43/21.77 | 20.07/19.63/19.93 | 0 |
| Vulkan 8192/8/8 | B | 26.24/26.08/25.83 | 27.47/27.47/27.63 | 26.24/26.17/25.99 | 0 |
| Vulkan 8192/8/8 | C | 3.97/3.78/3.63 | 4.83/4.42/4.28 | 4.13/3.86/3.76 | 4129312 |
| Vulkan 8192/8/8 | C+F | 4.36/4.52/4.34 | 4.70/5.18/4.80 | 4.42/4.61/4.39 | 20646784 |
| Vulkan 8192/8/8 | C+H | 6.15/5.97/6.11 | 64.92/6.83/6.68 | 10.02/6.12/6.24 | 36475200 |

对三轮中位数取中位数，以下为耗时变化百分比，负值代表耗时下降。

| GPU 与规模 | B/A | C/A | C/B |
| --- | ---: | ---: | ---: |
| Dx12 1024/1/0 | 22.0 | -74.1 | -78.8 |
| Dx12 8192/8/0 | 53.0 | -95.4 | -97.0 |
| Dx12 8192/8/8 | 20.8 | -88.2 | -90.2 |
| Vulkan 1024/1/0 | 30.3 | -79.6 | -84.3 |
| Vulkan 8192/8/0 | 47.2 | -95.6 | -97.0 |
| Vulkan 8192/8/8 | 32.2 | -80.8 | -85.5 |

| 后端与模式 | 计时覆盖 | CPU 段筛 / 排序 / 编码 / 提交 | GPU 选档 / 实例 / Count / Scan / Scatter | GPU Hi-Z 测试 / 预深度速度 / 主色 |
| --- | --- | --- | --- | --- |
| Dx12 A | 4/4 | —/—/302.3/153.2 | —/—/—/—/— | —/28.0/52.5 |
| Dx12 B | 4/4 | 77.7/282.7/325.7/166.6 | —/—/—/—/— | —/31.0/58.4 |
| Dx12 C | 7/7 | —/—/284.3/102.8 | 2.6/619.3/—/—/— | —/24.3/58.0 |
| Dx12 C+F | 29/29 | —/—/692.0/139.9 | 3.0/—/22.1/341.7/35.4 | —/8.8/9.3 |
| Dx12 C+H | 74/74 | —/—/1422.3/206.1 | 2.3/—/26.0/417.3/49.8 | 26.4/8.0/9.7 |
| Vulkan A | 4/4 | —/—/273.9/142.8 | —/—/—/—/— | —/24.4/58.0 |
| Vulkan B | 4/4 | 76.3/292.1/313.6/154.0 | —/—/—/—/— | —/24.4/58.1 |
| Vulkan C | 7/7 | —/—/216.4/75.2 | 1.4/2.0/—/—/— | —/24.6/58.1 |
| Vulkan C+F | 29/29 | —/—/587.4/90.2 | 1.4/—/7.6/7.5/28.9 | —/9.7/10.7 |
| Vulkan C+H | 74/74 | —/—/1459.1/163.7 | 1.4/—/11.3/11.1/41.6 | 11.3/9.7/10.8 |

连续运动轨迹单独统计。

| GPU 与实例数 / Cell 数 / 移动间隔 | 模式 | 中位数 3 轮（ms） | P95 3 轮（ms） | 含排空均时 3 轮（ms） | 峰值剔除页（B） |
| --- | --- | --- | --- | --- | ---: |
| Dx12 8192/8/8 | A | 32.63/32.46/32.24 | 35.81/38.60/35.84 | 32.78/33.06/32.80 | 0 |
| Dx12 8192/8/8 | B | 38.60/39.05/39.65 | 41.47/41.09/46.36 | 38.81/39.35/40.04 | 0 |
| Dx12 8192/8/8 | C | 4.08/4.20/4.12 | 6.08/4.83/4.98 | 4.26/4.32/4.26 | 4129312 |
| Dx12 8192/8/8 | C+F | 5.16/4.87/5.05 | 5.79/5.47/8.06 | 5.23/4.93/5.31 | 20646784 |
| Dx12 8192/8/8 | C+H | 7.50/7.13/7.23 | 78.74/7.44/16.47 | 12.21/7.19/7.93 | 36475200 |
| Vulkan 8192/8/8 | A | 20.19/19.92/19.55 | 22.20/20.67/20.17 | 20.36/19.93/19.63 | 0 |
| Vulkan 8192/8/8 | B | 25.74/25.96/25.77 | 26.74/27.33/28.53 | 25.78/26.03/26.09 | 0 |
| Vulkan 8192/8/8 | C | 4.20/4.16/3.92 | 6.64/4.76/6.11 | 4.44/4.26/4.22 | 4129312 |
| Vulkan 8192/8/8 | C+F | 5.21/5.46/5.18 | 5.63/5.89/7.57 | 5.27/5.48/5.41 | 20646784 |
| Vulkan 8192/8/8 | C+H | 6.90/7.32/6.90 | 7.53/9.91/7.43 | 6.95/7.53/6.91 | 18237600 |

对三轮中位数取中位数，以下为耗时变化百分比，负值代表耗时下降。

| GPU 与规模 | B/A | C/A | C/B |
| --- | ---: | ---: | ---: |
| Dx12 8192/8/8 | 20.3 | -87.3 | -89.5 |
| Vulkan 8192/8/8 | 29.4 | -79.1 | -83.8 |

##### RTX 5070 实景

| 场景与后端 | 模式 | 主色已录 / 非空 / 面数 | 中位数 3 轮（ms） | P95 3 轮（ms） | 含排空均时 3 轮（ms） | 提取中位（ms） |
| --- | --- | --- | --- | --- | --- | ---: |
| college-office Dx12 | A | 148/148/1711371 | 5.40/5.38/5.38 | 5.92/6.13/6.03 | 5.58/5.62/5.60 | 0.081 |
| college-office Dx12 | B | 148/148/1711371 | 6.13/6.00/5.97 | 6.51/6.57/6.66 | 6.26/6.20/6.16 | 0.095 |
| college-office Dx12 | C | 169/132/1702471 | 9.13/9.04/9.23 | 10.17/9.85/9.53 | 9.37/9.30/9.35 | 0.095 |
| college-office Vulkan | A | 148/148/1711371 | 4.59/4.56/4.50 | 5.62/4.83/4.93 | 4.85/4.71/4.65 | 0.077 |
| college-office Vulkan | B | 148/148/1711371 | 4.66/4.65/4.52 | 5.13/5.26/4.71 | 4.84/4.87/4.67 | 0.079 |
| college-office Vulkan | C | 169/132/1702471 | 8.11/8.08/8.55 | 8.75/8.92/9.07 | 8.33/8.31/8.71 | 0.092 |
| after-the-rain Dx12 | A | 171/171/3186187 | 4.31/4.39/4.40 | 4.93/4.58/4.69 | 4.47/4.46/4.46 | 0.072 |
| after-the-rain Dx12 | B | 171/171/3186187 | 4.39/4.40/4.38 | 4.89/4.56/4.59 | 4.46/4.44/4.45 | 0.073 |
| after-the-rain Dx12 | C | 191/170/3009712 | 11.86/11.93/11.89 | 12.56/12.55/12.56 | 12.20/12.20/12.19 | 0.085 |
| after-the-rain Vulkan | A | 171/171/3186187 | 4.49/4.43/4.50 | 4.82/4.78/4.78 | 4.63/4.63/4.63 | 0.072 |
| after-the-rain Vulkan | B | 171/171/3186187 | 4.49/4.53/4.49 | 4.98/4.77/4.85 | 4.63/4.64/4.62 | 0.076 |
| after-the-rain Vulkan | C | 191/170/3009712 | 12.00/12.03/11.97 | 12.75/12.99/12.62 | 12.25/12.26/12.24 | 0.102 |

| 场景与后端 | B/A | C/A | C/B | C 活跃 / 退役 / 几何 / 剔除 / 图临时峰值（MiB） |
| --- | ---: | ---: | ---: | --- |
| college-office Dx12 | 11.5 | 69.6 | 52.1 | 1586.4/0.0/88.0/37.6/74.0 |
| college-office Vulkan | 1.9 | 77.9 | 74.6 | 1586.4/0.0/88.0/37.6/74.0 |
| after-the-rain Dx12 | 0.0 | 170.9 | 170.8 | 1146.2/0.0/396.2/41.3/51.8 |
| after-the-rain Vulkan | 0.1 | 167.4 | 167.2 | 1146.2/0.0/396.2/41.3/51.8 |

CPU 与 GPU 分段单位为 µs。

| 实景设备 | CPU 收集 / 初筛 / 段筛 / 排序 / 编码 / 提交 | GPU 实例 / Count / Scan / Scatter / 预深度与速度 / GBuffer | GPU Pass 覆盖 | Cluster 批 / 上传 B / 容量回退 |
| --- | --- | --- | --- | --- |
| college-office Dx12 A | 192/27/—/—/1606/152 | —/—/—/—/144/273 | 29/29 | 0/0/0 |
| college-office Dx12 B | 221/34/—/14/1830/191 | —/—/—/—/144/274 | 29/29 | 0/0/0 |
| college-office Dx12 C | 193/20/—/27/2670/302 | 12/636/22/415/152/287 | 55/55 | 262/0/0 |
| college-office Vulkan A | 182/29/—/—/1008/117 | —/—/—/—/145/281 | 29/29 | 0/0/0 |
| college-office Vulkan B | 177/30/—/9/1047/123 | —/—/—/—/144/281 | 29/29 | 0/0/0 |
| college-office Vulkan C | 214/18/—/28/2326/347 | 1/7/7/43/146/280 | 55/55 | 262/0/0 |
| after-the-rain Dx12 A | 86/10/—/—/736/93 | —/—/—/—/523/810 | 11/11 | 0/0/0 |
| after-the-rain Dx12 B | 87/10/—/6/761/95 | —/—/—/—/523/808 | 11/11 | 0/0/0 |
| after-the-rain Dx12 C | 93/2/—/8/2882/245 | 6/2462/63/4850/534/782 | 79/79 | 236/0/0 |
| after-the-rain Vulkan A | 84/9/—/—/471/60 | —/—/—/—/513/821 | 11/11 | 0/0/0 |
| after-the-rain Vulkan B | 82/9/—/4/471/59 | —/—/—/—/513/822 | 11/11 | 0/0/0 |
| after-the-rain Vulkan C | 127/3/—/10/2863/184 | 1/20/20/21/496/783 | 79/79 | 236/0/0 |

##### 最终复测判定

两张卡、两种后端、两幅实景在同一配置分别执行，共八组，均通过。第 12 帧 A/B、A/C 每通道最大差为 0。每组九对冻结输入（A/A、A/B、B/B、A/I、I/I、A/C、C/C、A/H、H/H），合计 72 对，主色与基础色超差像素均为 0，主深度无不同位。160 个单通道热重放检查均无超差。原始 Intel Vulkan 物理 Equal 的失败控制组见 Task 9。本次没有把该设备兼容处理扩大到其它 Vulkan 硬件。

两场景 C 的主色非空的间接绘制分别为 120、147 次，另有直绘 12、23 次。计时 Pass 从 A 的 29、11 到 C 的 55、79，新增计算为 8×3+2、22×3+2，取代旧 C 的 160×3+45、156×3+38。主色中实例数或索引数为零的间接命令分别 37、21，容量回退均为 0。Intel 上 College 的 RHI 编码在 DX12、Vulkan 分别从旧 C 的 32.015、16.520 ms 到 3.829、2.145 ms。Rain 同指标从 37.053、23.896 到 4.609、2.559 ms。

- **百万三角形。** 相对 Task 8 的 Intel 旧 C，College 的两后端 P50 从 55.60、52.24 到 49.91、49.27 ms，Rain 从 88.78、87.33 到 67.79、68.37 ms。与本次 A 相比，C 仅在 Intel DX12 College 的三轮 P50 低于 A，本轮中位降 11.6%。前次该组合回退，不能外推为稳定提升。其余七组 C 均慢于 A，全部八组 C 均慢于 B。RTX 的 Rain 两后端和 College Vulkan 的 A/B 在轮间波动内，不能确认 B 提升。
- **剩余成本。** 同一张卡上 Rain 的几何量虽有下降，主色仅少 1 条非空命令。Intel DX12、Vulkan 的 Count 和 Scatter 分别计得 6.066/6.921、5.581/5.439 ms。RTX DX12 同两段为 2.462/4.850 ms，Vulkan 只有 0.020/0.021 ms。计时区间会重叠，不能把这两个数直接当作端到端差额。部分可见的重排几何须查存活表、按源三角形顺序分配输出，再写临时 IB，完整可见时才跳过顺序扫描。低复用时仍有额外计算及提交成本。
- **实例压力。** 8,192 个对象，每帧移动 1,024 个。旧 C 与本次 C 的 P50/P95（ms）在 Intel DX12 为 53.50/608.57 → 3.83/4.59，在 Intel Vulkan 为 46.35/57.39 → 3.72/4.16，在 PA2373 为 158.77/163.56 → 22.23/24.79。静态组 C 在同三个组合的 P50 从 0.81、0.70、8.30 到 1.64、1.49、9.49，较旧 C 回退。两种运动和静态三组，所有设备本次 C 均明显快于 A、B。RTX DX12 连续移动 C 的三轮 P95 为 6.08、4.83、4.98 ms，强制 Cluster 加 Hi-Z 仍有 78.74、7.44、16.47 ms 的波动。
- **投影。** 独立植被在近处站点的 ShadowMap，B/C 中位值（µs）依次为 Intel DX12 37.60/37.94、Vulkan 28.57/24.35，RTX DX12 4.37/3.57、Vulkan 5.23/2.67。Intel DX12 C 计时 7 帧，其余均 8 帧。
- **回归。** 最终工作区复跑 1,337 通过、0 失败、39 忽略。运行时定向 282 通过、1 忽略。上述 6 条编译检查均通过。单独的 TypeScript、三个浏览器深度及局部阴影测试与完整 Web 播放器结果见上文。末次帧槽修复仅作用于原生 GPU，Web 在修复前实际运行，修复后复查 Wasm 编译。各组覆盖有重叠，未相加为测试总数。

#### 批准稿逐项复核与重放入口

在本工作树根执行，按 Task 8 和 Task 12 指定的 `build/verification/gpu-driven-render-v1` 隔离 TEMP、TMP、样例与工程副本。先跑 G 生成离屏库，再跑 R 与 M。M 编译时会嵌入同树 `Vulkan/driven.library`。W 的 `FALX_TEST_VERIFICATION_DIR`、`FALX_TEST_EXAMPLES_DIR` 分别指向验证目录、其中的 examples。G、R 分别按设备全名指定 `FALX_VERIFY_ADAPTER`。R 每次指定一个 `FALX_VERIFY_PROJECT` 和 `FALX_VERIFY_BACKEND`，打开 `FALX_VERIFY_TRACE=1`，不启用 SMOKE。G 的压力组设置 `FALX_VERIFY_SWEEP=1`，连续运动另加 `FALX_VERIFY_UNIQUE_POSES=1`。G 开启压力时与 R 同样使用正常队列和退休槽，图像、命令和 Profiler 的读回单列。

| 代号 | 命令 |
| --- | --- |
| W | `cargo test --release --locked --workspace --jobs 4 --no-fail-fast` |
| F | `cargo test --release --locked -p falx-build --lib -- hybrid_ fbx_axes_unit_scale --nocapture` |
| S | `cargo test --release --locked -p falx-runtime --lib -- render:: scene::instanced lod_cut` |
| G | `cargo test --release --locked -p falx-shader-build --features city-gpu --test driven_scene --test indirect_gpu --test local_shadow_cache -- --include-ignored --nocapture --test-threads=1` |
| R | `cargo test --release --locked -p falx-cli --features driven-verify,scene-gpu --bin falx-cli -- driven_verify::project --ignored --nocapture --test-threads=1` |
| M | `cargo build --release --locked -p falx-android --example driven_probe --features profiler --target aarch64-linux-android`，按 Task 8 配置 NDK 并用 adb 在唯一空目录执行程序 |
| E | 按 Task 11 导出解包 small-scene 后设置 `FALX_VERIFY_WEB=1`，执行 `node --test engine/tools/driven-web.test.mjs` |

| 项 | 复核点 | 实际覆盖与限制 |
| --- | --- | --- |
| 1 | F、W，`hybrid_cache` | GLB、FBX 的导入、重导、失效、三端 Cook、开关与共享。按工具数据和编码字节验收，未做人眼预览或逐项实测物理显存。 |
| 2 | S、G、M，`verify_streamed_members` | 首载只有中档、异步到达、单面正负尺度、两种组件、跨 Cell 增删显隐和代际复用，十帧主影与全绘核对。静止快照及不可信界见 S。 |
| 3 | G、M，`verify_bvh` | 相同边缘样本关闭细筛、逐叶、BVH，主色及主影深度一致。48/24/24 面，访问 7→5，跳过 2，叶测 4→2。 |
| 4 | R、S、G、M | 巡游测 CPU 的 HLOD 交接。四 Cell 植被、最大距离及跨段约束由独立 B/C 对照。60 米永久缺 1 选 2，临时等待保留 0，无历史或旧档失效选 2，空集隐藏，到达选 1。 |
| 5 | G、M，`DRIVEN_AUTO_TRANSFER`、`DRIVEN_RESET` | 105 米双向交接保持旧 1 或 2，丢历史选 2，镜面、透镜、材质变化和非距离屏占比单独核验。 |
| 6 | G、M，`verify_splits`、`check_driven_pages` | 单改光源、纹理、cutoff、停投、删除和同集合跨档。七页逐位对照在 Windows Vulkan 两张卡执行，未把保守全绘当成增量绘制。 |
| 7 | G、M、W | Forward、Deferred，孔洞帧各补 12 面，速度、深度、阴影对照无差。主色另测遮挡移开与历史失效。透明、蒙皮、变形用已有运行时与渲染图回归，镜面另有实景。 |
| 8 | G、M、S | CPU 直接列表为空时跨几何执行一条非空的间接命令。换纹理和灯图分别拆为两批。模板参考值由相同绑定的原生间接半区测试、状态键和 Deferred 命令检查共同验证，未引入可逐物体覆盖模板的材质接口。 |
| 9 | G、M | 72/3 与 108/2 两种边界分别触发索引和引用不足，前段保留 72 索引，后段单独回退一次，像素一致。 |
| 10 | G、M、E | 原生三组合验证实际间接参数、零可见、跨 Mesh、超 65,536 拆页。Web 运行完整场景的兼容直绘。 |
| 11 | R、G、M | 原实景固定镜头、画质、原后处理设置。A 的 171 万、319 万为剔除后主视图一次 GBuffer 提交量，独立对象压力另报。 |
| 12 | R、G、M | 见帧槽修复后的各轮帧时、按设备分段、变化上传与内存计数。物理带宽和驱动实际物理显存峰值不可得。帧时随负载变化，实景未实现普遍提速。 |

#### 复核边界

本轮起点为 `045351faef128bf4d31208844c270fbe83431f3b`，与主线的公共基点为 `0da9e0d`。批准稿按 LF 规范化后的 SHA-256 仍为 `4C660A2F881A0679298A0BD6BCB25FB22EAC4BE89DA66FC1DC1458592D8569CA`。上述最终结果对应 `a17f933`，覆盖 Task 8 旧版的像素失败项。本次没有测合并新主线之后的性能。

复核时 `origin/main` 为 `1f9c68e`，公共基点之后另有 8 个主线提交。只读三方比较在 Android 和 Windows 启动器显示重叠修改，主工作树也有独立修改。保留 `gpu-driven-render-v1` 的提交与工作树供独立复核，不改主工作树或重写已发布的提交。
