# Compact GBuffer & Extensible Deferred Protocol Implementation Plan

> **For agentic workers:** REQUIRED SKILL: Use implement to execute this plan task-by-task. Respect the handed-off git_state: inherit prepared, otherwise prepare; use git-workflow for checkpoint/finalize. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Replace FalxEngine's 4/6-RT `Rgba16Float` GBuffer (32/48 B/px + `ObjectID/MaterialID` + `GeomNormal`) with a fixed 4×32-bit GBuffer (16 B/px) plus BasePass-written `MRT 0 SceneColor` (`Rg11b10Ufloat` primary / `Rgba16Float` fallback & planar) and a reusable `falx::gbuffer` custom deferred shader protocol.

**Scope Source:** `docs/scope/2026-12-21-compact-gbuffer-and-deferred-protocol.md`

**Architecture:** BasePass runs after `PrePassVelocity` and `PostPreAo` using a single Canonical Deferred `@group(0)` (`view`, `brdf_lut`, `ibl_sampler`, `screen_ao`), outputting HDR `Emissive + BakedDiffuse + Unlit` (and planar `opaque_alpha`) directly to `MRT 0 SceneColor` and compact BRDF/ShadingModel/CustomData into 4×32-bit RTs (`Rgb10a2Unorm`, `Rgba8Srgb`, `Rgba8`, `Rgba8`). `TiledLighting` and `PlanarLighting` early-discard sky/unlit pixels, skip `GBufferD` on `DefaultLit` (12 B/px read), reconstruct silhouette-guarded geometric normals from `Depth32Float`, read 4-slot `PlanarReceiver` uniforms instead of `Object/Material` SSBOs, and accumulate direct/IBL lighting via `Blend::AdditiveRgb`.

**Tech Stack:** Rust (`falx-runtime`, `falx-shader-build`), `wgpu` 30 (DX12 / PC Vulkan / WebGPU / Android Vulkan), WESL / WGSL / Naga / DXC, Node.js test scripts.

**Verification:** `cargo test -p falx-runtime` + `cargo test -p falx-shader-build` + `npm run test:post` + `node C:\Users\suweimin\.gemini\config\skills\wiki\scripts\wiki-tool.mjs validate docs/wiki` + RenderGraph snapshot / real-scene visual & bandwidth checks.

---

### Task 1: RHI Formats, `Blend::AdditiveRgb`, Shadow `DepthBias`, and Heterogeneous MRTs

**Files:**
- Modify: `engine/runtime/rhi/api/gfx.rs`
- Modify: `engine/runtime/rhi/api/gpu.rs`
- Modify: `engine/runtime/rhi/wgpu/wgpu_device.rs`
- Modify: `engine/runtime/rhi/wgpu/gpu_device.rs`
- Modify: `engine/runtime/render/graph/resource.rs`
- Modify: `engine/runtime/render/features/features.rs`
- Modify: `engine/runtime/render/features/pso.rs`
- Test/Verify: `cargo test -p falx-runtime rhi` and `cargo test -p falx-runtime graph`

**Acceptance:** `gfx::Format` supports `Rgb10a2Unorm` and `Rg11b10Ufloat` (4 B/px, 1×1 block) with `WgpuDevice` mapping and `Capabilities::rg11b10ufloat_renderable`; `Blend::AdditiveRgb` writes RGB additively while preserving destination alpha; `DepthState` carries `DepthBias` mapped to `wgpu::DepthBiasState`; `PipelineCache` builds heterogeneous MRT `ColorTarget` lists; `wgpu_device` drops 48 B/18-texture 6-RT limit escalation and requests `RG11B10UFLOAT_RENDERABLE` when supported.

