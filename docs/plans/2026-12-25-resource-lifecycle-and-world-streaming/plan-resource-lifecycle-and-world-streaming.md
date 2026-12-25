# Resource Lifecycle Management and World Streaming Implementation Plan

> **For agentic workers:** REQUIRED SKILL: Use implement to execute this plan task-by-task. Respect the handed-off git_state: inherit prepared, otherwise prepare; use git-workflow for checkpoint/finalize. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Deliver FalxEngine's unified three-layer Resource Lifecycle Management (P0-3), Three-Stage Numeric Distance Bucket World/SubLevel Streaming, Flat Treeless `LodCutNode` + `GroupResidency` Anti-Flicker Proxy/HLOD system, Editor `Streaming` Workbench, and 4-platform dual-benchmark verification.

**Scope Source:** `docs/scope/2026-12-25-resource-lifecycle-and-world-streaming.md`

**Architecture:** Establish deterministic `AssetLease` ref-counting, multi-stage `CpuReady`/`GpuReady` state machine with cancellation, Grace TTL + CPU/VRAM LRU budget eviction, frame-safe `GpuRetireQueue`, and `MaterialLayoutPool` free-list slot reuse in Layer 1; decouple world loading into Stage 1 (`FLXWLD01` WorldManifest), Stage 2 (`FLXSEC01` lightweight SectionAsset mounted incrementally into Persistent `World` via numeric distance buckets `[64, 128, 256, 512, 1024]`m + `Persistent Section 0`), and Stage 3 (per-LOD `SoftAssetRef` heavy asset leasing) in Layer 2; evaluate flat treeless ECS `LodCutNode` and `GroupResidencyTable` hysteresis latches on CPU for zero-flicker atomic Proxy/LOD swaps in Layer 3, shared across runtime and Editor edit-mode streaming.

**Tech Stack:** Rust (`falx-runtime`, `bevy_ecs 0.20.1`, `wgpu`, `falx-build`, `falx-cli`, `falx-editor`, `falx-launcher-*`), TypeScript/React 19/Zustand (`engine/editor/ui`), WebGPU/Wasm JS host (`engine/launchers/web/host`), Node.js test checks.

**Verification:** `cargo test --offline --locked -p falx-runtime -p falx-build -p falx-cli -p falx-editor`, `npm --prefix engine/editor/ui run build`, `falx-cli analyze`, and 4-platform export/offscreen verification (`web`, `dx12`, `vulkan`, `android`, plus `build-cloud`) on `examples/world-streaming-demo`, `examples/starfall-front`, and 5 legacy tracked examples.

---

### Task 1: Layer 1 Core — `SoftAssetRef`, `AssetLifecycleManager`, `AssetLease`, Grace TTL & Budget LRU

**Files:**
- Create: `engine/runtime/scene/lifecycle.rs`
- Modify: `engine/runtime/scene/assets.rs`
- Modify: `engine/runtime/scene/scene.rs`
- Modify: `engine/runtime/fileloader/uid.rs`
- Modify: `engine/tools/resource-build/project.rs`
- Test/Verify: `cargo test --offline --locked -p falx-runtime --lib lifecycle`

**Acceptance:** `AssetLifecycleManager` tracks deterministic `AssetLease` ref-counts, `SoftAssetRef<T>`, `AssetGroup` preloading/release, Grace TTL, soft/hard CPU & VRAM LRU eviction with per-frame cap, `evict_unused_now()`, and `AssetStore` single-UID eviction while keeping builtin assets protected and existing `RenderSettings` parsing backward-compatible.

