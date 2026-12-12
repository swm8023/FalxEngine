> 摘要：本页记录 FalxEngine 已实现的小型场景架构、项目级后处理与后续短中长期目标。

# 实施阶段

## 已完成里程碑

1. **核心运行时与四端发布基础**：公共 `SparseSet` ECS、`glam` 数学与统一日志、跨平台 RHI（WebGPU / DX12 / PC Vulkan / Android Vulkan）、WESL + Naga Shader 反射与离线 SM6 DXIL / SPIR-V 编译、16 KiB 对齐签名 APK 导出。
2. **小型场景与目录式资产架构（当前基线）**：
   - 类 Unity 目录式工程（`project.toml`、`settings/`、`scripts/` 占位、`assets/` 自由目录、`.falx/` 懒构建派生缓存），彻底移除旧单文件 `project.falx`（v1/v2）与 `Legacy` 管线。
   - 双标识资源管线（文件内 UID 引用防断链 + 运行时 Package Path 加载），支持 glTF/GLB（多子网格/材质槽/TRS 动画）、PNG/JPG/HDR 导入、按平台 BC/ASTC 懒压缩、IBL 预计算与多 `.fpak` v3 挂载。
   - 组件化 `World`、自动变更追踪、严格两桶（`Transform` + `RenderState`）增量同步、正交间接句柄（`AssetHandle<T>`）GPU 缓存热更新，以及 4-Pass 前向 PBR（ShadowMap + 5 通道 PBR 多光源 + IBL Skybox + ACES ToneMap）。
   - 浏览器四区编辑器工作台（场景层级、底部资源浏览器、上下文 Inspector、主场景与贴图/模型/材质多标签编辑器），支持本地目录/OPFS、HTTP 目录清单与条件 `PUT` 及 ZIP 导入导出。
   - 基准样例 `examples/small-scene/` 与迁移后的 `examples/pbr/` 通过 WebGPU、Windows DX12、Windows PC Vulkan 与 Android ARM64 Vulkan APK 四端自动化验证。 [公共架构](architecture.md)

## 项目级后处理

编辑器、Web 播放器和 Windows 播放器共用[项目渲染设置](architecture.md#项目级后处理)。支持 TAA、GTAO、手动和自动曝光、Bloom、景深、运动模糊、镜头光晕、暗角、色差、白平衡、全局调色、胶片颗粒和锐化。旧工程默认沿用四个基础通道。Android Vulkan 读取并保留配置，沿用基础通道，真机验收待完成。范围和平台要求见[后处理系统 V1](../../scope/2026-12-12-post-processing.md)。

## 后续目标

- **短期**：完善透明/半透明混合排序、阴影级联（CSM）与多光源阴影、编辑器 Gizmo 与场景拾取交互、增量资源包热更工具链；在 Windows/Android 实机继续扩展设备与驱动兼容矩阵。
- **中期**：引入玩法脚本运行时（承接根目录 `scripts/`）、骨骼蒙皮动画、基础物理与音频子系统、iOS Metal 宿主与 Xcode 打包、macOS 原生桌面支持、原生端多线程并行命令录制。
- **长期**：探索 GPU 驱动渲染（Indirect Draw / Meshlet）、遮挡剔除、细粒度纹理/几何流送与虚拟几何方案。

详细设计约束与阶段验收参见设计规格。[小型场景架构](../../scope/2026-12-10-small-scene-architecture.md) · [总体设计](../../scope/2026-11-11-web-native-engine.md) · [图形接口和双端发布](../../scope/2026-11-12-gfx-pso-platform-export.md) · [Android APK 导出](../../scope/2026-11-12-android-apk-export.md)
