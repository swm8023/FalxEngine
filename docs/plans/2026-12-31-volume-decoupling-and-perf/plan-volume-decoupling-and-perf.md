# Volume Decoupling, Modular Post-Process, and Hot-Path Performance Implementation Plan

> **For agentic workers:** REQUIRED SKILL: Use implement to execute this plan task-by-task. Respect the handed-off git_state: inherit prepared, otherwise prepare; use git-workflow for checkpoint/finalize. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Decouple concrete engine systems from `volume` and `binding`, split post-processing into 7 quality settings plus 8 modular Volume groups without legacy baseline bridging, eliminate dual-pass `Pose` and `light_scale` hacks, and accelerate hot-path Volume/TOD interpolation with verified before-vs-after Release benchmarks.

**Scope Source:** `docs/scope/2026-12-31-volume-decoupling-and-perf.md`

**Architecture:** `engine/runtime/volume/` becomes a pure spatial/time/weather parameter field with `Copy` internal samples, sparse compiled profiles, separated `layout_generation`/`data_revision`, single-slot and affine linear evaluation, and dirty-driven index/cache updates. `engine/runtime/binding/` uses a type-erased `TargetRegistry` with `BindingTarget::default_sample_mode`, compact targets, cached `QueryState`, and in-place `Resolved<C>` updates, while `environment/render_params/`, `scene/`, `render/`, `gameplay/`, `tools/`, and `editor/` register and consume their own groups and targets cleanly.

**Tech Stack:** Rust (`falx-runtime`, `falx-build`, `falx-editor`, `falx-cli`, `bevy_ecs`, `glam`, `serde`), TypeScript/React (`engine/editor/ui`), Node test runner, Cargo Release (`--release --locked`).

**Verification:** `cargo test --workspace --release --locked`, `cargo clippy --workspace --all-targets --release --locked -- -D warnings`, `cargo clippy --target wasm32-unknown-unknown -p falx-web -p falx-editor --release --locked -- -D warnings`, `node --test engine/editor/ui/src/core/volume*.test.mjs`, and Release before-vs-after benchmark comparison against commit `de4f9de`.

---

### Task 1: Baseline Release Benchmark & Core `volume` Data Structure Optimization

**Files:**
- Modify: `engine/runtime/volume/value.rs`
- Modify: `engine/runtime/volume/table.rs`
- Modify: `engine/runtime/volume/track.rs`
- Modify: `engine/runtime/volume/evaluate.rs`
- Modify: `engine/runtime/volume/overrides.rs`
- Modify: `engine/runtime/volume/tests.rs`
- Modify: `engine/runtime/fileloader/volume.rs`
- Modify: `engine/runtime/fileloader/volume/residency.rs`
- Modify: `engine/runtime/fileloader/volume/tests.rs`
- Test/Verify: `cargo test -p falx-runtime --lib --release --locked volume::tests`

**Acceptance:** `Sample` is `Copy` (enum index `u16`, zero `String` allocation during evaluation); `CompiledTable` separates `layout_generation` from `data_revision` so profile-only reloads keep `layout_generation` stable; `CompiledProfile` uses sparse enabled field lists; `Evaluator` supports single-slot evaluation, linear affine evaluation (`keep * base + accum`), and single-field filtered tracing; before-refactoring Release benchmark baseline is captured on this worktree.

