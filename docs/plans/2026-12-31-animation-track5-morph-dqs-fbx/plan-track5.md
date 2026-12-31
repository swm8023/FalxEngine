# Track 5: Morph Targets, Dual-Quaternion Skinning & Host-Only FBX Import Implementation Plan

> **For agentic workers:** REQUIRED SKILL: Use implement to execute this plan task-by-task. Respect the handed-off git_state: inherit prepared, otherwise prepare; use git-workflow for checkpoint/finalize. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Deliver full Morph Target (BlendShape) deformation through glTF/FBX/FLXANM02/Player/Compute Skinning + velocity field, optional Dual-Quaternion Skinning (DQS) preventing twist volume collapse with automatic non-uniform scale fallback, and host-only `ufbx` Binary/ASCII FBX import while keeping `falx-runtime` and `wasm32`/Android 100% pure Rust.
**Scope Source:** `docs/scope/2026-12-31-animation-track5-morph-dqs-fbx.md`
**Architecture:** Three strictly disjoint parallel worker modules: T5-A sparse `MorphTargets` binary codec (`FLXMRP01`) and runtime `MorphState`/priority/LOD remapper, T5-B unified Compute `skinning.wesl` (sparse vertex-CSR Morph pre-pass + DQS + LBS), `DualQuat`/`SkinMode` math & `SkinBounds` morph envelope, and T5-C host-only `#[cfg(not(target_arch = "wasm32"))]` `ufbx` FBX importer (`import_fbx.rs`); followed by Parent integration into `cooked.rs`, `clip_codec.rs`, `import_gltf.rs`, `gltf_animation.rs`, `registry.rs`, `cook.rs`, `player.rs`, `character.rs`, `render/{resource,skinning,pbr,sync}`, and full Release + `wasm32` + shader-build verification.
**Tech Stack:** Pure Rust (`falx-runtime`, `falx-shader-build`, `wasm32`/Android), host-only `ufbx 0.11.8` in `falx-build`, WESL Compute shader (`skinning.wesl` -> WGSL/SPIR-V/DXIL), `glam`, `bevy_ecs`.
**Verification:** `cargo test --release --locked -p falx-runtime --lib`, `cargo test --release --locked -p falx-shader-build --lib --test system_contracts`, `cargo test --release --locked -p falx-build --lib --test animation`, `cargo test --release --locked -p falx-cli --bin falx-cli -- --skip workspace_examples_load_cook`, `cargo check --target wasm32-unknown-unknown -p falx-web -p falx-editor --release --locked`, `cargo clippy --release --locked`, and `node --test engine/tools/character-animation.test.mjs`.

---

### Task 1: Sparse `MorphTargets` Binary Codec & Runtime `MorphState` Synthesis (Worker T5-A)
**Files:**
- Create: `engine/runtime/fileloader/morph_codec.rs`
- Create: `engine/runtime/animation/morph.rs`
- Test/Verify: Unit tests in `morph_codec.rs` and `morph.rs` (run by Parent in Task 4)

**Acceptance:** `MorphTargets` (`FLXMRP01`) stores sparse non-zero `(vertex_index, dp, dn, dt)` CSR deltas with `build_sparse`, strict validation, per-target max-displacement envelopes, vertex-major CSR GPU packer (`pack_vertex_csr_gpu`), and lossless binary round-trip; `MorphState` blends clip morph tracks, `AnimCurves` (`CurveOutputs.morphs`), and gameplay overrides (`set_morph`) with deterministic priority and zero-weight skip on LOD name remapping.

- [ ] **Step 1:** Implement `engine/runtime/fileloader/morph_codec.rs` (`MORPH_BINARY_MAGIC`, `MorphDelta`, `MorphTargets`, `build_sparse`, `validate`, `per_target_max_abs_delta`, `pack_vertex_csr_gpu`, `encode_morph_binary`, `decode_morph_binary`, unit tests).
- [ ] **Step 2:** Implement `engine/runtime/animation/morph.rs` (`MorphWeights(Arc<[f32]>)`, `MorphState`, `blend_clip_weight`, `apply_curve_morphs`, `set_override`, `clear_override`, `resolve_for_mesh`, unit tests).
- [ ] **Step 3:** Verify `morph_codec` and `morph` unit tests via Parent Release test run (`cargo test --release --locked -p falx-runtime --lib morph`).
- [ ] **Step 4:** Record `git-workflow checkpoint` once Task 4 integration passes.

### Task 2: Compute Morph + DQS Shader, `DualQuat` Math & Morph-Aware `SkinBounds` (Worker T5-B)
**Files:**
- Modify: `engine/assets/shaders/system/skinning.wesl`
- Create: `engine/runtime/render/skinning/dqs.rs`
- Modify: `engine/runtime/render/skinning/bounds.rs`
- Test/Verify: Unit tests in `dqs.rs`, `bounds.rs`, and `falx-shader-build` compilation tests

**Acceptance:** `skinning.wesl` compiles cleanly for Web (WGSL), Vulkan/Android (SPIR-V), and DX12 (DXIL) with sparse vertex-CSR Morph pre-pass + hemisphere-aligned DQS (32 B/joint) + LBS (64 B/joint) in one pass; `dqs.rs` proves 150 deg forearm twist volume preservation significantly superior to LBS, antipodal continuity without tearing, orthogonal normals/tangents, and automatic fallback to LBS under non-uniform/mirrored scale; `SkinBounds` conservatively expands dynamic AABBs with active morph displacement envelopes.