- [x] **Step 1 (RED):** Add unit tests in `engine/runtime/rhi/api/gfx.rs`, `engine/runtime/rhi/api/gpu.rs`, and `engine/runtime/render/graph/resource.rs` asserting `Format::Rgb10a2Unorm` and `Format::Rg11b10Ufloat` block/byte sizing, `Blend::AdditiveRgb`, `DepthBias` default/custom values, and `RgTextureDesc::estimated_bytes` for both new formats; run `cargo test -p falx-runtime --lib rhi` and confirm compile failure due to missing variants.
- [x] **Step 2:** Implement `Format::Rgb10a2Unorm`, `Format::Rg11b10Ufloat`, `Blend::AdditiveRgb`, `DepthBias` on `DepthState`, and `Capabilities::rg11b10ufloat_renderable` across `gfx.rs`, `gpu.rs`, `wgpu_device.rs`, `gpu_device.rs`, and `render/graph/resource.rs`; update `FakeDevice` default capabilities to realistic WebGPU baseline (`max_color_attachments: 8`, `max_color_attachment_bytes_per_sample: 32`, `max_sampled_textures_per_shader_stage: 16`, `rg11b10ufloat_renderable: true`).
- [x] **Step 3:** Update `features.rs` and `pso.rs` so `PipelineKey` supports heterogeneous MRT target lists (`[scene_color_fmt, Rgb10a2Unorm, Rgba8Srgb, Rgba8, Rgba8]` for Deferred, `Blend::AdditiveRgb` for `tiled_lighting`, and non-zero `DepthBias` for shadow depth/mask pipelines).
- [x] **Step 4:** Run `cargo test -p falx-runtime --lib` and verify all RHI, RenderGraph, and existing runtime tests pass. (Verified: 147 passed, 0 failed.)
- [x] **Step 5:** Git checkpoint via `git-workflow` for Task 1 RHI and PSO infrastructure changes; record commit hash and subject.

---

### Task 2: Shared `falx::gbuffer` WESL Module and Canonical Deferred ABI

**Files:**
- Create: `engine/assets/shaders/gbuffer.wesl`
- Modify: `engine/runtime/fileloader/shader.rs`
- Modify: `engine/tools/shader-build/assets/tests.rs`
- Test/Verify: `cargo test -p falx-runtime fileloader::shader` and `cargo test -p falx-shader-build`

**Acceptance:** `engine/assets/shaders/gbuffer.wesl` exports the Scheme 2A GBuffer packing/unpacking API (`SHADING_MODEL_*`, `GBufferOutputs`, `SurfaceGBufferInput`, `DecodedGBuffer`, `pack_gbuffer`, `unpack_gbuffer_c`, `unpack_gbuffer_ab`, `unpack_gbuffer_d`, `oct_pack`/`oct_unpack`, `build_orthonormal_basis`, `encode_tangent_angle`/`decode_tangent_angle`, `reconstruct_geom_normal`); `effective_layout_groups` provides `CanonicalPassKind::Deferred` (`CANONICAL_DEFERRED_GROUP0`: `view`, `brdf_lut`, `ibl_sampler`, `screen_ao`, and Deferred `@group(2)` `objects` + `lightmap`); a custom project `.shader.toml` declaring `[passes.deferred]` and importing `falx::gbuffer` compiles cleanly to Web WGSL, DX12 DXIL, and Vulkan SPIR-V with identical Canonical `@group(0)` layout.

