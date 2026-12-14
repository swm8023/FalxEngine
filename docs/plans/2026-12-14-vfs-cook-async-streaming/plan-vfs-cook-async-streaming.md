# VFS 路由、Cook 磁盘缓存与三端统一异步加载改造 Implementation Plan

> **For agentic workers:** REQUIRED SKILL: Use implement to execute this plan task-by-task. Respect the handed-off git_state: inherit prepared, otherwise prepare; use git-workflow for checkpoint/finalize. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** 建立基于 VFS 路径路由、按 UID 磁盘懒 Cook 缓存（`.falx/cache/<platform>/<uid>.fcook`）与三端统一异步流式加载器的资产系统，彻底移除 `.falx/manifest.json` 与前端原图读取，覆盖纯 Web 单项目编辑器、自带独立 Server 的 `.fpak` Web 发布与本地 `.fpak` Native/Android 发布。

**Scope Source:** `docs/scope/2026-12-14-vfs-cook-async-streaming.md`

**Architecture:** `falx-build` 通过 `WorkspaceStore` 解耦内存全量映射实现磁盘按需 `DiskCooker`（严格区分平台默认压缩格式与 `.meta` 显式覆写、自动对齐压缩块尺寸、原子落盘 `.falx/cache/<platform>/<uid>.fcook` + `index.json`）；`falx-runtime` 提供 `VfsRouter`、`CookedAsset::decode_auto`、`CacheDirectoryMount`、`AsyncAssetStreamer`（含可插拔 `LoadPolicy` 接口，本阶段默认 `LoadAllAsyncPolicy`）及缺 Mesh 跳过绘制容错；服务端分为单项目 `ProjectServer`（`LazyCookVfs` + 单飞去重 + 全托管 `/api/*`）与独立轻量 `falx-web-server`（`PakSliceVfs` 切片映射 `*.fpak`），使 Web 编辑器与 Web 发布共享完全一致的 `/.falx/cache/web/<uid>.fcook` 异步加载协议，Native/Android 启动器同步接入后台 I/O 异步流式加载。

**Tech Stack:** Rust 2024 (`falx-build`, `falx-runtime`, `falx-editor`, `falx-cli`, `falx-web-server`, `falx-native`, `falx-android`), WebGPU / Wasm (`wasm-bindgen`), React 19 + TypeScript + Vite + Zustand, Node.js test runner + Playwright.

**Verification:** `cargo test --workspace`, `cargo check --target wasm32-unknown-unknown -p falx-editor -p falx-web-launcher`, `cargo run -- build`, `node --test engine/tools/host.test.mjs engine/tools/browser.test.mjs`, Native DX12 `export` + `--verify-offscreen`, 以及 `examples/college-office`（超 256 MiB 工程）后端启动、按 UID 懒 Cook 与缓存命中验证。

---

### Task 1: 重构 `falx-build` — `.meta` 默认/覆写分离、块尺寸对齐与磁盘按需 `DiskCooker`

**Files:**
- Create: `engine/tools/resource-build/store.rs`
- Modify: `engine/tools/resource-build/resource_build.rs`
- Modify: `engine/tools/resource-build/meta.rs`
- Modify: `engine/tools/resource-build/import_texture.rs`
- Modify: `engine/tools/resource-build/registry.rs`
- Modify: `engine/tools/resource-build/cook.rs`
- Modify: `engine/tools/resource-build/pak.rs`
- Test/Verify: `cargo test -p falx-build`

**Acceptance:** 自动生成的贴图 `.meta` 保持 `platforms` 为空；缺失目标平台规则时按平台默认压缩格式（Web 默认法线 `bc5_rg_unorm`、其余 `bc7_rgba_unorm(_srgb)`）Cook 且不回写 `.meta`；显式声明 `rgba8_unorm*` 的 `.meta` 严格按 `rgba8` Cook；块压缩贴图自动规整宽高为块尺寸整数倍；`DiskWorkspaceStore` + `DiskCooker` 不受 256 MiB 限制且按 `.falx/cache/<platform>/<uid>.fcook` + `index.json` 原子读写与精确失效。

