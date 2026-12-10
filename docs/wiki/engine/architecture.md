> 摘要：本页记录 FalxEngine 的模块依赖、Foundation、RHI、前向 PBR、Shader 与材质构建、平台宿主和项目格式。

# 公共架构与数据流

## Runtime、Editor 与 Tools

`engine/runtime/` 是单个 `falx-runtime` 库。Foundation、ECS、Platform、FileSystem、FileLoader、Scene、Render、RHI 和 Application 是库内模块。`engine/launchers/` 下的 Windows、Web 和 Android 启动器依赖这个库，分别提供 Win32 窗口、浏览器 Wasm 和 Android NativeActivity 的入口。`engine/editor/` 下的 `falx-editor` 是单个 Cargo 包，提供工程快照、编辑服务和浏览器绑定。需要创建 GPU 设备的入口按目标平台启用 `wgpu-backend`。 [Runtime 清单](../../../engine/runtime/Cargo.toml) · [Editor 清单](../../../engine/editor/Cargo.toml)

`engine/tools/` 下每个 Rust 工具各有一个 Cargo 包。`falx-cli` 提供命令行入口并调用两个构建库。`falx-shader-build` 负责 WESL 链接、Shader 反射、变体生成及各平台的 Shader 产物编译。`falx-build` 负责场景编码与资源打包，供 CLI 导出和编辑器预览共用。 [CLI](../../../engine/tools/cli/Cargo.toml) · [Shader 构建](../../../engine/tools/shader-build/Cargo.toml) · [资源构建](../../../engine/tools/resource-build/Cargo.toml)

下图展示主要使用关系。

```mermaid
flowchart LR
    Editor["Editor"] --> App["Application"]
    Launcher["游戏 Launcher"] --> App
    subgraph Runtime["falx-runtime"]
        App --> Game["Game / World"]
        App --> Render["Render / RenderScene"]
        Game --> ECS["公共 ECS"]
        Render --> ECS
        Render --> Gfx["RHI Device / CommandEncoder / Queue"]
        Wgpu["WgpuDevice"] --> Gfx
        ECS --> Foundation["Foundation"]
    end
```

Game 与 Render 都使用 `engine/runtime/ecs/` 的稀疏组件存储、实体代次检查、查询和顺序系统调度。Entity 包含存储归属与代次，回收后重用索引会生成新的有效句柄。[ECS 实现](../../../engine/runtime/ecs/ecs.rs)

## Foundation 数学与日志

`foundation::math` 通过 Cargo 本地依赖使用 `engine/third_party/glam` 源码。兼容管线与 PBR 共用模型、法线和相机变换。相机采用右手系，Y 向上，NDC 深度为 `[0, 1]`。CPU 用相对相机的坐标计算投影，PBR 按 Shader 反射布局上传列主序矩阵。场景文件和浏览器接口沿用显式数值字段与字节布局。 [数学模块](../../../engine/runtime/foundation/math.rs)

`foundation::log` 提供 Falx 日志宏、子系统 target 和级别配置。宿主在创建设备和启动工作线程前初始化日志。CLI 和 Windows 播放器将日志写入 `stderr`，Wasm 写入浏览器控制台，Android 写入 logcat 并使用 `FalxEngine` 标签。CLI 和 Windows 播放器可通过 `RUST_LOG` 覆盖过滤配置。 [日志模块](../../../engine/runtime/foundation/log.rs)

## World、RenderScene 与视图

每个 World 对应一个 RenderScene，两侧拥有各自的 ECS 存储。Application 从游戏实体提取自有数据，RenderScene 维护源实体到渲染实体的映射，处理新增、更新和删除。渲染阶段使用渲染侧数据生成工作。[Application](../../../engine/runtime/application/application.rs) · [RenderScene](../../../engine/runtime/render/render.rs)

GameView 绑定一个 World 和一个 Viewport，引用相机集合并指定 MainCamera。同一 World 可以供多个 GameView 使用。Camera 指定 RenderPipeline，输出使用 RenderTarget。MainCamera 的目标取自所属 GameView 的 Viewport，其他相机按配置绑定目标。