- [x] **Step 1:** Build `falx-runtime` in `--release --locked` inside `.worktree/volume-decoupling-and-perf` and run a self-contained Release baseline benchmark driver in `build/verification/volume-perf/` recording baseline p50/p95 numbers for all spec scenarios (1k static Volumes, 500V with/without Pose Sun, open-world TOD 100V+200L+Sun+2Cam, 10k static/animated World lights, 1k Self lights inside/outside locals, 1k distinct-base World Override lights, 500 cross-cell soft-ref bindings, weather transition cache invalidation, and Cell-mount profile reload rebind count).
- [x] **Step 2:** Refactor `engine/runtime/volume/value.rs` so `Sample::Discrete` stores `Bool(bool) | Enum(u16) | Resource(AssetUid)` (making `Sample` `Copy` with zero heap allocation), converting to/from `FieldDefinition::choices` only at compile and publish boundaries.
- [x] **Step 3:** Refactor `engine/runtime/volume/table.rs`, `track.rs`, `fileloader/volume.rs`, and `fileloader/volume/residency.rs` to split `layout_generation` vs `data_revision` (reusing `layout_generation` when `compile_with_previous` sees matching group layouts), store sparse enabled fields `Vec<(u16, Input)>` + disabled set in `CompiledProfile`, and compute per-group `has_tracks` and `has_variants` metadata.
- [x] **Step 4:** Refactor `engine/runtime/volume/evaluate.rs` and `overrides.rs` to iterate sparse enabled fields, validate only `contributed` fields on `finish`, add `AffineSample` + `evaluate_slot` + `evaluate_slot_affine`, and support optional single-slot filtering on `traced`.
- [x] **Step 5:** Add unit tests in `engine/runtime/volume/tests.rs` and `engine/runtime/fileloader/volume/tests.rs` verifying `Copy` enum sampling, sparse evaluation, `evaluate_slot_affine` numerical equivalence (`<= 1e-5`), single-slot trace filtering, and stable `layout_generation` across profile-only reloads.
- [x] **Step 6:** Run `cargo test -p falx-runtime --lib --release --locked volume::tests` and `cargo test -p falx-runtime --lib --release --locked fileloader::volume::tests`; confirm all tests pass.
- [x] **Step 7:** Git checkpoint via `git-workflow` for Task 1 files; record commit hash and subject.

---

### Task 2: Dirty-Driven Spatial `Index`, Fast `MountedFiles` Soft-Ref Lookup, and Zero-Alloc `sampling::Cache`

**Files:**
- Modify: `engine/runtime/scene/streaming/level.rs`
- Modify: `engine/runtime/scene/streaming/volume/index.rs`
- Modify: `engine/runtime/scene/streaming/volume.rs`
- Modify: `engine/runtime/volume/sampling.rs`
- Test/Verify: `cargo test -p falx-runtime --lib --release --locked scene::streaming::volume`

**Acceptance:** `Index::refresh` skips static frames in `O(1)` using ECS change detection, flattens weather variants without per-frame `format!` labels, and populates caller-owned scratch buffers with zero heap allocations; `MountedFiles` exposes `mount_revision` and `(Option<Entity>, u32) -> Entity` lookup; `sampling::Cache` reuses global snapshots when `Self` points hit zero local volumes, shares affine samples across distinct entity bases, and invalidates per-group by `has_tracks` / `has_variants`.

- [x] **Step 1:** Update `engine/runtime/scene/streaming/level.rs` to add monotonic `mount_revision: u64` and a reverse map `(Option<Entity>, u32) -> Entity` maintained on mount/unmount/forget so `resolve_instance_path` avoids scanning all mounted cells linearly.
- [x] **Step 2:** Update `engine/runtime/scene/streaming/volume/index.rs` to store flattened `Box<[(Box<str>, AssetUid)]>` weather variants, drop eager `label: String` formatting, add ECS dirty-query gating (`Changed<Volume/VolumeShape/WorldTransform/VolumeProfileBinding/StreamingActivity>` + `RemovedComponents<Volume>` + `mount_revision`), and add `candidates_into` using reusable scratch vectors.
- [x] **Step 3:** Update `engine/runtime/volume/sampling.rs` to add reusable scratch buffers on `Cache`, a fast global-snapshot path when filtered local candidates are empty, `Base::Affine(Slot<Value>)` caching without entity base bits, single-slot sampling helpers, and per-group fine-grained cache invalidation for weather and TOD tracks.
- [x] **Step 4:** Add/update tests in `engine/runtime/scene/streaming/volume.rs` and `engine/runtime/scene/streaming/level_tests.rs` verifying dirty-skip refresh, `mount_revision` increments, and reverse-index resolution across repeated mounts/unmounts.
- [x] **Step 5:** Run `cargo test -p falx-runtime --lib --release --locked scene::streaming` and verify all tests pass.
- [x] **Step 6:** Git checkpoint via `git-workflow` for Task 2 files; record commit hash and subject.

