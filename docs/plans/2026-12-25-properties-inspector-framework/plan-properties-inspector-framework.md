# Properties Inspector & Unified Reflection Framework Implementation Plan

> **For agentic workers:** REQUIRED SKILL: Use implement to execute this plan task-by-task. Respect the handed-off git_state: inherit prepared, otherwise prepare; use git-workflow for checkpoint/finalize. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Build a unified reflection-driven property metadata IR, shared Unity/UE-grade property widget library, and two-level PropertyDrawer/ComponentCustomization framework, then refactor the right-hand Properties Inspector (Scene Entity/Component/Behavior + Material 2.0 / Model / Texture) end-to-end.

**Scope Source:** `docs/scope/2026-12-25-properties-inspector-framework.md`

**Architecture:** Rust ECS components (`#[derive(FalxComponent)]` + `///`) and Rust behavior scripts (`// @property` + strict `// @ui {...}` JSON) converge onto one shared `PropertyUiMeta` schema inside `falx-runtime`, while `ShaderUiSchema` stays backward-compatible in `FLXSHD02` with an optional `ui_meta` extension hook. In `engine/editor/ui`, three source adapters normalize Component, Behavior, and Material 2.0 into a single `PropertyFieldSpec` IR (tagged by `source`) rendered by one `PropertySheet` backed by `PropertyWidgetRegistry` and `CustomizationRegistry`, with live drag preview and single-step Undo coalescing in `Editor`.

**Tech Stack:** Rust 2024 (`proc_macro`/`syn`/`quote`, `serde`/`serde_json`, `bevy_ecs`), React 19, TypeScript 5.8, Zustand 5, Vite 6, `node --test`, Playwright.

**Verification:** `cargo test -p falx-runtime -p falx-editor`, `node --test engine/editor/ui/src/core/propertySchema.test.mjs engine/editor/ui/src/core/materialSchema.test.mjs`, `npm run editor:typecheck`, `npm run editor:build`, and Playwright E2E regression (`engine/tools/gameplay-ui.test.mjs`, `engine/tools/browser.test.mjs`).

---

### Task 1: Rust Shared Property Metadata Model & `#[derive(FalxComponent)]` Expansion

**Files:**
- Create: `engine/runtime/foundation/property_meta.rs`
- Modify: `engine/runtime/foundation/foundation.rs`
- Modify: `engine/runtime/ecs/document.rs`
- Modify: `engine/macros/component/lib.rs`
- Modify: `engine/runtime/fileloader/shader_v2.rs`
- Modify: `engine/runtime/ecs/fields.rs`
- Test/Verify: `cargo test -p falx-runtime`

**Acceptance:** `falx_runtime::foundation::property_meta` defines the single shared `PropertyUiMeta`, static `FieldHint`, and `ComponentMeta` with identical JSON serialization and shared validation; `#[derive(FalxComponent)]` parses all extended struct/field `#[falx(...)]` attributes plus `///` doc comments; all built-in ECS components in `fields.rs` carry rich metadata; `UiParamSchema` adds backward-compatible optional `ui_meta`; all `falx-runtime` unit tests pass.

- [x] **Step 1:** Write failing unit tests in `engine/runtime/ecs/document.rs` (testing extended `#[falx(...)]` struct meta `label`/`category`/`icon`/`description`/`order`, field meta `group`/`order`/`tooltip`/`///` extraction/`widget`/`step`/`speed`/`unit`/`flags`/`visible_if`/`read_only`/`hidden`, and registration/decode validation errors for invalid `min > max`, `step <= 0`, `flags > 32`, and `choices`). Run `cargo test -p falx-runtime ecs::document` and confirm RED compilation/assertion failure.
- [x] **Step 2:** Create `engine/runtime/foundation/property_meta.rs` and export it in `engine/runtime/foundation/foundation.rs` with `ComponentMeta`, `PropertyUiMeta` (`#[serde(deny_unknown_fields)]`, `tooltip` aliasing `tip`), const-compatible `FieldHint`, semantic validation (`validate_ui_meta`), and runtime value validation (`validate_value`).
- [x] **Step 3:** Update `engine/runtime/ecs/document.rs` to expose `ComponentMeta` and expanded `FieldHint` on `FalxComponent` and `Descriptor`, enforcing semantic validation in `Registry::register` and value validation in `decode`. Update `engine/macros/component/lib.rs` to parse all struct/field attributes and extract `///` (`#[doc = "..."]`) comments automatically.
- [x] **Step 4:** Add `#[serde(default, skip_serializing_if = "Option::is_none")] pub ui_meta: Option<PropertyUiMeta>` to `UiParamSchema` in `engine/runtime/fileloader/shader_v2.rs`, and annotate all built-in components in `engine/runtime/ecs/fields.rs` (`Pose`, `MeshRendererSpec`, `LightSpec`, `CameraSpec`, `EnvironmentSpec`, `AnimatorSpec`, `UiDocument`, `EditorOnly`, `Behaviors`).
- [x] **Step 5:** Run `cargo test -p falx-runtime` and confirm all existing and new unit tests pass (GREEN).
- [x] **Step 6:** Git checkpoint via `git-workflow` for Task 1; record commit hash and subject.

