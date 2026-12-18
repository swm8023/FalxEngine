# RenderGraph Unified Markers & Hierarchical Scopes Implementation Plan

> **For agentic workers:** REQUIRED SKILL: Use implement to execute this plan task-by-task. Respect the handed-off git_state: inherit prepared, otherwise prepare; use git-workflow for checkpoint/finalize. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Unify RenderGraph pass names and hierarchical `RgScope` markers as a single source of truth that automatically drives CPU Profiler nested scopes, GPU Profiler derived scope spans, and RenderDoc/RHI debug groups, while cleaning up built-in pipeline scopes and pass names.
**Scope Source:** `docs/scope/2026-12-18-rendergraph-markers.md`
**Architecture:** Extend `RenderGraph` with an RAII `RgScope` guard (non-Blackboard-isolating, sharing `ScopeNode` tree with `with_scope`), add `profiler`-gated `push_debug_group`/`pop_debug_group` on `gpu::CommandEncoder`, `gpu::RenderPass`, and `gpu::ComputePass`, drive all three sinks (RenderDoc, CPU Profiler, GPU `PassProfileMeta` full `/`-joined scope path) via LCA diff during `RenderGraph::Execute`, and derive parent GPU `DerivedSpan` scopes and `depth` in `ProfilerStoreCore`.
**Tech Stack:** Rust (`falx-runtime`, `wgpu 30.0.1`), TypeScript / React / Canvas (`engine/editor/ui/src/panels/profiler`), Cargo tests & Node test runner.
**Verification:** `cargo test --workspace`, `cargo test --workspace --features falx-runtime/profiler`, `node --test engine/editor/ui/src/panels/profiler/profilerCore.test.mjs`, and `npm run build` in `engine/editor/ui`.
---

### Task 1: RHI Debug Group Commands Under `profiler` Feature

**Files:**
- Modify: `engine/runtime/rhi/api/gpu.rs`
- Modify: `engine/runtime/rhi/wgpu/gpu_device.rs`
- Test/Verify: `engine/runtime/rhi/api/gpu.rs` (unit tests)

**Acceptance:** Under `#[cfg(feature = "profiler")]`, `CommandEncoder::push_debug_group` / `pop_debug_group`, `RenderPass::begin_group` / `end_group`, and `ComputePass::begin_group` / `end_group` record structured debug group commands and forward them to `wgpu::CommandEncoder`, `wgpu::RenderPass`, and `wgpu::ComputePass`. Without `profiler`, all debug group variants and methods are compiled out with zero overhead.

- [x] **Step 1:** Add failing unit test in `engine/runtime/rhi/api/gpu.rs` (`#[cfg(feature = "profiler")]`) asserting `CommandEncoder::push_debug_group` / `pop_debug_group`, `RenderPass::begin_group` / `end_group`, and `ComputePass::begin_group` / `end_group` record expected `Command` / `RenderCommand` / `ComputeCommand` sequences. Run `cargo test -p falx-runtime --features profiler rhi::api::gpu` and observe compilation/test failure (RED).
- [x] **Step 2:** Implement `Command::PushDebugGroup(String)` / `Command::PopDebugGroup`, switch `RenderCommand::BeginGroup` / `EndGroup` from `feature = "native-editor"` to `feature = "profiler"`, add `ComputeCommand::BeginGroup(String)` / `EndGroup`, expose corresponding methods on `CommandEncoder`, `RenderPass`, and `ComputePass` under `#[cfg(feature = "profiler")]`, and forward all of them to `wgpu` in `engine/runtime/rhi/wgpu/gpu_device.rs`.
- [x] **Step 3:** Run `cargo test -p falx-runtime --features profiler rhi::api::gpu` and `cargo test -p falx-runtime rhi::api::gpu` (default features, no `profiler`) to verify GREEN and zero-feature compilation.
- [x] **Step 4:** Checkpoint Task 1 via `git-workflow checkpoint`.

### Task 2: `RgScope` RAII Guard & `RenderGraph::Execute` Three-Way Marker Fan-Out

**Files:**
- Modify: `engine/runtime/render/graph/graph.rs`
- Modify: `engine/runtime/render/graph/execute.rs`
- Modify: `engine/runtime/render/graph/tests.rs`
- Test/Verify: `engine/runtime/render/graph/tests.rs`, `engine/runtime/render/graph/graph.rs`

