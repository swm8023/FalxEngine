# Streaming Architecture & Pure ECS Decoupling Implementation Plan

> **For agentic workers:** REQUIRED SKILL: Use implement to execute this plan task-by-task. Respect the handed-off git_state: inherit prepared, otherwise prepare; use git-workflow for checkpoint/finalize. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Refactor FalxEngine into a strict five-layer acyclic architecture (`ecs` -> `fileloader` -> `residency` -> `scene` -> `render`/`application`), flatten `bevy_ecs` into a pure `engine/runtime/ecs/`, relocate component definitions and scene streaming into `scene/{components,streaming}/`, unify `falx.lod` + explicit `falx.section_box` domains + `falx.level_ref`, split `resource-build/partition/`, update editor/CLI/launchers/`world-streaming-demo`, and sync 4 wiki pages.
**Scope Source:** `docs/scope/2026-12-26-streaming-architecture-and-ecs-decoupling.md`
**Architecture:** Move macro sources from `engine/runtime/ecs/bevy_ecs_*` to `engine/macros/` and flatten `engine/runtime/ecs/bevy_ecs/*` directly into `engine/runtime/ecs/`. Split `fileloader/{ecs_asset,world_format}.rs` (pure formats/reflection), `engine/runtime/residency/{residency,budget,types}.rs` (Layer 1 asset leases & LRU), and `engine/runtime/scene/{components,streaming}/` (all persistent components + unified `falx.lod` & `Section Box` streaming); rename `PbrRenderer::apply_streaming_gpu_ops` to `sync_gpu_residency`; split `world_partition.rs` into `resource-build/partition/{partition,collect,bucketing,groups}.rs` using explicit `Persistent` / `Streaming` / `Manual` hierarchy domains with zero component-type guessing.
**Tech Stack:** Rust 2024 (`falx-runtime`, `falx-build`, `falx-editor`, `falx-cli`, `falx-web`, `falx-native`, `falx-android`, `falx-editor-win`), TypeScript + React + Vite (`engine/editor/ui`), `CARGO_TARGET_DIR=E:\_Code\FalxEngine-KS\target` + `--release --locked`.
**Verification:** `cargo test --workspace --release --locked`, `cargo clippy --workspace --all-targets --release --locked -- -D warnings`, `cargo clippy --target wasm32-unknown-unknown -p falx-web -p falx-editor --release --locked -- -D warnings`, `npx tsc --noEmit && npm run build` (editor UI), `node C:\Users\suweimin\.gemini\config\skills\wiki\scripts\wiki-tool.mjs validate docs/wiki`.

---

### Task 1: Flatten `engine/runtime/ecs/` and Relocate Macro Sources to `engine/macros/`

**Files:**
- Modify: `engine/macros/bevy_ecs_macros/Cargo.toml`, `engine/macros/bevy_ecs_macro_logic/Cargo.toml`, `engine/macros/bevy_macro_utils/Cargo.toml`
- Move: `engine/runtime/ecs/bevy_ecs_macros/*` -> `engine/macros/bevy_ecs_macros/src/`, `engine/runtime/ecs/bevy_ecs_macro_logic/*` -> `engine/macros/bevy_ecs_macro_logic/src/`, `engine/runtime/ecs/bevy_macro_utils/*` -> `engine/macros/bevy_macro_utils/src/`
- Move/Modify: `engine/runtime/ecs/bevy_ecs/*` -> `engine/runtime/ecs/`, `engine/runtime/ecs/ecs.rs`
- Test/Verify: `cargo test --release --locked -p falx-runtime --lib ecs::`

**Acceptance:** `engine/runtime/ecs/` contains no `bevy_ecs/` subdirectory and no `bevy_ecs_macro*` directories; `engine/macros/bevy_ecs_*` Cargo manifests point to local `src/lib.rs`; `bevy_ecs_path()` emits `::falx_runtime::ecs`; all `falx-runtime` ECS kernel tests compile and pass in Release mode.