- [x] **Step 1:** Write failing unit tests in `engine/runtime/scene/lifecycle.rs` and `engine/runtime/scene/assets.rs` covering `AssetLease` acquire/release ref-counting, `SoftAssetRef<T>` serialization, `AssetGroup` batch pin/release, Grace TTL expiry, soft/hard CPU & VRAM LRU eviction ordering, `evict_unused_now()`, builtin asset immunity, and `ResourceKind::WorldManifest` / `ResourceKind::Section` roundtrip. Run `cargo test --offline --locked -p falx-runtime --lib lifecycle` to confirm RED failure.
- [x] **Step 2:** Implement `ResourceKind::WorldManifest = 11` and `ResourceKind::Section = 12` in `engine/runtime/fileloader/uid.rs`; add single-UID `evict_*` / `evict_uid` and CPU byte estimation to `AssetStore` in `engine/runtime/scene/assets.rs`; implement `SoftAssetRef<T>`, `AssetLoadMode`, `AssetResidencyState`, `AssetLifecycleEntry`, `AssetLease`, `AssetGroup`, `AssetBudgetConfig`, `GpuResidencyEvent`, `EvictionBatch`, and `AssetLifecycleManager` in `engine/runtime/scene/lifecycle.rs`; add optional `[streaming.budget]` parsing in `engine/tools/resource-build/project.rs`.
- [x] **Step 3:** Run `cargo test --offline --locked -p falx-runtime --lib` and `cargo test --offline --locked -p falx-build --lib` and verify all new lifecycle tests and existing regression tests pass GREEN.
- [x] **Step 4:** Git checkpoint via `git-workflow` for Task 1 files; record commit hash and subject.

---

### Task 2: Layer 1 GPU Residency — Safe `GpuRetireQueue`, `MaterialLayoutPool` Slot Reuse & `RenderScene` Cleanup

**Files:**
- Modify: `engine/runtime/render/cache.rs`
- Modify: `engine/runtime/render/pipeline/pipeline.rs`
- Modify: `engine/runtime/render/sync.rs`
- Test/Verify: `cargo test --offline --locked -p falx-runtime --lib cache::tests`

**Acceptance:** `MaterialLayoutPool` recycles evicted slots via a free-list without rebuilding the SSBO; `GpuResourceCache` tracks per-asset VRAM bytes, defers RHI resource drops through `GpuRetireQueue` (`IN_FLIGHT_FRAMES = 3`), invalidates affected `material_groups_v2` BindGroups on eviction, and emits `GpuResidencyEvent::Ready`/`Evicted`; `RenderStateDelta::RemoveEntity` cleans `RenderScene.transforms` and all proxies with zero leaked entries.

- [x] **Step 1:** Write failing unit tests in `engine/runtime/render/cache.rs` and `engine/runtime/render/sync.rs` asserting `MaterialLayoutPool` slot eviction + reuse + coalesced upload, `GpuRetireQueue` frame-delayed release + VRAM byte accounting, BindGroup invalidation on texture eviction, and `RenderScene::apply_delta` clearing `transforms` upon entity despawn. Run `cargo test --offline --locked -p falx-runtime --lib` to confirm RED failure.
- [x] **Step 2:** Implement `MaterialLayoutPool::evict` + `free_slots: Vec<u32>`, `GpuRetireQueue`, VRAM byte accounting, `GpuResourceCache::evict_uid` / `advance_frame` / `drain_residency_events`, and `PbrRenderer` frame-end retire/event hooks in `cache.rs` and `pipeline.rs`; add `RenderStateDelta::RemoveEntity(Entity)` and emit it from `extract_world_delta` in `sync.rs`.
- [x] **Step 3:** Run `cargo test --offline --locked -p falx-runtime --lib` and verify all GPU cache, material pool, and render sync tests pass GREEN.
- [x] **Step 4:** Git checkpoint via `git-workflow` for Task 2 files; record commit hash and subject.

---

### Task 3: Layer 1 Multi-Stage `AsyncAssetStreamer` Cancellation & Browser Chunked `fs_copy` (>16 MiB)

**Files:**
- Modify: `engine/runtime/fileloader/streamer.rs`
- Modify: `engine/runtime/fileloader/native_stream.rs`
- Modify: `engine/runtime/platform/platform.rs`
- Modify: `engine/launchers/web/host/file-system.js`
- Modify: `engine/runtime/application/browser.rs`
- Test/Verify: `cargo test --offline --locked -p falx-runtime --lib streamer`

**Acceptance:** `AsyncAssetStreamer` enforces `Unloaded -> Queued -> Fetching -> Decoded -> CpuReady -> GpuReady -> Evicting / Failed`, drops stale cancelled tickets, never reports `is_settled() == true` when any `Required` asset failed; `native_stream.rs` accepts dynamic enqueue/cancel commands; browser `file-system.js` and `platform.rs` stream responses over `16 MiB` (up to `128 MiB`) via `4 MiB` chunked `fs_copy` with `AbortController` cancellation.