**Acceptance:** `RgScope::new(graph, name)` and `graph.scope(name)` push/pop `ScopeNode` on Drop (including early `?` returns) without isolating `Blackboard`, while `with_scope` retains Blackboard isolation. During `RenderGraph::Execute` with `profiler` enabled, LCA diff drives balanced encoder-level debug groups (skipping root `"Frame"` and culled scopes), omits redundant inner groups on single-pass physical RenderPasses, expands member sub-groups on merged physical RenderPasses, wraps Compute & Copy passes, maintains balanced nested CPU Profiler `ScopeGuard`s (even on `exec_fn` error), and records full `/`-joined LCA scope paths in `PassProfileMeta.group`.

- [ ] **Step 1:** Add failing unit tests in `engine/runtime/render/graph/tests.rs` covering:
  - `RgScope` nesting, automatic Drop closure on early return, and Blackboard visibility (contrast with `with_scope` Blackboard isolation).
  - Under `#[cfg(feature = "profiler")]`: encoder debug group command sequence for nested scopes, culled scopes omitted, single-pass vs merged multi-pass RenderPass deduplication, cross-scope merged RenderPass LCA attribution, Compute & Copy passes, and error-path balance.
  - Under `#[cfg(feature = "profiler")]`: CPU Profiler `FLXPF001` decoded `CpuScopeRecord` hierarchy under `RenderGraph::Execute` with monotonically nested `depth` and balanced cleanup on error.
  - Run `cargo test -p falx-runtime --features profiler render::graph` to verify RED.
- [ ] **Step 2:** Implement `RgScope<'g, 'a, Env>` (`new`, `Deref`, `DerefMut`, `Drop`) and `RenderGraph::scope` in `engine/runtime/render/graph/graph.rs` (re-export from `graph.rs`).
- [ ] **Step 3:** Implement scope ancestor path helpers (`scope_ancestors`, `lca_scope_path`, `format_scope_path` skipping root `0` and sanitizing `/`) and RAII/balanced LCA diff execution synchronizer in `engine/runtime/render/graph/execute.rs` covering RenderDoc/RHI debug groups, CPU Profiler nested `ScopeGuard`s, and `PassProfileMeta.group` full path for Raster, Compute, and Copy passes.
- [ ] **Step 4:** Run `cargo test -p falx-runtime --features profiler render::graph` and `cargo test -p falx-runtime render::graph` (default features) to confirm GREEN.
- [ ] **Step 5:** Checkpoint Task 2 via `git-workflow checkpoint`.

### Task 3: Built-In Pipeline Scope Hierarchy & Pass Naming Cleanup

**Files:**
- Modify: `engine/runtime/render/pipeline/pipeline.rs`
- Modify: `engine/runtime/render/pipeline/composition.rs`
- Modify: `engine/runtime/render/skinning.rs`
- Modify: `engine/runtime/render/features/shadow/shadow.rs`
- Modify: `engine/runtime/render/features/forward/forward.rs`
- Modify: `engine/runtime/render/features/skybox.rs`
- Modify: `engine/runtime/render/features/tonemap.rs`
- Modify: `engine/runtime/render/features/post/post.rs`
- Modify: `engine/runtime/render/features/post/effects.rs`
- Modify: `engine/runtime/render/features/planar/planar.rs`
- Modify: `engine/runtime/render/pipeline/tests/post_stack.rs`
- Test/Verify: `engine/runtime/render/pipeline/` tests, `engine/runtime/render/features/post/tests.rs`

**Acceptance:** View scopes use readable short names without 64-bit `view_key` hashes (e.g., `MainView` for sole present view, `View_0`/`OffscreenView_1` for multi/offscreen views); built-in stages (`Skinning`, `Shadow`, `PrePass`, `PostAO`, `PlanarCaptures`, `Forward`, `PostProcess -> Fog/Temporal/AutoExposure/DepthOfField/MotionBlur/Bloom/LocalExposure/Color/Final`, `ToneMap`) have clean `RgScope`/`with_scope` hierarchy; post-processing `Step` decouples shader `role` from unique PascalCase `pass_name` (e.g. `BloomBright`, `BloomDownQuarter`, `BloomDownEighth`, `BloomUpQuarter`, `BloomUpHalf`, `PostAO`, `PostAODenoise`, `PrePassDepth`, `PrePassVelocity`, etc.).

