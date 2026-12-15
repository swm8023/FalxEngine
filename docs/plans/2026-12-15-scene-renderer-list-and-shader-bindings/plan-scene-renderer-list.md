# Scene RendererList, RenderGraph Integration and Frequency-Split Shader Bindings Implementation Plan

> **For agentic workers:** REQUIRED SKILL: Use implement to execute this plan task-by-task. Respect the handed-off git_state: inherit prepared, otherwise prepare; use git-workflow for checkpoint/finalize. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Refactor FalxEngine's scene model rendering pipeline into an early two-stage coarse-culling, RenderGraph-integrated `RendererList` architecture with platform-adaptive 64-bit sorting, three-group frequency-split shader bindings (`Pass` / `Material` / `Object` with `ObjectUniformSlab` dynamic offsets), reusable `falx::*` WESL modules, and Unity-style default pass fallback.

**Scope Source:** `docs/scope/2026-12-15-scene-renderer-list-and-shader-bindings.md`

**Architecture:** Preserve strict unidirectional layering `rhi` ← `render/graph` ← `render/scene_draw` ← `render/features` ← `render/pipeline`. Extend `rhi::gpu` with dynamic uniform offsets and tile-based capabilities, extend `render/graph` with first-class `RgHandle<RendererListTag>`, `RendererListCullPolicy`, and a post-cull batch preparation hook, introduce `render/scene_draw` for persistent dense primitives, threshold-gated Native parallel coarse culling and list building/sorting, and migrate all built-in geometry passes (`ShadowMap`, `PrePass`, `PlanarCapture`, `ForwardOpaque`, `Transparent`), `PreviewPipeline`, `FeatureExtensions`, and geometry shaders onto the unified `@group(0)/(1)/(2)` contract.

**Tech Stack:** Rust (`falx-runtime`, `falx-shader-build`), `wgpu` / WebGPU / DX12 SM6 DXIL / Vulkan SPIR-V, WESL + Naga, `glam`, RenderGraph v2 (`FLXRG001`).

**Verification:** `cargo test -p falx-shader-build -p falx-runtime`, `cargo check --target wasm32-unknown-unknown -p falx-runtime`, native/offline DX12/Vulkan/Web shader builds and GPU rendering regression checks.

---

### Task 1: RHI Multi-BindGroup Dynamic Offset, Capabilities and Bind-Group Deduplication

**Files:**
- Modify: `engine/runtime/rhi/api/gpu.rs`
- Modify: `engine/runtime/rhi/wgpu/wgpu_device.rs`
- Modify: `engine/runtime/rhi/wgpu/gpu_device.rs`
- Modify: `engine/runtime/render/graph/tests.rs`
- Test/Verify: `cargo test -p falx-runtime --lib rhi::`

**Acceptance:** `gpu::BindingLayoutEntry` supports `has_dynamic_offset`, `gpu::Capabilities` exposes `min_uniform_buffer_offset_alignment` and `is_tile_based`, `gpu::RenderPass::set_bind_group_with_offsets` records and deduplicates per-slot bindings/offsets, and `WgpuDevice` forwards dynamic offsets and validates alignment.

- [x] **Step 1:** Add RED unit tests in `engine/runtime/rhi/api/gpu.rs` asserting `set_bind_group_with_offsets` records dynamic offsets, deduplicates identical `(slot, group, offsets)` across consecutive calls, re-emits when either the group or offset changes, and resets per render pass; run `cargo test -p falx-runtime --lib rhi::` to confirm compilation/behavior failure before implementation.
- [x] **Step 2:** Extend `BindingLayoutEntry` (adding `has_dynamic_offset: bool` with helper/default constructors), `Capabilities` (`min_uniform_buffer_offset_alignment: u32`, `is_tile_based: bool`), `RenderCommand::Binding(u32, Bindings, Vec<u32>)`, and `RenderPass` / `RenderState` (per-slot `0..4` dedup tracking) in `engine/runtime/rhi/api/gpu.rs`.
- [x] **Step 3:** Wire `has_dynamic_offset`, `limits.min_uniform_buffer_offset_alignment`, `is_tile_based` (`info.transient_saves_memory == Some(true) || cfg!(target_os = "android")`), dynamic offset alignment checks, and `pass.set_bind_group(*index, raw, offsets)` in `engine/runtime/rhi/wgpu/wgpu_device.rs` and `engine/runtime/rhi/wgpu/gpu_device.rs`; update `FakeDevice` in `engine/runtime/render/graph/tests.rs` and any existing `BindingLayoutEntry` / `Capabilities` struct literals.
- [x] **Step 4:** Run `cargo test -p falx-runtime --lib rhi::` and `cargo test -p falx-runtime --lib render::graph::` and verify all tests pass with zero warnings.
- [x] **Step 5:** Git checkpoint via `git-workflow` for Task 1 files; record commit hash + subject.

