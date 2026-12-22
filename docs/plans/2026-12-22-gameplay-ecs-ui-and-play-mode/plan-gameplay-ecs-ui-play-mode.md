# New ECS, Bevy-Style ECS-UI, Rhai Gameplay, and Editor Play Mode Implementation Plan

> **For agentic workers:** REQUIRED SKILL: Use implement to execute this plan task-by-task. Respect the handed-off git_state: inherit prepared, otherwise prepare; use git-workflow for checkpoint/finalize. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Deliver an end-to-end vertical slice combining a vendored minimal `bevy_ecs` runtime (preserving legacy ECS in `ecs_deprecated`), a Bevy-style screen-space ECS-UI system covering all mainstream widgets rendered via RenderGraph `FeaturePoint::AfterOutput`, a UE-style centralized `GameMode` Rhai Gameplay runtime, unified 4-platform `boot.json` multi-map startup/switching, and in-place Editor Play Mode across Browser WebGPU and Windows Native editors.

**Scope Source:** `docs/scope/2026-12-22-gameplay-ecs-ui-and-play-mode.md`

**Architecture:** Vendor minimal `bevy_ecs` (`0.20.1`) and its internal support crates under `engine/runtime/ecs/` while archiving the legacy `SparseSet` ECS to `engine/runtime/ecs_deprecated/`. Unify 3D scene entities, ECS-UI nodes (`taffy` layout + `cosmic-text` shaping/glyph atlas + `UiStack` Z-order widget state machines + `FeaturePoint::AfterOutput` 2D WESL UI RenderGraph pass), and `GameMode` Rhai gameplay scripting inside one `bevy_ecs::World` fed by a cross-platform `InputState` resource and unified `boot.json` multi-map streaming across Web, DX12, PC Vulkan, Android, and dual editors.

**Tech Stack:** Rust (Edition 2024, `bevy_ecs 0.20.1`, `taffy 0.17.0`, `cosmic-text 0.19.0`, `rhai 1.27.0`, `wgpu 30.0.1`), WESL/WGSL/DXIL/SPIR-V offline shader pipeline, React 19 + TypeScript + Zustand Editor UI, WebView2 Windows Native Editor, Playwright E2E tests.

**Verification:** `cargo test --workspace --locked`, `cargo fmt --all -- --check`, `cargo clippy --workspace --all-targets --locked -- -D warnings`, `cargo clippy --target wasm32-unknown-unknown -p falx-web -p falx-editor --locked -- -D warnings`, `npm run editor:typecheck`, `cargo run -- build`, `npm run test:host`, `npm run test:browser`, `npm run test:vulkan`, `npm run test:android`, and `node --test engine/tools/gameplay-ui.test.mjs`.

---

### Task 1: Archive Legacy ECS to `ecs_deprecated`, Vendor Minimal `bevy_ecs` under `engine/runtime/ecs/`, and Migrate Core `World` & 2-Bucket Sync

**Files:**
- Create: `engine/runtime/ecs_deprecated/ecs.rs`
- Create: `engine/runtime/ecs/bevy_ecs/` (plus sibling internal crates `bevy_ecs_macros`, `bevy_ptr`, `bevy_platform`, `bevy_utils`, `bevy_tasks`, `bevy_macro_utils` vendored at `0.20.1` with local relative `path` dependencies and stripped of `tests/`/`benches/`)
- Modify: `Cargo.toml`
- Modify: `engine/runtime/Cargo.toml`
- Modify: `engine/runtime/lib.rs`
- Modify: `engine/runtime/ecs/ecs.rs`
- Modify: `engine/runtime/scene/scene.rs`
- Modify: `engine/runtime/scene/hierarchy.rs`
- Modify: `engine/runtime/scene/animation.rs`
- Modify: `engine/runtime/render/sync.rs`
- Modify: `engine/runtime/application/application.rs`
- Test/Verify: `cargo test --workspace --locked && cargo clippy --workspace --all-targets --locked -- -D warnings && cargo clippy --target wasm32-unknown-unknown -p falx-web -p falx-editor --locked -- -D warnings`

**Acceptance:** Legacy `SparseSet` ECS survives intact in `engine/runtime/ecs_deprecated/ecs.rs` with its unit tests passing; vendored minimal `bevy_ecs` (without `bevy_reflect`, `backtrace`, or `trace`) compiles cleanly on host and `wasm32-unknown-unknown`; `World`, hierarchy propagation, animation stepping, `world_instance_id` isolation, and 2-bucket `SceneDelta` incremental sync pass all existing runtime and workspace tests with zero clippy warnings.

