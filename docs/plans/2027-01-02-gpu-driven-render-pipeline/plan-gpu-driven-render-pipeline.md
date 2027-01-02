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

#### 独立实例压力（同步前 3b64367）

Windows 为 Intel(R) Graphics，驱动 32.0.101.8724。Android 为 PA2373、API 34、Mali-G710 MC10，未采到 GPU 驱动版本。两台设备均获授 8 个阶段存储绑定、128 MiB 绑定上限。以 `FALX_VERIFY_SWEEP=1` 串行运行 `driven_scene`，Android 运行 Release 版 `driven_probe`。固定 320×180 正交镜头，无灯，12 面立方体，含一对同几何异材质距离档。A 用预先求得的同档快照。每个组合预热 16 帧、3 轮各 16 帧，轮末排空。帧样本从准备本帧变换到 `PbrRenderer::draw` 提交，含等待可用帧槽，不含游戏世界更新。P95 按最近秩在 16 帧中为最大值。Windows 有并行开发活动，极端峰值保留，不能认定来自单个渲染阶段。

移动间隔 0 表示全静态，8 表示每 8 个实例沿 Z 移动 1 个。C 为单叶同几何组自动走完整实例，C+F 强制细筛，C+H 再开启 Hi-Z。1,024 / 8,192 例的主色分别为 12,288 / 86,016 面，B/C 与 A 的图像通道差均不超过 1。C 的静态 8 Cell 拒绝 1 个 Cell，命中 7 个段，复用帧槽时可见性与选档输入仅上传 32 B。此处上传量不含普通对象缓冲、纹理和全局参数。

