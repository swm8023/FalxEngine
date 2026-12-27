# Window, Display, Frame Pacing, UI Input Routing & Gameplay Toolchain Implementation Plan

> **For agentic workers:** REQUIRED SKILL: Use implement to execute this plan task-by-task. Respect the handed-off git_state: inherit prepared, otherwise prepare; use git-workflow for checkpoint/finalize. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Deliver cross-platform window/display/DPI/cursor/frame-pacing management, multi-pointer ECS-UI hit-testing/bubbling/focus routing with host input parity, and multi-file gameplay mirroring with symmetric Web Play WASM builtin exports.

**Scope Source:** `docs/scope/2026-12-27-window-display-ui-input-and-gameplay-toolchain.md`

**Architecture:** `falx-runtime` owns platform-agnostic `WindowConfig`/`WindowState`/`WindowCommand`, RHI `gpu::PresentMode` swapchain reconfiguration, multi-pointer `InputState` (`PointerId` + rich `TouchPoint`), and `falx.hit_test` / multi-pointer `UiFocus` / ancestor bubbling. All four hosts (`native`, `web`, `android`, `editor-win` + Web Editor PIE) translate native OS/DOM events into normalized logical coordinates and consume `WindowCommand` with PIE isolation. `falx-build` and `falx-cli` auto-detect behavior entrypoints, mirror all `gameplay/` sources/data into the build hash, and force-export identical `libm`/`compiler_builtins` sets across `falx-editor` and `falx-web`.

**Tech Stack:** Rust 2024 (`falx-runtime`, `falx-build`, `falx-cli`, `falx-editor`, `falx-native`, `falx-android`, `falx-web`, `falx-editor-win`), `wgpu 30`, `windows-sys`, `android-activity`, TypeScript / React 19 / Vite, WebGPU / WebView2, Node.js test runner (`--release --locked`, reusing root `target/`).

**Verification:** `CARGO_TARGET_DIR=E:\_Code\FalxEngine-KS\target cargo test --workspace --release --locked`, dual-target `cargo clippy --release --locked -- -D warnings`, `npm run editor:typecheck`, `npm run test:host`, `npm run test:browser`, `node --test engine/tools/gameplay-ui.test.mjs`, DX12/PC Vulkan offscreen & native window verification, `falx-cli export --platform android`, and `wiki-tool.mjs validate docs/wiki`.

---

### Task 1: Runtime Window Config/State/Commands, RHI `PresentMode`, and `settings/window.toml` Export

**Files:**
- Create: `engine/runtime/window/window.rs`
- Modify: `engine/runtime/lib.rs`
- Modify: `engine/runtime/rhi/api/gpu.rs`
- Modify: `engine/runtime/rhi/wgpu/wgpu_device.rs`
- Modify: `engine/runtime/rhi/wgpu/gpu_device.rs`
- Modify: `engine/runtime/fileloader/ui_asset.rs`
- Modify: `engine/runtime/fileloader/cooked.rs`
- Modify: `engine/runtime/application/application.rs`
- Modify: `engine/runtime/gameplay/session.rs`
- Modify: `engine/runtime/gameplay/api.rs`
- Modify: `engine/tools/resource-build/project.rs`
- Modify: `engine/tools/cli/project_assets.rs`
- Modify: `engine/tools/cli/project_server.rs`
- Test/Verify: `engine/runtime/window/window.rs`, `engine/tools/resource-build/tests/ecs_document.rs`

**Acceptance:** `settings/window.toml` parses, validates, prunes defaults via compact TOML 1.0, and exports into `BootManifest.window` with zero breakage to existing manifests; `gpu::Surface` exposes `supported_present_modes` and runtime `set_present_mode` with deterministic `Immediate -> Mailbox -> VSync(Fifo)` fallback; `WindowState` ECS resource and `GameplayContext` window/cursor/exit commands round-trip through `Application::take_window_commands()`.