---

### Task 2: Rust Behavior `// @ui {...}` Strict JSON Parser & Extended Property Types

**Files:**
- Modify: `engine/runtime/gameplay/properties.rs`
- Test/Verify: `cargo test -p falx-runtime gameplay::properties` and `cargo test -p falx-runtime fileloader::ui_asset`

**Acceptance:** `gameplay::properties::schema()` parses single-line and multi-line `// @ui {...}` JSON blocks strictly attached to the immediately following `// @property` line, ignores plain `//` and `///` comments, supports `vec2`/`vec4`/`color`/`asset:<Kind>`, validates defaults and runtime overrides against `PropertyUiMeta`, reports exact 1-based line numbers on orphaned/duplicate/malformed/unknown-field `@ui`, and keeps existing bare `// @property` scripts and `FLXBHV01` backward-compatible.

- [ ] **Step 1:** Write failing unit tests in `engine/runtime/gameplay/properties.rs` covering single-line and multi-line `// @ui {...}`, `asset:Material` / `vec2` / `vec4` / `color`, range/choice/flag validation, plain `//`/`///` comments ignored, and exact line-numbered errors for orphaned `@ui`, duplicate `@ui`, unclosed JSON, unknown JSON keys, and out-of-range defaults. Run `cargo test -p falx-runtime gameplay::properties` and confirm RED.
- [ ] **Step 2:** Implement `Property.ui: Option<PropertyUiMeta>`, extended `supported`/`validate` rules, and the string-escape-aware brace-depth `// @ui {...}` scanner in `engine/runtime/gameplay/properties.rs`.
- [ ] **Step 3:** Run `cargo test -p falx-runtime gameplay::properties` and `cargo test -p falx-runtime fileloader::ui_asset` and confirm all tests pass (GREEN).
- [ ] **Step 4:** Git checkpoint via `git-workflow` for Task 2; record commit hash and subject.

---

### Task 3: Editor Service Drag Preview, Single-Step Undo Coalescing & Bridge Types

**Files:**
- Modify: `engine/editor/service/editor_service.rs`
- Modify: `engine/editor/web/editor_web.rs`
- Modify: `engine/editor/ui/src/core/types.ts`
- Modify: `engine/editor/ui/src/core/engineBridge.ts`
- Modify: `engine/editor/ui/src/core/wasmBridge.ts`
- Modify: `engine/editor/ui/src/core/mockBridge.ts`
- Modify: `engine/editor/ui/src/core/editorStore.ts`
- Test/Verify: `cargo test -p falx-editor` and `npm run editor:typecheck`

**Acceptance:** Dragging component fields or Material 2.0 parameters with `commit: false` updates live state without pushing undo entries, committing with `commit: true` pushes exactly one Undo entry reverting the whole drag, and `cancel_preview: true` restores exact pre-drag state with zero undo/dirty side effects; `state_json()` transmits `ComponentMeta` and `PropertyUiMeta`; `editorStore` exposes `revealAssetInBrowser(uid)`.

