# SRP-Batcher PSO, Canonical Layout & Persistent Buffers Implementation Plan

> **For agentic workers:** REQUIRED SKILL: Use implement to execute this plan task-by-task. Respect the handed-off git_state: inherit prepared, otherwise prepare; use git-workflow for checkpoint/finalize. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Eliminate redundant PSO permutations, share `PipelineLayout` + Canonical Pass layouts across built-in and custom geometry shaders, adopt persistent dirty-only `SceneObjectBuffer` & `MaterialStorageBuffer` with Vertex Slot 1 instance indexing across all 4 targets, fix IMR sorting and audit defects, while preserving full backward compatibility for external legacy 3-group uniform custom `.wesl` shaders.

**Scope Source:** `docs/scope/2026-12-18-srp-batcher-pso-and-persistent-buffers.md`

**Architecture:** Preserve strict unidirectional layering `rhi <- render/graph <- render/scene_draw <- render/features <- render/pipeline`. Share one Canonical Layout table between `falx-shader-build` and runtime `PipelineCache` so every geometry pass binds `@group(0)` once; move built-in geometry shaders to read-only storage arrays indexed by Vertex Slot 1 `vec2<u32>(object_index, material_index)` (`VertexStepMode::Instance`) for zero per-draw `@group(2)` switching and shared `@group(1)` texture groups; keep lazy dynamic-offset uniform fallback exclusively for external legacy 3-group uniform custom shaders.

**Tech Stack:** Rust (Edition 2024), `wgpu 30.0.1` (WebGPU / DX12 DXIL / PC & Android Vulkan SPIR-V), `naga` / WESL offline compiler (`falx-shader-build`), RenderGraph v2, `glam`.

**Verification:** `cargo test -p falx-shader-build`, `cargo test -p falx-runtime --lib`, `cargo test -p falx-cli`, `cargo check -p falx-web --target wasm32-unknown-unknown`, and DX12/Vulkan offline shader compilation checks inside `.worktree/feat/srp-batcher-pso`.

---

### Task 1: RHI Vertex Instance Step Mode, Inline Binding Offsets & `PipelineLayout` Caching

**Files:**
- Modify: `engine/runtime/rhi/api/gpu.rs`
- Modify: `engine/runtime/rhi/wgpu/gpu_device.rs`
- Modify: `engine/runtime/render/graph/tests.rs`
- Modify: `engine/runtime/render/features/features.rs` (add `step_mode: gpu::VertexStepMode::Vertex` to existing `VertexBufferLayout` literals)
- Test/Verify: `cargo test -p falx-runtime --lib rhi` and `cargo test -p falx-runtime --lib graph::tests`

**Acceptance:** `gpu::VertexBufferLayout` supports `VertexStepMode::{Vertex, Instance}` and `VertexFormat::{Uint32, Uint32x2}`, `RenderState` deduplicates vertex slots 0 and 1, `RenderCommand::Binding` stores dynamic offsets inline without `Vec` heap allocation, and both `WgpuDevice` and `FakeDevice` cache/share `PipelineLayout` per `BindGroupLayout` slice.

- [x] **Step 1:** Add failing unit tests in `engine/runtime/rhi/api/gpu.rs` and `engine/runtime/render/graph/tests.rs` asserting Slot 0/1 vertex buffer deduplication, `InlineDynamicOffsets` behavior, and `FakeDevice` `BindGroupLayout` + `PipelineLayout` sharing across two pipelines with identical layouts. Run `cargo test -p falx-runtime --lib` and confirm failure.
- [x] **Step 2:** Implement `VertexStepMode`, `VertexFormat::{Uint32, Uint32x2}`, `InlineDynamicOffsets`, dual-slot `vertex_buffers: [Option<usize>; 2]` dedup in `engine/runtime/rhi/api/gpu.rs`; wire `step_mode`, new formats, and `Cache::pipeline_layouts` in `engine/runtime/rhi/wgpu/gpu_device.rs`; mirror `BindGroupLayout`/`PipelineLayout` caching and layout counters in `FakeDevice` (`engine/runtime/render/graph/tests.rs`); update existing `VertexBufferLayout` construction sites.
- [x] **Step 3:** Run `cargo test -p falx-runtime --lib` and verify all RHI and graph tests pass with zero warnings.
- [x] **Step 4:** Git checkpoint via `git-workflow` staging only Task 1 files + updated plan checkboxes; record commit hash and subject.

