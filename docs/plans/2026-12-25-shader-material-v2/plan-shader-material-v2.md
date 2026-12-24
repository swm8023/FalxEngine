# Shader & Material 2.0 Implementation Plan

> **For agentic workers:** REQUIRED SKILL: Use implement to execute this plan task-by-task. Respect the handed-off git_state: inherit prepared, otherwise prepare; use git-workflow for checkpoint/finalize. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Deliver the complete Shader & Material 2.0 system end-to-end (single-file `.wesl` Surface authoring, auto multi-pass synthesis & keyword scope inference, end-to-end reflection + SRP Batcher 2.0, multi-level Material Inheritance + DynamicMaterial, binary `FLXSHD02`/`FLXMAT02`, dual-buffer skinned/WPO TAA Velocity, and reflection-driven Editor Auto-UI + incremental hot reload) while cleanly removing all 1.0 material/shader paths.

**Scope Source:** `docs/scope/2026-12-25-shader-material-v2.md`

**Architecture:** `falx-shader-build` parses single-file `.wesl` custom attributes and adjacent `///` doc comments via `wesl 0.6.0`, packs `MaterialParams` by alignment descending, assigns `@group(1)` bindings, synthesizes all standard/extra passes, infers per-pass keyword scopes and per-variant capabilities/active params via WESL stripping + Naga compaction, and emits Blake3-deduplicated binary `FLXSHD02` alongside separated `ShaderUiSchema`. `falx-runtime` consumes `FLXSHD02` and `FLXMAT02` (supporting multi-level sparse `parent` inheritance and `EffectiveCompileKey`) through `MaterialLayoutPool` (Per-Shader-Layout persistent SSBO), generic `ShaderIndex`, capability-gated Default geometric pass fallback, four-layer parameters (`Global/View` + `Material` + `Object.custom_data`), and dual-buffer `SkinCache` velocity, while `falx-editor` renders a 100% reflection-driven 3-section Material Inspector with incremental single-shader hot reload.

**Tech Stack:** Rust 2024 (`falx-runtime`, `falx-shader-build`, `falx-build`, `falx-cli`, `falx-editor`), `wesl 0.6.0`, `naga 30.0.0`, `wgpu 30.0.1`, React 19 + TypeScript + Zustand + Vite, WebGPU / DX12 DXIL / PC & Android Vulkan SPIR-V.

**Verification:** `cargo test --workspace`, `npm run editor:typecheck`, `npm run editor:build`, `falx shader-audit`, `falx export`, and four-platform regression across all 5 migrated Git-tracked examples plus `examples/shader-material-v2-demo`.

---

### Task 1: RHI Extensions, Pure-Rust Blake3, and `FLXSHD02` / `FLXMAT02` Binary Protocols

**Files:**
- Modify: `engine/runtime/foundation/binary.rs`
- Modify: `engine/runtime/rhi/api/gpu.rs`
- Modify: `engine/runtime/rhi/api/gfx.rs`
- Modify: `engine/runtime/rhi/wgpu/gpu_device.rs`
- Modify: `engine/runtime/fileloader/shader.rs`
- Modify: `engine/runtime/fileloader/cooked.rs`
- Modify: `engine/runtime/fileloader/fileloader.rs`
- Modify: `engine/runtime/fileloader/uid.rs`
- Delete: `engine/runtime/fileloader/pbr.rs`
- Test/Verify: `cargo test -p falx-runtime --lib fileloader`

**Acceptance:** `foundation::binary::blake3_256` matches standard Blake3 test vectors; RHI supports `ViewDimension::D2Array`, `BindingKind::Texture2DArray`, and configurable `SamplerDesc`; `FLXSHD02` (`ShaderLibrary`, `MaterialLayout`, `ShaderCapabilities`, `ShaderUiSchema`, `VariantKeyHash`) and `FLXMAT02` (parent inheritance, sparse overrides, `EffectiveCompileKey`) round-trip losslessly with zero legacy `FLXMAT01` branches or `pbr.rs` remaining.