---

### Task 3: Decouple `binding` Core via Type-Erased `TargetRegistry`, Compact `Graph`, and In-Place `Resolved<C>`

**Files:**
- Modify: `engine/runtime/binding/mod.rs`
- Modify: `engine/runtime/binding/program.rs`
- Modify: `engine/runtime/binding/graph.rs`
- Modify: `engine/runtime/binding/declaration.rs`
- Modify: `engine/runtime/binding/tests.rs`
- Create: `engine/runtime/scene/components/volume_bindings.rs`
- Modify: `engine/runtime/scene/components/components.rs`
- Modify: `engine/runtime/scene/components/core.rs`
- Modify: `engine/runtime/macros/component/lib.rs` (if needed for default sample mode hook)
- Test/Verify: `cargo test -p falx-runtime --lib --release --locked binding::tests`

**Acceptance:** `engine/runtime/binding/` has zero non-test imports of `Light`, `LightKind`, `Environment`, `Pose`, or `hierarchy`; `TargetRegistry` registers arbitrary `BindingTarget` types dynamically; `BindingTarget::default_sample_mode` handles directional light defaulting to `World` from `scene/components/`; `Graph` uses compact target storage, `mount_revision` gating, and `layout_generation` invalidation; `execute` uses cached `QueryState`, affine single-slot sampling, dirty skipping with `Changed<C>`, and in-place `Resolved<C>` mutation without `modulate`.

- [x] **Step 1:** Move `LightProfile` and `validate_light`/`validate_environment`/`validate_transform` out of `engine/runtime/binding/builtins.rs` into `engine/runtime/scene/components/volume_bindings.rs` (re-exporting/registering from scene components while removing concrete component imports from `binding/`).
- [x] **Step 2:** Extend `BindingTarget` in `engine/runtime/binding/program.rs` with `fn default_sample_mode(&self) -> VolumeSampleMode` (overridden by `Light` for `LightKind::Directional`), remove the `modulate` closure from `execute`, switch linear `Override`/`Lerp` instructions to affine single-slot evaluation (no `Baseline::clone`), cache `QueryState`, skip clean targets while honoring `Changed<C>`, and mutate existing `Resolved<C>` in-place.
- [x] **Step 3:** Implement type-erased `TargetAdapter` + `TargetRegistry` in `engine/runtime/binding/program.rs` and refactor `engine/runtime/binding/graph.rs` to eliminate `POSE`/`LIGHT`/`ENV` bitmasks, `Target.pose`/`Target.other` dual split, and concrete component fields, using compact target storage, `mount_revision` + `StreamingActivity` gating for `addresses`, and `layout_generation` for `ProgramCache` invalidation.
- [x] **Step 4:** Add a custom test `BindingTarget` component in `engine/runtime/binding/tests.rs` proving arbitrary component registration and execution without touching `binding/` internals, plus tests for affine `Override`/`Lerp`, `Changed<C>` recomputation, and in-place `Resolved<C>` updates.
- [x] **Step 5:** Run `cargo test -p falx-runtime --lib --release --locked binding::tests` and verify all tests pass.
- [x] **Step 6:** Git checkpoint via `git-workflow` for Task 3 files; record commit hash and subject.

---

### Task 4: Decouple `volume` Core, Single-Pass `Volumes::update`, Post-Publish `propagate_resolved_poses`, and Drop `light_scale`

**Files:**
- Modify: `engine/runtime/volume/mod.rs`
- Modify: `engine/runtime/volume/assets.rs`
- Modify: `engine/runtime/volume/commands.rs`
- Modify: `engine/runtime/volume/frame.rs`
- Modify: `engine/runtime/gameplay/volume_api.rs`
- Modify: `engine/runtime/scene/hierarchy.rs`
- Modify: `engine/runtime/application/world_frame.rs`
- Test/Verify: `cargo test -p falx-runtime --lib --release --locked volume::frame_tests`

