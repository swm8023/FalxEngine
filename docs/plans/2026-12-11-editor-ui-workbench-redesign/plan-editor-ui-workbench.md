# Browser Editor Workbench Redesign Implementation Plan

> **For agentic workers:** REQUIRED SKILL: Use implement to execute this plan task-by-task. Respect the handed-off git_state: inherit prepared, otherwise prepare; use git-workflow for checkpoint/finalize. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Deliver a confirmed interactive HTML visual prototype first, then rebuild the FalxEngine browser editor into an extensible Vite + React 19 + TypeScript + Zustand workbench with persistent `.falx/thumbnails/` caching and full Rust/CLI/Playwright integration.
**Scope Source:** `docs/scope/2026-12-11-editor-ui-workbench-redesign.md`
**Architecture:** Stage 1 delivers a zero-dependency interactive HTML prototype (`docs/design/editor-ui-prototype.html`) for visual/UX sign-off. Stage 2 establishes a layered React 19 + TypeScript + Zustand workbench in `engine/editor/ui/` with `PanelRegistry`, `CommandRegistry`, `EngineBridge` (`WasmEngineBridge` + `?mock=1` `MockEngineBridge`), a type-registered `ThumbnailPipeline` backed by `.falx/thumbnails/`, lightweight Rust service extensions (`editor_duplicate_entity`, asset `contentHash`), and `falx-cli build` integration.
**Tech Stack:** HTML/CSS/SVG/JS (Stage 1 prototype), Vite + React 19 + TypeScript + Zustand (Stage 2 editor UI), Rust (`falx-editor`, `falx-cli`), Playwright (`node:test`).
**Verification:** Playwright visual/interaction checks for prototype & `?mock=1` preview, `cargo test -p falx-editor -p falx-cli`, `npm run editor:typecheck && npm run editor:build`, `npm run test:host`, `npm run test:browser`.

---

### Task 1: Stage 1 — Standalone Interactive HTML Design Prototype (User Sign-off Gate)

**Files:**
- Create: `docs/design/editor-ui-prototype.html`
- Verify: `build/verification/prototype-check.png` (temporary screenshot outside git, verified visually via `read`)

**Acceptance:** Opening `docs/design/editor-ui-prototype.html` directly in Chromium/Edge renders a cohesive UE5/Blender-inspired dark charcoal workbench with zero JS errors; left Activity Rail, right Tool Rail, and bottom Dock all support switching, collapsing/expanding, draggable resizing (double-click reset), Focus Mode, layout presets, interactive scene hierarchy (collapse/filter/inline rename/drag reparent/context menu/duplicate), content browser (collapsible folder tree, breadcrumbs, grid/list view toggle, thumbnail size slider, live Canvas PBR material-ball + texture/HDRI thumbnails, context menu), collapsible inspector with axis drag scrubbers, unified material/model/texture asset tabs, and filterable console logs. **Stop after Task 1 checkpoint and await user visual confirmation before starting Task 2.**

- [x] **Step 1:** Author `docs/design/editor-ui-prototype.html` as a self-contained single HTML file implementing all visual tokens, linear SVG icons, workbench shell (Rails/Splitters/Focus/Presets/localStorage), interactive hierarchy, content browser with generated Canvas PBR/HDRI/texture thumbnails, inspector with scrubbers, asset editor tabs, and console panel.
- [x] **Step 2:** Verify `docs/design/editor-ui-prototype.html` in headless Playwright (`chromium`, 1440×900): assert zero `pageerror`/`console.error`, exercise rail collapse/expand, splitter drag, focus mode, hierarchy search/rename/reparent/duplicate, content browser grid/list switch & thumbnail slider, asset tab switch, and capture verification screenshots for visual inspection.
- [x] **Step 3:** Inspect captured screenshot(s) via `read`, refine any layout/contrast/overflow imperfections, and re-verify.
- [x] **Step 4:** Run `git-workflow` `checkpoint` committing `docs/design/editor-ui-prototype.html` and plan progress, then pause and present the prototype to the user for visual/interaction sign-off.

---

### Task 2: Rust Editor Service & WASM Bridge Lightweight Extensions

**Files:**
- Modify: `engine/editor/service/editor_service.rs`
- Modify: `engine/editor/web/editor_web.rs`
- Modify: `engine/editor/project/project.rs`
- Modify: `engine/launchers/web/host/file-system.js`

**Acceptance:** `Editor::duplicate_entity(id)` recursively clones an entity and its descendants with unique IDs and undo/redo support; `editor_duplicate_entity(id)` is exported via `wasm_bindgen`; `state_json()` includes a deterministic `contentHash` on each asset entry (derived from source + `.meta` bytes) for thumbnail cache invalidation; `.falx/thumbnails/` remains excluded from `authoring_hashes()` and `to_zip_bytes()`, and `LocalFileSystem::listFiles()` skips `.falx/thumbnails/` during project open so thumbnail bytes are never staged into WASM memory.