- [x] **Step 1:** Write failing unit tests in `engine/runtime/fileloader/streamer.rs` covering multi-stage transitions (`Queued -> Fetching -> Decoded -> CpuReady -> GpuReady`), ticket cancellation discarding late arrivals, `Required` failure preventing `is_settled()`, and chunk-slice copy verification in a Node script against `engine/launchers/web/host/file-system.js` for a `20 MiB` payload. Run tests to confirm RED failure.
- [x] **Step 2:** Upgrade `AssetLoadState`, `RequestTicket`, `StreamProgress`, `cancel`, `mark_gpu_ready`, `mark_evicted`, and `Required` failure semantics in `streamer.rs`; extend `native_stream.rs` command channel for `Enqueue` / `Cancel` / `LoadScene`; update `fs_copy` in `file-system.js` and `platform.rs` to chunked offset copy removing the `16 MiB` limit and wire `GpuReady`/cancel hooks in `browser.rs`.
- [x] **Step 3:** Run `cargo test --offline --locked -p falx-runtime --lib` and Node verification for `file-system.js` `20 MiB` chunked copy + abort cancellation; confirm all pass GREEN.
- [x] **Step 4:** Git checkpoint via `git-workflow` for Task 3 files; record commit hash and subject.

---

### Task 4: Layer 2 Three-Stage Protocols (`FLXWLD01` / `FLXSEC01`), Numeric Distance Buckets & ECS Components

**Files:**
- Create: `engine/runtime/fileloader/world_streaming.rs`
- Modify: `engine/runtime/fileloader/fileloader.rs`
- Modify: `engine/runtime/fileloader/cooked.rs`
- Modify: `engine/runtime/ecs/fields.rs`
- Modify: `engine/runtime/ecs/document.rs`
- Test/Verify: `cargo test --offline --locked -p falx-runtime --lib world_streaming`

**Acceptance:** `falx.sub_level`, `falx.lod_group`, `falx.hlod_proxy`, `falx.data_layers`, and `falx.load_mode` serialize/deserialize cleanly in `falx.ecs` v1 documents; `WorldManifest` (`FLXWLD01`) and `SectionAsset` (`FLXSEC01`) roundtrip with `FLXZ0001` zstd compression and numeric distance bucket configs (`[64, 128, 256, 512, 1024]`m defaults); `Record::startup_dependencies` excludes hidden (`Auto && !Visible`), `OnDemand`, and non-entry LOD heavy assets while preserving full package dependency discovery.

- [x] **Step 1:** Write failing unit tests in `engine/runtime/fileloader/world_streaming.rs` and `engine/runtime/ecs/document.rs` covering `FLXWLD01`/`FLXSEC01` binary + zstd roundtrip, numeric bucket matching (`64m -> 64`, `200m -> 256`, `800m -> 1024`), new ECS component validation, hidden-entity/`LoadMode` startup dependency exclusion, and legacy `FLXSCN*` compatibility. Run `cargo test --offline --locked -p falx-runtime --lib world_streaming` to confirm RED failure.
- [x] **Step 2:** Implement `StreamingBucketConfig`, `WorldPartitionSettings`, `DataLayerDef`, `StreamingBoxDesc`, `GroupDesc`, `WorldManifest`, and `SectionAsset` in `world_streaming.rs`, wire `CookedAsset::WorldManifest` and `CookedAsset::Section` into `cooked.rs`, register the 5 new persistent components in `ecs/fields.rs`, and update `document.rs` dependency classification (`startup_dependencies` vs `all_package_dependencies`).
- [x] **Step 3:** Run `cargo test --offline --locked -p falx-runtime --lib` and verify all protocol, component, and legacy compatibility tests pass GREEN.
- [x] **Step 4:** Git checkpoint via `git-workflow` for Task 4 files; record commit hash and subject.

---

### Task 5: Layer 2 + Layer 3 ECS Runtime — Incremental `World` Mount/Unmount, Numeric Bucket Streaming & Flat `LodCutNode` / `GroupResidency`

**Files:**
- Create: `engine/runtime/scene/streaming.rs`
- Modify: `engine/runtime/scene/scene.rs`
- Modify: `engine/runtime/application/application.rs`
- Modify: `engine/runtime/gameplay/api.rs`
- Modify: `engine/runtime/gameplay/session.rs`
- Test/Verify: `cargo test --offline --locked -p falx-runtime --lib streaming`

