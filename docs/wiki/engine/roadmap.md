> 摘要：本页记录 FalxEngine 已实现的小型场景架构、项目级后处理、骨骼动画资产预览、ECS-UI / Rust Gameplay / Editor PIE、Shader 与材质 2.0、确定性资源生命周期与三阶段数值距离分桶世界流送、四端窗口显示帧控与多指针 UI 输入及 Gameplay 工具链加固里程碑，以及后续短中长期目标。

# 实施阶段

## 已完成里程碑

1. **核心运行时与四端发布基础**：基于 `bevy_ecs` 的公共 ECS、`glam` 数学与统一日志、跨平台 RHI（WebGPU / DX12 / PC Vulkan / Android Vulkan）、WESL + Naga Shader 反射与离线 SM6 DXIL / SPIR-V 编译、16 KiB 对齐签名 APK 导出。
2. **小型场景与目录式资产架构（当前基线）**：
   - 类 Unity 目录式工程（`project.toml`、`settings/`、`gameplay/`、`assets/` 自由目录、`.falx/` 懒构建派生缓存），彻底移除旧单文件 `project.falx`（v1/v2）与 `Legacy` 管线。
   - 双标识资源管线（文件内 UID 引用防断链 + 运行时 Package Path 加载），支持 glTF/GLB（多子网格/材质槽/TRS 动画）、PNG/JPG/HDR 导入、按平台 BC/ASTC 懒压缩、IBL 预计算与多 `.fpak` v3 挂载。
   - 组件化 `World`、自动变更追踪、严格两桶（`Transform` + `RenderState`）增量同步、正交间接句柄（`AssetHandle<T>`）GPU 缓存热更新，以及 4-Pass 前向 PBR（ShadowMap + 5 通道 PBR 多光源 + IBL Skybox + ACES ToneMap）。
   - 纯 Web 单工程浏览器编辑器工作台（场景层级、底部资源浏览器、上下文 Inspector、主场景与贴图/模型/材质多标签编辑器、RenderGraph 可视化面板），全托管于项目后端 `/api/*` 与 `/.falx/cache/web/<uid>.fcook` 异步流式加载。
   - 基准样例 `examples/small-scene/` 与迁移后的 `examples/pbr/` 通过 WebGPU（编辑器与独立 `falx-web-server` 发布包）、Windows DX12、Windows PC Vulkan 与 Android ARM64 Vulkan APK 四端自动化验证。 [公共架构](architecture.md)
3. **VFS 路由、磁盘 Cook 缓存与三端统一异步流式加载**：
   - 彻底移除 `.falx/manifest.json`、浏览器本地目录读取与前端 Wasm 压缩，磁盘流式扫描与 `DiskCooker` 解除 256 MiB 工程大小上限（已通过 1.05 GiB `examples/college-office` 实景验收）。
   - `.meta` 平台默认与显式覆写分离（Web 默认 BC5/BC7 不回写 `.meta`，显式覆写如 `rgba8_unorm` 严格落盘至 `.falx/cache/<platform>/<uid>.fcook`），块压缩尺寸自动对齐。
   - 独立 Web 发布服务端 `falx-web-server`（`PakSliceVfs`）将 `*.fpak` v3 切片映射为与编辑器一致的 `/.falx/cache/web/<uid>.fcook`；Web 编辑器、Web 发布端、Windows DX12/Vulkan 与 Android 统一使用 `AsyncAssetStreamer` + `LoadPolicy` 实现首帧即显示、其余资产渐进流式加载。 [设计规格](../../scope/2026-12-14-vfs-cook-async-streaming.md)