- [x] **Step 1:** Write failing unit tests in `engine/runtime/window/window.rs` and `engine/tools/resource-build/tests/ecs_document.rs` covering `WindowConfig` validation (rejecting zero sizes or `min > initial`), compact TOML default pruning, `BootManifest` backward-compatible JSON round-trip without/with `window`, `PresentMode` deterministic fallback order, and `GameplayContext` enqueuing `WindowCommand`s drained by `Application::take_window_commands()`.
- [x] **Step 2:** Run `cargo test --release --locked -p falx-runtime -p falx-build window` to confirm RED failure before implementation.
- [x] **Step 3:** Implement `engine/runtime/window/window.rs` (`WindowMode`, `PresentMode`, `SafeAreaInsets`, `WindowConfig`, `WindowState`, `WindowCommand`, fallback resolver), wire `pub mod window;` in `engine/runtime/lib.rs`, extend `gpu::PresentMode` and `gpu::Surface` (`supported_present_modes`, `present_mode`, `set_present_mode`) in `gpu.rs`, `wgpu_device.rs`, and `gpu_device.rs`, add optional `window: Option<WindowConfig>` to `BootManifest` in `ui_asset.rs`, integrate `WindowState` + `pending_window_commands` into `Application`, `PlaySession`, and `GameplayContext`, and wire `settings/window.toml` loading/export in `project.rs`, `project_assets.rs`, and `project_server.rs`.
- [x] **Step 4:** Run `cargo test --release --locked -p falx-runtime -p falx-build -p falx-cli` and verify all new window/present-mode/manifest tests pass with zero regressions.
- [x] **Step 5:** Git checkpoint via `git-workflow`; record commit hash + subject.

---

### Task 2: Multi-Pointer Input Model, `falx.hit_test`, ECS-UI Multi-Pointer Routing, Bubbling, Focus Navigation & Bug Fixes

**Files:**
- Modify: `engine/runtime/input/input.rs`
- Modify: `engine/runtime/fileloader/ui_asset.rs`
- Modify: `engine/runtime/fileloader/cooked.rs`
- Modify: `engine/runtime/scene/components/core.rs`
- Modify: `engine/runtime/scene/components/components.rs`
- Modify: `engine/runtime/ui/components.rs`
- Modify: `engine/runtime/ui/loader.rs`
- Modify: `engine/runtime/ui/stack.rs`
- Modify: `engine/runtime/ui/interaction.rs`
- Modify: `engine/runtime/ui/ui.rs`
- Modify: `engine/runtime/application/application.rs`
- Modify: `engine/runtime/gameplay/session.rs`
- Modify: `engine/runtime/gameplay/api.rs`
- Test/Verify: `engine/runtime/input/input.rs`, `engine/runtime/ui/interaction.rs`, `engine/runtime/gameplay/gameplay.rs`

**Acceptance:** `falx.hit_test` (`Auto`/`Block`/`PassThrough`/`Ignore`) persists at v1 with default pruning and zero migration; `Auto` blocks on interactive widgets, `ScrollView`, open `Modal`, and opaque `UiBackgroundColor` while passing through decorative `UiImage`/`UiText`/`UiProgressBar`/borders; opaque non-interactive panels block clicks to underlying buttons; `PointerLeave` clears hover and capture; `UiEventQueue` drains every frame; wheel uses normalized line units; mouse and touch decouple with per-`PointerId` UI hit/press/slider/scroll capture and `TouchPoint.{prev_pos,delta,phase,captured_by_ui}`; cursor lock suppresses UI hover/hit; `PointerDown`/`PointerUp`/`HoverEnter`/`HoverExit`/`FocusGained`/`FocusLost`, ancestor bubbling + `ctx.stop_propagation()`, and `Tab`/`Shift+Tab` + `Enter`/`Space` focus navigation work end to end.