- [x] **Step 1:** Write unit tests in `engine/runtime/foundation/binary.rs`, `engine/runtime/fileloader/shader.rs`, and `engine/runtime/fileloader/cooked.rs` verifying Blake3-256 vectors, `FLXSHD02` binary encode/decode (with & without `ShaderUiSchema`), `FLXMAT02` inheritance/override round-trip, and `Texture2DArray` binding layout mapping; run `cargo test -p falx-runtime --lib` to observe RED failure.
- [x] **Step 2:** Implement pure-Rust `blake3_256` & `f64` reader/writer helpers in `engine/runtime/foundation/binary.rs`; add `ViewDimension::D2Array`, `BindingKind::Texture2DArray`, `CookedTextureDimension::D2Array`, and `SamplerDesc` in `engine/runtime/rhi/api/{gfx,gpu}.rs` and `engine/runtime/rhi/wgpu/gpu_device.rs`.
- [x] **Step 3:** Upgrade `engine/runtime/fileloader/shader.rs` to v2 `FLXSHD02` types (`ShadingModelId`, `ShaderCapabilities`, `MaterialLayout`, `ReflectedParam`, `ReflectedTexture`, `ReflectedSampler`, `ShaderUiSchema`, `StageBlob`, `ShaderEntry`, `CompiledVariant`, `CANONICAL_FORWARD_GROUP0`/`CANONICAL_DEFERRED_GROUP0` with `user_globals` + 4 static shared samplers) and `engine/runtime/fileloader/cooked.rs` to clean `FLXMAT02` (`MaterialAsset`, `MaterialRenderState`, `ParamValue`, `SamplerDesc`, `parent`, sparse overrides), removing `FLXMAT01` legacy branches and `engine/runtime/fileloader/pbr.rs`. Add builtin `unlit_shader()` / `default_unlit_material()` UIDs in `uid.rs`. *(Note: v1 `pbr.rs` and `FLXMAT01` deletion completes atomically at Task 5 cutover to keep every intermediate checkpoint compiling GREEN.)*
- [x] **Step 4:** Run `cargo test -p falx-runtime --lib fileloader` and `cargo test -p falx-runtime --lib foundation::binary`; verify all unit tests pass (GREEN).
- [x] **Step 5:** Git checkpoint via `git-workflow` for Task 1 files; record commit hash + subject.

---

### Task 2: `falx-shader-build` 2.0 Frontend, Pass Synthesizer, Auto Keyword Scope Inference & Stripper

**Files:**
- Create: `engine/tools/shader-build/frontend.rs`
- Create: `engine/tools/shader-build/synthesize.rs`
- Create: `engine/tools/shader-build/scope.rs`
- Create: `engine/tools/shader-build/stripper.rs`
- Modify: `engine/tools/shader-build/lib.rs`
- Modify: `engine/tools/shader-build/assets.rs`
- Modify: `engine/tools/shader-build/assets/source.rs`
- Modify: `engine/tools/shader-build/assets/reflection.rs`
- Modify: `engine/tools/shader-build/assets/native.rs`
- Modify: `engine/tools/shader-build/assets/tests.rs`
- Test/Verify: `cargo test -p falx-shader-build`

**Acceptance:** A single `.wesl` shader with custom attributes and `///` doc comments (and 3-line `.shader.toml`) compiles with zero manual `@group(1)` bindings, packs `MaterialParams` in alignment-descending order, synthesizes Forward/Deferred/Shadow/PreDepth/Velocity/Planar/`@extra_pass`, automatically infers per-pass keyword scopes, collapses nested dead keyword dependencies via Blake3 IR dedup, accurately reflects per-variant `has_wpo`/`has_alpha_clip`/`has_pdo`/`can_fallback_default_*`/`active_params`/`active_textures`, validates WebGPU 16-texture budget & derivative uniformity with `.wesl` line/column errors via `BasicSourceMap`, and emits `FLXSHD02`.