- [x] **Step 1:** Establish baseline by verifying `engine/runtime/ecs/bevy_ecs` and `engine/macros/bevy_ecs_*` layout and running existing `ecs::tests` under `--release --locked` with `CARGO_TARGET_DIR=E:\_Code\FalxEngine-KS\target`.
- [x] **Step 2:** Move `bevy_ecs_macros`, `bevy_ecs_macro_logic`, and `bevy_macro_utils` source files from `engine/runtime/ecs/` into `engine/macros/<crate>/src/`, update their `Cargo.toml` `path = "src/lib.rs"`, and change `bevy_ecs_path()` to `::falx_runtime::ecs`.
- [x] **Step 3:** Flatten `engine/runtime/ecs/bevy_ecs/*` directly into `engine/runtime/ecs/`, merge `bevy_ecs/mod.rs` declarations into `engine/runtime/ecs/ecs.rs`, rewrite internal `crate::ecs::bevy_ecs::` imports to `crate::ecs::`, update any external `ecs::bevy_ecs` imports in `engine/`, and remove the empty `bevy_ecs/` directory.
- [x] **Step 4:** Verify with `cargo test --release --locked -p falx-runtime --lib ecs::` (expect all ECS tests pass with zero warnings).
- [x] **Step 5:** Run `git-workflow` `checkpoint` for Task 1.

---

### Task 2: Extract `engine/runtime/residency/` and `engine/runtime/fileloader/{ecs_asset,world_format}.rs`

**Files:**
- Create: `engine/runtime/residency/residency.rs`, `engine/runtime/residency/budget.rs`, `engine/runtime/residency/types.rs`
- Create: `engine/runtime/fileloader/ecs_asset.rs`, `engine/runtime/fileloader/world_format.rs`
- Modify: `engine/runtime/lib.rs`, `engine/runtime/fileloader/fileloader.rs`, `engine/runtime/fileloader/cooked.rs`, `engine/runtime/fileloader/ui_asset.rs`, `engine/runtime/fileloader/streamer.rs`, `engine/macros/component/lib.rs`
- Delete: `engine/runtime/scene/lifecycle.rs`, `engine/runtime/ecs/document.rs`, `engine/runtime/fileloader/world_streaming.rs`
- Test/Verify: `cargo test --release --locked -p falx-runtime --lib residency::` and `fileloader::`

**Acceptance:** Layer 1 asset lifecycle lives purely in `engine/runtime/residency/` (depending only on `foundation` and `fileloader::uid`); `fileloader/ecs_asset.rs` holds `FalxComponent`/`Registry`/`Descriptor`/`prune_serde_defaults`/`Document`/`Record` with zero streaming dependency logic; `fileloader/world_format.rs` holds pure `FLXWLD01` (`WorldManifest`, `SectionBoxDesc` without `source_sub_level`, `always_loaded`, `is_manual`, `GroupDesc.parent_group_id`) and `FLXSEC01` binary codecs with zero bucketing math; `ecs/` has no `document.rs`.

- [x] **Step 1:** Create `engine/runtime/residency/{residency,budget,types}.rs` from `scene/lifecycle.rs`, export `pub mod residency;` in `engine/runtime/lib.rs`, and remove `scene/lifecycle.rs`.
- [x] **Step 2:** Create `engine/runtime/fileloader/ecs_asset.rs` from `ecs/document.rs` (stripping out all streaming dependency classification methods) and update `engine/macros/component/lib.rs` to implement `falx_runtime::fileloader::ecs_asset::FalxComponent`.
- [x] **Step 3:** Create `engine/runtime/fileloader/world_format.rs` from `world_streaming.rs` keeping strictly binary `FLXWLD01` / `FLXSEC01` wire types and codecs (updating `SectionBoxDesc` with `label`, `always_loaded`, `is_manual` and removing `source_sub_level`, adding `parent_group_id` to `GroupDesc`, bumping format version to `2`), and delete `ecs/document.rs` and `fileloader/world_streaming.rs`.
- [x] **Step 4:** Add/update unit tests in `residency/` and `fileloader/world_format.rs` covering binary roundtrip of multi-level `GroupDesc.parent_group_id` and `SectionBoxDesc.always_loaded`/`is_manual`.
- [x] **Step 5:** Verify `cargo test --release --locked -p falx-runtime --lib residency::` and `cargo test --release --locked -p falx-runtime --lib fileloader::world_format::` pass (expect all residency & world_format tests pass with zero warnings).
- [x] **Step 6:** Run `git-workflow` `checkpoint` for Task 2.

---

### Task 3: Relocate Components to `scene/components/` and Refactor Streaming into `scene/streaming/`

