# Animation Track 1 Foundation Implementation Plan

> **For agentic workers:** REQUIRED SKILL: Use implement to execute this plan task-by-task. Respect the handed-off git_state: inherit prepared, otherwise prepare; use git-workflow for checkpoint/finalize. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Eliminate load-time animation graph recompilation, cull-before-skinning and compute-pass fragmentation, AlphaClip/WPO skinned velocity gaps, 60 Hz high-refresh stepping, and P1 runtime semantic/allocation defects inside `.worktree/animation-5star`.

**Scope Source:** `docs/scope/2026-12-31-animation-track1-foundation.md`

**Architecture:** Four strictly disjoint modules executed by parallel WheelMaker child sub-sessions on `.worktree/animation-5star` (shared-workspace, parent-exclusive Cargo/Git): (1) compact little-endian `FLXAGR02` binary codec with `falx-cli migrate-animation`, (2) synthesized `velocity_skinned` pass with `@location(8) prev_position` for AlphaClip/WPO/PDO skinned materials, (3) visible-first cull-before-skinning with a single batched Compute Pass and stationary-pose skip, and (4) `AnimationClock::render_alpha()` high-refresh pose interpolation plus fixes for `Player::curve()`, smooth world foot locking, strided inertia, inverse-transpose ground normals, and hot-path allocation cleanup.

**Tech Stack:** Rust (Edition 2024, `--release --locked`), inline `bevy_ecs`, `glam`, WESL + `falx-shader-build` (WGSL/DXIL/SPIR-V), RenderGraph / `wgpu`, Node.js verification scripts.

**Verification:** `cargo test --release --locked -p falx-runtime -p falx-build -p falx-shader-build -p falx-cli -p falx-editor`, `cargo clippy --workspace --all-targets --release --locked -- -D warnings`, `cargo clippy --target wasm32-unknown-unknown -p falx-web -p falx-editor --release --locked -- -D warnings`, and 100-actor GPU skinning benchmark verification.

---

### Task 1: `FLXAGR02` Compact Binary Codec and `falx-cli migrate-animation`

**Files:**
- Create: `engine/runtime/animation/binary.rs`
- Create: `engine/tools/cli/migrate_animation.rs`
- Modify: `engine/runtime/animation/mod.rs`
- Modify: `engine/runtime/animation/graph.rs`
- Modify: `engine/runtime/animation/graph/blend.rs`
- Modify: `engine/runtime/animation/timeline/compile.rs`
- Modify: `engine/runtime/fileloader/cooked.rs`
- Modify: `engine/tools/resource-build/animation_graph.rs`
- Modify: `engine/tools/resource-build/tests/animation.rs`
- Modify: `engine/tools/cli/cli.rs`

**Acceptance:** `CookedAsset::AnimationGraph` encodes and decodes `FLXAGR02` binary format with version + checksum validation and zero `Program::compile` calls on load; tampered payloads or wrong versions fail deterministically; `falx-cli migrate-animation project_dir [--dry-run]` upgrades legacy `.animgraph.json` files to explicit `pose_graph`, compiles cleanly, and is idempotent.

- [ ] Define `FLXAGR02` magic, version, 64-bit checksum header, and compact LE codec for `Program` (and `GraphSource`, `ActionPlan`, `PoseInstruction`, `StatePlan`, `Pose`, `Exit`) in `engine/runtime/animation/binary.rs`
- [ ] Switch `CookedAsset::encode` and `decode_animation_graph` in `engine/runtime/fileloader/cooked.rs` to `FLXAGR02` binary decode with zero load-time recompilation, bump cache key in `engine/tools/resource-build/animation_graph.rs`, and update tests in `engine/tools/resource-build/tests/animation.rs`
- [ ] Implement `falx-cli migrate-animation project_dir [--dry-run]` in `engine/tools/cli/migrate_animation.rs` and wire it in `engine/tools/cli/cli.rs` with idempotent migration unit tests
- [ ] Run: `cargo test --release --locked -p falx-runtime -p falx-build -p falx-cli -- animation` and verify binary round-trip, tamper rejection, zero-recompile load, and idempotent migration pass
- [ ] Git checkpoint via `git-workflow`; record commit hash and subject

### Task 2: Synthesized `velocity_skinned` Pass for AlphaClip/WPO/PDO Materials

**Files:**
- Modify: `engine/tools/shader-build/synthesize.rs`
- Modify: `engine/tools/shader-build/assets/tests.rs`
- Modify: `engine/runtime/render/shader/index.rs`
- Modify: `engine/runtime/render/shader/pipeline_cache.rs`

**Acceptance:** Surface shaders with active AlphaClip, WPO, or PDO synthesize a `velocity_skinned` pass (`role = "velocity_skinned_opaque"`) accepting `@location(8) prev_position: vec3<f32>` so skinned non-fallback materials bind Slot 2 `prev_vertex_buffer` and emit exact skeletal + WPO motion vectors on WebGPU, DX12, and Vulkan.

- [ ] Add `velocity_skinned` pass synthesis in `engine/tools/shader-build/synthesize.rs` reading `@location(8) prev_position` for previous world position and previous WPO hook input
- [ ] Route `PassTag::Velocity` with `is_skinned == true` on non-fallback materials to `"velocity_skinned"` in `engine/runtime/render/shader/index.rs` and confirm Slot 2 binding in `engine/runtime/render/shader/pipeline_cache.rs`
- [ ] Add WGSL/DXIL/SPIR-V synthesis and reflection assertions in `engine/tools/shader-build/assets/tests.rs`
- [ ] Run: `cargo test --release --locked -p falx-shader-build -p falx-runtime -- velocity` and verify AlphaClip/WPO skinned velocity pass compiles and binds Slot 2 cleanly
- [ ] Git checkpoint via `git-workflow`; record commit hash and subject

