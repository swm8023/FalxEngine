# Shader 2.0 Enum Keywords and 3-Bit Stencil Deferred Implementation Plan

> **For agentic workers:** REQUIRED SKILL: Use implement to execute this plan task-by-task. Respect the handed-off git_state: inherit prepared, otherwise prepare; use git-workflow for checkpoint/finalize. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Extend Shader 2.0 static keyword reflection (enum labels, `@surface_option`, `@hidden`, `@visible_if` with enum/render-state linking), converge `StandardLit` and upgrade all workspace materials, and upgrade Deferred Lighting to 3-bit Stencil single-RenderPass specialized dispatch on `Depth24PlusStencil8`.

**Scope Source:** `docs/scope/2026-12-25-shader-enum-keywords-and-stencil-deferred.md`

**Architecture:** `falx-shader-build` parses new WESL 2.0 keyword metadata into `FLXSHD02` v4 and reflects static per-variant `ShadingModelId`; `falx-editor` renders `@surface_option` keywords inside the top Surface Options card and evaluates enum/render-state `@visible_if`; `falx-runtime` adds `Depth24PlusStencil8` + 3-bit `StencilState` (`mask = 0x07`) with `DepthOnly` SRV views so GBuffer BasePass stamps static `ShadingModelId` and a single Lighting RenderPass dispatches specialized `deferred_lighting.wesl` PSOs (`1..=7`) for active models only.

**Tech Stack:** Rust (`falx-runtime`, `falx-shader-build`, `falx-build`, `falx-cli`, `falx-editor`, `wgpu`, `wesl`, `naga`), WESL/WGSL, TypeScript + React (`engine/editor/ui`), Node test runner.

**Verification:** `cargo test --workspace --release --locked`, `cargo clippy --workspace --all-targets --release --locked -- -D warnings`, `cargo clippy --target wasm32-unknown-unknown -p falx-web -p falx-editor --release --locked -- -D warnings`, `node --test` editor & tool suites.

---

### Task 1: FLXSHD02 v4 Schema and WESL 2.0 Enum Keyword Frontend Reflection

**Files:**
- Modify: `engine/runtime/fileloader/shader_v2.rs`
- Modify: `engine/runtime/fileloader/material_v2.rs`
- Modify: `engine/tools/shader-build/frontend.rs`
- Modify: `engine/tools/shader-build/scope.rs`
- Modify: `engine/tools/shader-build/v2.rs`
- Test/Verify: `engine/tools/shader-build/v2_tests.rs`

**Acceptance:** `@enum_keyword(...)`, `@surface_option`, `@hidden`, and `@visible_if(...)` on `@keyword` parse cleanly with line/column diagnostics on invalid inputs, round-trip through `FLXSHD02` v4 (`SHADER_LIB_V2_VERSION = 4`), derive per-variant static `ShaderCapabilities.shading_model`, and `material_v2` derives `DOUBLE_SIDED` automatically from `cull == none`.

- [x] **Step 1:** Write RED unit tests in `engine/runtime/fileloader/shader_v2.rs` and `engine/tools/shader-build/v2_tests.rs` covering `UiKeywordOption`/`UiKeywordSchema` v4 round-trip, `@enum_keyword`/`@surface_option`/`@hidden`/`@visible_if` parsing, invalid enum diagnostics, and static per-variant `ShadingModelId` reflection; run `cargo test --release --locked -p falx-runtime shader_v2` and `cargo test --release --locked -p falx-shader-build` to confirm failure.
- [x] **Step 2:** Implement `UiKeywordOption`, `UiKeywordSchema` extensions, `SHADER_LIB_V2_VERSION = 4`, `COOKER_VERSION = 11`, and `cull == MaterialCullMode::None` -> `DOUBLE_SIDED` derivation in `shader_v2.rs` and `material_v2.rs`.
- [x] **Step 3:** Implement `@enum_keyword`, `@surface_option`, `@hidden`, `@visible_if` keyword parsing in `frontend.rs` and static `ShaderCapabilities.shading_model` reflection for specialized enum-switched shaders in `scope.rs` and `v2.rs`.
- [x] **Step 4:** Run `cargo test --release --locked -p falx-runtime fileloader` and `cargo test --release --locked -p falx-shader-build`; verify all unit tests pass cleanly.
- [x] **Step 5:** Git checkpoint via `git-workflow` for Task 1 files; record commit hash and subject.

---

### Task 2: StandardLit Switch Convergence, Clean GBuffer Packing, and Workspace Material Upgrade

