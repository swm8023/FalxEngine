# Shader, Material & Render Runtime Architecture Refactor Implementation Plan

> **For agentic workers:** REQUIRED SKILL: Use implement to execute this plan task-by-task. Respect the handed-off git_state: inherit prepared, otherwise prepare; use git-workflow for checkpoint/finalize. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Reorganize `engine/assets/shaders/` with `ShaderDomain` reflection gating, add RHI `gpu::ShaderModule` handle, unify all material storage into a single global `MaterialHeap` (`array<vec4<u32>>`), slim `Object` from 304 B to 192 B, and cleanly split `engine/runtime/render/` shader/material/resource/view subdirectories.
**Scope Source:** `docs/scope/2026-12-25-shader-runtime-refactor.md`
**Architecture:** Preserve `engine/runtime/fileloader/` as the pure asset loading/serialization layer (`FLXSHD02` v3), introduce first-class `gpu::ShaderModule` in `engine/runtime/rhi/`, generate `falx_load_material(base_qword)` over one global `material_heap: array<vec4<u32>>` SSBO and 192 B 3×4-affine `Object` with `View.planar_receivers[8]`, and partition `engine/runtime/render/` into `shader/`, `material/`, `resource/`, `view/`, and `scene_draw/`.
**Tech Stack:** Rust (`falx-runtime`, `falx-shader-build`, `falx-build`, `falx-editor`, `falx-cli`), WESL / WGSL / Naga / DXC (DXIL) / SPIR-V, React 19 + TypeScript + Zustand, Node test runner + Playwright.
**Verification:** `cargo test --workspace && npm run editor:typecheck && npm run editor:build && npm run test:host && npm run test:post && npm run test:browser && npm run test:vulkan && npm run test:android` plus DX12/Vulkan `--verify-offscreen` and Android APK verification on `examples/shader-material-v2-demo`.

---

### Task 1: Built-in `engine/assets/shaders/` Four-Way Split & `ShaderDomain` Reflection (`FLXSHD02` v3)

**Files:**
- Move: `engine/assets/shaders/*.{wesl,shader.toml}` -> `engine/assets/shaders/{include,surface,system,internal}/`
- Modify: `engine/runtime/fileloader/shader_v2.rs`, `engine/tools/shader-build/{lib.rs,v2.rs,assets.rs,frontend.rs,v2_tests.rs}`, `engine/tools/cli/{project_assets.rs,shader_audit.rs}`, `engine/runtime/render/features/pso.rs`, `engine/runtime/build.rs`, `engine/launchers/android/build.rs`, `engine/launchers/native/build.rs`
- Test/Verify: `cargo test -p falx-runtime -p falx-shader-build -p falx-cli` and `falx-cli shader-audit --project examples/shader-material-v2-demo`

**Acceptance:** Zero `.wesl` or `.shader.toml` files remain directly under `engine/assets/shaders/`; `include/` mounts at `falx::*` root so all existing `import falx::*` statements compile unchanged; `ShaderDomain` (`Surface`/`System`/`PostProcess`/`Ui`/`Skybox`/`Compute`), `hidden`, and `category` are inferred/parsed into `FLXSHD02` v3 (`SHADER_LIB_V2_VERSION = 3`).

- [x] **Step 1:** Add `ShaderDomain`, `hidden`, `category`, and `SHADER_LIB_V2_VERSION = 3` to `engine/runtime/fileloader/shader_v2.rs` plus unit test coverage in `shader_v2.rs` and `v2_tests.rs` verifying domain inference and v2 rejection.
- [x] **Step 2:** Reorganize `engine/assets/shaders/` into `include/`, `surface/`, `system/`, and `internal/`, updating `falx-shader-build` (`mount_dir_wesl` mounting `include/` at `falx::*` root, manifest lookup paths, `@shader(domain(...), hidden, category("..."))` parser) and internal manifest constants in `project_assets.rs`, `pso.rs`, and build scripts.
- [x] **Step 3:** Run `cargo test -p falx-runtime -p falx-shader-build -p falx-cli` and `falx-cli shader-audit --project examples/shader-material-v2-demo`; verify all tests pass and zero flat shader files remain under `engine/assets/shaders/`.
- [x] **Step 4:** Git checkpoint via `git-workflow` for Task 1 files; record commit hash + subject.

---

### Task 2: RHI First-Class `gpu::ShaderModule` Handle & `WgpuDevice` Linear-Scan Removal

