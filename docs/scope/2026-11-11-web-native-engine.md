> 由 scope skill 于 2026-11-11 生成
> 状态：已批准 2026-11-11
> 读者：实施 Agent 与审阅者
> 文档定位：总体架构与阶段目标。用户于 2026-11-11 授权检查后启动首版实现。

# FalxEngine 浏览器原生游戏引擎规范

## 目标

使用 Rust 构建浏览器优先的跨平台游戏引擎。编辑器的 UI、编辑逻辑、场景运行与渲染全部在浏览器内执行，基础使用无需本地引擎后台。用户可以创建独立项目，编辑场景和资源，生成可通过 URL 访问的 Web 游戏，也可以使用同一套运行时发布原生平台游戏。

本规范统一产品范围、目录、依赖、资源流程和阶段目标。本文替代此前待审稿。本次代码实施按“首个框架版本”交付，其余阶段目标按后续迭代细化。[此前待审稿](2026-11-09-engine-architecture-roadmap.md)

## 决策基线

### 需求决策

| 编号 | 结论 |
| --- | --- |
| R1 | 编辑器以浏览器为完整宿主，UI、编辑逻辑和场景渲染直接在浏览器执行；基础编辑与 Web 导出不依赖本地后台、原生预览窗口或画面传流。 |
| R2 | 最终游戏目标为 Web、Windows、macOS、iOS 和 Android；各平台复用公共运行时。 |
| R3 | 短期完成创建项目、简单场景编辑、保存、重新打开、预览、资源加工打包和 Web 导出的完整流程，并保留 DX12 原生验证。 |
| R4 | 首版以内置基础模型、材质配置和相机为内容范围，支持变换编辑与相机控制；不包含项目自定义游戏逻辑，外部模型和纹理格式导入在后续接入。 |
| R5 | 首版同时支持 HTTP 和本地文件访问，两种来源复用同一文件接口、工程和资源加载流程，不形成两套编辑器。 |
| R6 | 工程拥有独立描述、源资源、场景、材质和构建配置；缓存、中间产物与最终发布包分别管理。 |
| R7 | 源资源先转换为引擎自有运行资源格式，再装入引擎自有资源包格式；运行资源格式与包容器格式是两个不同约定。 |
| R8 | Web 导出包可部署到 HTTPS 托管环境，形成可访问 URL；游戏运行时不依赖编辑器服务。本规范不绑定托管厂商，不要求首版内置自动上传发布。 |
| R9 | 本地文件通过浏览器授权访问；HTTP 存储按服务端实际能力读写。只读来源可以加载，不能虚报保存成功。 |
| R10 | 首版面向单人编辑，不支持多人并发修改合并；HTTP／文件来源的统一不引入自动双向同步要求。 |
| R11 | 首阶段使用传统光栅化渲染，Web 路径仅支持满足要求的 WebGPU 环境，不提供 WebGL2 回退；Nanite 类虚拟几何属于长期方向。 |

### 技术决策

