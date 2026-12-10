# Android APK Export Implementation Plan

> **For agentic workers:** REQUIRED SKILL: Use implement to execute this plan task-by-task. Inherit the prepared workspace and use git-workflow for checkpoint and finalization. Steps use checkbox syntax.

**Goal:** Build and export a debug-signed ARM64 Android Vulkan APK from the same Falx project used by Web and DX12.

**Scope Source:** [Approved spec](../../scope/2026-11-12-android-apk-export.md)

**Architecture:** A NativeActivity owns the Android Surface. The shared renderer submits through WgpuDevice's Vulkan backend. The local CLI builds offline SPIR-V and packages the Android native library and scene into a signed APK.

**Tech Stack:** Rust, Android SDK/NDK, android-activity, wgpu Vulkan, Naga SPIR-V, ADB, Playwright.

**Verification:** Workspace tests and Clippy, cross-build the ARM64 player, verify APK contents/alignment/signature, export through the browser, and install and exercise a Vulkan ARM64 device when connected.

---

### Task 1. Resource and shader targets

**Files:** `source/runtime/fileloader/fileloader.rs`, `source/editor/tools/build/resource_build.rs`, `source/runtime/rhi/{api/gfx,wgpu/wgpu_device}.rs`, `source/editor/tools/cli/shader_build.rs`.

- [x] Record the unsupported-target baseline and cover Android package targeting and offline SPIR-V binding/stage mapping.
- [x] Add the Android package marker and trusted SPIR-V stage loading. Verify native and Wasm compilation.

### Task 2. Android player

**Files:** `Cargo.toml`, `Cargo.lock`, `source/runtime/launchers/android/`.

- [x] Implement NativeActivity, asset loading, bounded frame work, Vulkan Surface lifecycle and presentation.
- [x] Cross-build and verify the ARM64 ELF and NativeActivity entry point.

### Task 3. APK assembly and export

**Files:** `source/editor/tools/cli/{android_build,export,cli}.rs`, `source/editor/ui/{editor.js,index.html}`, `source/tools/android.test.mjs`, `package.json`.

- [x] Locate SDK/NDK, assemble and align the APK, sign with the workspace debug key, and wire the CLI and editor output paths.
- [x] Validate signatures, manifest, ELF, offline shader bytes, output preservation and CLI/editor scene equivalence.

### Task 4. Acceptance and documentation

**Files:** `README.md`, `docs/wiki/engine/{architecture,engine,roadmap}.md`.

- [x] Run workspace and target checks plus Web/DX12 regression.
- [x] Update the verified build and runtime documentation. Record validation evidence and Git state.
- [ ] On an ARM64 Vulkan Android device, install and launch the APK, observe the scene, then background and resume the Activity. ADB currently lists no devices.

### Verification results

- `cargo fmt --all -- --check`, `cargo test --offline --locked --workspace`, and Clippy for the workspace, ARM64 Android launcher, and Wasm player and editor passed.
- `npm run test:host`, `npm run test:android`, and `npm run test:browser` passed. The Android test artifacts are `build/verification/android/export-PtdrA5/{cli,editor}.apk`. Both packages include the same Android scene bytes, app label, launcher and debug signer. APK v2 and v3 signatures and 16 KiB ZIP alignment verified. The ELF exports `ANativeActivity_onCreate` and its load segments have 16 KiB alignment.
- Both shader stages extracted from the APK passed `spirv-val --target-env vulkan1.0`. A local desktop Vulkan probe created the shared graphics pipeline from those stages and checked rendered pixels and vertical orientation. The Android window and Activity lifecycle still require device verification.
- The changes are in the current `main` worktree. The repository has no local commits and the initial worktree was untracked. No commit or remote update was made.
