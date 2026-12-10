# FalxEngine Graphics Interface and Platform Export Implementation Plan

> **For agentic workers:** REQUIRED SKILL: Use implement to execute this plan task-by-task. Respect the handed-off git_state: inherit prepared, otherwise prepare. Use git-workflow for checkpoint/finalize. Steps use checkbox syntax for tracking.

**Goal:** Export and run the same Falx project on browser WebGPU and native Windows DX12.

**Scope Source:** [Approved spec](../../scope/2026-11-12-gfx-pso-platform-export.md)

**Architecture:** Falx owns the `gfx` interface, resource descriptions and PSO selection. A target-specific `wgpu` implementation drives both players. Shared built-in pipeline descriptions drive Windows offline DXIL and the runtime PSO.

**Tech Stack:** Rust, Cargo, `wgpu`, Naga, Windows SDK DXC, wasm-bindgen, Playwright.

**Verification:** `cargo test --workspace --locked`, focused shader and DX12 GPU checks, `npm run test:host`, `npm run test:browser`, and actual launch of both ZIP outputs.

---

### Task 1. Common graphics objects and shared render commands

**Files:** `source/runtime/rhi/api/{rhi,gfx}.rs`, `source/runtime/render/{render,graphics}.rs`, `source/runtime/application/application.rs`.

- [x] Record the workspace behavior baseline and add a focused device contract test for cross-device resources. The existing workspace suite passed offline and the new typed-resource test passed. Pipeline reuse will be verified on the real backend.
- [x] Define `gfx::Device`, typed buffers, textures, texture views, samplers, bindings, shader and pipeline descriptions, command submission, and target ownership. Add Render resource wrappers and a shared path that encodes the existing scene and the texture verification pass.
- [x] Verify device ownership and the existing multi-view and camera behavior. The focused tests and final workspace suite passed. Record the checkpoint disposition below.

### Task 2. Backend and offline shader compilation

**Files:** `Cargo.toml`, `Cargo.lock`, `source/runtime/rhi/wgpu/{Cargo.toml,wgpu_device.rs}`, `source/runtime/shaders/{primitive,texture-check}.wgsl`, `source/editor/tools/cli/{Cargo.toml,shader_build.rs}`, `source/runtime/launchers/native/{Cargo.toml,build.rs}`.

- [x] Establish shader compiler diagnostics with an invalid WGSL fixture and validate the target adapter, known-pixel output and texture sampling through the same public graphics commands used by the players.
- [x] Implement buffer and texture creation, upload, views, bindings, PSO creation, surface rendering and submission in `WgpuDevice`. Map DX12 offline shader entries using the same layout and vertex input semantics as the pinned backend. Embed per-stage DXIL in the native player.
- [x] Verify that DXC emits four SM6 DXIL stages for the primitive and texture passes. The packaged player created PSOs and sampled the two test textures on an NVIDIA GeForce RTX 5070. Record the checkpoint disposition below.

### Task 3. Standalone players and local export

**Files:** `source/runtime/launchers/native/native_launcher.rs`, `source/runtime/application/browser.rs`, `source/runtime/launchers/web/host/{engine.js,index.html}`, `source/editor/web/editor_web.rs`, `source/runtime/platform/http_server.rs`, `source/editor/tools/cli/{cli,web_build,export}.rs`, `source/editor/ui/{editor.js,index.html}`, and `source/tools/{cli,host,browser}.test.mjs`.

- [x] Establish the export command and browser target download regression signals against the baseline. `cargo run --offline -- export --platform web` returned `unknown argument: export`. The baseline browser suite downloaded Web and exercised the local browser launcher.
- [x] Wire the native window, bounded Game/Render/RHI threads and packaged scene loading. Add wasm-bindgen initialization with Canvas ownership and asynchronous graphics and file operations in Wasm.
- [x] Implement one target export function for CLI and the same-origin POST endpoint. Verify the ZIPs contain the current unsaved snapshot and that rejected requests and a failed DXC invocation preserve existing packages.
- [x] Run CLI and browser regression tests. Launch each unpacked output, inspect package contents, verify live graphics and close the native window. Record the checkpoint disposition below.

### Task 4. Regression verification and architecture documentation

**Files:** `README.md`, `docs/wiki/engine/{architecture,engine,roadmap}.md`.

- [x] Run formatting, workspace tests, native and Wasm Clippy with warnings denied, and the end-to-end host, browser and Windows graphics checks. All passed.
- [x] Document the verified CLI, runtime, shader ABI and resource package contracts. Check local documentation links and review task-owned files against the original workspace inventory.

### Verification evidence

- `build/verification/gfx-browser-diKQ1R/results.json` records browser WebGPU, the static package files, and the DX12 device, offline PSO creation and two window sizes. The ZIPs produced from the CLI and editor matched on their respective scene payloads.
- `build/verification/gfx-browser-diKQ1R/native-gpu.txt` records the DX12 texture check. The browser and native captures show the exported scene with the same background RGB value of `14,18,25`.
- `cargo test --workspace --offline --locked` covers multi-view scene extraction, target mismatch and damaged package handling, device ownership, and invalid shader diagnostics. `npm run test:host` covers HTTP ranges, project format and edit history. `npm run test:browser` covers both downloads, static playback, the native window, actual texture sampling, unsupported WebGPU and the existing-output failure path.

### Git checkpoints and finalization

The current workspace is `main` with no local commits and contains files that predate this task. The repository has no configured commit or push preferences. The approved spec, plan, implementation and wiki updates were verified in the workspace. Commit, push, merge and cleanup were skipped.