| 编号 | 结论 |
| --- | --- |
| T1 | 公共核心使用 Rust，编译为浏览器 Wasm 或目标平台原生代码；平台适配、日志、ECS、FileSystem、FileLoader、场景、Render 和 RHI 等核心系统自研。 |
| T2 | 允许标准库、系统 SDK、官方编译工具、API 声明绑定和绑定生成工具；编辑器允许成熟 UI 组件及必要依赖。不采用现成引擎、窗口管理或跨 API 渲染抽象替代自研核心。 |
| T3 | 源码明确分为 `source/runtime/` 和 `source/editor/`。允许 editor 使用 runtime；runtime package 的编译依赖、公开类型、build script 和运行加载不得依赖 editor 或编辑器专用库。 |
| T4 | 编辑器与独立游戏使用相同的 Application、ECS、Scene、FileLoader、Render 和 RHI；编辑器不另建运行时或 Renderer。 |
| T5 | RHI 包含 WebGPU、DX12、Vulkan、Metal 的后端边界。短期实现浏览器 WebGPU 和 DX12 原生验证，后续补齐 Vulkan、Metal 和移动平台交付。 |
| T6 | 采用 Game／Render／RHI 三阶段职责。原生宿主使用三线程；Web 首版串行调度三个阶段，文件、网络和 GPU 等待异步处理，后续支持 Worker 并行。 |
| T7 | `source/runtime/filesystem/` 定义通用 FileSystem，首版提供 HttpFileSystem、LocalFileSystem；按后端能力支持异步读写、范围／流式读取和文件元信息。 |
| T8 | `source/runtime/fileloader/` 定义运行资源格式与资源包格式，并实现包索引、条目读取、类型解析、依赖解析和资源缓存；它通过 FileSystem 访问底层数据，不再定义并行的文件读取抽象。 |
| T9 | `source/editor/tools/build/` 依赖 runtime 的格式定义，执行源资源校验、依赖收集、目标转换和包写入；runtime 不依赖构建工具或编辑器工程格式。 |
| T10 | 浏览器内编辑状态由 editor 管理，运行场景由 runtime 管理。editor 将编辑命令转换为 runtime 公共操作；runtime 接口和队列不引用编辑命令、撤销历史或 editor 类型。 |
| T11 | 浏览器 Web 导出组装预构建引擎 Wasm、浏览器宿主、Shader、运行配置和自有资源包，不要求浏览器执行 rustc 或原生 SDK。原生编译使用对应本机工具链或构建服务，不能成为浏览器基础流程的前置步骤。 |
| T12 | 自研 ECS 属于 runtime 公共基础设施，独立放在 `source/runtime/ecs/`，提供实体、组件、查询与系统调度能力，Game 与 Render 均基于它组织数据和执行逻辑。World 与 RenderScene 分别拥有各自的 ECS 状态并一一对应，通过提取数据同步。 |
| T13 | 每个 GameView 绑定一个 World 和一个 Viewport，引用多个 Camera 并指定其中一个为 MainCamera；同一 World 可以拥有多个 GameView，共用对应的 RenderScene。 |
| T14 | 每个 Camera 绑定一个 RenderPipeline，表示该相机的一次完整渲染流程；所有相机输出统一使用 RenderTarget，MainCamera 的最终输出绑定到所属 GameView 的 Viewport 所提供的 RenderTarget。框架不把其他 Camera 限制为离屏相机。 |
| T15 | 编辑器和独立游戏复用同一套 World、RenderScene、GameView、Camera、RenderPipeline 与 RenderTarget 模型。 |

## 设计视图

### 功能设计

#### 编辑器工作流程

用户访问编辑器页面，创建或打开工程，并配置访问文件所需的目录授权或 HTTP 地址及凭据。UI 展示项目入口、场景层级、属性、视口、日志和构建结果。编辑逻辑和 runtime 在当前浏览器中更新场景，WebGPU 直接绘制视口。

用户可以放置内置模型、调整变换、材质配置和相机，执行必要的撤销重做，并保存工程。editor 负责工程内容的序列化与保存事务，通过 FileSystem 写入；工程写入完成后才确认已保存。权限失效、网络失败或外部版本变化时，保留未保存状态并显示对应错误。

预览和独立游戏使用同一套运行资源加载逻辑。源资源变化后，由编辑器构建工具更新相应运行产物，再交给 FileLoader 加载；runtime 不执行源格式导入，也不读取工程的编辑历史。

#### 工程、构建与发布

工程源数据与游戏运行数据分开：

- 工程数据：`project.falx`、源资源、场景与材质配置、构建设置，以及后续游戏代码。
- 中间产物：导入缓存、目标运行资源文件、临时资源包和构建工作数据，可从源数据重建。
- 发布产物：引擎运行程序或 Wasm、启动配置、Shader 与资源包，能够脱离编辑器运行。

Web 导出在浏览器内完成当前内容范围所需的转换、写包和发布包组装。用户取得产物后，由用户或部署工具将其放入 HTTPS 托管环境，通过 URL 运行游戏。取得导出文件与完成托管部署分别验收，不把导出成功当作已经上线。

原生发布复用同一工程和运行时，通过对应 SDK 编译与打包。原生 SDK 专用工具在浏览器外执行；浏览器编辑、预览和 Web 导出仍可独立完成。

#### 大资源访问

