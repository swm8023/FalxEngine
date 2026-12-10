# FalxEngine Small Scene Architecture Implementation Plan

> **For agentic workers:** REQUIRED SKILL: Use implement to execute this plan task-by-task. Respect the handed-off git_state: inherit prepared, otherwise prepare; use git-workflow for checkpoint/finalize. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Deliver the unified directory project architecture, `.meta`/TOML asset pipeline with per-platform lazy BC/ASTC/IBL cooking, multi-`.fpak` runtime loader, componentized ECS + two-bucket incremental RenderScene + indirect-handle GPU cache, four-zone browser editor with Content Browser and Texture/Model/Material editors, and the four-platform `examples/small-scene/` showcase.
**Scope Source:** `docs/scope/2026-12-10-small-scene-architecture.md`
**Architecture:** Authoring projects live as free-layout `assets/` + root `scripts/` (ignored) + `settings/` + `.falx/` cache, with UID-only cross-asset references and Package Path resolution into cooked binary entries. `falx-build` (shared by CLI and browser Wasm) performs pure-Rust glTF/PNG/JPG/HDR import, per-platform lazy BC/ASTC compression, IBL precomputation, and `.fpak` v3 writing. `falx-runtime` loads strictly from mounted cooked caches or multi-`.fpak` sets via `AssetStore` and `GpuResourceCache` indirect handles, syncing `World` ECS to `RenderScene` via automatic `changed_tick` two-bucket (`Transform` / `RenderState`) deltas and rendering `ShadowMap -> ForwardOpaque -> Skybox -> ToneMap`.
**Tech Stack:** Rust 2024 (`falx-runtime`, `falx-build`, `falx-shader-build`, `falx-editor`, `falx-cli`, `falx-web`, `falx-native`, `falx-android`), `wgpu 30.0.1` (WebGPU / DX12 / PC Vulkan / Android Vulkan), WESL + Naga + DXC, zero-bundler modular HTML/CSS/ESM JS + `wasm-bindgen`, Node test runner + Playwright.
**Verification:** `cargo test --workspace --locked`, `cargo fmt --all -- --check`, `cargo clippy --workspace --all-targets --locked -- -D warnings`, `cargo clippy --target wasm32-unknown-unknown -p falx-web -p falx-editor --locked -- -D warnings`, `cargo run -- build`, `npm run test:host`, `npm run test:web-simd`, `npm run test:browser`, `npm run test:vulkan`, `npm run test:android`.

---

### Task 1: Runtime 资产标识、独立运行格式与多 `.fpak` 挂载加载层

**Files:**
- Create: `engine/runtime/fileloader/uid.rs`, `engine/runtime/fileloader/cooked.rs`, `engine/runtime/fileloader/mount.rs`
- Modify: `engine/runtime/fileloader/fileloader.rs`, `engine/runtime/fileloader/assets.rs`, `engine/runtime/fileloader/shader.rs`, `engine/runtime/filesystem/filesystem.rs`, `engine/runtime/foundation/binary.rs`, `engine/runtime/lib.rs`
- Test/Verify: `engine/runtime/fileloader/fileloader.rs`, `engine/runtime/fileloader/mount.rs`, `engine/runtime/fileloader/cooked.rs`

**Acceptance:** `AssetUid` (128-bit UUID) 与逻辑 `PackagePath`（含复合资产点号子路径如 `/assets/arts/hero.body` 和 `/engine/...`）具备完整校验与编解码；Mesh/Texture/IBL/Material/ShaderLib/Animation/Scene 七类运行资源可独立二进制编码并携带依赖图；`FileLoader` 支持 `.fpak` v3 与按优先级挂载多个 `.fpak` 或内存/目录缓存源，按拓扑依赖顺序加载且高优先级覆盖低优先级条目。

