# RenderGraph Hardening and Pipeline Decoupling Implementation Plan

> **For agentic workers:** REQUIRED SKILL: Use implement to execute this plan task-by-task. Respect the handed-off git_state: inherit prepared, otherwise prepare; use git-workflow for checkpoint/finalize. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Harden RenderGraph v2 core (`pass_id` aliasing barriers, `load_op_dont_care`, `PassContext` split-borrow, cross-frame `FrameBindGroupCache`, on-demand barrier synthesis, declaration-time validation, keyed `HistoryRegistry`) and decouple `features/` + `pipeline/` (`ViewPrepare`, structured `ViewBuildContext`, `ShadowAtlas` persistent RG tokens, Pass-level RG bindings, typed `PostSlot`, active `common.rs`/`FrameGlobals`, error-safe `FrameSlot`).
**Scope Source:** `docs/scope/2026-12-14-rendergraph-hardening-and-pipeline-decoupling.md`
**Architecture:** Keep the strict unidirectional layering `rhi` ← `render/graph` ← `render/features` ← `render/pipeline`. Add O(1) `resource_key` in `rhi::gfx`, upgrade `render/graph` with `RgPassResources` + cross-frame GC'd `FrameBindGroupCache` + keyed `HistoryRegistry`, then refactor `render/pipeline` and `render/features` to run explicit `ViewPrepare` before `Recipe::build_view` while keeping `RenderFeature` and `FeatureExtensions` public signatures backwards-compatible.
**Tech Stack:** Rust (`falx-runtime`, `falx-rg-macros`, `wgpu`), TypeScript/Playwright (end-to-end live editor verification), Cargo test & wasm32 check.
**Verification:** `cargo test -p falx-runtime`, `cargo check --target wasm32-unknown-unknown -p falx-editor`, `falx-cli build` + headless Edge Playwright verification of `college-office` RenderGraph panel.

---

### Task 1: RHI Resource Key, Aliasing Barrier `pass_id` Fix, `load_op_dont_care` Guard, On-Demand Barrier Synthesis & Declaration Validation

**Files:**
- Modify: `engine/runtime/rhi/api/gfx.rs`
- Modify: `engine/runtime/rhi/wgpu/gpu_device.rs`
- Modify: `engine/runtime/render/graph/allocator.rs`
- Modify: `engine/runtime/render/graph/compile.rs`
- Modify: `engine/runtime/render/graph/execute.rs`
- Modify: `engine/runtime/render/graph/graph.rs`
- Modify: `engine/runtime/render/graph/pass.rs`
- Test/Verify: `engine/runtime/render/graph/tests.rs`

**Acceptance:** Aliasing barriers map to original `PassNode::id` when earlier passes are culled; `caps.load_op_dont_care == false` resolves `WriteOverwrite` to `LoadOp::Load` instead of `DontCare`; `capture_mode == RgCaptureMode::Off` without explicit barrier synthesis skips `synthesize_barriers`; `PassBuilder` catches stale cross-frame handles at declaration time (even on attachment-only passes) and rejects them at `compile_and_execute`.

- [x] **Step 1:** Add RED unit tests in `engine/runtime/render/graph/tests.rs` covering: (a) aliasing barrier `pass_id` with a preceding culled pass decoded via `FLXRG001`, (b) `load_op_dont_care == false` fallback to `LoadOp::Load`, (c) `RgCaptureMode::Off` skipping barrier synthesis vs `RgCaptureMode::Live` synthesizing barriers, and (d) stale cross-frame handle passed only to `use_color_target` / `read_texture` returning an error from `compile_and_execute`. Run `cargo test -p falx-runtime` in `.worktree/rendergraph-hardening` and verify the new tests fail for the expected root causes.
- [x] **Step 2:** Add `pub fn resource_key(&self) -> usize` to `resource!` macro in `engine/runtime/rhi/api/gfx.rs`; pass `&compiled.alive_passes` into `RgTransientAllocator::plan_allocations` in `allocator.rs` / `execute.rs` so `BarrierKind::Aliasing` writes `alive_passes[first as usize]` (original `PassNode::id`); guard `LoadOp::DontCare` with `caps.load_op_dont_care` in `compile.rs` and `WgpuDevice` (`gpu_device.rs`); gate `synthesize_barriers` in `execute.rs` on `capture_mode != Off || synthesize_barriers_always` (preserving explicit test opt-in); record declaration-time handle `generation`/bounds validation errors on `RenderGraph` inside `PassBuilder` methods and check them at the start of `compile_graph`.
- [x] **Step 3:** Run `cargo test -p falx-runtime` and `cargo check --target wasm32-unknown-unknown -p falx-editor` in `.worktree/rendergraph-hardening`; verify all tests pass with 0 failures and 0 errors.
- [x] **Step 4:** Run `git-workflow checkpoint` in `.worktree/rendergraph-hardening` staging only Task 1 files.

