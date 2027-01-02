> 摘要：本目录维护 FalxEngine 的公共架构、资源加载流程与多平台策略、当前框架能力与阶段目标。

# FalxEngine 引擎知识

第一次读场景代码，可先看 [ECS 入门与实现指南](ecs.md)。它从示例里的小球和按钮出发，串起实体、帧更新、行为和渲染同步。

[Volume 与 ECS 参数绑定](volume-and-binding.md) 从两盏路灯入手，介绍昼夜和天气、局部区域、独立相机采样、灯光绑定和子场景重载。

FalxEngine 是使用 Rust 实现的跨平台 3D 引擎框架，浏览器承载四区编辑器工作台与 WebGPU 游戏，桌面端与移动端由薄启动器装配同一 `falx-runtime` 运行时。

当前框架已完整支持目录式工程与双标识（UID + Package Path）资产管线、基于磁盘 `WorkspaceStore`/`DiskCooker` 的按平台 BC/ASTC 懒 Cook 缓存（零 `.falx/manifest.json`、零 HTTP 原图暴露、`.meta` 平台默认与显式覆写分离）、统一 `VfsRouter` 与三端异步流式加载（纯 Web 单工程编辑器服务端、独立 `falx-web-server` Web 发布包、以及 Native/Android 后台 `AssetIO` 线程加载多 `.fpak` v3）、确定性资源生命周期与三阶段数值距离分桶世界流送（`AssetLease` 引用计数、Grace TTL / CPU-VRAM LRU 预算淘汰、帧安全 `GpuRetireQueue`、`WorldManifest`/`CellAsset`、`Lod`、`LodState` 和 `GroupResidencyTable` 协调的分档与整组切换、Web `4 MiB` 分片解除 `16 MiB` 上限、`falx-cli analyze` 与双编辑器 `Streaming` 面板）、内联最小化 `bevy_ecs 0.20.1` 与双桶增量同步、间接句柄热更新、Bevy 风格游戏内 ECS-UI 与可挂载的 Rust 行为组件、双编辑器原地 Play Mode（PIE）、Shader 与材质 2.0（单文件 Surface WESL、自动多 Pass 合成与 Keyword 作用域推算、8 种延迟 ShadingModel、母材质多层继承、`DynamicMaterial` 与全反射 Auto-UI）、项目级后处理，以及 WebGPU、Windows DX12、Windows PC Vulkan 和 Android ARM64 Vulkan APK 四端一致导出与验证（统一 `boot.json` 入口场景启动与多地图切换）。

[角色动画图与骨骼运行时](character-animation.md)从可生成的双角色样例开始，说明动画编译、ECS 装配、动作事件、根运动、IK 和双端工作台。

[物理系统](physics.md)从斜坡和箱堆演示开始，介绍碰撞体、刚体、角色、固定步回调、分区和四端验证。

[Windows 编辑器](native-editor.md)可连接同一工程服务器，使用本机 DX12 或 Vulkan 渲染，并通过 RenderDoc 抓帧。

[混合光照与辐照度探针](irradiance-volumes.md)介绍如何给移动物体和缺少 Lightmap 的表面烘焙分布于空间中的反弹光，以及如何验证天光、实时直射和静态光照的叠加。

[局部镜面反射探针](reflection-probes.md)介绍如何捕获室内和街道的局部全景、布置视差修正盒，并与平面反射和屏幕空间反射配合。

[雨后巷口](../../../examples/after-the-rain/README.md#画面检查)演示如何用[烘焙光遮挡](shader-and-material.md#烘焙光遮挡)近似关门后的天光变化，以及怎样检查[高光拖影](architecture.md#时域抗锯齿与高光拖影)和[屏幕边缘的倒影](reflection-probes.md#屏幕空间反射的边缘过渡)。

运行 `cargo run --release --locked -- editor --project <dir>`、默认命令 `cargo run --release --locked`、`restart_editor.ps1` 或 `editor-<example>.cmd`，都会构建静态工作台并启动单工程服务。`cargo run --release --locked -- build` 仅打包到 `dist/editor/`。`cargo run --release --locked -- serve --project <dir>` 复用已有发布文件。所有日常 Rust 构建与检查统一使用 `--release` 并复用根目录 `target/`（详见 [AGENTS.md](../../../AGENTS.md)）。`examples/small-scene/` 是全链路小型 3D 场景基准，`examples/gameplay-ui-demo/` 是多地图 Gameplay 与全量 ECS-UI 演示工程，`examples/shader-material-v2-demo/` 是 Shader 与材质 2.0 全特性演示工程，`examples/world-streaming-demo/` 是三阶段数值距离分桶世界流送与资源生命周期基准工程。

架构页说明模块边界、资产格式、同步模型与四端宿主；资源生命周期与世界流送页记录确定性 `AssetLease`、CPU/VRAM 预算淘汰、`WorldManifest`/`CellAsset` 数值分桶、独立选档与 `GroupResidencyTable`、`falx-cli analyze` 与编辑态 `Streaming` 工作台；Shader 与材质 2.0 页记录单文件 Surface WESL、自动 Keyword 作用域与默认回退门控、SRP Batcher 2.0、材质多层继承、`FLXSHD02`/`FLXMAT02` 与全反射编辑器 Auto-UI；Gameplay 与 ECS-UI 页记录 `bevy_ecs` 底座、UI 管线、Rust 实例、`boot.json` 多地图切换与双编辑器 PIE；资源加载页详解单文件无损压缩流式加载链路、核心优化点与多平台处理；Profiler 页记录实时性能分析器、视口 HUD 与编译期剔除机制；路线图区分已完成基线与后续目标。[架构](architecture.md) · [资源生命周期与世界流送](world-streaming-and-lifecycle.md) · [Shader 与材质 2.0](shader-and-material.md) · [Gameplay、ECS-UI 与 PIE](gameplay-and-ui.md) · [资源加载流程与多平台处理](asset-loading.md) · [实时 Profiler 与 HUD](profiler.md) · [路线图](roadmap.md)

构建、启动和验证命令以仓库 README 为入口，设计约束以批准后的 spec 为依据。[README](../../../README.md) · [资源生命周期与世界流送分区](../../scope/2026-12-25-resource-lifecycle-and-world-streaming.md) · [属性检查器框架](../../scope/2026-12-25-properties-inspector-framework.md) · [Shader 与材质 2.0](../../scope/2026-12-25-shader-material-v2.md) · [Gameplay、ECS-UI 与 Play Mode](../../scope/2026-12-22-gameplay-ecs-ui-and-play-mode.md) · [实时 Profiler 与视口 HUD](../../scope/2026-12-15-engine-profiler.md) · [10 秒内 zstd 流式加载优化](../../scope/2026-12-14-zstd-streaming-under-10s.md) · [VFS/Cook/异步流式架构](../../scope/2026-12-14-vfs-cook-async-streaming.md) · [小型场景架构](../../scope/2026-12-10-small-scene-architecture.md) · [总体设计](../../scope/2026-11-11-web-native-engine.md) · [图形接口和双端发布](../../scope/2026-11-12-gfx-pso-platform-export.md) · [Android APK 导出](../../scope/2026-11-12-android-apk-export.md)
