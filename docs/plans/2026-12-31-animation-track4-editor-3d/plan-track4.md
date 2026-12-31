# Track 4: Artist-Facing 3D Animation Editor, Live PIE Debugging & Asset Tools Implementation Plan

> **For agentic workers:** REQUIRED SKILL: Use implement to execute this plan task-by-task. Respect the handed-off git_state: inherit prepared, otherwise prepare; use git-workflow for checkpoint/finalize. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Upgrade FalxEngine's shared WebGPU + Windows desktop animation workbench to 5-star artist quality with 3D viewport skeleton/mask/IK/Socket/SpringBone Gizmos, non-destructive PIE live debug highlighting, interactive 2D BlendSpace & Bezier curve editing, hierarchical `BoneTreePicker`, preview terrain presets (flat/slope/stairs/wall), backend pose thumbnails for clips/graphs, and V2 PoseGraph/compression/retarget/morph authoring tools aligned with the latest UI Design System.
**Scope Source:** `docs/scope/2026-12-31-animation-track4-editor-3d.md`
**Architecture:** Four strictly disjoint parallel worker slices — T4-A Rust preview terrain presets, 3D overlay projection builder & software pose thumbnail rasterizer; T4-B pure-TS 3D Gizmo math, `BoneTreePicker`, `ViewportGizmoOverlay` & Design-System-compliant CSS; T4-C interactive 2D `BlendSpaceCanvas`, multi-curve Bezier `CurveGraphEditor`, `AnimationToolsPanel` (compression/retarget/morph/terrain) & curve/Delaunay math; T4-D V2 animation schema types, recursive `ConditionExprEditor` & `V2PoseNodeEditors` — followed by Parent integration into `animation_graph.rs`, `project_server.rs`, `thumbnailPipeline.ts`, `editorStore.ts`, `ViewportStage.tsx`, and existing animation workbench panels.
**Tech Stack:** Rust (`falx-editor`, `falx-cli`, `falx-build`, `falx-runtime`), React 19 + TypeScript 5.8 + Zustand + Vite, Design System tokens (`tokens.css`, `uiDesignContract.test.mjs`), Node test runner & Playwright WebGPU E2E.
**Verification:** `npm run editor:typecheck`, `node --test engine/editor/ui/src/core/uiDesignContract.test.mjs`, `node --test engine/editor/ui/src/core/gizmoMath.test.mjs engine/editor/ui/src/core/animationCurveMath.test.mjs`, `node --test engine/tools/animation-workbench.test.mjs engine/tools/animation-pose-graph.test.mjs engine/tools/animation-locomotion.test.mjs`, `cargo test --release --locked -p falx-editor --lib`, `cargo test --release --locked -p falx-cli --bin falx-cli -- --skip workspace_examples_load_cook`, `cargo check --target wasm32-unknown-unknown -p falx-web -p falx-editor --release --locked`.

---

### Task 1: Rust Preview Terrain Presets, 3D Overlay Metadata & Pose Thumbnails (Worker T4-A)
**Files:**
- Create: `engine/editor/service/animation_graph/terrain.rs`
- Create: `engine/editor/service/animation_graph/overlay.rs`
- Create: `engine/tools/cli/animation_thumbnail.rs`
- Test/Verify: Unit tests inside `terrain.rs`, `overlay.rs`, and `animation_thumbnail.rs` (run by Parent in Task 5)

**Acceptance:** `PreviewTerrainPreset` generates procedural `MeshAsset`s and exact analytic `ground_hit`/`move_root` callbacks for `Flat`, `Slope`, `Stairs`, and `Wall`; `overlay.rs` computes camera `view_proj`/`inv_view_proj`, projected joint coordinates, mask `0..1` weights, Socket/IK/SpringBone collider transforms, and morph target states; `animation_thumbnail.rs` software-renders posed 3D PNG thumbnails for `AnimationClip` and `AnimationGraph` using `mesh_thumbnail::render`.

- [ ] **Step 1:** Implement `engine/editor/service/animation_graph/terrain.rs` (`PreviewTerrainPreset`, `build_terrain_mesh`, `sample_ground`, unit tests).
- [ ] **Step 2:** Implement `engine/editor/service/animation_graph/overlay.rs` (`ViewportOverlayState`, `build_overlay_json`, mask weight resolution, projection helpers, unit tests).
- [ ] **Step 3:** Implement `engine/tools/cli/animation_thumbnail.rs` (`render_clip_thumbnail`, `render_graph_thumbnail`, CPU vertex skinning helper feeding `mesh_thumbnail::render`, unit tests).
- [ ] **Step 4:** Verify via Parent Release test run (`cargo test --release --locked -p falx-editor --lib` and `-p falx-cli`).
- [ ] **Step 5:** Record `git-workflow checkpoint` once Task 5 integration passes.