HTTP 和本地文件只是 FileSystem 的具体实现，场景和资源数据结构不因位置不同而变化。HTTP 写入、目录访问和范围读取取决于服务端能力；本地访问取决于宿主文件 API 与用户授权。只读来源仍可加载；向只读来源写入、执行不支持的操作或缺少所需权限时，需要返回明确错误。

项目总量、磁盘或远端存储、浏览器缓存、Wasm 内存和 GPU 显存分别管理。资源包按索引读取所需条目，不默认整包下载或全部常驻。HTTP 服务忽略 Range、资源被替换、读取被取消或响应截断时，FileSystem 和 FileLoader 必须正确收敛，不无限重试或积压。

文件字节缓存可以在 FileSystem 内部处理，运行资源解析结果和驻留缓存归 FileLoader，GPU 资源归 Render／RHI 管理。缓存依据对应路径或资源标识及内容版本判断有效性。OPFS 可以用于浏览器缓存，但不能成为源工程的唯一持久化保证。

### 技术设计

#### 模块与职责

| 模块 | 职责 | 边界 |
| --- | --- | --- |
| Foundation | 日志、错误、时间、数学和同步基础能力 | 不拥有场景、窗口或帧循环 |
| Platform | 浏览器与原生的输入、文件、网络、窗口、调度和生命周期适配 | 封装系统 API，不理解工程或资源格式 |
| FileSystem | 通用文件路径、元信息、异步读写、范围／流式读取及能力错误 | 不认识资源标识、包索引或 editor |
| FileLoader | 自有资源与包格式、索引和条目读取、类型解析、依赖与 CPU 侧资源缓存 | 依赖 FileSystem，不依赖 editor 或构建工具 |
| ECS | 通用实体、组件存储、查询与系统调度 | 依赖 Foundation，不依赖 Game、Render、RHI 或 editor 的业务类型 |
| Scene（Game 层） | 基于 ECS 的 World、变换、Camera 与 GameView，以及游戏侧系统 | 使用公共 ECS，提供场景与视图操作，不引用编辑器私有类型 |
| Render | 基于 ECS 的 RenderScene、渲染组件与系统，组织可见性、材质、视图、RenderPipeline 和上传工作 | 使用公共 ECS、提取数据与 RHI，不并发访问可变 World |
| RHI | Device、RenderTarget 所需 GPU 资源、命令、同步、提交、呈现和能力查询 | 后端实现适配 WebGPU／DX12／Vulkan／Metal |
| Application | 运行配置、启动退出、帧循环和三阶段调度 | 组合公共运行能力，不读取工程描述 |
| Launchers | 原生或 Web 游戏的薄启动入口 | 装配后端并启动 Application，不包含游戏逻辑或编辑器功能 |
| Editor Service | 编辑事务、撤销重做与 UI 操作处理 | 使用 runtime 公共场景接口 |
| Editor Project | 工程描述、源文件组织、工程保存与导入记录 | 使用 FileSystem，不被 runtime 依赖 |
| Editor UI／Web Host | 工具界面、Wasm 装载与浏览器交互 | 编辑器 UI 与独立游戏宿主分别组织 |
| Build Tools | 资源转换、写包、Web 导出和原生构建接入 | 使用 runtime 格式；原生 SDK 不能进入浏览器必需依赖 |

Foundation 提供基础能力；Application 组织引擎运行；Launchers 只是独立游戏的启动壳。编辑器宿主可以直接使用 Application，不需要经过独立游戏 launcher。

#### 依赖关系与数据所有权

以下箭头表示使用关系：

```text
Editor UI / Web Host → Editor Service / Project / Build Tools → Runtime 公共能力
Runtime Application → Scene（Game）/ FileLoader / Render
Scene（Game）→ ECS → Foundation
Render → ECS / RHI 接口
FileLoader → FileSystem → Platform
具体 RHI 后端 → RHI 接口 / Platform
游戏 Launcher → Application + 所选 RHI 后端
```

宿主选择并装配具体后端，公共 Render 不依赖某个后端实现。runtime 不导入 editor 的 package、默认 feature、build script 或公开类型。独立 runtime／launcher 的编译依赖与最终游戏包不包含 editor 专用实现；资源加工与发布打包仍可调用 editor 工具，但不将工具链接或加载进游戏。共享 workspace 与锁文件不改变上述规则。

