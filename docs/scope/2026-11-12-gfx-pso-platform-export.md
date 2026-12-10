> 由 scope skill 于 2026-11-12 生成
> 状态：已批准 2026-11-12
> 读者：实施 Agent 与审阅者

# FalxEngine 图形接口、PSO 与双端发布

## 目标

让同一个 Falx 工程能够发布为 Windows x64 DX12 原生游戏和浏览器 WebGPU 游戏。两端共享 Render 的绘制路径、Falx 的 `gfx` 接口和 WGSL 源码。Windows 播放器使用构建时编译的 SM6 DXIL 创建 PSO，Web 播放器在 Rust/Wasm 中通过浏览器 WebGPU 创建管线。

## 决策基线

### 需求决策

| 编号 | 结论 |
| --- | --- |
| R1 | 本地 CLI 从 `project.falx` 导出指定平台的 ZIP。由 CLI 启动的本地浏览器编辑器可以选目标、提交当前工程快照并下载 ZIP，命令行和浏览器调用同一套导出逻辑。 |
| R2 | Web ZIP 交付静态站点文件，部署后用支持 WebGPU 的浏览器打开。Windows x64 DX12 ZIP 交付原生播放器，完整解压后双击打开游戏窗口。两个播放器独立于编辑器运行。 |
| R3 | 发布功能以现有立方体、平面、颜色材质和相机场景为边界。另用小型 GPU 验证场景覆盖 `Texture2D` 和 `Texture3D` 的创建、上传和采样。可编辑贴图材质和外部纹理导入留待独立迭代。 |

### 技术决策

| 编号 | 结论 |
| --- | --- |
| T1 | `gfx` 是 Falx 的公共图形接口模块，`gfx::Device` 是动态派发的设备 trait。设备创建的 GPU 对象通过公共 `gfx` 类型引用，Render 和 Application 依赖该接口。 |
| T2 | 首版由 `WgpuDevice` 实现 `gfx::Device`。Windows 播放器明确选择 `wgpu` 的 DX12 后端，Web 编辑器和 Web 播放器明确选择浏览器 WebGPU 后端。`wgpu` 类型和转换逻辑归后端实现，自研 Device 可逐端替换。 |
| T3 | Render 的 `RenderPipeline` 组织相机的 Pass，`gfx` 的图形 PSO 表达单次绘制的管线状态。首版采用显式资源绑定布局，并在设备内复用等价的 PSO。 |
| T4 | WGSL 是唯一维护的 shader 源语言。Web 交付 WGSL，Windows 交付离线编译的 SM6 DXIL。CLI 在构建 Windows 播放器时使用 Naga 和 DXC，Windows 播放器通过 `wgpu` 的 DXIL passthrough 加载可信构建产物。 |
| T5 | 原生按 Game、Render、RHI 三线程有界交接。Web 在 Wasm 内依次执行同样的阶段，GPU 和文件等待异步处理。 |

本规范细化既有架构的原生交付和图形接口。首版允许以 `wgpu` 实现 Falx 自有接口，并将 Web 和 DX12 的导出组装统一移入本地 CLI。 [既有架构规范](2026-11-11-web-native-engine.md)

## 设计视图

### 功能设计

编辑器的导出入口提供 Web 和 DX12 两个目标。选择目标后，编辑器将当前工程序列化并提交给同源的本地导出 API。命令行入口读取指定的工程文件。两条入口都校验工程和目标，并调用公共导出逻辑。导出成功时返回完整 ZIP，失败时返回带阶段和目标的错误。导出使用独立的工程快照，工程保存状态由保存操作管理。

| 目标 | ZIP 内容 | 玩家入口 |
| --- | --- | --- |
| Web／WebGPU | HTML、浏览器宿主和生成的绑定、播放器 Wasm、WGSL、Web 目标的 `game.fpak` | 由静态 HTTP 服务托管，打开游戏页面 |
| Windows x64／DX12 | 原生 `.exe`、嵌入播放器的 SM6 DXIL、DX12 目标的 `game.fpak` | 完整解压后双击 `.exe`，在原生窗口内运行 |