- [x] **Step 1:** Run baseline `cargo test -p falx-runtime --locked` to record the pre-migration green baseline for ECS, hierarchy, animation, and 2-bucket sync tests (behavior-preserving refactor: verify baseline first).
- [x] **Step 2:** Move `engine/runtime/ecs/ecs.rs` to `engine/runtime/ecs_deprecated/ecs.rs`, expose `#[allow(dead_code)] pub mod ecs_deprecated;` in `engine/runtime/lib.rs`, and download/unpack `bevy_ecs 0.20.1` plus its required internal Bevy sub-crates (`bevy_ecs_macros`, `bevy_ptr`, `bevy_platform`, `bevy_utils`, `bevy_tasks`, `bevy_macro_utils`) into `engine/runtime/ecs/`, rewriting internal Bevy inter-crate dependencies to relative `path` deps, excluding them in root `Cargo.toml`, and wiring `bevy_ecs` (`default-features = false, features = ["std"]`) in `engine/runtime/Cargo.toml`.
- [x] **Step 3:** Write `engine/runtime/ecs/ecs.rs` re-exporting core `bevy_ecs` items (`World`, `Entity`, `Component`, `Resource`, `Bundle`, `Query`, `Commands`, `Schedule`, `IntoScheduleConfigs`, `Changed`, `RemovedComponents`, `Message`, `Messages`, `MessageReader`, `MessageWriter`, `ChildOf`, `Children`, etc.) and `WorldInstanceId`, then migrate `scene.rs`, `hierarchy.rs`, `animation.rs`, `render/sync.rs`, and `application.rs` to `bevy_ecs::World` while preserving exact 2-bucket `SceneDelta` semantics and `world_instance_id`-scoped `view_key`/`object_key`.
- [x] **Step 4:** Run `cargo test --workspace --locked`, `cargo clippy --workspace --all-targets --locked -- -D warnings`, and `cargo clippy --target wasm32-unknown-unknown -p falx-web -p falx-editor --locked -- -D warnings`; confirm every existing ECS/scene/sync test and `ecs_deprecated` test passes with zero warnings.
- [x] **Step 5:** Git checkpoint via `git-workflow` for Task 1 files only; record commit hash and subject.

---

### Task 2: Cross-Platform Input Foundation and Asset Pipeline Extensions (`UiLayout`, `Script`, `Font`, `boot.json`, Multi-Map Closure)

**Files:**
- Create: `engine/runtime/input/input.rs`
- Modify: `engine/runtime/lib.rs`
- Modify: `engine/runtime/fileloader/uid.rs`
- Modify: `engine/runtime/fileloader/cooked.rs`
- Modify: `engine/runtime/scene/assets.rs`
- Modify: `engine/tools/resource-build/project.rs`
- Modify: `engine/tools/resource-build/meta.rs`
- Modify: `engine/tools/resource-build/registry.rs`
- Modify: `engine/tools/resource-build/cook.rs`
- Test/Verify: `cargo test -p falx-runtime -p falx-build --locked`

**Acceptance:** `InputState` tracks keyboard, pointer, wheel, touch, text characters, and UI capture flags cleanly per frame; `PackagePath` accepts `/scripts/...`; `ResourceKind` supports `UiLayout = 8`, `Script = 9`, `Font = 10`; `.ui.toml`, `scripts/**/*.rhai` (`.meta`), and `assets/**/*.{ttf,otf}` (`.meta`) scan, cook (`FLXUIL01` / `FLXSCR01` / `FLXFNT01`), decode, and resolve dependencies; `SceneAsset` v7 persists optional `[gameplay]` (`game_mode`, `initial_ui`) while decoding legacy v1..v6 scenes unchanged; `ProjectManifest` supports optional `editor_startup_scene`, `default_game_mode`, `default_ui`, and `default_font`; `BootManifest` serializes/deserializes unified `boot.json`.

