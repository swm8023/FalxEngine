# FalxEngine

FalxEngine 是浏览器优先的 Rust 游戏引擎框架。浏览器编辑器可以创建、编辑、保存和重开基础场景，并把同一个工程导出为 WebGPU 游戏、Windows x64 游戏（DX12 或 Vulkan）、Android ARM64 Vulkan APK。编辑器和各平台启动器依赖同一个 `falx-runtime` 库，复用 Game、Render、ECS 和 RHI。 [运行库](engine/runtime/Cargo.toml) · [平台启动器](engine/launchers)

## 启动编辑器

安装 Rust stable、Wasm 编译目标，以及支持 WebGPU 和 Wasm SIMD128 的浏览器。在仓库根目录运行：

```powershell
rustup target add wasm32-unknown-unknown
cargo run
```

打开 `http://127.0.0.1:8810/`。编辑器显示默认立方体和平面。拖动视口旋转相机，滚轮缩放。使用 `cargo run -- editor --port 8811` 可以指定端口。

`cargo run -- build` 生成 `dist/editor/` 中的编辑器文件。通过 `cargo run` 或 `cargo run -- editor` 启动的本地服务同时提供导出 API。

在编辑器中点击 **保存**，选择目录写入 `project.falx`。用 **打开目录** 或 **打开文件** 重开工程。**下载工程** 可以取得当前工程快照。

**HTTP 工程** 从所填目录读取 `project.falx`。服务端需要提供 HEAD 和 Content-Length，文件版本通过 ETag 或 Last-Modified 检查。启用 HTTP 保存时，服务端还需支持 PUT 和条件写入。跨域访问时需要配置 CORS，并暴露 ETag 和 Content-Range。

## 预览 PBR 材质

将 [PBR 样例](examples/pbr/project.toml) 打包为工程快照，并检查编译的变体。

```powershell
cargo run -- pack --directory examples/pbr --output dist/pbr.falx
cargo run -- inspect --project dist/pbr.falx --platform vulkan
```

在编辑器中用 **打开文件** 载入 `dist/pbr.falx`。修改样例材质的 `roughness`，重新打包并打开工程，即可在预览中看到变化。 [光滑铜材质](examples/pbr/materials/polished-copper.material.toml)

内置 Shader 位于 `engine/assets/shaders/`。材质文件可引用内置 Shader 或工程里的 `.shader.toml`，其中 `source` 指向 `.wesl` 文件。`package::` 从工程目录解析同包模块，`falx::` 从引擎包导入标记为 `public` 的声明。 [内置 Lit Shader 描述](engine/assets/shaders/lit.shader.toml)