---

### Task 2: RenderGraph Mixed Cull Policy & Forward Redirect Fixes

**Files:**
- Modify: `engine/runtime/render/graph/compile.rs`
- Modify: `engine/runtime/render/graph/execute.rs`
- Modify: `engine/runtime/render/graph/tests.rs`
- Test/Verify: `cargo test -p falx-runtime --lib render::graph`

**Acceptance:** A RenderGraph pass binding both a `KeepPassIfEmpty` list and an empty `CullPassIfEmpty` list is preserved (not empty-culled), and `RgResolvedResources::texture_view` resolves forward `FetchReadWrite` ping-pong redirects to the final physical texture view.

- [x] **Step 1:** Add failing unit tests in `engine/runtime/render/graph/tests.rs` for: (a) a pass with `KeepPassIfEmpty` + empty `CullPassIfEmpty` surviving compilation, and (b) `RgResolvedResources::texture_view` returning the redirected post-fetch physical view after `SingleLayer` lowering. Run `cargo test -p falx-runtime --lib render::graph` and confirm failure.
- [x] **Step 2:** Update `compute_empty_list_culled_passes` in `engine/runtime/render/graph/compile.rs` so any `KeepPassIfEmpty` reference keeps the pass alive; track final forward texture redirects in `CompileOutput` and use them in `RgResolvedResources::texture_view` (`engine/runtime/render/graph/execute.rs`).
- [x] **Step 3:** Run `cargo test -p falx-runtime --lib render::graph` and confirm all RenderGraph tests pass.
- [x] **Step 4:** Git checkpoint via `git-workflow` staging only Task 2 files + updated plan checkboxes; record commit hash and subject.

---

### Task 3: Canonical Layout ABI, `falx-shader-build` Alignment & Built-in Storage Shaders

**Files:**
- Modify: `engine/runtime/fileloader/shader.rs`
- Modify: `engine/tools/shader-build/assets.rs`
- Modify: `engine/tools/shader-build/assets/reflection.rs`
- Modify: `engine/tools/shader-build/assets/native.rs`
- Modify: `engine/tools/shader-build/assets/tests.rs`
- Modify: `engine/assets/shaders/scene_common.wesl`
- Modify: `engine/assets/shaders/lit.shader.toml`
- Modify: `engine/assets/shaders/lit.wesl`
- Modify: `engine/assets/shaders/shadow.shader.toml`
- Modify: `engine/assets/shaders/shadow.wesl`
- Modify: `engine/assets/shaders/velocity.shader.toml`
- Modify: `engine/assets/shaders/velocity.wesl`
- Modify: `engine/tools/cli/project_assets.rs`
- Modify: `engine/tools/cli/cli.rs`
- Modify: `engine/tools/browser.test.mjs`
- Test/Verify: `cargo test -p falx-shader-build` and `cargo test -p falx-cli`

**Acceptance:** Built-in `lit` has no `USE_BASE_COLOR_TEXTURE` variant and zero reachable `discard` when `USE_ALPHA_MASK = false`; `velocity.shader.toml` exposes Opaque (`pre_depth_opaque`, `velocity_opaque`, no `@group(1)`, no `discard`) and Mask (`pre_depth_mask`, `velocity_mask`) passes; built-in geometry shaders use Canonical Storage `@group(1)`/`@group(2)` + `@location(7) draw_ids: vec2<u32>`; DX12/SPIR-V register maps follow the shared Canonical Layout table; external legacy 3-group uniform custom `.wesl` (and optional `USE_BASE_COLOR_TEXTURE`) still compile cleanly while legacy single-`@group(0)` mixed shaders are rejected.