- [x] **Step 1:** Write RED unit tests in `engine/runtime/input/input.rs`, `engine/runtime/fileloader/uid.rs`, `engine/runtime/fileloader/cooked.rs`, and `engine/tools/resource-build/` covering `InputState` edge transitions, `/scripts/` `PackagePath`, `FLXUIL01`/`FLXSCR01`/`FLXFNT01` roundtrips, `SceneAsset` v6 compatibility + v7 gameplay metadata, `BootManifest` JSON roundtrip, and workspace scanning/cooking of `.ui.toml`, `.rhai`, and `.ttf/.otf`; run `cargo test -p falx-runtime -p falx-build` and confirm expected failures before implementation.
- [x] **Step 2:** Implement `engine/runtime/input/input.rs`, extend `uid.rs`, `cooked.rs`, and `scene/assets.rs` with typed cooked assets, `AssetStore` handles, and `BootManifest`.
- [x] **Step 3:** Implement `UiLayoutToml`, `ProjectManifest` extensions, `SceneToml.gameplay`, `MetaKind::{Script, Font}`, `scripts/` scanning, and `DiskCooker` handling (including multi-scene dependency closure helper) in `engine/tools/resource-build/`.
- [x] **Step 4:** Run `cargo test -p falx-runtime -p falx-build --locked` and `cargo clippy -p falx-runtime -p falx-build --all-targets --locked -- -D warnings`; verify all new and existing tests pass cleanly.
- [x] **Step 5:** Git checkpoint via `git-workflow` for Task 2 files only; record commit hash and subject.

---

### Task 3: Bevy-Style ECS-UI Core — Mainstream Components, `.ui.toml` Loader, `taffy` Layout, and `cosmic-text` Multilingual Glyph Atlas

**Files:**
- Create: `engine/runtime/ui/ui.rs`
- Create: `engine/runtime/ui/components.rs`
- Create: `engine/runtime/ui/loader.rs`
- Create: `engine/runtime/ui/layout.rs`
- Create: `engine/runtime/ui/glyph_atlas.rs`
- Create: `engine/runtime/ui/fallback_font.ttf` (compact OFL/Apache/MIT embedded fallback font)
- Modify: `engine/runtime/Cargo.toml`
- Modify: `engine/runtime/lib.rs`
- Test/Verify: `cargo test -p falx-runtime ui:: --locked && cargo clippy --target wasm32-unknown-unknown -p falx-runtime --features wgpu-backend --locked -- -D warnings`

**Acceptance:** `.ui.toml` cooked assets instantiate directly as hierarchical entities inside `bevy_ecs::World` and cleanly despawn on unmount; `UiSurface` synchronizes `Changed` and `Removed` UI nodes incrementally into `taffy::TaffyTree` supporting Flexbox, Grid, Absolute positioning, and `Overflow` scissor bounds; `cosmic-text` (with explicit font byte loading and embedded fallback font, zero OS font scanning) shapes/wraps multilingual text and packs rasterized glyphs into an incremental GPU-uploadable `GlyphAtlas`.

- [x] **Step 1:** Add `taffy = "0.17.0"` (`default-features = false, features = ["std", "taffy_tree", "flexbox", "grid", "block_layout", "content_size"]`) and `cosmic-text = "0.19.0"` (`default-features = false, features = ["std", "swash", "wasm-web"]`) to `engine/runtime/Cargo.toml` and write RED unit tests in `engine/runtime/ui/` verifying Flexbox/Grid/Absolute computed rects, `Overflow::Clip` scissor propagation, `.ui.toml` mount/unmount entity lifecycle, and multilingual text wrapping + glyph atlas packing; confirm failure prior to implementation.
- [x] **Step 2:** Implement `components.rs` defining all spec-mandated components (`UiId`, `UiRoot`, `UiNode`, `UiZIndex`, `UiGlobalZIndex`, `UiBackgroundColor`, `UiBorder`, `UiBorderRadius`, `UiOutline`, `UiImage` with Stretch/Sliced 9-slice, `UiText`, `UiInteraction`, `UiComputedNode`, `UiButton`, `UiProgressBar`, `UiSlider`, `UiCheckbox`, `UiToggle`, `UiRadioGroup`, `UiRadioButton`, `UiScrollView`, `UiScrollPosition`, `UiTextInput`, `UiDropdown`, `UiModal`).
- [x] **Step 3:** Implement `loader.rs` (`.ui.toml` `UiLayoutAsset` → `bevy_ecs::World` hierarchy & `UiIdIndex`), `glyph_atlas.rs` (`cosmic-text` `FontSystem::new_with_fonts` + `SwashCache` + shelf-packed RGBA8/R8 glyph atlas with incremental `GlyphAtlasUpload` delta chunks), and `layout.rs` (`UiSurface` + incremental `taffy::TaffyTree` sync, text measure callback, and `UiComputedNode` + clip rect propagation).
- [x] **Step 4:** Run `cargo test -p falx-runtime ui:: --locked` and `cargo clippy --target wasm32-unknown-unknown -p falx-runtime --features wgpu-backend --locked -- -D warnings`; confirm all layout, text, glyph atlas, and wasm32 build checks pass.
- [x] **Step 5:** Git checkpoint via `git-workflow` for Task 3 files only; record commit hash and subject.