运行时公共配置和数据格式由 runtime 定义，editor 按这些定义生成产物。工程的元数据、源文件索引、导入记录、撤销历史与保存业务属于 editor，不能迁入 FileSystem 或 FileLoader。

#### FileSystem 与 FileLoader

FileSystem 统一提供文件操作。HttpFileSystem 使用 HTTP 服务，LocalFileSystem 在浏览器中使用获授权的文件能力，在原生平台使用对应文件实现。FileSystem 可以处理通用写入，但不决定工程要保存哪些业务数据，也不调用 editor 的保存逻辑。

FileLoader 根据资源标识定位资源包中的条目，再把包文件路径和读取范围交给 FileSystem。包索引、资源依赖、资源类型和格式版本均由 FileLoader 解释。FileSystem 不解析资源包，也不为资源加载增加另一套 I/O 接口。

runtime 场景和渲染使用 FileLoader 提供的运行资源数据。FileLoader 不直接调用图形 API；GPU 创建、上传与回收由 Render／RHI 组织。资源加载、CPU 数据驻留与 GPU 使用结束分别跟踪，不能因文件读取完成就提前释放仍被后续阶段使用的数据。

#### 自定义资源格式与打包

```text
构建：源资源 → 校验与依赖收集 → 按目标转换 → 自有运行资源 → 自有资源包
运行：资源标识 → 包索引 → FileSystem 范围读取 → 运行资源解析 → Render / RHI
```

| 约定 | 内容 | 定义与读取 | 生成 |
| --- | --- | --- | --- |
| 运行资源格式 | 加工后的场景、模型、纹理、材质等数据，包含类型、版本、依赖及目标载荷 | `source/runtime/fileloader/` | `source/editor/tools/build/` |
| 资源包容器格式 | 包头、版本、目标标识、条目索引和数据区；条目可定位到偏移与长度 | `source/runtime/fileloader/` | `source/editor/tools/build/` |
| 运行配置 | 启动场景、运行资源包与运行选项 | `source/runtime/application/` | editor 构建工具 |
| 工程描述 | 源数据组织、构建配置和工程版本引用 | `source/editor/project/` | editor 工程管理 |

FileLoader 内部承载格式与读取职责，不额外引入独立包文件系统或另一层资源读取抽象。editor 构建工具复用 runtime 的格式定义来转换和写包，runtime 不依赖写包工具。首阶段仅实现内置场景所需类型，外部源格式导入仍在后续阶段。

不同目标平台可以生成不同的 Shader、纹理和其他目标载荷，格式和加载约定保持一致。读取前检查格式版本、资源类型、目标能力、索引范围与条目长度，依赖缺失或数据无效时返回具体错误。

本规范固定格式职责和构建／加载关系，不固定包扩展名、字节字段布局、压缩算法或块大小，也不增加加密、补丁和自动更新需求。具体格式设计属于相应阶段的专项设计。

#### ECS、场景与视图

ECS 是 Game 与 Render 共用的基础设施，提供实体、组件、查询与系统调度，保持业务无关。Game 层基于 ECS 组织 World 的游戏数据与系统；Render 层同样基于 ECS 组织 RenderScene 的渲染数据与系统，贯穿场景更新、可见性处理和渲染准备。

World 与 RenderScene 生命周期一一关联，但分别拥有 ECS 状态。提取阶段将游戏侧变化交给 Render，由渲染侧系统更新对应数据并组织后续渲染。两侧复用 ECS 实现，分别管理实体与组件；游戏对象和渲染对象的关联随提取维护，不能假定两侧实体编号相同。Render 不并发读写 Game 的可变 ECS 存储。

```text
World（Game ECS 状态）1 ←→ 1 RenderScene（Render ECS 状态）
  ↑
  └── GameView（同一 World 可有多个）
        ├── World 引用：恰好一个
        ├── Viewport → 呈现用 RenderTarget
        └── Camera 集合
              ├── MainCamera → RenderPipeline → Viewport.RenderTarget
              └── 其他 Camera → RenderPipeline → 配置的 RenderTarget
```