**Files:**
- Modify: `engine/runtime/rhi/api/{gfx.rs,gpu.rs}`, `engine/runtime/rhi/wgpu/{gpu_device.rs,pipeline_jobs.rs,wgpu_device.rs}`
- Modify: `engine/runtime/render/features/pso.rs`, `engine/runtime/render/{graphics.rs,skinning.rs}`, `engine/runtime/render/features/{tiles.rs,skybox.rs,tonemap.rs,ui.rs,post/setup.rs}`
- Test/Verify: `cargo test --workspace`

**Acceptance:** RHI exposes `gpu::ShaderModule` and `Device::create_shader_module`; `GraphicsPipelineDesc` / `ComputePipelineDesc` consume `ShaderModule` handles; `WgpuDevice` removes `Vec<ShaderModule>` linear source/bytecode matching and keys pipelines by `ShaderModule::resource_key()`; `PipelineCache` caches `gpu::ShaderModule` O(1) by 32-byte Blake3 `StageBlob::hash`.

- [x] **Step 1:** Add `ShaderModule` handle (`resource!(ShaderModule)`), `ShaderModuleDesc`, and `Device::create_shader_module` in `rhi/api/gpu.rs` & `gfx.rs`, updating `ShaderStage` to carry `&ShaderModule` (or `ShaderModule`).
- [x] **Step 2:** Implement `create_shader_module` in `rhi/wgpu/gpu_device.rs`, remove `WgpuCache::shaders: Vec<ShaderModule>` linear comparison, and update `StageKey` to key on `wgpu::ShaderModule` handle identity.
- [x] **Step 3:** Update `PipelineCache` and all RHI callers to cache `gpu::ShaderModule` by Blake3 hash (invalidated on shader library reset) and pass handles into pipeline descriptors.
- [x] **Step 4:** Run `cargo test --workspace`; confirm all tests pass and grep confirms zero linear shader byte matching in `gpu_device.rs`.
- [x] **Step 5:** Git checkpoint via `git-workflow` for Task 2 files; record commit hash + subject.

---

### Task 3: Global Single `MaterialHeap` (`array<vec4<u32>>` SSBO) & Compiler `falx_load_material` Codegen

**Files:**
- Modify: `engine/tools/shader-build/{frontend.rs,synthesize.rs,scope.rs,v2_tests.rs}`
- Modify: `engine/runtime/fileloader/shader_v2.rs`, `engine/runtime/render/cache.rs`, `engine/runtime/render/features/{pso.rs,forward/setup.rs}`
- Test/Verify: `cargo test --workspace`

**Acceptance:** All surface shaders bind a single global `@group(1) @binding(0) var<storage, read> material_heap: array<vec4<u32>>` and read parameters via auto-generated `falx_load_material(draw_ids.y)`; runtime replaces multi-`MaterialLayoutPool` with one `MaterialHeap` (16 B block segregated free-list, stride-change reallocation, coalesced dirty flush, 0-upload steady frames); zero `MaterialLayoutPool` references remain.

- [x] **Step 1:** Write unit tests in `shader-build/v2_tests.rs` and `render/cache.rs` covering `falx_load_material` codegen across all `ParamType`s, single-buffer multi-layout allocation (48 B / 80 B / 256 B), free-list reuse, stride reallocation, dirty range coalescing, and 0-upload steady frames.
- [x] **Step 2:** Update `frontend.rs` and `synthesize.rs` to emit `material_heap: array<vec4<u32>>` + `falx_load_material(base_qword: u32) -> MaterialParams` and invoke `falx_load_material(draw_ids.y)` across all synthesized passes.
- [x] **Step 3:** Implement global `MaterialHeap` replacing `MaterialLayoutPool`, update `sync_material_v2` / `material_v2_group` to return `qword_offset` into `DrawInstance.material_index` and cache `@group(1)` by `(heap_gen, active_textures, active_samplers)`, and perform global single `flush_material_heap` per frame.
- [x] **Step 4:** Run `cargo test --workspace` and grep audit confirming zero `MaterialLayoutPool` residuals.
- [x] **Step 5:** Git checkpoint via `git-workflow` for Task 3 files; record commit hash + subject.

---

### Task 4: `Object` 304 B → 192 B Slimming & `View.planar_receivers` Side Table

**Files:**
- Modify: `engine/assets/shaders/include/{scene_common.wesl,passes.wesl,lighting.wesl}`, `engine/assets/shaders/system/velocity.wesl`
- Modify: `engine/tools/shader-build/synthesize.rs`
- Modify: `engine/runtime/render/scene_draw/{slab.rs,storage.rs,scene_draw.rs}`, `engine/runtime/render/features/{features.rs,forward/view_pass.rs,forward/setup.rs,forward/forward.rs}`
- Test/Verify: `cargo test --workspace`