---

### Task 4: ECS-UI Interactive Widget State Machines, Z-Order Hit-Testing, and Input Consumption

**Files:**
- Create: `engine/runtime/ui/stack.rs`
- Create: `engine/runtime/ui/interaction.rs`
- Modify: `engine/runtime/ui/ui.rs`
- Test/Verify: `cargo test -p falx-runtime ui:: --locked`

**Acceptance:** `UiStack` orders all visible UI entities by `UiGlobalZIndex`, `UiZIndex`, and tree pre-order; reverse top-to-bottom hit-testing honors scissor clip bounds and `UiModal` input blocking; every mainstream widget (`Button`, `ProgressBar`, `Slider`, `Checkbox`, `Toggle`, `RadioGroup`/`RadioButton`, `ScrollView`, `TextInput`, `Dropdown`, `Modal`) transitions state, emits typed `UiEvent`s, and sets `InputState.pointer_captured_by_ui` / `keyboard_captured_by_ui` so UI consumes input before Gameplay.

- [x] **Step 1:** Write RED unit tests in `engine/runtime/ui/interaction.rs` driving synthetic `InputEvent` sequences against every mainstream widget (`Button` hover/press/click/disabled, `ProgressBar` fill ratio, `Slider` track click + continuous drag + step clamping, `Checkbox`/`Toggle` flip, `RadioGroup` exclusivity, `ScrollView` wheel + scrollbar thumb drag + out-of-clip hit rejection, `TextInput` focus/caret/selection/char/backspace/delete/enter/blur + keyboard capture, `Dropdown` open/select/outside-click close, `Modal` scrim blocking + Esc/backdrop close) and verifying `pointer_captured_by_ui` / `keyboard_captured_by_ui`; run tests and confirm failures before implementation.
- [x] **Step 2:** Implement `stack.rs` (`UiStack` extraction with modal barrier detection and Z-order sorting) and `interaction.rs` (focus resource `UiFocus`, reverse hit-testing, all widget state machines, `UiEvent` emission, and `InputState` capture updates).
- [x] **Step 3:** Run `cargo test -p falx-runtime ui:: --locked` and `cargo clippy -p falx-runtime --all-targets --locked -- -D warnings`; confirm all widget state machine and input-capture tests pass.
- [x] **Step 4:** Git checkpoint via `git-workflow` for Task 4 files only; record commit hash and subject.

---

### Task 5: Cross-Platform 2D UI RenderGraph Pass (`FeaturePoint::AfterOutput`) and Offline-Compiled UI Shader

**Files:**
- Create: `engine/runtime/ui/extract.rs`
- Create: `engine/assets/shaders/ui.wesl`
- Create: `engine/assets/shaders/ui.shader.toml`
- Create: `engine/runtime/render/features/ui.rs`
- Modify: `engine/runtime/ui/ui.rs`
- Modify: `engine/runtime/fileloader/uid.rs`
- Modify: `engine/runtime/render/frame.rs`
- Modify: `engine/runtime/render/render.rs`
- Modify: `engine/runtime/render/features/features.rs`
- Modify: `engine/runtime/render/features/pso.rs`
- Modify: `engine/runtime/render/pipeline/pipeline.rs`
- Modify: `engine/runtime/render/pipeline/main_pbr.rs`
- Modify: `engine/tools/shader-build/assets.rs`
- Modify: `engine/tools/cli/project_assets.rs`
- Test/Verify: `cargo test -p falx-runtime -p falx-shader-build --locked && cargo clippy --workspace --all-targets --locked -- -D warnings`