**Acceptance:** Persistent `World` supports `mount_section` / `unmount_section` / `despawn_entity_tree` with `(SectionId, u32)` scoped IDs and zero `RenderScene.transforms` residue; `step_streaming_buckets` and `step_lod_residency_and_cut` drive three-stage streaming (`64m` vs `200m` bucket isolation, Stage-2 zero heavy asset fetch, Stage-3 per-LOD preload + early `LOD0` eviction); flat `GroupResidencyTable` guarantees zero-hole, zero-double-draw, zero-flicker atomic swaps under injected 500 ms async delay, boundary jitter, DataLayer toggles, and proxy eviction/reload; `GameplayContext` exposes streaming/group/DataLayer/eviction APIs.

- [x] **Step 1:** Write failing unit and integration tests in `engine/runtime/scene/streaming.rs` covering: (a) 64m prop + 200m 3-LOD building + 800m Proxy full walk-in/walk-out timeline (`800m -> 230m -> 200m -> 50m -> 120m -> 320m`), (b) 500 ms delayed `GpuReady` + camera boundary jitter verifying zero black hole / zero double draw / zero flicker, (c) coarse Proxy eviction requiring reload before un-splitting, (d) `mount_section`/`unmount_section` + `RenderScene.transforms` zero residue, (e) `Auto && !Visible` skipping heavy leases until toggled visible, and (f) `load_scene` immediate zero-ref reclamation. Run `cargo test --offline --locked -p falx-runtime --lib streaming` to confirm RED failure.
- [x] **Step 2:** Implement `SectionId`, `SectionMembership`, scoped `source_id_to_entity`, `mount_section`, `unmount_section`, and `despawn_entity_tree` in `scene.rs`; implement `StreamingSource`, `LodCutNode`, `GroupResidencyState`, `GroupResidencyTable`, `WorldStreamingState`, `step_streaming_buckets`, and `step_lod_residency_and_cut` in `streaming.rs`; integrate lifecycle + streaming ticks and `load_scene` zero-ref eviction into `application.rs`; expose `preload_group`, `release_group`, `group_progress`, `is_group_gpu_ready`, `set_data_layer`, `pin_sub_level`, `unpin_sub_level`, `set_streaming_source`, and `evict_unused_now` in `gameplay/api.rs` and `session.rs`.
- [x] **Step 3:** Run `cargo test --offline --locked -p falx-runtime --lib` and verify all streaming, LOD/Proxy anti-flicker, lifecycle, and existing gameplay/ECS regression tests pass GREEN.
- [x] **Step 4:** Git checkpoint via `git-workflow` for Task 5 files; record commit hash and subject.

---

### Task 6: Cook-Time Numeric Distance Partitioner, SubLevel Cooker, Packaging & `falx-cli analyze`

**Files:**
- Create: `engine/tools/resource-build/world_partition.rs`
- Create: `engine/tools/cli/analyze.rs`
- Modify: `engine/tools/resource-build/resource_build.rs`
- Modify: `engine/tools/resource-build/cook.rs`
- Modify: `engine/tools/resource-build/project.rs`
- Modify: `engine/tools/resource-build/pak.rs`
- Modify: `engine/tools/cli/cli.rs`
- Modify: `engine/tools/cli/project_assets.rs`
- Modify: `engine/tools/cli/project_server.rs`
- Modify: `engine/tools/cli/release.rs`
- Test/Verify: `cargo test --offline --locked -p falx-build -p falx-cli`

**Acceptance:** Cooker produces `FLXWLD01` + per-bucket `FLXSEC01` for partitioned worlds and explicit `SubLevel`s (validating `group_id` closure and `entry_lod`, keeping non-partitioned scenes on Section 0 zero-migration path); `.fpak` v3 and cloud release manifests package section assets on-demand; `falx-cli analyze --project <dir> [--platform ...] [--json]` accurately reports asset DAG, startup required list, numeric-bucket/SubLevel/DataLayer breakdown, duplicates, orphans, and `>16 MiB` large-asset warnings.