`game.fpak` 承载运行时场景，沿用 Web 为 `1`、DX12 为 `2` 的目标值。Web 从发布目录按 HTTP 读取资源，Windows 从可执行文件所在目录读取资源，两端都使用 FileLoader。编辑器视口与 Web 播放器使用同一 Rust/Wasm 图形后端。Windows 播放器持续绘制和呈现，并处理窗口尺寸变化和关闭。

### 技术设计

#### 整体方案

```mermaid
flowchart LR
    Project["project.falx 或编辑器快照"] --> Build["本地 CLI 导出"]
    Shaders["公共 WGSL"] --> Build
    Build --> Web["Web ZIP：Wasm、WGSL、资源包"]
    Build --> Win["Windows ZIP：原生播放器、DXIL、资源包"]
    Render["公共 Render"] --> Gfx["gfx::Device、资源与 PSO"]
    Gfx --> Wgpu["WgpuDevice"]
    Wgpu --> WebGpu["浏览器 WebGPU"]
    Wgpu --> Dx12["D3D12"]
```

宿主负责窗口或 Canvas 的生命周期，并在运行入口装配对应的设备和呈现目标。Cargo 以 `wasm32-unknown-unknown` 构建浏览器播放器和编辑器，以 `x86_64-pc-windows-msvc` 构建 Windows 播放器。独立播放器通过公共 runtime 加载构建产物，工程序列化、资源加工和 ZIP 组装由编辑器工具承担。

#### 资源、命令与 PSO

- Render 的 `Texture2D` 和 `Texture3D` 持有 `gfx::Texture`，Render 的 Buffer 封装持有 `gfx::Buffer`。后端根据公共描述创建具体对象，纹理维度、格式、用途和范围由描述表达。采样或渲染附件使用纹理视图。
- 设备创建资源、绑定布局、管线和命令编码器。命令编码及提交接收同一设备创建的 `gfx` 对象，创建描述、数据和标量参数使用公共类型。跨设备引用在后端调用前返回错误。
- 图形 PSO 描述包含 shader 入口、顶点输入布局、资源绑定布局、图元拓扑、光栅化、深度、混合、附件格式和采样数。PSO 的复用按设备和完整管线状态确定。每个 Pass 选择附件和已创建的 PSO，并绑定该次绘制使用的 Buffer、纹理视图、采样器或常量。
- Render 通过对象引用组织面向渲染目标的工作，RHI 阶段拥有 GPU 编码、提交、呈现和完成跟踪。原生交接传递拥有生命周期的工作和资源引用，浏览器在 Wasm 中完成对应操作。帧提交所用资源在 GPU 完成前保持有效，呈现目标缩放或关闭时随相关工作完成回收。

#### Shader 构建与运行

1. CLI 选择目标，并读取公共 runtime 的内置 PSO 描述。描述提供 shader 入口和显式绑定布局，供离线构建和 Render 创建管线共同使用。Web 构建将 WGSL 随包交付，浏览器后端创建对应的 shader 模块和管线。
2. Windows 构建用 Naga 校验 WGSL，并按目标 PSO 的显式布局生成 HLSL。离线转换按固定的 `wgpu` 与 Naga 版本处理 DX12 的顶点输入语义、寄存器和采样器映射。CLI 用 DXC 为每个所需阶段生成 SM6 DXIL，并将字节码与入口元数据嵌入原生播放器。首版基础光栅化以 `vs_6_0` 和 `ps_6_0` 为离线目标。
3. Windows 运行时选择支持 SM6 的 DX12 适配器，通过 `wgpu` passthrough 创建 shader 模块，使用与离线构建一致的布局和状态创建 D3D12 PSO。Windows 的 shader 输入由本次构建控制，外部场景包经 FileLoader 提供场景数据。
4. 工具链、shader 入口或布局转换失败时，CLI 返回具体诊断。播放器初始化、目标资源读取、PSO 创建失败或设备丢失时，从当前运行入口报告错误，并结束相关提交或呈现工作。