- [x] **Step 1:** 在 `engine/runtime/fileloader/` 新增失败单测，覆盖 `AssetUid` 解析与确定性派生、`PackagePath` 合法性与子路径解析、七类运行资源编解码往返、`.fpak` v3 多条目依赖拓扑排序，以及双 `.fpak` 优先级挂载覆盖行为；运行 `cargo test -p falx-runtime fileloader` 确认 RED。
- [x] **Step 2:** 实现 `uid.rs`（`AssetUid`、`PackagePath`、`ResourceKind`、`AssetIndex`）与 `cooked.rs`（`MeshAsset`、`SubMesh`、`TextureAsset`、`CookedPixelFormat`、`SamplerConfig`、`IblAsset`、`MaterialAsset`、`AnimationClipAsset`、`SceneAsset`、`SceneEntityData`、`ComponentData`）。
- [x] **Step 3:** 升级 `fileloader.rs` 与 `mount.rs` 实现 `.fpak` v3 编解码（带 `PackagePath -> AssetUid` 清单区、每条目 `AssetUid`/`ResourceKind`/`content_hash`/`dependencies`、放宽单条目上限至 128 MiB）及多源优先挂载表 `MultiMountLoader`；在 `filesystem.rs` 扩展目录枚举/删除/写入支持。
- [x] **Step 4:** 运行 `cargo test -p falx-runtime --locked` 确认全部 GREEN 且无 clippy 警告，提交 Task 1 的 `git-workflow checkpoint`。

---

### Task 2: 工程目录架构、`.meta` 规则、外部资源导入与分平台 Lazy Cooker

**Files:**
- Create: `engine/tools/resource-build/project.rs`, `engine/tools/resource-build/meta.rs`, `engine/tools/resource-build/registry.rs`, `engine/tools/resource-build/import_gltf.rs`, `engine/tools/resource-build/import_texture.rs`, `engine/tools/resource-build/compress.rs`, `engine/tools/resource-build/ibl.rs`, `engine/tools/resource-build/cook.rs`, `engine/tools/resource-build/pak.rs`
- Modify: `engine/tools/resource-build/Cargo.toml`, `engine/tools/resource-build/resource_build.rs`, `Cargo.toml`, `Cargo.lock`
- Test/Verify: `engine/tools/resource-build/cook.rs`, `engine/tools/resource-build/compress.rs`, `engine/tools/resource-build/import_gltf.rs`, `engine/tools/resource-build/pak.rs`

**Acceptance:** 支持 Unity 风格目录工程（`project.toml`、`assets/` 自由目录、`scripts/` 自动忽略、`settings/`、`.falx/`）；原生 TOML 资产不生成 `.meta`，外部源资源（`.png`/`.jpg`/`.hdr`/`.glb`/`.gltf`）自动生成含稳定 `AssetUid`、分平台压缩规则与多子资产（`hero.body` / `hero.idle`）的 `.meta`；纯 Rust 实现 PNG/JPG/HDR 解码、Mipmap 生成、BC1/BC3/BC4/BC5/BC7 与 ASTC 4×4/6×6 块压缩、IBL 离线预计算、glTF/GLB 导入与切线生成；按 `(source_hash, platform_rule_hash)` 在 `.falx/cache/<platform>/` 执行按平台 Lazy Cook 并可拆包写出单个或多个 `.fpak` v3；同时支持编译至 `wasm32-unknown-unknown`。

- [x] **Step 1:** 在 `engine/tools/resource-build/` 编写失败单测：目录扫描忽略 `scripts/` 与 `.falx/`、原生 TOML 不建 `.meta` 而外部源自动建 `.meta`、移动源文件+`.meta` 后 UID 引用不断链、BC1/BC3/BC4/BC5/BC7 与 ASTC 4×4/6×6 编码-解码精度校验、glTF/GLB 多子网格与 TRS 动画导入、HDR→IBL 预计算、按平台 Lazy Cook 命中与规则变更单平台失效、以及多 `.fpak` 写包与 `FileLoader` 联合加载；运行 `cargo test -p falx-build` 确认 RED。
- [x] **Step 2:** 更新 `engine/tools/resource-build/Cargo.toml` 引入纯 Rust 依赖（复用 `png`、`serde`、`serde_json`、`toml`、`glam`，按需引入纯 Rust JPEG 解码器 `zune-jpeg` 并锁定 `Cargo.lock`），实现 `project.rs`、`meta.rs` 与 `registry.rs`。
- [x] **Step 3:** 实现 `import_gltf.rs`（节点树、多子网格、切线计算、局部 AABB、内嵌材质/贴图、TRS 关键帧动画及子资产声明/提取/材质槽重定向）、`import_texture.rs`（PNG/JPG/HDR 解码与 Mipmap 生成）、`compress.rs`（BC1/BC3/BC4/BC5/BC7 & ASTC 4×4/6×6 纯 Rust 块编码器）和 `ibl.rs`（Equirectangular→Skybox CubeMap、Irradiance CubeMap、GGX Prefilter Mip 链、BRDF LUT）。
- [x] **Step 4:** 实现 `cook.rs`（`.falx/cache/<platform>/` 内容寻址按平台 Lazy Cooker）与 `pak.rs`（多 `.fpak` v3 分包写出器），运行 `cargo test -p falx-build` 和 `cargo check --target wasm32-unknown-unknown -p falx-build` 确认 GREEN，提交 Task 2 的 `git-workflow checkpoint`。