- [x] **Step 1:** Write failing RED tests in `engine/tools/shader-build/assets/tests.rs` covering: single-file `.wesl` annotation + `///` Chinese UI parsing, alignment-descending `MaterialParams` packing, auto pass synthesis, automatic per-pass keyword scope inference (shading keyword absent from shadow/pre_depth/velocity; WPO keyword present in all 6 geometric passes), nested keyword collapse & Blake3 dedup, WPO/AlphaClip/PDO Default-fallback gating, WebGPU >16 texture error with `.wesl` line mapping, and `FLXSHD02` output. (Implemented in `engine/tools/shader-build/v2_tests.rs`.)
- [x] **Step 2:** Implement `frontend.rs` (parsing `wesl 0.6.0` AST `CustomAttribute` + span-matched `///` comments, stripping custom attrs, reordering `MaterialParams`, assigning `@group(1)` bindings, building `MaterialLayout` & `ShaderUiSchema`).
- [x] **Step 3:** Implement `synthesize.rs` (generating virtual Pass wrapper modules importing user hooks `eval_surface`/`eval_vertex`/`eval_alpha_clip`/`eval_custom_lighting` and `@extra_pass` entries) and `scope.rs` (per-pass WESL `keep`/`Feature::Keep` AST reachability + Naga `compact` scope inference + nested dead-branch folding + `ShaderCapabilities`/`active_params`/`active_textures` extraction).
- [x] **Step 4:** Implement `stripper.rs` (optional `[stripper]` exclusions & platform/quality rules), wire `assets.rs`, `source.rs`, `reflection.rs`, and `native.rs` (supporting `Texture2DArray`, Blake3 IR dedup cache, `BasicSourceMap` diagnostics, and `FLXSHD02` output; deleting 1.0 hardcoded whitelist validators). (1.0 v1 compile path retained until Task 5 cutover for continuous workspace buildability.)
- [x] **Step 5:** Run `cargo test -p falx-shader-build`; verify all new and existing compiler tests pass (GREEN — 25 passed, 0 failed, 4 DXC-gated ignored).
- [x] **Step 6:** Git checkpoint via `git-workflow` for Task 2 files; record commit hash + subject.

---

### Task 3: Surface 2.0 Public WESL Libraries & Built-in 2.0 Shaders (`StandardLit`, `Unlit`, Default Geometry & Dual-Buffer Skinning)

**Files:**
- Create: `engine/assets/shaders/surface.wesl`
- Create: `engine/assets/shaders/shading.wesl`
- Create: `engine/assets/shaders/lighting.wesl`
- Create: `engine/assets/shaders/passes.wesl`
- Create: `engine/assets/shaders/unlit.wesl`
- Create: `engine/assets/shaders/unlit.shader.toml`
- Modify: `engine/assets/shaders/gbuffer.wesl`
- Modify: `engine/assets/shaders/scene_common.wesl`
- Modify: `engine/assets/shaders/lit.wesl`
- Modify: `engine/assets/shaders/lit.shader.toml`
- Modify: `engine/assets/shaders/shadow.wesl`
- Modify: `engine/assets/shaders/velocity.wesl`
- Modify: `engine/assets/shaders/skinning.wesl`
- Delete: `engine/assets/shaders/pbr_lighting.wesl`
- Test/Verify: `cargo test -p falx-shader-build -- builtin_shaders`

**Acceptance:** `lit.wesl` is refactored into zero-`var<private>` public modules (`falx::surface`, `falx::shading`, `falx::lighting`, `falx::gbuffer` with `SHADING_MODEL_SUBSURFACE = 7u`, `falx::passes`); Forward and Deferred share the exact same `falx::shading` BRDF; built-in `StandardLit` (`lit.wesl`) and `Unlit` (`unlit.wesl`) are valid single-file 2.0 Surface Shaders; Default geometric passes and dual-buffer skinned Velocity pass compile cleanly to Web WGSL, DX12 SM6 DXIL, and Vulkan SPIR-V.