- [ ] **Step 1:** Write failing unit tests in `engine/editor/service/editor_service.rs` testing component drag preview + single-step Undo commit, `cancel_preview` exact rollback, and Material 2.0 drag preview + single-step Undo commit/rollback. Run `cargo test -p falx-editor` and confirm RED.
- [ ] **Step 2:** Implement `pending_scene_preview` / `pending_material_preview` coalescing in `engine/editor/service/editor_service.rs` with auto-flush on unrelated transactions/undo/redo, and wire optional `commit` / `cancel_preview` into `editor_component_command` and `editor_update_material` (`#[serde(untagged)]` backward-compatible payload) in `engine/editor/web/editor_web.rs`.
- [ ] **Step 3:** Update TypeScript metadata types (`ComponentMeta`, `FieldHint`, `PropertyUiMeta`, `BehaviorProperty`), `EngineBridge` optional `{ commit?: boolean; cancelPreview?: boolean }` parameters across `wasmBridge.ts` and `mockBridge.ts`, and add `revealAssetUid` / `revealAssetInBrowser` action in `editorStore.ts`.
- [ ] **Step 4:** Run `cargo test -p falx-editor` and `npm run editor:typecheck` and confirm all tests and typechecks pass (GREEN).
- [ ] **Step 5:** Git checkpoint via `git-workflow` for Task 3; record commit hash and subject.

---

### Task 4: Frontend Unified Property Field IR, Three-Source Adapters & Two-Level Registries

**Files:**
- Create: `engine/editor/ui/src/core/propertySchema.ts`
- Create: `engine/editor/ui/src/core/propertyRegistry.ts`
- Create: `engine/editor/ui/src/core/propertySchema.test.mjs`
- Test/Verify: `node --test engine/editor/ui/src/core/propertySchema.test.mjs engine/editor/ui/src/core/materialSchema.test.mjs` and `npm run editor:typecheck`

**Acceptance:** Component, Behavior, and Material 2.0 schemas all normalize into the single `PropertyFieldSpec` IR (with `source: "component" | "behavior" | "material"`), supporting `visibleIf` evaluation, group/order sorting, search filtering, and single-point widget lookup through `PropertyWidgetRegistry` plus `(source, targetKey)` lookup through `CustomizationRegistry`.

- [ ] **Step 1:** Write failing unit tests in `engine/editor/ui/src/core/propertySchema.test.mjs` covering `componentToPropertyFields`, `behaviorToPropertyFields`, `materialSchemaToPropertyFields`, registering a custom widget once and resolving it across all 3 sources, `evalPropertyVisibleIf`, and `filterPropertySections`. Run `node --test engine/editor/ui/src/core/propertySchema.test.mjs` and confirm RED.
- [ ] **Step 2:** Implement `engine/editor/ui/src/core/propertySchema.ts` (zero DOM/React dependencies) and `engine/editor/ui/src/core/propertyRegistry.ts`.
- [ ] **Step 3:** Run `node --test engine/editor/ui/src/core/propertySchema.test.mjs engine/editor/ui/src/core/materialSchema.test.mjs` and `npm run editor:typecheck` and confirm all tests pass (GREEN).
- [ ] **Step 4:** Git checkpoint via `git-workflow` for Task 4; record commit hash and subject.

---

### Task 5: Shared Property Widget Library, Rich Tooltip, Asset/Entity Pickers & Styles

**Files:**
- Create: `engine/editor/ui/src/styles/properties.css`
- Modify: `engine/editor/ui/src/main.tsx`
- Modify: `engine/editor/ui/src/components/Icon.tsx`
- Create: `engine/editor/ui/src/components/properties/RichTooltip.tsx`
- Create: `engine/editor/ui/src/components/properties/DragNumberInput.tsx`
- Create: `engine/editor/ui/src/components/properties/SliderInput.tsx`
- Create: `engine/editor/ui/src/components/properties/VectorInput.tsx`
- Create: `engine/editor/ui/src/components/properties/ColorInput.tsx`
- Create: `engine/editor/ui/src/components/properties/SelectAndFlags.tsx`
- Create: `engine/editor/ui/src/components/properties/AssetRefInput.tsx`
- Create: `engine/editor/ui/src/components/properties/EntityRefInput.tsx`
- Create: `engine/editor/ui/src/components/properties/PropertySheet.tsx`
- Create: `engine/editor/ui/src/components/properties/ComponentCard.tsx`
- Create: `engine/editor/ui/src/components/properties/registerDefaultWidgets.tsx`
- Modify: `engine/editor/ui/src/panels/ContentBrowserPanel.tsx`
- Test/Verify: `npm run editor:typecheck` and `npm run editor:build`