在 Zed 中打开仓库根目录后，WGSL/WESL 扩展会为 `.wesl` 文件选择语法高亮。根目录的 `wesl.toml` 将引擎 Shader 的 `package::` 指向 `engine/assets/shaders/`，供语言服务解析模块。 [Zed 扩展](https://zed.dev/extensions/wgsl-wesl) · [WESL 配置](wesl.toml)

项目有自定义 Shader 时，可以在项目的 `wesl.toml` 中把 `root` 设为 `.`，再在 `[dependencies]` 中添加 `falx` 本地依赖。路径指向引擎的 `wesl.toml` 所在目录。例如从 `examples/pbr/` 引用本仓库时，写 `falx = { path = "../.." }`。 [WESL 依赖配置](https://wesl-lang.dev/spec/WeslToml#dependencies-entry)

## 导出游戏

在本地编辑器点击 **导出 Web**、**导出 DX12**、**导出 Vulkan** 或 **导出 APK**，下载当前工程快照的发布包。已有 `project.falx` 时，可以直接用命令行构建同样的发布包。

```powershell
cargo run -- export --platform web --project path/to/project.falx --output dist/game-web.zip
cargo run -- export --platform dx12 --project path/to/project.falx --output dist/game-dx12.zip
cargo run -- export --platform vulkan --project path/to/project.falx --output dist/game-vulkan.zip
cargo run -- export --platform android --project path/to/project.falx --output dist/game-android.apk
```

| 目标 | 构建环境 | 启动方式 |
| --- | --- | --- |
| Web | Rust 的 `wasm32-unknown-unknown` 目标 | 解压到 HTTPS 静态站点或本地静态服务，在支持 WebGPU 和 Wasm SIMD128 的浏览器中打开 |
| DX12 | Windows x64、Rust MSVC 工具链、Windows SDK 中的 DXC | 完整解压后双击 `FalxGame.exe`，在支持 Shader Model 6 的 DX12 适配器上打开原生窗口 |
| PC Vulkan | Windows x64、Rust MSVC 工具链 | 完整解压后在安装 Vulkan 驱动的 Windows 上双击 `FalxGame.exe` |
| Android | Rust 的 `aarch64-linux-android` 目标、JDK、Android SDK Platform 35、Build-Tools 35 和 NDK | 在支持 Vulkan 的 ARM64 Android 7.0 或更新设备上安装调试签名 APK |

iOS Metal 已列入原生发布计划，宿主、Xcode 打包和设备验证待完成。 [实施阶段](docs/wiki/engine/roadmap.md)

在本机预览已解压的 Web 包：

```powershell
cargo run -- serve --directory path/to/web-game --port 8811
```

Web 包包含静态页面、宿主和绑定 JS、播放器 Wasm、WGSL 与 `game.fpak`。Windows 包包含 `FalxGame.exe` 和 `game.fpak`。DX12 播放器嵌入离线 SM6 DXIL，Vulkan 播放器嵌入离线 SPIR-V。DXC 默认从 Windows SDK 或 PATH 查找，也可用 `FALX_DXC` 指定 `dxc.exe`。各目标通过 FileLoader 从对应的 `game.fpak` 读取场景。

### 安装 Android APK

安装 Rust Android 目标，构建后使用 ADB 安装 APK。

```powershell
rustup target add aarch64-linux-android
adb install -r dist/game-android.apk
```

CLI 在 Windows 上也会查找本机默认 Android SDK 目录。可用 `ANDROID_HOME` 和 `ANDROID_NDK_HOME` 指定工具链。APK 内置 ARM64 原生库、离线 SPIR-V 和 `assets/game.fpak`，调试签名密钥保存在 `build/android-signing/`。同名工程从同一工作区导出时，应用标识和签名一致。

## 运行检查

```powershell
cargo test --workspace --locked
cargo fmt --all -- --check
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo clippy --target wasm32-unknown-unknown -p falx-web -p falx-editor --locked -- -D warnings
cargo run -- build
npm ci
npm run test:host
npm run test:web-simd
npm run test:browser
npm run test:vulkan
npm run test:android
```

浏览器自动化默认使用本机 Edge。可通过 `FALX_BROWSER_CHANNEL` 选择已安装的 Playwright 浏览器通道。Web 与 DX12 测试验证纹理采样、计算回读、文本材质和首帧 PSO。PC Vulkan 测试验证离线 SPIR-V、计算回读、PBR 场景呈现和 PSO 预热。两套 Windows 测试都检查窗口缩放和退出。截图、ZIP 和结果保存在 `build/verification/`。

`npm run test:web-simd` 在同一浏览器运行标量版和 SIMD128 版的数学测试。测试校验两版的计算结果，并报告矩阵运算、渲染矩阵准备的中位耗时和测试模块体积。

Android 导出测试核对 CLI 和编辑器的 APK、调试签名、ARM64 ELF、离线 SPIR-V 和 16 KiB 对齐。安装、启动和前后台切换可通过连接的 ARM64 Vulkan 设备验证。

本地保存自动化使用实际 OPFS 文件句柄，并替换目录选择入口。系统目录授权和生产 HTTPS 部署需要在相应环境验证。

## 查阅架构

[公共架构与数据流](docs/wiki/engine/architecture.md) · [实施阶段](docs/wiki/engine/roadmap.md) · [图形接口和双端发布规格](docs/scope/2026-11-12-gfx-pso-platform-export.md) · [Android APK 规格](docs/scope/2026-11-12-android-apk-export.md)
