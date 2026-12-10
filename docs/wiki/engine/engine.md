> 摘要：本目录维护 FalxEngine 的公共架构、当前框架能力与阶段目标。

# FalxEngine 引擎知识

FalxEngine 使用 Rust 实现跨平台运行时，浏览器承载编辑器与 Web 游戏。公共 ECS 为 Game 与 Render 提供实体、组件、查询和系统调度。编辑器通过运行时公共接口操作场景，独立游戏由薄启动入口装配运行时。

当前框架支持基础几何的 WebGPU 编辑预览、工程保存与重开，以及同一工程的 WebGPU、Windows DX12 和 Android APK 导出。播放器通过公共 Render 和 gfx 接口绘制，Windows 用离线 DXIL 创建 PSO，Android 用离线 SPIR-V。

开发工具使用 Rust CLI，运行 `cargo run` 可以构建并启动浏览器编辑器。

架构页说明实际模块、数据所有权和格式。路线图区分当前能力与后续目标。[架构](architecture.md) · [路线图](roadmap.md)

构建、启动和验证命令以仓库 README 为入口。设计约束以批准后的 spec 为依据。[README](../../../README.md) · [总体设计](../../scope/2026-11-11-web-native-engine.md) · [图形接口和双端发布](../../scope/2026-11-12-gfx-pso-platform-export.md) · [Android APK 导出](../../scope/2026-11-12-android-apk-export.md)