- [x] **Step 1:** 在 `engine/tools/resource-build/meta.rs`、`import_texture.rs`、`cook.rs` 新增失败单元测试（RED）：覆盖空 `platforms` 默认 `.meta` 生成、Web 缺失规则默认 BC7/BC5 而不回写 `.meta`、显式 `rgba8_unorm` 严格保留、非 4×4 尺寸（如 1619×1003）块压缩自动对齐 4 的倍数、`DiskWorkspaceStore` 流式哈希与 `.falx/cache/<platform>/<uid>.fcook` + `index.json` 命中/失效行为；运行 `cargo test -p falx-build` 确认因新接口缺失而失败。
- [x] **Step 2:** 实现 `engine/tools/resource-build/store.rs`（`WorkspaceStore` trait、`DiskWorkspaceStore` 流式 SHA-256 与同目录临时文件原子写入、`MemoryWorkspaceStore`）并在 `resource_build.rs` 导出。
- [x] **Step 3:** 更新 `engine/tools/resource-build/meta.rs` 与 `import_texture.rs`：`TextureMeta::default_for_name` 返回空 `platforms`；新增 `EffectiveTextureRule { format, max_size, is_override }` 与 `effective_rule_for_source(platform, source_path)`（Web 默认 `bc5_rg_unorm` / `bc7_rgba_unorm(_srgb)`，PC `bc5`/`bc7`，Android `astc4x4`）；`platform_rule_hash` 基于生效规则计算；`cook_texture_2d` 对块压缩格式按 `(bw, bh)` 对齐基础宽高并保留显式 `rgba8` 路径。
- [x] **Step 4:** 重构 `engine/tools/resource-build/registry.rs`、`cook.rs`、`pak.rs`：新增 `scan_store`、`CacheIndex`（`.falx/cache/<platform>/index.json`）、`DiskCooker`（读写 `.falx/cache/<platform>/<uid>.fcook` 与新鲜度校验）及 `build_paks_v3_from_store`，同时保留内存版包装接口兼容既有单测。
- [x] **Step 5:** 运行 `cargo test -p falx-build`，验证全部新旧测试通过（GREEN）并无编译警告。
- [x] **Step 6:** Git checkpoint via `git-workflow`（仅提交 Task 1 文件）；记录 commit hash + subject。

### Task 2: 升级 `falx-runtime` — `VfsRouter`、自描述解码、统一异步流式加载器、跨机 HTTP 路由与缺 Mesh 跳过绘制

**Files:**
- Create: `engine/runtime/fileloader/streamer.rs`
- Modify: `engine/runtime/filesystem/filesystem.rs`
- Modify: `engine/runtime/fileloader/fileloader.rs`
- Modify: `engine/runtime/fileloader/cooked.rs`
- Modify: `engine/runtime/fileloader/mount.rs`
- Modify: `engine/runtime/platform/http_server.rs`
- Modify: `engine/runtime/render/cache.rs`
- Modify: `engine/runtime/render/features/forward/queue.rs`
- Modify: `engine/runtime/render/features/forward/forward.rs`
- Modify: `engine/runtime/render/features/forward/setup.rs`
- Modify: `engine/runtime/render/pipeline/pipeline.rs`
- Test/Verify: `cargo test -p falx-runtime`

**Acceptance:** `VfsRouter` 按最长前缀正确分发文件请求；`CookedAsset::decode_auto` 按 8 字节魔数准确识别全部 6 种二进制 Cooked 资产；`CacheDirectoryMount` 按 `.falx/cache/<platform>/<uid>.fcook` 读取；`AsyncAssetStreamer` + `LoadAllAsyncPolicy` 自动发现依赖并支持代际取消与收敛状态；未加载 `MeshAsset` 的实体跳过绘制不产生占位立方体；`StaticServer` 支持任意 `host:port` 绑定、多方法路由与基于实际 `Host` 的跨机同源校验。