---

### Task 3: RHI 扩展与内置 PBR / Shadow / Skybox / ToneMap Shader 管线

**Files:**
- Modify: `engine/runtime/rhi/api/gfx.rs`, `engine/runtime/rhi/api/gpu.rs`, `engine/runtime/rhi/wgpu/wgpu_device.rs`, `engine/runtime/rhi/wgpu/gpu_device.rs`
- Create: `engine/assets/shaders/shadow.shader.toml`, `engine/assets/shaders/shadow.wesl`, `engine/assets/shaders/skybox.shader.toml`, `engine/assets/shaders/skybox.wesl`
- Modify: `engine/assets/shaders/lit.shader.toml`, `engine/assets/shaders/lit.wesl`, `engine/assets/shaders/pbr_lighting.wesl`, `engine/assets/shaders/tone-map.shader.toml`, `engine/assets/shaders/tone_map.wesl`, `engine/tools/shader-build/assets.rs`, `engine/tools/shader-build/assets/reflection.rs`, `engine/tools/shader-build/assets/source.rs`, `engine/tools/shader-build/assets/native.rs`, `engine/tools/shader-build/assets/tests.rs`
- Test/Verify: `engine/runtime/rhi/api/gpu.rs`, `engine/tools/shader-build/assets/tests.rs`

**Acceptance:** RHI 支持 BC1/BC3/BC4/BC5/BC7 与 ASTC 4×4/6×6 压缩纹理格式、`Depth32Float`、CubeMap 纹理与视图、`SamplerDesc`（Wrap/Filter/Mipmap/Comparison）、`DepthTexture2D`、`ComparisonSampler`、`TextureCube`、按 Mip/Layer 分块上传、深度专用管线（空颜色附件）及适配器压缩特性查询与启用；内置 `lit`、`shadow`、`skybox`、`tone-map` WESL 着色器可为 Web（WGSL）、DX12（SM6 DXIL）和 Vulkan/Android（SPIR-V）通过编译与反射校验。

- [x] **Step 1:** 在 `engine/tools/shader-build/assets/tests.rs` 与 `engine/runtime/rhi/` 补充失败测试，验证新压缩格式字节步长与块尺寸校验、`SamplerDesc` 与 Cube/Depth 绑定布局、以及 `lit`（48B 含切线顶点、5 PBR 贴图 + 多光源 + 阴影 + IBL）、`shadow`、`skybox`、`tone-map` 在 Web/SPIR-V/DXIL 下的反射与编译；运行 `cargo test -p falx-shader-build -p falx-runtime rhi` 确认 RED。
- [x] **Step 2:** 扩展 `gfx.rs`、`gpu.rs`、`wgpu_device.rs` 与 `gpu_device.rs`，实现压缩纹理格式映射、设备按适配器能力请求 `TEXTURE_COMPRESSION_BC` / `TEXTURE_COMPRESSION_ASTC`、CubeMap 与深度采样绑定、自定义采样器、Mip/Layer 上传及深度专用 PSO 缓存。
- [x] **Step 3:** 升级 `lit.wesl`、`pbr_lighting.wesl`、`tone_map.wesl` 并新增 `shadow.wesl`、`skybox.wesl` 及其 `.shader.toml` 清单；同步更新 `falx-shader-build` 对 `texture_cube`、`texture_depth_2d`、`sampler_comparison`、`shadow_depth` 与 `skybox` Pass 角色以及 48B 顶点布局的反射校验。
- [x] **Step 4:** 运行 `cargo test -p falx-shader-build -p falx-runtime --locked`（并在有 DXC 时运行 ignored DX12 测试）确认 GREEN，提交 Task 3 的 `git-workflow checkpoint`。

---

### Task 4: 场景层组件化、自动变更检测两桶同步与间接句柄 GPU 渲染层

