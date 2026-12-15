# GPU Skinning and Animation Preview Implementation Plan

> **For agentic workers:** REQUIRED SKILL: Use implement to execute this plan task-by-task. Respect the handed-off git_state: inherit prepared, otherwise prepare; use git-workflow for checkpoint/finalize. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** 在 GLB 资产预览中检查完整角色、骨架与动作。
**Scope Source:** docs/scope/2026-12-15-gpu-skinning-animation-preview.md
**Architecture:** 构建产物分离模型和片段，运行时求解姿态并生成 GPU 顶点。独立预览世界和 React 面板管理选择、播放和检查。
**Tech Stack:** Rust, glam, WebGPU, WASM, React, TypeScript, Playwright
**Verification:** cargo test -p falx-runtime -p falx-build -p falx-editor，npm run editor:typecheck，node --test engine/tools/browser.test.mjs
---

### Task 1: GLB data and pose sampling
**Files:**
- Modify: `engine/tools/resource-build/import_gltf.rs`, `engine/tools/resource-build/cook.rs`, `engine/runtime/fileloader/cooked.rs`, `engine/runtime/lib.rs`
- Create: `engine/runtime/rig.rs`
**Acceptance:** 索引绑定与分片读取正确，重名、插值、根位移和刚性挂件按源层级求解。
- [ ] **Step 1:** 检查原有摘要和全量解码，运行 Pioneer 及已知姿态测试，确认原路径缺失数据。
- [ ] **Step 2:** 按片段读取，保留蒙皮与场景数据，计算节点和关节矩阵。运行 `cargo test -p falx-runtime -p falx-build` 验证插值、错误及旧资产。
- [ ] Git checkpoint via git-workflow for model and motion data.

### Task 2: GPU deformation
**Files:**
- Modify: `engine/runtime/render/cache.rs`, `engine/runtime/render/features/forward/queue.rs`, `engine/runtime/render/features/forward/forward.rs`
- Create: `engine/runtime/render/skinning.rs`
**Acceptance:** 静态资源可共享，计算在绘制前完成，各实例独立。
- [ ] **Step 1:** 检查静态顶点与裁剪路径，建立已知姿态数值基准及计算依赖检查。
- [ ] **Step 2:** 绑定权重、关节和源顶点，计算并复用变形输出。运行 `cargo test -p falx-runtime` 和浏览器或原生 GPU 回读对照参考值，验证多个实例。
- [ ] Git checkpoint via git-workflow for verified GPU path.

### Task 3: Preview and verification
**Files:**
- Modify: `engine/editor/web/editor_web.rs`, `engine/editor/ui/src/core/editorStore.ts`, `engine/editor/ui/src/panels/InspectorPanel.tsx`, `engine/editor/ui/src/panels/ViewportStage.tsx`, `engine/editor/ui/src/styles/workbench.css`, `engine/tools/browser.test.mjs`
- Modify: `docs/wiki/engine/architecture.md`, `docs/wiki/engine/asset-loading.md`, `docs/wiki/engine/roadmap.md`
**Acceptance:** 按规格在 Pioneer 和小样例验证播放、搜索、挂件、切换、异常与原有预览。
- [ ] **Step 1:** 检查现有单件预览与蒙皮禁用条件，在浏览器用 Pioneer 复现缺少播放入口。
- [ ] **Step 2:** 装配完整模型，接入过滤播放、根位移、时间轴、视口与骨骼树。运行 `npm run editor:typecheck` 和 `cargo test -p falx-editor` 验证。
- [ ] **Step 3:** 运行 `node --test engine/tools/browser.test.mjs` 核对 187 段、Walk 64 段、切换与截图，检查回归并同步 wiki。
- [ ] Git checkpoint via git-workflow for editor, tests and documentation.