**Files:**
- Modify: `engine/assets/shaders/surface/lit.wesl`
- Modify: `engine/assets/shaders/include/passes.wesl`
- Modify: `engine/assets/shaders/include/shading.wesl`
- Modify: `engine/tools/resource-build/material_v2.rs`
- Modify: `engine/tools/cli/migrate_materials.rs`
- Modify: `engine/tools/cli/project_assets.rs`
- Modify: `examples/shader-material-v2-demo/assets/materials/`
- Modify: `examples/small-scene/assets/materials/`
- Modify: `examples/college-office/assets/materials/`
- Modify: `examples/starfall-front/assets/materials/`
- Test/Verify: `engine/tools/shader-build/v2_tests.rs`

**Acceptance:** `lit.wesl` exposes single-select `SHADING_MODEL` (`1..=7`, `@surface_option`), `USE_TRANSMISSION` (`@surface_option`), `AO_SOURCE` (`0..=2`), hidden `@bind_keyword` texture toggles, and hidden `DOUBLE_SIDED`; `USE_CLEARCOAT` and cross-model coat overlays are completely removed; `passes.wesl` never implicitly promotes `DefaultLit` to `SpecularTint`; all tracked and local `examples/` `.material.toml` files, glTF importer, and `migrate-materials` emit only the new keywords.

- [x] **Step 1:** Update `lit.wesl` with `@enum_keyword` for `SHADING_MODEL` and `AO_SOURCE`, `@surface_option` on `SHADING_MODEL`/`USE_TRANSMISSION`, `@hidden` on `@bind_keyword` texture toggles and `DOUBLE_SIDED`, `@visible_if` using enum labels and `blend == mask`, and strict single-model evaluation with no `USE_CLEARCOAT` or cross-model coat overlay.
- [x] **Step 2:** Update `passes.wesl` (`pack_surface_gbuffer` and `evaluate_forward_surface`) to remove implicit `DefaultLit -> SpecularTint` promotion and strip cross-model coat packing from `Anisotropic` and `SpecularTint`, ensuring Forward and Deferred match 1-to-1 per `ShadingModelId`.
- [x] **Step 3:** Update glTF material import (`engine/tools/resource-build/material_v2.rs`), `engine/tools/cli/migrate_materials.rs`, `engine/tools/cli/project_assets.rs`, and scan-upgrade all `.material.toml` files across tracked and local `examples/` directories (`shader-material-v2-demo`, `small-scene`, `pbr`, `college-office`, `starfall-front`).
- [x] **Step 4:** Verify zero remaining deprecated switches (`USE_CLEARCOAT`, `USE_CLOTH`, `USE_ANISOTROPY`, `USE_FOLIAGE`, `USE_SUBSURFACE`, `USE_IRIDESCENCE`, `USE_PACKED_ORM`, `USE_OCCLUSION_MAP`) in `lit.wesl` and all `examples/**/*.material.toml`, and run `cargo test --release --locked -p falx-shader-build -p falx-build -p falx-cli` to verify all tests pass.
- [x] **Step 5:** Git checkpoint via `git-workflow` for tracked Task 2 files; record commit hash and subject.

---

### Task 3: Editor Auto-UI Surface Options Slot, Enum Labels, and Render-State Linking

**Files:**
- Modify: `engine/editor/ui/src/core/types.ts`
- Modify: `engine/editor/ui/src/core/materialSchema.ts`
- Modify: `engine/editor/ui/src/core/propertySchema.ts`
- Modify: `engine/editor/ui/src/panels/MaterialInspector2.tsx`
- Modify: `engine/editor/ui/src/core/materialSchema.test.mjs`
- Modify: `engine/editor/ui/src/core/propertySchema.test.mjs`

**Acceptance:** Editor Material Inspector renders `@surface_option` keywords (`SHADING_MODEL`, `USE_TRANSMISSION`) inside the top `Surface Options` card, renders enum labels instead of raw integers, hides `@hidden` keywords and evaluates `@visible_if` on keywords/params/textures against enum labels and `render_state` (`blend`, `cull`), drops the bottom "功能开关" section, and keeps `cull == none` synchronized with `DOUBLE_SIDED`.

- [x] **Step 1:** Add RED unit tests in `engine/editor/ui/src/core/materialSchema.test.mjs` and `propertySchema.test.mjs` for enum keyword labels, `surface_option` partitioning, keyword `hidden`/`visible_if`, enum-label & `blend == mask` `evalVisibleIf`, and `cull == none` <-> `DOUBLE_SIDED` synchronization; run `node --test` to confirm failures.
- [x] **Step 2:** Update `types.ts`, `materialSchema.ts`, `propertySchema.ts`, and `MaterialInspector2.tsx` to implement all schema extensions, top `Surface Options` keyword rendering, and render-state sync.
- [x] **Step 3:** Run `node --test` on `engine/editor/ui/src/core/*.test.mjs` and run frontend typecheck (`npm --prefix engine/editor/ui run build` or `tsc --noEmit`) to verify all checks pass.
- [x] **Step 4:** Git checkpoint via `git-workflow` for Task 3 files; record commit hash and subject.