- [x] **Step 1:** Write failing unit tests in `input.rs`, `interaction.rs`, and `gameplay.rs` verifying: (a) decorative `UiImage` passes through while opaque `UiBackgroundColor` panel blocks buttons underneath and keeps modal card clicks from closing modals; (b) `HitTestMode::Block` / `PassThrough` / `Ignore` subtree pruning and compact TOML default pruning; (c) two simultaneous touches (one pressing a button/slider, one dragging free space) with per-touch `delta`/`phase`/`captured_by_ui` and zero mouse-button pollution; (d) `PointerLeave` hover reset, `UiEventQueue` frame drain, normalized wheel direction/step, cursor-lock hit suppression; (e) `Tab`/`Shift+Tab` + `Enter`/`Space` focus traversal (scoped inside open modal) and ancestor event bubbling stopped by `ctx.stop_propagation()`.
- [x] **Step 2:** Run `cargo test --release --locked -p falx-runtime ui:: input:: gameplay::` to confirm RED failure.
- [x] **Step 3:** Implement `PointerId`, `TouchPhase`, expanded `TouchPoint`, `InputEvent` additions (`PointerDelta`, `WindowFocusChanged`, `SafeAreaChanged`, `CursorLockChanged`), decoupled touch handling, `UiHitTestMode` + v1 `HitTest` (`falx.hit_test`) registration and `loader.rs` mounting, `UiStack` `Ignore` subtree pruning, multi-pointer `UiFocus` and `process_ui_interaction` rewrite (fixing all 4 bugs + touch drag-scroll + `Tab` focus + new `UiEvent`s), `UiEventQueue` draining in `Application::game`, and ancestor bubbling + `ctx.stop_propagation()` in `PlaySession` & `GameplayContext`.
- [x] **Step 4:** Run `cargo test --release --locked -p falx-runtime -p falx-build` (including `college_roam` and `ecs_document` integration tests) and verify all tests pass with zero regressions.
- [x] **Step 5:** Git checkpoint via `git-workflow`; record commit hash + subject.

---

### Task 3: Windows Standalone Native Player (DPI V2, Borderless Fullscreen, RawInput Cursor Lock, Precision Frame Pacing & Win32 Input Parity)

**Files:**
- Modify: `engine/launchers/native/Cargo.toml`
- Modify: `engine/launchers/native/native_launcher.rs`
- Test/Verify: `cargo check/test --release --locked -p falx-native`, `cargo build --release --locked -p falx-native`, Windows DX12/Vulkan offscreen + real hidden/visible window verification

**Acceptance:** `falx-native` activates Per-Monitor V2 DPI before creating the window, honors `BootManifest.window` (title, windowed/borderless mode, DPI-adjusted client size, min size, resizable, `PresentMode`, `max_fps`/`unfocused_fps`, `F11`/`Alt+Enter`), maps pointer coords to logical px, handles `WM_DPICHANGED`/`WM_MOUSELEAVE`/`WM_MOUSEHWHEEL`/`SetCapture`/UTF-16 surrogate pairs/normalized wheel, supports RawInput relative mouse + `ClipCursor` + cursor hiding, consumes all `WindowCommand`s including clean exit on `RequestExit`, and paces frames via scoped `timeBeginPeriod(1)` + deadline scheduling without fixed `sleep(16ms)`/`sleep(8ms)`.

- [x] **Step 1:** Establish baseline by reading `engine/launchers/native/native_launcher.rs` and `Cargo.toml`, and add unit tests inside `native_launcher.rs` for pure helper logic (UTF-16 surrogate pair accumulator, Win32 wheel line normalization, borderless/windowed rect restoration math, deadline frame-pacing sleep calculation).
- [x] **Step 2:** Run `cargo test --release --locked -p falx-native` to confirm RED failure on new helpers.
- [x] **Step 3:** Update `engine/launchers/native/Cargo.toml` `windows-sys` features (zero new external crates) and implement Per-Monitor V2 DPI initialization, `WindowConfig`-driven window creation (`AdjustWindowRectExForDpi`, `WM_GETMINMAXINFO`, `WM_DPICHANGED`), `F11`/`Alt+Enter` shortcut handling with key suppression, borderless fullscreen toggle with windowed rect preservation, RawInput + `ClipCursor` + cursor visibility, complete Win32 input handling (`WM_MOUSELEAVE`, `WM_MOUSEHWHEEL`, `SetCapture`/`ReleaseCapture`, UTF-16 surrogates, focus events), runtime `WindowCommand` dispatch across Game/Main/RHI threads (including `PresentMode` reconfiguration and `RequestExit`), and `timeBeginPeriod(1)` + `MsgWaitForMultipleObjects` + deadline-based game-loop pacing.
- [x] **Step 4:** Run `cargo test --release --locked -p falx-native` and build both default (DX12) and `--features pc-vulkan` Release binaries; verify zero compiler/clippy warnings.
- [x] **Step 5:** Git checkpoint via `git-workflow`; record commit hash + subject.