**Files:**
- Create: `engine/runtime/scene/assets.rs`, `engine/runtime/scene/hierarchy.rs`, `engine/runtime/scene/animation.rs`, `engine/runtime/render/cache.rs`, `engine/runtime/render/sync.rs`
- Modify: `engine/runtime/ecs/ecs.rs`, `engine/runtime/scene/scene.rs`, `engine/runtime/application/application.rs`, `engine/runtime/application/browser.rs`, `engine/runtime/render/render.rs`, `engine/runtime/render/frame.rs`, `engine/runtime/render/pbr.rs`, `engine/runtime/render/pbr_renderer.rs`, `engine/runtime/render/graphics.rs`
- Test/Verify: `engine/runtime/ecs/ecs.rs`, `engine/runtime/scene/scene.rs`, `engine/runtime/render/render.rs`, `engine/runtime/application/application.rs`

**Acceptance:** `SparseSet<T>` 在 `insert`/`get_mut` 自动更新 `changed_tick` 并记录组件移除；`World` 支持 `Name`、`LocalTransform`/`WorldTransform`、`Hierarchy`、`MeshRenderer`、`Light`（方向/点/聚光）、`Camera`、`Environment`、`TransformAnimator`，完全移除 `Application` 外挂材质表与 `Legacy` 管线；`World -> RenderScene` 仅通过 `Transform` 与 `RenderState` 两桶 `SceneDelta` 同步；`AssetStore` 与 `GpuResourceCache` 支持间接句柄原地热替换而不标脏任何场景实体；`RenderGraph` 完整调度 `ShadowMapPass -> ForwardOpaquePass -> SkyboxPass -> ToneMapPass`。

- [x] **Step 1:** 在 `ecs.rs`、`scene.rs`、`render.rs`、`application.rs` 编写失败单测：验证 `SparseSet` 自动 tick 与移除事件、父子层级脏子树传播、TRS 关键帧动画采样、仅动变换时 `SceneDelta` 只含 Transform 桶而无 RenderState 桶、原地替换材质/贴图句柄内容后零场景脏事件且渲染代理读取最新资产，以及 `RenderGraph` 四 Pass 拓扑顺序；运行 `cargo test -p falx-runtime` 确认 RED。
- [x] **Step 2:** 实现 `ecs.rs` 自动变更检测与移除记录；实现 `scene/assets.rs`（`AssetHandle<T>`、`AssetStore` 原地热替换）、`scene/hierarchy.rs`、`scene/animation.rs` 与组件化 `World`；清理 `Legacy` 管线与 `Application` 外部材质表。
- [x] **Step 3:** 实现 `render/sync.rs`（两桶 `SceneDelta` 与持久 `RenderScene` 代理）、`render/cache.rs`（按间接句柄槽位常驻与原地热替换的 `GpuMesh`/`GpuTexture`/`GpuIbl`/`GpuMaterial` 池，含适配器压缩格式回退）、重构 `pbr_renderer.rs` 支持 `ShadowMapPass`、`ForwardOpaquePass`（多光源 + 5 通道 PBR + PCF 阴影 + IBL）、`SkyboxPass`、`ToneMapPass` 及多活跃 `GameView` 预览目标。
- [x] **Step 4:** 运行 `cargo test -p falx-runtime --locked` 和 `cargo clippy --target wasm32-unknown-unknown -p falx-runtime --features wgpu-backend --locked -- -D warnings` 确认 GREEN，提交 Task 4 的 `git-workflow checkpoint`。

---

### Task 5: 目录式编辑器服务、资源浏览器与贴图/模型/材质独立资产编辑器

**Files:**
- Create: `engine/editor/workspace/workspace.rs`, `engine/editor/workspace/asset_ops.rs`, `engine/editor/preview/preview.rs`, `engine/editor/ui/modules/storage.js`, `engine/editor/ui/modules/content-browser.js`, `engine/editor/ui/modules/hierarchy.js`, `engine/editor/ui/modules/inspector.js`, `engine/editor/ui/modules/asset-tabs.js`
- Modify: `engine/editor/Cargo.toml`, `engine/editor/lib.rs`, `engine/editor/project/project.rs`, `engine/editor/service/editor_service.rs`, `engine/editor/web/editor_web.rs`, `engine/editor/ui/index.html`, `engine/editor/ui/editor.css`, `engine/editor/ui/editor.js`, `engine/launchers/web/host/file-system.js`, `engine/launchers/web/host/engine.js`
- Test/Verify: `engine/editor/service/editor_service.rs`, `engine/editor/workspace/workspace.rs`