---

### Task 4: RHI and RenderGraph Depth24PlusStencil8, 3-Bit StencilState, and DepthOnly SRV Support

**Files:**
- Modify: `engine/runtime/rhi/api/gfx.rs`
- Modify: `engine/runtime/rhi/api/gpu.rs`
- Modify: `engine/runtime/rhi/wgpu/wgpu_device.rs`
- Modify: `engine/runtime/rhi/wgpu/gpu_device.rs`
- Modify: `engine/runtime/render/graph/resource.rs`
- Modify: `engine/runtime/render/graph/allocator.rs`
- Modify: `engine/runtime/render/graph/pass.rs`
- Modify: `engine/runtime/render/graph/execute.rs`
- Modify: `engine/runtime/render/graph/tests.rs`

**Acceptance:** RHI supports `Format::Depth24PlusStencil8` (4 B/px), `StencilState` (`read_mask`, `write_mask`, front/back ops), independent `DepthAttachment.ops` and `stencil_ops`, `RasterPass::set_stencil_reference(u32)`, and `RenderGraph` exposes read-only depth + stencil-write and full depth-stencil read-only attachment modes while automatically providing `TextureAspect::Depth` SRV views for depth-stencil textures.

- [x] **Step 1:** Add RED unit tests in `engine/runtime/rhi/api/gfx.rs` and `engine/runtime/render/graph/tests.rs` verifying `Depth24PlusStencil8` metadata (`is_depth`, `has_stencil`, 4 B/px), `StencilState` hashing/equality, and RenderGraph read-only depth + stencil-write / dual-readonly + `DepthOnly` SRV compilation; run `cargo test --release --locked -p falx-runtime` to confirm failures.
- [x] **Step 2:** Implement `Format::Depth24PlusStencil8`, `StencilOp`, `StencilFaceState`, `StencilState`, `DepthState.stencil`, `DepthAttachment.stencil_ops`, `RenderCommand::StencilRef`, and `RasterPass::set_stencil_reference` across `gfx.rs`, `gpu.rs`, `wgpu_device.rs`, and `gpu_device.rs`.
- [x] **Step 3:** Update `RenderGraph` (`resource.rs`, `allocator.rs`, `pass.rs`, `execute.rs`) to allocate `Depth24PlusStencil8` with cached `TextureAspect::Depth` SRV view, support independent depth/stencil attachment access (PrePass clear both, GBuffer depth-readonly + stencil-write, Lighting depth+stencil-readonly), and keep barrier tracking clean.
- [x] **Step 4:** Run `cargo test --release --locked -p falx-runtime rhi` and `cargo test --release --locked -p falx-runtime graph` to confirm all tests pass.
- [x] **Step 5:** Git checkpoint via `git-workflow` for Task 4 files; record commit hash and subject.

---

### Task 5: Specialized deferred_lighting.wesl and Single-RenderPass 3-Bit Stencil Dispatch

**Files:**
- Modify: `engine/assets/shaders/system/deferred_lighting.wesl`
- Modify: `engine/assets/shaders/system/deferred-lighting.shader.toml`
- Modify: `engine/runtime/render/features/features.rs`
- Modify: `engine/runtime/render/features/forward/forward.rs`
- Modify: `engine/runtime/render/features/planar/planar.rs`
- Modify: `engine/runtime/render/shader/index.rs`
- Modify: `engine/runtime/render/shader/pipeline_cache.rs`
- Modify: `engine/runtime/render/scene_draw/scene_draw.rs`
- Modify: `engine/runtime/render/view/queue.rs`
- Modify: `engine/runtime/render/view/setup.rs`

**Acceptance:** Main scene and planar reflection depth buffers use `Depth24PlusStencil8` (`SHADOW_DEPTH` stays `Depth32Float`); `deferred_lighting.wesl` compiles specialized variants `DEFERRED_SHADING_MODEL = 0..=7` (`1 = DefaultLit` strips `gb_d` binding and extended BRDFs, `4`/`6` strip coat branches); BasePass stamps static `ShadingModelId` (`0..=7`) into low 3-bit Stencil (`write_mask = 0x07`) and records `active_shading_models: u8`; Lighting executes inside a single RenderPass looping only active models `1..=7` with `Compare::Equal`, `read_mask = 0x07`, `set_stencil_reference(id)`, and `DepthOnly` SRV depth sampling, while `debug_mode != 0` renders fullscreen via variant `0`.

