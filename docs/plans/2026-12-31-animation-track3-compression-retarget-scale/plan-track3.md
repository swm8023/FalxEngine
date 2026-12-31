# Track 3: Animation Compression, Offline Retarget & Scale Implementation Plan

> **For agentic workers:** REQUIRED SKILL: Use implement to execute this plan task-by-task. Respect the handed-off git_state: inherit prepared, otherwise prepare; use git-workflow for checkpoint/finalize. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Deliver 5-star animation asset compression (`FLXANM02` + binary `Rig` + `SampleCursor`), offline cross-skeleton retargeting (`IkRig` + `RetargetProfile` + `falx-cli retarget`), and massive-scale CPU/GPU runtime performance (flat `Skeleton`, dirty-subtree FK, 4-wide `nlerp`, ECS parallel evaluation, adaptive screen-size URO, CPU bone LOD, `CrowdPosePool` sharing, and streaming clip residency) across all 4 platforms.
**Scope Source:** `docs/scope/2026-12-31-animation-track3-compression-retarget-scale.md`
**Architecture:** Split cleanly into three disjoint modules executed by parallel workers (T3-A pure-Rust `FLXANM02`/binary `Rig`/`SampleCursor` codecs, T3-B offline `IkRig`+`RetargetProfile` solver & CLI handler, T3-C flat `Skeleton`/dirty-FK/4-wide `nlerp`/adaptive URO/Bone LOD/`CrowdPosePool`/streaming residency), followed by parent integration into `cooked.rs`, `cook.rs`, `meta.rs`, `player.rs`, `character.rs`, `world_frame.rs`, `demand.rs`, `cli.rs`, and full 100/500-actor Release benchmarks & 4-platform verification.
**Tech Stack:** 100% pure Rust (`falx-runtime`, `falx-build`, `falx-cli`), `glam`, `bevy_ecs` (`ComputeTaskPool`), `serde`/`toml`/`serde_json`, Windows/WebGPU/Wasm/Android `.fpak` pipeline.
**Verification:** `cargo test --release --locked -p falx-runtime --lib`, `cargo test --release --locked -p falx-build --lib --test animation`, `cargo test --release --locked -p falx-cli --bin falx-cli -- --skip workspace_examples_load_cook`, `cargo check --target wasm32-unknown-unknown -p falx-web -p falx-editor --release --locked`, `cargo clippy --release --locked` (0 warnings in Track 3 files), `node --test engine/tools/character-animation.test.mjs`, plus 100/500-actor CPU P50/P95/P99 & `SkinningStats::dispatches` benchmarks.

---

### Task 1: Pure-Rust `FLXANM02` Quantized Clip Codec, `SampleCursor` & Binary `Rig` (Worker T3-A)
**Files:**
- Create: `engine/runtime/fileloader/clip_codec.rs`
- Create: `engine/runtime/fileloader/rig_codec.rs`
- Create: `engine/tools/resource-build/anim_compress.rs`
- Test/Verify: Unit tests in `clip_codec.rs`, `rig_codec.rs`, `anim_compress.rs` (run by Parent in Task 4)

**Acceptance:** `FLXANM02` (constant/rest stripping, 48-bit Smallest-Three quats, per-track 16-bit AABB Vec3, 16/32-bit timestamps, RDP key reduction, 4 tiers) achieves >=6x RAM/size compression vs `FLXANM01` on >=30-bone/>=100-key clips with `Standard` max pos error <= 1 mm & rot error <= 0.1 deg and `Lossless` error <= 1e-4, O(1) `SampleCursor` sampling, and binary `Rig` (`FLXRIG01`) faster/smaller than JSON.