**Acceptance:** 彻底移除旧单文件 `project.falx`（v1/v2），实现目录式工程服务（本地授权目录 / OPFS 临时工程 / HTTP 清单与条件 PUT 单文件写回 / 工程 ZIP 导入导出）；浏览器编辑器呈现四区工作台，底部资源浏览器仅浏览 `assets/` 自由目录树、支持导入 `.glb`/`.png`/`.jpg`/`.hdr`、创建/移动/重命名/删除（移动不断链）与拖拽装配；中间多标签区复用共享 WebGPU 后端提供主场景视口与贴图（通道/Mip/分平台 `.meta` 规则编辑并 Lazy Re-cook）、模型（3D/线框/法线/包围盒/动画预览/子资产/材质槽重定向与提取）、材质（3D 球/立方体预览与 PBR 实时联动）独立标签页。

- [ ] **Step 1:** 在 `engine/editor/` 编写失败单测，覆盖目录式工程打开/保存/未保存脏状态、外部资源导入生成 `.meta` 与注册、移动/重命名资产保持 UID 不断链、模型子资产材质槽重定向与提取、贴图 `.meta` 平台规则修改触发 Lazy Re-cook 与句柄原地刷新、以及场景层级/光源/环境/动画事务与撤销重做；运行 `cargo test -p falx-editor` 确认 RED。
- [ ] **Step 2:** 实现 `engine/editor/workspace/`、`project.rs`、`service/editor_service.rs`、`preview/preview.rs`（管理主场景与贴图/模型/材质预览 `World`/`GameView` 共享 `AssetStore`/`GpuResourceCache`）及 `editor_web.rs` Wasm 导出接口；更新 `file-system.js` 与 `engine.js` 支持目录树枚举/单文件读写、OPFS、HTTP 目录清单与条件 PUT、ZIP 导入导出。
- [ ] **Step 3:** 重构 `engine/editor/ui/` 为零打包模块化原生 ESM 四区工作台（`index.html`、`editor.css`、`editor.js` 与 `modules/` 下的存储、场景树、资源浏览器、上下文 Inspector、多标签资产编辑器模块），实现拖拽导入、拖拽挂载场景/材质/贴图与贴图通道/Mip、模型线框/动画、材质实时预览交互。
- [ ] **Step 4:** 运行 `cargo test -p falx-editor --locked` 与 `cargo clippy --target wasm32-unknown-unknown -p falx-editor --locked -- -D warnings` 确认 GREEN，提交 Task 5 的 `git-workflow checkpoint`。

---

### Task 6: CLI、四端启动器、样例迁移与 `examples/small-scene/` 基准场景

**Files:**
- Create: `examples/small-scene/project.toml`, `examples/small-scene/settings/render.toml`, `examples/small-scene/scripts/README.txt`, `examples/small-scene/assets/scenes/main.scene.toml`, `examples/small-scene/assets/materials/*.material.toml`, `examples/small-scene/assets/models/*.glb`, `examples/small-scene/assets/models/*.glb.meta`, `examples/small-scene/assets/textures/*.png`, `examples/small-scene/assets/textures/*.png.meta`, `examples/small-scene/assets/env/studio.hdr`, `examples/small-scene/assets/env/studio.hdr.meta`
- Modify: `engine/tools/cli/cli.rs`, `engine/tools/cli/project_assets.rs`, `engine/tools/cli/export.rs`, `engine/tools/cli/web_build.rs`, `engine/tools/cli/android_build.rs`, `engine/launchers/web/web_launcher.rs`, `engine/launchers/web/host/index.html`, `engine/launchers/native/native_launcher.rs`, `engine/launchers/native/build.rs`, `engine/launchers/android/android_launcher.rs`, `engine/launchers/android/build.rs`, `examples/pbr/*`
- Test/Verify: `engine/tools/cli/cli.rs`, `engine/tools/cli/export.rs`

**Acceptance:** CLI 支持直接操作目录工程（`editor`、`build`、`serve`、`cook`、`pack` 多 `.fpak`、`inspect`、`export --platform <web|dx12|vulkan|android>`），编辑器同源导出 API 与 CLI 共用构建逻辑；Web、Windows DX12、Windows PC Vulkan 与 Android Vulkan 启动器均通过多 `.fpak` `FileLoader` 挂载并驱动新前向 PBR 管线；`examples/pbr/` 迁移为新目录格式，`examples/small-scene/` 包含静态多子网格 glTF 模型、完整 5 通道 PBR 贴图、方向光阴影、点/聚光灯、HDRI/IBL 天空盒与 TRS 变换动画并可在四端运行。