**Acceptance:** `engine/runtime/volume/` production code contains zero imports of `Light`, `Environment`, `Pose`, `PostProcessSettings`, `GlobalRenderParams`, `Camera`, `hierarchy`, or `light_scale`; `Volumes` runs a single unified pass with one `Index` and one `Cache`; `Assets::sync` uses dirty checks; `hierarchy::propagate_resolved_poses` runs as an independent post-publish system gated on `Changed<Resolved<Pose>>` / `RemovedComponents<Resolved<Pose>>`; `GameplayContext::volume_query` reuses the published frame cache via single-slot sampling and `volume_light_scale` is removed.

- [ ] **Step 1:** Remove `light_scale` / `set_light_scale` / `light_scales` from `engine/runtime/volume/commands.rs` and `volume_light_scale` from `engine/runtime/gameplay/volume_api.rs`; update `volume_query` to call single-slot cached read-only query on `Volumes`.
- [ ] **Step 2:** Strip `PostProcessSlots` / `GlobalRenderSlots` from `engine/runtime/volume/assets.rs` (keeping only generic `defaults`, `animated`, `weather_variants` on `Slots`) and gate `Assets::sync` with ECS change detection + watched weather keys change check.
- [ ] **Step 3:** Refactor `engine/runtime/volume/frame.rs` to remove `pose_index`, `pose_cache`, `post`, `globals`, `effective_globals`, and all concrete system imports; expose generic world/view group subscription & sampling hooks and run all registered `TargetRegistry` adapters in one pass.
- [ ] **Step 4:** Update `engine/runtime/scene/hierarchy.rs` and `engine/runtime/application/world_frame.rs` to replace `pose_roots`/`pose_matrices(..., false)` with a standalone `propagate_resolved_poses` system immediately after `publish_volumes` that updates subtrees only when `Resolved<Pose>` changed or was removed.
- [ ] **Step 5:** Verify zero concrete-system couplings via `rg` across non-test `engine/runtime/volume/` and `engine/runtime/binding/`, and run `cargo test -p falx-runtime --lib --release --locked volume::` (after aligning affected frame tests in Task 5 if cross-dependent, or keeping temporary shim tests green first).
- [ ] **Step 6:** Git checkpoint via `git-workflow` for Task 4 files; record commit hash and subject.

---

### Task 5: Split `RenderQualitySettings` (7 Fields) & 8 Modular Post-Process Volume Groups

**Files:**
- Modify: `engine/runtime/render/post_process.rs`
- Modify: `engine/runtime/render/render.rs`
- Modify: `engine/runtime/environment/render_params.rs`
- Modify: `engine/runtime/environment/render_params/post_process.rs`
- Modify: `engine/runtime/environment/render_params/view.rs`
- Modify: `engine/runtime/environment/render_params/tests.rs`
- Modify: `engine/runtime/fileloader/volume.rs`
- Modify: `engine/runtime/fileloader/cooked.rs`
- Modify: `engine/runtime/fileloader/world_format.rs`
- Modify: `engine/runtime/fileloader/cloud.rs`
- Modify: `engine/runtime/fileloader/native_stream.rs`
- Modify: `engine/runtime/fileloader/release.rs`
- Modify: `engine/runtime/fileloader/ui_asset.rs`
- Modify: `engine/runtime/scene/scene.rs`
- Modify: `engine/runtime/scene/streaming/cell_install.rs`
- Modify: `engine/runtime/scene/streaming/level.rs`
- Modify: `engine/runtime/application/application.rs`
- Modify: `engine/runtime/application/commands.rs`
- Modify: `engine/runtime/application/systems.rs`
- Modify: `engine/runtime/application/browser.rs`
- Modify: `engine/tools/resource-build/project.rs`
- Modify: `engine/tools/resource-build/cook/map.rs`
- Modify: `engine/tools/resource-build/volume.rs`
- Modify: `engine/runtime/volume/frame_tests.rs`
- Modify: `engine/runtime/volume/frame_tests/gameplay.rs`
- Modify: `engine/runtime/render/sync/volume_tests.rs`
- Test/Verify: `cargo test -p falx-runtime --release --locked` and `cargo test -p falx-build --release --locked`