---

### Task 2: RenderGraph Pure Kernel `RendererList` Handle, Empty-List Culling and Post-Cull Hook

**Files:**
- Modify: `engine/runtime/render/graph/handle.rs`
- Modify: `engine/runtime/render/graph/pass.rs`
- Modify: `engine/runtime/render/graph/graph.rs`
- Modify: `engine/runtime/render/graph/compile.rs`
- Modify: `engine/runtime/render/graph/execute.rs`
- Modify: `engine/runtime/render/graph/tests.rs`
- Test/Verify: `cargo test -p falx-runtime --lib render::graph::`

**Acceptance:** `render/graph` exposes `RendererListTag`, `RgHandle<RendererListTag>`, `RgRendererListToken`, `RendererListCullPolicy::{CullPassIfEmpty, KeepPassIfEmpty}`, `RenderGraph::register_renderer_list`, `PassBuilder::use_renderer_list`, and `compile_and_execute_with_lists`; empty `CullPassIfEmpty` lists cull their pass and cascade-cull unconsumed RAW producers while `KeepPassIfEmpty` preserves clear/merge and skips list build; `FLXRG001` snapshot encoding remains v1 compatible.

- [x] **Step 1:** Add RED unit tests in `engine/runtime/render/graph/tests.rs` covering: empty `CullPassIfEmpty` pass culling + upstream RAW cascade culling, multi-list pass (culled only if all `CullPassIfEmpty` lists are empty), `KeepPassIfEmpty` preserving `WriteClear` and same-RT merge while reporting `None` from `ctx.renderer_list_id(token)` and omitting the empty list from `alive_renderer_lists`, stale `RendererListTag` handle rejection at declaration, and post-cull hook receiving only surviving non-empty list IDs; run `cargo test -p falx-runtime --lib render::graph::` to confirm failure before implementation.
- [x] **Step 2:** Implement `RendererListTag`, `RgRendererListToken`, `RendererListCullPolicy`, `RendererListNode`, `PassRendererListRef`, `RenderGraph::register_renderer_list`, and `PassBuilder::use_renderer_list` (with generation + index validation) across `handle.rs`, `pass.rs`, and `graph.rs`.
- [x] **Step 3:** Update `compile.rs` (`cull_dead_passes` excluding passes whose required `CullPassIfEmpty` lists are all empty before/during reverse RAW propagation, marking referenced non-empty lists alive in `CompileOutput::alive_renderer_lists`) and `execute.rs` (`compile_and_execute_with_lists`, `RgPassResources::renderer_list_id`, `PassContext::renderer_list_id`, preserving `compile_and_execute` as a thin wrapper).
- [x] **Step 4:** Run `cargo test -p falx-runtime --lib render::graph::` and verify all existing and newly added RenderGraph tests pass, including `FLXRG001` snapshot encode/decode tests.
- [x] **Step 5:** Git checkpoint via `git-workflow` for Task 2 files; record commit hash + subject.

---

### Task 3: Three-Group Standard Shader ABI, `falx::*` WESL Framework and `shader-build` Validation