---

### Task 2: `PassContext` Split-Borrow (`RgPassResources`) & Cross-Frame Content-Hashed `FrameBindGroupCache`

**Files:**
- Modify: `engine/runtime/render/graph/execute.rs`
- Modify: `engine/runtime/render/graph/params.rs`
- Modify: `engine/runtime/render/graph/graph.rs`
- Test/Verify: `engine/runtime/render/graph/tests.rs`

**Acceptance:** `PassContext` exposes read-only `RgPassResources<'ctx>` alongside `split_raster_resources_and_env` / `split_compute_resources_and_env` / `split_copy_resources_and_env`, `build_params_bind_group_with`, and `build_named_bind_group` without borrow conflicts against `RenderPass` or `Env`; `FrameBindGroupCache` persists across frames with 0 new `device.bind_group` calls on repeated frames, full hash covering `BindGroupLayout` + resource identities + buffer slice ranges, idle-frame GC via `commit_frame_submission`, and device-change invalidation.

- [x] **Step 1:** Add RED unit tests in `engine/runtime/render/graph/tests.rs` (instrumenting `FakeDevice` bind group creation count) verifying: (a) repeated frames using `build_params_bind_group_with` and `build_named_bind_group` create the `BindGroup` only once, (b) changing any bound texture/buffer/sampler/layout creates a distinct `BindGroup` with zero false hits, (c) entries unused for `> max_idle_frames` are evicted by `commit_frame_submission`, (d) switching `DeviceId` clears the cache, and (e) `split_raster_resources_and_env` simultaneously accesses `RenderPass`, `texture_srv`, and `&mut Env` without cloning `TextureView`. Run `cargo test -p falx-runtime` to confirm RED.
- [x] **Step 2:** Extract `RgPassResources<'ctx>` (`Copy`) in `execute.rs` and add `resources()`, `split_*_resources_and_env()`, `build_params_bind_group_with()`, and `build_named_bind_group()` on `PassContext`. Update `FrameBindGroupCache` in `params.rs` to hash `layout.resource_key()` + all resource names/`resource_key()`/buffer slice offsets & sizes, track `device_id`, `frame_counter`, and `last_used_frame`, and expose `advance_frame_and_gc(max_idle_frames)`. Stop clearing `bind_cache` inside `RenderGraphCache::begin_frame()` in `graph.rs` and invoke `bind_cache.advance_frame_and_gc(max_idle_frames)` inside `commit_frame_submission()`.
- [x] **Step 3:** Run `cargo test -p falx-runtime` in `.worktree/rendergraph-hardening` and verify all Task 2 tests and existing RG tests pass.
- [x] **Step 4:** Run `git-workflow checkpoint` in `.worktree/rendergraph-hardening` staging only Task 2 files.

---

### Task 3: Generic Keyed `HistoryRegistry` (`(view_key, slot_name)`) & Departure Retirement

**Files:**
- Modify: `engine/runtime/render/graph/history.rs`
- Modify: `engine/runtime/render/graph/graph.rs`
- Test/Verify: `engine/runtime/render/graph/tests.rs`

**Acceptance:** `HistoryRegistry`, `RenderGraphCache`, and `RenderGraph` expose `history_slot(view_key, slot_name, mode)` and `retire_missing_view_histories(&active_views)`, allowing arbitrary built-in features and extensions to allocate/reuse per-view history slots and automatically return departed views' history textures to the pool after submission succeeds (without retiring on rollback).