GameView 定义观察哪个 World、使用哪些 Camera，以及最终呈现到哪个 Viewport。Camera 使用所属 World 的场景数据，MainCamera 必须属于该 GameView 的 Camera 集合。多个 GameView 观察同一 World 时复用 RenderScene，各自组织相机与输出。

RenderPipeline 表示相机完整的渲染流程，可以包含多个 Pass；它不同于 RHI 中单次绘制所用的 GPU 管线状态。渲染输出统一绑定 RenderTarget，Viewport 提供面向最终呈现的目标。其他相机可以绑定所需的 RenderTarget，框架不按“主相机／离屏相机”固定两套能力。多相机之间的目标读写依赖在 RenderPipeline 专项设计中定义。

Viewport 对接宿主呈现与底层设备，提供最终输出的 RenderTarget；具体设备与呈现对象的映射在 RHI 专项设计中定义。目标的尺寸变化、重建和释放必须遵守 GPU 使用周期。编辑器视口和发布游戏都通过这些公共对象接入渲染。

总体设计确定对象关系与职责。首个框架版本采用稀疏组件存储与顺序系统调度，具体接口与后端实现随各阶段代码细化。

#### Game／Render／RHI

| 阶段 | 状态与职责 | 交接 |
| --- | --- | --- |
| Game | 应用宿主输入和公共场景操作，运行 ECS 系统，拥有可变 World 及 GameView／Camera 配置 | 提取场景、相机与目标绑定数据，避免 Render 并发访问可变 World |
| Render | 运行渲染侧 ECS 系统，更新各 World 对应的 RenderScene，按 GameView 与 Camera 组织 RenderPipeline | 产生面向 RenderTarget 的后端无关工作与资源使用描述 |
| RHI | 后端编码、GPU 提交、同步与完成跟踪 | 按实际 GPU 使用完成状态回收资源 |

原生三线程与 Web 串行阶段共享职责和数据边界。平台主线程要求由宿主处理；浏览器首版的串行执行不能同步等待文件、网络或 GPU。Worker 并行与后续任务调度优化不能改变场景和 GPU 资源的所有权。

跨阶段交接有界，资源加载请求、解码任务、上传和日志不能无限积压。运行配置、源工程和活跃场景分别属于各自生命周期，关闭或重开工程时必须清理旧工作与引用。

#### 目录结构

以下为目标源码组织，只有相关功能实施时才创建实际 package，不提前创建空实现。

```text
FalxEngine-KS/
├── Cargo.toml
├── Cargo.lock
├── source/
│   ├── runtime/
│   │   ├── foundation/
│   │   ├── ecs/
│   │   │   └── ecs.rs
│   │   ├── platform/
│   │   │   └── hosts/              # 原生应用壳与平台材料
│   │   ├── filesystem/             # FileSystem 与 HTTP / 本地实现
│   │   ├── fileloader/             # 自有资源/包格式、读取与加载
│   │   ├── scene/                  # Game 层公共数据与系统
│   │   ├── rhi/
│   │   │   ├── api/
│   │   │   ├── webgpu/
│   │   │   ├── dx12/
│   │   │   ├── vulkan/
│   │   │   └── metal/
│   │   ├── render/
│   │   │   └── render.rs
│   │   ├── application/
│   │   ├── launchers/
│   │   │   ├── native/
│   │   │   └── web/
│   │   │       └── host/          # 独立 Web 游戏宿主
│   │   ├── content/
│   │   ├── shaders/
│   │   └── tests/
│   ├── editor/
│   │   ├── service/
│   │   ├── project/
│   │   ├── protocol/
│   │   ├── ui/
│   │   ├── web/
│   │   │   └── host/
│   │   ├── tools/
│   │   │   ├── build/
│   │   │   ├── native-build/
│   │   │   └── cli/
│   │   │       └── cli.rs
│   │   ├── content/
│   │   ├── templates/
│   │   │   └── game/
│   │   └── tests/
│   ├── tools/                      # 宿主与浏览器验证脚本
│   └── samples/
│       └── scene-viewer/
├── docs/
│   ├── scope/
│   └── wiki/
├── RustStudy/
├── target/
├── build/
└── dist/
```

runtime 与 editor 是功能分组，不是各用一个大 crate 加 editor feature 混合全部能力。模块按依赖和构建边界拆为 Rust package，名称使用 `falx-` 前缀；平台后端与 launcher 按目标选择。公共运行库不能依赖 editor，独立游戏构建也不要求构建编辑器 UI。