- [x] **Step 1:** Write a compilation & reflection test (`builtin_shaders`) in `engine/tools/shader-build/assets/tests.rs` verifying that built-in `lit.shader.toml`, `unlit.shader.toml`, `shadow.shader.toml`, `velocity.shader.toml`, `skinning.shader.toml`, plus a sample `CustomForward` & WPO Surface shader compile across WGSL/SPIR-V (and DXIL when DXC is available) and satisfy WebGPU ≤16 texture/sampler limits; observe RED failure on new 2.0 modules. (Added in `v2_tests.rs` and `assets/tests.rs`.)
- [x] **Step 2:** Update `scene_common.wesl` (`UserGlobals`, 4 static shared samplers at `@group(0)`, `Object.custom_data: array<vec4<f32>, 2>`) and `gbuffer.wesl` (add `SHADING_MODEL_SUBSURFACE = 7u` pack/unpack).
- [x] **Step 3:** Implement `surface.wesl` (`VertexIn`, `VertexOutput`, `FragmentIn`, `SurfaceData`, `LightingContext`), `shading.wesl` (unified BRDF for all 8 Deferred ShadingModels + Transmission/Optics/Iridescence/Retroreflection), `lighting.wesl` (Direct/Tiled/Shadow/IBL/SSR/Planar integrators), and `passes.wesl` (Forward/GBuffer/Shadow/PreDepth/Velocity/Planar entry templates & split `deferred_lighting.wesl` / `deferred-lighting.shader.toml` with 8 GBuffer debug modes), removing obsolete `pbr_lighting.wesl`.
- [x] **Step 4:** Rewrite `lit.wesl`/`lit.shader.toml` (`StandardLit`) and create `unlit.wesl`/`unlit.shader.toml` (`Unlit`) as single-file 2.0 Surface Shaders with rich UI annotations & `///` Chinese labels; update `shadow.wesl`, `velocity.wesl` (Default opaque + skinned dual-buffer previous position), and `skinning.wesl`.
- [x] **Step 5:** Run `cargo test -p falx-shader-build -- --include-ignored` with DXC; verify all 21/21 built-in shaders and multi-backend (WebGPU WGSL, Vulkan SPIR-V, DX12 SM6 DXIL) tests pass (GREEN).
- [x] **Step 6:** Git checkpoint via `git-workflow` for Task 3 files; record commit hash + subject.

---

### Task 4: Material 2.0 Inheritance Pipeline, Asset Cook, CLI `migrate-materials` & `shader-audit`

**Files:**
- Modify: `engine/tools/resource-build/project.rs`
- Modify: `engine/tools/resource-build/cook.rs`
- Modify: `engine/tools/resource-build/registry.rs`
- Modify: `engine/tools/resource-build/store.rs`
- Modify: `engine/tools/resource-build/gltf_material.rs`
- Modify: `engine/tools/resource-build/import_gltf.rs`
- Create: `engine/tools/resource-build/material_v2.rs`
- Create: `engine/tools/cli/migrate_materials.rs`
- Create: `engine/tools/cli/shader_audit.rs`
- Modify: `engine/tools/cli/project_assets.rs`
- Modify: `engine/tools/cli/export.rs`
- Modify: `engine/tools/cli/cli.rs`
- Test/Verify: `cargo test -p falx-build && cargo test -p falx-cli`

**Acceptance:** `.material.toml` v2 supports arbitrary-depth `parent` inheritance with cycle detection, `lock_static_switches` enforcement, sparse overrides, reverse parent→child dirty propagation, ghost-texture override cleanup, glTF import to 2.0 `StandardLit` instances, release stripping of `ShaderUiSchema`, idempotent `falx migrate-materials`, and `falx shader-audit` reporting per-shader/per-pass inferred keyword scopes, variant counts, Default fallback eligibility, and Blake3 dedup ratio.

- [x] **Step 1:** Write RED tests in `engine/tools/resource-build/material_v2.rs` and `engine/tools/cli/` covering: 3-level parent→child→grandchild resolution, inheritance cycle rejection, `lock_static_switches` enforcement, parent edit reverse invalidation, ghost-texture cleanup on inactive branches, 1.0→2.0 migration idempotency, and `shader-audit` output assertions.
- [x] **Step 2:** Implement `material_v2.rs` and update `project.rs`, `cook.rs`, `registry.rs`, `store.rs`, `gltf_material.rs`, and `import_gltf.rs` to parse/resolve/cook `.material.toml` v2 and track parent-child dependency edges (`effective_source_hash` propagation).
- [x] **Step 3:** Update `project_assets.rs` and `export.rs` to collect `EffectiveCompileKey`s across resolved 2.0 materials, compile `FLXSHD02` (stripping `ShaderUiSchema` on release export), and wire `migrate_materials.rs` and `shader_audit.rs` subcommands into `cli.rs`.
- [x] **Step 4:** Run `cargo test -p falx-build && cargo test -p falx-cli`; verify all tests pass (GREEN: 37/37 `falx-build`, 2/2 `migrate_materials` + `shader_audit` end-to-end).
- [x] **Step 5:** Git checkpoint via `git-workflow` for Task 4 files; record commit hash + subject.

---

### Task 5: Runtime SRP Batcher 2.0, Generic `ShaderIndex`, Capability-Gated RenderGraph, Dual-Buffer Skinning & Gameplay APIs