**Acceptance:** `OBJECT_UNIFORM_BYTES == 192` compile-time assertion holds; `Object` packs 3×4 `model_rows` (48 B) + 3×3 `normal_meta` with `baked_scale`/`flags_bits: u32`/`excluded_lights: u32` in `.w` (48 B) + 3×4 `prev_model_rows` (48 B) + `lightmap_uv` (16 B) + `custom_data` (32 B); planar receivers live in `View.planar_receivers: array<PlanarReceiver, 8>` (`VIEW_UNIFORM_BYTES = 3136`) indexed by 8-bit `planar_idx` inside `flags_bits`.

- [x] **Step 1:** Update `scene_common.wesl` (`View.planar_receivers[8]`, 192 B `Object`, affine transform & bitfield accessors), `passes.wesl`, `lighting.wesl`, `velocity.wesl`, and `synthesize.rs`.
- [x] **Step 2:** Update `VIEW_UNIFORM_BYTES` (`3136`), `pack_view_uniform`, `view_pass.rs`, `OBJECT_UNIFORM_BYTES` (`192`), `ObjectUniformData::write_bytes`, and `setup.rs` (writing `planar_idx` into `flags_bits` instead of 32 B per-object plane/transform).
- [x] **Step 3:** Run `cargo test --workspace` and verify all shader compilation (Web/DX12/Vulkan), `scene_draw` storage tests, and runtime tests pass.
- [x] **Step 4:** Git checkpoint via `git-workflow` for Task 4 files; record commit hash + subject.

---

### Task 5: Runtime `render/` Subdirectory Split (`shader/`, `material/`, `resource/`, `view/`, `scene_draw/`)

**Files:**
- Create: `engine/runtime/render/shader/{shader.rs,index.rs,pipeline_cache.rs}`
- Create: `engine/runtime/render/material/{material.rs,heap.rs,dynamic.rs}`
- Create: `engine/runtime/render/resource/{resource.rs,decode.rs}`
- Create: `engine/runtime/render/view/{view.rs,view_pass.rs,queue.rs,setup.rs}`
- Create/Merge: `engine/runtime/render/scene_draw/object_storage.rs` (replacing `slab.rs` + `storage.rs`)
- Delete: `engine/runtime/scene/dynamic_material.rs`, `engine/runtime/render/cache.rs`, `engine/runtime/render/features/pso.rs`, `engine/runtime/render/scene_draw/{slab.rs,storage.rs}`, `engine/runtime/render/features/forward/{view_pass.rs,queue.rs,setup.rs}`
- Modify: `engine/runtime/render/render.rs`, `engine/runtime/scene/scene.rs`, `engine/runtime/gameplay/api.rs`, `engine/runtime/render/features/{features.rs,forward/forward.rs}`, `engine/runtime/render/pipeline/*.rs`
- Test/Verify: `cargo test --workspace` and `cargo check --workspace --all-targets`

**Acceptance:** `fileloader/` stays untouched as loading layer; `DynamicMaterial` lives in `render/material/dynamic.rs` (gameplay API unchanged); `render/` cleanly exposes `shader/`, `material/`, `resource/`, `view/`, and merged `scene_draw/object_storage.rs`; full workspace builds and tests green with zero behavior regressions.

- [x] **Step 1:** Move `ShaderIndex`, `PipelineCache`, and `ShaderModule` cache from `features/pso.rs` into `render/shader/`.
- [x] **Step 2:** Move `MaterialHeap`, `@group(1)` cache, and `DynamicMaterial` into `render/material/`, and split `GpuResourceCache` + BC/ASTC decoder into `render/resource/`.
- [x] **Step 3:** Move shared view preparation (`view_pass.rs`, `queue.rs`, `setup.rs`) from `features/forward/` into `render/view/`, and merge `scene_draw/{slab.rs,storage.rs}` into `scene_draw/object_storage.rs`.
- [x] **Step 4:** Run `cargo check --workspace --all-targets` and `cargo test --workspace`; confirm zero regressions.
- [x] **Step 5:** Git checkpoint via `git-workflow` for Task 5 files; record commit hash + subject.

---

### Task 6: Editor `ShaderDomain` UI Filtering, Backend Guard & E2E Test Updates