---

### Task 4: Web Standalone Player, Web/Windows Editor PIE Bridges & Async Editor Input

**Files:**
- Modify: `engine/runtime/application/browser.rs`
- Modify: `engine/editor/web/editor_web.rs`
- Modify: `engine/launchers/web/host/index.html`
- Modify: `engine/launchers/web/host/engine.js`
- Modify: `engine/editor/ui/src/core/types.ts`
- Modify: `engine/editor/ui/src/core/engineBridge.ts`
- Modify: `engine/editor/ui/src/core/wasmBridge.ts`
- Modify: `engine/editor/ui/src/core/mockBridge.ts`
- Modify: `engine/editor/ui/src/core/nativeEngine.ts`
- Modify: `engine/editor/ui/src/panels/ViewportStage.tsx`
- Modify: `engine/launchers/editor-win/commands.rs`
- Modify: `engine/launchers/editor-win/host.rs`
- Modify: `engine/launchers/editor-win/windows.rs`
- Test/Verify: `npm run editor:typecheck`, `npm run editor:build-ui`, `cargo check --target wasm32-unknown-unknown --release --locked -p falx-web -p falx-editor`, `cargo test --release --locked -p falx-editor`, `node --test engine/tools/gameplay-ui.test.mjs`

**Acceptance:** Web standalone player applies `boot.json` window title, bridges Fullscreen API + `F11`/`Alt+Enter`, Pointer Lock + `movementX/Y`, `visibilitychange`, CSS `safe-area-inset-*`, `compositionend` IME, and normalized wheel lines; Web & Windows Editor PIE set `is_pie_embedded = true`, isolate non-PIE window commands, allow PIE cursor lock/hide with guaranteed restore on `Esc`/`StopPlay`, support `compositionend` IME and normalized wheel, and `falx-editor-win` batches PIE inputs asynchronously without blocking sync XHR.

- [x] **Step 1:** Inspect `browser.rs`, `editor_web.rs`, `engine.js`, `ViewportStage.tsx`, `nativeEngine.ts`, and `editor-win/{commands,host,windows}.rs`; add Rust unit tests in `falx-editor` verifying PIE `WindowState.is_pie_embedded == true`, isolation of resize/fullscreen/title/present-mode commands, `RequestExit -> stopRequested`, and cursor-lock reset on `stop_play`.
- [x] **Step 2:** Run `cargo test --release --locked -p falx-editor` to confirm RED failure on PIE window-command tests.
- [x] **Step 3:** Extend `browser.rs` and `editor_web.rs` with `engine_set_window_state`, `engine_take_window_commands`, `editor_take_play_window_commands`, `is_pie_embedded`, and `stop_play` cursor cleanup; update `engine.js` & `index.html` (`viewport-fit=cover`, Fullscreen, PointerLock, `compositionend`, `safe-area-inset-*`, normalized wheel, `visibilitychange`, title sync); update `ViewportStage.tsx`, `wasmBridge.ts`, `nativeEngine.ts` (async batched `editor_push_input` queue instead of sync XHR), and `editor-win` command/host handling.
- [x] **Step 4:** Run `npm run editor:typecheck`, `npm run editor:build-ui`, `cargo test --release --locked -p falx-editor`, and `cargo clippy --target wasm32-unknown-unknown -p falx-web -p falx-editor --release --locked -- -D warnings`; confirm all pass cleanly.
- [x] **Step 5:** Git checkpoint via `git-workflow`; record commit hash + subject.

