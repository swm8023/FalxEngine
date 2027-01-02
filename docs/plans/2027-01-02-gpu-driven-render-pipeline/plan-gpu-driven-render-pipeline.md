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
- [ ] **Step 2:** 按原有 1,024、8,192、1/8 移动以及两个实景核验提交、上传、可见覆盖和逐段耗时。以同一命令 `FALX_VERIFY_SWEEP=1` 重跑 `driven_scene`，用图像和跨档验证约束增量复用。 在独显上核对稀疏姿态更新产生的候选上传调用数与字节数。使用移动 1,024 个实例出视锥的固定轨迹复核两个帧槽。 另用 `FALX_VERIFY_UNIQUE_POSES=1` 补测每帧均改变剔除页的 1/8 移动，避免两位置交替恰好对应帧槽。
- [ ] **Step 3:** 按单元验证后 checkpoint，单列收益、退化和轮间波动。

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
- Modify: `docs/wiki/engine/gpu-driven-rendering.md`、`docs/wiki/engine/profiler.md`、`docs/plans/2027-01-02-gpu-driven-render-pipeline/plan-gpu-driven-render-pipeline.md`、`engine/runtime/rhi/wgpu/wgpu_device.rs`
- Verify: `docs/scope/2027-01-02-gpu-driven-render-pipeline.md`

**Acceptance:** 对照批准稿 12 项，保留失败、部分通过和实测范围。比较同一设备、质量、视角、预热和重复轮次下的 P50、P95、计数和上传。

- [ ] **Step 1:** 复跑 Task 8 所列工作区、三端原生验证、实景、Wasm 及受影响的目标检查。禁止跨基线混算 A/B/C。 通过 `FALX_VERIFY_ADAPTER` 在 Windows 离屏验证中指定适配器全名，找不到或不满足要求则报错。保留默认卡 Intel 与 RTX 5070 的独立实测。
- [ ] **Step 2:** 同步已验证行为，运行 plan 与 wiki 校验和差异检查，按单元 checkpoint。
- [ ] **Step 3:** 核对已推送基点、远端和主工作树隔离状态。按实际验收结果执行 finalize，保留未合入分支，禁止强推、重置或处理其他工作树。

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