- [x] **Step 1:** 在 `filesystem.rs`、`cooked.rs`、`mount.rs`、`streamer.rs`、`http_server.rs` 与渲染测试中新增失败测试（RED）：覆盖 `VfsRouter` 前缀路由与越界拦截、`decode_auto` 全资产类型魔数识别、`CacheDirectoryMount` 按 UID 拉取、`AsyncAssetStreamer` 依赖拓扑发现/优先级/代际取消/失败隔离、未驻留 Mesh 实体零绘制并在 `upsert_mesh` 后立即产出绘制、以及 `StaticServer` 非 loopback `Host` 同源校验与自定义 `GET/PUT/DELETE` 路由；运行 `cargo test -p falx-runtime` 确认失败。
- [x] **Step 2:** 实现 `VfsRouter`（`engine/runtime/filesystem/filesystem.rs`）、`CookedAsset::decode_auto`（`cooked.rs`）、`CacheDirectoryMount<F>`（`mount.rs`）与 `AsyncAssetStreamer` + `LoadPolicy` / `LoadAllAsyncPolicy`（`streamer.rs` & `fileloader.rs`）。
- [x] **Step 3:** 更新 `engine/runtime/render/cache.rs`（新增 `try_shared_mesh` 返回 `Option`）与 `queue.rs` / `forward.rs` / `setup.rs` / `pipeline.rs`（`ViewQueue::meshes` 改为 `Vec<Option<PreparedMesh>>`，未就绪 Mesh 跳过收集、阴影投射与前向绘制）。
- [x] **Step 4:** 升级 `engine/runtime/platform/http_server.rs`：支持 `bind_addr(host, port)`、`HttpRequest` / `HttpResponse` 通用路由处理器（`GET`/`HEAD`/`POST`/`PUT`/`DELETE`、自定义响应头/ETag/Cache-Control）、基于请求实际 `Host` 的跨机同源校验。
- [x] **Step 5:** 运行 `cargo test -p falx-runtime`，验证全部单元测试与渲染管线回归测试通过（GREEN）。
- [x] **Step 6:** Git checkpoint via `git-workflow`（仅提交 Task 2 文件）；记录 commit hash + subject。

### Task 3: 实现独立 Web 发布服务端 `falx-web-server` 与 `falx-cli` 单项目后端 Server 及新 Web 导出

**Files:**
- Create: `engine/launchers/web-server/Cargo.toml`
- Create: `engine/launchers/web-server/web_server.rs`
- Create: `engine/tools/cli/project_server.rs`
- Modify: `Cargo.toml`
- Modify: `engine/tools/cli/cli.rs`
- Modify: `engine/tools/cli/project_assets.rs`
- Modify: `engine/tools/cli/editor_dev.rs`
- Modify: `engine/tools/cli/export.rs`
- Modify: `engine/tools/cli/web_build.rs`
- Modify: `engine/editor/ui/vite.config.ts`
- Modify: `engine/editor/ui/dev.mjs`
- Test/Verify: `cargo test -p falx-cli -p falx-web-server`

**Acceptance:** `falx-cli editor` 与 `falx-cli serve` 均支持单项目 `--project <dir>`、`--host`（默认 `0.0.0.0`）、`--port`、`--read-only`；启动自动扫描补齐空 `platforms` `.meta` 与 `.falx/registry.json`，彻底移除 `.falx/manifest.json` 写出与 256 MiB 限制；`LazyCookVfs` 按 `(platform, uid)` 单飞懒 Cook 落盘 `.falx/cache/<platform>/<uid>.fcook` 并拒绝访问 `/assets/*` 原文件；全套 `/api/*` 与 `/.falx/thumbnails/<uid>.png` 闭环可用；`export --platform web` 打包 `falx-web-server` + `*.fpak` v3 + `paks.json` + `boot.json` + `shaders.fshader` + 静态前端，独立启服后经 `PakSliceVfs` 透明提供 `/.falx/cache/web/<uid>.fcook`。

