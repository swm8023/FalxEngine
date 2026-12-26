# FalxEngine

FalxEngine 是浏览器优先的 Rust 跨平台 3D 游戏引擎框架。浏览器编辑器提供四区工作台（场景层级、多标签视口/独立资产编辑器、底部资源浏览器与日志、右侧上下文 Inspector），可直接操作目录式工程，并将同一工程按平台懒压缩后打包为多 `.fpak` v3 发布至 WebGPU、Windows x64（DX12 / Vulkan）与 Android ARM64 Vulkan APK。编辑器与各端启动器共用 `falx-runtime`。 [运行库](engine/runtime/Cargo.toml) · [平台启动器](engine/launchers)

## 启动编辑器

安装 Rust stable、Node.js（含 npm）和支持 WebGPU、Wasm SIMD128 的浏览器。首次使用时，在仓库根目录安装编译目标和前端依赖。

```powershell
rustup target add wasm32-unknown-unknown
npm ci
```

日常开发在仓库根目录运行一个命令（全仓统一使用 `--release` 并复用根目录 `target/`，详见 [AGENTS.md](AGENTS.md)）。

```powershell
cargo run --release --locked
```

终端显示 `Falx Editor (Vite HMR)` 后，打开 [本地编辑器](http://127.0.0.1:8810/)。`cargo run --release` 和 `cargo run --release -- editor` 都会启动 Vite 和 Rust 服务。保存 React、TypeScript 或 CSS 后，Vite 会自动更新页面。修改 Rust、内置 Shader 或宿主脚本后，按 Ctrl+C 停止服务，重新执行 `cargo run --release`。

- 本机已有 `examples/college-office/project.toml` 时，可直接双击根目录 `editor-college-office.cmd` 或运行 `cargo run --release -- editor --project examples/college-office`。
- 使用 `cargo run --release -- editor --port 8811` 指定端口，或传入 `--port 0` 自动选择空闲端口。以终端打印的地址为准。
- 只调试界面时，运行 `npm run editor:dev`，在 Vite 打印的地址后加 `?mock=1`，可跳过 Wasm 编译。

### 统一启动脚本与各示例快捷入口

仓库最外层提供统一的 Release 启动脚本 [restart_editor.ps1](restart_editor.ps1)，以及按 example 命名的可双击入口（`editor-small-scene.cmd`、`editor-pbr.cmd`、`editor-gameplay-ui-demo.cmd`、`editor-shader-material-v2-demo.cmd`、`editor-world-streaming-demo.cmd`、`editor-college-office.cmd`、`editor-starfall-front.cmd`）。所有示例目录内部均不再放置启动脚本。

先保存工程，再双击对应 `editor-<example>.cmd` 或在 PowerShell 运行 `.\restart_editor.ps1`。默认模式在统一 `target/` 中编译 Release 版桌面端与工程服务，强制关闭当前仓库 `dist/editor-win` 下的旧 Falx Editor 和指定端口上的本仓库开发服务，随后打开桌面端并在当前终端启动 Vite 开发服务。看到 `Falx Editor (Vite HMR)` 后，在桌面端连接 `localhost:8810`。按 Ctrl+C 可停止服务。

- 默认打开 `examples/college-office`，本机没有该工程时回落到 `examples/small-scene`。
- 可用 `.\restart_editor.ps1 -Project examples/pbr -Port 8811` 指定工程和端口；传 `-Web` 切换为自动打开浏览器编辑器；传 `-NoOpen` 仅启动工程服务。
- 三种启动方式都由 Release CLI 在服务就绪前预压缩 Web 运行时。只在本机提供只读预览时，可加 `-Loopback -ReadOnly`。
- 只需通过 Release CLI 构建共享运行时 Windows 桌面端时运行 `.\build_editor.ps1`。

### 打包编辑器

`npm run editor:build` 和 `cargo run --release --locked -- build` 都通过 Release CLI 将 Vite 生产前端、Wasm、宿主脚本和内置 Shader 库组装到 `dist/editor/`。开发服务使用 `build/editor-dev/`，保留 Vite 热更新。静态预览可运行 `cargo run --release --locked -- serve --directory dist/editor`。

开发服务、静态编辑器、Web 完整包和云播放器都在构建时用 Node.js 生成 Wasm、JS、CSS 和 Shader 库的 `.br`、`.gz` 文件。未改动的内容复用 `build/web-compression/` 缓存。开发时实时转换的界面模块继续由 Vite 处理。静态构建包含打包后的界面脚本和样式。

浏览器继续请求原 URL。随包提供的 Web 服务器根据 `Accept-Encoding` 选择压缩格式并保留原始 MIME 类型。使用其他静态服务器时，请启用预压缩文件协商，返回相应的 `Content-Encoding` 和 `Vary: Accept-Encoding`。发布 ZIP 同时保留原件和压缩文件，磁盘占用会增加，每次请求只传输其中一份。

### 场景视口导航

在场景视口内按住右键漫游，松开即停。要持续漫游，点击工具栏上的纸飞机图标（锁定漫游），按 **Esc** 退出。切换编辑器标签页或窗口失焦也会结束漫游。两种方式都会保留退出时的视角。

移动鼠标转头，**W/S** 前进和后退，**A/D** 左右平移，**Q/E** 下降和上升。按住 **Shift** 加速至三倍，滚轮调速（0.25–16 m/s）。

退出漫游后，用左键选中物体，按 **F** 聚焦。**Q / W / E / R** 分别切换选择、移动、旋转和缩放。

拖动轴手柄调整选中物体，松手提交一次编辑，**Esc** 取消，**Ctrl+Z** 撤销。用坐标空间菜单切换世界与局部坐标、轴心与包围盒中心。点击磁铁图标设置吸附步长，按住 **Shift** 可暂时关闭吸附并微调。窄视口下，这些设置收在左侧的 **切换工具** 菜单中。

工具栏右侧可切换透视和六个正交视图。中键平移，滚轮缩放，**Alt + 左键** 在透视模式下环绕观察点。通过眼睛图标开关轮廓、方向轴、网格、灯光辅助和相机视锥，按 **G** 隐藏或恢复辅助显示。

点击速度值可调整移速、灵敏度、加速时间、移动平滑和 Y 轴反转。这些偏好保存在当前浏览器。点击 **回到主相机** 恢复场景机位。自由视角和标准视图只影响编辑器预览，编辑场景相机请在属性面板中修改参数。

### 目录工程与持久化

工程采用类 Unity 的目录结构，旧单文件 `project.falx`（v1/v2）已彻底移除：

```text
<project>/
  project.toml              # 工程名称、引擎版本、入口场景 UID、默认环境 UID
  settings/render.toml      # 阴影分辨率、多 .fpak 分组规则（pak_groups）
  scripts/                  # 未来脚本占位目录（扫描与打包默认忽略）
  assets/                   # 工程自由目录：原生 TOML 内嵌 uid；原始资源使用 source + .meta
  .falx/                    # 派生缓存与索引（registry.json、manifest.json、cache/<platform>/，纳入 .gitignore）
```

- **原生 TOML 资产**（`.scene.toml`、`.material.toml`、`.shader.toml`、`.anim.toml`）直接内嵌 `uid`，不生成 `.meta`。
- **外部原始资源**（`.png`/`.jpg`/`.hdr`/`.glb`/`.gltf`）采用 `source + .meta`，`.meta` 中声明稳定 `uid`、子资产列表（点号路径如 `/assets/models/pavilion.pedestal`）及按平台区分的纹理压缩规则（PC `bc7`/`bc5`/`bc4`/`bc3`/`bc1`，Android `astc_4x4`/`astc_6x6`，Web `rgba8`/`rgba16f`）。
- **引用与加载规则**：文件内引用一律记录 `uid`（移动/重命名不断链）；运行时和编辑器视口一律通过 Package Path 经 `AssetRegistry` 从 `.falx/cache/<platform>/` 或多 `.fpak` v3 加载 Cooked 资产，不直接触碰原始源文件。
- **编辑器保存模式**：支持浏览器本地授权目录（File System Access API / OPFS，按文件增量写回并做外部修改冲突检查）、HTTP 目录工程（读取 `.falx/manifest.json` 并在服务端开启时支持单文件条件 `PUT`）及工程 ZIP 导入导出。

## 基准样例与资源流水线

仓库提供两个目录式样例工程：

- [小型 3D 展示场景](examples/small-scene/project.toml)：包含多网格 glTF 模型（`pavilion.glb` + TRS 转盘动画）、5 通道 PBR 贴图（Albedo/Normal/MR/AO/Emissive）、工作室 HDRI/IBL 天空盒、方向光 3x3 PCF 软阴影、点光与聚光灯，并配置了多 `.fpak` 分包（`shared.fpak` + `game.fpak`）。
- [PBR 材质对比样例](examples/pbr/project.toml)：展示金属度、粗糙度与贴图材质差异。

使用 CLI 执行按平台懒压缩、检查变体或打多 `.fpak` 包：

```powershell
cargo run --release -- cook --directory examples/small-scene --platform vulkan
cargo run --release -- inspect --project examples/small-scene --platform vulkan
cargo run --release -- inspect --project examples/small-scene --platform android
cargo run --release -- pack --directory examples/small-scene --output dist/small-scene-paks --platform web
```

内置 Shader 位于 `engine/assets/shaders/`（`lit`、`shadow`、`skybox`、`tone-map` 与公共模块 `pbr_lighting`），由 WESL 链接并通过 Naga 反射。 [内置 Lit Shader](engine/assets/shaders/lit.shader.toml) · [WESL 配置](wesl.toml)

## 导出游戏

在本地编辑器点击 **导出 Web**、**导出 DX12**、**导出 Vulkan** 或 **导出 APK**，或直接对目录工程 / 工程 ZIP 运行 CLI：

```powershell
cargo run --release -- export --platform web --project examples/small-scene --output dist/small-scene-web.zip
cargo run --release -- export --platform dx12 --project examples/small-scene --output dist/small-scene-dx12.zip
cargo run --release -- export --platform vulkan --project examples/small-scene --output dist/small-scene-vulkan.zip
cargo run --release -- export --platform android --project examples/small-scene --output dist/small-scene-android.apk
```

| 目标 | 构建环境 | 打包产物与启动方式 |
| --- | --- | --- |
| Web | Rust `wasm32-unknown-unknown` | 静态宿主、播放器 Wasm、`paks.json` 与 `.fpak` v3 集合（内含 Web Shader 库）；通过 `cargo run -- serve --directory DIR` 或 HTTPS 站点打开 |
| DX12 | Windows x64、Rust MSVC、Windows SDK DXC | `FalxGame.exe`（内嵌离线 SM6 DXIL `shaders.fshader`）、`paks.json` 与 `.fpak` v3 集合（BC 压缩贴图） |
| PC Vulkan | Windows x64、Rust MSVC | `FalxGame.exe`（内嵌离线 SPIR-V `shaders.fshader`）、`paks.json` 与 `.fpak` v3 集合（BC 压缩贴图） |
| Android | Rust `aarch64-linux-android`、JDK、Android SDK Platform 35、Build-Tools 35、NDK | 16 KiB 对齐与调试签名 APK（内嵌 ARM64 `libfalx_android.so` 离线 SPIR-V、`assets/paks.json` 与非压缩 ASTC `.fpak` v3 集合） |

iOS Metal 已列入后续发布计划。 [实施阶段](docs/wiki/engine/roadmap.md)

### 安装 Android APK

```powershell
rustup target add aarch64-linux-android
adb install -r dist/small-scene-android.apk
```

CLI 会自动查找 `ANDROID_HOME`、`ANDROID_NDK_HOME` 或本机默认 Android SDK 目录；调试签名密钥位于 `build/android-signing/`。

## 运行检查

```powershell
cargo test --workspace --release --locked
cargo fmt --all -- --check
cargo clippy --workspace --all-targets --release --locked -- -D warnings
cargo clippy --target wasm32-unknown-unknown -p falx-web -p falx-editor --release --locked -- -D warnings
npm ci
npm run test:host
node --test --test-concurrency=1 engine/tools/navigation.test.mjs engine/tools/projection.test.mjs engine/tools/viewport.test.mjs
npm run test:browser
npm run test:vulkan
npm run test:android
```

浏览器自动化默认使用本机 Edge（可通过 `FALX_BROWSER_CHANNEL` 覆盖）。各端测试覆盖目录工程与 HTTP 清单读写、资源导入/移动 UID 不断链、贴图/模型独立标签页、BC/ASTC 分平台压缩、多 `.fpak` v3 挂载、WebGPU/DX12/PC Vulkan 渲染与动画差分、以及 Android APK 16 KiB 对齐与 v2 签名校验。

## 查阅架构

[仓库目录与构建规范](AGENTS.md) · [公共架构与数据流](docs/wiki/engine/architecture.md) · [实施阶段](docs/wiki/engine/roadmap.md) · [小型场景架构规格](docs/scope/2026-12-10-small-scene-architecture.md) · [图形接口和双端发布规格](docs/scope/2026-11-12-gfx-pso-platform-export.md) · [Android APK 规格](docs/scope/2026-11-12-android-apk-export.md)
