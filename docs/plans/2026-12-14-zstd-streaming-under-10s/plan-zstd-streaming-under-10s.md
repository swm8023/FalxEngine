# Unified zstd Streaming Under-10s Optimization Implementation Plan

> **For agentic workers:** REQUIRED SKILL: Use implement to execute this plan task-by-task. Respect the handed-off git_state: inherit prepared, otherwise prepare; use git-workflow for checkpoint/finalize. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Reduce `examples/college-office` full warm-cache scene load time from ~40s to `< 10s` (local `< 5s`, 1 Gbps LAN `< 10s`, Wasm RAM `< 450 MiB`) with zero visual/quality loss and zero frontend asset caching.
**Scope Source:** `docs/scope/2026-12-14-zstd-streaming-under-10s.md`
**Architecture:** Store single-file RFC 8878 lossless `zstd` `.fcook` files on disk and inside `.fpak` v3 (`COOKER_VERSION = 4`), transparently decoded via pure-Rust `ruzstd` in `CookedAsset::decode_auto` and via a shared lightweight `falx-zstd-decoder` Wasm Web Worker pool on Web; upgrade `StaticServer` to bounded high-concurrency HTTP/1.1 Keep-Alive; release Texture/IBL CPU pixels from `AssetStore` after WebGPU upload with `take_input()` zero-copy and O(1) dependency discovery; isolate `streamProgress` into its own throttled Zustand store with narrowed panel selectors to eliminate 24s of React full-tree re-renders.
**Tech Stack:** Rust (`zstd`, `ruzstd`, `wasm-bindgen`), Web Workers + Transferable `ArrayBuffer`, HTTP/1.1 Keep-Alive, React 19 / Zustand / TypeScript, Playwright + Chrome CDP.
**Verification:** `cargo test --workspace`, cross-target checks (`wasm32`, `pc-vulkan`, `aarch64-linux-android`), `tsc --noEmit`, `cargo run --release -- build`, `node --test engine/tools/{host,cli,browser,optics}.test.mjs`, `examples/college-office` local & 1 Gbps Playwright + CDP benchmark (`settled < 10s`, `wasmMemoryMiB < 450`), `wiki-tool.mjs validate docs/wiki`.

---

### Task 1: Unified Single-File Lossless zstd `.fcook` Encoding & Decoding

**Files:**
- Modify: `Cargo.toml`, `Cargo.lock`
- Modify: `engine/runtime/Cargo.toml`, `engine/runtime/fileloader/cooked.rs`
- Modify: `engine/tools/resource-build/Cargo.toml`, `engine/tools/resource-build/cook.rs`, `engine/tools/resource-build/pak.rs`
- Test/Verify: `cargo test -p falx-runtime -p falx-build`, `cargo check --target wasm32-unknown-unknown -p falx-runtime`, `cargo check --target aarch64-linux-android -p falx-android`

**Acceptance:** `DiskCooker` and `PakBuilder` store single-file RFC 8878 `zstd` `.fcook` payloads (`COOKER_VERSION = 4`, no `.gz` sidecar); `CookedAsset::decode` / `decode_auto` transparently decompresses zstd frames across all 6 asset kinds byte-for-byte identically while staying backward-compatible with uncompressed `.fcook`.

- [x] **Step 1:** Add `ruzstd` (pure-Rust decoder) to `engine/runtime/Cargo.toml` and `zstd` (fast encoder) to `engine/tools/resource-build/Cargo.toml` and workspace `Cargo.toml`, resolving `Cargo.lock`.
- [x] **Step 2:** Write unit tests (RED) in `engine/runtime/fileloader/cooked.rs` and `engine/tools/resource-build/cook.rs` verifying zstd magic detection, byte-for-byte round-trip decode across asset kinds, legacy uncompressed compatibility, and `DiskCooker` writing single zstd `.fcook` on disk.
- [x] **Step 3:** Implement `ZSTD_MAGIC` detection and `ruzstd` decompression in `engine/runtime/fileloader/cooked.rs` (`decompress_if_zstd`, wired into `CookedAsset::decode` and `decode_auto`), and wire `zstd::bulk::compress(..., 3)` + `COOKER_VERSION = 4` into `engine/tools/resource-build/cook.rs` and `pak.rs`.
- [x] **Step 4:** Run `cargo test -p falx-runtime -p falx-build`, `cargo check --target wasm32-unknown-unknown -p falx-runtime`, and `cargo check --target aarch64-linux-android -p falx-android` (GREEN).
- [x] **Step 5:** Git checkpoint via `git-workflow` for Task 1.

---

### Task 2: `StaticServer` HTTP/1.1 Keep-Alive, `take_input()` Zero-Copy, and GPU-Uploaded CPU Pixel Release

**Files:**
- Modify: `engine/runtime/platform/http_server.rs`
- Modify: `engine/runtime/scene/assets.rs`
- Modify: `engine/runtime/render/cache.rs`, `engine/runtime/render/pipeline/pipeline.rs`, `engine/runtime/render/features/forward/queue.rs`
- Modify: `engine/runtime/application/browser.rs`
- Test/Verify: `cargo test -p falx-runtime`, `cargo check --target wasm32-unknown-unknown -p falx-web`