| GPU 与实例数 / Cell 数 / 移动间隔 | 模式 | 中位数 3 轮（ms） | P95 3 轮（ms） | 含排空均时 3 轮（ms） | 峰值剔除页（B） |
| --- | --- | --- | --- | --- | ---: |
| Dx12 1024/1/0 | A | 2.25/2.16/2.15 | 2.35/2.51/2.40 | 2.30/2.25/2.22 | 0 |
| Dx12 1024/1/0 | B | 2.93/3.02/3.04 | 3.13/3.25/3.26 | 3.02/3.09/3.14 | 0 |
| Dx12 1024/1/0 | C | 0.56/0.55/0.55 | 0.87/0.59/0.66 | 0.62/0.59/0.59 | 590368 |
| Dx12 8192/8/0 | A | 16.44/16.68/17.01 | 17.52/17.70/18.13 | 16.51/16.77/17.15 | 0 |
| Dx12 8192/8/0 | B | 25.16/24.71/24.44 | 33.66/25.60/24.98 | 25.58/24.75/24.46 | 0 |
| Dx12 8192/8/0 | C | 0.83/0.77/0.72 | 1.24/1.21/1.28 | 0.90/0.85/0.83 | 4129312 |
| Dx12 8192/8/0 | C+F | 1.91/1.92/1.96 | 2.85/2.66/2.72 | 2.12/2.10/2.10 | 20647424 |
| Dx12 8192/8/0 | C+H | 56.23/55.70/55.65 | 58.26/490.08/59.26 | 56.46/83.16/86.82 | 36476160 |
| Dx12 8192/8/8 | A | 29.26/29.51/29.77 | 35.97/35.91/35.31 | 30.16/30.48/30.88 | 0 |
| Dx12 8192/8/8 | B | 36.87/36.68/36.71 | 45.88/43.39/43.78 | 38.14/37.60/37.92 | 0 |
| Dx12 8192/8/8 | C | 51.70/52.28/51.85 | 56.24/56.29/55.73 | 52.23/52.95/52.48 | 4129312 |
| Vulkan 1024/1/0 | A | 2.02/2.02/2.00 | 2.29/2.30/2.27 | 2.08/2.07/2.04 | 0 |
| Vulkan 1024/1/0 | B | 2.68/2.77/2.84 | 2.84/3.02/3.46 | 2.72/2.81/2.90 | 0 |
| Vulkan 1024/1/0 | C | 0.32/0.34/0.32 | 0.39/0.51/0.41 | 0.36/0.37/0.36 | 590368 |
| Vulkan 8192/8/0 | A | 14.96/14.98/14.83 | 15.44/16.11/15.59 | 14.93/15.26/14.95 | 0 |
| Vulkan 8192/8/0 | B | 23.65/24.27/24.09 | 24.81/24.92/25.02 | 23.82/24.19/23.99 | 0 |
| Vulkan 8192/8/0 | C | 0.48/0.47/0.48 | 1.01/0.99/1.01 | 0.55/0.55/0.57 | 4129312 |
| Vulkan 8192/8/0 | C+F | 1.13/1.11/1.12 | 1.74/1.75/1.80 | 1.21/1.22/1.23 | 20647424 |
| Vulkan 8192/8/0 | C+H | 52.62/52.95/52.92 | 517.55/513.54/494.96 | 82.04/81.63/80.88 | 36476160 |
| Vulkan 8192/8/8 | A | 22.42/22.32/22.10 | 23.45/23.55/22.57 | 22.46/22.57/22.27 | 0 |
| Vulkan 8192/8/8 | B | 29.45/29.70/30.89 | 30.07/30.90/31.88 | 29.53/30.02/30.76 | 0 |
| Vulkan 8192/8/8 | C | 58.55/45.59/45.39 | 72.74/58.09/46.95 | 60.37/46.52/45.48 | 4129312 |
| Android Vulkan 1024/1/0 | A | 5.83/7.58/5.71 | 9.70/8.34/8.00 | 7.04/7.22/6.48 | 0 |
| Android Vulkan 1024/1/0 | B | 9.15/11.29/10.89 | 13.30/17.00/16.46 | 10.31/11.73/11.34 | 0 |
| Android Vulkan 1024/1/0 | C | 3.47/3.59/3.45 | 5.35/4.74/4.31 | 3.76/3.80/3.64 | 590368 |
| Android Vulkan 8192/8/0 | A | 61.48/60.31/60.83 | 63.81/62.15/61.89 | 61.84/60.97/61.12 | 0 |
| Android Vulkan 8192/8/0 | B | 93.06/92.26/92.14 | 94.36/94.83/93.79 | 92.32/92.19/92.28 | 0 |
| Android Vulkan 8192/8/0 | C | 8.01/7.44/7.65 | 9.05/8.81/8.02 | 8.20/8.02/7.89 | 4129312 |
| Android Vulkan 8192/8/0 | C+F | 11.69/11.49/11.05 | 12.78/14.45/12.39 | 12.23/12.36/11.96 | 20647424 |
| Android Vulkan 8192/8/0 | C+H | 164.24/164.19/164.17 | 173.29/165.00/166.39 | 165.70/165.04/165.03 | 36476160 |
| Android Vulkan 8192/8/8 | A | 80.75/80.65/79.75 | 82.64/82.34/85.19 | 85.94/85.74/85.77 | 0 |
| Android Vulkan 8192/8/8 | B | 106.64/106.55/106.35 | 108.42/109.55/107.34 | 111.01/111.38/110.75 | 0 |
| Android Vulkan 8192/8/8 | C | 158.44/157.11/157.82 | 390.76/161.38/162.51 | 190.32/161.80/161.39 | 4129312 |

对三轮中位数取中位数，以下为耗时变化百分比，负值代表耗时下降。

| GPU 与规模 | B/A | C/A | C/B |
| --- | ---: | ---: | ---: |
| Dx12 1024/1/0 | 40.3 | -74.6 | -81.9 |
| Dx12 8192/8/0 | 48.1 | -95.4 | -96.9 |
| Dx12 8192/8/8 | 24.4 | 75.7 | 41.2 |
| Vulkan 1024/1/0 | 37.2 | -84.0 | -88.3 |
| Vulkan 8192/8/0 | 61.0 | -96.8 | -98.0 |
| Vulkan 8192/8/8 | 33.1 | 104.3 | 53.5 |
| Android Vulkan 1024/1/0 | 87.0 | -40.5 | -68.2 |
| Android Vulkan 8192/8/0 | 51.7 | -87.4 | -91.7 |
| Android Vulkan 8192/8/8 | 32.1 | 95.7 | 48.1 |

