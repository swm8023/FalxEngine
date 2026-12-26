# Unified System, Compute, and Post-Process Shader 2.0 Implementation Plan

> **For agentic workers:** REQUIRED SKILL: Use implement to execute this plan task-by-task. Respect the handed-off git_state: inherit prepared, otherwise prepare; use git-workflow for checkpoint/finalize. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Unify all built-in `System`, `Compute`, `PostProcess`, `Skybox`, and `Ui` shaders onto single-file `.wesl` authoring, unified `PipelineCache`/`ShaderIndex`/`RenderGraph` helpers, bidirectional Rust-declaration vs Naga-reflection contract validation, and modular per-effect post-processing shaders without the 720-byte hand-packed UBO or `PostSlot`.

**Scope Source:** `docs/scope/2026-12-26-unified-system-and-post-shaders.md`

**Architecture:** `falx-rg-macros` provides `#[derive(GpuUniform)]` and `RgPassParams::BINDING_SCHEMA` metadata checked against `FLXSHD02` v4 Naga reflection (`minimum_size` and `fields`) without `build.rs` codegen. `falx-shader-build` parses single-file `.wesl` `@shader(domain(...))`, `@keyword`/`@enum_keyword`, and `@pass(...)` for all domains and retires `[passes.*]`/`[variants.*]` manifests. `falx-runtime` hosts `ComputePipeline` in `PipelineCache`, exposes strict variant lookup on `ShaderIndex`, unifies fullscreen/compute pass submission in `render/features/common`, and splits `post.wesl` into `include/post_common.wesl` plus 10 focused post-process shaders coordinated via `PostChainState` on the RenderGraph `Blackboard`.

**Tech Stack:** Rust (`falx-rg-macros`, `falx-shader-build`, `falx-runtime`, `falx-cli`), WESL/WGSL + Naga (`FLXSHD02` v4), RenderGraph v2, Cargo `--release --locked` reusing root `target/`.

**Verification:** `cargo test --workspace --release --locked`, `cargo clippy --workspace --all-targets --release --locked -- -D warnings`, `cargo clippy --target wasm32-unknown-unknown -p falx-web -p falx-editor --release --locked -- -D warnings`, and `falx-cli shader-audit` on `examples/small-scene` and `examples/college-office`.

---

### Task 1: Add `#[derive(GpuUniform)]`, `RgPassParams::BINDING_SCHEMA`, and Bidirectional Contract Validator

**Files:**
- Modify: `engine/macros/render-graph/lib.rs`
- Modify: `engine/runtime/render/graph/params.rs`
- Modify: `engine/runtime/render/graph/graph.rs`
- Modify: `engine/runtime/render/draw_resources.rs`
- Test/Verify: `engine/runtime/render/graph/tests.rs`

**Acceptance:** `#[derive(GpuUniform)]` enforces `#[repr(C)]`, rejects unaligned bare `[f32; 3]` UBO fields at compile time, exposes zero-dependency `as_bytes` and `const LAYOUT: UniformLayout`; `#[derive(RgPassParams)]` supports `uniform_pod = T` and `optional` and generates `const BINDING_SCHEMA`; `validate_pass_contract` enforces per-variant subset ($R_v \subseteq D$), `BindingKind` compatibility, UBO byte size and field offset equality, and cross-variant union dead/typo detection ($D_{\text{required}} \subseteq \bigcup_v R_v$).

- [x] **Step 1:** Write failing unit tests in `engine/runtime/render/graph/tests.rs` covering `GpuUniform` layout/bytes, `RgPassParams::BINDING_SCHEMA`, and `validate_pass_contract` positive cases (dead-code pruned variant) plus negative cases (missing binding, kind mismatch, dead/typo binding, UBO size mismatch, UBO field offset mismatch). Run `$env:CARGO_TARGET_DIR='E:\_Code\FalxEngine-KS\target'; cargo test --manifest-path .worktree/unified-system-post-shaders/Cargo.toml --release --locked -p falx-runtime graph::tests` and confirm RED.
- [x] **Step 2:** Implement `#[derive(GpuUniform)]` and extend `#[derive(RgPassParams)]` (`uniform_pod = Type`, `optional`, `const BINDING_SCHEMA`) in `engine/macros/render-graph/lib.rs`.
- [x] **Step 3:** Add `GpuUniform`, `UniformFieldLayout`, `UniformLayout`, `ParamSlotKind`, `ParamSlotSchema`, `SystemShaderContract`, `validate_pass_contract`, and `DrawResources::uniform_pod` in `engine/runtime/render/graph/params.rs`, `engine/runtime/render/graph/graph.rs`, and `engine/runtime/render/draw_resources.rs`.
- [x] **Step 4:** Run `$env:CARGO_TARGET_DIR='E:\_Code\FalxEngine-KS\target'; cargo test --manifest-path .worktree/unified-system-post-shaders/Cargo.toml --release --locked -p falx-runtime graph::` and verify all new and existing graph/macro tests pass (GREEN).
- [x] **Step 5:** Git checkpoint via `git-workflow` for Task 1 files; record commit hash + subject.