`source/editor/service/`、`source/editor/project/` 和基础 Web 构建能力必须能用于 Wasm。原生 SDK、子进程调用和平台编译器接入留在 `source/editor/tools/native-build/` 或原生 CLI，不能由默认依赖带入浏览器代码。

所有引擎源码集中在 `source/`。各 crate 使用具名入口文件，通过 Cargo 的 `[lib].path` 或 `[[bin]].path` 指定，例如 `source/runtime/ecs/ecs.rs`、`source/runtime/render/render.rs` 和 `source/editor/tools/cli/cli.rs`。内部模块放在入口同级或其子目录。各 package 的测试、基准使用自己的 `tests/`、`benches/`，跨模块验证脚本放在 `source/tools/`，前端源码和依赖归 `source/editor/ui/`。

`source/runtime/content/` 保存内置运行资源源文件，`source/editor/content/` 保存工具界面资源。根 `target/` 是 Rust 编译输出，`build/` 是资源与前端中间产物，`dist/` 是最终包；这些生成物不作为源数据管理。

#### 独立工程

```text
MyGame/
├── project.falx
├── assets/
│   ├── scenes/
│   ├── materials/
│   ├── models/
│   └── textures/
├── config/
├── src/                            # 后续游戏代码
├── .falx/                          # 可重建缓存、日志和临时数据
├── build/                          # 目标运行资源和包的中间产物
└── dist/                           # 最终发布产物
```

`project.falx` 为工程发现入口，名称不约束序列化编码。`assets/` 是用户工程的源数据目录，与 runtime 的模块名称 FileLoader 无关。首版不需要提前创建外部模型、纹理或游戏代码的空实现。

这是工程的逻辑组织。本地映射到授权目录，HTTP 映射到工程清单与资源地址，不要求 HTTP 后端暴露完整文件系统目录操作。`project.falx`、`assets/`、`config/` 和后续 `src/` 是权威源数据；缓存和产物可以重新生成。

用户工程可以放在引擎仓库外并独立版本管理。`source/samples/` 与 `source/editor/templates/` 下的工程使用同样约定；后续若包含 Cargo 清单，通过 workspace 排除规则保持其独立性。发布游戏不读取工程描述，也不复制修改引擎源码。

#### 实现流程

1. 浏览器加载 Web UI、editor Wasm 与公共 runtime，检测 WebGPU 和文件能力，创建并配置 FileSystem。
2. editor 读取工程描述和源数据索引，建立编辑状态；构建工具生成或复用内置场景的运行资源与资源包。
3. Application 创建 World 及对应的 RenderScene，配置 GameView、Camera、RenderPipeline 与 Viewport 的 RenderTarget；FileLoader 检查包与资源版本，读取所需条目并解析依赖。Game 系统更新 World，Render 系统根据提取数据更新 RenderScene 并组织渲染，RHI 向相应目标提交并呈现。
4. UI 操作交给 editor，转换为公共场景操作并更新 runtime。撤销重做和工程历史由 editor 持有。
5. 保存时 editor 序列化工程并通过 FileSystem 写入，只有写入完成才报告成功；失败保留未保存修改。
6. Web 导出加工资源、写包，组装预构建 Wasm、宿主、运行配置与运行资源，向用户交付可部署包；在外部 HTTPS 托管后验证 URL 运行。
7. 原生目标通过本机工具链或构建服务生成对应程序与目标资源包；独立运行不加载 editor。
8. 工程关闭、页面重开或程序退出时停止相关工作并清理 CPU 与 GPU 引用，不将尚未完成的保存显示为成功。

### 短中长期目标