**Acceptance:** `RenderQualitySettings` holds the 7 quality/pipeline fields and tolerantly parses legacy `[post_process]` tables ignoring old atmosphere keys; 8 independent Volume groups (`fog`, `exposure`, `color_grading`, `bloom`, `dof`, `lens`, `ao`, `ssr`) cover the remaining 65 fields with zero overlap or omission; per-module cross-field validation rolls back only the failing pair to module defaults; `ao`/`ssr`/`motion_blur` toggles gate their appearance groups; `ViewLimits` remains enforced; legacy `world.post_process` baseline bridging is removed.

- [ ] **Step 1:** Add `RenderQualitySettings` (7 fields: `taa`, `history_weight`, `taa_reactivity`, `ao`, `ao_full_res`, `ssr`, `motion_blur`, tolerant serde without `deny_unknown_fields`, validation, and `apply_to(&PostProcessSettings)`) in `engine/runtime/render/post_process.rs` and export from `render.rs`.
- [ ] **Step 2:** Rewrite `engine/runtime/environment/render_params/post_process.rs`, `view.rs`, and `render_params.rs` to define the 8 modular Volume groups (`fog`, `exposure`, `color_grading`, `bloom`, `dof`, `lens`, `ao`, `ssr`), register their view subscriptions with `Volumes`, assemble `ViewPostProcess` from `RenderQualitySettings` + 8 module snapshots + per-module constraint rollback + `ViewLimits`, and keep `effective_global_params` applying contributed `global_render_params` fields over `world.global_params`.
- [ ] **Step 3:** Update `fileloader/`, `scene/`, `application/`, and `tools/resource-build/project.rs` + `cook/map.rs` to replace legacy 72-field `post_process` baselines with `RenderQualitySettings`, ensuring legacy `settings/render.toml` files with extra atmosphere keys parse without error.
- [ ] **Step 4:** Update `engine/runtime/environment/render_params/tests.rs`, `volume/frame_tests.rs`, `volume/frame_tests/gameplay.rs`, `render/sync/volume_tests.rs`, and `tools/resource-build/` tests to cover all 8 groups, tolerant `render.toml` parsing, single-group TOD cache isolation, Cell-mount zero-rebind, and gameplay base `Light.intensity` editing.
- [ ] **Step 5:** Run `cargo test -p falx-runtime --release --locked` and `cargo test -p falx-build --release --locked`; confirm every test passes.
- [ ] **Step 6:** Git checkpoint via `git-workflow` for Task 5 files; record commit hash and subject.

---

### Task 6: Update Editor (Rust Service + React UI), CLI, and End-to-End Tooling

**Files:**
- Modify: `engine/editor/service/editor_service.rs`
- Modify: `engine/editor/service/editor_changes.rs`
- Modify: `engine/editor/service/volume/debug.rs`
- Modify: `engine/editor/service/volume/tests.rs`
- Modify: `engine/editor/project/project.rs`
- Modify: `engine/editor/web/editor_web.rs`
- Modify: `engine/launchers/editor-win/commands.rs`
- Modify: `engine/tools/cli/project_server/volume_tests.rs`
- Modify: `engine/tools/volume-system/project.mjs`
- Modify: `engine/tools/volume-system/probe.rs`
- Modify: `engine/tools/volume-system/edit.mjs`
- Modify: `engine/tools/volume-system/legacy.mjs`
- Modify: `engine/editor/ui/src/core/postProcess.ts`
- Modify: `engine/editor/ui/src/core/types.ts`
- Modify: `engine/editor/ui/src/core/editorStore.ts`
- Modify: `engine/editor/ui/src/core/mockBridge.ts`
- Modify: `engine/editor/ui/src/panels/RenderSettingsPanel.tsx`
- Modify: `engine/editor/ui/src/panels/volume/Debugger.tsx`
- Modify: `engine/editor/ui/src/core/volumeAuthoring.test.mjs`
- Test/Verify: `cargo test --workspace --release --locked`, `cargo clippy --workspace --all-targets --release --locked -- -D warnings`, `cargo clippy --target wasm32-unknown-unknown -p falx-web -p falx-editor --release --locked -- -D warnings`, `node --test engine/editor/ui/src/core/volume*.test.mjs`