- [ ] **Step 1:** 在 `engine/tools/cli/` 更新失败测试，验证目录工程 `inspect`、`pack` 多 `.fpak` 输出与 `export` 校验（含缺失目录与非法目标失败保护）；运行 `cargo test -p falx-cli` 确认 RED。
- [ ] **Step 2:** 更新 `cli.rs`、`project_assets.rs`、`export.rs`、`web_build.rs`、`android_build.rs` 切换至目录工程、按平台 Lazy Cook、多 `.fpak` v3 与新内置 Shader（`lit`/`shadow`/`skybox`/`tone-map`）离线编译嵌入，同时移除旧 `project.falx` 逻辑与更新同源 HTTP 目录/ZIP 导出 API。
- [ ] **Step 3:** 更新 `falx-web`、`falx-native`（DX12 + PC Vulkan 三线程）和 `falx-android`（ARM64 Vulkan）启动器以挂载 `.fpak` v3 集合并驱动新 `AssetStore` + `PbrRenderer`（保留 `--verify-gpu` / `?verifyGpu=1` 图形回归验证）。
- [ ] **Step 4:** 迁移 `examples/pbr/` 并生成确定性、版权洁净的小型 3D 展示场景 `examples/small-scene/`（程序化构建包含多子网格/多材质/法线切线/UV 与 TRS 动画的 `.glb`、多通道 PBR `.png` 贴图与工作室 `.hdr` 环境图及对应 `.meta`/TOML 资产），运行 `cargo test --workspace --locked` 和 `cargo run -- build` 确认 GREEN，提交 Task 6 的 `git-workflow checkpoint`。

---

### Task 7: 全量自动化测试迁移、四端验证与 Wiki 同步

**Files:**
- Modify: `engine/tools/cli.test.mjs`, `engine/tools/host.test.mjs`, `engine/tools/browser.test.mjs`, `engine/tools/pc-vulkan.test.mjs`, `engine/tools/android.test.mjs`, `engine/tools/native-window-test.ps1`, `README.md`, `docs/wiki/engine/architecture.md`, `docs/wiki/engine/roadmap.md`, `docs/wiki/engine/engine.md`
- Test/Verify: 仓库完整检查命令（Rust、Wasm、Host、SIMD、Browser/DX12、PC Vulkan、Android）

**Acceptance:** 所有自动化测试升级至新目录式工程、多 `.fpak`、分平台压缩与 `examples/small-scene/` 基准并全量通过；浏览器、Windows DX12、Windows PC Vulkan 实测渲染均呈现阴影、IBL 反射、贴图材质与动画，Android APK 通过 16 KiB 对齐与签名校验；`docs/wiki/engine/` 与 `README.md` 同步反映最终实现并通过 `git-workflow finalize`。

- [ ] **Step 1:** 更新 `cli.test.mjs`、`host.test.mjs`、`browser.test.mjs`、`pc-vulkan.test.mjs`、`android.test.mjs`、`native-window-test.ps1`，覆盖目录工程/HTTP 清单读写、资产浏览器导入/移动不断链、贴图/模型/材质独立标签页编辑与热更新、分平台 BC/ASTC 压缩核查、多 `.fpak` 挂载与 `examples/small-scene/` 四端导出运行。
- [ ] **Step 2:** 运行全量验证套件：`cargo test --workspace --locked`、`cargo fmt --all -- --check`、`cargo clippy --workspace --all-targets --locked -- -D warnings`、`cargo clippy --target wasm32-unknown-unknown -p falx-web -p falx-editor --locked -- -D warnings`、`cargo run -- build`、`npm run test:host`、`npm run test:web-simd`、`npm run test:browser`、`npm run test:vulkan`、`npm run test:android`；修复所有暴露问题直至全绿。
- [ ] **Step 3:** 对照最终实现更新 `docs/wiki/engine/architecture.md`、`docs/wiki/engine/roadmap.md`、`docs/wiki/engine/engine.md` 与 `README.md`，记录逐项验收结果与证据。
- [ ] **Step 4:** 提交 Task 7 的 `git-workflow checkpoint` 并在全部验收通过后执行 `git-workflow finalize`。
