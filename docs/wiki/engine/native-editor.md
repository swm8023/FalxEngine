> 摘要：在 Windows x64 构建 Falx Editor、连接内部工程服务器、弹出分析面板并用 RenderDoc 抓取本机场景帧。
# 使用 Windows 编辑器连接工程并抓帧

## 构建并启动

1. 在有引擎开发环境的 Windows x64 机器上，从仓库根目录运行 `.\build_editor.ps1`。脚本调用 `cargo run --locked --release -p falx-cli -- build-editor-win`，默认产出共享运行时的 `dist/editor-win/FalxEditor.exe` 及配套 DLL（保留编辑器、Profiler、DX12 和 Vulkan）。日常一起重启桌面端与工程服务可直接双击根目录 `editor-<example>.cmd` 或运行 `.\restart_editor.ps1`（统一使用 `--release` 与根目录 `target/`）。
2. 在可信内网的工程服务器上安装 Node.js 和 Rust。运行 `rustup target add wasm32-unknown-unknown`，在仓库根目录运行 `npm ci` 安装前端依赖。运行 `cargo run --release -- editor --project examples/small-scene` 启动 Vite 开发服务。使用静态工作台时，先运行 `cargo run --release -- build`，再运行 `cargo run --release -- serve --project examples/small-scene`。服务器和客户端的编辑器协议、UI 版本和 Cook 版本需要一致。服务器须支持所选图形后端。
3. 在装有 WebView2 Runtime 的 Windows 电脑上运行 `FalxEditor.exe`。输入服务器的内部 IPv4 地址和端口，如 `192.168.1.100:8810`。如果工程服务器运行在本机，可填 `localhost`。默认端口为 8810。首次启动时，编辑器默认使用 DX12。要切换图形后端，请重启编辑器，在连接页选择 Vulkan 或 DX12。
4. HTTP 未加密，无法验证首次收到的公钥，也无法防止远程工作台页面被篡改。确认网络和服务器地址可信后，点击「连接工程」。首次连接时，编辑器会按地址和端口自动记住构建公钥，不再弹窗确认。已有信任记录继续生效。
5. 进入工作台后，检查视口上方的图形后端和底栏的资源状态。服务器提供 React 工作台和工程数据，本机 Rust 会话负责编辑和渲染。Release 客户端也能连接 Vite 开发服务。

分发时请复制整个 `dist/editor-win/`，保留 `falx_engine.dll`、`falx_common.dll`、`falx_gfx.dll` 和 Rust 标准库 DLL。只更新工程逻辑时，保存 `gameplay/` 下的 Rust 文件并再次 Play 即可。服务器与编辑器必须使用相同的引擎构建，详见[玩法模块加载](gameplay-and-ui.md#编辑器和发行包怎样加载玩法)。

工作台握手要求客户端支持 `nativeStream`。如提示更新，请使用同一版本构建的工作台与 `FalxEditor.exe`。场景资源、签名 Shader 包与渲染时钟由本机 Rust 会话管理。资源加载结束时，仍在编译的材质可能稍后才出现。状态栏同时显示资源进度和图形管线准备状态。详见[资源加载流程](asset-loading.md)。

Windows 客户端只需分发 `FalxEditor.exe`，无需附带 `dxcompiler.dll` 或 `dxil.dll`。DX12 后端依靠系统 FXC 编译 wgpu 内部的间接命令校验着色器，单独检查显卡和驱动是否支持 Shader Model 6.0。工程着色器仍由构建端用 DXC 离线编译为 SM6 DXIL。Windows 播放器共用这套设备初始化逻辑。

连接页出现「图形设备初始化失败」表示工程服务器探测和公钥检查已经通过。旧版客户端在缺少 DXC 时可能显示 `Parent device is lost`。请先更新客户端，也可以保持地址不变，切换到 Vulkan 再连接。这个错误无需清除信任记录。

如果编辑器提示「构建密钥已更改」，连接会中止。先通过独立渠道向管理员核实提示中的新公钥。「清除信任记录」会删除本机保存的所有服务器构建公钥。确认新公钥无误后，点击该按钮并重新连接。下次连接各服务器时，编辑器会重新记住对应的公钥。

在 Windows 编辑器的连接页、主窗口和弹出面板中，拖动顶栏空白处可移动窗口，双击可切换最大化和还原。在连接页，拖动表单卡片外的空白处也能移动窗口。拖动边框可调整大小。顶栏右侧依次为最小化、最大化或还原、关闭。关闭主窗口时，编辑器仍会检查录制状态和未保存的更改。

## 用副屏查看分析结果

在底栏打开 Profiler 或 RenderGraph，点「弹出」。两个面板可以同时打开，每种面板只有一个窗口。要激活已弹出的窗口，请点击主窗口中带箭头的对应标签。点「停靠」或关闭子窗口可将面板移回主窗口。浏览器版也支持这些操作，请允许当前网站弹窗。

## 抓取一帧

1. 在客户端安装 RenderDoc。编辑器从 `%ProgramFiles%\RenderDoc` 查找命令行工具、DLL 和查看器。
2. 首次抓帧时，点击场景工具栏中的「抓帧」，确认启用 RenderDoc 并重启编辑器。如果正在录制 Profiler，请确认停止录制。如果工程有未保存的更改，请确认保存。取消后继续使用当前会话。
3. 重新连接工程，定位要分析的画面。等场景实际呈现后再点「抓帧」。抓取范围是当前原生视口的 GPU 命令，不含 React 界面和浮动面板。普通浏览器没有此入口。
4. 成功后用自动打开的 RenderDoc 查看器检查绘制与资源。状态栏显示路径，文件保存在 `%LOCALAPPDATA%\FalxEngine\Captures`。下拉菜单可打开本次会话最近的抓帧或抓帧目录。
5. 测量日常性能前，在抓帧下拉菜单中选「关闭并重启」。连接页将抓帧开关的状态保存在本机 `localStorage` 中。切换工程或服务器后，该设置仍然生效。

## 依据

[构建脚本](../../../build_editor.ps1) · [统一启动脚本](../../../restart_editor.ps1) · [目录与构建规范](../../../AGENTS.md) · [连接页](../../../engine/launchers/editor-win/start.html) · [原生宿主](../../../engine/launchers/editor-win/host.rs) · [设备初始化](../../../engine/runtime/rhi/wgpu/wgpu_device.rs) · [无 DXC 启动测试](../../../engine/launchers/editor-win/session.rs) · [RenderDoc 接入](../../../engine/launchers/editor-win/renderdoc.rs) · [面板窗口](../../../engine/editor/ui/src/shell/PanelWindows.tsx)