- [x] **Step 1 (RED):** Add Rust unit tests in `engine/editor/service/editor_service.rs` covering `duplicate_entity` (subtree cloning, parent preservation, undo/redo, invalid id rejection) and `state_json()` `contentHash` presence and change upon material/meta edits; run `cargo test -p falx-editor` and confirm failure before implementation.
- [x] **Step 2 (GREEN):** Implement `Editor::duplicate_entity`, `editor_duplicate_entity` WASM export, `contentHash` in `state_json()`, and `.falx/thumbnails/` exclusions in `project.rs` and `file-system.js`.
- [x] **Step 3:** Run `cargo test -p falx-editor` and `cargo check --target wasm32-unknown-unknown -p falx-editor` and verify all tests pass with zero warnings.
- [x] **Step 4:** Run `git-workflow` `checkpoint` committing the Rust service & host filesystem changes.

---

### Task 3: Vite + React 19 + TypeScript + Zustand Workbench Shell & Mock Preview

**Files:**
- Modify: `package.json`
- Create: `engine/editor/ui/vite.config.ts`
- Create: `engine/editor/ui/tsconfig.json`
- Create: `engine/editor/ui/index.html`
- Create: `engine/editor/ui/src/main.tsx`
- Create: `engine/editor/ui/src/App.tsx`
- Create: `engine/editor/ui/src/styles/tokens.css`
- Create: `engine/editor/ui/src/styles/workbench.css`
- Create: `engine/editor/ui/src/core/types.ts`
- Create: `engine/editor/ui/src/core/panelRegistry.ts`
- Create: `engine/editor/ui/src/core/commandRegistry.ts`
- Create: `engine/editor/ui/src/core/workbenchStore.ts`
- Create: `engine/editor/ui/src/core/editorStore.ts`
- Create: `engine/editor/ui/src/core/consoleStore.ts`
- Create: `engine/editor/ui/src/core/engineBridge.ts`
- Create: `engine/editor/ui/src/core/mockBridge.ts`
- Create: `engine/editor/ui/src/components/Icon.tsx`
- Create: `engine/editor/ui/src/components/Splitter.tsx`
- Create: `engine/editor/ui/src/components/Dropdown.tsx`
- Create: `engine/editor/ui/src/components/ContextMenu.tsx`
- Create: `engine/editor/ui/src/components/ScrubberInput.tsx`
- Create: `engine/editor/ui/src/shell/HeaderBar.tsx`
- Create: `engine/editor/ui/src/shell/WorkbenchShell.tsx`

**Acceptance:** `npm install`, `npm run editor:typecheck`, and `npm run editor:build` succeed cleanly; launching `npm run editor:dev` and visiting `/?mock=1` renders the confirmed prototype visual system with working Activity/Tool Rails, collapsible/resizable docks, Focus Mode, layout presets, `localStorage` persistence, and zero console errors.

- [ ] **Step 1:** Update root `package.json` with React 19, Zustand, Vite, TypeScript dependencies and `editor:dev` / `editor:build` / `editor:typecheck` scripts; run `npm install`.
- [ ] **Step 2:** Configure `vite.config.ts` (dev proxy to local `falx-cli editor`, relative base `./`, build output to `dist/editor` or staging dir synced by `falx-cli build`) and `tsconfig.json`.
- [ ] **Step 3:** Port confirmed Stage 1 CSS tokens and shared UI primitives (`Icon`, `Splitter`, `Dropdown`, `ContextMenu`, `ScrubberInput`) plus Zustand stores, `PanelRegistry`, `CommandRegistry`, `WorkbenchShell`, `HeaderBar`, and `MockEngineBridge`.
- [ ] **Step 4:** Verify `npm run editor:typecheck` and `npm run editor:build`, plus Playwright smoke verification against `/?mock=1`.
- [ ] **Step 5:** Run `git-workflow` `checkpoint` committing the workbench shell and core framework.

---

### Task 4: Feature Panels & Type-Registered Thumbnail Pipeline with `.falx/thumbnails/` Cache

**Files:**
- Create: `engine/editor/ui/src/core/thumbnailPipeline.ts`
- Create: `engine/editor/ui/src/panels/HierarchyPanel.tsx`
- Create: `engine/editor/ui/src/panels/ContentBrowserPanel.tsx`
- Create: `engine/editor/ui/src/panels/InspectorPanel.tsx`
- Create: `engine/editor/ui/src/panels/ConsolePanel.tsx`
- Create: `engine/editor/ui/src/panels/ViewportStage.tsx`
- Create: `engine/editor/ui/src/panels/TextureEditorView.tsx`
- Create: `engine/editor/ui/src/panels/registerDefaultPanels.ts`
- Create: `engine/editor/ui/src/dialogs/ProjectDialogs.tsx`

