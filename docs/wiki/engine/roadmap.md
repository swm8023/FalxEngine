> 摘要：本页记录 FalxEngine 已实现的框架能力与后续短中长期目标。

# 实施阶段

当前框架支持浏览器创建、编辑、保存、重开和预览工程。渲染包含兼容颜色材质与前向 PBR。文本 Shader 和材质可经 CLI 打包为工程快照。发布目标包括 WebGPU、Windows x64（DX12、Vulkan）、ARM64 Android（Vulkan）。各端复用 Render 和 RHI，DX12 使用离线 SM6 DXIL，Vulkan 使用离线 SPIR-V。 [公共架构](architecture.md)

后续工作包括扩展贴图与材质属性、增加渲染管线、完善资源驻留管理，以及覆盖更多平台和存储环境。原生端计划由多个工作线程并行录制命令，再由 RHI 线程按依赖顺序提交。

iOS Metal 是 Apple 移动端的发布目标，仍需实现 iOS 宿主、完成 Xcode 打包与设备验证。中期继续推进 macOS、Android 设备兼容性、外部资源导入和原生构建服务。

长期研究 GPU 驱动渲染、遮挡剔除、细粒度资源流送和 Nanite 类虚拟几何。支持范围依据可重复场景的画质、帧时间、内存与流送结果确定。

总体约束与阶段验收保存在设计规范中。[总体设计](../../scope/2026-11-11-web-native-engine.md) · [图形接口和双端发布](../../scope/2026-11-12-gfx-pso-platform-export.md) · [Android APK 导出](../../scope/2026-11-12-android-apk-export.md)