**Files:**
- Modify: `engine/runtime/render/cache.rs`
- Modify: `engine/runtime/render/draw_resources.rs`
- Modify: `engine/runtime/render/skinning.rs`
- Modify: `engine/runtime/render/pbr.rs`
- Modify: `engine/runtime/render/render.rs`
- Modify: `engine/runtime/render/sync.rs`
- Modify: `engine/runtime/render/features/pso.rs`
- Modify: `engine/runtime/render/features/features.rs`
- Modify: `engine/runtime/render/features/forward/forward.rs`
- Modify: `engine/runtime/render/features/forward/queue.rs`
- Modify: `engine/runtime/render/features/forward/setup.rs`
- Modify: `engine/runtime/render/features/forward/view_pass.rs`
- Modify: `engine/runtime/render/features/shadow/shadow.rs`
- Modify: `engine/runtime/render/features/planar/planar.rs`
- Modify: `engine/runtime/scene/scene.rs`
- Modify: `engine/runtime/scene/assets.rs`
- Modify: `engine/runtime/gameplay/api.rs`
- Modify: `engine/runtime/gameplay/session.rs`
- Delete: `engine/runtime/render/material_maps.rs`
- Test/Verify: `cargo test -p falx-runtime`

**Acceptance:** `MaterialLayoutPool` packs per-shader-layout persistent SSBOs from reflection with zero hardcoded parameter names or `views[0]` silent fallback; `ShaderIndex` resolves arbitrary `VariantKeyHash` in O(1); `queue.rs` removes `is_builtin_lit` and `view.custom_vertices` whole-view Deferred downgrade, routing Shadow/PreDepth/Velocity strictly via `ShaderCapabilities`; `SkinCache` maintains double-buffered curr/prev skinned vertices; `@group(0)` binds `UserGlobals` + 4 static samplers and `@group(2)` binds 304 B `Object` (`custom_data`); `DynamicMaterial` modifies Uniform/Texture/RasterState with 0 shader compile and supports copying dynamic params when swapping to a premade Mask child material; renderer supports GBuffer/Material debug visualization views.

- [x] **Step 1:** Write RED unit tests in `engine/runtime/render/` and `engine/runtime/scene/` verifying: `MaterialLayoutPool` reflection packing & dirty-slot coalescing, dynamic `@group(1)` fallback diagnostics (no silent `views[0]`), generic `ShaderIndex` routing + WPO/Mask/PDO Default-fallback gating, `CustomForward` routing to `ForwardOpaqueExtras` without degrading Deferred, `DynamicMaterial` zero-compile Uniform/RasterState update & param-copy swap, and dual-buffer `SkinCache` previous-frame output tracking.
- [x] **Step 2:** Delete `engine/runtime/render/material_maps.rs`; refactor `cache.rs` & `draw_resources.rs` to implement `MaterialLayoutPool`, reflection-driven byte packer, 4 shared static samplers, `Texture2D`/`Cube`/`2DArray`/`3D` + custom sampler BindGroup caching, explicit fallback views (`white`/`black`/`flat_normal`/`orm`/`error_magenta`), and `UserGlobals` uniform buffer.
- [x] **Step 3:** Upgrade `pso.rs` (`ShaderIndex` keyed by `(shader_uid, pass_role, variant_key_hash)`, dynamic raster-state PSO key) and `skinning.rs` (double-buffered curr/prev vertex output buffers).
- [x] **Step 4:** Update `queue.rs`, `forward.rs`, `setup.rs`, `view_pass.rs`, `shadow.rs`, `planar.rs`, `features.rs`, `pbr.rs`, and `sync.rs` to route exclusively via `ShaderCapabilities`, bind `UserGlobals` + static samplers + 304 B `Object.custom_data`, wire skinned dual-buffer Velocity, and support GBuffer/Material debug view modes (`BaseColor`/`Normal`/`Roughness`/`Metallic`/`AO`/`Emissive`/`ShadingModel`/`Velocity`).
- [x] **Step 5:** Add `DynamicMaterial` (with `ParamHandle`, Uniform/Texture/RasterState mutation, `swap_material_copying_params`), ECS `RenderCustomData`, and `GlobalParams`/`ViewParams` APIs in `scene/` and `gameplay/`; fix any launcher/application call sites (`application/browser.rs`, `launchers/native/`, `launchers/android/`, `launchers/web/`).
- [x] **Step 6:** Run `cargo test -p falx-runtime` and `cargo check --workspace`; verify full compilation and passing tests (GREEN).
- [x] **Step 7:** Git checkpoint via `git-workflow` for Task 5 files; record commit hash + subject.