**Files:**
- Modify: `engine/editor/{service/editor_service.rs,web/editor_web.rs}`, `engine/tools/cli/project_server.rs`
- Modify: `engine/editor/ui/src/core/{types.ts,materialSchema.ts,materialSchema.test.mjs,mockBridge.ts}`, `engine/editor/ui/src/panels/{MaterialInspector2.tsx,ShaderInspector.tsx}`
- Modify: `engine/tools/{post-processing.test.mjs,browser.test.mjs}`
- Test/Verify: `node --test engine/editor/ui/src/core/materialSchema.test.mjs && npm run editor:typecheck && npm run editor:build && cargo test --workspace`

**Acceptance:** `#mat-shader` dropdown in `MaterialInspector2` strictly lists `domain === "surface" && !hidden` shaders grouped by 内置 / 工程自定义 (`shadow`/`skybox`/`tone-map`/`ui` excluded); backend `EditorService` rejects assigning non-`Surface` shaders to 3D materials with a clear error; `ShaderInspector` shows `domain`/`category`/`hidden`; `post-processing.test.mjs` works with `FLXSHD02` v3, `material_heap`, and 192 B `Object`.

- [ ] **Step 1:** Add Rust unit test in `falx-editor` rejecting non-`Surface` shader assignment and JS unit tests in `materialSchema.test.mjs` verifying `filterSurfaceShaders` excludes `system`/`post_process`/`ui`/`skybox`/`compute`/`hidden` and groups by built-in vs category.
- [ ] **Step 2:** Wire `domain`, `hidden`, `category` through `editor_service.rs` (including non-`Surface` rejection), `editor_web.rs`, `project_server.rs`, `types.ts`, `mockBridge.ts`, `materialSchema.ts`, `MaterialInspector2.tsx`, and `ShaderInspector.tsx`.
- [ ] **Step 3:** Update `post-processing.test.mjs` (`FLXSHD02` v3 + `ShaderEntry.layout.params` packing into `material_heap` + 192 B `Object` + `3136 B` `View`) and add `#mat-shader` domain exclusion assertions in `browser.test.mjs`.
- [ ] **Step 4:** Run `node --test engine/editor/ui/src/core/materialSchema.test.mjs`, `npm run editor:typecheck`, `npm run editor:build`, and `cargo test --workspace`.
- [ ] **Step 5:** Git checkpoint via `git-workflow` for Task 6 files; record commit hash + subject.

---

### Task 7: Four-Platform Full Regression, Project Wiki Sync & `git-workflow finalize`

**Files:**
- Modify: `docs/wiki/engine/shader-and-material.md`, `docs/wiki/engine/architecture.md`
- Test/Verify: `falx-cli build`, `npm run test:host`, `npm run test:post`, `npm run test:browser`, `npm run test:vulkan`, `npm run test:android`, DX12/Vulkan `--verify-offscreen` & Android APK check on `examples/shader-material-v2-demo`, `wiki-tool.mjs validate docs/wiki`

**Acceptance:** All four platforms (WebGPU, Windows DX12, Windows PC Vulkan, Android ARM64 Vulkan APK) pass full E2E and offscreen verification with zero weakened assertions; `Cargo.lock` untouched; project Wiki documents the split shader directories, `ShaderDomain`, RHI `ShaderModule`, global `MaterialHeap`, 192 B `Object`, and `render/` subdirectories with verified links; `git-workflow finalize` (`complete`) finishes cleanly.

- [ ] **Step 1:** Rebuild `dist/editor/` (`falx-cli build`) and run full four-platform verification: `npm run test:host`, `npm run test:post`, `npm run test:browser`, `npm run test:vulkan`, `npm run test:android`, plus DX12/Vulkan `--verify-offscreen` and Android APK verification on `examples/shader-material-v2-demo`. Resolve any failures without weakening assertions.
- [ ] **Step 2:** Update `docs/wiki/engine/shader-and-material.md` and `docs/wiki/engine/architecture.md` with verified relative links documenting the split shader directories, `ShaderDomain`, RHI `ShaderModule`, global `MaterialHeap`, 192 B `Object`, and `render/` subdirectories.
- [ ] **Step 3:** Run `wiki-tool.mjs validate docs/wiki`, relative link verification, `git diff Cargo.lock` (empty check), and `git status -sb`.
- [ ] **Step 4:** Git checkpoint via `git-workflow` for Task 7 files, then run `git-workflow finalize` (`complete`) — sync/push/ff-merge `main`/push `main`/cleanup worktree & feature branch — and verify final remote `origin/main` SHA.