静止样本 C 明显提升，B 和移动 1/8 的 C 均慢于 A。8,192 个静态实例 Android C / C+F / C+H 分别为 7.65 / 11.49 / 164.19 ms。临时输出分配上界 0 / 4,587,520 / 6,881,280 B 每帧，没有采到外部内存总线流量。

原生路径和压力单元。Windows 默认及 `--features pc-vulkan,profiler` 的 `falx-native`、Web Wasm、Android ARM64 和 `cargo check --release --locked --workspace --tests` 均通过。Android 先用默认构建验证，再由同源 probe 开启 `--features profiler`，通过新建的临时 ADB shell 目录执行，无 APK 写入。Windows 的 `driven_scene` 与 `system_contracts` 分别通过 2 / 7 项。补充 8 帧独立采样，以下以微秒表示按同名标记逐帧合计后的中位数，Hi-Z 列为各子项中位数之和。破折号表示无对应标记，整段复用会跳过部分 CPU 工作。此处无投影光源。

| 后端与模式 | Pass 覆盖 | CPU 段筛 / 排序 / 编码 / 提交 | GPU 选档 / 实例 / Count / Scan / Scatter | GPU Hi-Z / 预深度速度 / 主色 |
| --- | --- | --- | --- | --- |
| Dx12 A | 4/4 | —/—/383.7/264.6 | —/—/—/—/— | —/161.0/131.0 |
| Dx12 B | 4/4 | 86.5/227.6/383.4/199.9 | —/—/—/—/— | —/160.7/129.6 |
| Dx12 C | 7/7 | —/—/307.4/94.6 | 23.0/80.1/—/—/— | —/127.4/131.3 |
| Dx12 C+F | 29/29 | —/—/1049.3/142.5 | 15.5/—/154.0/441.2/251.8 | —/166.2/328.6 |
| Dx12 C+H | 74/74 | 220.2/881.1/3026.9/569.3 | 30.6/—/316.7/566.8/364.4 | 432.1/190.3/334.2 |
| Vulkan A | 4/4 | —/—/222.8/156.4 | —/—/—/—/— | —/154.6/124.8 |
| Vulkan B | 4/4 | 86.5/210.7/228.8/178.2 | —/—/—/—/— | —/166.4/126.8 |
| Vulkan C | 7/7 | —/—/125.2/40.5 | 13.9/54.5/—/—/— | —/101.1/115.7 |
| Vulkan C+F | 29/29 | —/—/320.5/55.0 | 14.2/—/142.8/239.4/163.7 | —/100.9/144.6 |
| Vulkan C+H | 74/74 | 202.0/861.7/1044.0/495.4 | 31.1/—/200.1/314.5/228.5 | 354.7/153.7/150.4 |
| Android Vulkan A | 4/4 | —/—/756.6/2424.0 | —/—/—/—/— | —/1481.5/1496.2 |
| Android Vulkan B | 4/4 | 203.2/807.6/754.9/1804.8 | —/—/—/—/— | —/1522.0/1569.4 |
| Android Vulkan C | 7/7 | —/—/436.0/387.1 | 9.2/344.0/—/—/— | —/645.7/956.5 |
| Android Vulkan C+F | 29/29 | —/—/1259.9/735.8 | 8.7/—/128.5/929.2/1271.0 | —/791.4/1088.9 |
| Android Vulkan C+H | 74/74 | 381.5/3455.9/4477.0/8141.7 | 42.8/—/1064.8/1426.5/1821.8 | 409.3/1402.2/1343.3 |