---

### Task 6: Editor Backend Incremental Single-Shader Hot Reload, Material Inheritance Service & Diagnostics API

**Files:**
- Modify: `engine/tools/cli/project_server.rs`
- Modify: `engine/editor/asset_ops.rs`
- Modify: `engine/editor/project/project.rs`
- Modify: `engine/editor/service/editor_service.rs`
- Modify: `engine/editor/web/editor_web.rs`
- Modify: `engine/launchers/editor-win/ipc.rs`
- Modify: `engine/launchers/editor-win/session.rs`
- Test/Verify: `cargo test -p falx-editor && cargo test -p falx-cli`

**Acceptance:** Editor backend exposes `/api/shaders/compile-one?uid=...&target=...` with file-change incremental recompilation, returns `BasicSourceMap` structured `.wesl` diagnostics (file, line, col, message) while safely falling back to `DefaultMaterial` on error, serves `ShaderUiSchema`, resolved inheritance chain + override masks, active parameter/texture bitsets, texture actual format/size/sRGB/fallback diagnostics, 1-click ghost-texture override cleanup, 1-click sRGB texture meta fix, and viewport debug view selection across both Web and Windows native editors.

- [x] **Step 1:** Write RED integration tests in `engine/editor/` and `engine/tools/cli/` verifying incremental single-shader compile API, `.wesl` syntax error line/column diagnostic response + safe fallback, parent→child cascade update on edit, ghost-texture cleanup endpoint, and sRGB meta fix endpoint.
- [x] **Step 2:** Implement `/api/shaders/compile-one`, shader file watcher notifications, `ShaderUiSchema` & diagnostics serialization, and incremental `ShaderLibrary` patching in `project_server.rs` and `editor_web.rs`.
- [x] **Step 3:** Upgrade `asset_ops.rs`, `project/project.rs`, `editor_service.rs`, and Windows native editor IPC (`launchers/editor-win/`) to edit `.material.toml` v2 (Master & Child sparse overrides, Reset-to-Parent, `lock_static_switches` check, ghost-texture cleanup, sRGB fix) and forward viewport debug view mode.
- [x] **Step 4:** Run `cargo test -p falx-editor && cargo test -p falx-cli`; verify all tests pass (GREEN).
- [x] **Step 5:** Git checkpoint via `git-workflow` for Task 6 files; record commit hash + subject.

---

### Task 7: Editor Frontend 100% Reflection-Driven Auto-UI, Shader Diagnostics & Debug Viewport

**Files:**
- Create: `engine/editor/ui/src/panels/MaterialInspector2.tsx`
- Create: `engine/editor/ui/src/panels/ShaderInspector.tsx`
- Create: `engine/editor/ui/src/core/materialSchema.ts`
- Create: `engine/editor/ui/src/core/materialSchema.test.mjs`
- Modify: `engine/editor/ui/src/panels/InspectorPanel.tsx`
- Modify: `engine/editor/ui/src/core/types.ts`
- Modify: `engine/editor/ui/src/core/editorStore.ts`
- Modify: `engine/editor/ui/src/core/engineBridge.ts`
- Modify: `engine/editor/ui/src/core/wasmBridge.ts`
- Modify: `engine/editor/ui/src/core/nativeEngine.ts`
- Modify: `engine/editor/ui/src/shell/HeaderBar.tsx`
- Delete: `engine/editor/ui/src/panels/SurfaceControls.tsx`
- Delete: `engine/editor/ui/src/panels/PbrControls.tsx`
- Test/Verify: `node --test engine/editor/ui/src/core/materialSchema.test.mjs && npm run editor:typecheck && npm run editor:build`

