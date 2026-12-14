> 摘要：本目录维护 FalxEngine 的公共架构、当前框架能力与阶段目标。

# FalxEngine 引擎知识

FalxEngine 是使用 Rust 实现的跨平台 3D 引擎框架，浏览器承载四区编辑器工作台与 WebGPU 游戏，桌面端与移动端由薄启动器装配同一 `falx-runtime` 运行时。

当前框架已完整支持目录式工程与双标识（UID + Package Path）资产管线、glTF/PNG/JPG/HDR 导入与按平台 BC/ASTC 懒压缩、多 `.fpak` v3 挂载、组件化 ECS 与双桶增量同步、间接句柄热更新、4-Pass 前向 PBR（阴影、多光源、IBL 天空盒与 ACES 色调映射），以及 WebGPU、Windows DX12、Windows PC Vulkan 和 Android ARM64 Vulkan APK 四端一致导出与验证。

运行 `cargo run` 会同时启动 Rust 服务和 Vite，编辑器前端支持热更新。运行 `cargo run -- build` 可将编辑器打包到 `dist/editor/`。`examples/small-scene/` 是全链路小型 3D 场景基准。

架构页说明模块边界、资产格式、同步模型与四端宿主；路线图区分已完成基线与后续目标。[架构](architecture.md) · [路线图](roadmap.md)

构建、启动和验证命令以仓库 README 为入口，设计约束以批准后的 spec 为依据。[README](../../../README.md) · [小型场景架构](../../scope/2026-12-10-small-scene-architecture.md) · [总体设计](../../scope/2026-11-11-web-native-engine.md) · [图形接口和双端发布](../../scope/2026-11-12-gfx-pso-platform-export.md) · [Android APK 导出](../../scope/2026-11-12-android-apk-export.md)