- [ ] **Step 1:** Implement `engine/runtime/fileloader/clip_codec.rs` with `ANIMATION_V2_MAGIC`, `CompressionTier`, `CompressionStats`, `CompressedClip`, `CompressedTrackHeader`, `TrackEncoding`, `SampleCursor`, `compress_clip`, `encode_v2`/`decode_v2`, `to_uncompressed`, `ram_bytes`, and comprehensive accuracy/ratio/cursor tests.
- [ ] **Step 2:** Implement `engine/runtime/fileloader/rig_codec.rs` with `RIG_BINARY_MAGIC` (`FLXRIG01`), `encode_rig_binary`, `decode_rig_binary`, corruption/bounds validation, and JSON vs binary round-trip/size/speed tests.
- [ ] **Step 3:** Implement `engine/tools/resource-build/anim_compress.rs` exposing `AnimationCompressionConfig`, `compress_for_cook(clip, rig, tier) -> Result<(AnimationClipAsset, CompressionStats)>` and validation/regression tests.
- [ ] **Step 4:** Verify `clip_codec`, `rig_codec`, and `anim_compress` unit tests (`cargo test --release --locked -p falx-runtime --lib clip_codec` / `rig_codec`, `-p falx-build --lib anim_compress`) via Parent integration gate.
- [ ] **Step 5:** Record `git-workflow checkpoint` once Task 4 integration passes.

### Task 2: Offline `IkRig` + `RetargetProfile` Solver & `falx-cli retarget` (Worker T3-B)
**Files:**
- Create: `engine/runtime/animation/retarget.rs`
- Create: `engine/tools/cli/retarget.rs`
- Test/Verify: Dual-proportion (>=30% height/limb diff, distinct bone names) humanoid retarget unit tests in `retarget.rs` and CLI option/execution tests in `engine/tools/cli/retarget.rs`

**Acceptance:** `.ikrig.json` (`IkRig`, `RetargetChain`, T/A-Pose offsets) and `.retarget.json` (`RetargetProfile`, `ChainMapping`, `RootScaleMode`) validate cleanly; `retarget_clip` transfers pelvis/chain rotations with hemisphere continuity, scales root by pelvis height ratio, refines end-effectors via optional IK, passes dual-proportion (>=30% height/limb diff, distinct bone names) humanoid tests without flipping/collapse, and `engine/tools/cli/retarget.rs` exports standard `.anim.toml` + `RetargetReport`.

- [ ] **Step 1:** Implement `.ikrig.json` / `.retarget.json` schema, chain validation, and reference pose alignment in `engine/runtime/animation/retarget.rs`.
- [ ] **Step 2:** Implement fixed-rate frame retarget solver (root/pelvis height scaling, normalized chain FK transfer with hemisphere continuity, optional 2-bone/FABRIK end-effector IK refinement, `RetargetReport`) and dual-proportion humanoid tests in `engine/runtime/animation/retarget.rs`.
- [ ] **Step 3:** Implement `engine/tools/cli/retarget.rs` handling `--profile`, `--input`, `--output`, `--source-mesh`, `--target-mesh`, `--clip-index`, `--json` and writing valid `AnimationToml` output.
- [ ] **Step 4:** Verify `retarget` solver and CLI unit tests (`cargo test --release --locked -p falx-runtime --lib retarget`, `-p falx-cli --bin falx-cli retarget`) via Parent integration gate.
- [ ] **Step 5:** Record `git-workflow checkpoint` once Task 4 integration passes.

### Task 3: CPU Optimization, Dirty-Subtree FK, 4-Wide `nlerp`, Adaptive URO, Bone LOD, `CrowdPosePool` & Streaming Residency (Worker T3-C)
**Files:**
- Modify: `engine/runtime/animation/pose.rs`
- Create: `engine/runtime/animation/lod.rs`
- Create: `engine/runtime/animation/streaming.rs`
- Test/Verify: Unit tests in `pose.rs`, `lod.rs`, and `streaming.rs`

**Acceptance:** `Skeleton` exposes flat `parents`/`rest_t`/`rest_r`/`rest_s`/`depth`/`bone_lod`, `FkCache` dirty-subtree FK & `fk_lod` match `fk()` at full LOD and prune distal bones above `max_bone_lod`, 4-wide `nlerp` `blend`/`blend_lod` preserves exact `slerp` above 90 deg, `AnimationLodPolicy` computes screen-height URO/BoneLOD/crowd decisions while enforcing full precision on `critical`/socket-event actors, `CrowdPosePool` shares identical `Arc<[Mat4]>` per `CrowdPoseKey`, and `streaming.rs` computes reachable streaming clip leases.