**Files:**
- Create: `engine/assets/shaders/scene_common.wesl`
- Modify: `engine/assets/shaders/lit.wesl`
- Modify: `engine/assets/shaders/shadow.wesl`
- Modify: `engine/assets/shaders/velocity.wesl`
- Modify: `examples/tiengen-demo/assets/shaders/tiengen_stylized.wesl`
- Modify: `engine/runtime/fileloader/shader.rs`
- Modify: `engine/tools/shader-build/assets.rs`
- Modify: `engine/tools/shader-build/assets/native.rs`
- Modify: `engine/tools/shader-build/assets/tests.rs`
- Test/Verify: `cargo test -p falx-shader-build`

**Acceptance:** Built-in geometry shaders (`lit`, `shadow`, `velocity`) and `tiengen_stylized` import `falx::scene_common` and bind `@group(0)` Pass/View, `@group(1)` Material, `@group(2)` Object (`@binding(0)` dynamic-offset unified `Object` uniform + optional `lightmap`/`planar_color`), compiling cleanly for Web WGSL, Vulkan SPIR-V, and DX12 DXIL; `shader-build` validates three-group layout and rejects legacy single-group mixed geometry shaders with a clear diagnostic.

- [x] **Step 1:** Update/add RED unit tests in `engine/tools/shader-build/assets/tests.rs` asserting: `lit`, `shadow`, `velocity`, and `tiengen_stylized` reflect bindings cleanly partitioned into `@group(0)` / `@group(1)` / `@group(2)` with unified `Object` fields (including `previous_model`, `object_flags`, `planar_receiver_plane`, `planar_receiver_transform`) and `velocity` having no per-draw `mask` uniform; a legacy `@group(0)` mixed custom shader is rejected with a clear upgrade diagnostic; custom shaders declaring optional `shadow_depth`/`velocity` overrides compile cleanly alongside `forward_opaque`; run `cargo test -p falx-shader-build` to confirm RED failure.
- [x] **Step 2:** Create `engine/assets/shaders/scene_common.wesl` exporting standard `PunctualLight`, `View`, `Object`, `Material`, `SurfaceCutout`, `MeshVertexInput`, shadow PCF sampling, IBL/lightmap helpers, and planar clip/receiver utilities; refactor `lit.wesl`, `shadow.wesl`, `velocity.wesl`, and `examples/tiengen-demo/assets/shaders/tiengen_stylized.wesl` to import `falx::scene_common` and use `@group(0)/(1)/(2)` layout.
- [x] **Step 3:** Update `engine/tools/shader-build/assets.rs` (`validate_forward` and geometry-role validators enforcing `@group(0)` Pass / `@group(1)` Material / `@group(2)` Object and rejecting mixed `@group(0)` geometry shaders) and verify/align `engine/tools/shader-build/assets/native.rs` (`dx12_options` and `spirv_options` for multi-group + dynamic offset layout compatibility with `wgpu-hal` 30.0.1).
- [x] **Step 4:** Run `cargo test -p falx-shader-build` (and run the DX12 ignored tests with `-- --ignored` if DXC is available on host) and confirm all WGSL, SPIR-V, and DXIL reflection/compilation assertions pass.
- [x] **Step 5:** Git checkpoint via `git-workflow` for Task 3 files; record commit hash + subject.

---

### Task 4: Persistent Dense `RenderScene` Table and `render/scene_draw` Core Module

**Files:**
- Modify: `engine/runtime/fileloader/cooked.rs`
- Modify: `engine/runtime/scene/scene.rs`
- Modify: `engine/runtime/render/sync.rs`
- Modify: `engine/runtime/render/render.rs`
- Modify: `engine/runtime/render/pbr.rs`
- Create: `engine/runtime/render/scene_draw/scene_draw.rs`
- Create: `engine/runtime/render/scene_draw/parallel.rs`
- Create: `engine/runtime/render/scene_draw/cull.rs`
- Create: `engine/runtime/render/scene_draw/filter.rs`
- Create: `engine/runtime/render/scene_draw/sort.rs`
- Create: `engine/runtime/render/scene_draw/slab.rs`
- Create: `engine/runtime/render/scene_draw/draw.rs`
- Create: `engine/runtime/render/scene_draw/registry.rs`
- Test/Verify: `cargo test -p falx-runtime --lib render::scene_draw::`

