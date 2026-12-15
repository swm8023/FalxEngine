> 摘要：在 Windows x64 构建 Falx Editor、连接内部工程服务器、弹出分析面板并用 RenderDoc 抓取本机场景帧。
# 使用 Windows 编辑器连接工程并抓帧

## 构建并启动

1. 在有引擎开发环境的 Windows x64 机器上，从仓库根目录运行 `.\build_editor.ps1`。默认生成 Release 版 `dist/editor-win/FalxEditor.exe`。调试 Rust 时加 `-Debug`。脚本调用 `cargo run --locked -p falx-cli -- build-editor-win`。Release 和 Debug 都保留编辑器、Profiler、DX12 和 Vulkan。
2. 在可信内网的工程服务器上安装 Node.js 和 Rust。运行 `rustup target add wasm32-unknown-unknown`，在仓库根目录运行 `npm ci` 安装前端依赖。运行 `cargo run -- editor --project examples/small-scene` 启动 Vite 开发服务。使用静态工作台时，先运行 `cargo run -- build`，再运行 `cargo run -- serve --project examples/small-scene`。服务器和客户端的编辑器协议、UI 版本和 Cook 版本需要一致。服务器须支持所选图形后端。
3. 在装有 WebView2 Runtime 的 Windows 电脑上运行 `FalxEditor.exe`。输入服务器的内部 IPv4 地址和端口，如 `192.168.1.100:8810`。如果工程服务器运行在本机，可填 `localhost`。默认端口为 8810。首次启动时，编辑器默认使用 DX12。要切换图形后端，请重启编辑器，在连接页选择 Vulkan 或 DX12。
4. 首次连接时，通过独立渠道向工程服务器的管理员核对构建公钥，再确认信任。内网 HTTP 不加密。服务器更换密钥后，请先核实变更，再在连接页清除信任记录并重新连接。此操作清除本机保存的所有服务器公钥，下次连接其他服务器时也要重新核对。
5. 进入工作台后，检查视口上方的图形后端和底栏的资源状态。服务器提供 React 工作台和工程数据，本机 Rust 会话负责编辑和渲染。Release 客户端也能连接 Vite 开发服务。

## 用副屏查看分析结果

在底栏打开 Profiler 或 RenderGraph，点「弹出」。两个面板可以同时打开，每种面板只有一个窗口。要激活已弹出的窗口，请点击主窗口中带箭头的对应标签。点「停靠」或关闭子窗口可将面板移回主窗口。浏览器版也支持这些操作，请允许当前网站弹窗。

## 抓取一帧

1. 在客户端安装 RenderDoc。编辑器从 `%ProgramFiles%\RenderDoc` 查找命令行工具、DLL 和查看器。
2. 首次抓帧时，点击场景工具栏中的「抓帧」，确认启用 RenderDoc 并重启编辑器。如果正在录制 Profiler，请确认停止录制。如果工程有未保存的更改，请确认保存。取消后继续使用当前会话。
3. 重新连接工程，定位要分析的画面。等场景实际呈现后再点「抓帧」。抓取范围是当前原生视口的 GPU 命令，不含 React 界面和浮动面板。普通浏览器没有此入口。
4. 成功后用自动打开的 RenderDoc 查看器检查绘制与资源。状态栏显示路径，文件保存在 `%LOCALAPPDATA%\FalxEngine\Captures`。下拉菜单可打开本次会话最近的抓帧或抓帧目录。
5. 测量日常性能前，在抓帧下拉菜单中选「关闭并重启」。连接页将抓帧开关的状态保存在本机 `localStorage` 中。切换工程或服务器后，该设置仍然生效。

## 依据

[构建脚本](../../../build_editor.ps1) · [连接页](../../../engine/launchers/editor-win/start.html) · [原生宿主](../../../engine/launchers/editor-win/host.rs) · [RenderDoc 接入](../../../engine/launchers/editor-win/renderdoc.rs) · [面板窗口](../../../engine/editor/ui/src/shell/PanelWindows.tsx)
