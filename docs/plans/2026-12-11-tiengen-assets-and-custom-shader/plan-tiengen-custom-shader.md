# Tiengen Assets Import & Custom Project Shader Pipeline Implementation Plan

> **For agentic workers:** REQUIRED SKILL: Use implement to execute this plan task-by-task. Respect the handed-off git_state: inherit prepared, otherwise prepare; use git-workflow for checkpoint/finalize. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Wire end-to-end project-owned `.shader.toml` + `.wesl` compilation, per-material runtime shader routing, and live browser editor hot-compilation, then export a curated set of UE5 Tiengen assets into a local gitignored `examples/tiengen-demo/` showcase project with a working custom WESL shader.
**Scope Source:** `docs/scope/2026-12-11-tiengen-assets-and-custom-shader.md`
**Architecture:** Extend `ShaderLibrary` with a backward-compatible `shader_uids` map and route `PbrShaders::forward()` by `material.shader` UID with graceful fallback to builtin `engine/lit.shader.toml`. Extend `falx-cli` `project_shader_library()` to compile project custom shaders and expose same-origin `POST /api/shaders/compile` for the React/WebGPU editor. Add `engine/tools/ue-export-tiengen.py` to headlessly export Tiengen models/textures/HDRI into local `.gitignore`d `examples/tiengen-demo/` alongside a stylized custom WESL shader.
**Tech Stack:** Rust (`falx-runtime`, `falx-shader-build`, `falx-cli`), TypeScript/React (`engine/editor/ui`), Unreal Engine 5 Python (`GLTFExporter`), Playwright (`node:test`).
**Verification:** `cargo test --workspace`, `npm run editor:typecheck`, `falx-cli build`, `npm run test:host`, `npm run test:browser`, plus `falx-cli inspect/cook/export` and Playwright live WebGPU verification on `examples/tiengen-demo/`.

---

### Task 1: Runtime `ShaderLibrary` UID Routing & `PbrRenderer` Per-Material Shader Selection

**Files:**
- Modify: `engine/runtime/fileloader/shader.rs`
- Modify: `engine/runtime/render/pbr_renderer.rs`

**Acceptance:** `ShaderLibrary` carries `#[serde(default)] pub shader_uids: BTreeMap<String, String>` while remaining 100% compatible with existing version-1 `.fshader` payloads; `PbrShaders::forward()` routes by `material.shader` UID to the matching `forward_opaque` variant and gracefully falls back to `engine/lit.shader.toml` when a custom shader is absent from the library.

- [ ] **Step 1 (RED):** Add unit tests in `engine/runtime/render/pbr_renderer.rs` verifying that `PbrShaders::forward()` picks distinct variant indices for builtin Lit vs a custom shader UID registered in `shader_uids`, and falls back to builtin Lit when an unknown shader UID is requested; run `cargo test -p falx-runtime` and confirm failure.
- [ ] **Step 2 (GREEN):** Add `shader_uids` to `ShaderLibrary` and update `PbrShaders::forward()` and its call sites in `pbr_renderer.rs` to pass `material.shader`.
- [ ] **Step 3:** Run `cargo test -p falx-runtime` and verify all tests pass with zero warnings.
- [ ] **Step 4:** Run `git-workflow` `checkpoint` committing Task 1.

---

### Task 2: CLI Project Custom Shader Collection & `/api/shaders/compile` Endpoint

**Files:**
- Modify: `engine/tools/cli/project_assets.rs`
- Modify: `engine/tools/cli/export.rs`
- Modify: `engine/tools/cli/cli.rs`
- Modify: `engine/runtime/platform/http_server.rs` (if route filter only matches `/api/export/`)

**Acceptance:** `project_shader_library()` discovers all custom `.shader.toml` assets referenced by `.material.toml` or registered in `AssetRegistry`, compiles their required variants for Web/DX12/Vulkan, and populates `library.shader_uids`; `falx-cli editor` serves same-origin `POST /api/shaders/compile` (400 on invalid ZIP, 403 on cross-origin, 200 with encoded Web `shaders.fshader` containing custom shader variants and `shader_uids`).

- [ ] **Step 1 (RED):** Add Rust unit tests in `engine/tools/cli/cli.rs` verifying `project_shader_library()` compiles a project custom `.shader.toml` + `.wesl` (importing `engine::pbr_lighting`) for Web & Vulkan and populates `shader_uids`, and verifying `/api/shaders/compile` returns 200 `.fshader` / 400 on invalid input; run `cargo test -p falx-cli` and confirm failure.
- [ ] **Step 2 (GREEN):** Implement custom shader discovery/variant expansion in `project_assets.rs`, add `"/api/shaders/compile"` handling in `export.rs` and `http_server.rs` (preserving same-origin security checks).
- [ ] **Step 3:** Run `cargo test -p falx-cli -p falx-runtime` and verify all tests pass.
- [ ] **Step 4:** Run `git-workflow` `checkpoint` committing Task 2.

---

### Task 3: Browser Editor Auto Shader Hot-Compilation & Material Shader Selector