- [x] **Step 1:** Add failing tests in `engine/tools/shader-build/assets/tests.rs` asserting: (a) `lit` compiles with only `USE_ALPHA_MASK` (no `USE_BASE_COLOR_TEXTURE`), Storage `materials`/`objects`, `@location(7) draw_ids: vec2<u32>`, and zero `discard` in opaque SPIR-V/WGSL; (b) `velocity` splits Opaque (no `@group(1)`, no `discard`) and Mask passes; (c) subset custom forward shader (`view` only in `@group(0)`) maps `@group(1)`/`@group(2)` to Canonical DX12/SPIR-V registers; (d) external legacy 3-group uniform custom shader (with `USE_BASE_COLOR_TEXTURE`) compiles cleanly while single-`@group(0)` mixed shader is rejected. Run `cargo test -p falx-shader-build` and confirm failure.
- [x] **Step 2:** Define shared Canonical Geometry Binding Layout specs (`CanonicalPassKind`, canonical `@group(0)`/`@group(1)`/`@group(2)` binding lists, `MaterialAbi`, `ObjectAbi`) in `engine/runtime/fileloader/shader.rs`. Update `reflection.rs` (`buffer_fields` unwrapping `TypeInner::Array` + element stride), `native.rs` (canonical `dx12_options` / `spirv_options` register mapping), and `assets.rs` (supporting both Storage and legacy 3-group Uniform ABIs plus optional `USE_BASE_COLOR_TEXTURE`).
- [x] **Step 3:** Upgrade `scene_common.wesl` (preserving `Object`/`Material`/`SurfaceCutout` & legacy helpers while adding storage cutout helpers), `lit.shader.toml`/`lit.wesl`, `shadow.shader.toml`/`shadow.wesl`, `velocity.shader.toml`/`velocity.wesl`; update `engine/tools/cli/project_assets.rs`, `engine/tools/cli/cli.rs` tests, and `engine/tools/browser.test.mjs` expectations.
- [x] **Step 4:** Run `cargo test -p falx-shader-build` (and ignored DX12 tests if DXC is available) and verify all Web/Vulkan/DX12 shader compilation and reflection assertions pass.
- [x] **Step 5:** Git checkpoint via `git-workflow` staging only Task 3 files + updated plan checkboxes; record commit hash and subject.

---

### Task 4: `scene_draw` Persistent Object Storage, `DrawInstanceBuffer`, IMR PSO-First `SortKey` & Worker Pool

**Files:**
- Create: `engine/runtime/render/scene_draw/storage.rs`
- Modify: `engine/runtime/render/scene_draw/scene_draw.rs`
- Modify: `engine/runtime/render/scene_draw/sort.rs`
- Modify: `engine/runtime/render/scene_draw/filter.rs`
- Modify: `engine/runtime/render/scene_draw/draw.rs`
- Modify: `engine/runtime/render/scene_draw/slab.rs`
- Modify: `engine/runtime/render/scene_draw/parallel.rs`
- Modify: `engine/runtime/render/scene_draw/registry.rs`
- Test/Verify: `cargo test -p falx-runtime --lib render::scene_draw`

**Acceptance:** `PersistentObjectStorage` uploads 0 bytes on unchanged frames and merges contiguous dirty slots into minimal uploads; `DrawInstanceBuffer` packs 8B `(object_index, material_index)` entries in one upload; IMR `!reuse_depth` `SortKey` sorts strictly by `[AlphaTest(1b) | Pipeline(15b) | CoarseLogDepth(6b) | MaterialGroup(18b) | Mesh(16b) | ObjGroup(8b)]`; `IndexedDrawSubmitter` submits Storage draws via Slot 1 `first_instance` with 0 per-draw `@group(2)` rebinds and supports legacy dynamic-offset draws seamlessly; `ParallelRunner` reuses a persistent worker pool on native and gates list compilation by total draw count (`>= 512`).

- [x] **Step 1:** Add failing unit tests in `engine/runtime/render/scene_draw/scene_draw.rs` covering: (a) `PersistentObjectStorage` 0-upload steady frame, single-slot dirty upload, contiguous-range merge, 2x growth, and slot retirement; (b) `DrawInstanceBuffer` + `IndexedDrawSubmitter` recording 1 Slot 1 bind, 1 `@group(2)` bind, and `draw_indexed(..., slot..slot+1)` across multiple draws plus mixed legacy dynamic-offset draw; (c) IMR `!reuse_depth` PSO-priority + 6-bit logarithmic near-to-far depth inside PSO batch; (d) `ParallelRunner` deterministic pool execution across multiple calls. Run `cargo test -p falx-runtime --lib render::scene_draw` and confirm failure.
- [x] **Step 2:** Create `engine/runtime/render/scene_draw/storage.rs` (`PersistentObjectStorage`, `DrawInstance`, `DrawInstanceBuffer`, `ObjectStorageBindGroupCache`); update `sort.rs` (6-bit log depth + PSO-first IMR encoding), `filter.rs` (`color_format`/`depth_format` overrides + `object_key` on `MatchedDrawRef`), `draw.rs` (`DrawBindingMode::{Storage, LegacyUniform}`, Slot 1 binding, remove `pass_group_idx`/`multi_pass_group`), `parallel.rs` (reusable standard-library worker pool on native), and `registry.rs` (`PARALLEL_DRAW_BUILD_THRESHOLD = 512`).
- [x] **Step 3:** Run `cargo test -p falx-runtime --lib render::scene_draw` and verify all unit tests pass.
- [x] **Step 4:** Git checkpoint via `git-workflow` staging only Task 4 files + updated plan checkboxes; record commit hash and subject.