| 阶段 | 交付范围 | 完成标志 |
| --- | --- | --- |
| 短期 | 公共 ECS 及 Game／Render 两侧接入；浏览器完整编辑流程；FileSystem 的 HTTP／本地实现；FileLoader；内置类型的自有格式转换、打包与加载；WebGPU 预览、Web 导出和 URL 部署验证；DX12 原生验证 | 无本地后台即可完成项目操作；同类资源包可经 HTTP／本地读取；发布游戏脱离编辑器；DX12 验证同一运行资源流程 |
| 中期 | Vulkan、Metal、macOS／iOS／Android 生命周期与打包；外部资源导入；原生构建服务接入及编辑工具完善 | 同一工程能够针对五类目标构建运行产物，资源按平台加工，能力差异可查 |
| 长期 | GPU 驱动渲染、遮挡剔除、细粒度资源流送、Nanite 类虚拟几何与性能工具 | 用可重复场景验证画质、帧时间、CPU／GPU 内存和流送行为，按实测定义支持范围 |

不预先承诺 WebGPU／Wasm 与原生的固定性能比例、项目容量上限或日历工期。早期原型分别记录浏览器与硬件、分辨率、项目总量、单资源大小、同时驻留量，以及读取、解析、上传和帧时间。

### 预估改动面

首个框架版本建立 Cargo workspace，实现 `source/runtime/` 公共模块、Web 与原生启动入口、`source/editor/` 工程与编辑逻辑、浏览器界面，以及 `source/editor/tools/cli/` 的开发工具和 `source/tools/` 的宿主验证脚本。目录图覆盖整体目标，具体已实现模块以 workspace 清单和实施计划为准。

长期知识落在 `docs/wiki/engine/`，由 `engine.md` 说明范围，`architecture.md` 记录架构，`roadmap.md` 记录阶段目标。后续代码按阶段细化范围、接口、格式和验证条件。

## 验收

### 首个框架版本

首个版本交付浏览器可运行的框架原型，覆盖公共 ECS、World／RenderScene 提取、GameView／Camera／RenderPipeline／RenderTarget、基础几何 WebGPU 渲染、工程编辑与保存、自有资源包加载和独立 Web 导出。原生侧验证三线程数据交接和 DX12 设备创建。后续短期迭代补齐 DX12 绘制与完整平台验证。

实现采用稀疏组件存储、顺序系统调度和版本化二进制格式。浏览器通过自研宿主接口访问 WebGPU 与文件 API。首个版本的工程源文件内嵌场景数据，独立工程各自持有自己的源文件与导出资源包。

- 浏览器创建工程并编辑内置几何、变换、材质和相机 → WebGPU 绘制更新，撤销重做与保存状态一致，通过交互和运行记录验证。
- 工程保存并重开、导出为独立 Web 游戏 → 相同场景通过运行资源加载路径显示，发布目录可以直接由静态 HTTP 服务承载，通过独立页面验证。
- ECS 实体回收、World／RenderScene 提取、多个视图与目标、损坏资源包 → 自动化测试检查对象生命周期、绑定与错误行为。
- 原生框架启动 → 三个命名线程通过有界通道完成帧交接，Windows DX12 设备创建返回实际结果，通过命令行验证。

### 本轮文档

- 基线完整 → 浏览器原生、五平台、自研边界、目录、线程、文件与资源构建，以及 ECS／World／视图／渲染目标模型均有明确归属；以当前讨论与决策表核对。
- 依赖一致 → runtime 不依赖 editor，格式与读取归 runtime，工程与转换写包归 editor，FileSystem 不解释资源包；以模块表、流程与目录交叉核对。
- 阶段明确 → 短期以内置场景完成流程，中期接入外部格式和其他平台，长期研究虚拟几何；不将未实现目标写成现状。
- 新旧文档关系明确 → 本文为当前设计基线，旧稿保留并标记替代关系，通过文档状态与来源链接核对。
- 验证表述准确 → 不把公开资料作为本项目性能数据；文档结构和引用检查与产品运行测试分开报告。
- 仓库范围正确 → 当前实施范围与首个框架版本及其计划对应，通过文件差异、Markdown 结构与 Git 状态核对。

### 短期产品场景

以下场景覆盖完整短期目标。首个框架版本按上节验收，其余场景随对应迭代验证。