- [x] **Step 1 (RED):** Add unit tests in `engine/runtime/fileloader/shader.rs` checking `CanonicalPassKind::Deferred` (`"deferred"` role maps to 4-entry `CANONICAL_DEFERRED_GROUP0` and 2-entry `CANONICAL_DEFERRED_OBJECT_STORAGE_GROUP2`) and in `engine/tools/shader-build/assets/tests.rs` compiling a custom `[passes.deferred]` shader that imports `falx::gbuffer` and outputs `GBufferOutputs`; run `cargo test -p falx-runtime fileloader::shader` and `cargo test -p falx-shader-build` to confirm failure.
- [x] **Step 2:** Create `engine/assets/shaders/gbuffer.wesl` implementing Scheme 2A packing/unpacking, 10-bit octahedral normals, deterministic tangent basis angle encoding, and 3-tap min-diff depth geometric normal reconstruction with silhouette fallback.
- [x] **Step 3:** Update `engine/runtime/fileloader/shader.rs` to add `CanonicalPassKind::Deferred`, `CANONICAL_DEFERRED_GROUP0`, and `CANONICAL_DEFERRED_OBJECT_STORAGE_GROUP2`, removing the legacy `"deferred_layered"` branch while preserving full custom/legacy forward ABI rules.
- [x] **Step 4:** Run `cargo test -p falx-runtime fileloader::shader` and `cargo test -p falx-shader-build` (custom deferred test + existing tests) and verify WGSL/DXIL/SPIR-V compilation and reflection pass. (Verified: `falx-runtime` 148 passed, `falx-shader-build` 20 passed.)
- [x] **Step 5:** Git checkpoint via `git-workflow` for Task 2 `falx::gbuffer` and Canonical Deferred ABI; record commit hash and subject.

---

### Task 3: Refactor Built-In `lit.wesl` & `lit.shader.toml` to Scheme 2A and Additive TiledLighting

**Files:**
- Modify: `engine/assets/shaders/lit.wesl`
- Modify: `engine/assets/shaders/lit.shader.toml`
- Modify: `engine/tools/shader-build/assets/tests.rs`
- Test/Verify: `cargo test -p falx-shader-build`

**Acceptance:** `lit.shader.toml` removes `deferred_layered` and `tiled_lighting_layered` variants; `lit.wesl` `deferred_main` outputs `GBufferOutputs` (`MRT 0 SceneColor` carrying HDR Emissive + BakedDiffuse + Unlit + planar fog baseline + `opaque_alpha`, `MRT 1..4` packed via `package::gbuffer::pack_gbuffer` with BasePass `MirrorSlot` gating); `lighting_main` removes `lit_materials`/`lit_objects`/`gb_spec_sheen`/`gb_coat_fiber`, reads 4-slot `planar_receivers` uniform and exact 16 sampled textures, skips sky/unlit/mismatched diverging field, skips `gb_d` on `DefaultLit`, reconstructs guarded geometric normal from depth, and outputs additive RGB lighting across all ShadingModels (`0..6`).

- [x] **Step 1 (RED):** Update `engine/tools/shader-build/assets/tests.rs` assertions for `lit.shader.toml`: expect no `deferred_layered` / `tiled_lighting_layered` variants, exact variant count, `deferred` `@group(0)` matching Canonical Deferred layout (`view`, `brdf_lut`, `ibl_sampler`, `screen_ao`), `tiled_lighting` having `<= 16` sampled textures, binding `gb_a`/`gb_b`/`gb_c`/`gb_d` + `planar_receivers`, and binding zero `lit_objects`/`lit_materials`; run `cargo test -p falx-shader-build` and confirm failure against old `lit.wesl`.
- [x] **Step 2:** Update `engine/assets/shaders/lit.shader.toml` to remove `deferred_layered` and `tiled_lighting_layered` passes.
- [x] **Step 3:** Refactor `engine/assets/shaders/lit.wesl` to import `package::gbuffer`, compute BasePass `SceneColor` (Emissive + BakedDiffuse with `brdf_lut` multi-scatter response, `screen_ao` contact visibility, coat Fresnel attenuation, exposure, and planar exterior fog baseline) + `pack_gbuffer` for all ShadingModels (`0..6`), and rewrite `lighting_main` using `unpack_gbuffer_c`/`ab`/`d`, `reconstruct_geom_normal`, `planar_receivers` uniform, and additive RGB radiance output.
- [x] **Step 4:** Run `cargo test -p falx-shader-build` (including DX12 DXIL and Vulkan SPIR-V compilation) and verify all tests pass with zero Naga/DXC/SPIR-V validation errors. (Verified: 20 passed + 3 DX12 DXC tests passed, 0 failed.)
- [x] **Step 5:** Git checkpoint via `git-workflow` for Task 3 shader refactor; record commit hash and subject.