---

### Task 5: Android Standalone Player (Immersive Fullscreen, Cutout Safe Area, Non-Blocking Frame Pacing & Key Mapping)

**Files:**
- Modify: `engine/tools/cli/android_build.rs`
- Modify: `engine/launchers/android/android_launcher.rs`
- Test/Verify: `cargo test --release --locked -p falx-cli android`, `cargo clippy --target aarch64-linux-android -p falx-android --release --locked -- -D warnings` (or Android APK export check)

**Acceptance:** Generated `AndroidManifest.xml` configures cutout/immersive fullscreen; `android_launcher.rs` applies `BootManifest.window` `PresentMode`, eliminates `poll_events(Some(16ms))` render stalls, reports logical `SafeAreaChanged` insets and `GainedFocus`/`WindowResized`/`ContentRectChanged`, completes modifier/F-key mapping without swallowing Android volume keys, and handles `WindowCommand` (`SetPresentMode`, `SetFrameRateLimit`, `RequestExit`).

- [x] **Step 1:** Read `engine/tools/cli/android_build.rs` and `engine/launchers/android/android_launcher.rs` (lines 250-983) to verify manifest generation, event loop, and JNI/NDK APIs; add unit tests in `android_build.rs` asserting cutout/fullscreen manifest attributes.
- [x] **Step 2:** Run `cargo test --release --locked -p falx-cli android` to confirm RED failure on the new manifest check.
- [x] **Step 3:** Update `android_build.rs` manifest/theme generation for `shortEdges` cutout & fullscreen, and update `android_launcher.rs` for non-blocking `poll_events` pacing, `WindowConfig`/`WindowCommand` consumption (`PresentMode`, frame rate limit, `RequestExit`), logical safe-area insets from `content_rect` vs window bounds, `GainedFocus`/`WindowResized`/`ContentRectChanged`, full modifier/F-key mapping, and returning `InputStatus::Unhandled` for unhandled system keys (volume).
- [x] **Step 4:** Run `cargo test --release --locked -p falx-cli android` and `cargo check --target aarch64-linux-android -p falx-android --release --locked` (verifying zero compilation errors on Android ARM64 target).
- [x] **Step 5:** Git checkpoint via `git-workflow`; record commit hash + subject.

---

### Task 6: Gameplay Multi-File Discovery/Mirroring & Symmetric Web Play WASM Exports

**Files:**
- Modify: `engine/tools/resource-build/registry.rs`
- Modify: `engine/tools/cli/gameplay.rs`
- Modify: `engine/tools/cli/gameplay/web_symbols.rs`
- Test/Verify: `engine/tools/resource-build/tests/ecs_document.rs`, `engine/tools/cli/gameplay.rs` (unit/integration tests)

**Acceptance:** `AssetRegistry` registers only behavior entrypoints (`impl ... GameplayHost for Behavior` or `// @behavior`) as `ResourceKind::Behavior` with `.rs.meta` while keeping all existing examples 100% compatible; `gameplay::source()` hashes and mirrors all non-`.meta`, non-hidden files under `gameplay/` (supporting helper `.rs` modules and `include*!` data files); `web_host()` exports an identical, complete standard `f32`/`f64` `libm` and `compiler_builtins` symbol set in both `falx-editor` and `falx-web`.