- [ ] **Step 1:** 创建 `engine/launchers/web-server/` crate 并加入根 `Cargo.toml`；在 `web_server.rs` 与 `project_server.rs` 编写集成测试（RED），覆盖 `PakSliceVfs` 切片提供 `/.falx/cache/web/<uid>.fcook`、`LazyCookVfs` 单飞并发去重与二次命中磁盘缓存、拒绝 `/assets/*.png` 原图访问、`--read-only` 返回 `403`、`bootstrap`/`inspect`/`PUT files`/`import`/`rescan`/`export`/`archive.zip` 全接口以及单文件流式加载无 256 MiB 上限。
- [ ] **Step 2:** 实现 `engine/launchers/web-server/web_server.rs`（仅依赖 `falx-runtime`：解析 `--directory`/`--host`/`--port`，挂载 `paks.json`/`*.fpak`，经 `PakSliceVfs` 响应 `/.falx/cache/web/<uid>.fcook`、`boot.json`、`shaders.fshader` 与静态前端）。
- [ ] **Step 3:** 实现 `engine/tools/cli/project_server.rs`（`ProjectServer`、`CookService` 单飞去重、后端缩略图生成缓存 `.falx/thumbnails/<uid>.png`、贴图 Mip 检查与 `effective_format`/`is_override`、模型检查与子资产提取、增量保存与缓存失效、原图上传导入、磁盘直接 Shader 编译/导出/ZIP 打包，并禁止原图静态路由）。
- [ ] **Step 4:** 重构 `project_assets.rs`（切换到 `DiskWorkspaceStore`/`DiskCooker` 并移除 `MAX_PROJECT_BYTES` 与 `.falx/manifest.json` 写出）、`export.rs`（Web 导出装配 `falx-web-server` + `*.fpak` + `paks.json` + `boot.json` + `shaders.fshader` + Web Player）、`editor_dev.rs`、`cli.rs`、`web_build.rs`、`vite.config.ts`、`dev.mjs`（支持 `--project`/`--host`/`--port`/`--read-only` 与 `/.falx/*` + `/api/*` 代理）。
- [ ] **Step 5:** 运行 `cargo test -p falx-cli -p falx-web-server`，验证全部服务端与导出测试通过（GREEN）。
- [ ] **Step 6:** Git checkpoint via `git-workflow`（仅提交 Task 3 文件）；记录 commit hash + subject。

### Task 4: 重构 `falx-editor`、Web 编辑器 UI 与 Web Player 统一异步流式加载

**Files:**
- Delete: `engine/editor/ui/src/core/previewTexture.worker.ts`
- Modify: `engine/editor/project/project.rs`
- Modify: `engine/editor/asset_ops.rs`
- Modify: `engine/editor/service/editor_service.rs`
- Modify: `engine/editor/web/editor_web.rs`
- Modify: `engine/editor/viewport.rs`
- Modify: `engine/runtime/application/browser.rs`
- Modify: `engine/launchers/web/host/file-system.js`
- Modify: `engine/launchers/web/host/engine.js`
- Modify: `engine/launchers/web/host/index.html`
- Modify: `engine/editor/ui/src/core/projectStorage.ts`
- Modify: `engine/editor/ui/src/core/wasmBridge.ts`
- Modify: `engine/editor/ui/src/core/engineBridge.ts`
- Modify: `engine/editor/ui/src/core/mockBridge.ts`
- Modify: `engine/editor/ui/src/core/types.ts`
- Modify: `engine/editor/ui/src/core/thumbnailPipeline.ts`
- Modify: `engine/editor/ui/src/shell/HeaderBar.tsx`
- Modify: `engine/editor/ui/src/dialogs/ProjectDialogs.tsx`
- Modify: `engine/editor/ui/src/App.tsx`
- Modify: `engine/editor/ui/src/panels/InspectorPanel.tsx`
- Modify: `engine/editor/ui/src/panels/TextureEditorView.tsx`
- Modify: `engine/editor/ui/src/panels/ContentBrowserPanel.tsx`
- Modify: `engine/editor/ui/src/panels/ExtensionPanels.tsx`
- Test/Verify: `cargo test -p falx-editor`, `cargo check --target wasm32-unknown-unknown -p falx-editor -p falx-web-launcher`, `cargo run -- build`

