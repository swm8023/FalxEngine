# Volume Hot-Path Performance Optimizations Implementation Plan

> **For agentic workers:** REQUIRED SKILL: Use implement to execute this plan task-by-task. Respect the handed-off git_state: inherit prepared, otherwise prepare; use git-workflow for checkpoint/finalize. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Eliminate the three benchmarked Volume hot-path bottlenecks (`query_readonly_slot` prefix/track reuse, moving local Volume vs static BVH split, and large-scale parallel binding execution) while preserving bit-for-bit numerical equivalence, determinism, and zero external breaking changes.

**Scope Source:** `docs/scope/2027-01-01-volume-perf-followup.md`

**Architecture:** Extend `volume/track.rs` & `volume/evaluate.rs` with read-only `TrackLookup` and direct `GlobalPrefix` single-slot extraction for zero-allocation `query_readonly_slot`/`query_readonly`; upgrade `scene/streaming/volume/index.rs` to an internal static-BVH + dynamic-list dual index with hot-dirty transform/weight incremental refresh and idle demotion; extend `binding/program.rs` & `volume/sampling.rs`/`frame.rs` to run large `BindingTarget` batches over `QueryState::par_iter_mut` + `Parallel<WorkerExecState<C>>` with thread-local `WorkerCache` and deterministic `Entity`-sorted merge.

**Tech Stack:** Rust Edition 2024 (`falx-runtime`), inlined `bevy_ecs` (`QueryState::par_iter_mut`, `summary_tick`, `contiguous_iter`), `falx_runtime::foundation::tasks` (`ComputeTaskPool`, `Parallel`), `smallvec`, `glam`, Windows native & `wasm32-unknown-unknown` Release targets.

**Verification:** `cargo test --workspace --release --locked`, `cargo clippy --workspace --all-targets --release --locked -- -D warnings`, `cargo clippy --target wasm32-unknown-unknown -p falx-web -p falx-editor --release --locked -- -D warnings`, standalone Release M1–M6 benchmark comparison, and `node engine/tools/wiki-tool.mjs validate`.

---

### Task 1: Optimize `query_readonly_slot` and `query_readonly` Prefix, TrackCache, and Scratch Reuse

**Files:**
- Modify: `engine/runtime/volume/track.rs`
- Modify: `engine/runtime/volume/evaluate.rs`
- Modify: `engine/runtime/volume/sampling.rs`
- Test/Verify: `cargo test --release --locked -p falx-runtime --lib volume::`

**Acceptance:** `Volumes::query_slot` and `Volumes::query` match full evaluation within `< 1e-6` across multi-weather, 24h animated tracks, custom masks, overrides, and local hits/misses with zero `VolumeStats` mutation, reusing consumer `GlobalPrefix`, read-only `TrackCache`, and thread-local `ReadonlyScratch` without heap-allocating `TrackCache` or temporary `SlotGlobalPrefix`.

- [ ] **Step 1:** Add unit tests in `engine/runtime/volume/frame_tests/gameplay.rs` (or `evaluate.rs`/`sampling.rs` tests) asserting equivalence between `Volumes::query_slot`, `Volumes::query`, and `Volumes::trace_at` across animated multi-weather local hits, misses, custom layer masks, overrides, and confirming `VolumeStats` remains unchanged before and after read-only queries. Run `cargo test --release --locked -p falx-runtime --lib volume::` to verify baseline passes.
- [ ] **Step 2:** Add `TrackCache::get(data_revision, index, hour)` and `TrackCache::merge_from(&mut self, other: &TrackCache)` in `engine/runtime/volume/track.rs`, plus `CompiledTrack::sample_at(hour)` helper for read-only misses.
- [ ] **Step 3:** Introduce `TrackLookup<'a>` (`Mut(&'a mut TrackCache)` / `ReadOnly(&'a TrackCache)`) and `Evaluator::new_readonly` in `engine/runtime/volume/evaluate.rs`, plus `evaluate_slot_from_group_prefix_indexed` (extracts `slot.index` from `&GlobalPrefix` into stack `InlineBranches<State>` without cloning `GlobalPrefix` or `WeatherWeights`) and `evaluate_slot_globals_and_locals_indexed` (single-pass globals + locals fallback without temporary `SlotGlobalPrefix`).
- [ ] **Step 4:** Update `Inputs::query_readonly` and `Inputs::query_readonly_slot` in `engine/runtime/volume/sampling.rs` to use `thread_local!` `RefCell<ReadonlyScratch>` (with safe `try_borrow_mut()` fallback), `Evaluator::new_readonly(&g.table, &cache.tracks, ...)`, consumer `cache.get_global_prefix(group_id, mask)` fast path, and direct two-stage single-slot fallback.
- [ ] **Step 5:** Run `cargo test --release --locked -p falx-runtime --lib volume::` and confirm all existing and new tests pass with zero warnings.
- [ ] **Step 6:** Git checkpoint via `git-workflow` for Task 1 files (`engine/runtime/volume/{track,evaluate,sampling}.rs` and tests); record commit hash + subject.