投影专项使用 1,024 株四 Cell 植被，256×256 阴影设置。多档投影者整图保守重绘。每组为 ShadowMap 的 8 帧 GPU 中位耗时（μs）和非零标记帧数，未计入额外的 Compute。Dx12 Cpu 37.8（8/8）、Dx12 Gpu 36.0（7/8）、Vulkan Cpu 30.1（8/8）、Vulkan Gpu 22.8（8/8）、Android Vulkan Cpu 80.3（8/8）、Android Vulkan Gpu 154.8（8/8）。

#### 实景主视图与计时（同步前 3b64367）

对隔离副本执行 `driven_verify::project`，`FALX_VERIFY_PROJECT` 与 `FALX_VERIFY_BACKEND` 选择单一场景和后端，每种组合启动独立进程。固定地图初始相机、1280×720、Deferred、原光照、关闭时序后处理，使用同一份 Cook 数据和 Shader 库。College Office 相机位置约为 (-4.016, 1.594, 2.870)，After the Rain 为 (-0.88, 1.28, 4.62)。每路径独立建世界，预热 12 帧，3 轮各 32 帧，每轮末排空。测量从 `Application::frame` 到本帧提交，含在途等待。P50 和 P95 按最近秩取第 16、31 个样本。百分比按各轮 P50 的中位数比较。内存来自引擎统计，各列独立取峰值，几何与资产重叠，不相加。

| 场景与后端 | 模式 | 主色已录 / 非空 / 面数 | 中位数 3 轮（ms） | P95 3 轮（ms） | 含排空均时 3 轮（ms） | 提取中位（ms） |
| --- | --- | --- | --- | --- | --- | ---: |
| college-office Vulkan | A | 159/159/1711371 | 58.93/58.96/58.89 | 59.84/59.96/60.00 | 59.25/59.22/59.23 | 0.222 |
| college-office Vulkan | B | 144/144/1711371 | 59.01/59.35/59.01 | 59.70/60.26/59.89 | 59.28/59.60/59.33 | 0.220 |
| college-office Vulkan | C | 289/125/1702471 | 66.77/67.12/66.78 | 71.41/70.50/71.40 | 67.99/68.32/68.16 | 0.263 |
| college-office Dx12 | A | 159/159/1711371 | 51.69/49.91/49.41 | 55.37/53.70/53.55 | 52.36/50.55/49.92 | 0.272 |
| college-office Dx12 | B | 144/144/1711371 | 51.00/50.11/49.92 | 52.75/51.77/51.22 | 51.47/50.49/50.17 | 0.276 |
| college-office Dx12 | C | 289/125/1702471 | 74.48/74.19/74.53 | 79.12/78.07/78.13 | 76.72/75.97/76.38 | 0.266 |
| after-the-rain Vulkan | A | 171/171/3186187 | 95.30/95.41/95.22 | 96.63/98.26/95.94 | 95.67/95.90/95.35 | 0.254 |
| after-the-rain Vulkan | B | 171/171/3186187 | 54.98/55.20/55.02 | 58.06/56.61/57.20 | 55.70/55.53/55.60 | 0.261 |
| after-the-rain Vulkan | C | 316/167/3009712 | 73.09/69.39/69.82 | 83.50/76.03/76.70 | 75.22/71.27/71.64 | 0.279 |
| after-the-rain Dx12 | A | 171/171/3186187 | 56.16/53.02/52.97 | 63.53/59.84/54.35 | 57.17/53.87/53.28 | 0.302 |
| after-the-rain Dx12 | B | 171/171/3186187 | 57.36/55.32/54.42 | 64.29/63.49/56.07 | 58.29/56.83/54.87 | 0.300 |
| after-the-rain Dx12 | C | 316/167/3009712 | 77.96/78.12/77.71 | 86.61/86.89/82.52 | 82.64/79.99/79.58 | 0.234 |