**Acceptance:** `RenderScene` maintains a persistent dense `ScenePrimitive` table with incremental world AABB and backward-compatible `render_layer_mask: u32` (default `1`); `render/scene_draw` provides threshold-gated Native parallel / Wasm sequential `ParallelRunner`, two-stage `CoarseCuller`, `RendererListFilter` + `MatchedDrawRefs`, platform-adaptive 64-bit `SortKey` (`Opaque < AlphaTest`, IMR quantized depth + state, `reuse_depth`/TBDR state-first, Transparent Back-to-Front), aligned `ObjectUniformSlab`, and `DrawGeometry` / `DrawItem` / `CompiledRendererList` / `DrawSubmitter`.

- [x] **Step 1:** Add backward-compatible `render_layer_mask: u32` (default `1`) to `SceneEntityData` / `MeshRendererData` (`cooked.rs`), `MeshRenderer` (`scene.rs`), and `MeshProxyDesc` (`sync.rs`); upgrade `RenderScene` in `sync.rs` to store a persistent dense `Vec<ScenePrimitive>` + `HashMap<Entity, u32>` swap-remove map with incremental world AABB computation and update `render_frame` / `PbrPass` (`render.rs`, `pbr.rs`) to pass dense primitive slices cleanly.
- [x] **Step 2:** Create `engine/runtime/render/scene_draw/` submodules (`parallel.rs`, `cull.rs`, `filter.rs`, `sort.rs`, `slab.rs`, `draw.rs`, `registry.rs`, `scene_draw.rs`) implementing `ParallelRunner`, `CoarseCuller` (`CullViewId`, `CullFrustum`, `CullResult`), `PassTag` / `RenderQueueRange` / `SortMode` / `RendererListFilter`, 64-bit `SortKey`, `ObjectUniformSlab` (256B/device-aligned single-upload slab with 2x growth), `DrawGeometry` / `DrawItem` / `DrawPayload` / `CompiledRendererList` / `DrawSubmitter`, and `RendererListSystem`.
- [x] **Step 3:** Add comprehensive unit tests in `engine/runtime/render/scene_draw/` covering: dense `RenderScene` swap-remove & incremental AABB updates, two-stage coarse culling (including skinned/custom-vertex conservative bypass), `ParallelRunner` Native parallel vs sequential exact determinism, 64-bit `SortKey` platform matrix (IMR `!reuse_depth`, IMR `reuse_depth`, TBDR, `Opaque < AlphaTest`, Transparent Back-to-Front tie-breaker, Filter overrides), `ObjectUniformSlab` alignment & capacity growth, and `RendererListFilter` layer/queue/exclusion/transmissive predicates.
- [x] **Step 4:** Run `cargo test -p falx-runtime --lib render::scene_draw::`, `cargo test -p falx-runtime --lib render::sync::`, and `cargo test -p falx-runtime --lib scene::` to verify all unit tests pass.
- [x] **Step 5:** Git checkpoint via `git-workflow` for Task 4 files; record commit hash + subject.

---

### Task 5: Multi-Group `Pipeline`, PassTag Default Fallback Routing and Cross-Frame Material Group 1 Cache

**Files:**
- Modify: `engine/runtime/render/cache.rs`
- Modify: `engine/runtime/render/draw_resources.rs`
- Modify: `engine/runtime/render/features/features.rs`
- Test/Verify: `cargo test -p falx-runtime --lib render::features::`