### Task 2: 3D Gizmo Math, `BoneTreePicker`, `ViewportGizmoOverlay` & Design-System CSS (Worker T4-B)
**Files:**
- Create: `engine/editor/ui/src/core/gizmoMath.ts`
- Create: `engine/editor/ui/src/core/gizmoMath.test.mjs`
- Create: `engine/editor/ui/src/panels/animation/BoneTreePicker.tsx`
- Create: `engine/editor/ui/src/panels/animation/ViewportGizmoOverlay.tsx`
- Create: `engine/editor/ui/src/styles/animation-3d.css`
- Test/Verify: `node --test engine/editor/ui/src/core/gizmoMath.test.mjs engine/editor/ui/src/core/uiDesignContract.test.mjs`

**Acceptance:** `gizmoMath.ts` passes ray-axis/ray-plane intersection and Euler/Quaternion round-trip unit tests; `BoneTreePicker` provides hierarchical searchable bone selection synchronized with 3D viewport hover/selection; `ViewportGizmoOverlay` renders 3D skeleton wireframe, 0..1 mask heatmap coloring, and draggable RGB translate/rotate Gizmos for Sockets, IK targets/poles/aims, and SpringBone colliders with single-gesture Undo grouping; `animation-3d.css` passes `uiDesignContract.test.mjs` with zero bare colors, zero `<10px` fonts, and zero undefined tokens.

- [ ] **Step 1:** Implement `engine/editor/ui/src/core/gizmoMath.ts` and unit tests in `gizmoMath.test.mjs`.
- [ ] **Step 2:** Implement `engine/editor/ui/src/panels/animation/BoneTreePicker.tsx`.
- [ ] **Step 3:** Implement `engine/editor/ui/src/panels/animation/ViewportGizmoOverlay.tsx` and `engine/editor/ui/src/styles/animation-3d.css`.
- [ ] **Step 4:** Verify `gizmoMath.test.mjs`, `uiDesignContract.test.mjs`, and `npm run editor:typecheck` via Parent Task 5.
- [ ] **Step 5:** Record `git-workflow checkpoint` once Task 5 integration passes.

### Task 3: Interactive 2D `BlendSpaceCanvas`, Bezier `CurveGraphEditor` & `AnimationToolsPanel` (Worker T4-C)
**Files:**
- Create: `engine/editor/ui/src/core/animationCurveMath.ts`
- Create: `engine/editor/ui/src/core/animationCurveMath.test.mjs`
- Create: `engine/editor/ui/src/panels/animation/BlendSpaceCanvas.tsx`
- Create: `engine/editor/ui/src/panels/animation/CurveGraphEditor.tsx`
- Create: `engine/editor/ui/src/panels/animation/AnimationToolsPanel.tsx`
- Test/Verify: `node --test engine/editor/ui/src/core/animationCurveMath.test.mjs` and `npm run editor:typecheck`

**Acceptance:** `BlendSpaceCanvas` supports drag-repositioning samples, clip drag-drop insertion, wheel zoom, grid snap, and live Delaunay triangulation preview; `CurveGraphEditor` supports multi-curve overlay, Bezier/Linear/Step key & tangent handle dragging, Y-axis zoom, and inline `CurveBinding` editing; `AnimationToolsPanel` provides `FLXANM02` compression tier switching + byte/error comparison, offline `.ikrig.json`/`.retarget.json` retarget trigger UI, live Morph Target weight sliders, and preview terrain preset controls.

- [ ] **Step 1:** Implement `engine/editor/ui/src/core/animationCurveMath.ts` (Delaunay triangulation, Bezier/Linear/Step evaluator & tangent handles) and unit tests in `animationCurveMath.test.mjs`.
- [ ] **Step 2:** Implement `engine/editor/ui/src/panels/animation/BlendSpaceCanvas.tsx`.
- [ ] **Step 3:** Implement `engine/editor/ui/src/panels/animation/CurveGraphEditor.tsx`.
- [ ] **Step 4:** Implement `engine/editor/ui/src/panels/animation/AnimationToolsPanel.tsx`.
- [ ] **Step 5:** Verify `animationCurveMath.test.mjs`, `npm run editor:typecheck`, and workbench E2E via Parent Task 5.
- [ ] **Step 6:** Record `git-workflow checkpoint` once Task 5 integration passes.

### Task 4: V2 Schema Extensions, Recursive `ConditionExprEditor` & `V2PoseNodeEditors` (Worker T4-D)
**Files:**
- Create: `engine/editor/ui/src/core/animationGraphV2.ts`
- Create: `engine/editor/ui/src/panels/animation/ConditionExprEditor.tsx`
- Create: `engine/editor/ui/src/panels/animation/V2PoseNodeEditors.tsx`
- Test/Verify: `npm run editor:typecheck` and `animation-pose-graph.test.mjs`

**Acceptance:** `animationGraphV2.ts` faithfully mirrors Track 2/3/5 Rust V2 schema (`Expr`, `TransitionCurve`, multi-`Machine`, `CurveBinding`, `SubGraph`, `CachedPose`, `BlendList`, `AimOffset`, `Fabrik`, `Twist`, `ModifyBone`, `SpringBone`, `PreviewTerrainPreset`, `ViewportOverlayState`, subgraph clipboard copy/paste helpers); `ConditionExprEditor` edits recursive boolean `Expr` trees and transition curves; `V2PoseNodeEditors` edits every new V2 pose node and multi-machine setting cleanly.