- [ ] **Step 1:** Run baseline pipeline tests `cargo test -p falx-runtime render::pipeline` and `cargo test -p falx-runtime render::features::post` to confirm current behavior.
- [ ] **Step 2:** Update view scope naming in `pipeline.rs`, add `RgScope` grouping in `skinning.rs`, `shadow.rs`, `forward.rs`, `planar.rs`, `effects.rs`, and decouple `Step.pass_name` from `Step.role` in `post.rs` / `effects.rs` (and `PrePassFeature` pass name in `forward.rs`) so all built-in passes have unique PascalCase names while shader variant lookup continues using `role`.
- [ ] **Step 3:** Update `pipeline.rs` and `post_stack.rs` assertions to verify the new clean view scope names (no raw u64 hash), clean hierarchical scopes, and unique Bloom/Post/PrePass pass names.
- [ ] **Step 4:** Run `cargo test -p falx-runtime render::pipeline` and `cargo test -p falx-runtime --features profiler render::pipeline` to verify GREEN.
- [ ] **Step 5:** Checkpoint Task 3 via `git-workflow checkpoint`.

### Task 4: Frontend GPU Scope Hierarchy Derivation & Timeline Rendering

**Files:**
- Modify: `engine/editor/ui/src/panels/profiler/profilerStoreCore.ts`
- Modify: `engine/editor/ui/src/panels/profiler/ProfilerTimelineCanvas.tsx`
- Modify: `engine/editor/ui/src/panels/profiler/ProfilerAnalysisTabs.tsx`
- Modify: `engine/editor/ui/src/panels/profiler/profilerBinary.ts`
- Modify: `engine/editor/ui/src/panels/profiler/profilerCore.test.mjs`
- Test/Verify: `engine/editor/ui/src/panels/profiler/profilerCore.test.mjs`, `npm run build`

**Acceptance:** `ProfilerStoreCore` parses `/`-separated `group` paths on `gpuScopes` per `(trackId, frameId, submissionId)` in execution order, derives parent `StoredScope` containers (`GPU_SCOPE_FLAG.DerivedSpan`, `depth = 0..k-1`, span `[minStart, maxEnd]`) for contiguous runs, assigns leaf physical passes `depth = k`, keeps non-contiguous repeated scopes separate, feeds accurate hierarchy into `analyzeRange` (Call Tree / Bottom-up / Self Time), and visually distinguishes derived scope bars from leaf GPU pass bars in `ProfilerTimelineCanvas.tsx` and `ProfilerAnalysisTabs.tsx`.

- [ ] **Step 1:** Add failing unit tests in `engine/editor/ui/src/panels/profiler/profilerCore.test.mjs` covering:
  - Multi-level GPU scope path derivation (`MainView/PostProcess/Bloom` -> `MainView` depth 0, `PostProcess` depth 1, `Bloom` depth 2, leaf passes depth 3).
  - Non-contiguous repeated scope runs within the same frame producing separate derived spans.
  - Cross-scope merged physical pass placed under LCA path while retaining `memberPasses`.
  - `analyzeRange` Call Tree nesting & Self Time calculation across derived GPU parent scopes and leaf GPU passes.
  - Run `node --test engine/editor/ui/src/panels/profiler/profilerCore.test.mjs` to confirm RED.
- [ ] **Step 2:** Implement path-stack GPU scope expansion in `profilerStoreCore.ts`, update `ProfilerTimelineCanvas.tsx` styling for `DerivedSpan` bars and tooltip/details in `ProfilerAnalysisTabs.tsx`, and update mock paths in `profilerBinary.ts` to showcase multi-level GPU scopes.
- [ ] **Step 3:** Run `node --test engine/editor/ui/src/panels/profiler/profilerCore.test.mjs` and `npm run build` (TypeScript + Vite build) to verify GREEN.
- [ ] **Step 4:** Checkpoint Task 4 via `git-workflow checkpoint`.

### Task 5: Full Verification, Wiki Update & Git Finalize

**Files:**
- Modify: `docs/wiki/engine/profiler.md`
- Test/Verify: workspace Rust tests (default & `profiler` features), JS tests, UI build, native editor check.

**Acceptance:** All workspace tests pass both with and without `profiler` feature, UI tests and build pass, `docs/wiki/engine/profiler.md` accurately documents the unified RenderGraph marker system and `RgScope`, and `git-workflow finalize` completes cleanly.

- [ ] **Step 1:** Run full verification suite in worktree:
  - `cargo test --workspace`
  - `cargo test --workspace --features falx-runtime/profiler`
  - `node --test engine/editor/ui/src/panels/profiler/profilerCore.test.mjs`
  - `npm run build`
  - Verify `cargo check -p falx-editor-win` (Windows native editor target compiles cleanly).
- [ ] **Step 2:** Update `docs/wiki/engine/profiler.md` to reflect `RgScope`, RenderGraph-driven CPU/GPU/RenderDoc unified markers, `profiler` feature gating for GPU debug groups, and GPU `DerivedSpan` scope hierarchy.
- [ ] **Step 3:** Run `git-workflow checkpoint` for wiki update and `git-workflow finalize` with actual verification results.