**Acceptance:** `Pipeline` builds positional `Vec<gpu::BindGroupLayout>` (filling skipped intermediate groups with a cached empty layout) and rejects legacy single-group mixed geometry shaders; `PbrShaders` resolves `PassTag` with custom-shader-override priority and built-in engine default fallback (`ShadowDepth`, `ShadowMask`, `PreDepth`, `Velocity`, `Forward`); `GpuResourceCache` caches cross-frame `@group(1)` Material BindGroups (`forward` + `cutout`) invalidated strictly on asset/texture version change; `DrawResources` replaces legacy mixed per-draw `BindingSlot` caching with `ObjectUniformSlab` + Group 2 `(slab, lightmap, planar)` BindGroup reuse.

- [ ] **Step 1:** Add RED unit tests in `engine/runtime/render/features/features.rs` and `engine/runtime/render/cache.rs` verifying: `build_pipeline` creates `[group0, empty_group1, group2]` for opaque `shadow_depth` and rejects legacy `@group(0)` mixed `forward_opaque` shaders; `PbrShaders::resolve_pass` falls back to built-in `shadow`/`velocity` passes when a custom shader omits them and selects the custom shader's pass when declared; `GpuResourceCache` reuses `@group(1)` Material BindGroups across frames and rebuilds them when material or texture version increments.
- [ ] **Step 2:** Update `engine/runtime/render/features/features.rs` (`Pipeline` with multi-group `layouts: Vec<gpu::BindGroupLayout>` and per-group reflected `group_bindings`, `PbrShaders::resolve_pass`, geometry binding validation, removing `ForwardDraw` and `DeferredForwardDraw`) and refactor `engine/runtime/render/draw_resources.rs` to host per-frame-slot `ObjectUniformSlab`, Pass/View uniform helpers, and Group 2 `(slab, lightmap, planar)` BindGroup cache.
- [ ] **Step 3:** Update `engine/runtime/render/cache.rs` to cache `@group(1)` forward and cutout Material BindGroups on `GpuMaterial` keyed by material and resolved texture resource versions, plus cached empty `BindGroupLayout` on `FallbackGpuResources`.
- [ ] **Step 4:** Run `cargo test -p falx-runtime --lib render::features::`, `cargo test -p falx-runtime --lib render::cache::`, and `cargo test -p falx-runtime --lib render::draw_resources::` and confirm all unit tests pass.
- [ ] **Step 5:** Git checkpoint via `git-workflow` for Task 5 files; record commit hash + subject.

---

### Task 6: Full Geometry Features & Pipeline Migration (`Shadow`, `PrePass`, `Planar`, `Forward`, `Transparent`, `Extensions`)

**Files:**
- Modify: `engine/runtime/render/features/forward/queue.rs`
- Modify: `engine/runtime/render/features/forward/setup.rs`
- Modify: `engine/runtime/render/features/forward/forward.rs`
- Modify: `engine/runtime/render/features/shadow/shadow.rs`
- Modify: `engine/runtime/render/features/planar/planar.rs`
- Modify: `engine/runtime/render/features/post/setup.rs`
- Modify: `engine/runtime/render/features/skybox.rs`
- Modify: `engine/runtime/render/pipeline/pipeline.rs`
- Modify: `engine/runtime/render/pipeline/composition.rs`
- Modify: `engine/runtime/render/pipeline/tests/extensions.rs`
- Modify: `engine/runtime/render/pipeline/tests/post_stack.rs`
- Test/Verify: `cargo test -p falx-runtime`

**Acceptance:** All geometry passes in `MainPbrPipeline`, `PreviewPipeline`, and `FeatureExtensions` run on the unified `ViewCull (2-stage coarse cull) -> Setup Filter -> RG Pass Culling -> Post-Cull Parallel Build & Sort -> Group 0 + DrawSubmitter` pipeline; legacy `prepare_view_draws` and `ViewPreparedData::{forward, planar_batches}` are deleted; empty-list pass culling, `OpaqueSnapshot` cascade culling, single-RP merging, static shadow skip, diverging planar lenses, skinning, and custom extension `RendererList` submission all pass tests.