4. **内联 `bevy_ecs`、游戏内 ECS-UI、Rust 行为组件与双编辑器 PIE**：
   - 在 `engine/runtime/ecs/` 内联最小化 `bevy_ecs 0.20.1`（关闭 `bevy_reflect`、`backtrace`、`trace`）。运行时统一使用 Bevy ECS，保留双桶增量同步和间接句柄热更新。
   - 实现 Bevy 风格屏幕空间 ECS-UI（`.ui.toml`、`taffy 0.17.0` 布局、`cosmic-text 0.19.0` + 内置 OFL 回退字体、完整主流控件与九宫格图片、`UiStack`/`UiFocus` 逆序裁剪命中与 UI 优先输入拦截、`FeaturePoint::AfterOutput` 单通道 2D WESL UI 渲染）。
   - 场景和 UI 资产共用版本化的实体组件格式。Rust 行为按实体挂载，实例拥有独立的参数和生命周期。切换地图保留 `GameInstance`。编辑器支持原地试玩、组件操作、编译错误恢复以及独立的 UI 只读预览。详见[组件持久化规格](../../scope/2026-12-23-ecs-world-and-component-persistence.md)。
   - 打通四端统一 `boot.json` 多场景打包与异步 `load_scene` 切换，以及浏览器 WebGPU 与 Windows 原生双编辑器原地 PIE（独立 `WORLD_PLAY`、热行为重载、只读锁与无损 Undo 恢复）；多地图示例 `examples/gameplay-ui-demo/` 通过 WebGPU PIE/导出、DX12 与 PC Vulkan `--verify-offscreen` 及 Android APK 全链路验证。 [Gameplay 与 ECS-UI](gameplay-and-ui.md) · [设计规格](../../scope/2026-12-22-gameplay-ecs-ui-and-play-mode.md)
5. **Shader 与材质 2.0**：
   - 单文件 Surface WESL 2.0、自动多 Pass 合成与最小 Keyword 作用域推算、8 种延迟 ShadingModel、四级拆频 SRP Batcher 2.0、母材质任意深度继承、零重编 `DynamicMaterial`、`FLXSHD02`/`FLXMAT02` 二进制协议与全反射编辑器 Auto-UI。 [Shader 与材质 2.0](shader-and-material.md) · [设计规格](../../scope/2026-12-25-shader-material-v2.md)
6. **确定性资源生命周期与三阶段数值距离分桶世界流送**：
   - Layer 1：`AssetLifecycleManager` / `AssetLease` 引用计数、`SoftAssetRef<T>`、`AssetLoadMode`（默认 `Auto` 跳过隐藏实体重资产）、Grace TTL 与平台 CPU/VRAM 预算 LRU 淘汰、`GpuRetireQueue` 帧安全延迟释放、`MaterialHeap` 空块复用、`RenderStateDelta::RemoveEntity`、多阶段 `GpuReady` 状态机与 `RequestTicket` 取消、浏览器 `4 MiB` 分片解除 `16 MiB` 上限，以及 `falx-cli analyze` 依赖/首屏/分桶分析工具。
   - Layer 2 & 3：`WorldManifest`/`CellAsset` 三阶段按需流送、纯数值距离分桶（默认 `[64, 128, 256, 512, 1024]`m + 常驻 `Cell 0`）、显式 `SubLevel` 与自动分桶双入口、扁平无树化 `LodCutNode` + `GroupResidencyTable` 零闪烁原子互斥切换，以及 Web/Windows 共用 `Streaming` 编辑态流送面板（含手动 Pin 与安全保存不变量）。`examples/world-streaming-demo` 通过四端与云包全链路验证，`examples/starfall-front` 实测首屏节省 `367.44 MiB`（93.4%）。 [资源生命周期与世界流送](world-streaming-and-lifecycle.md) · [设计规格](../../scope/2026-12-25-resource-lifecycle-and-world-streaming.md)