**Acceptance:** Visible ECS-UI nodes flatten into thread-safe `UiDrawList` batches supporting rounded rects, borders, outlines, 9-slice/stretched textures, glyph quads, and hardware scissor rects; built-in `ui.wesl` compiles cleanly into WGSL, SM6 DXIL, and SPIR-V in `shaders.fshader`; `UiRenderFeature` executes inside RenderGraph at `FeaturePoint::AfterOutput` (after ToneMap/PostProcess, before present) and renders crisp UI pixels over 3D output without altering 3D passes when no UI is mounted.

- [x] **Step 1:** Write RED tests verifying `UiDrawList` extraction (Z-order, 9-slice 9-quad expansion, scissor rect propagation, glyph atlas upload chunks) and `ui.wesl` WGSL/SPIR-V/DXIL compilation via `falx-shader-build`; run tests and confirm failure before implementation.
- [x] **Step 2:** Implement `engine/runtime/ui/extract.rs` (`UiDrawList`, `UiQuadCmd`, `UiPass` carrying `Arc<UiDrawList>`) and author `engine/assets/shaders/ui.wesl` + `engine/assets/shaders/ui.shader.toml` (SDF rounded rect + border + texture/glyph alpha blending) wired into `builtin_uids::ui_shader()`, `falx-shader-build`, and `project_assets.rs`.
- [x] **Step 3:** Implement `engine/runtime/render/features/ui.rs` (`UiRenderFeature` + `UiRenderCache` for GPU glyph atlas texture upload and dynamic quad buffers) and attach it at `FeaturePoint::AfterOutput` in `MainPbrPipeline` / `PbrRenderer` consuming `Frame.ui_passes`.
- [x] **Step 4:** Run `cargo test -p falx-runtime -p falx-shader-build --locked`, `cargo clippy --workspace --all-targets --locked -- -D warnings`, and `cargo clippy --target wasm32-unknown-unknown -p falx-web -p falx-editor --locked -- -D warnings`; confirm all UI extraction, shader compilation, and RenderGraph tests pass.
- [x] **Step 5:** Git checkpoint via `git-workflow` for Task 5 files only; record commit hash and subject.

---

### Task 6: Rhai `GameMode` Gameplay Runtime, `GameInstance`, and Unified Play Frame Loop

**Files:**
- Create: `engine/runtime/gameplay/gameplay.rs`
- Create: `engine/runtime/gameplay/components.rs`
- Create: `engine/runtime/gameplay/session.rs`
- Create: `engine/runtime/gameplay/rhai_host.rs`
- Modify: `engine/runtime/Cargo.toml`
- Modify: `engine/runtime/lib.rs`
- Modify: `engine/runtime/scene/scene.rs`
- Modify: `engine/runtime/application/application.rs`
- Test/Verify: `cargo test -p falx-runtime gameplay:: --locked && cargo clippy --target wasm32-unknown-unknown -p falx-runtime --features wgpu-backend --locked -- -D warnings`

**Acceptance:** `PlaySession` executes `GameMode` Rhai scripts (`on_start`, `on_ui_event`, `on_update`, `on_stop`) with per-frame `max_operations` sandboxing and Rust `GameplayHost` trait extensibility; scripts control 3D entity transforms, visibility, camera, lights, animations, `GameplayTags`/`GameplayProps`, all mainstream ECS-UI widgets, `GameInstance` cross-map state, and deferred `game.load_scene` map switches; syntax errors, runtime exceptions, and infinite loops are caught, logged with diagnostics, and halt simulation safely without panicking or mutating edit worlds.

- [x] **Step 1:** Add `rhai = "1.27.0"` (`default-features = false, features = ["std", "sync"]`, plus `wasm-bindgen` on `wasm32`) to `engine/runtime/Cargo.toml` and write RED integration tests in `engine/runtime/gameplay/` covering lifecycle hooks, 3D entity/camera/light/animator/tag/prop mutations, bidirectional UI widget read/write & event handling, `GameInstance` survival across `load_scene`, and error/infinite-loop sandbox containment; run tests and confirm failures before implementation.
- [x] **Step 2:** Implement `components.rs` (`GameplayTags`, `GameplayProps`, `GameplayValue`), `session.rs` (`GameInstance`, `GameplayHost` trait, `PlaySession`, deferred command queue), and `rhai_host.rs` (`RhaiGameplayHost` exposing `world / ui / input / game` APIs directly onto `bevy_ecs::World`).
- [x] **Step 3:** Wire `PlaySession` and the 5-stage play tick order (`Input → UI HitTest/Widgets → GameMode → Deferred Commands/Map Switch → Animation/Transform → UI Incremental Layout/Extract → 3D Sync + UiDrawList`) into `Application::game(dt)` while ensuring Edit worlds remain passive (no Gameplay execution).
- [x] **Step 4:** Run `cargo test -p falx-runtime --locked` and `cargo clippy --target wasm32-unknown-unknown -p falx-runtime --features wgpu-backend --locked -- -D warnings`; confirm all gameplay, sandbox, map-switch, and regression tests pass.
- [x] **Step 5:** Git checkpoint via `git-workflow` for Task 6 files only; record commit hash and subject.