**Files:**
- Create: `engine/runtime/scene/components/components.rs`, `engine/runtime/scene/components/core.rs`, `engine/runtime/scene/components/streaming.rs`
- Create: `engine/runtime/scene/streaming/streaming.rs`, `engine/runtime/scene/streaming/section_box.rs`, `engine/runtime/scene/streaming/lod_cut.rs`, `engine/runtime/scene/streaming/partition_math.rs`, `engine/runtime/scene/streaming/dependency.rs`
- Modify: `engine/runtime/scene/scene.rs`, `engine/runtime/ecs/ecs.rs`, `engine/runtime/gameplay/api.rs`, `engine/runtime/gameplay/session.rs`
- Delete: `engine/runtime/ecs/fields.rs`, `engine/runtime/scene/streaming.rs`
- Test/Verify: `cargo test --release --locked -p falx-runtime`

**Acceptance:** `engine/runtime/ecs/` has zero component definitions (`fields.rs` deleted); `scene/components/streaming.rs` defines unified `falx.lod` (`LodSpec`), `falx.section_box` (`SectionBoxSpec`), `falx.level_ref` (`LevelRefSpec`), `falx.data_layers`, `falx.load_mode`, and `WorldPartitionSettings`; `scene/streaming/` splits `partition_math`, `dependency`, `section_box`, `lod_cut`, and unified `step_world_streaming` entry point; unit tests prove two-level chained 1→N HLOD (`fine -> HLOD0 -> HLOD1`) atomic zero-flicker split & collapse, `always_loaded` SectionBox retention, and `startup / initial_stream / all_package` dependency classification.

- [x] **Step 1:** Create `scene/components/{components,core,streaming}.rs` migrating core components from `ecs/fields.rs` and introducing `LodSpec` (`falx.lod`), `SectionBoxSpec` (`falx.section_box`), `LevelRefSpec` (`falx.level_ref`), `DataLayersSpec`, `LoadModeSpec`, and `WorldPartitionSettings`; delete `ecs/fields.rs`.
- [x] **Step 2:** Create `scene/streaming/{partition_math,dependency,section_box,lod_cut,streaming}.rs`: move bucketing math to `partition_math.rs`, move 3-tier dependency analysis to `dependency.rs`, refactor `WorldStreamingState` onto `SectionBoxDesc`/`always_loaded` (removing `sub_level_pins` and `SubLevel` runtime coupling) in `section_box.rs`, implement unified `LodCutNode` & multi-level parent-gated `GroupResidencyTable` atomic zero-flicker cut in `lod_cut.rs`, and expose single coordinator `step_world_streaming()` in `streaming.rs`; delete old monolith `scene/streaming.rs`.
- [x] **Step 3:** Update `scene/scene.rs` (`mount_section` / `unmount_section` building `LodCutNode` from `falx.lod`) and `gameplay/` references to new `residency::` and `scene::streaming::` paths.
- [x] **Step 4:** Write failing RED tests first for multi-level `fine -> HLOD0 -> HLOD1` zero-flicker split/collapse and explicit `Persistent` / `Manual always_loaded` dependency classification, make them GREEN, and verify with `cargo test --release --locked -p falx-runtime`.
- [x] **Step 5:** Run `git-workflow` `checkpoint` for Task 3.

---

### Task 4: Rename `apply_streaming_gpu_ops` to `sync_gpu_residency` Across Render, Application, and All Launchers

**Files:**
- Modify: `engine/runtime/render/pipeline/pipeline.rs`, `engine/runtime/render/resource/resource.rs`, `engine/runtime/render/material/heap.rs`, `engine/runtime/application/application.rs`, `engine/runtime/application/browser.rs`, `engine/launchers/native/native_launcher.rs`, `engine/launchers/android/android_launcher.rs`, `engine/launchers/editor-win/streaming.rs`, `engine/launchers/web/`
- Test/Verify: `rg -n "apply_streaming_gpu_ops" engine/` returns zero matches; `cargo test --release --locked -p falx-runtime` passes.

**Acceptance:** Zero occurrences of `apply_streaming_gpu_ops` remain in `engine/`; `PbrRenderer::sync_gpu_residency()` handles GPU preupload and frame-safe retire for `residency`; `Application::game(dt)` delegates Layer 2+3 exclusively through `scene::streaming::step_world_streaming()`.