---

### Task 2: Unify Single-File `.wesl` Non-Surface Frontend (`@pass`) and Migrate Non-Post Built-in System Shaders

**Files:**
- Modify: `engine/tools/shader-build/frontend.rs`
- Modify: `engine/tools/shader-build/v2.rs`
- Modify: `engine/tools/shader-build/v2_tests.rs`
- Modify: `engine/tools/shader-build/assets/tests.rs`
- Modify: `engine/assets/shaders/system/deferred_lighting.wesl`
- Modify: `engine/assets/shaders/system/deferred-lighting.shader.toml`
- Modify: `engine/assets/shaders/system/light_tiles.wesl`
- Modify: `engine/assets/shaders/system/light_tiles.shader.toml`
- Modify: `engine/assets/shaders/system/shadow.wesl`
- Modify: `engine/assets/shaders/system/shadow.shader.toml`
- Modify: `engine/assets/shaders/system/skinning.wesl`
- Modify: `engine/assets/shaders/system/skinning.shader.toml`
- Modify: `engine/assets/shaders/system/skybox.wesl`
- Modify: `engine/assets/shaders/system/skybox.shader.toml`
- Modify: `engine/assets/shaders/system/tone_map.wesl`
- Modify: `engine/assets/shaders/system/tone-map.shader.toml`
- Modify: `engine/assets/shaders/system/ui.wesl`
- Modify: `engine/assets/shaders/system/ui.shader.toml`
- Modify: `engine/assets/shaders/system/velocity.wesl`
- Modify: `engine/assets/shaders/system/velocity.shader.toml`
- Modify: `engine/assets/shaders/internal/compute_check.wesl`
- Modify: `engine/assets/shaders/internal/compute-check.shader.toml`

**Acceptance:** Non-Surface single-file `.wesl` shaders declare `@shader(domain(...), hidden)`, `@keyword`/`@enum_keyword`, and `@pass(role(...), ...)` on entry points; all 2-line `.shader.toml` headers compile cleanly across Web WGSL, DX12 DXIL, and Vulkan SPIR-V with Scoped Keyword pruning and `Binding.minimum_size`/`fields` preserved; manifests containing legacy `[passes.` or `[variants.` are rejected with a structured diagnostic error.

- [x] **Step 1:** Add failing unit tests in `engine/tools/shader-build/v2_tests.rs` asserting single-file `@shader(domain(...))` + `@pass(...)` + `@enum_keyword`/`@keyword` compilation for raster/compute/multi-pass non-Surface shaders and rejection of legacy `[passes.*]` manifests with clear diagnostics. Run `cargo test --release --locked -p falx-shader-build` and confirm RED.
- [x] **Step 2:** Extend `engine/tools/shader-build/frontend.rs` to parse `@pass(role(...), vertex(...), cull(...), depth_write(...))` on `@fragment`, `@compute`, and vertex-only `@vertex` entry points (including multiple `@pass` attributes on one entry point) and support `@shader(domain(...), hidden)` without `@material_params`.
- [x] **Step 3:** Update `engine/tools/shader-build/v2.rs` to reject `[passes.`/`[variants.` manifests with migration diagnostics and compile non-Surface domains through a unified single-file multi-entry path with automatic per-pass Scoped Keyword pruning.
- [x] **Step 4:** Migrate `deferred_lighting`, `light_tiles`, `shadow`, `skinning`, `skybox`, `tone_map`, `ui`, `velocity`, and `internal/compute_check` to single-file `.wesl` + 2-line `.shader.toml`, and update fixtures in `engine/tools/shader-build/assets/tests.rs` (keeping `post.shader.toml` temporarily until Task 4 or migrating it cleanly once Task 4 lands — note: if `[passes.` is rejected in Step 3, temporarily add `@pass` to `post.wesl` + 2-line `post.shader.toml` in Step 4 so `falx-shader-build` tests stay 100% green before Task 4 splits `post.wesl`!).
- [x] **Step 5:** Run `$env:CARGO_TARGET_DIR='E:\_Code\FalxEngine-KS\target'; cargo test --manifest-path .worktree/unified-system-post-shaders/Cargo.toml --release --locked -p falx-shader-build` and verify all Web/DX12/Vulkan shader-build tests pass (GREEN).
- [x] **Step 6:** Git checkpoint via `git-workflow` for Task 2 files; record commit hash + subject.