- 无本地引擎后台 → 浏览器完成创建、编辑、保存、重开、预览与 Web 导出；保留独立浏览器操作记录。
- 同一目标资源包分别放在本地和 HTTP → FileSystem 读取同一索引和条目，FileLoader 复用解析与加载，结果一致；保留来源对照。
- 内置源资源加工并打包 → 浏览器和 DX12 程序分别从对应目标的运行包加载，无需源工程或构建工具；保留产物与依赖检查。
- 请求大包中部分资源 → 读取索引和所需条目，避免默认整包下载或常驻；记录读取范围、缓存与内存。
- 包版本、类型或目标不匹配，索引越界、条目截断或依赖缺失 → 返回具体错误，不越界读取或上传无效数据；保留损坏输入与错误记录。
- Range 不支持、请求取消、版本变化或缓存失效 → 正确返回数据或错误，队列和内存有界；保留读取及重建记录。
- 文件权限失效、云端只读、保存冲突或网络失败 → 不虚报保存成功，保留修改，不静默覆盖已有有效内容；保留写入结果与状态。
- Web 包导出并部署 → 用户取得可部署包，通过 HTTPS URL 独立显示场景和控制相机，不连接编辑器执行逻辑；保留导出与部署运行记录。
- 引用缺失或组包失败 → 不报告导出成功，不用不完整产物覆盖有效输出；保留构建错误。
- 构建独立 runtime／launcher → 不构建或链接 editor 的 UI、工程工具或专用依赖；检查目标依赖图与包内容。
- Game 与 Render 使用公共 ECS → World 和 RenderScene 分别拥有实体、组件与系统状态，变化通过提取传递，渲染侧不并发访问可变游戏存储；检查模块依赖、系统执行与跨阶段交接记录。
- 同一 World 配置多个 GameView → 仍只有一个对应 RenderScene，各视图使用自己的相机与目标绑定；编辑器与独立游戏共用同一路径，保留对象关系与渲染记录。
- 多 Camera 绑定 RenderPipeline 与 RenderTarget → MainCamera 最终输出到所属 Viewport 的目标，其他相机按配置输出；不要求框架为其定义离屏专用类型，保留目标绑定与输出记录。
- MainCamera 缺失、相机与 World 不一致或目标与管线不兼容 → 在渲染提交前返回明确的配置错误；视口缩放或目标重建后不继续使用失效 GPU 资源，保留错误与生命周期记录。
- 工程切换、页面重开与资源回收 → 配置和输出不串用，World 与 RenderScene 成对清理，场景恢复正确，GPU 使用结束后再销毁资源；保留生命周期验证。

## 预研依据

| 资料 | 参考内容与边界 |
| --- | --- |
| [WebGPU 规范](https://www.w3.org/TR/webgpu/) | 浏览器图形与计算、异步模型和能力限制，不作为原生等价性能承诺 |
| [Rust Web 目标](https://doc.rust-lang.org/rustc/platform-support/wasm32-unknown-unknown.html) | 标准库文件与线程限制，需要宿主适配 |
| [File System Access](https://developer.chrome.com/docs/capabilities/web-apis/file-system-access) | 用户授权后的文件访问，仍需检测兼容性和权限 |
| [OPFS](https://web.dev/articles/origin-private-file-system) | 可用于浏览器缓存，受配额和站点数据清理影响 |
| [持久化存储](https://web.dev/articles/persistent-storage) | 可降低自动清理风险，不替代源数据备份 |
| [HTTP Range：RFC 9110](https://www.rfc-editor.org/rfc/rfc9110.html#name-range-requests) | 范围请求语义，不保证所有服务支持 |
| [Unreal 并行渲染](https://dev.epicgames.com/documentation/unreal-engine/parallel-rendering-overview-for-unreal-engine) | 参考 Game／Render／RHI 的分工与同步，不照搬实现 |
| [Bevy 渲染提取](https://bevy.org/news/bevy-0-6/#pipelined-rendering-extract-prepare-queue-render) | 参考游戏状态与渲染状态隔离，不采用其引擎实现 |
| [Cargo Workspaces](https://doc.rust-lang.org/cargo/reference/workspaces.html) | 管理多 package 与目标构建，不能替代依赖边界 |
| [Cargo Package Layout](https://doc.rust-lang.org/cargo/guide/project-layout.html) | Rust 库、程序、测试与基准的目录惯例 |
| [Nanite 技术说明](https://dev.epicgames.com/documentation/unreal-engine/nanite-technical-details) | 参考虚拟几何与流送的系统范围，不承诺全平台等价能力 |