**Acceptance:** `StaticServer` serves multiple sequential HTTP/1.1 requests over one persistent Keep-Alive TCP socket with bounded high concurrency (64 slots, 5s idle timeout); `browser::take_input()` moves input without cloning; `AssetStore` retains `version` and releases Texture/IBL CPU pixel payloads immediately after WebGPU upload succeeds.

- [ ] **Step 1:** Write unit tests (RED) in `engine/runtime/platform/http_server.rs` (two sequential HTTP/1.1 requests on a single `TcpStream` with `Connection: keep-alive`) and `engine/runtime/scene/assets.rs` (releasing Texture/IBL payload after GPU upload keeps `texture_version` intact and does not trigger re-upload).
- [ ] **Step 2:** Upgrade `engine/runtime/platform/http_server.rs` with bounded 64-connection concurrency and HTTP/1.1 Keep-Alive loop (`5s` idle read timeout, explicit `Connection` response header, clean EOF/close handling).
- [ ] **Step 3:** Update `engine/runtime/scene/assets.rs`, `engine/runtime/render/cache.rs`, `engine/runtime/render/pipeline/pipeline.rs`, `engine/runtime/render/features/forward/queue.rs`, and `engine/runtime/application/browser.rs` to add `take_input()`, `texture_version()`, and opt-in `release_cpu_textures_after_upload` (enabled on `browser.rs` Web runtime).
- [ ] **Step 4:** Run `cargo test -p falx-runtime` and `cargo check --target wasm32-unknown-unknown -p falx-web` (GREEN).
- [ ] **Step 5:** Git checkpoint via `git-workflow` for Task 2.

---

### Task 3: Shared Lightweight `falx-zstd-decoder` Wasm & Web Worker Parallel Decompression Pool

**Files:**
- Create: `engine/tools/zstd-decoder/Cargo.toml`, `engine/tools/zstd-decoder/zstd_decoder.rs`
- Create: `engine/launchers/web/host/zstd-worker.js`, `engine/launchers/web/host/zstd-pool.js`
- Modify: `Cargo.toml`, `engine/launchers/web/host/file-system.js`
- Modify: `engine/tools/cli/web_build.rs`, `engine/tools/cli/editor_dev.rs`, `engine/tools/cli/export.rs`, `engine/editor/ui/vite.config.ts`
- Test/Verify: `cargo check --target wasm32-unknown-unknown -p falx-zstd-decoder`, `cargo test -p falx-cli -p falx-web-server`, `cargo run -- build`

**Acceptance:** `falx-zstd-decoder` compiles to a lightweight Wasm module (~50–100 KiB) packaged into dev editor, prod `dist/editor`, and `export --platform web`; `zstd-pool.js` decompresses zstd frames in 4–6 parallel Web Workers via Transferable `ArrayBuffer` (passing non-zstd payloads through untouched and falling back safely if Worker is unavailable); Web Player `file-system.js` (`op === 3`) uses the shared pool transparently.

- [ ] **Step 1:** Create `engine/tools/zstd-decoder/` crate exporting `decode_zstd(input: &[u8]) -> Result<Vec<u8>, JsValue>` and register it in workspace `Cargo.toml`.
- [ ] **Step 2:** Create `engine/launchers/web/host/zstd-worker.js` and `engine/launchers/web/host/zstd-pool.js`, and wire Web Player `engine/launchers/web/host/file-system.js` to decode zstd `.fcook` payloads through the pool.
- [ ] **Step 3:** Update `engine/tools/cli/{web_build.rs, editor_dev.rs, export.rs}` and `engine/editor/ui/vite.config.ts` to build, copy, and proxy `zstd-decoder.js`, `zstd-decoder_bg.wasm`, `zstd-worker.js`, and `zstd-pool.js`.
- [ ] **Step 4:** Run `cargo check --target wasm32-unknown-unknown -p falx-zstd-decoder`, `cargo test -p falx-cli -p falx-web-server`, and `cargo run -- build` (GREEN).
- [ ] **Step 5:** Git checkpoint via `git-workflow` for Task 3.

---

### Task 4: Editor Wasm O(1) Dependency Discovery & Zero-Copy + React Store Isolation & Worker Pool Integration

**Files:**
- Modify: `engine/editor/asset_ops.rs`, `engine/editor/web/editor_web.rs`
- Create: `engine/editor/ui/src/core/streamProgressStore.ts`
- Modify: `engine/editor/ui/src/core/editorStore.ts`, `engine/editor/ui/src/core/projectStorage.ts`, `engine/editor/ui/src/core/wasmBridge.ts`, `engine/editor/ui/src/core/mockBridge.ts`
- Modify: `engine/editor/ui/src/panels/ExtensionPanels.tsx`, `engine/editor/ui/src/panels/ContentBrowserPanel.tsx`, `engine/editor/ui/src/panels/HierarchyPanel.tsx`, `engine/editor/ui/src/panels/HeaderBar.tsx` (or `shell/HeaderBar.tsx`), `engine/editor/ui/src/panels/ViewportStage.tsx`, `engine/editor/ui/src/panels/InspectorPanel.tsx`, `engine/editor/ui/src/panels/RenderSettingsPanel.tsx`
- Test/Verify: `cargo test -p falx-editor`, `cargo check --target wasm32-unknown-unknown -p falx-editor`, `tsc --noEmit`, `cargo run -- build`