- [x] **Step 1:** Write failing tests verifying: (a) `AssetRegistry::scan_workspace` / `scan_store` registers `gameplay/entry.rs` (implementing `GameplayHost for Behavior`) and `gameplay/tagged.rs` (`// @behavior`) as `ResourceKind::Behavior`, while skipping `gameplay/util.rs` and `gameplay/data.json` (no `.meta`, no `Behavior` record, no false positive from comments/strings); (b) `gameplay::source()` mirrors `gameplay/util.rs` and `gameplay/data.json`, changes snapshot hash when either changes, and compiles a behavior using `mod`/`include_str!`/`include_bytes!`; (c) Web Play symbol export parity check asserting both `falx-editor` and `falx-web` export the required `libm` (`expf`, `powf`, `asinf`, `atanf`, `log2f`, `cbrtf`, `exp`, `pow`, `asin`, `atan2`, etc.) and `i128`/mem builtins.
- [x] **Step 2:** Run `cargo test --release --locked -p falx-build -p falx-cli gameplay` to confirm RED failure.
- [x] **Step 3:** Implement lightweight comment/string-aware behavior-entrypoint detector in `registry.rs`, rewrite `gameplay::source()` to hash and mirror all non-`.meta`/non-hidden files under `gameplay/` via `WorkspaceStore::list_files()` while generating `project.rs` factory arms only for `ResourceKind::Behavior`, and add a shared forced-export list of standard `f32`/`f64` `libm` and `compiler_builtins` symbols in `gameplay.rs` (and bump SDK version if needed so cached SDKs rebuild cleanly).
- [x] **Step 4:** Run `cargo test --release --locked -p falx-build -p falx-cli` and verify Web Play compilation of a behavior calling `expf`/`powf`/`asinf`/`atanf`/`log2f`/`cbrtf` + `i128` succeeds with zero missing exports across both `falx-editor` and `falx-web`.
- [x] **Step 5:** Git checkpoint via `git-workflow`; record commit hash + subject.

---

### Task 7: Four-Platform Full Regression Verification, Wiki Synchronization & Git Finalize

**Files:**
- Modify: `docs/wiki/engine/gameplay-and-ui.md`
- Modify: `docs/wiki/engine/architecture.md`
- Modify: `docs/wiki/engine/roadmap.md`
- Test/Verify: Full workspace Release tests, dual-target Clippy, frontend tests (`test:host`, `test:browser`, `gameplay-ui.test.mjs`), DX12 & PC Vulkan offscreen/native window verification, Android APK export, `wiki-tool.mjs validate docs/wiki`

**Acceptance:** Every acceptance criterion in the approved spec passes with concrete command evidence across WebGPU, Windows DX12, Windows PC Vulkan, and Android ARM64 Vulkan APK; target wiki pages accurately reflect the shipped architecture and pass validation; temporary verification outputs under `build/verification/` are cleaned; `git-workflow finalize` completes cleanly.

- [ ] **Step 1:** Run full Rust Release verification (`cargo test --workspace --release --locked`, `cargo clippy --workspace --all-targets --release --locked -- -D warnings`, `cargo clippy --target wasm32-unknown-unknown -p falx-web -p falx-editor --release --locked -- -D warnings`) reusing root `target/`.
- [ ] **Step 2:** Rebuild editor/web artifacts (`npm run editor:build-ui` + `cargo run --release --locked -p falx-cli -- build`) and run `npm run test:host`, `npm run test:browser`, and `node --test engine/tools/gameplay-ui.test.mjs`; verify Web IME, multi-touch, click-through, wheel normalization, and PIE cursor/window isolation.
- [ ] **Step 3:** Export and verify `examples/gameplay-ui-demo` (and `examples/small-scene`) across Windows DX12, Windows PC Vulkan (`--verify-offscreen` + native window DPI/fullscreen smoke test), and Android ARM64 Vulkan APK (`falx-cli export --platform android`), writing temporary artifacts only to `build/verification/p0-window-ui/` and cleaning them up immediately afterward.
- [ ] **Step 4:** Update `docs/wiki/engine/gameplay-and-ui.md`, `docs/wiki/engine/architecture.md`, and `docs/wiki/engine/roadmap.md` using the `wiki` skill rules, then validate with `wiki-tool.mjs validate docs/wiki` (or equivalent repo wiki check).
- [ ] **Step 5:** Git checkpoint wiki updates and run `git-workflow finalize` (`complete`), verifying actual remote SHA and reporting merge/cleanup status (respecting pre-existing uncommitted files in root `main`).