**Acceptance:** Web 编辑器与 Web Player 均零请求原图与 `.falx/manifest.json`，统一从 `/.falx/cache/web/<uid>.fcook` 异步拉取 Cooked 资产并边到达边渲染；UI 移除本地目录/ZIP/HTTP/新建入口，状态栏展示加载进度与只读态；贴图检查器明确区分“平台默认”与“显式覆写”并支持覆写与恢复默认触发后端重压热更；Wasm 与前端生产构建零报错。

- [ ] **Step 1:** 在 `engine/editor` 新增针对无原图轻量 `DirectoryProject::from_bootstrap` 与 `apply_cooked_asset` 依赖发现/热更新的 Rust 单测（RED），运行 `cargo test -p falx-editor` 确认失败。
- [ ] **Step 2:** 更新 `engine/editor/{project/project.rs,asset_ops.rs,service/editor_service.rs,web/editor_web.rs,viewport.rs}`：支持仅加载轻量文本文件 + `AssetRegistry` 的引导模式；移除 `editor_texture_source`、`editor_cook_web_texture`、`editor_manifest_json`；新增 `editor_open_bootstrap`、`editor_apply_cooked_asset(uid, bytes)`（经 `CookedAsset::decode_auto` 解码热更新并返回下游依赖 UID 列表）及 `editor_pending_scene_deps()`；拾取/轮廓安全跳过未到达的网格。
- [ ] **Step 3:** 更新 `engine/runtime/application/browser.rs` 与 `engine/launchers/web/host/{file-system.js,engine.js,index.html}`：移除 `readManifest` 与浏览器本地目录读取，Web Player 改为读取 `boot.json` + `shaders.fshader` 后通过 `CacheDirectoryMount<HttpFileSystem>` + `AsyncAssetStreamer` 按 UID 异步拉取 `/.falx/cache/web/<uid>.fcook`，并在 canvas 上暴露 `assetsSettled` / `pendingAssets`。
- [ ] **Step 4:** 删除 `previewTexture.worker.ts` 并重构编辑器前端核心层（`projectStorage.ts`、`wasmBridge.ts`、`engineBridge.ts`、`mockBridge.ts`、`types.ts`、`thumbnailPipeline.ts`）与 UI 面板（`HeaderBar.tsx`、`ProjectDialogs.tsx`、`App.tsx`、`InspectorPanel.tsx`、`TextureEditorView.tsx`、`ContentBrowserPanel.tsx`、`ExtensionPanels.tsx`）：移除本地目录/ZIP/HTTP 打开入口，接入后端全托管读写/导入/移动/删除/检查器/缩略图/Shader 编译/导出/ZIP 下载、非阻塞异步流式加载进度条，以及贴图检查器的“平台默认 vs 显式覆写 + 恢复默认”交互。
- [ ] **Step 5:** 运行 `cargo test -p falx-editor`、`cargo check --target wasm32-unknown-unknown -p falx-editor -p falx-web-launcher` 与 `cargo run -- build`，确认全部测试通过且前端+Wasm 生产构建成功（GREEN）。
- [ ] **Step 6:** Git checkpoint via `git-workflow`（仅提交 Task 4 文件）；记录 commit hash + subject。

### Task 5: Native 与 Android 启动器接入统一异步流式加载

**Files:**
- Modify: `engine/launchers/native/native_launcher.rs`
- Modify: `engine/launchers/android/android_launcher.rs`
- Test/Verify: `cargo check -p falx-native`, `cargo check -p falx-native --features pc-vulkan`, `cargo test --workspace`

**Acceptance:** Windows DX12 / PC Vulkan 与 Android 启动器首帧仅同步载入入口场景即激活渲染，后台 I/O 线程经 `AsyncAssetStreamer` 从本地/APK `.fpak` v3 异步解码其余资产并通过无阻塞通道逐帧投递到 `Application::assets`；`--verify-offscreen` / `--verify-gpu` 等待全部异步资产收敛后再输出最终像素验证。