- [ ] **Step 1:** Implement `engine/editor/ui/src/core/animationGraphV2.ts` (V2 schema types, default node factories, copy/paste subgraph helpers, V2 rename cascade helper).
- [ ] **Step 2:** Implement `engine/editor/ui/src/panels/animation/ConditionExprEditor.tsx`.
- [ ] **Step 3:** Implement `engine/editor/ui/src/panels/animation/V2PoseNodeEditors.tsx`.
- [ ] **Step 4:** Verify `npm run editor:typecheck` and V2 graph tests via Parent Task 5.
- [ ] **Step 5:** Record `git-workflow checkpoint` once Task 5 integration passes.

### Task 5: Parent Integration, PIE Live Debug, Workbench Wiring & Full Verification
**Files:**
- Modify: `engine/editor/service/animation_graph.rs`
- Modify: `engine/tools/cli/{cli.rs, project_server.rs}`
- Modify: `engine/editor/ui/src/core/{animationGraph.ts, engineBridge.ts, wasmEngine.ts, nativeEngine.ts, editorStore.ts, thumbnailPipeline.ts}`
- Modify: `engine/editor/ui/src/panels/ViewportStage.tsx`
- Modify: `engine/editor/ui/src/panels/animation/{AnimationWorkbench.tsx, GraphCanvas.tsx, PoseGraph.tsx, StateEditor.tsx, Timeline.tsx, IKEditor.tsx, LayerEditor.tsx, ClipEditor.tsx, Diagnostics.tsx, LocomotionFields.tsx}`
- Modify: `engine/tools/{animation-workbench.test.mjs, animation-pose-graph.test.mjs}`

**Acceptance:** Switching to an animation tab during PIE keeps Play running in read-only Live Debug mode with live state/transition/PoseGraph/branch-pruning highlighting and 180-frame pause scrub; 3D viewport renders `ViewportGizmoOverlay` synchronized with `BoneTreePicker`, mask heatmap, Socket/IK/SpringBone Gizmos, and terrain presets; `PoseGraph` supports popout window, marquee multi-select, copy/paste, right-click node menu, comment boxes, and all V2 nodes; `GraphCanvas` supports collapsible `StateGroup` containers; clip/graph PNG thumbnails serve via `/.falx/thumbnails/<uid>.png`; compression stats, retarget, and morph sliders operate end-to-end; all Rust tests, `wasm32`, `editor:typecheck`, `uiDesignContract.test.mjs`, and Node/Playwright workbench tests pass.

- [ ] **Step 1:** Wire `terrain.rs` and `overlay.rs` into `engine/editor/service/animation_graph.rs` (extending `Request::Preview`, relaxing history limit to 60s, updating `RigPreview::present` for morph weights & terrain mesh), and wire `animation_thumbnail.rs` + `/api/animation/compression-stats` + `/api/animation/retarget` into `engine/tools/cli/{cli.rs, project_server.rs}` and TS bridges (`engineBridge.ts`, `wasmEngine.ts`, `nativeEngine.ts`, `thumbnailPipeline.ts`).
- [ ] **Step 2:** Update `editorStore.ts` to preserve PIE on animation tabs + hold shared 3D overlay/selection bridge state, mount `ViewportGizmoOverlay` in `ViewportStage.tsx`, and wire Live PIE Debug mode + 3D Gizmo / Terrain / Morph / Compression / Retarget controls into `AnimationWorkbench.tsx` and `Diagnostics.tsx`.
- [ ] **Step 3:** Upgrade `GraphCanvas.tsx` (collapsible `StateGroup` boxes, drill-down, live PIE highlight), `PoseGraph.tsx` (popout window, marquee multi-select, copy/paste, right-click create menu, comment boxes, all V2 nodes, live PIE weights), `StateEditor.tsx` (`BlendSpaceCanvas` + `ConditionExprEditor` + multi-Machine), `Timeline.tsx` (`CurveGraphEditor` + `CurveBinding`), and `IKEditor.tsx`/`LayerEditor.tsx`/`LocomotionFields.tsx`/`ClipEditor.tsx` (`BoneTreePicker` + V2 fields).
- [ ] **Step 4:** Run `npm run editor:typecheck`, `node --test engine/editor/ui/src/core/uiDesignContract.test.mjs engine/editor/ui/src/core/gizmoMath.test.mjs engine/editor/ui/src/core/animationCurveMath.test.mjs`, `node --test engine/tools/animation-workbench.test.mjs engine/tools/animation-pose-graph.test.mjs engine/tools/animation-locomotion.test.mjs`, Release Rust tests (`falx-editor`, `falx-cli`), `wasm32` check, and Clippy.
- [ ] **Step 5:** Update plan checkboxes and run `git-workflow checkpoint` for Track 4.