- [x] **Step 1:** Write failing unit tests in `engine/tools/resource-build/world_partition.rs` and `engine/tools/cli/analyze.rs` covering root-subtree numeric bucketing (`64m` vs `200m` vs `800m` Proxy), explicit `SubLevel` with `partition_buckets` & `proxy_mesh`/`proxy_scene`, `group_id` mismatch/cycle rejection, non-partitioned legacy scene pass-through, and `analyze` JSON report assertions (startup bytes, bucket breakdown, duplicate/orphan detection, large-asset warning). Run `cargo test --offline --locked -p falx-build -p falx-cli` to confirm RED failure.
- [x] **Step 2:** Implement `world_partition.rs` (bucketing, SubLevel expansion, group validation, `FLXWLD01`/`FLXSEC01` generation) and integrate into `cook.rs`, `pak.rs`, `project_assets.rs`, `release.rs`, and `project_server.rs` (serving section `.fcook` and `/api/project/analyze`); implement `analyze.rs` and wire `Action::Analyze` into `cli.rs`.
- [x] **Step 3:** Run `cargo test --offline --locked -p falx-build -p falx-cli` and verify all build, packaging, and analyzer tests pass GREEN.
- [x] **Step 4:** Git checkpoint via `git-workflow` for Task 6 files; record commit hash and subject.

---

### Task 7: Editor Edit-Mode Streaming, Manual Pin/Unload, Safe Save Invariant & Shared `Streaming` Panel

**Files:**
- Create: `engine/editor/ui/src/core/streamingStore.ts`
- Create: `engine/editor/ui/src/panels/StreamingPanel.tsx`
- Modify: `engine/editor/project/project.rs`
- Modify: `engine/editor/service/editor_service.rs`
- Modify: `engine/editor/asset_ops.rs`
- Modify: `engine/editor/web/editor_web.rs`
- Modify: `engine/editor/web/asset_stream.rs`
- Modify: `engine/launchers/editor-win/streaming.rs`
- Modify: `engine/editor/ui/src/panels/registerDefaultPanels.ts`
- Modify: `engine/editor/ui/src/core/wasmBridge.ts`
- Modify: `engine/editor/ui/src/core/projectStorage.ts`
- Test/Verify: `cargo test --offline --locked -p falx-editor && npm --prefix engine/editor/ui run build`

**Acceptance:** Editor registers viewport camera as `WORLD_MAIN` `StreamingSource` (isolated from `WORLD_PLAY`), supports toggling camera streaming / load-all, manual Pin/Unpin/Unload per SubLevel/Bucket/DataLayer (causing distant Proxy to yield), live CPU/VRAM residency & budget reporting, and `Analyze` inspection via a shared `Streaming` panel on both Web and Windows editors; saving never overwrites or loses unloaded SubLevels or un-streamed auto-bucketed entities.

- [ ] **Step 1:** Write failing Rust tests in `engine/editor/` verifying: (a) viewport camera movement triggers edit-mode box mount/unmount while `WORLD_PLAY` stays isolated, (b) manual Pin forces a distant SubLevel/Bucket to load and flips its Proxy's `is_split`, (c) saving after editing a loaded entity preserves 100% of unloaded SubLevel `.scene.toml` files and un-streamed auto-bucket entities untouched, and (d) `EditorStream` cancellation drops withdrawn requests. Run `cargo test --offline --locked -p falx-editor --lib` to confirm RED failure.
- [ ] **Step 2:** Wire edit-mode streaming control plane, snapshot/pin/unpin/unload/data-layer/evict/analyze bridge commands, `EditorStream` cancellation, and safe-save guards into `engine/editor/` and `engine/launchers/editor-win/streaming.rs`; implement `streamingStore.ts` and `StreamingPanel.tsx`, register it in `registerDefaultPanels.ts`, and connect bridge/storage calls in `wasmBridge.ts` and `projectStorage.ts`.
- [ ] **Step 3:** Run `cargo test --offline --locked -p falx-editor --lib` and `npm --prefix engine/editor/ui run build` (plus TypeScript check) and verify all pass GREEN.
- [ ] **Step 4:** Git checkpoint via `git-workflow` for Task 7 files; record commit hash and subject.

---

### Task 8: Dual Benchmarks (`examples/world-streaming-demo` + `examples/starfall-front`) & 4-Platform E2E Verification