**Acceptance:** Complete shared property widget library (`DragNumberInput` with int steppers & Shift/Alt/Esc scrubbing, UE filled `SliderInput`, colored `VectorInput`, SV/Hue/Alpha/Hex/HDR `ColorInput` popover, `SegmentedControl`, dark searchable `SelectInput`, `BitflagsInput`, `ToggleSwitch`, thumbnail/drag-drop/searchable `AssetRefInput`, searchable `EntityRefInput`, `RichTooltip`, `PropertySheet`, `ComponentCard`) compiles cleanly, registers default widgets once, and `ContentBrowserPanel` responds to `revealAssetUid` locate actions.

- [ ] **Step 1:** Establish baseline by running `npm run editor:typecheck` and checking existing icons/styles.
- [ ] **Step 2:** Add required UI icons in `engine/editor/ui/src/components/Icon.tsx` and write the high-density dark engine stylesheet `engine/editor/ui/src/styles/properties.css` (imported in `main.tsx`).
- [ ] **Step 3:** Implement all shared widgets in `engine/editor/ui/src/components/properties/` (`RichTooltip`, `DragNumberInput`, `SliderInput`, `VectorInput`, `ColorInput`, `SelectAndFlags`, `AssetRefInput`, `EntityRefInput`, `PropertySheet`, `ComponentCard`, `registerDefaultWidgets`), plus `revealAssetUid` folder-navigation and scroll-into-view in `ContentBrowserPanel.tsx`.
- [ ] **Step 4:** Run `npm run editor:typecheck` and `npm run editor:build` and confirm zero TypeScript or Vite bundling errors.
- [ ] **Step 5:** Git checkpoint via `git-workflow` for Task 5; record commit hash and subject.

---

### Task 6: Flat Component Card Stack, Built-In Customizations & MeshRenderer Inline Material Editing

**Files:**
- Create: `engine/editor/ui/src/panels/inspector/registerBuiltinCustomizations.tsx`
- Create: `engine/editor/ui/src/panels/inspector/AddComponentPopover.tsx`
- Modify: `engine/editor/ui/src/panels/ComponentInspector.tsx`
- Modify: `engine/editor/ui/src/panels/InspectorPanel.tsx`
- Modify: `engine/editor/ui/src/panels/EntityLightingControls.tsx`
- Test/Verify: `npm run editor:typecheck` and `npm run editor:build`

**Acceptance:** Entity Inspector renders a flat collapsible component card stack (Transform with scale lock + independent cards for every attached built-in/custom component and Rust behavior + searchable categorized `+ 添加组件` picker) with top search filter and "显示说明" toggle; no duplicate `"组件"` card remains; `MeshRenderer` lists all model material slots with default/override badges and collapsible inline Material 2.0 editing; Light/Camera/Environment/UiDocument customizations preserve all domain invariants.

- [ ] **Step 1:** Implement `engine/editor/ui/src/panels/inspector/registerBuiltinCustomizations.tsx` registering modular customizations for `falx.mesh_renderer` (multi-material slots + inline `MaterialInspector2` + lightmap badge + planar reflection), `falx.light` (kind switch + angular diameter / cone degree coupling), `falx.camera` (fov degree + near/far & eye/look_at validation + main toggle), `falx.environment` (probe box invariant), and `falx.ui_document` (read-only preview header action).
- [ ] **Step 2:** Implement `engine/editor/ui/src/panels/inspector/AddComponentPopover.tsx` with search input, `category` grouping, component descriptions, and missing-asset disabled reasons.
- [ ] **Step 3:** Refactor `engine/editor/ui/src/panels/ComponentInspector.tsx` and `engine/editor/ui/src/panels/InspectorPanel.tsx` to render the unified Entity Hero (with visibility toggle), Inspector search + show-descriptions toolbar, Transform card with uniform scale lock, flat `ComponentCard` stack driven by `PropertySheet` + `CustomizationRegistry`, and Rust Behavior cards driven by `behaviorToPropertyFields` + `PropertySheet`.
- [ ] **Step 4:** Run `npm run editor:typecheck` and `npm run editor:build` and confirm zero errors.
- [ ] **Step 5:** Git checkpoint via `git-workflow` for Task 6; record commit hash and subject.

---

### Task 7: Material 2.0, Model & Texture Inspectors Unified onto Shared Widgets