---

### Task 2: Split Dynamic Moving Local Volumes from Static BVH with Incremental Refresh

**Files:**
- Modify: `engine/runtime/scene/streaming/volume/index.rs`
- Test/Verify: `cargo test --release --locked -p falx-runtime --lib volume`

**Acceptance:** Moving one or a few local Volumes updates `Index` in place via `DirtyQueries` hot path with zero static BVH rebuilds (`Index::rebuilds` unchanged), preserves exact `VolumeSortKey` order across `query_locals_into` and `trace_candidates`, falls back to full rebuild on structural/priority/enabled/invalid changes, builds a secondary `dynamic_tree` when dynamic count `> 64`, and demotes idle dynamic Volumes back to `static_tree` after `60` stationary frames.

- [ ] **Step 1:** Add focused unit tests in `engine/runtime/scene/streaming/volume/index.rs` (or `volume/frame_tests/`) verifying: (a) moving 1 local Volume among many keeps `Index::rebuilds` constant while returning exact updated weights and `VolumeSortKey` ordering vs a freshly built index; (b) `trace_candidates` matches `query_locals_into` for mixed static + dynamic Volumes; (c) changing `priority`, `enabled`, `weight = 0`, or adding/removing a Volume triggers structural rebuild; (d) stopping a moving Volume for `>= 60` frames demotes it back to `static_tree`; (e) moving `> 64` dynamic Volumes engages `dynamic_tree` cleanly. Confirm the zero-rebuild assertion fails on current code (RED).
- [ ] **Step 2:** Split `DirtyQueries` in `engine/runtime/scene/streaming/volume/index.rs` into structural dirty signals vs hot-column dirty signals (`transforms` & `volumes` when counts are unchanged) and add contiguous row-scanning queries for `WorldTransform` and `Volume`.
- [ ] **Step 3:** Upgrade `Index` in `engine/runtime/scene/streaming/volume/index.rs` to hold `static_tree: SpatialIndex<usize>`, `is_dynamic: Vec<bool>`, `dynamic_locals: Vec<DynamicLocal>`, `dynamic_pos: HashMap<usize, usize>`, `dynamic_tree: SpatialIndex<usize>`, `dynamic_tree_dirty: bool`, and `#[cfg(test)] pub(crate) dynamic_updates: usize`. Implement hot refresh, automatic promotion on first move, idle frame counter & batch demotion, and unified `query_locals_into` + `trace_candidates`.
- [ ] **Step 4:** Run `cargo test --release --locked -p falx-runtime --lib volume` and confirm all RED tests turn GREEN with zero regressions.
- [ ] **Step 5:** Git checkpoint via `git-workflow` for Task 2 files (`engine/runtime/scene/streaming/volume/index.rs` and tests); record commit hash + subject.

---

### Task 3: Parallelize Large-Scale Binding Execution with Deterministic Merge

**Files:**
- Modify: `engine/runtime/binding/program.rs`
- Modify: `engine/runtime/volume/sampling.rs`
- Modify: `engine/runtime/volume/frame.rs`
- Test/Verify: `cargo test --release --locked -p falx-runtime --lib binding::` and `cargo test --release --locked -p falx-runtime --lib volume::`

**Acceptance:** When `all(not(target_arch = "wasm32"), feature = "multi_threaded")`, `ComputeTaskPool::get().thread_num() > 1`, and matched binding entities meet `PARALLEL_THRESHOLD`, `TypedTargetAdapter<C>::execute` evaluates and updates existing `Resolved<C>` in parallel via `QueryState::par_iter_mut` + `Parallel<WorkerExecState<C>>`, merges `VolumeStats`, lightweight global/track cache entries, and `Entity`-sorted structural updates/committed/errors deterministically, matching single-threaded execution bit-for-bit; small batches and `wasm32` stay on the serial fast path.