---

### Task 5: `GpuResourceCache` Persistent `MaterialStorageBuffer` & Version-Keyed `MaterialTextureGroupCache`

**Files:**
- Modify: `engine/runtime/render/cache.rs`
- Modify: `engine/runtime/render/draw_resources.rs`
- Test/Verify: `cargo test -p falx-runtime --lib render::cache` and `cargo test -p falx-runtime --lib render::draw_resources`

**Acceptance:** All material parameters live in one persistent `MaterialStorageBuffer` (816B/slot, dirty-only upload on material version bump); materials with identical texture+sampler+`layer_texels` share one cached `@group(1)` BindGroup keyed by monotonic asset versions (no pointer ABA); `reset_shaders()` clears cached material bind groups; legacy per-material `uniform_buffer` is lazily allocated only when requested by a legacy uniform shader; `DrawResources` holds `DrawInstanceBuffer` and keeps `ObjectUniformSlab` idle when unused.

- [x] **Step 1:** Add failing unit tests in `engine/runtime/render/cache.rs` and `engine/runtime/render/draw_resources.rs` verifying: (a) `MaterialStorageBuffer` uploads only dirty slots on material edit and 0 uploads on steady frames; (b) two distinct untextured materials (or two materials sharing identical textures) resolve to the exact same `@group(1)` `gfx::Bindings` handle (`same_resource`); (c) texture hot-swap invalidates the shared `@group(1)` group strictly via monotonic version bump without ABA; (d) `clear_material_bind_groups()` drops cached groups cleanly. Run `cargo test -p falx-runtime --lib render::cache` and confirm failure.
- [x] **Step 2:** Implement `MaterialStorageBuffer` and `MaterialTextureGroupCache` inside `engine/runtime/render/cache.rs` (with both Storage forward/cutout group resolution and lazy legacy uniform group resolution), add `clear_material_bind_groups()`, and add `draw_instances: DrawInstanceBuffer` to `DrawResources` (`engine/runtime/render/draw_resources.rs`).
- [x] **Step 3:** Run `cargo test -p falx-runtime --lib render::cache` and `cargo test -p falx-runtime --lib render::draw_resources` and confirm all tests pass.
- [x] **Step 4:** Git checkpoint via `git-workflow` staging only Task 5 files + updated plan checkboxes; record commit hash and subject.

---

### Task 6: `ShaderIndex`, `PipelineCache`, Canonical Feature Wiring, Pre-Cull Cleanup & Pipeline Integration

**Files:**
- Create: `engine/runtime/render/features/pso.rs`
- Create: `engine/runtime/render/features/forward/view_pass.rs`
- Modify: `engine/runtime/render/sync.rs`
- Modify: `engine/runtime/render/pbr.rs`
- Modify: `engine/runtime/render/render.rs`
- Modify: `engine/runtime/render/features/features.rs`
- Modify: `engine/runtime/render/features/forward/forward.rs`
- Modify: `engine/runtime/render/features/forward/queue.rs`
- Modify: `engine/runtime/render/features/forward/setup.rs`
- Modify: `engine/runtime/render/features/shadow/shadow.rs`
- Modify: `engine/runtime/render/features/planar/planar.rs`
- Modify: `engine/runtime/render/features/post/post.rs`
- Modify: `engine/runtime/render/pipeline/pipeline.rs`
- Modify: `engine/runtime/render/pipeline/tests/extensions.rs`
- Test/Verify: `cargo test -p falx-runtime --lib`

**Acceptance:** End-to-end rendering runs with Canonical `@group(0)` bound strictly once per geometry RenderPass, `PipelineLayout` shared across compatible PSOs, `ShaderIndex` O(1) routing + on-demand `PipelineCache` supporting `PassTag::Custom`, `PrePass`/`Velocity` Opaque skipping `@group(1)`, persistent per-`view_key` `PersistentObjectStorage` with 0 steady-frame uploads and view retirement, `RenderScene` cached `Arc<[PbrDrawItem]>` snapshot, Stage 1+2 visible-union object prep, directional shadow `eye` including `center`, and mixed built-in Storage + legacy 3-group Uniform custom shader compatibility.