**Acceptance:** `editor_apply_cooked_asset` uses `take_input()` and O(1) incremental `cook_new_deps_streaming` without rescanning all `loaded_keys`; `editor_texture_mip` cleanly falls back to on-demand single-texture fetch into the 4-slot active preview working buffer when scene CPU pixels were released; `ProjectClient` decompresses `.fcook` via the shared `ZstdWorkerPool` with `cache: "no-store"` and throttles `useStreamProgressStore` (~100ms); workbench panels trigger zero re-renders during streaming progress updates.

- [ ] **Step 1:** Add Rust unit test (RED/baseline) in `engine/editor/service/editor_service.rs` confirming incremental `cook_new_deps_streaming` discovers new direct dependencies without re-checking already-loaded keys, and update `engine/editor/asset_ops.rs` + `engine/editor/web/editor_web.rs` (`take_input()`, `cook_new_deps_streaming`, and `editor_texture_mip` fallback when Web CPU pixels were released).
- [ ] **Step 2:** Create `engine/editor/ui/src/core/streamProgressStore.ts`, remove `streamProgress` mutations from `useEditorStore` during streaming, throttle `ProjectClient.emitProgress()` (~100ms + immediate on settled), wire `ZstdWorkerPool` + `cache: "no-store"` + tuned streaming concurrency in `projectStorage.ts` (including on-demand single-texture fetch when Texture Editor inspects a GPU-released texture).
- [ ] **Step 3:** Update `ExtensionPanels.tsx` (`StatusBar`) to subscribe to `useStreamProgressStore` and ensure workbench panels (`ContentBrowserPanel`, `HierarchyPanel`, `HeaderBar`, `ViewportStage`, `InspectorPanel`, `RenderSettingsPanel`) do not re-render on streaming progress changes.
- [ ] **Step 4:** Run `cargo test -p falx-editor`, `cargo check --target wasm32-unknown-unknown -p falx-editor`, `tsc --noEmit`, and `cargo run -- build` (GREEN).
- [ ] **Step 5:** Git checkpoint via `git-workflow` for Task 4.

---

### Task 5: Full Regression Suite, `< 10s` `college-office` Local & 1 Gbps Benchmark, Wiki Sync & Git Finalize

**Files:**
- Modify: `engine/tools/host.test.mjs`, `engine/tools/browser.test.mjs`, `engine/tools/zip-test-utils.mjs`
- Modify: `docs/wiki/engine/architecture.md`
- Test/Verify: `cargo test --workspace`, `node --test engine/tools/{host,cli,browser,optics}.test.mjs`, `examples/college-office` local (`< 5s`) & 1 Gbps (`< 10s`) + Wasm RAM (`< 450 MiB`) + zero frontend cache audit, `wiki-tool.mjs validate docs/wiki`

**Acceptance:** All unit, cross-target, and Playwright E2E suites pass; `examples/college-office` warm-cache load achieves `< 5s` on localhost and `< 10s` under 1 Gbps bandwidth cap with `<= 780 MiB` total `.fcook` transfer, `< 450 MiB` Wasm RAM, zero frontend caching, and zero quality loss; `docs/wiki/engine/architecture.md` synced and validated; `git-workflow` `finalize` completed.

- [ ] **Step 1:** Update `engine/tools/zip-test-utils.mjs`, `host.test.mjs`, and `browser.test.mjs` to validate `zstd-decoder` / `zstd-worker` assets in Web exports and verify zstd `.fcook` streaming + Keep-Alive + Texture Editor Mip preview after GPU pixel release.
- [ ] **Step 2:** Run full build & automated test suite (`cargo test --workspace`, `wasm32`/`pc-vulkan`/`aarch64-linux-android` checks, `cargo run --release -- build`, `node --test engine/tools/{host,cli,browser,optics}.test.mjs`).
- [ ] **Step 3:** Rebuild `examples/college-office` `.falx/cache/web/` as single-file zstd `.fcook` (`COOKER_VERSION = 4`) and run Playwright + CDP benchmarks on both localhost (`serve` + `editor`) and 1 Gbps throttled (`100 MiB/s`), verifying `< 5s` local, `< 10s` 1 Gbps, `<= 780 MiB` wire bytes, `< 450 MiB` Wasm RAM, 0 `.gz` sidecars, 0 raw/manifest requests, and 0 frontend storage writes.
- [ ] **Step 4:** Update `docs/wiki/engine/architecture.md` following `wiki` skill rules and verify with `wiki-tool.mjs validate docs/wiki`.
- [ ] **Step 5:** Commit Task 5 checkpoint and complete `git-workflow` `finalize` (rebase/push/merge/cleanup).