**Files:**
- Create: `examples/world-streaming-demo/project.toml`
- Create: `examples/world-streaming-demo/settings/render.toml`
- Create: `examples/world-streaming-demo/assets/scenes/world.scene.toml`
- Create: `examples/world-streaming-demo/assets/scenes/sublevels/outpost_east.scene.toml`
- Create: `examples/world-streaming-demo/assets/scenes/sublevels/outpost_west.scene.toml`
- Create: `examples/world-streaming-demo/gameplay/world_tour.rs`
- Test/Verify: `cargo test --offline --locked -p falx-runtime -p falx-build -p falx-cli -p falx-editor && cargo run --offline --locked -p falx-cli -- analyze --project examples/world-streaming-demo --json`

**Acceptance:** `examples/world-streaming-demo` demonstrates `64/128/256/512/1024m` numeric distance buckets, explicit SubLevels, multi-tier object `LodGroup` (LOD0/1/2), distant `Level Proxy` / `HlodProxy`, and runtime `DataLayer` toggling; all 5 tracked legacy examples pass zero-migration regression; `examples/starfall-front` verifies 0-byte hidden codex startup fetch and bounded VRAM across repeated map switches; `world-streaming-demo` passes Web, Windows DX12 (`--verify-offscreen`), Windows PC Vulkan (`--verify-offscreen`), Android ARM64 APK export, and Cloud package on-demand section fetch checks.

- [ ] **Step 1:** Author `examples/world-streaming-demo` assets, SubLevels, materials (2.0), streaming budget config, and deterministic camera tour / streaming verification behavior (covering 800m -> 200m -> 40m -> 800m walk-in/walk-out, DataLayer switch, and HUD residency readout).
- [ ] **Step 2:** Run `falx-cli analyze` on `examples/world-streaming-demo` and `examples/starfall-front` (read-only path in repo root, do not stage untracked `starfall-front` files); run automated E2E tests covering all 5 legacy tracked examples (`small-scene`, `pbr`, `gameplay-ui-demo`, `tiengen-demo`, `college-office`) and `world-streaming-demo`.
- [ ] **Step 3:** Run 4-platform export and verification for `examples/world-streaming-demo`: Web export + browser/server smoke check, DX12 & PC Vulkan `--verify-offscreen` frame capture verification, Android ARM64 Vulkan APK export check, and `build-cloud` + on-demand section fetch verification; record concrete metrics (startup bytes, VRAM peak/post-eviction, frame readbacks, zero validation errors).
- [ ] **Step 4:** Git checkpoint via `git-workflow` for `examples/world-streaming-demo` and any E2E fixes; record commit hash and subject.

---

### Task 9: Wiki Documentation Sync & Final Verification / Finalize

**Files:**
- Create: `docs/wiki/engine/world-streaming-and-lifecycle.md`
- Modify: `docs/wiki/engine/asset-loading.md`
- Modify: `docs/wiki/engine/architecture.md`
- Modify: `docs/wiki/engine/engine.md`
- Modify: `docs/wiki/engine/roadmap.md`
- Test/Verify: `cargo test --offline --locked --workspace --lib`

**Acceptance:** Long-term knowledge for the three-layer resource lifecycle, numeric distance bucketing, flat `LodCutNode` + `GroupResidency` anti-flicker architecture, `FLXWLD01`/`FLXSEC01` formats, `falx-cli analyze`, and Editor `Streaming` workbench is documented in `docs/wiki/engine/world-streaming-and-lifecycle.md` with cross-references updated across index/summary pages; full workspace tests and spec acceptance matrix pass; `git-workflow` `finalize` completes cleanly.

- [ ] **Step 1:** Read `wiki` skill and write `docs/wiki/engine/world-streaming-and-lifecycle.md` grounded strictly in implemented code and verified metrics; update summary/index links in `asset-loading.md`, `architecture.md`, `engine.md`, and `roadmap.md`.
- [ ] **Step 2:** Run full workspace library tests (`cargo test --offline --locked -p falx-runtime -p falx-build -p falx-cli -p falx-editor --lib`), check all internal markdown links and spec acceptance items, and confirm zero unintended changes outside task files.
- [ ] **Step 3:** Git checkpoint via `git-workflow` for wiki updates; record commit hash and subject, then run `git-workflow` `finalize` with `complete` and report full verification evidence.