- [ ] **Step 1:** Add failing integration tests in `engine/runtime/render/pipeline/pipeline.rs` and `engine/runtime/render/pipeline/tests/extensions.rs` asserting: (a) single/double-sided/blend/reuse_depth PSOs share 1 `PipelineLayout` and record strictly 1 `@group(0)` bind per pass (even with subset custom shader); (b) static scene frame 2 triggers 0 `PersistentObjectStorage` and 0 `MaterialStorageBuffer` uploads, while moving 1 object uploads 1 slot; (c) 3 distinct untextured built-in PBR materials record 1 PSO, 1 `@group(1)`, 1 `@group(2)`, 1 Vertex Slot 1 bind, and 3 consecutive `draw_indexed(..., slot..slot+1)` calls; (d) mixed built-in Storage + legacy 3-group Uniform custom shader renders in one pass passing strict WebGPU validation, with 0 `ObjectUniformSlab` allocation when no legacy shader exists; (e) `PassTag::Custom` with custom `color_format` compiles on demand and submits draws; (f) `PrePass`/`Velocity` Opaque draws bind `empty_bind_group` on `@group(1)` while Mask draws bind cutout material group. Run `cargo test -p falx-runtime --lib render::pipeline` and confirm failure.
- [ ] **Step 2:** Implement `ShaderIndex` & `PipelineCache` in `engine/runtime/render/features/pso.rs` (Canonical Layout creation matching `falx-shader-build`, data-driven `PipelineKey`, precomputed ABI flags, structured `pso_sort_id`, on-demand `get_or_create`); update `features.rs` to remove `list_group0_pipes`/`submit_renderer_list_with_group0` multi-group workarounds and route `PreDepth`/`Velocity` Opaque vs Mask.
- [ ] **Step 3:** Add cached `Arc<[PbrDrawItem]>` snapshot in `sync.rs`/`pbr.rs`/`render.rs`; fix directional shadow `eye` (`center + sun_dir * 20.0`) in `shadow.rs`/`features.rs`; extract `ViewPassPrep` into `engine/runtime/render/features/forward/view_pass.rs`; update `queue.rs`, `setup.rs`, `forward.rs`, `planar.rs`, `post/post.rs`, and `pipeline.rs` to drive visible-union preparation, per-`view_key` `PersistentObjectStorage` (with retirement & `reset_shaders` cleanup), `MaterialStorageBuffer`, `DrawInstanceBuffer`, and lazy legacy uniform fallback.
- [ ] **Step 4:** Run `cargo test -p falx-runtime --lib` and `cargo test -p falx-cli` and verify all unit and integration tests pass.
- [ ] **Step 5:** Git checkpoint via `git-workflow` staging only Task 6 files + updated plan checkboxes; record commit hash and subject.

---

### Task 7: Wiki Sync, Full Cross-Platform Verification & Finalize

**Files:**
- Modify: `docs/wiki/engine/architecture.md`
- Test/Verify: `cargo test --workspace`, `cargo check -p falx-web --target wasm32-unknown-unknown`, `cargo test -p falx-shader-build -- --ignored` (when DXC is installed)

**Acceptance:** `docs/wiki/engine/architecture.md` accurately reflects the final SRP-Batcher PSO, Canonical Layout, `PipelineLayout` caching, persistent GPU storage buffers, Vertex Slot 1 indexing, IMR sorting, and legacy custom shader compatibility; full workspace tests and available platform builds pass cleanly.

- [ ] **Step 1:** Review `docs/wiki/engine/architecture.md` against implemented code and update the RenderGraph / `scene_draw` / Shader ABI / RHI / `GpuResourceCache` sections following the `wiki` skill.
- [ ] **Step 2:** Run full verification suite (`cargo test -p falx-shader-build`, `cargo test -p falx-runtime`, `cargo test -p falx-cli`, `cargo check -p falx-web --target wasm32-unknown-unknown`, and native DX12/Vulkan shader compile checks) and record exact observed outputs.
- [ ] **Step 3:** Git checkpoint via `git-workflow` for Task 7 wiki updates + final plan checkboxes; record commit hash and subject, then run `git-workflow` `finalize` (`complete`).