---

### Task 3: Unify `ComputePipeline` in `PipelineCache`, Strict `ShaderIndex` Lookup, and Core System/Compute Passes

**Files:**
- Modify: `engine/runtime/render/shader/pipeline_cache.rs`
- Modify: `engine/runtime/render/shader/index.rs`
- Modify: `engine/runtime/render/shader/shader.rs`
- Modify: `engine/runtime/render/features/common/common.rs`
- Modify: `engine/runtime/render/features/features.rs`
- Modify: `engine/runtime/render/features/tonemap.rs`
- Modify: `engine/runtime/render/features/tiles.rs`
- Modify: `engine/runtime/render/skinning.rs`
- Modify: `engine/runtime/render/features/skybox.rs`
- Modify: `engine/runtime/render/features/ui.rs`
- Modify: `engine/runtime/render/features/forward/forward.rs`
- Modify: `engine/runtime/render/pipeline/pipeline.rs`
- Modify: `engine/runtime/render/view/view_pass.rs`
- Test/Verify: `engine/runtime/render/shader/index.rs`

**Acceptance:** `PipelineCache` caches `ComputePipeline` via `ComputePipelineKey`; `ShaderIndex` provides strict O(1) `fullscreen_key`, `system_key`, and `compute_key` returning `Err` on unknown role or keyword (removing `tone_map_linear/srgb`, `ui_linear/srgb`, `tiled_lighting_variants` fields); `common` provides `add_compute_pass` and `add_fullscreen_pass_with_state`; `ToneMap`, `LightTiles`, `Skinning`, `Skybox`, `Ui`, and `DeferredLighting` all use `RgPassParams` + `GpuUniform` + `PipelineCache` + `FrameBindGroupCache`.

- [x] **Step 1:** Add failing unit tests in `engine/runtime/render/shader/index.rs` verifying `fullscreen_key`, `system_key`, `compute_key` strict error behavior on unknown role/keyword/type mismatch and `ComputePipelineKey` lookup. Run `cargo test --release --locked -p falx-runtime render::shader` and confirm RED.
- [x] **Step 2:** Add `ComputePipelineKey` / `ComputePipelineEntry` to `engine/runtime/render/shader/pipeline_cache.rs` (retiring `tile_program` ad-hoc cache) and refactor `engine/runtime/render/shader/index.rs` to unified strict `(role, scoped_variant_hash)` lookup plus contract validation helper.
- [x] **Step 3:** Add `add_compute_pass` and `add_fullscreen_pass_with_state` to `engine/runtime/render/features/common/common.rs`.
- [x] **Step 4:** Migrate `tonemap.rs`, `tiles.rs`, `skinning.rs`, `skybox.rs`, `ui.rs`, and `forward.rs` (`DeferredLighting` & `OpaqueSnapshot`) to `GpuUniform` + `RgPassParams` + unified `PipelineCache` / `ShaderIndex` / `FrameBindGroupCache`, and expose each pass's `SystemShaderContract`.
- [x] **Step 5:** Run `$env:CARGO_TARGET_DIR='E:\_Code\FalxEngine-KS\target'; cargo test --manifest-path .worktree/unified-system-post-shaders/Cargo.toml --release --locked -p falx-runtime` and verify all runtime render, skinning, deferred, and UI tests pass (GREEN).
- [x] **Step 6:** Git checkpoint via `git-workflow` for Task 3 files; record commit hash + subject.

---

### Task 4: Split Monolithic `post.wesl` into `include/post_common.wesl` + 10 Modular Single-File Post Shaders