- [ ] **Step 1:** Add multi-threaded deterministic equivalence tests in `engine/runtime/binding/program.rs` and `engine/runtime/volume/frame_tests/` covering `>= 512` bound entities across `World`/`Self`/`Anchor`, `Multiply`/`Override`/`Lerp` (both linear affine `f32`/`Color` and non-linear `Quat`), initial `Resolved<C>` insertion, in-place overwrite, removal on zero contribution, orphan `Bound<C>` cleanup, and validation errors — comparing parallel execution against serial reference output for exact equality of components, `committed`, and `errors`. Run baseline tests to establish pre-change behavior.
- [ ] **Step 2:** Implement `WorkerCache` (holding private `QueryScratch`, `global_hits`, local `TrackCache` backed by shared `&Cache::tracks`, local prefix/global/local slot & affine maps, and local `VolumeStats`) plus `Inputs::sample_slot_worker`, `Inputs::sample_affine_worker`, and `Cache::merge_worker` (merging global prefixes, global slots/affines, and tracks without rehashing 10k unique local points) in `engine/runtime/volume/sampling.rs`.
- [ ] **Step 3:** Extend `BindingSampler` in `engine/runtime/binding/program.rs` with optional parallel worker execution support (`ParallelBindingContext` trait + `parallel_context(&self)` / `merge_worker_context`), defaulting to `None` so existing mock samplers keep compiling unchanged; implement it on `FrameSampler` in `engine/runtime/volume/frame.rs`.
- [ ] **Step 4:** Add `execute_parallel_with_query` using `QueryState::par_iter_mut` + `Parallel<WorkerExecState<C>>` gated by `#[cfg(all(not(target_arch = "wasm32"), feature = "multi_threaded"))]` and `PARALLEL_THRESHOLD` in `engine/runtime/binding/program.rs`, ensuring `structural`, `committed`, and `errors` are merged and sorted by `Entity` before applying mutations.
- [ ] **Step 5:** Run `cargo test --release --locked -p falx-runtime --lib binding::` and `cargo test --release --locked -p falx-runtime --lib volume::` and confirm all parallel equivalence and existing regression tests pass.
- [ ] **Step 6:** Git checkpoint via `git-workflow` for Task 3 files (`engine/runtime/binding/program.rs`, `engine/runtime/volume/{sampling,frame}.rs`, and tests); record commit hash + subject.

---

### Task 4: Large-Scale Release Benchmarks, Threshold Tuning, and Full Dual-Target Verification

**Files:**
- Modify: `engine/runtime/binding/program.rs` (only if benchmark evidence shows a better `PARALLEL_THRESHOLD`)
- Test/Verify: `cargo test --workspace --release --locked`, `cargo clippy --workspace --all-targets --release --locked -- -D warnings`, `cargo clippy --target wasm32-unknown-unknown -p falx-web -p falx-editor --release --locked -- -D warnings`

**Acceptance:** Release M6 `query_slot` 100% local hit p50 `< 1.0 µs`, M4-A 1,000V moving-1-Volume p50 `< 100 µs`, M4-B 10,000L `Self Inside` p50 `< 3,000 µs` (`>= 3×` speedup), M1/M2/M5 show zero regression, temporary `build/verification/volume-perf-followup-bench/` is deleted, and full workspace Release tests plus native and `wasm32` clippy pass with zero warnings.

- [ ] **Step 1:** Build Release `falx-runtime` in `.worktree/volume-perf-followup` via `cargo build --release --locked -p falx-runtime --lib` and run the standalone M1/M2/M4-A/M4-B/M5/M6 Release benchmark in `build/verification/volume-perf-followup-bench/`. Record all p50/p95/mean numbers and `VolumeStats` against the pre-optimization baseline.
- [ ] **Step 2:** Verify `PARALLEL_THRESHOLD` across 200L, 500L (M1), 1,000L, 5,000L, and 10,000L; if tuning improves M1/M4-B without hurting small scenes, apply adjustment, re-measure, and checkpoint.
- [ ] **Step 3:** Remove `build/verification/volume-perf-followup-bench/` completely so no temporary verification files remain.
- [ ] **Step 4:** Run full verification commands inside `.worktree/volume-perf-followup`:
  - `cargo test --workspace --release --locked`
  - `cargo clippy --workspace --all-targets --release --locked -- -D warnings`
  - `cargo clippy --target wasm32-unknown-unknown -p falx-web -p falx-editor --release --locked -- -D warnings`
  Verify all exit 0 with zero failures and zero warnings.
- [ ] **Step 5:** Git checkpoint via `git-workflow` if any tuning edits occurred during Task 4; otherwise record skipped checkpoint (no code changes).

---

### Task 5: Sync Project Wiki and Finalize Git Workflow

**Files:**
- Modify: `docs/wiki/engine/volume-and-binding.md`
- Test/Verify: `node engine/tools/wiki-tool.mjs validate`

**Acceptance:** `docs/wiki/engine/volume-and-binding.md` accurately documents the read-only slot prefix & `TrackCache` reuse, dual static-BVH/dynamic-list spatial index, and multi-threaded `par_iter_mut` large-scale binding execution, passes `wiki-tool.mjs validate`, and the branch passes `git-workflow` `finalize`.

- [ ] **Step 1:** Update `docs/wiki/engine/volume-and-binding.md` hot-path optimization bullets to reflect the three implemented optimizations concisely and accurately.
- [ ] **Step 2:** Run `node engine/tools/wiki-tool.mjs validate` (inside `.worktree/volume-perf-followup`) and confirm exit 0 with zero broken links or formatting errors.
- [ ] **Step 3:** Git checkpoint via `git-workflow` for `docs/wiki/engine/volume-and-binding.md` and plan checkbox updates; then execute `git-workflow` `finalize` (`complete`) to sync/rebase, push, merge into clean `main`, push `main`, and clean up the worktree and feature branch.