- [x] **Step 1:** Add RED unit tests in `engine/runtime/render/graph/tests.rs` testing: (a) `graph.history_slot(view_key, "custom_temporal", ExactMatch)` returns the same `RgHistorySlot` across frames and isolates different `(view_key, slot_name)` pairs, (b) `retire_missing_view_histories` retires departed views' keyed slots back to the history texture pool while keeping active views intact, and (c) `rollback_frame_submission` preserves previously committed keyed histories. Run `cargo test -p falx-runtime` to confirm RED.
- [x] **Step 2:** Add `keyed: HashMap<(u64, &'static str), RgHistorySlot>` and `get_or_allocate_keyed` / `retire_missing_views` on `HistoryRegistry` in `history.rs`, and expose `history_slot` + `retire_missing_view_histories` on `RenderGraphCache` and `RenderGraph` in `graph.rs`.
- [x] **Step 3:** Run `cargo test -p falx-runtime` in `.worktree/rendergraph-hardening` and verify all Task 3 tests pass.
- [x] **Step 4:** Run `git-workflow checkpoint` in `.worktree/rendergraph-hardening` staging only Task 3 files.

---

### Task 4: `ShadowAtlas` Persistent RG Integration, `common.rs` & `FrameGlobals` Activation, Pass-Level Binding Unification & `PostSlot` Strong Typing

**Files:**
- Modify: `engine/runtime/render/features/features.rs`
- Modify: `engine/runtime/render/features/common/common.rs`
- Modify: `engine/runtime/render/features/tonemap.rs`
- Modify: `engine/runtime/render/features/skybox.rs`
- Modify: `engine/runtime/render/features/shadow/shadow.rs`
- Modify: `engine/runtime/render/features/planar/planar.rs`
- Modify: `engine/runtime/render/features/forward/forward.rs`
- Modify: `engine/runtime/render/features/post/post.rs`
- Modify: `engine/runtime/render/features/post/effects.rs`
- Modify: `engine/runtime/render/features/post/setup.rs`
- Modify: `engine/runtime/render/features/post/tests.rs`

**Acceptance:** `ShadowAtlas` uses `RgPersistentTexture` + `import_persistent_texture` and all consumers (`ForwardOpaque`, `Transparent`, `Planar`, `Post`) resolve shadow view via RG `RgRead` tokens (zero `let _shadow` raw bypasses); `ToneMap`, `OpaqueSnapshot`, `Skybox` (`post_exterior`), and all `Post` steps (including `post_dust`) bind via RG cross-frame `BindGroupCache` with zero `TextureView::clone()` or `pipe.bindings.clone()`; `ToneMap` and `OpaqueSnapshot` reuse `common::add_fullscreen_pass`; `features/post` uses typed `PostSlot` enum instead of string logical resource names; `ForwardOpaque` and `Transparent` share one helper for RG reads + deferred draw recording.

- [x] **Step 1:** Update `features/post/tests.rs` and add focused unit tests covering typed `PostSlot` fallbacks (`Black`/`White`/`Required`) and `common::add_fullscreen_pass` cross-frame bind group reuse. Run `cargo test -p falx-runtime` to confirm baseline/RED before refactoring.
- [x] **Step 2:** Wrap `shadow::Atlas` storage in `RgPersistentTexture` and update `Atlas::import` to call `graph.import_persistent_texture`. Refactor `common::add_fullscreen_pass` to take a pipeline-lookup closure (avoiding pipeline metadata cloning) and migrate `ToneMapFeature` and `OpaqueSnapshotFeature` onto it. Replace `features/post` string logical names with `enum PostSlot` + `PostSlot::fallback()` and migrate `schedule_post_step` and `SkyboxFeature` (`post_exterior`) onto `PassContext::build_named_bind_group` (using RG cross-frame `BindGroupCache` instead of `env.resources.bindings`). Extract shared helper for `ForwardOpaqueFeature` and `TransparentFeature` + update `PlanarFeature` to use `split_raster_resources_and_env` and RG `shadow_read` token instead of cloning views or reading raw `shadow_view`.
- [x] **Step 3:** Run `cargo test -p falx-runtime` in `.worktree/rendergraph-hardening` and verify all feature/post/pipeline tests pass.
- [x] **Step 4:** Run `git-workflow checkpoint` in `.worktree/rendergraph-hardening` staging only Task 4 files.

---

### Task 5: Explicit `ViewPrepare`, Structured `ViewBuildContext`, Generic History Adoption & `FrameSlot` Error Safety

**Files:**
- Modify: `engine/runtime/render/features/features.rs`
- Modify: `engine/runtime/render/features/forward/forward.rs`
- Modify: `engine/runtime/render/features/forward/setup.rs`
- Modify: `engine/runtime/render/features/planar/planar.rs`
- Modify: `engine/runtime/render/features/post/setup.rs`
- Modify: `engine/runtime/render/pipeline/pipeline.rs`
- Modify: `engine/runtime/render/pipeline/composition.rs`
- Test/Verify: `engine/runtime/render/pipeline/tests/extensions.rs`
- Test/Verify: `engine/runtime/render/pipeline/tests/post_stack.rs`