---

### Task 7: Unified 4-Platform Export `boot.json`, Multi-Map Packing, and Launcher Integration (Web / DX12 / PC Vulkan / Android)

**Files:**
- Modify: `engine/tools/cli/project_assets.rs`
- Modify: `engine/tools/cli/export.rs`
- Modify: `engine/tools/cli/android_build.rs`
- Modify: `engine/runtime/application/browser.rs`
- Modify: `engine/launchers/web/host/engine.js`
- Modify: `engine/launchers/web/host/index.html`
- Modify: `engine/launchers/native/native_launcher.rs`
- Modify: `engine/launchers/android/android_launcher.rs`
- Test/Verify: `cargo test --workspace --locked && cargo clippy --workspace --all-targets --locked -- -D warnings && cargo clippy --target wasm32-unknown-unknown -p falx-web -p falx-editor --locked -- -D warnings`

**Acceptance:** Exporting to Web, DX12, PC Vulkan, and Android packs all project scenes plus scripts, UI layouts, fonts, and transitive dependencies into `.fpak` v3 and emits unified `boot.json` alongside legacy `paks.json`; all 4 launchers boot `entry_scene` in Play mode (falling back cleanly if an older bundle lacks `boot.json`), forward native/browser/Android input into `InputState`, and handle runtime `load_scene` map transitions cleanly.

- [ ] **Step 1:** Write RED tests in `engine/tools/cli/` verifying multi-scene + script + `.ui.toml` + font closure packing and unified `boot.json` generation (with `entry_scene`, `default_game_mode`, `default_ui`, `default_font`, `scenes`, and `paks`) across Web/Native/Android export metadata while preserving `paks.json`; confirm failures before implementation.
- [ ] **Step 2:** Update `project_assets.rs`, `export.rs`, and `android_build.rs` to cook/pack the full project scene/gameplay/UI closure and emit unified `boot.json` (while retaining `paks.json` / `assets/paks.json`).
- [ ] **Step 3:** Update `browser.rs`, `engine/launchers/web/host/engine.js`, `native_launcher.rs`, and `android_launcher.rs` to read `boot.json`, start `PlaySession` on `entry_scene`, support runtime `load_scene` streaming/switching, and forward keyboard, pointer, wheel, touch, and Unicode character input into `InputState`.
- [ ] **Step 4:** Run `cargo test --workspace --locked`, `cargo clippy --workspace --all-targets --locked -- -D warnings`, and `cargo clippy --target wasm32-unknown-unknown -p falx-web -p falx-editor --locked -- -D warnings`; confirm all tests and cross-target lints pass.
- [ ] **Step 5:** Git checkpoint via `git-workflow` for Task 7 files only; record commit hash and subject.

---

### Task 8: Editor Play Mode (PIE) Across Browser WebGPU Editor and Windows Native Editor

**Files:**
- Modify: `engine/editor/lib.rs`
- Modify: `engine/editor/project/project.rs`
- Modify: `engine/editor/asset_ops.rs`
- Modify: `engine/editor/web/editor_web.rs`
- Modify: `engine/editor/service/editor_service.rs`
- Modify: `engine/tools/cli/project_server.rs`
- Modify: `engine/launchers/editor-win/commands.rs`
- Modify: `engine/launchers/editor-win/session.rs`
- Modify: `engine/editor/ui/src/core/types.ts`
- Modify: `engine/editor/ui/src/core/engineBridge.ts`
- Modify: `engine/editor/ui/src/core/wasmBridge.ts`
- Modify: `engine/editor/ui/src/core/nativeEngine.ts`
- Modify: `engine/editor/ui/src/core/mockBridge.ts`
- Modify: `engine/editor/ui/src/core/editorStore.ts`
- Modify: `engine/editor/ui/src/panels/SceneToolbar.tsx`
- Modify: `engine/editor/ui/src/panels/ViewportStage.tsx`
- Modify: `engine/editor/ui/src/panels/ViewportOverlay.tsx`
- Modify: `engine/editor/ui/src/panels/HierarchyPanel.tsx`
- Modify: `engine/editor/ui/src/panels/InspectorPanel.tsx`
- Modify: `engine/editor/ui/src/panels/ContentBrowserPanel.tsx`
- Test/Verify: `cargo test -p falx-editor -p falx-cli --locked && cargo check -p falx-editor-win --locked && npm run editor:typecheck && cargo run -- build`