**Files:**
- Modify: `engine/editor/ui/src/core/engineBridge.ts`
- Modify: `engine/editor/ui/src/core/wasmBridge.ts`
- Modify: `engine/editor/ui/src/core/mockBridge.ts`
- Modify: `engine/editor/ui/src/core/editorStore.ts`
- Modify: `engine/editor/ui/src/core/types.ts`
- Modify: `engine/editor/ui/src/core/thumbnailPipeline.ts`
- Modify: `engine/editor/ui/src/panels/InspectorPanel.tsx`
- Modify: `engine/editor/ui/src/panels/ContentBrowserPanel.tsx`
- Modify: `engine/tools/browser.test.mjs`

**Acceptance:** Opening a project containing non-builtin `.shader.toml` assets automatically triggers `POST /api/shaders/compile` and hot-loads the compiled `.fshader` into WebGPU via `editor_load_shaders` (gracefully falling back to builtin Lit if unavailable); `InspectorPanel` material editor exposes a `Shader` selector (builtin Lit + project `ShaderLibrary` assets); `ContentBrowserPanel` supports filtering/displaying `ShaderLibrary` assets; `npm run test:browser` verifies `/api/shaders/compile` security + live custom shader compilation and passes cleanly.

- [ ] **Step 1:** Add `compileProjectShaders()` to `EngineBridge` / `WasmEngineBridge` / `MockEngineBridge` and trigger it automatically on project open/reset when project custom shaders exist.
- [ ] **Step 2:** Add `Shader` dropdown in `InspectorPanel.tsx` material editor, add `ShaderLibrary` kind styling/filter in `types.ts`, `thumbnailPipeline.ts`, and `ContentBrowserPanel.tsx`.
- [ ] **Step 3:** Extend `engine/tools/browser.test.mjs` with `/api/shaders/compile` security checks (400/403) and custom shader live compile test, then run `npm run editor:typecheck`, `falx-cli build`, `npm run test:host`, and `npm run test:browser`.
- [ ] **Step 4:** Run `git-workflow` `checkpoint` committing Task 3.

---

### Task 4: Reusable UE Tiengen Exporter, Local `examples/tiengen-demo/`, End-to-End Verification & Wiki Sync

**Files:**
- Modify: `.gitignore`
- Create: `engine/tools/ue-export-tiengen.py`
- Generate (local, gitignored): `examples/tiengen-demo/` (models/lake, models/building, textures, env, materials, shaders/tiengen_stylized.{shader.toml,wesl}, scenes/main.scene.toml, project.toml, settings/render.toml)
- Modify: `docs/wiki/engine/architecture.md`

**Acceptance:** `.gitignore` ignores `/examples/tiengen-demo/`; `engine/tools/ue-export-tiengen.py` headlessly exports 12–15 Tiengen lake & building `.glb` models (max 512px baked textures), standalone textures, and HDRI from `E:/C7/MainlineNoEngine/Client/C7.uproject` without modifying the UE/P4 workspace; `examples/tiengen-demo/` includes working project custom WESL shader `tiengen_stylized.shader.toml` + `tiengen_stylized.wesl` bound to materials; `falx-cli inspect`, `falx-cli cook`, `falx-cli export --platform web` (and DX12) succeed; Playwright opens `examples/tiengen-demo/` in live `falx-cli editor`, confirms `/api/shaders/compile` 200 hot-load, zero `pageerror`, and visually verified screenshot; `docs/wiki/engine/architecture.md` updated and full suite green.

- [ ] **Step 1:** Add `/examples/tiengen-demo/` to `.gitignore` and author `engine/tools/ue-export-tiengen.py` with CLI arguments (`--output`, `--max-tex-size`) and safe read-only UE Python export using `GLTFExporter`.
- [ ] **Step 2:** Execute `UnrealEditor-Cmd.exe` (`D:/UE/kgcode-release-c7`) with `engine/tools/ue-export-tiengen.py` into `examples/tiengen-demo/`, assemble `project.toml`, `settings/render.toml`, custom `assets/shaders/tiengen_stylized.{shader.toml,wesl}`, materials, and `assets/scenes/main.scene.toml`.
- [ ] **Step 3:** Run `falx-cli inspect`, `falx-cli cook`, and `falx-cli export` (Web + DX12) against `examples/tiengen-demo/`, plus headless Playwright verification opening `examples/tiengen-demo/` in live `falx-cli editor` and visually inspect captured screenshot(s). Copy/sync `examples/tiengen-demo/` to main repo root so it persists after worktree cleanup.
- [ ] **Step 4:** Update `docs/wiki/engine/architecture.md` to document project custom `.shader.toml` + `.wesl` per-material routing and editor `/api/shaders/compile` hot-compilation, run full regression (`cargo test --workspace`, `npm run editor:typecheck`, `npm run test:host`, `npm run test:browser`), and run `git-workflow` `checkpoint` committing Task 4 & wiki.
- [ ] **Step 5:** Run `git-workflow` `finalize` (`complete`) per `docs/user/git-preferences.md`.