**Files:**
- Create: `engine/assets/shaders/include/post_common.wesl`
- Create: `engine/assets/shaders/system/post_snapshot.wesl`
- Create: `engine/assets/shaders/system/post-snapshot.shader.toml`
- Create: `engine/assets/shaders/system/post_ao.wesl`
- Create: `engine/assets/shaders/system/post-ao.shader.toml`
- Create: `engine/assets/shaders/system/post_atmosphere.wesl`
- Create: `engine/assets/shaders/system/post-atmosphere.shader.toml`
- Create: `engine/assets/shaders/system/post_taa.wesl`
- Create: `engine/assets/shaders/system/post-taa.shader.toml`
- Create: `engine/assets/shaders/system/post_exposure.wesl`
- Create: `engine/assets/shaders/system/post-exposure.shader.toml`
- Create: `engine/assets/shaders/system/post_dof.wesl`
- Create: `engine/assets/shaders/system/post-dof.shader.toml`
- Create: `engine/assets/shaders/system/post_motion_blur.wesl`
- Create: `engine/assets/shaders/system/post-motion-blur.shader.toml`
- Create: `engine/assets/shaders/system/post_bloom.wesl`
- Create: `engine/assets/shaders/system/post-bloom.shader.toml`
- Create: `engine/assets/shaders/system/post_local_exposure.wesl`
- Create: `engine/assets/shaders/system/post-local-exposure.shader.toml`
- Create: `engine/assets/shaders/system/post_color.wesl`
- Create: `engine/assets/shaders/system/post-color.shader.toml`
- Modify: `engine/tools/shader-build/lib.rs`
- Modify: `engine/tools/shader-build/v2_tests.rs`
- Modify: `engine/tools/shader-build/assets/tests.rs`
- Modify: `engine/tools/cli/project_assets.rs`

**Acceptance:** All 10 modular post-process shaders and `include/post_common.wesl` compile cleanly across Web WGSL, DX12 DXIL, and Vulkan SPIR-V with independent small UBOs and static specialization keywords (`ENABLE_FLARE`, `OUTPUT_SRGB`, `FILMIC`); `falx-cli` compiles all 10 modular post shaders instead of monolithic `post.shader.toml`.

- [x] **Step 1:** Create `engine/assets/shaders/include/post_common.wesl` with shared fullscreen triangle vertex helper (`Screen`, `fullscreen_vertex`), depth linearization, world unprojection, octahedral normal pack/unpack, luminance, `linear_to_srgb`, `extract_light`, and `tent_9tap`, and update `tone_map.wesl` to import `falx::post_common`.
- [x] **Step 2:** Create the 10 modular post-process `.wesl` + 2-line `.shader.toml` pairs preserving exact shading math from the original `post.wesl` while replacing the 720-byte `Post` struct with focused per-effect UBO structs and static `@keyword` toggles (`ENABLE_FLARE` in `post_bloom.wesl`, `OUTPUT_SRGB` / `FILMIC` in `post_color.wesl`).
- [x] **Step 3:** Remove old `engine/assets/shaders/system/post.wesl` and `engine/assets/shaders/system/post.shader.toml`; update `engine/tools/cli/project_assets.rs`, `engine/tools/shader-build/lib.rs`, `engine/tools/shader-build/v2_tests.rs`, and `engine/tools/shader-build/assets/tests.rs` to reference all 10 modular post manifests.
- [x] **Step 4:** Run `$env:CARGO_TARGET_DIR='E:\_Code\FalxEngine-KS\target'; cargo test --manifest-path .worktree/unified-system-post-shaders/Cargo.toml --release --locked -p falx-shader-build` and verify every modular post shader compiles across Web, DX12, and Vulkan with Blake3 dedup and exact reflection fields.
- [x] **Step 5:** Git checkpoint via `git-workflow` for Task 4 files; record commit hash + subject.

---

### Task 5: Refactor `render/features/post/` onto `PostChainState`, Per-Effect `GpuUniform`/`RgPassParams`, and Full Contract Test Gate

**Files:**
- Modify: `engine/runtime/render/features/post/post.rs`
- Modify: `engine/runtime/render/features/post/setup.rs`
- Modify: `engine/runtime/render/features/post/effects.rs`
- Modify: `engine/runtime/render/features/post/tests.rs`
- Modify: `engine/runtime/render/features/skybox.rs`
- Modify: `engine/runtime/render/pipeline/pipeline.rs`
- Modify: `engine/runtime/render/pipeline/tests/tests.rs`
- Modify: `engine/runtime/render/pipeline/tests/post_stack.rs`
- Create: `engine/tools/shader-build/tests/system_contracts.rs`

**Acceptance:** Monolithic `build_uniforms` (720 B) and `PostSlot` enum are completely removed; all 10 post-process effects use independent `#[derive(GpuUniform)]` UBOs, `#[derive(RgPassParams)]`, `common::add_fullscreen_pass`/`add_fullscreen_pass_with_state`, and `PostChainState` on the RenderGraph `Blackboard`; inactive effects allocate zero UBOs/RTs; runtime warm-up validates system contracts returning structured `Err` on mismatch; zero-GPU `system_contracts` test validates 100% of built-in System, Compute, Skybox, Ui, and PostProcess contracts against compiled `FLXSHD02` reflection.