**Acceptance:** Opening a project in Editor loads `editor_startup_scene` (defaulting to `entry_scene`) into `WORLD_MAIN`; clicking `Play` hot-cooks the active scene, scripts, UI layouts, and fonts into an isolated `WORLD_PLAY` (hiding gizmos/grid, suspending editor navigation, routing viewport input to `InputState`, locking Hierarchy and Inspector read-only); `Pause/Resume` freezes/resumes `WORLD_PLAY`; `Stop`, `Shift+Esc`, or uncaptured `Esc` destroys `WORLD_PLAY` and restores `WORLD_MAIN` edit data, undo stack, and camera view losslessly across both Browser WebGPU and Windows Native editors; script errors surface in `ConsolePanel` cleanly.

- [ ] **Step 1:** Write RED Rust unit tests in `engine/editor/` verifying `editor_startup_scene` selection, `WORLD_PLAY` isolation (mutations during Play never touch `WORLD_MAIN` or undo history), `Pause/Stop` restoration, and scene `[gameplay]` editing; run `cargo test -p falx-editor` and confirm failures before implementation.
- [ ] **Step 2:** Implement `WORLD_PLAY` lifecycle (`editor_play_start`, `editor_play_pause`, `editor_play_stop`, `editor_play_state`, `editor_push_input`, `editor_set_scene_gameplay`), hot-cooking of active scene + `scripts/` + `.ui.toml` + fonts, and `project_server.rs` bootstrap inclusion of text `.ui.toml` / `.rhai` / `.meta` files, plus Windows Native Editor command forwarding in `engine/launchers/editor-win/`.
- [ ] **Step 3:** Update React Editor UI (`engineBridge.ts`, `wasmBridge.ts`, `nativeEngine.ts`, `mockBridge.ts`, `editorStore.ts`, `SceneToolbar.tsx`, `ViewportStage.tsx`, `ViewportOverlay.tsx`, `HierarchyPanel.tsx`, `InspectorPanel.tsx`, `ContentBrowserPanel.tsx`) with Play/Pause/Stop controls, play-mode input capture & `Shift+Esc`/`Esc` exit handling, gizmo/navigation suspension, read-only lock banner, gameplay script/UI bindings in Inspector, and runtime error forwarding to `ConsolePanel`.
- [ ] **Step 4:** Run `cargo test -p falx-editor -p falx-cli --locked`, `cargo check -p falx-editor-win --locked`, `npm run editor:typecheck`, and `cargo run -- build`; verify all build and test checks pass with zero errors.
- [ ] **Step 5:** Git checkpoint via `git-workflow` for Task 8 files only; record commit hash and subject.

---

### Task 9: Multi-Map Showcase Project (`examples/gameplay-ui-demo`) and Full Cross-Platform E2E & Regression Verification

**Files:**
- Create: `examples/gameplay-ui-demo/project.toml`
- Create: `examples/gameplay-ui-demo/settings/render.toml`
- Create: `examples/gameplay-ui-demo/assets/scenes/title.scene.toml`
- Create: `examples/gameplay-ui-demo/assets/scenes/arena.scene.toml`
- Create: `examples/gameplay-ui-demo/assets/ui/title.ui.toml`
- Create: `examples/gameplay-ui-demo/assets/ui/arena_hud.ui.toml`
- Create: `examples/gameplay-ui-demo/assets/materials/floor.material.toml`
- Create: `examples/gameplay-ui-demo/assets/materials/beacon.material.toml`
- Create: `examples/gameplay-ui-demo/assets/textures/panel_9slice.png` (and `.meta`)
- Create: `examples/gameplay-ui-demo/scripts/title_mode.rhai` (and `.meta`)
- Create: `examples/gameplay-ui-demo/scripts/arena_mode.rhai` (and `.meta`)
- Create: `engine/tools/gameplay-ui.test.mjs`
- Test/Verify: `cargo test --workspace --locked && cargo fmt --all -- --check && cargo clippy --workspace --all-targets --locked -- -D warnings && cargo clippy --target wasm32-unknown-unknown -p falx-web -p falx-editor --locked -- -D warnings && npm run editor:typecheck && cargo run -- build && npm run test:host && npm run test:browser && node --test engine/tools/gameplay-ui.test.mjs && npm run test:vulkan && npm run test:android`