相机通过 PipelineId 选择 RenderPipeline。兼容管线绘制旧场景的颜色材质。前向 PBR 管线使用常驻索引网格，由 GPU 变换顶点、法线并计算方向光照。前向 PBR 管线选择材质的 Shader Pass，Render Graph 按资源依赖调度该管线的 ForwardOpaque 和 ToneMap。ForwardOpaque 写入线性场景色和深度，ToneMap 读取场景色并根据输出格式完成颜色转换。 [场景](../../../engine/runtime/scene/scene.rs) · [帧工作](../../../engine/runtime/render/frame.rs) · [Render Graph](../../../engine/runtime/render/graph.rs) · [PBR 渲染](../../../engine/runtime/render/pbr_renderer.rs)

## 图形接口与管线

`gpu::Device` 创建资源、视图、绑定布局以及图形和计算 PSO。`CommandEncoder` 录制图形、计算与复制命令，`Queue` 按序提交命令缓冲并返回 `SubmissionId`。渲染器根据提交完成状态复用帧内资源，回读按对应提交推进。`Surface` 管理窗口图像的获取和呈现。`WgpuDevice` 实现 Windows DX12 和 Vulkan、浏览器 WebGPU 与 Android Vulkan。 [RHI 接口](../../../engine/runtime/rhi/api/gpu.rs) · [wgpu 后端](../../../engine/runtime/rhi/wgpu/gpu_device.rs)

图形 PSO 包含 Shader 入口、变体、顶点输入、绑定布局、渲染状态和附件格式。Render 根据场景和目标格式准备首帧 PSO，绘制沿用已准备的管线对象。RHI 缓存同一设备内可复用的管线。 [PSO 预热](../../../engine/runtime/render/pbr_renderer.rs) · [PSO 描述](../../../engine/runtime/rhi/api/gpu.rs)

`.shader.toml` 声明 `.wesl` 源码、入口、属性、变体和渲染状态。`.material.toml` 选择 Shader 并保存材质参数和纹理引用。项目的 WESL 包根是工程目录，引擎的包根是 `engine/assets/shaders/`。同包模块使用 `import` 复用声明，项目通过 `falx::` 导入引擎的 `public` 声明。构建器向 WESL 链接器提供两套源码，并记录链接用到的源文件。Naga 校验生成的 WGSL，并反射各入口的绑定、顶点输入和缓冲布局。 [源码加载与链接](../../../engine/tools/shader-build/assets/source.rs) · [内置 Lit](../../../engine/assets/shaders/lit.wesl)

`source = "material"` 收集已引用材质实际使用的组合。构建器按每个 Pass 将这些组合与 `source = "render_pipeline"` 维度的允许值展开为笛卡尔积。Pass 可以用 `pipeline_values` 缩小取值范围，用 `keep` 补入必须构建的完整组合。 [变体生成](../../../engine/tools/shader-build/assets.rs)

Web 交付链接后的 WGSL、`override` 值和反射元数据。DX12 用 Naga 生成 HLSL，再用 DXC 生成 SM6 DXIL。PC 和 Android 的 Vulkan 播放器使用 Naga 生成的 SPIR-V。原生 Shader 产物由导出器编译并嵌入播放器。 [Shader 反射与各端产物](../../../engine/tools/shader-build/assets/reflection.rs) · [原生播放器入口](../../../engine/launchers/native/native_launcher.rs)

## 浏览器、Windows 与 Android 宿主

`falx-cli` 提供本地编辑器、文本项目打包、变体检查、目标导出和静态托管。浏览器编辑器通过同源 API 提交工程快照，CLI 读取工程文件，两条入口调用同一目标打包函数。Web 包提供静态文件。Windows DX12 和 Vulkan 包提供 `FalxGame.exe` 和 `game.fpak`。Android 导出交付调试签名的 APK。 [CLI 入口](../../../engine/tools/cli/cli.rs) · [发布组装](../../../engine/tools/cli/export.rs)

Platform 的静态服务器监听 `127.0.0.1`，处理 GET、HEAD、字节范围和 ETag／If-Range。由 CLI 启动的编辑器额外提供导出 POST 路由。[HTTP 服务](../../../engine/runtime/platform/http_server.rs)