**Acceptance:** All hardcoded PBR forms (`SurfaceControls.tsx`, `PbrControls.tsx`) are deleted; `MaterialInspector2.tsx` dynamically renders the 3-section panel (Surface Options, Surface Inputs, Diagnostics) for any built-in or custom 2.0 Shader from `ShaderUiSchema` + active reflection, supporting grouped foldouts, Float/Int/Slider/Color/HDR/Enum/ChannelMask/`MIXVEC`/Texture (channel legend + sRGB 1-click fix + `BIND` keyword linkage + actual size/format/fallback badge), child-material Override checkboxes + diff highlights + Reset-to-Parent, compiler `active_params` conditional hiding + "Show Inactive" + 1-click ghost-texture cleanup; `ShaderInspector.tsx` displays `.wesl` compile errors with line numbers, inferred pass scopes, and variant stats; viewport toolbar provides GBuffer/Material debug mode switcher; single-shader incremental hot reload refreshes the viewport without full-project recompile.

- [x] **Step 1:** Write RED unit tests in `engine/editor/ui/src/core/materialSchema.test.mjs` covering schema grouping/ordering, `MIXVEC` component slicing, `BIND` texture→keyword sync, parent-child override diff & Reset-to-Parent computation, compiler `active_params` visibility filtering, and inactive ghost-texture detection.
- [x] **Step 2:** Implement `materialSchema.ts`, update `types.ts`, `editorStore.ts`, `engineBridge.ts`, `wasmBridge.ts`, and `nativeEngine.ts` to consume `ShaderUiSchema`, material v2 inheritance payloads, `/api/shaders/compile-one` incremental hot reload, diagnostics, and debug view switching.
- [x] **Step 3:** Implement `MaterialInspector2.tsx` and `ShaderInspector.tsx`, wire them into `InspectorPanel.tsx` and viewport debug switcher into `HeaderBar.tsx`, and delete `SurfaceControls.tsx` and `PbrControls.tsx`.
- [x] **Step 4:** Run `node --test engine/editor/ui/src/core/materialSchema.test.mjs && npm run editor:typecheck && npm run editor:build`; verify all pass (GREEN).
- [x] **Step 5:** Git checkpoint via `git-workflow` for Task 7 files; record commit hash + subject.

---

### Task 8: Migrate All 5 Git-Tracked Examples & Build `examples/shader-material-v2-demo`

**Files:**
- Modify: `examples/small-scene/assets/materials/`
- Modify: `examples/pbr/assets/materials/`
- Modify: `examples/gameplay-ui-demo/assets/materials/`
- Modify: `examples/tiengen-demo/assets/`
- Modify: `examples/college-office/assets/`
- Create: `examples/shader-material-v2-demo/project.toml`
- Create: `examples/shader-material-v2-demo/assets/shaders/`
- Create: `examples/shader-material-v2-demo/assets/materials/`
- Create: `examples/shader-material-v2-demo/assets/scenes/`
- Create: `examples/shader-material-v2-demo/gameplay/`
- Test/Verify: `cargo run -p falx-cli -- shader-audit --project examples/shader-material-v2-demo`

**Acceptance:** All 5 Git-tracked examples (`small-scene`, `pbr`, `gameplay-ui-demo`, `tiengen-demo`, `college-office`) are cleanly migrated to `.material.toml` v2 and single-file 2.0 `.wesl` shaders with zero 1.0 residuals; `examples/shader-material-v2-demo` exercises all 8 Deferred ShadingModels + `Transmission` + `CustomForward` (Toon/Water), WPO wind (`USE_WIND = false` Default fallback vs `USE_WIND = true` WPO Shadow/Depth/Velocity/TAA), 3-level Material Inheritance + `lock_static_switches`, `Texture2DArray` + custom sampler, `@extra_pass` outline, `DynamicMaterial` (Uniform, RasterState, Mask dissolve swap), and `Global/View` + `RenderCustomData`.

