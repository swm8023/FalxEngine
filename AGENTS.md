# FalxEngine 仓库规范与 AI 协作指南

本文件约定 FalxEngine 仓库的目录用途、启动脚本归属、临时文件卫生规则以及 Rust 编译约束。所有协作者与 AI Agent 在执行构建、调试、测试或整理仓库时必须遵守。

## 1. 仓库目录用途

| 路径 | 性质 | 用途与边界 |
| --- | --- | --- |
| `engine/` | 受控源码 | 引擎全部核心实现与工具链（详见下表） |
| `examples/` | 样例工程 | 目录式样例工程，仅放工程源码与资产；各工程派生缓存一律在 `<example>/.falx/`（已忽略，可重建）；**禁止在示例目录内放编辑器启动脚本** |
| `docs/` | 受控文档 | `wiki/` 长期引擎知识库；`scope/` 架构与功能规格；`plans/` 历史实施计划；`design/` 设计原型与评审；`user/git-preferences.md` Git 工作流偏好 |
| `.cargo/` | 受控配置 | Cargo 全局构建配置（如 `wasm32-unknown-unknown` SIMD128 参数） |
| `restart_editor.ps1` | 受控脚本 | **唯一核心编辑器启动/重启脚本**：统一 Release 编译并复用根目录 `target/`；默认启动 Windows 桌面端 + 本地开发服务，传 `-Web` 切换浏览器模式，传 `-NoOpen` 仅启服务 |
| `build_editor.ps1` | 受控脚本 | 通过 Release 版 `falx-cli` 构建 Windows 共享运行时桌面端至 `dist/editor-win/` |
| `editor-<example>.cmd` | 受控脚本 | 仓库根目录各 example 专属可双击入口，仅作薄壳转发 `-Project examples/<name>` 及附加参数给 `restart_editor.ps1` |
| `target/` | 忽略 / 可重建 | **唯一 Cargo 编译输出根目录**，正常仅保留 4 端 `release/` 子树与工具链按需生成的 `gameplay/`、`falx-export/` |
| `build/` | 忽略 / 混合 | 构建期暂存与验证目录：`build/android-signing/` 存 Android 调试签名密钥（**禁止随意删除**）；`build/editor-dev/`、`build/editor-ui/` 为可重建缓存；`build/verification/` 为**唯一临时验证目录** |
| `dist/` | 忽略 / 可重建 | 现行分发输出目录：仅保留 `dist/editor/`（静态 Web 编辑器）与 `dist/editor-win/`（Windows 桌面编辑器），禁止堆积临时导出包、旧版副本或对比截图 |
| `.falx/`（仓库根） | 忽略 / 本机私有 | **本机私有环境配置**（含 `.falx/.env.local`，如 `FALX_EDITOR_ALLOWED_HOST`）；**清理缓存时禁止删除仓库根目录 `.falx/`** |
| `node_modules/` | 忽略 / 可重建 | 前端与 Playwright 依赖，由 `npm ci` 安装 |

### `engine/` 子目录职责

| 路径 | Crate / 模块 | 职责 |
| --- | --- | --- |
| `engine/runtime/` | `falx-runtime` | 跨平台核心运行时（`application`、`ecs`、`fileloader`、`filesystem`、`foundation`、`gameplay`、`input`、`platform`、`profiler`、`render`、`rhi`、`scene`、`ui`、`tests`） |
| `engine/editor/` | `falx-editor` + `ui/` | 编辑器 Rust 桥接、工程服务接口与 React + TypeScript + Vite 前端工作台 |
| `engine/gameplay/` | `falx-gameplay`、`falx-engine`、`falx-common`、`falx-gfx` | 玩法脚本接口与 Windows 共享运行时动态库封装 |
| `engine/launchers/` | `falx-web`、`falx-web-server`、`falx-native`、`falx-android`、`falx-editor-win` | Web、Windows DX12/Vulkan、Android APK 与 Windows 桌面编辑器启动器 |
| `engine/tools/` | `falx-cli`、`falx-build`、`falx-shader-build`、`falx-zstd-decoder`、`*.test.mjs` | 引擎 CLI、资源 Cook/打包、WESL/DXC/SPIR-V 着色器编译、Zstd 解码器及自动化测试脚本 |
| `engine/assets/` | 内置资产 | 内置着色器源码（`shaders/{include,internal,surface,system}`） |
| `engine/macros/` | `falx-component-macros`、`falx-rg-macros`、内联 `bevy_ecs` 宏 | 组件反射、RenderGraph 与 ECS 过程宏 |
| `engine/third_party/`、`engine/licenses/` | `glam` 等 | 内联第三方代码与合规许可声明 |