[Naga 到 DX12 的 shader 路径](https://github.com/gfx-rs/wgpu/blob/v30.0.1/wgpu-hal/src/dx12/device.rs#L311-L428) · [wgpu DXIL passthrough](https://docs.rs/wgpu/latest/wgpu/struct.Device.html#method.create_shader_module_passthrough)

#### 导出数据流

CLI 或同源 API 将工程内容和目标交给共用的构建入口。入口解码项目，按目标加工 `game.fpak`，准备相应播放器和 shader，组装 ZIP。ZIP 完整生成后才发布给命令行或浏览器下载。各目标分别解析自身资源包的目标值，加载成功后由 Application 驱动同一条 Render 路径。

### 预估改动面

| 范围 | 预估改动 |
| --- | --- |
| Runtime 图形、Render 和 Application | 公共 `gfx` 设备与资源对象、`wgpu` 后端、PSO 和命令路径、Game／Render／RHI 的资源交接。 |
| 平台和播放器 | Windows 原生窗口与 DX12 呈现、浏览器 Wasm 绑定和 Canvas 呈现、共享的运行资源入口。 |
| 构建、CLI 和编辑器 | Shader 离线编译、目标播放器构建、ZIP 组装、同源导出 API、浏览器目标选择和下载。 |
| 验证和知识 | 更新 CLI、宿主和浏览器验证，补齐实际 Windows 播放器与两端 GPU 纹理验证。实现后更新 `docs/wiki/engine/architecture.md`、`docs/wiki/engine/roadmap.md` 和 `docs/wiki/engine/engine.md`。 |

## 验收

- 同一工程经命令行分别导出 Web 和 DX12 → 两个 ZIP 均可解压和独立启动，两个 `game.fpak` 的目标和场景内容可核对。CLI 启动的编辑器能为两个目标下载与对应命令行产物结构一致的 ZIP，导出反映提交时的工程快照。保留 CLI 输出、下载记录与包内容检查。
- Web 编辑器预览和静态部署的 Web 游戏 → 浏览器 WebGPU 绘制对应场景，GPU 创建、编码和提交由 Rust/Wasm 执行，ZIP 内容为静态站点所需文件。通过实际浏览器画面、后端记录和包内容核对。
- Windows 游戏双击启动 → 原生窗口中的 DX12 后端绘制立方体和平面，缩放后继续呈现并可正常关闭。通过原生运行记录和画面验证 DX12 适配器、PSO 创建与实际呈现。
- Windows 离线 shader 构建 → 构建证据包含阶段、入口和 SM6 DXIL，发布播放器的 shader 输入为嵌入的 DXIL，正常启动时直接走 passthrough。通过产物检查和实际 DX12 管线创建记录验证。
- 统一图形接口和 PSO → 两端绘制使用同一公共 Render 路径。布局和状态相同的 PSO 在同一设备内复用，变更管线状态能选出匹配的 PSO。通过依赖检查、管线创建次数和绘制结果验证。
- 两端 GPU 纹理场景 → `Texture2D` 和 `Texture3D` 经 `gfx::Texture` 创建、上传和采样，画面或 GPU 回读能区分两类纹理的预期数据。保留两个后端的验证结果。
- 损坏工程、目标不符、shader 编译失败或设备初始化失败 → 对应入口返回可识别的错误，只有完整构建结果进入发布输出。通过失败场景和已存在产物检查验证。
- 编辑器保存、重开和视口交互 → 原有工程可载入、修改并保存，新导出的 Web 和 DX12 包读取同一场景内容。通过现有浏览器回归流程和双端导出验证。