**Acceptance:** `examples/gameplay-ui-demo` boots `title.scene.toml` on export, exercises every mainstream ECS-UI widget (`Button`, `ProgressBar`, `Slider`, `Checkbox`, `Toggle`, `RadioGroup`, `ScrollView`, `TextInput`, `Dropdown`, `Modal`, Nine-Slice `ImageNode`, wrapped multilingual `Text`), transitions to `arena.scene.toml` preserving `GameInstance` state, proves UI-before-Gameplay input capture, verifies lossless PIE Play/Pause/Stop/Esc and script error recovery in Editor, renders UI cleanly on WebGPU / DX12 / PC Vulkan / Android builds, and leaves all legacy regression tests (`small-scene`, `pbr`, host, browser, vulkan, android) green.

- [ ] **Step 1:** Author `examples/gameplay-ui-demo/` with two scenes (`title` and `arena`), two Rhai `GameMode` scripts, two `.ui.toml` layouts exercising every mainstream UI component and 9-slice image, and verify `cargo run -- cook --directory examples/gameplay-ui-demo --platform web` succeeds cleanly.
- [ ] **Step 2:** Write `engine/tools/gameplay-ui.test.mjs` covering Editor PIE (Play/Pause/Stop/Esc, lossless restore, hot script edit, error/infinite-loop recovery), interactive Playwright verification of every mainstream UI widget and UI input capture, multi-map transition with `GameInstance` persistence, and standalone Web export launch from `entry_scene`.
- [ ] **Step 3:** Run the full verification matrix (`cargo test --workspace --locked`, `cargo fmt --all -- --check`, host & `wasm32` `cargo clippy -- -D warnings`, `npm run editor:typecheck`, `cargo run -- build`, `npm run test:host`, `npm run test:browser`, `node --test engine/tools/gameplay-ui.test.mjs`, `npm run test:vulkan`, `npm run test:android`, plus native `--verify-offscreen` on `examples/gameplay-ui-demo`) and fix any reported issues until all pass cleanly.
- [ ] **Step 4:** Git checkpoint via `git-workflow` for Task 9 files only; record commit hash and subject.

---

### Task 10: Project Wiki Sync and Git Workflow Finalize

**Files:**
- Create: `docs/wiki/engine/gameplay-and-ui.md`
- Modify: `docs/wiki/engine/architecture.md`
- Modify: `docs/wiki/engine/roadmap.md`
- Modify: `docs/wiki/engine/engine.md`
- Test/Verify: `git status -sb` and link/content accuracy check across updated wiki pages

**Acceptance:** `docs/wiki/engine/gameplay-and-ui.md` documents the verified new `runtime/ecs` (`bevy_ecs`) layout, `ecs_deprecated` retention, Bevy-style ECS-UI pipeline & mainstream widget set, Rhai `GameMode` Gameplay runtime, cross-platform input & `boot.json` multi-map flow, and dual-editor PIE; `architecture.md`, `roadmap.md`, and `engine.md` link cleanly with accurate summaries; `git-workflow` `finalize` completes commit, rebase/push, and merge/cleanup per `docs/user/git-preferences.md`.

- [ ] **Step 1:** Read `wiki` skill instructions, create `docs/wiki/engine/gameplay-and-ui.md`, and update `docs/wiki/engine/architecture.md`, `docs/wiki/engine/roadmap.md`, and `docs/wiki/engine/engine.md` matching verified implementation facts (documentation-only task: verify links and factual accuracy against code).
- [ ] **Step 2:** Run `git-workflow` `checkpoint` for Task 10 wiki files only; record commit hash and subject.
- [ ] **Step 3:** Run `git-workflow` `finalize` with true verification outcome (`complete`), verify remote branch/SHA and `main` merge/cleanup disposition per `docs/user/git-preferences.md`, and report complete summary.