- [x] **Step 1:** Run `cargo run -p falx-cli -- migrate-materials --project <dir>` across `small-scene`, `pbr`, `gameplay-ui-demo`, `tiengen-demo`, and `college-office`; upgrade custom shaders in `tiengen-demo` and `college-office` to single-file 2.0 `.wesl`; run `falx shader-audit` and `falx cook` on all 5 examples to verify clean 2.0 builds.
- [x] **Step 2:** Author `examples/shader-material-v2-demo/` with single-file 2.0 custom shaders (`wind_foliage.wesl`, `toon_outline.wesl`, `terrain_array.wesl`), 3-level material inheritance chain, all 8 Deferred ShadingModels + Glass + `CustomForward` showcase entities, and Rust gameplay script exercising `DynamicMaterial`, `Global/View` params, `RenderCustomData`, and Opaque→Mask dissolve material swap.
- [x] **Step 3:** Run `cargo run -p falx-cli -- shader-audit --project examples/shader-material-v2-demo` and verify: `USE_WIND=false` reports `Default` shadow/depth fallback, `USE_WIND=true` reports `Custom WPO` geometric passes, shading-only keywords are excluded from shadow/pre_depth/velocity, and nested dead keywords collapse with >0% dedup.
- [x] **Step 4:** Git checkpoint via `git-workflow` for Task 8 files; record commit hash + subject.

---

### Task 9: Four-Platform Full Regression, Editor E2E Verification & 1.0 Residual Audit

**Files:**
- Test/Verify: `cargo test --workspace`
- Test/Verify: `npm run editor:typecheck && npm run editor:build && npm run test:host && npm run test:browser && npm run test:vulkan && npm run test:android`

**Acceptance:** Zero 1.0 residuals (`FLXMAT01`, `layer_texels`, 816 B fixed material buffer, `SurfaceControls`/`PbrControls`) exist in the repository; `cargo test --workspace` passes; all 5 migrated examples and `examples/shader-material-v2-demo` pass WebGPU (browser editor + export), Windows DX12 (`--verify-offscreen`), Windows PC Vulkan (`--verify-offscreen`), and Android ARM64 Vulkan APK export verification; editor auto-UI, single-shader hot reload, `.wesl` error line reporting, ghost-texture cleanup, and GBuffer debug view switches are verified end-to-end.

- [x] **Step 1:** Run repository-wide grep audit confirming zero residuals of `FLXMAT01`, `MATERIAL_STORAGE_BYTES`, `layer_texels`, `material_maps`, `SurfaceControls`, `PbrControls`, or legacy silent `views[0]` fallback; fix any straggling references.
- [x] **Step 2:** Run `cargo test --workspace`, `npm run editor:typecheck`, `npm run editor:build`, and `npm run test:host`; resolve any failures without weakening assertions.
- [x] **Step 3:** Run four-platform export & verification on migrated examples and `examples/shader-material-v2-demo`: WebGPU (`npm run test:browser` + `npm run test:post` + interactive editor check of Auto-UI, incremental `.wesl` hot reload, compile error line display, ghost-texture cleanup, and GBuffer debug views), Windows DX12 offscreen verification, Windows PC Vulkan (`npm run test:vulkan` + offscreen verification), and Android ARM64 Vulkan APK export (`npm run test:android` / `falx export --platform android`).
- [x] **Step 4:** Git checkpoint via `git-workflow` for any regression fixes from Task 9; record commit hash + subject.

---

### Task 10: Project Wiki Sync & `git-workflow finalize`

**Files:**
- Create: `docs/wiki/engine/shader-and-material.md`
- Modify: `docs/wiki/engine/architecture.md`
- Modify: `docs/wiki/engine/engine.md`
- Test/Verify: `git -C .worktree/feat-shader-material-v2 status -sb`

**Acceptance:** Project wiki accurately documents Shader & Material 2.0 (single-file `.wesl` annotations, Surface/ShadingModel/GBuffer protocol, auto keyword scope & Default fallback gating, SRP Batcher 2.0, Master/Instance/Dynamic Material inheritance, `FLXSHD02`/`FLXMAT02`, and reflection-driven Editor Auto-UI) with verified code links; `git-workflow finalize` completes cleanly with commit/push/merge/cleanup status reported.

- [x] **Step 1:** Read `wiki` skill (`C:\Users\suweimin\.gemini\config\skills\wiki\SKILL.md`), write `docs/wiki/engine/shader-and-material.md`, and update `docs/wiki/engine/architecture.md` (replacing the obsolete 1.0 SRP Batcher / Legacy custom shader section) and `docs/wiki/engine/engine.md` index.
- [x] **Step 2:** Run link/structure verification on the updated wiki pages and confirm `git status -sb` contains only Task 10 wiki files.
- [x] **Step 3:** Git checkpoint via `git-workflow` for Task 10 wiki files, then run `git-workflow finalize` (`complete`) and record final branch, commit hashes, remote push SHA, merge, and cleanup status.