`falx-web` 和 `falx-editor` 分别生成游戏与编辑器 Wasm。浏览器宿主通过生成的绑定处理 Canvas、输入和文件请求。Wasm 依次执行 Game、Render 和 RHI，`WgpuDevice` 在 Wasm 中管理 GPU 资源、编码和提交。呈现路径最多保留两个在途提交。[浏览器入口](../../../engine/runtime/application/browser.rs) · [浏览器宿主](../../../engine/launchers/web/host/engine.js)

Windows 播放器由 Win32 窗口承载。Game、Render 和 RHI 之间使用有界通道传递场景快照与帧工作。Render 到 RHI 的通道可保存一份等待 RHI 的帧工作。通道满时，Render 线程等待。RHI 线程录制后端命令、提交和呈现，窗口主线程处理尺寸变化和退出。 [原生入口](../../../engine/launchers/native/native_launcher.rs)

Android NativeActivity 用独立的 Game 和 Render 工作线程准备帧，由 Activity 的原生事件线程编码和呈现。Activity 暂停或窗口销毁时释放 Vulkan Surface，恢复后从当前窗口重建。播放器用 Android 资产管理器读取 APK 内的 `assets/game.fpak`。[Android 播放器](../../../engine/launchers/android/android_launcher.rs) · [APK 构建](../../../engine/tools/cli/android_build.rs)

## 文件访问与格式

FileSystem 提供异步元信息、范围读取与写入。浏览器 HttpFileSystem 使用 HEAD、Range 和条件 PUT，LocalFileSystem 使用已获得的目录句柄。HTTP 忽略 Range 时，宿主流式丢弃前缀并收集请求范围。原生 LocalFileSystem 使用标准库文件操作，播放器在帧循环启动前加载场景。[FileSystem](../../../engine/runtime/filesystem/filesystem.rs) · [浏览器文件宿主](../../../engine/launchers/web/host/file-system.js)

FileLoader 先读取包头与索引，再读取请求的条目，检查版本、目标、索引范围与依赖，并缓存解析结果。资源构建工具负责编码与写包。编辑预览先生成资源包，再经 FileLoader 加载。[FileLoader](../../../engine/runtime/fileloader/fileloader.rs) · [资源构建](../../../engine/tools/resource-build/resource_build.rs)

工程和场景数据使用小端二进制编码。读取器同时支持旧项目和带 Shader、材质依赖的项目快照。

| 文件 | 签名与主要内容 |
| --- | --- |
| 工程源 `project.falx` | `FLXPRJ01`、版本、工程名称及内嵌场景数据。版本 2 还保存工程目录中的文本资产和纹理源文件。 |
| 运行场景 | `FLXSCN01`、版本、相机和对象。版本 2 还保存材质、贴图、对象的材质引用和 Web Shader 库。 |
| 资源包 `game.fpak` | `FLXPACK1`、版本、目标、条目数、索引长度、条目索引与数据区 |

目标值 0 表示通用，1 表示 Web，2 表示 DX12，3 表示 Android Vulkan，4 表示 PC Vulkan。当前资源类型值 1 表示场景。每个索引条目包含资源 ID、类型、偏移、长度、版本与依赖 ID。包头长 24 字节，无依赖索引条目长 32 字节。 [工程快照](../../../engine/editor/project/project.rs) · [渲染资产](../../../engine/runtime/fileloader/assets.rs)

v1 场景最多包含 1024 个对象，单条目读取上限为 16 MiB。包索引上限为 1 MiB，条目数上限为 4096。实际限制由格式读取器统一检查。

## 编辑与保存

Editor Service 维护最多 64 步历史，通过事务校验修改。保存完成后，编辑器记录实际写入的源数据快照，通过比较当前内容与该快照判断是否存在未保存修改。保存期间继续编辑会保留新的未保存状态。下载工程和资源包导出分别交付对应文件。

本地保存依据文件时间和大小检查外部变化。HTTP 通过 ETag 或 Last-Modified 进行版本检查，写入需要服务支持条件请求。缺少版本标识的 HTTP 来源，其变更检测能力取决于服务提供的元信息。HTTP 保存能力由用户按服务配置启用。[编辑服务](../../../engine/editor/service/editor_service.rs) · [浏览器编辑入口](../../../engine/editor/ui/editor.js)