### Task 3: Visible-First Cull-Before-Skinning, Batched Single Compute Pass, and Stationary Skip

**Files:**
- Modify: `engine/assets/shaders/system/skinning.wesl`
- Modify: `engine/runtime/render/skinning.rs`
- Modify: `engine/runtime/render/view/queue.rs`
- Modify: `engine/runtime/render/pipeline/pipeline.rs`
- Modify: `engine/runtime/render/pipeline/tests/skinning.rs`

**Acceptance:** Skinned meshes culled from all primary, shadow, and planar views incur zero GPU skinning dispatches and zero palette uploads; visible dirty meshes execute inside one single RenderGraph Compute Pass using one merged frame palette buffer; unchanged poses with valid committed buffers skip redundant deformation while preserving dual-buffer velocity history.

- [ ] Add `@group(0) @binding(4) var<uniform> params: vec4u` (`palette_offset`, `vertex_count`, `stride`, `flags`) to `engine/assets/shaders/system/skinning.wesl` and update `SkinningParams` in `engine/runtime/render/skinning.rs`
- [ ] Refactor `engine/runtime/render/pipeline/pipeline.rs` and `engine/runtime/render/view/queue.rs` so view/shadow/planar culling marks visible skinning slots before scheduling a single batched `"Skinning"` Compute Pass, and skip redundant dispatch when an object's `SkinPose` matches its committed buffer
- [ ] Add tests in `engine/runtime/render/pipeline/tests/skinning.rs` verifying `dispatches == 0` for off-screen actors, single-pass batching for multi-actor scenes, stationary skip, and continuous velocity history
- [ ] Run: `cargo test --release --locked -p falx-runtime -- skinning` and verify all skinning and render pipeline tests pass
- [ ] Git checkpoint via `git-workflow`; record commit hash and subject

### Task 4: 60 Hz to High-Refresh Interpolation and Runtime Semantic/Allocation Fixes

**Files:**
- Modify: `engine/runtime/animation/player.rs`
- Modify: `engine/runtime/animation/player/grounding.rs`
- Modify: `engine/runtime/animation/player/grounding/tests.rs`
- Modify: `engine/runtime/animation/player/inertia.rs`
- Modify: `engine/runtime/animation/player/locomotion.rs`
- Modify: `engine/runtime/animation/player/pipeline.rs`
- Modify: `engine/runtime/animation/character.rs`
- Modify: `engine/runtime/animation/controller.rs`
- Modify: `engine/runtime/animation/tests.rs`

**Acceptance:** `AnimationClock::render_alpha()` drives smooth render-only interpolation of root `Pose` and skeletal `SkinPose` between 60 Hz ticks (bypassing cleanly on teleport, hot-reload, or `drive()`); `Player::curve()` attenuates base curves on non-additive override slots lacking the curve; `Ground` world contacts blend smoothly on lock/release; strided actors preserve inertial transitions; ground normals use inverse-transpose; event origins avoid unconditional per-tick clones and `commit_palettes` updates existing `SkinPose` components in place.

- [ ] Expose `AnimationClock::render_alpha()` and add render-only `RenderPoseHistory` interpolation in `engine/runtime/animation/character.rs` without mutating 60 Hz logical poses
- [ ] Fix `Player::curve()` override-slot attenuation in `engine/runtime/animation/player.rs`, add smooth lock/release blending and inverse-transpose normal transform in `engine/runtime/animation/player/grounding.rs` and `engine/runtime/animation/controller.rs`, and preserve inertia under `stride > 1` in `engine/runtime/animation/player/inertia.rs` and `engine/runtime/animation/player/locomotion.rs`
- [ ] Eliminate unnecessary per-tick `event_origin` cloning and per-frame `Commands::insert(SkinPose)` churn in `engine/runtime/animation/character.rs` and add comprehensive unit tests in `engine/runtime/animation/tests.rs` and `engine/runtime/animation/player/grounding/tests.rs`
- [ ] Run: `cargo test --release --locked -p falx-runtime -- animation` and verify high-refresh interpolation, curve attenuation, smooth foot locking, strided inertia, and normal transform regressions pass
- [ ] Git checkpoint via `git-workflow`; record commit hash and subject

### Task 5: Wave 1 Cross-Platform Integration Gate and Verification

**Files:**
- Test/Verify: `cargo test --release --locked -p falx-runtime -p falx-build -p falx-shader-build -p falx-editor -p falx-cli`
- Test/Verify: `cargo clippy --workspace --all-targets --release --locked -- -D warnings`
- Test/Verify: `cargo clippy --target wasm32-unknown-unknown -p falx-web -p falx-editor --release --locked -- -D warnings`

**Acceptance:** All Track 1 unit/integration tests, host and `wasm32` Clippy `-D warnings`, and CLI migration verification on a temporary copy pass with zero regressions before Wave 2A begins.

- [ ] Run full Release Rust test suite and host + `wasm32` Clippy checks in `.worktree/animation-5star`
- [ ] Verify `falx-cli migrate-animation --dry-run` and real migration on generated courier/locomotion projects in `build/verification/track1-migrate/` and remove temporary outputs
- [ ] Git checkpoint via `git-workflow`; record Track 1 integration commit hash and subject