| 场景与后端 | B/A | C/A | C/B | C 活跃 / 退役 / 几何 / 剔除 / 图临时峰值（MiB） |
| --- | ---: | ---: | ---: | --- |
| college-office Vulkan | 0.1 | 13.3 | 13.2 | 1586.4/0.0/85.0/37.8/74.0 |
| college-office Dx12 | 0.4 | 49.2 | 48.6 | 1586.4/0.0/85.0/37.8/74.0 |
| after-the-rain Vulkan | -42.3 | -26.7 | 26.9 | 1146.2/0.0/403.1/41.3/51.8 |
| after-the-rain Dx12 | 4.4 | 47.0 | 40.9 | 1146.2/0.0/403.1/41.3/51.8 |

下表按实景 8 帧中的第 4 个升序样本报告标记时间（μs）。相同标记在同一帧合计，包含额外视图。面积和 Draw 对照只计主色。空白标记用破折号表示。上传单列可见性和选档输入。图像差异按 RGBA8 任一通道绝对差超过 1 统计，独立重建列计通道，冻结列计像素。

| 实景设备 | CPU 收集 / 初筛 / 段筛 / 排序 / 编码 / 提交 | GPU 实例 / Count / Scan / Scatter / 预深度与速度 / GBuffer | GPU Pass 覆盖 | Cluster 批 / 上传 B / 容量回退 |
| --- | --- | --- | --- | --- |
| college-office Vulkan A | 417/55/—/—/2019/133 | —/—/—/—/4124/5969 | 29/29 | 0/0/0 |
| college-office Vulkan B | 362/48/—/22/1761/117 | —/—/—/—/4095/5866 | 29/29 | 0/0/0 |
| college-office Vulkan C | 339/35/—/49/15731/734 | 208/3308/880/1558/3513/5537 | 554/554 | 160/0/0 |
| college-office Dx12 A | 487/56/—/—/2831/232 | —/—/—/—/3067/5529 | 29/29 | 0/0/0 |
| college-office Dx12 B | 449/56/—/27/2690/249 | —/—/—/—/3338/5303 | 29/29 | 0/0/0 |
| college-office Dx12 C | 368/44/—/62/34741/3616 | 299/4137/1429/2281/4376/6577 | 554/554 | 160/0/0 |
| after-the-rain Vulkan A | 265/12/—/—/974/99 | —/—/—/—/17060/20112 | 11/11 | 0/0/0 |
| after-the-rain Vulkan B | 243/12/—/16/1059/91 | —/—/—/—/7635/9932 | 11/11 | 0/0/0 |
| after-the-rain Vulkan C | 198/4/—/20/24014/788 | 185/8893/721/1502/7919/9706 | 517/517 | 156/0/0 |
| after-the-rain Dx12 A | 316/15/—/—/1470/180 | —/—/—/—/8217/10787 | 11/11 | 0/0/0 |
| after-the-rain Dx12 B | 299/13/—/11/1537/189 | —/—/—/—/8269/11660 | 11/11 | 0/0/0 |
| after-the-rain Dx12 C | 217/4/—/22/40013/3120 | 269/10155/1125/1953/10546/11846 | 517/517 | 156/0/0 |

| 实景设备 | 独立重建 B、C 对 A 差异通道数 | 冻结光照图差异像素 A 重复 / B / C 关闭细筛 / C | 冻结 BaseColor 同序 | C 光照图最大通道差 |
| --- | --- | --- | --- | ---: |
| college-office Vulkan | 31380 / 36742 | 16/20/20/30 | 4/11/12/13 | 168 |
| college-office Dx12 | 44953 / 10217 | 0/4/6/12 | 0/4/4/5 | 168 |
| after-the-rain Vulkan | 67406 / 66696 | 53/59/64/68 | 45/49/48/57 | 66 |
| after-the-rain Dx12 | 69138 / 68063 | 0/0/0/4 | 0/0/0/4 | 48 |

A 主色在两个实景均超过百万面。College Office 的 C 在 Vulkan 与 DX12 分别回退 13.3% 和 49.2%。After the Rain 的 Vulkan 在轮间波动下无法确认稳定提升，DX12 回退。所有额外冷建组已跑完。冻结图像 DX12 的 A/A 差异为零而 C 仍有差异，不能确认严格等图。
