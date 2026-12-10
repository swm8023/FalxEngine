> 由 scope skill 于 2026-11-12 生成
> 状态：已批准 2026-11-12
> 读者：实施 Agent 与审阅者
> 授权：用户确认设计、选择落 spec，并授权写完直接实施。

# Android Vulkan 播放器与 APK 导出

## 目标

同一 Falx 工程可以通过本地 CLI 和浏览器编辑器导出可直接安装的 ARM64 Android APK。原生播放器使用 Falx 公共渲染路径和 Vulkan，按 APK 内的离线 SPIR-V 创建管线。

## 决策基线

- 本地 CLI 支持 `export --platform android`，本地浏览器编辑器提供 **导出 APK**。两个入口复用构建逻辑，直接交付调试签名的 `.apk`。
- 目标为支持 Vulkan 的 Android ARM64 设备。首版发布内容覆盖现有立方体、平面、颜色材质和相机。
- Android 入口复用 Application、Render 和 `gfx::Device`，由 `WgpuDevice` 明确选择 Vulkan。Android 窗口生命周期驱动 Surface 创建、释放和恢复。
- WGSL 为公共 shader 源码。构建时由 Naga 根据公共 PSO 绑定布局生成 SPIR-V，Android Vulkan 运行时直接加载编译后的 shader。
- APK 内置 `assets/game.fpak`。Android 目标值为 `3`，播放器通过公共 FileLoader 加载场景。

## 设计视图

### 功能设计

用户可选取已保存工程，通过命令行生成 APK，也可在本地编辑器下载当前工程快照对应的 APK。应用显示工程名称。相同工程名称在同一工作区重复导出使用稳定的调试应用标识和签名，支持覆盖安装。安装后点击应用图标，播放器在 Android 原生窗口绘制场景。切到后台时暂停呈现，返回后使用有效的窗口 Surface 继续绘制。

### 技术设计

1. CLI 构建 `aarch64-linux-android` 原生库，使用 NDK 链接并将 SDK 最低版本设为 API 24。Android Manifest 声明 NativeActivity 和 Vulkan，APK 通过 Android SDK 工具打包、对齐和签名。ARM64 库和包对齐覆盖 16 KiB 页设备。工作区下的构建目录保留专用调试密钥供后续导出复用。
2. 构建器读取公共内置 PSO 描述和 WGSL，验证入口及资源绑定，再生成各阶段 SPIR-V。可信字节码随原生库交付，由 Vulkan 后端以对应布局创建管线。
3. Android 从 APK 的资产管理器读取资源包，使用公共 FileLoader 解码。Game、Render 和 RHI 保持分阶段处理。窗口不可用或 Activity 暂停时停止帧呈现，Surface 重建时释放旧资源并重新配置。
4. CLI 和同源导出 API 只在 APK 组装、对齐、签名完成后交付文件。缺失工具链、非法工程或构建失败返回具体阶段和原因。

### 预估改动面

新增 Android 启动 crate 和 CLI APK 构建模块。扩展 `gfx` shader 输入、`WgpuDevice` Vulkan 路径、资源目标枚举以及编辑器导出按钮。验证后更新 README 和 `docs/wiki/engine/` 的架构、引擎概览和路线图。

## 验收

- 同一工程经 CLI 和编辑器导出 Android → 获得 APK，导出的 `game.fpak` 目标为 Android 且场景内容一致。用产物检查和浏览器下载记录验证。
- APK 包结构 → APK 调试签名有效，包含 ARM64 原生库、应用入口、目标场景包和离线 SPIR-V。用 `aapt2`、`apksigner`、`zipalign` 和 ELF／shader 检查验证。
- Android 真机启动 → ARM64 Vulkan 设备上安装并打开应用，实际显示立方体和平面。切到后台并返回后继续呈现。用 ADB 安装结果、日志和画面验证。
- 回归与错误 → Web 和 DX12 导出仍使用各自的目标格式。无效工程或 Android 构建失败保留先前输出，并报告具体错误。用回归测试和失败命令验证。