- [ ] **Step 1:** Implement `engine/runtime/render/skinning/dqs.rs` (`SkinMode`, `DualQuat`, `can_use_dqs`, `pack_dqs_palette`, CPU reference `dqs_skin_vertex`/`lbs_skin_vertex`, and 150 deg twist volume-preservation + antipodal + non-uniform scale fallback tests).
- [ ] **Step 2:** Upgrade `engine/assets/shaders/system/skinning.wesl` to support `palette: array<vec4f>` (LBS 4 vec4s/joint & DQS 2 vec4s/joint), uniform `SkinParams` (`palette_offset`, `vertex_count`, `influence_stride`, `flags`, `morph_weight_offset`, `morph_target_count`, `_pad0`, `_pad1`), and sparse vertex-CSR `morph_offsets`/`morph_deltas`/`morph_weights` pre-skinning accumulation.
- [ ] **Step 3:** Extend `engine/runtime/render/skinning/bounds.rs` with morph displacement envelope storage and `posed_with_morphs(&self, pose, morph_weights)` conservative bounds expansion + unit tests.
- [ ] **Step 4:** Verify `dqs`, `bounds`, and `falx-shader-build` tests via Parent Release test run.
- [ ] **Step 5:** Record `git-workflow checkpoint` once Task 4 integration passes.

### Task 3: Host-Only `ufbx` FBX Importer (Worker T5-C)
**Files:**
- Create: `engine/tools/resource-build/import_fbx.rs`
- Test/Verify: Unit tests inside `import_fbx.rs` covering Binary/ASCII detection, Pre/Post Rotation, meter/Y-up normalization, skinning, BlendShape morphs, multi-AnimStack baking, and UID-stable `track_hash` reimport

**Acceptance:** Gated strictly under `#[cfg(not(target_arch = "wasm32"))]`, `import_fbx.rs` parses FBX via `ufbx 0.11.8` normalized to right-handed +Y up / meters with baked `PreRotation`/`PostRotation`/pivots, extracts multi-submesh material slots, UVs/tangents, >4-influence skin weights, sparse BlendShape morph deltas, and multi-AnimStack TRS + morph tracks with deterministic `track_hash`, matching reference glTF numerically and preserving sub-asset UIDs across reimports while keeping `wasm32` zero-`ufbx`.

- [ ] **Step 1:** Implement `engine/tools/resource-build/import_fbx.rs` using `ufbx 0.11.8` (`is_fbx_path`, `RawFbxMorphTarget`, `RawFbxMorphTrack`, `ImportedFbx`, `import_fbx`, `import_fbx_clip_with_rest_rig`).
- [ ] **Step 2:** Add comprehensive self-contained ASCII FBX unit tests (axes/unit/PreRotation check, skinning + multi-AnimStack baking, BlendShape deformer extraction, `track_hash` stability & error handling) in `import_fbx.rs`.
- [ ] **Step 3:** Verify `import_fbx` unit tests (`cargo test --release --locked -p falx-build --lib import_fbx`) and `wasm32` zero-`ufbx` check via Parent integration gate.
- [ ] **Step 4:** Record `git-workflow checkpoint` once Task 4 integration passes.

### Task 4: Parent Integration, glTF Morph Import, Render Compute Wiring & Full Verification
**Files:**
- Modify: `engine/runtime/fileloader/{fileloader.rs, cooked.rs, clip_codec.rs}`
- Modify: `engine/runtime/animation/{mod.rs, pose.rs, player.rs, player/pipeline.rs, character.rs, curve_binding.rs}`
- Modify: `engine/runtime/render/{skinning.rs, resource/resource.rs, pbr.rs, sync.rs, pipeline/tests/skinning.rs}`
- Modify: `engine/tools/resource-build/{resource_build.rs, import_gltf.rs, gltf_animation.rs, registry.rs, cook.rs, tests/animation.rs}`
- Modify: `engine/tools/shader-build/tests/system_contracts.rs` (if contract bindings updated)

**Acceptance:** Morph targets work end-to-end across glTF + FBX -> `MeshAsset` (`FLXMRP01`) + `FLXANM02` (`TrackProperty::MorphWeight`) -> `Player` (clip + `AnimCurves` + `set_morph`) -> `MorphWeights` + `SkinMode` -> Compute `skinning.wesl` + double-buffered velocity VB + `SkinBounds`; `falx-runtime`, `falx-shader-build`, `falx-build`, `falx-editor`, `falx-cli`, `wasm32`, Clippy, and `character-animation.test.mjs` all pass.

- [ ] **Step 1:** Wire `morph_codec`, `TrackProperty::MorphWeight`, `MeshAsset.morph_targets` (`MESH_MORPH_VERSION = 7`), `FLXANM02` morph weight quantization, and `Player`/`character.rs` `MorphState` + `SkinPart.skin_mode` + `MorphWeights` ECS component.
- [ ] **Step 2:** Wire `dqs.rs`, `GpuMesh` vertex-CSR morph buffers, `SkinCache` batched Morph + DQS/LBS Compute dispatch & stationary/shared key tracking, `SkinBounds` morph envelope, and `sync.rs`/`pbr.rs`/`lod_cut` forwarding.
- [ ] **Step 3:** Wire glTF `primitives[].targets`/`mesh.weights`/`"weights"` animation channels in `import_gltf.rs` + `gltf_animation.rs`, and wire host-only `import_fbx.rs` into `resource_build.rs`, `registry.rs`, and `cook.rs` with end-to-end glTF morph + FBX reimport tests.
- [ ] **Step 4:** Run full Release `cargo test` (`falx-runtime`, `falx-shader-build`, `falx-build`, `falx-editor`, `falx-cli`), `wasm32` `cargo check` (verifying zero `ufbx`), `cargo clippy --release --locked`, and `node --test engine/tools/character-animation.test.mjs`.
- [ ] **Step 5:** Update plan checkboxes and run `git-workflow checkpoint` for Track 5.