- [ ] **Step 1:** 审阅 `engine/launchers/native/native_launcher.rs` 与 `android_launcher.rs` 的现有启动/线程通信逻辑，确认基线编译通过（`cargo check -p falx-native`）。
- [ ] **Step 2:** 重构 `engine/launchers/native/native_launcher.rs`：入口仅同步读取 `SceneAsset` 并立即激活 `Application` 与渲染线程；启动独立资产流式 I/O 线程运行 `AsyncAssetStreamer`（`PakMount<LocalFileSystem>` + `LoadAllAsyncPolicy`），经有界通道将已解码 `(AssetUid, Arc<CookedAsset>)` 实时投递给 Game 线程 `app.assets.upsert_cooked`；`--verify-offscreen` 在收到收敛信号后再捕获帧验证。
- [ ] **Step 3:** 对称重构 `engine/launchers/android/android_launcher.rs`：入口仅同步解码 `SceneAsset`，后台 I/O 线程从 APK 资产的 `.fpak` v3 挂载异步流式投递其余资产至 Game 线程。
- [ ] **Step 4:** 运行 `cargo check -p falx-native`、`cargo check -p falx-native --features pc-vulkan`，以及在 `examples/small-scene` 上执行 `falx-cli export --platform dx12` 并运行导出的 `FalxGame.exe --verify-offscreen`，验证异步流式加载收敛渲染正常。
- [ ] **Step 5:** Git checkpoint via `git-workflow`（仅提交 Task 5 文件）；记录 commit hash + subject。

### Task 6: 全链路自动化测试更新、大工程实景验证、Wiki 同步与 Git 收尾

**Files:**
- Modify: `engine/tools/host.test.mjs`
- Modify: `engine/tools/browser.test.mjs`
- Modify: `engine/tools/optics.test.mjs`
- Modify: `engine/tools/zip-test-utils.mjs`
- Modify: `engine/tools/ue_office_cinematic.py`
- Modify: `docs/wiki/engine/architecture.md`
- Test/Verify: `cargo test --workspace`, `node --test engine/tools/host.test.mjs engine/tools/browser.test.mjs`, `examples/college-office` 大工程启动与缓存命中实测

**Acceptance:** 所有自动化测试（Rust 全工作区单测 + host/browser Playwright E2E + Web 独立发布 Server 渲染 + Native 离线验证 + `examples/college-office` 超 256 MiB 零原图请求/懒 Cook 缓存命中实测）全部通过；`docs/wiki/engine/architecture.md` 同步反映最新架构；完成 `git-workflow` `finalize`。

- [ ] **Step 1:** 更新 `engine/tools/zip-test-utils.mjs`、`host.test.mjs`、`browser.test.mjs`、`optics.test.mjs` 与 `ue_office_cinematic.py`：移除旧 `manifest.json` 写出与断言；补充端到端验证用例覆盖零原图请求、`/assets/*` 拒绝、`/.falx/cache/web/<uid>.fcook` 懒 Cook 与二次命中、异步渐进渲染、`.meta` 平台默认/显式覆写/恢复默认、只读模式、后端磁盘导出、以及启动独立 `falx-web-server` 的 Web 发布播放器 E2E 渲染。
- [ ] **Step 2:** 运行全量验证：`cargo test --workspace`、`cargo check --target wasm32-unknown-unknown -p falx-editor -p falx-web-launcher`、`cargo run -- build`、`node --test engine/tools/host.test.mjs`、`node --test engine/tools/browser.test.mjs`；若本机存在 `examples/college-office`，启动单项目后端实测大工程（> 256 MiB）扫描、按 UID 懒 Cook 写入 `.falx/cache/web/<uid>.fcook`、二次命中与无头浏览器零 PNG 原图请求渲染。
- [ ] **Step 3:** 按 `wiki` skill 规则更新 `docs/wiki/engine/architecture.md`，同步 `.falx/` 缓存布局、默认/覆写 `.meta` 规则、VFS 路由、单项目编辑器 Server、独立 Web 发布 Server 与三端异步流式加载架构。
- [ ] **Step 4:** 核查全部 `docs/scope/2026-12-14-vfs-cook-async-streaming.md` 验收项与 `git status -sb`，先对 Task 6 执行 Git checkpoint，再按 `git-workflow` 执行 `finalize`（sync/rebase、push、视 `main` 干净状态合入与清理）。