- [ ] **Step 1:** Run existing post-process and pipeline tests (`cargo test --release --locked -p falx-runtime render::features::post render::pipeline::tests`) to record the behavior-preserving baseline.
- [ ] **Step 2:** Replace `build_uniforms` (720 B) and `PostSlot` in `engine/runtime/render/features/post/` with `PostChainState` (published into RenderGraph `Blackboard`), per-effect `#[derive(GpuUniform)]` structs, `#[derive(RgPassParams)]` parameter blocks, `common::add_fullscreen_pass` / `add_fullscreen_pass_with_state`, and `SystemShaderContract` exports; update `SkyboxFeature` exterior fog pass to use `post_atmosphere`'s typed `ExteriorParamsGpu` and `RgPassParams`.
- [ ] **Step 3:** Wire runtime contract validation on `ShaderIndex` / `PipelineCache` warm-up (returning structured `Err` on mismatch) and add the full zero-GPU integration test `engine/tools/shader-build/tests/system_contracts.rs` verifying every registered built-in `SystemShaderContract` against freshly compiled `FLXSHD02` shaders.
- [ ] **Step 4:** Update test shader library fixtures in `engine/runtime/render/pipeline/tests/tests.rs` and `post_stack.rs` to match the modular post shaders and verify zero unused/legacy `post.shader.toml` references remain.
- [ ] **Step 5:** Run `$env:CARGO_TARGET_DIR='E:\_Code\FalxEngine-KS\target'; cargo test --manifest-path .worktree/unified-system-post-shaders/Cargo.toml --release --locked -p falx-runtime -p falx-shader-build` and verify all runtime, post-stack, and full contract tests pass.
- [ ] **Step 6:** Git checkpoint via `git-workflow` for Task 5 files; record commit hash + subject.

---

### Task 6: Full Workspace Verification, Multi-Target Clippy, Example Audits, and Wiki Sync

**Files:**
- Modify: `docs/wiki/engine/shader-and-material.md`
- Modify: `docs/wiki/engine/architecture.md`
- Test/Verify: `cargo test --workspace --release --locked`
- Test/Verify: `cargo clippy --workspace --all-targets --release --locked -- -D warnings`
- Test/Verify: `cargo clippy --target wasm32-unknown-unknown -p falx-web -p falx-editor --release --locked -- -D warnings`
- Test/Verify: `falx-cli shader-audit`

**Acceptance:** Zero `[passes.`/`[variants.` manifests remain under `engine/assets/shaders/`; full workspace tests, host + wasm32 clippy (`-D warnings`), and `falx-cli shader-audit` on `examples/small-scene` and `examples/college-office` all pass; `docs/wiki/engine/shader-and-material.md` and `docs/wiki/engine/architecture.md` accurately reflect the new single-file non-Surface shader pipeline, Compute `PipelineCache`, bidirectional contract validation, and modular post-processing architecture.

- [ ] **Step 1:** Sync `docs/wiki/engine/shader-and-material.md` and `docs/wiki/engine/architecture.md` with the implemented single-file `@pass` syntax, Compute `PipelineCache`, `#[derive(GpuUniform)]` / `RgPassParams` bidirectional contract check, and 10 modular post-process shaders (removing obsolete `post.wesl` / `[passes.*]` descriptions).
- [ ] **Step 2:** Verify `rg "\[passes\.|\[variants\." .worktree/unified-system-post-shaders/engine/assets/shaders` returns empty, and run full `$env:CARGO_TARGET_DIR='E:\_Code\FalxEngine-KS\target'; cargo test --manifest-path .worktree/unified-system-post-shaders/Cargo.toml --workspace --release --locked`.
- [ ] **Step 3:** Run host and wasm32 clippy (`cargo clippy --workspace --all-targets --release --locked -- -D warnings` and `cargo clippy --target wasm32-unknown-unknown -p falx-web -p falx-editor --release --locked -- -D warnings`) and run `falx-cli shader-audit` against `examples/small-scene` and `examples/college-office`; confirm zero warnings and zero errors.
- [ ] **Step 4:** Git checkpoint via `git-workflow` for wiki and any final verification fixes, then proceed to `git-workflow` `finalize`.