- [x] **Step 1:** Rename `PbrRenderer::apply_streaming_gpu_ops` to `sync_gpu_residency` in `engine/runtime/render/pipeline/pipeline.rs` and update internal imports in `render/resource/resource.rs` and `render/material/heap.rs` to use `crate::residency::*`.
- [x] **Step 2:** Update `engine/runtime/application/{application,browser}.rs` to call `scene::streaming::step_world_streaming()` and `sync_gpu_residency()`, and update all 4 launcher call sites (`native`, `android`, `web`, `editor-win`).
- [x] **Step 3:** Verify `rg -n "apply_streaming_gpu_ops" engine/` returns zero matches and `cargo test --release --locked -p falx-runtime` passes.
- [x] **Step 4:** Run `git-workflow` `checkpoint` for Task 4.

---

### Task 5: Split Offline Partitioner into `resource-build/partition/` with Explicit Domains and Unified `falx.lod`

**Files:**
- Create: `engine/tools/resource-build/partition/partition.rs`, `engine/tools/resource-build/partition/collect.rs`, `engine/tools/resource-build/partition/bucketing.rs`, `engine/tools/resource-build/partition/groups.rs`
- Modify: `engine/tools/resource-build/resource_build.rs`, `engine/tools/resource-build/cook.rs`, `engine/tools/resource-build/pak.rs`, `engine/tools/resource-build/project.rs`, `engine/tools/resource-build/tests/ecs_document.rs`
- Delete: `engine/tools/resource-build/world_partition.rs`
- Test/Verify: `cargo test --release --locked -p falx-build`

**Acceptance:** `world_partition.rs` is deleted and replaced by 4 single-responsibility files in `partition/`; `collect.rs` classifies entities strictly by explicit `falx.section_box` domains (`Persistent` / `AutoPartition` / `Manual` + `always_loaded`) and `falx.load_mode = AlwaysResident` with zero component-type guessing (`Camera`/`Light`/`UI`/`Behaviors` in `Streaming` domain partition spatially by `lod_range` or `light.range`); `falx.level_ref` expands recursively with cycle checks and inherits Main Level's `Persistent Section` lighting; `groups.rs` validates multi-level `falx.lod` `represents_group`/`parent_group` chains and rejects cycles/orphans/duplicates.

- [x] **Step 1:** Write focused RED tests in `partition/partition.rs` asserting: (a) local point light, behavior script, and local UI under `Streaming` domain go into spatial `Section Box` rather than `Section 0`; (b) any entity under `Persistent` domain or `Manual always_loaded = true` box enters resident loading; (c) lightless `falx.level_ref` SubLevel expands cleanly into `Section Box`es while Main Level `Persistent` light stays in `Section 0`; (d) two-level `falx.lod` HLOD chain (`fine -> HLOD0 -> HLOD1`) validates and produces linked `GroupDesc` entries while cyclic/orphan/duplicate groups fail validation.
- [x] **Step 2:** Implement `partition/{collect,bucketing,groups,partition}.rs`, wire `resource_build.rs`, `cook.rs`, `pak.rs`, and `project.rs` to the new module paths, and delete `world_partition.rs`.
- [x] **Step 3:** Verify with `cargo test --release --locked -p falx-build` (all unit & integration tests pass).
- [x] **Step 4:** Run `git-workflow` `checkpoint` for Task 5.

---

### Task 6: Update Editor Rust/UI, CLI Analyze, and Migrate `examples/world-streaming-demo`

**Files:**
- Modify: `engine/editor/service/editor_service.rs`, `engine/editor/asset_ops.rs`, `engine/editor/project/project.rs`, `engine/editor/web/editor_web.rs`, `engine/editor/ui/src/core/{engineBridge,wasmBridge,mockBridge,streamingStore}.ts`, `engine/editor/ui/src/panels/{HierarchyPanel,StreamingPanel}.tsx`
- Modify: `engine/tools/cli/{analyze,project_assets,project_server,cli,release,shader_audit}.rs`
- Modify: `examples/world-streaming-demo/assets/scenes/{world,sublevels/outpost_east,sublevels/outpost_west}.scene.toml`, `examples/world-streaming-demo/gameplay/world_tour.rs`
- Test/Verify: `cargo test --release --locked -p falx-editor`, `cargo test --release --locked -p falx-editor --features native-editor`, `cargo test --release --locked -p falx-cli`, `npx tsc --noEmit && npm run build`