- [ ] **Step 1:** Update `deferred_lighting.wesl` and `deferred-lighting.shader.toml` with `override DEFERRED_SHADING_MODEL: i32 = 0;` (`0..=7`), compile-time specialized model unpack/BRDF paths, and coat removal on `Anisotropic`/`SpecularTint`.
- [ ] **Step 2:** Extend `PipelineKey` / `PipelineCache` (`StencilMode` enum: `None`, `BasePassWrite3Bit`, `LightingTest3Bit`) and `ShaderIndex` (`tiled_lighting_key(format, shading_model, debug_view_mode)`), and add `stencil_ref: u8` + per-list `active_shading_models: u8` tracking in `scene_draw`, `view/queue.rs`, and `view/setup.rs`.
- [ ] **Step 3:** Switch `DEPTH` in `features.rs` to `gfx::Format::Depth24PlusStencil8` (leaving `SHADOW_DEPTH = Depth32Float`), wire GBuffer BasePass (depth-readonly + stencil-write `0x07` + `set_stencil_reference`), wire `schedule_lighting` (single RenderPass, read-only DepthStencil + `DepthOnly` SRV, active-model `1..=7` loop + debug mode `0`), and mirror the same stencil flow in `planar.rs`.
- [ ] **Step 4:** Add/update tests in `engine/runtime/render/features/features.rs` and `engine/tools/shader-build/v2_tests.rs` asserting `DefaultLit` deferred lighting variant has no `gb_d` binding, Stencil PSO keys enforce `0x07` read/write masks, and active-model dispatch skips unused models; run `cargo test --release --locked -p falx-runtime render` and `cargo test --release --locked -p falx-shader-build`.
- [ ] **Step 5:** Git checkpoint via `git-workflow` for Task 5 files; record commit hash and subject.

---

### Task 6: Full-Workspace Build, 4-Platform Clippy, and Regression Verification

**Files:**
- Modify: `engine/tools/post-processing.test.mjs`
- Test/Verify: `cargo test --workspace --release --locked`
- Test/Verify: `cargo clippy --workspace --all-targets --release --locked -- -D warnings`
- Test/Verify: `cargo clippy --target wasm32-unknown-unknown -p falx-web -p falx-editor --release --locked -- -D warnings`

**Acceptance:** All workspace Rust tests, host + wasm32 strict clippy checks, Node/editor UI tests, and `falx shader-audit` pass with zero warnings and zero regressions.

- [ ] **Step 1:** Update `engine/tools/post-processing.test.mjs` and any remaining integration tests referencing old `lit.wesl` boolean keywords (`USE_CLEARCOAT`, `USE_CLOTH`, etc.) to the new enum keywords.
- [ ] **Step 2:** Run `cargo test --workspace --release --locked`, `cargo clippy --workspace --all-targets --release --locked -- -D warnings`, and `cargo clippy --target wasm32-unknown-unknown -p falx-web -p falx-editor --release --locked -- -D warnings` reusing root `target/`; verify zero errors and zero warnings.
- [ ] **Step 3:** Run `node --test` suites (editor UI + tool tests) and `falx shader-audit` on `examples/shader-material-v2-demo` and `examples/small-scene`; verify clean variant counts and stencil-ready deferred shader compilation.
- [ ] **Step 4:** Git checkpoint via `git-workflow` for any test/integration updates; record commit hash and subject.

---

### Task 7: Sync Project Wiki and Finalize Git Workflow

**Files:**
- Modify: `docs/wiki/engine/shader-and-material.md`
- Test/Verify: `docs/scope/2026-12-25-shader-enum-keywords-and-stencil-deferred.md`

**Acceptance:** `docs/wiki/engine/shader-and-material.md` accurately documents `@enum_keyword`, `@surface_option`, keyword `@hidden`/`@visible_if`, converged `StandardLit` switches, `FLXSHD02` v4, `Depth24PlusStencil8`, and 3-bit Stencil single-RenderPass Deferred dispatch; all changes are verified and finalized via `git-workflow`.

- [ ] **Step 1:** Update `docs/wiki/engine/shader-and-material.md` following the `wiki` skill conventions to reflect all implemented architecture and syntax changes.
- [ ] **Step 2:** Verify all markdown links and accuracy against the implemented code and spec acceptance checklist.
- [ ] **Step 3:** Git checkpoint via `git-workflow` for wiki and plan checkbox updates, then run `git-workflow` `finalize` (`complete`) to push, merge to `main`, and clean up the worktree/branch per `docs/user/git-preferences.md`.