**Acceptance:** `PbrRenderer::draw` runs explicit `ViewPrepare` before `Recipe::build_view` so `PrePassFeature::prepare` no longer calls `prepare_post` and `ForwardOpaqueFeature::prepare` no longer mutates `Shadow`/`Planar` state; `ViewBuildContext` is grouped into clean sub-structs without `shadow_view`, hardcoded `history_slots`, or duplicate `animation_seconds` (sourced from root `FrameGlobals`); `PbrRenderer` drops hardcoded `(RgHistorySlot, RgHistorySlot)` map in favor of `rg_cache.retire_missing_view_histories` and `graph.history_slot`; a `FeatureExtensions` test proves third-party extensions can allocate and retire per-view history; `FrameSlot` retains cached buffers/offscreen outputs even when `draw()` fails mid-frame.

- [x] **Step 1:** Add RED tests in `engine/runtime/render/pipeline/tests/extensions.rs` and `post_stack.rs` verifying: (a) a custom `FeatureExtensions` feature allocates its own keyed history via `graph.history_slot(view_key, "ext_temporal", ExactMatch)`, reads it on frame 2, and has it retired when the view departs; (b) simulating an error during a frame build leaves `FrameSlot`'s cached offscreen outputs intact on the next successful frame without leaking or corrupting history; (c) steady-state `ShadowMap` stays 0-pass while all forward/planar/post consumers still sample `ShadowAtlas` through RG tokens. Run `cargo test -p falx-runtime` to confirm RED.
- [x] **Step 2:** Introduce structured `ViewPreparedData` (`ShadowPrepared`, `PlanarPrepared`, `ForwardPrepared`, `PostPrepared`) on `ViewBuildContext`, remove flat `shadow_view` / `history_slots` / `animation_seconds` fields, read `FrameGlobals` from root `Blackboard` (passing `&FrameGlobals` into `PipelineExecEnv` instead of duplicating fields), move cross-feature view preparation (`post` jitter/history/plan, `planar` capture culling, unified `forward`/shadow/planar draw preparation) into explicit `prepare_view(...)` invoked before `Recipe::build_view`, replace `PbrRenderer::history_slots` with `graph.history_slot` + `rg_cache.retire_missing_view_histories`, and replace `std::mem::take` on `self.frames[slot_idx]` with an error-safe restore guard.
- [x] **Step 3:** Run `cargo test -p falx-runtime` and `cargo check --target wasm32-unknown-unknown -p falx-editor` in `.worktree/rendergraph-hardening`; verify all tests pass with 0 failures and 0 warnings in modified code.
- [x] **Step 4:** Run `git-workflow checkpoint` in `.worktree/rendergraph-hardening` staging only Task 5 files.

---

### Task 6: Architecture Wiki Update, Full Regression, Editor Build & Live Browser Verification

**Files:**
- Modify: `docs/wiki/engine/architecture.md`

**Acceptance:** `docs/wiki/engine/architecture.md` accurately documents the explicit `ViewPrepare` phase, structured `ViewBuildContext`, generic keyed `HistoryRegistry`, cross-frame `FrameBindGroupCache`, `RgPassResources` split-borrow, and `ShadowAtlas` persistent RG integration; full `cargo test -p falx-runtime`, `cargo check --target wasm32-unknown-unknown -p falx-editor`, `falx-cli build`, and headless Edge Playwright verification of `college-office` (Timeline Matrix, DAG, Resource Pool) all succeed with 0 errors.

- [x] **Step 1:** Update `docs/wiki/engine/architecture.md` RenderGraph / Features / Pipeline sections to reflect the finalized architecture.
- [x] **Step 2:** Run full verification inside `.worktree/rendergraph-hardening`: `cargo test -p falx-runtime`, `cargo check --target wasm32-unknown-unknown -p falx-editor`, and build `dist/editor` + run headless Edge Playwright verification on `college-office` confirming 0 page errors and accurate RenderGraph Timeline/DAG/ResourcePool views.
- [x] **Step 3:** Run `git-workflow checkpoint` for `docs/wiki/engine/architecture.md` and plan checkbox completion, then run `git-workflow finalize` (`complete`) to push `rendergraph-hardening`, merge into `main`, push & verify remote `main` SHA, and clean up the worktree and task branch.