---

### Task 4: Render Pipeline Wiring, Material Routing, Custom Deferred Support & Runtime Tests

**Files:**
- Modify: `engine/runtime/render/cache.rs`
- Modify: `engine/runtime/render/scene_draw/filter.rs`
- Modify: `engine/runtime/render/features/tiles.rs`
- Modify: `engine/runtime/render/features/pso.rs`
- Modify: `engine/runtime/render/features/forward/forward.rs`
- Modify: `engine/runtime/render/features/forward/queue.rs`
- Modify: `engine/runtime/render/features/forward/setup.rs`
- Modify: `engine/runtime/render/features/forward/view_pass.rs`
- Modify: `engine/runtime/render/features/planar/planar.rs`
- Modify: `engine/runtime/render/features/shadow/shadow.rs`
- Modify: `engine/runtime/render/pipeline/pipeline.rs`
- Modify: `engine/runtime/render/pipeline/tests/post_stack.rs`
- Test/Verify: `cargo test --workspace`

**Acceptance:** Primary `SceneColor` uses `Rg11b10Ufloat` when `caps.rg11b10ufloat_renderable` (fallback `Rgba16Float`), `PlanarColor` stays `Rgba16Float`; `GBuffer` allocates 4×32-bit RTs (`Rgb10a2Unorm`, `Rgba8Srgb`, `Rgba8`, `Rgba8`) with `WriteOverwrite` (`DontCare`) on `A/B/D` and `WriteClear` on `SceneColor` and `C`; `PassTag::Deferred` drops `layered`; `INDEX_LIMIT` 32768 cap fallback and `is_builtin_lit` hardcode are removed; single-model PBR materials (ClearCoat normal map, Cloth/Sheen, Anisotropic+ClearCoat, Foliage, Iridescence) render in fixed 4-RT Deferred while mutually exclusive multi-lobe combos fall back per-draw to `ForwardOpaqueExtras`; custom shaders declaring `[passes.deferred]` join the main `GBuffer` pass while non-deferred custom shaders stay on `ForwardOpaqueExtras`; `TiledLighting` / `PlanarLighting` use `ReadModifyWrite` + `Blend::AdditiveRgb` + 128 B `planar_receivers` uniform; Shadow PSOs enable calibrated `DepthBias`.