### `examples/` 目录现状与规则

- **入库基准示例**：`small-scene`、`pbr`、`gameplay-ui-demo`、`shader-material-v2-demo`、`world-streaming-demo`。
- **含本地资产示例**：`college-office`（仅 `gameplay/`、`mobile/`、`assets/ui/` 入库，其余资产本地忽略）、`starfall-front`（本机独立示例，未纳入 Git）。
- 新增 example 如需一键启动编辑器，**只能在仓库根目录新增对应的 `editor-<example>.cmd`**（转发调用 `restart_editor.ps1`），不得在示例目录内部编写或拷贝 `open_editor.cmd`、`restart_editor.ps1` 等启动脚本。

## 2. Rust 编译铁律（仅允许 Release + 统一 `target/`）

1. **所有人工与 AI 执行的 Cargo 命令一律使用 `--release` 且复用仓库根目录 `target/`**：
   ```powershell
   cargo run --release --locked -- editor --project examples/small-scene
   cargo run --release --locked -- build
   cargo test --workspace --release --locked
   cargo clippy --workspace --all-targets --release --locked -- -D warnings
   cargo clippy --target wasm32-unknown-unknown -p falx-web -p falx-editor --release --locked -- -D warnings
   ```
2. **禁止生成冗余构建缓存**：
   - **禁止**运行不带 `--release` 的 `cargo build`、`cargo run`、`cargo test`、`cargo check`、`cargo clippy`（杜绝 `target/debug/` 膨胀）。
   - **禁止**使用 `build-editor-win --debug` 或 `editor-debug` profile。
   - **禁止**通过 `--target-dir` 另建自定义编译目录（如 `target/gfx-cli`、`target/editor-win`、`target/flat-android`、`target/web-simd` 或示例 `.falx/editor-tools` 等）；所有自动化测试的 `FALX_TEST_TARGET_DIR` 默认均为 `target`。
   - **禁止**直接在 `target/` 下调用 `rustc` 产出散落的探针 `.exe`、`.pdb`、`.wasm`、`.rmeta`、`.log` 或创建 `*-baseline`、`*-probe` 子目录。
3. **正常 `target/` 结构**：
   - `target/release/`（主机工具与桌面构建）
   - `target/x86_64-pc-windows-msvc/release/`（Windows 发布目标）
   - `target/wasm32-unknown-unknown/release/`（Web / Wasm 发布目标）
   - `target/aarch64-linux-android/release/`（Android ARM64 发布目标）
   - `target/gameplay/`、`target/falx-export/`（仅由 `falx-cli` 按需创建，可随时清理）
4. **唯一工具链内部例外（禁止手动调用）**：
   - `Cargo.toml` 的 `[profile.release]` 开启了 `lto = true` 与 `panic = "abort"`；因 Rust 动态链接限制，`falx-cli` 内部保留了两个专用 profile：
     - `[profile.editor]`：仅在 `falx-cli build-editor-win` 与桌面端原生 Play 编译共享运行时 DLL 时内部调用（需 `panic = "unwind"` 与非 LTO）。
     - `[profile.play]`：仅在 `falx-cli` 编译 Web 编辑器 / 云包 Play 动态侧模块宿主时内部调用（需非 LTO 可复用依赖对象）。
   - 上述两个 profile 仅允许 `falx-cli` 内部按需触发，禁止人工或 AI 直接传 `--profile` 调用，也禁止在 `Cargo.toml` 中再新增自定义 profile。

## 3. 临时文件与产物卫生规则

- **临时验证落点唯一**：测试输出、离屏截图、导出校验包、临时工程副本与调试日志**只允许**写入 `build/verification/<task>/`，任务完成后及时删除。
- **禁止污染核心目录**：不得在仓库根目录、`target/`、`dist/`、`engine/` 或 `examples/` 中遗留一次性脚本、`.patch`、`.log`、截图 `.png`、临时 `.zip`/`.apk` 或 `__pycache__/`。
- **清理安全红线**：清理派生缓存时，必须保留仓库根目录 `.falx/.env.local`、`build/android-signing/`、4 端 `target/*/release/` 缓存，以及 `examples/` 内各工程的源码与资产。