**Acceptance:** All five panels (Hierarchy, Content Browser, Inspector, Viewport/Asset Tabs, Console) match Stage 1 design and spec behaviors: hierarchy tree collapse/search/type-filter/inline-rename/drag-reparent-to-root/duplicate/context-menu; content browser folder tree + empty folders + breadcrumbs + grid/list toggle + thumbnail slider + drag-move + external drop import; type-registered `ThumbnailPipeline` rendering PNG/JPG, HDR RGBE tone-map, live Canvas PBR material sphere, and vector cards with `.falx/thumbnails/<uid>_<hash>.png` & `index.json` cache lookup and best-effort writeback without dirtying project state; unified inspector + model/material/texture tabs; filterable console with error badge.

- [ ] **Step 1:** Implement `thumbnailPipeline.ts` with generator registry by `ResourceKind`, concurrency queue (limit 3), LRU ObjectURL cache, hash invalidation, RGBE HDR decoder, Canvas PBR material sphere renderer, and `.falx/thumbnails/` read/write adapter.
- [ ] **Step 2:** Implement `HierarchyPanel.tsx`, `ContentBrowserPanel.tsx`, `InspectorPanel.tsx`, `ViewportStage.tsx`, `TextureEditorView.tsx`, `ConsolePanel.tsx`, `ProjectDialogs.tsx`, and `registerDefaultPanels.ts`.
- [ ] **Step 3:** Verify `npm run editor:typecheck`, `npm run editor:build`, and Playwright verification against `/?mock=1` covering every panel interaction, thumbnail rendering, and layout persistence.
- [ ] **Step 4:** Run `git-workflow` `checkpoint` committing the feature panels and thumbnail pipeline.

---

### Task 5: Live WASM Integration, CLI Build Assembly, E2E Regression & Wiki Sync

**Files:**
- Create: `engine/editor/ui/src/core/wasmBridge.ts`
- Create: `engine/editor/ui/src/core/projectStorage.ts`
- Remove: legacy static `engine/editor/ui/editor.css`, `engine/editor/ui/editor.js`, `engine/editor/ui/zip.js`, `engine/editor/ui/modules/` (replaced by TS modules)
- Modify: `engine/tools/cli/web_build.rs`
- Modify: `engine/tools/browser.test.mjs`
- Modify: `docs/wiki/engine/architecture.md`

**Acceptance:** `falx-cli build` triggers the Vite production build and assembles `dist/editor/` with WASM + host scripts + `shaders.fshader`; all existing and newly added browser E2E scenarios in `engine/tools/browser.test.mjs` pass (including OPFS conflict detection, HTTP read-only open, ZIP roundtrip, `.falx/thumbnails/` cache hit without dirtying, hierarchy/browser/inspector/workbench interactions, and WebGPU/DX12 export verification); `docs/wiki/engine/architecture.md` reflects the new editor architecture and `.falx/thumbnails/` cache.

- [ ] **Step 1:** Implement `projectStorage.ts` (preserving Local/OPFS/HTTP/ZIP workflows plus `.falx/thumbnails/` read/write helpers) and `wasmBridge.ts` connecting `engine.js` + `editor-runtime.js` + `orbitControls` to the React workbench.
- [ ] **Step 2:** Update `engine/tools/cli/web_build.rs` to run the Vite build and recursively copy built UI assets into `dist/editor/` alongside WASM, host scripts, and `shaders.fshader`; remove superseded legacy JS/CSS files under `engine/editor/ui/`.
- [ ] **Step 3:** Update and expand `engine/tools/browser.test.mjs` to test both existing persistence/asset-editor/export flows and new workbench/hierarchy/content-browser/thumbnail-cache assertions.
- [ ] **Step 4:** Run full verification suite: `cargo test --workspace`, `npm run editor:typecheck`, `npm run editor:build`, `npm run test:host`, and `npm run test:browser`.
- [ ] **Step 5:** Update `docs/wiki/engine/architecture.md` to document the Vite + React 19 + TypeScript + Zustand workbench and `.falx/thumbnails/` derived cache, and run `git-workflow` `checkpoint` committing Task 5 and wiki updates.
- [ ] **Step 6:** Run `git-workflow` `finalize` (`complete`) after verifying clean git status, all checks green, and remote push/merge/cleanup per `docs/user/git-preferences.md`.