- [x] **Step 1 (RED):** Update and expand `engine/runtime/render/pipeline/tests/post_stack.rs` (and `queue.rs`/`pso.rs` unit tests) to assert: 5-MRT BasePass attachments (`SceneColor` + `GBufferA/B/C/D`, `DontCare` on `A/B/D`), `Rg11b10Ufloat` primary format with `Rgba16Float` fallback, `PlanarColor` staying `Rgba16Float`, >32768 persistent object/material slots staying `LightingPath::Deferred`, ClearCoat/Anisotropy/Cloth staying in 4-RT without `ForwardOpaqueExtras`, mutually exclusive multi-lobe material falling back per-draw to `ForwardOpaqueExtras`, and custom `[passes.deferred]` shader sharing `GBuffer` pass while non-deferred custom shader routes to `ForwardOpaqueExtras`; run `cargo test -p falx-runtime post_stack` to confirm failure.
- [x] **Step 2:** Replace `layered_gbuffer` with `deferred_compatible` classification in `cache.rs`; simplify `PassTag::Deferred` in `filter.rs` and `pso.rs`; remove `INDEX_LIMIT` from `tiles.rs` and `queue.rs`; update `queue.rs` and `pso.rs` to route any custom shader with a `deferred` role into `GBuffer` and keep non-deferred custom shaders on `ForwardOpaqueExtras`.
- [x] **Step 3:** Wire `primary_scene_color_format(caps)` through `pipeline.rs`, `forward.rs`, `view_pass.rs`, `pso.rs`, `skybox.rs`/`post` (as needed); refactor `GBuffer` struct in `forward.rs` to fixed 4×32-bit targets with `WriteOverwrite` (`A/B/D`) and `WriteClear` (`SceneColor`, `C`); bind Canonical Deferred `@group(0)` (`view`, `brdf_lut`, `ibl_sampler`, `screen_ao`) in `forward.rs` and `planar.rs`; remove `FrameRendererLists::surfaces` and upload 128 B `planar_receivers` uniform in `schedule_lighting` (`ReadModifyWrite` + `Blend::AdditiveRgb`); configure `DepthBias` on shadow PSOs.
- [x] **Step 4:** Run `cargo test -p falx-runtime`, `cargo test -p falx-shader-build`, and `cargo test --workspace` to verify every unit, shader, RenderGraph, and pipeline regression test passes cleanly. (Verified: full workspace passed with 0 failures + 4 DX12 DXC tests passed; also fixed `encode_tangent_angle` 10-bit quantized normal equator alignment in `gbuffer.wesl`.)
- [x] **Step 5:** Git checkpoint via `git-workflow` for Task 4 pipeline integration and tests; record commit hash and subject.

---

### Task 5: End-to-End Verification, Wiki Sync, and Git Finalize

**Files:**
- Modify: `docs/wiki/engine/architecture.md`
- Test/Verify: `cargo test --workspace`, `npm run test:post` (if browser/node harness available), real-scene / shader encoding round-trip checks, `node C:\Users\suweimin\.gemini\config\skills\wiki\scripts\wiki-tool.mjs validate docs/wiki`

**Acceptance:** All workspace Rust tests and WebGPU/shader verification tests pass; GBuffer memory/format/LoadOp and encoding accuracy against `Forward` meet every acceptance item in `docs/scope/2026-12-21-compact-gbuffer-and-deferred-protocol.md`; `docs/wiki/engine/architecture.md` accurately documents the fixed 4×32-bit GBuffer, BasePass→`SceneColor`, `falx::gbuffer` custom deferred protocol, and WebGPU baseline compatibility and passes `wiki-tool.mjs validate`; Git branch is synced, pushed, merged to clean `main`, verified on remote, and cleaned up per `docs/user/git-preferences.md`.

- [x] **Step 1:** Run full automated verification (`cargo test --workspace` plus WebGPU/post shader harness or DX12 smoke/comparison test if local assets exist) and capture exact quantitative evidence (test counts, GBuffer bytes/px, transient pool estimate delta, encoding/visual parity). (Verified: 255/255 Rust workspace + DX12 DXC tests passed; RTX 5070 real DX12 `examples/pbr` and PC Vulkan `examples/small-scene` offscreen renders verified with zero validation errors, catching and fixing WebGPU's 40 B/sample `target_pixel_byte_cost` budget for 5 attachments.)
- [x] **Step 2:** Update `docs/wiki/engine/architecture.md` following `wiki` skill conventions to replace outdated 4/6-RT `RGBA16F` and 15-bit ID documentation with the new 4×32-bit Scheme 2A layout, BasePass→`SceneColor`, and `falx::gbuffer` custom shader deferred protocol.
- [x] **Step 3:** Run `node "C:\Users\suweimin\.gemini\config\skills\wiki\scripts\wiki-tool.mjs" validate "docs/wiki"` and confirm exit code 0 with zero errors.
- [x] **Step 4:** Git checkpoint via `git-workflow` for wiki update and final plan checkboxes, then run `git-workflow` `finalize` with `complete` (rebase on `origin/main`, push feature branch, fast-forward/merge into clean `main`, push `main`, verify remote SHA, and clean up worktree and feature branches).
