# FalxEngine Framework Implementation Plan

> 归档说明：本计划记录首版框架交付时的实现与验证。当前源码集中在 `source/`，crate 使用具名入口文件，构建和服务入口采用 Rust CLI。操作命令见 [README](../../../README.md)。

> **For agentic workers:** REQUIRED SKILL: Use implement to execute this plan task-by-task. Respect the handed-off git_state: inherit prepared, otherwise prepare. Use git-workflow for checkpoint/finalize. Steps use checkbox (`- [x]`) syntax for tracking.

**Goal:** Deliver a working browser editor and standalone Web game using the shared Rust runtime and ECS architecture.

**Scope Source:** `docs/scope/2026-11-11-web-native-engine.md`, first framework version authorized on 2026-11-11.

**Architecture:** Independent runtime crates implement ECS, scene state, extraction, rendering and resource loading. Editor crates implement source projects, history and cooking. A small handwritten Wasm ABI connects the same runtime to browser file APIs and WebGPU. Native smoke execution uses bounded Game/Render/RHI threads and validates DX12 device initialization on Windows.

**Tech Stack:** Rust standard library, WebAssembly, browser JavaScript/HTML/CSS, WebGPU and Windows SDK API declarations. Python assembles and serves static distributions.

**Verification:** `cargo test --workspace`, `cargo clippy --workspace --all-targets -- -D warnings`, Wasm release builds, Node host tests, native smoke command, real browser editing/save/reopen/export/player checks.

---

### Task 1 — Shared runtime model

Files in `runtime/foundation/`, `runtime/ecs/`, `runtime/scene/`, `runtime/rhi/api/`, `runtime/render/` and root Cargo workspace.

- [x] Implement generational entity handles, sparse component storage, queries and ordered systems.
- [x] Implement World, cameras and views. Extract owned snapshots into independent RenderScene ECS storage.
- [x] Implement target validation, conventional geometry preparation and backend-neutral render frames.
- [x] Verify stale handles, deletion/extraction, independent render storage, multiple views, target bindings and invalid configuration using behavior tests.
- [x] Checkpoint after verification. Git commits remain manual because this repository has no saved preference and no commit request.

### Task 2 — Files and cooked data

Files in `runtime/platform/`, `runtime/filesystem/`, `runtime/fileloader/`, `editor/project/` and `editor/tools/build/`.

- [x] Define asynchronous FileSystem operations, native local storage and browser request transport.
- [x] Define bounded/versioned runtime scene and aggregate package schemas. Read header/index and requested entry ranges through FileSystem.
- [x] Implement source project roundtrip and editor-owned cooking/package writing.
- [x] Verify roundtrip, corrupt sizes/versions/indices, partial reads and storage errors.
- [x] Checkpoint after verification.

### Task 3 — Application and editor logic

Files in `runtime/application/`, `runtime/launchers/web/`, `editor/service/` and `editor/web/`.

- [x] Compose shared runtime stages and a narrow Wasm API with validated inputs.
- [x] Implement source editing, bounded undo/redo, saved-state tracking and preview through cooked resource loading.
- [x] Provide separate runtime and editor Wasm binaries. Verify the runtime dependency graph excludes editor crates.
- [x] Verify source/history/preview consistency and compile both Wasm artifacts.
- [x] Checkpoint after verification.

### Task 4 — Browser workflow

Files in `runtime/rhi/webgpu/`, `runtime/launchers/web/host/`, `editor/ui/` and `tools/web.py`.

- [x] Implement direct WebGPU submission, target resize and lifecycle handling.
- [x] Implement browser HTTP/local FileSystem host adapters with explicit capability failures and range handling.
- [x] Implement a simple editor shell with object list, transform/material inspector, orbit camera, project save/open and Web export.
- [x] Build independent game distributions containing runtime Wasm and cooked packages, and test HTTP range/error behavior with Node.
- [x] Verify editor and exported player in an actual browser, including GPU errors and saved-state transitions.
- [x] Checkpoint after verification.

### Task 5 — Native framework validation

Files in `runtime/rhi/dx12/` and `runtime/launchers/native/`.

- [x] Execute owned frame messages across named Game/Render/RHI threads using bounded channels and orderly shutdown.
- [x] Create and release a real D3D12 device through handwritten SDK declarations on Windows.
- [x] Run the native smoke command and record its actual output.
- [x] Checkpoint after verification.

### Task 6 — Delivery

Files in `README.md`, `docs/wiki/engine/` and this plan.

- [x] Document build/run/export commands, implemented API boundaries and remaining roadmap items.
- [x] Run workspace tests, format/lint, both Wasm builds, host tests and end-to-end checks.
- [x] Update plan evidence and perform Git finalize, preserving pre-existing RustStudy files.

### Validation method

This repository starts with design documents and no executable baseline. New behavior is verified by focused contract tests, native execution and browser observation. The implementation records actual results without claiming a pre-existing failing executable test.


### Acceptance evidence — 2026-11-12

| Deliverable | Verification and result |
| --- | --- |
| Shared ECS and World/RenderScene framework | `cargo test --workspace` passed 6 behavior tests covering entity generations/ownership, sparse queries/systems, shared render scene and view targets, corrupted resources, editor history/save state and native file ranges/version conflicts. |
| Native and Wasm quality checks | `cargo fmt --all -- --check`, workspace Clippy and Web/Wasm Clippy with `-D warnings` passed. |
| Independent Web build | `python tools/web.py build` generated editor and runtime release Wasm and static host files. |
| FileSystem and resource loading | `npm run test:host` passed 2 tests covering actual HTTP range/error/version behavior and Wasm source/cooked-resource roundtrip. |
| Browser editor and standalone player | `npm run test:browser` passed in Edge headless with real WebGPU. Editing, undo/redo, OPFS file-handle saving/conflicts, source download/reopen, HTTP readonly failure, ZIP download/CRC/content checks, independent player and resize passed with no page errors. |
| Native execution | `cargo run -p falx-native -- --dx12 --package build/verification/native.fpak` created a real D3D12 device and validated 3 frames of 78 vertices across bounded Game/Render/RHI threads. |
| Dependency boundary | Cargo metadata walk verified both runtime launchers exclude editor dependencies. All 17 Rust packages are local workspace packages. |
| Documentation | README and 3 wiki pages passed Chinese optimization and independent document review. Local links, headings, fences and source whitespace checks passed. |

Browser evidence is written to `build/verification/browser-results.json`, `editor.png`, `player.png` and `browser-export.zip`. Local directory authorization uses a test-only picker seam returning a real OPFS directory handle. OS directory authorization and real HTTPS hosting require validation in the corresponding environment. Native DX12 currently covers device initialization while frame commands use ValidationRhi.

Git uses the existing `main` workspace. Checkpoints and finalize preserve files for manual commit and push because no Git automation preference or commit request is present. No extra worktree or merge is involved.