**Files:**
- Modify: `engine/editor/ui/src/panels/MaterialInspector2.tsx`
- Modify: `engine/editor/ui/src/panels/InspectorPanel.tsx`
- Test/Verify: `npm run editor:typecheck`, `npm run editor:build`, and `node --test engine/editor/ui/src/core/materialSchema.test.mjs`

**Acceptance:** `MaterialInspector2` supports both standalone tab and `embedded` inline modes, routes reflected params/textures/keywords through `materialSchemaToPropertyFields` + `PropertySheet` (using unified Slider, Color/HDR Picker, thumbnail/drag-drop `AssetRefInput`, Vector, ChannelMask, RichTooltip, inline descriptions, drag preview + single-step Undo), and preserves all inheritance/override/lock/ghost-texture/sRGB-fix features; `ModelInspectorSection` and `TextureMetaInspectorSection` use the same unified controls and `PropertyRow`.

- [ ] **Step 1:** Refactor `engine/editor/ui/src/panels/MaterialInspector2.tsx` to accept `embedded?: boolean` and `showDescriptions?: boolean`, convert reflected groups via `materialSchemaToPropertyFields`, render via `PropertySheet` with unified drag preview/commit/cancel, and retain `#mat2-param-*`, `#mat2-kw-*`, inheritance breadcrumbs, static switch locking, ghost texture cleanup, and sRGB one-click fix.
- [ ] **Step 2:** Upgrade `ModelInspectorSection` and `TextureMetaInspectorSection` in `engine/editor/ui/src/panels/InspectorPanel.tsx` to use `AssetRefInput`, `PropertyRow`, `ToggleSwitch`, `SelectInput`, `DragNumberInput`, and `RichTooltip`.
- [ ] **Step 3:** Run `npm run editor:typecheck`, `npm run editor:build`, and `node --test engine/editor/ui/src/core/materialSchema.test.mjs` and confirm all pass.
- [ ] **Step 4:** Git checkpoint via `git-workflow` for Task 7; record commit hash and subject.

---

### Task 8: Full Regression, Playwright E2E Verification, Wiki Sync & Git Finalize

**Files:**
- Modify: `engine/tools/browser.test.mjs`
- Modify: `engine/tools/gameplay-ui.test.mjs`
- Modify: `docs/wiki/engine/gameplay-and-ui.md`
- Test/Verify: `cargo test -p falx-runtime -p falx-editor`, `node --test engine/editor/ui/src/core/propertySchema.test.mjs engine/editor/ui/src/core/materialSchema.test.mjs`, `npm run editor:typecheck`, `npm run editor:build`, `node --test engine/tools/gameplay-ui.test.mjs`, `node --test engine/tools/browser.test.mjs`

**Acceptance:** All Rust, frontend unit, typecheck, build, and browser/gameplay Playwright E2E tests pass with coverage of the new flat component stack, multi-material slots + inline material editing, behavior `// @ui {...}` annotations, drag single-undo, and search/show-descriptions; `docs/wiki/engine/gameplay-and-ui.md` accurately documents the new annotations and extension framework; Git branch is finalized cleanly per `docs/user/git-preferences.md`.

- [ ] **Step 1:** Rebuild the editor bundle (`npm run editor:build` and WASM editor build if changed Rust exports affect Web editor) and run existing `node --test engine/tools/gameplay-ui.test.mjs` and `node --test engine/tools/browser.test.mjs` to inspect any selector updates needed for upgraded custom pickers.
- [ ] **Step 2:** Update affected E2E selectors and add targeted Playwright assertions covering flat component cards, searchable `+ 添加组件`, `AssetRefInput` picker/locate, `MeshRenderer` multi-material slots + inline Material 2.0 edit, behavior `// @ui {...}` rendering, and search / show-descriptions toggle.
- [ ] **Step 3:** Run full verification suite (`cargo test -p falx-runtime -p falx-editor`, frontend `node --test`, `npm run editor:typecheck`, `npm run editor:build`, `gameplay-ui.test.mjs`, `browser.test.mjs`) and record all actual results.
- [ ] **Step 4:** Update `docs/wiki/engine/gameplay-and-ui.md` to reflect the extended `#[falx(...)]` component annotations, `// @property` + `// @ui {...}` behavior metadata, and frontend `PropertyWidgetRegistry` / `CustomizationRegistry` architecture.
- [ ] **Step 5:** Git checkpoint via `git-workflow` for verification tests & wiki sync, then execute `git-workflow` `finalize` (`complete`).