- [ ] **Step 1:** Upgrade `engine/runtime/animation/pose.rs` with flat `parents`/`rest_t`/`rest_r`/`rest_s`/`depth`/`bone_lod`, `FkCache` dirty-subtree FK, `fk_lod`, `sample_with_cursor_lod`, and 4-wide batched `nlerp` `blend`/`blend_lod` (keeping all existing public methods backward-compatible).
- [ ] **Step 2:** Implement `engine/runtime/animation/lod.rs` with `AnimationLodTier`, `AnimationCameraView`, `AnimationLodDecision`, `AnimationLodPolicy`, `CrowdPoseKey`, `CrowdPosePool`, and unit tests.
- [ ] **Step 3:** Implement `engine/runtime/animation/streaming.rs` with `StreamingClipResidency` & `reachable_streaming_clips` for `Clip.streaming = true` graphs and unit tests.
- [ ] **Step 4:** Verify `pose`, `lod`, and `streaming` unit tests (`cargo test --release --locked -p falx-runtime --lib animation::pose`, `animation::lod`, `animation::streaming`) via Parent integration gate.
- [ ] **Step 5:** Record `git-workflow checkpoint` once Task 4 integration passes.

### Task 4: Parent Integration, Parallel ECS, Benchmarks & 4-Platform Verification
**Files:**
- Modify: `engine/runtime/fileloader/fileloader.rs`, `engine/runtime/fileloader/cooked.rs`, `engine/runtime/rig.rs`
- Modify: `engine/tools/resource-build/resource_build.rs`, `engine/tools/resource-build/meta.rs`, `engine/tools/resource-build/cook.rs`, `engine/tools/resource-build/project.rs`, `engine/tools/resource-build/tests/animation.rs`
- Modify: `engine/runtime/animation/mod.rs`, `engine/runtime/animation/schema.rs`, `engine/runtime/animation/binary.rs`, `engine/runtime/animation/player.rs`, `engine/runtime/animation/player/pipeline.rs`, `engine/runtime/animation/character.rs`, `engine/runtime/animation/stress.rs`
- Modify: `engine/runtime/application/world_frame.rs`, `engine/runtime/scene/streaming/demand.rs`
- Modify: `engine/tools/cli/cli.rs`
- Modify: existing `AnimationClipAsset { ... }` test/editor struct literals (`engine/runtime/**`, `engine/tools/**`, `engine/editor/**`)

**Acceptance:** All 3 worker modules wired with 0 warnings across host Release & `wasm32`, `step_characters` & `commit_palettes` run in parallel via `ComputeTaskPool` with deterministic parity vs single-thread, 100/500-actor benchmarks verify CPU P95 speedup & `SkinningStats::dispatches <= crowd_phase_buckets`, `FLXANM02`/binary `Rig`/dual-proportion `falx-cli retarget` E2E tests pass, and 4-platform `.fpak` byte-parity passes.

- [ ] **Step 1:** Wire `clip_codec`, `rig_codec`, `AnimationClipAsset.compressed`, `FLXANM02`, and `MESH_RIG_BINARY_VERSION = 6` into `fileloader/cooked.rs`, `rig.rs`, `falx-build` (`meta.rs`, `cook.rs`, `project.rs`), and update struct literals.
- [ ] **Step 2:** Wire `retarget`, `lod`, `streaming`, `SampleCursor`, `FkCache` dirty-subtree FK, `max_bone_lod`, ECS parallel `step_characters` + `commit_palettes` + `CrowdPosePool`, `world_frame.rs` camera LOD update, `demand.rs` streaming clip residency, and `cli.rs` `retarget` subcommand.
- [ ] **Step 3:** Add/run 100/500-actor CPU + `SkinningStats::dispatches` benchmarks, single-thread vs parallel determinism test, `FLXANM02` compression ratio/error benchmark, binary `Rig` decode benchmark, and dual-proportion `falx-cli retarget` E2E test.
- [ ] **Step 4:** Run full Release `cargo test` (`falx-runtime`, `falx-build`, `falx-editor`, `falx-cli`), `wasm32` `cargo check`, `cargo clippy --release --locked` (0 warnings in Track 3 files), and `node --test engine/tools/character-animation.test.mjs`; update checkboxes and commit Track 3 checkpoint.