- [ ] **Step 1:** Wire `RendererListSystem` and `ViewCull` (early Stage 1 primary + dirty shadow coarse culling and Stage 2 visible mirror/lens planar coarse culling) into `ViewBuildContext`, `PipelineExecEnv`, and `PbrRenderer::draw` (`pipeline.rs`, `composition.rs`, `features/forward/queue.rs`), calling `graph.compile_and_execute_with_lists(...)` to build and sort only surviving `RendererList`s in parallel.
- [ ] **Step 2:** Migrate `ShadowFeature` (`shadow.rs`), `PrePassFeature` (`forward.rs`, `post/setup.rs`), `PlanarFeature` (`planar.rs`), `ForwardOpaqueFeature`, `OpaqueSnapshotFeature`, and `TransparentFeature` (`forward.rs`, `forward/setup.rs`) to create `RendererList`s via `RendererListFilter`, bind via `pass.use_renderer_list(handle, policy)`, bind Group 0 once via RG `FrameBindGroupCache`, and submit via `DrawSubmitter`; delete legacy `prepare_view_draws`, `DeferredForwardDraw`, and `ForwardDraw` code.
- [ ] **Step 3:** Update existing pipeline tests (`pipeline.rs`, `pipeline/tests/extensions.rs`, `pipeline/tests/post_stack.rs`) to the three-group test shader fixture and add new integration tests verifying: empty `Transparent` culls both `Transparent` and `OpaqueSnapshot`; non-transmissive `Transparent` culls `OpaqueSnapshot` and merges `ForwardOpaque + Skybox + Transparent` into 1 RP group; empty `ForwardOpaque` keeps clear (`KeepPassIfEmpty`) with zero draw-list builds; un-dirty shadow skips shadow cull and `ShadowMap`; `FeatureExtensions` submits a layer-filtered `RendererList` that participates in RG pass culling; and `FLXRG001` snapshot decoding stays backward compatible.
- [ ] **Step 4:** Run `cargo test -p falx-runtime` and confirm all unit and integration tests pass cleanly.
- [ ] **Step 5:** Git checkpoint via `git-workflow` for Task 6 files; record commit hash + subject.

---

### Task 7: Cross-Platform Build/Shader/GPU Verification, Wiki Sync and Git Finalize

**Files:**
- Modify: `docs/wiki/engine/architecture.md`
- Test/Verify: `cargo test`, `cargo check --target wasm32-unknown-unknown -p falx-runtime -p falx-editor-web`, native DX12/Vulkan shader & rendering regression verification

**Acceptance:** Full Rust workspace tests, `wasm32` target check, offline Web/Vulkan/DX12 shader compilation, and available local GPU rendering regression checks pass; `docs/wiki/engine/architecture.md` accurately documents the implemented architecture; Git branch is synced, pushed, merged into clean `main`, and cleaned up per `docs/user/git-preferences.md`.

- [ ] **Step 1:** Run full workspace Rust tests (`cargo test`), check `wasm32-unknown-unknown` compilation (`cargo check --target wasm32-unknown-unknown -p falx-runtime -p falx-editor-web`), and run real multi-group + dynamic-offset GPU verification (DX12 / PC Vulkan / WebGPU shaders and rendering tests available on this Windows host, including `examples/small-scene` and `examples/tiengen-demo` custom shader build/render checks).
- [ ] **Step 2:** Update `docs/wiki/engine/architecture.md` via the `wiki` skill to document the dense persistent `RenderScene`, two-stage coarse culling, `render/scene_draw`, RenderGraph `RendererList` culling integration, three-group frequency-split bindings + `ObjectUniformSlab` dynamic offsets, and `falx::*` WESL + default pass fallback routing.
- [ ] **Step 3:** Re-run verification checks on any modified files, inspect `git status -sb` and `git diff main...HEAD`, and confirm every acceptance item in `docs/scope/2026-12-15-scene-renderer-list-and-shader-bindings.md` has recorded evidence.
- [ ] **Step 4:** Execute `git-workflow` `checkpoint` for the wiki update and then `git-workflow` `finalize` with result `complete` (push `feat/scene-renderer-list`, merge to clean `main`, push `main`, verify remote SHAs, and remove clean worktree and task branches).