**Acceptance:** Editor `HierarchyPanel` displays and creates explicit `Persistent` / `Streaming` / `Section Box` domain nodes; `StreamingPanel` operates uniformly on `Section Box` (Pin/Unload, bucket filter, `always_loaded` badge, DataLayers, multi-level `falx.lod` groups, budget telemetry, evict unused, Analyze report); Safe-Save preserves unloaded auto-partitioned entities and `falx.level_ref` files; `examples/world-streaming-demo` uses explicit `Persistent` & `Streaming` domain nodes, unified `falx.lod` (with 2-level HLOD chain + 3-tier LOD), and lightless `falx.level_ref` sublevels, stored in canonical compact TOML.

- [ ] **Step 1:** Update `engine/tools/cli/` (`analyze.rs` using `scene::streaming::dependency`, plus updated imports across CLI modules) and verify `falx-cli analyze` classifies `Persistent` vs spatial streaming entities accurately.
- [ ] **Step 2:** Update `engine/editor/` Rust backend (`editor_service.rs`, `asset_ops.rs`, `project.rs`, `editor_web.rs`) to use `SectionBox` terminology, support creating `Persistent` / `Streaming` / `Manual Section Box` domain entities, and preserve Safe-Save invariants for `falx.level_ref` and auto-partitioned boxes.
- [ ] **Step 3:** Update `engine/editor/ui/src/` (`streamingStore.ts`, bridges, `HierarchyPanel.tsx` domain tags/actions, `StreamingPanel.tsx` unified SectionBox & multi-level HLOD group UI) and verify `npx tsc --noEmit && npm run build`.
- [ ] **Step 4:** Migrate `examples/world-streaming-demo/` scenes (explicit `Persistent Section` & `Streaming` domains, unified `falx.lod` with multi-level HLOD + 3-tier LOD, lightless `falx.level_ref` sublevels, canonical compact TOML) and `world_tour.rs` imports; verify `cargo test --release --locked -p falx-editor`, `cargo test --release --locked -p falx-editor --features native-editor`, `cargo test --release --locked -p falx-cli`, and `cargo test --release --locked -p falx-build --test ecs_document`.
- [ ] **Step 5:** Run `git-workflow` `checkpoint` for Task 6.

---

### Task 7: Full Workspace Release Verification, Wiki Sync, and Git Finalize

**Files:**
- Modify: `docs/wiki/engine/world-streaming-and-lifecycle.md`, `docs/wiki/engine/architecture.md`, `docs/wiki/engine/gameplay-and-ui.md`, `docs/wiki/engine/ecs.md`
- Test/Verify: Full workspace Release tests, native & Wasm Clippy, editor UI build, `wiki-tool.mjs validate docs/wiki`.

**Acceptance:** All workspace Release unit/integration tests and native + Wasm32 Clippy (`-D warnings`) pass with zero warnings; directory and symbol checks confirm all spec acceptance invariants; all 4 wiki pages pass `wiki-tool.mjs validate docs/wiki` with zero errors; Git workflow finalized cleanly per preferences (push feature branch and verify remote SHA; check `main` clean status before merge decision).

- [ ] **Step 1:** Run full verification suite in worktree with `CARGO_TARGET_DIR=E:\_Code\FalxEngine-KS\target`:
  - `cargo test --workspace --release --locked`
  - `cargo clippy --workspace --all-targets --release --locked -- -D warnings`
  - `cargo clippy --target wasm32-unknown-unknown -p falx-web -p falx-editor --release --locked -- -D warnings`
  - `npm run build` in `engine/editor/ui`
- [ ] **Step 2:** Update all 4 target wiki pages (`world-streaming-and-lifecycle.md`, `architecture.md`, `gameplay-and-ui.md`, `ecs.md`) to reflect the pure flattened `ecs/`, relocated macros, `residency/`, `fileloader/{ecs_asset,world_format}`, `scene/{components,streaming}`, `render::sync_gpu_residency`, unified `falx.lod`, explicit `falx.section_box` domains, and `falx.level_ref`; verify with `node C:\Users\suweimin\.gemini\config\skills\wiki\scripts\wiki-tool.mjs validate docs/wiki`.
- [ ] **Step 3:** Run `git-workflow` `checkpoint` for the wiki updates.
- [ ] **Step 4:** Run `git-workflow` `finalize` (`complete`): refresh `origin`, rebase if needed, push `streaming-architecture-ecs-decoupling` and verify remote SHA; check whether main repo `E:\_Code\FalxEngine-KS` worktree is clean (skip auto-merge and preserve worktree/branch if local uncommitted edits remain on `main`, per `docs/user/git-preferences.md`).