**Acceptance:** Editor `RenderSettingsPanel` exposes only rendering path and the 7 quality/pipeline settings (undo/redo preserved); Volume Debugger supports all 8 modular post-process groups with `ViewLimits` adjustments and single-field trace filtering; entire Rust workspace and wasm32 targets compile and pass tests and strict clippy with zero warnings; UI Volume unit tests pass.

- [ ] **Step 1:** Update `engine/editor/service/` (`editor_service.rs`, `editor_changes.rs`, `volume/debug.rs`, `volume/tests.rs`), `editor/project/project.rs`, `editor/web/`, and `launchers/editor-win/` to use `RenderQualitySettings`, recognize all 8 post-process groups in Debugger traces, and use single-field filtered tracing when `field` is specified.
- [ ] **Step 2:** Update `engine/editor/ui/src/` (`core/postProcess.ts`, `core/types.ts`, `core/editorStore.ts`, `core/mockBridge.ts`, `panels/RenderSettingsPanel.tsx`, `panels/volume/Debugger.tsx`, `core/volumeAuthoring.test.mjs`) to reflect the 7 quality settings and 8 modular Volume post-process groups.
- [ ] **Step 3:** Update `engine/tools/cli/project_server/volume_tests.rs` and `engine/tools/volume-system/` (`project.mjs`, `probe.rs`, `edit.mjs`, `legacy.mjs`) for modular post-process groups (`fog`, `dof`, etc.) and base-intensity light switching.
- [ ] **Step 4:** Run `cargo test --workspace --release --locked`, `cargo clippy --workspace --all-targets --release --locked -- -D warnings`, `cargo clippy --target wasm32-unknown-unknown -p falx-web -p falx-editor --release --locked -- -D warnings`, and `node --test engine/editor/ui/src/core/volume*.test.mjs`; confirm zero failures and zero warnings.
- [ ] **Step 5:** Git checkpoint via `git-workflow` for Task 6 files; record commit hash and subject.

---

### Task 7: Before-vs-After Release Performance Comparison, Wiki Sync, and Finalize

**Files:**
- Modify: `docs/wiki/engine/volume-and-binding.md`
- Modify: `docs/wiki/engine/ecs.md`
- Modify: `docs/wiki/engine/architecture.md`
- Test/Verify: Release before-vs-after benchmark suite in `build/verification/volume-perf/` (deleted after collecting results)

**Acceptance:** After-refactoring Release benchmark meets every spec target against the Task 1 `de4f9de` baseline (1k static Volumes `< 100 µs`, 10k static World lights `< 200 µs`, 1k distinct-base Override `< 300 µs`, 1k outside-local Self lights `< 350 µs`, open-world TOD and 1k inside-local Self lights >= 3× speedup, Cell mount `rebinds == 0`, single-group fog TOD leaves 7 static post-process groups cached); temporary verification artifacts removed; wiki pages updated and accurate; Git finalized per preferences.

- [ ] **Step 1:** Run the after-refactoring Release benchmark suite on the worktree matching all Task 1 baseline scenarios (plus modular post-process single-group TOD vs 7 static groups and Cell-mount rebind check), record side-by-side before/after p50/p95 comparison table, and delete `build/verification/volume-perf/`.
- [ ] **Step 2:** Update `docs/wiki/engine/volume-and-binding.md`, `docs/wiki/engine/ecs.md`, and `docs/wiki/engine/architecture.md` to match the decoupled architecture, 8 modular post-process groups, 7 render quality settings, single-pass publish, and removed `volume_light_scale`.
- [ ] **Step 3:** Re-run final regression check (`cargo test --workspace --release --locked` and `git status -sb` inside the worktree); confirm clean working tree with only intended changes.
- [ ] **Step 4:** Run `git-workflow` `checkpoint` for wiki/plan updates and then `git-workflow` `finalize` (`complete`), reporting full before/after benchmark table, acceptance verification evidence, and Git state.