7. **四端窗口显示帧控、多指针 UI 输入路由与 Gameplay 工具链加固**：
   - **窗口/显示与帧控**：新增 `settings/window.toml`、`BootManifest.window`、`WindowState` 资源与 `WindowCommand` 意图队列、RHI `gpu::Surface` 运行时 `PresentMode` 查询与重配（含 `Fifo` 回退）以及 PIE 窗口隔离；Windows 原生端落地 Per-Monitor V2 DPI、无边框全屏切换与位置恢复、RawInput/`ClipCursor` 光标锁定及混合高精度帧控；Web 与编辑器端补齐 Fullscreen/PointerLock/SafeArea/标题同步与异步输入批送；Android 落地 `FalxTheme` + `shortEdges` 刘海全屏、逻辑安全区、非阻塞帧控与完整按键映射。
   - **多指针 UI 输入与路由**：触控 `PointerId`/`TouchPoint` 彻底与鼠标左键解耦，新增持久化 v1 组件 `falx.hit_test`、逐指针 `UiFocus.pointer_captures` 与首阻断截断命中、修复 4 处现网点击穿透/事件累积缺陷，支持祖先链冒泡与 `ctx.stop_propagation()`、`Tab`/`Shift+Tab` + `Enter`/`Space` 键盘焦点、全端归一化滚轮与中文 IME。
   - **Gameplay 工具链加固**：`AssetRegistry` 自动识别行为入口（不污染辅助模块 `.meta`），`gameplay::source()` 全目录镜像并联合哈希支持多文件模块与 `include*!` 数据文件，`falx-editor` 与 `falx-web` 对称强制导出完整标准 `libm` 与 `compiler_builtins`（`falx-play-v5`），并修复多线程原生/Android `EntryWorld` 的跨线程 `GameplayFactory` 传递。四端自动化与硬件验证全绿。 [Gameplay 与 ECS-UI](gameplay-and-ui.md) · [公共架构](architecture.md) · [设计规格](../../scope/2026-12-27-window-display-ui-input-and-gameplay-toolchain.md)

## 项目级后处理

编辑器、Web 播放器和 Windows 播放器共用[项目渲染设置](architecture.md#项目级后处理)。支持 TAA、GTAO、手动和自动曝光、Bloom、景深、运动模糊、镜头光晕、暗角、色差、白平衡、全局调色、胶片颗粒和锐化。旧工程默认沿用四个基础通道。Android Vulkan 读取并保留配置，沿用基础通道，真机验收待完成。范围和平台要求见[后处理系统 V1](../../scope/2026-12-12-post-processing.md)。

## 骨骼动画资产预览

Web 编辑器可在独立的[模型预览世界](architecture.md#模型预览中的骨骼动画)中通过 GPU 蒙皮播放 GLB 动作。支持检查骨骼和挂件、筛选并连续播放片段，以及对照原地动作和实际位移。操作与缓存规则见[模型资源加载](asset-loading.md#glb-与-gltf-模型)。

## 后续目标

- **短期**：完善透明/半透明混合排序、阴影级联（CSM）与多光源阴影、编辑器 Gizmo 与场景拾取交互、增量资源包热更工具链；在 Windows/Android 实机继续扩展设备与驱动兼容矩阵。
- **中期**：场景中的骨骼网格渲染组件与动画播放、UI 动画曲线与可视化编辑器、基础物理与音频子系统、iOS Metal 宿主与 Xcode 打包、macOS 原生桌面支持、原生端多线程并行命令录制。
- **长期**：探索 GPU 驱动渲染（Indirect Draw / Meshlet）、遮挡剔除、细粒度纹理/几何流送与虚拟几何方案。

详细设计约束与阶段验收参见设计规格。[窗口显示、UI 输入与 Gameplay 工具链](../../scope/2026-12-27-window-display-ui-input-and-gameplay-toolchain.md) · [资源生命周期与世界流送分区](../../scope/2026-12-25-resource-lifecycle-and-world-streaming.md) · [Shader 与材质 2.0](../../scope/2026-12-25-shader-material-v2.md) · [Gameplay、ECS-UI 与 Play Mode](../../scope/2026-12-22-gameplay-ecs-ui-and-play-mode.md) · [VFS/Cook/异步流式架构](../../scope/2026-12-14-vfs-cook-async-streaming.md) · [小型场景架构](../../scope/2026-12-10-small-scene-architecture.md) · [总体设计](../../scope/2026-11-11-web-native-engine.md) · [图形接口和双端发布](../../scope/2026-11-12-gfx-pso-platform-export.md) · [Android APK 导出](../../scope/2026-11-12-android-apk-export.md)
