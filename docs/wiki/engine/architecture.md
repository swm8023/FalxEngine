> 摘要：本页记录 FalxEngine 的模块依赖、目录式资产管线与 VFS 懒 Cook 缓存、三端统一异步流式加载、确定性资源生命周期与三阶段数值距离分桶世界流送、基于内联 `bevy_ecs` 的组件化场景与双桶同步、间接句柄热更新、窗口/显示与帧控架构、ECS-UI、独立 Gameplay 模块与云启动器、`render/` 子模块拆分与 RendererList 场景绘制调度（含连续 Draw GPU 实例合批）、Shader 与材质 2.0（`FLXSHD02` v7 / 全局 `MaterialHeap` / 192 B `Object` / RAII `DynamicMaterial` / `eval_post` / `falx::globals`）、延迟与前向 PBR 管线（独立 `SsrFeature` Pass 与 Forward 8/16 槽瘦身）、透射快照、平面反射裁剪与阴影图集缓存、Volume 参数绑定、逐视口与自定义后处理及局部灯雾散射、RHI、实时 Profiler 与四端宿主架构。

# 公共架构与数据流

## Windows 编辑器与浏览器

[Windows 编辑器](native-editor.md)通过 WebView2 加载工程服务器上的 React 工作台。浏览器使用 WebGPU 和 WASM，Windows 由本机 Rust 会话持有工程、场景和 wgpu 设备。两者复用[编辑操作和预览逻辑](../../../engine/editor/web/editor_web.rs)。Windows 宿主将 WebView2 透明区域叠在 3D 子窗口上，后者直接向 HWND 呈现。主工作台与分析窗口共享同一会话，游戏播放器独立构建。

[宿主消息](../../../engine/launchers/editor-win/ipc.rs)由当前文档持有的随机令牌和来源限定。帧推进、拾取和 PC 资产请求走异步路径。需要立即返回编辑结果的旧接口在页面侧同步读取，宿主收到请求后由会话线程处理，再回到窗口线程完成响应。

## Runtime、Editor 与 Tools 边界

- `engine/runtime/`（`falx-runtime`）：单一运行时库，按严格五层无环依赖组织核心模块：`foundation`、`ecs`（扁平化纯 `bevy_ecs 0.20.1` 内核，零场景组件与序列化耦合）、`input`、`platform`、`filesystem`、`fileloader`（含纯实体文档 `ecs_asset` 与二进制世界格式 `world_format`）、`residency`（Layer 1 资产驻留租约与预算 LRU 淘汰）、`scene`（含全部持久化组件 `scene/components/` 与空间流送/统一 LOD 切分 `scene/streaming/`）、`ui`（Bevy 风格屏幕空间 ECS-UI）、`gameplay`（`PlaySession`、世界访问与玩法模块宿主）、`render`（按严格单向分层 `rhi` ← `render/graph` ← `render/scene_draw` ← `render/features` ← `render/pipeline` 组织，含 `UiRenderFeature` 与 `PbrRenderer::sync_gpu_residency()`）、`rhi`、`wgpu_backend` 与 `application`。**严格单向依赖**：`falx-runtime` 永不依赖 `falx-editor` 或 `falx-build`，仅消费 Cooked 资产格式。 [Runtime 清单](../../../engine/runtime/Cargo.toml) · [Gameplay 与 ECS-UI](gameplay-and-ui.md)
  - [Foundation](../../../engine/runtime/foundation/foundation.rs) 提供[容器](../../../engine/runtime/foundation/collections/collections.rs)、[哈希](../../../engine/runtime/foundation/hash.rs)、[指针](../../../engine/runtime/foundation/ptr.rs)、[任务](../../../engine/runtime/foundation/tasks/tasks.rs)、[通用工具](../../../engine/runtime/foundation/utils/utils.rs)、[数学](../../../engine/runtime/foundation/math.rs)、二进制读写和日志。向量运算用 `foundation::math` 导出的 glam 类型。文件和协议字段继续使用定长数组。日志走 `foundation::log`。
  - Foundation 中有独立目录的模块使用与目录同名的入口文件。父模块通过 `#[path]` 指定路径，例如 [tasks.rs](../../../engine/runtime/foundation/tasks/tasks.rs) 中的 `mod iter` 加载 [iter/iter.rs](../../../engine/runtime/foundation/tasks/iter/iter.rs)。
  - [指针模块](../../../engine/runtime/foundation/ptr.rs)供底层存储使用。业务代码优先用 `World::get::<T>` 和 `get_mut::<T>`。按组件 ID 读取时，`Ptr` 只借用数据。转移组件时，`MovingPtr<T>` 会自动析构尚未移走的值，`OwningPtr` 擦除了类型，接收方必须移走值或调用[组件注册的析构函数](../../../engine/runtime/ecs/component/info.rs)。
  - [批量查询](../../../engine/runtime/ecs/query/fetch.rs)使用 `ThinSlicePtr` 访问组件列。调用方必须保证切片范围满足 `start <= end <= 列长度`，写入时还要确保独占访问。仅在启用 `debug_assertions` 时，指针才保存长度并在计算偏移前检查范围。
  - `HashMap` 和 `HashSet` 默认使用固定哈希种子，查找、插入和删除由 `hashbrown` 处理。`HashTable` 直接从该库导出。[渲染实体到槽位的索引](../../../engine/runtime/render/sync.rs)使用引擎分配的实体句柄。外部输入的键仍保留原有容器。[类型索引和预哈希表](../../../engine/runtime/foundation/collections/type_map.rs)集中定义在 `type_map.rs`。需要指定字节对齐时使用 [AlignedVec](../../../engine/runtime/foundation/collections/aligned_vec.rs)。
  - 原生目标按需初始化[共享任务池](../../../engine/runtime/foundation/tasks/usages.rs)。`ComputeTaskPool` 用于本帧 ECS 和绘制分块，工作线程数取可用并行度，上限为 8。`IoTaskPool` 默认有 8 个线程，负责资源读取与解压。`AsyncComputeTaskPool` 默认有 2 个线程，负责[跨帧的图形管线编译](../../../engine/runtime/rhi/wgpu/pipeline_jobs.rs)。宿主可在首次使用前通过 `get_or_init` 指定配置。Web 端的 Rust 任务在单线程执行，浏览器解压仍使用 Web Worker。
  - [第三方源码记录](../../../engine/licenses/bevy/THIRD-PARTY.md)保留版本、原始路径、改动和许可。原生及 Web 播放器 ZIP 根目录和 Android APK 的 `assets/` 目录都会带上 `THIRD-PARTY-NOTICES.txt`。
  - [Platform](../../../engine/runtime/platform/platform.rs) 处理时钟、线程、同步、系统目录和宿主服务。原生和 Web 通过同一入口读取 [Instant](../../../engine/runtime/platform/bevy_platform/time/mod.rs)。
  - [ECS](../../../engine/runtime/ecs/ecs.rs) 保持纯净的实体、存储、查询与系统调度内核（直接扁平化在 `engine/runtime/ecs/` 即 `crate::ecs`，无两级 `bevy_ecs/` 嵌套，也无场景组件或序列化逻辑）；配套过程宏源码独立存放于 `engine/macros/bevy_ecs_*`。内核直接从 `crate::foundation` 引用容器、指针和任务，从 `crate::platform` 引用时间和同步接口。[Runtime 入口](../../../engine/runtime/lib.rs) 按模块组织导出。
- [falx-gameplay](../../../engine/gameplay/lib.rs) 依赖 `falx-runtime`，将工程 Rust 行为编译为实例工厂。原生和 Web 玩法都从 `falx_runtime::ecs` 导入组件和系统。完整包静态链接，编辑器在进入 Play 前加载，云包按签名清单安装。详见[加载边界](gameplay-and-ui.md#编辑器和发行包怎样加载玩法)。
- `engine/macros/render-graph/`（`falx-rg-macros`）：轻量独立过程宏 crate，向 `falx-runtime` 提供 `#[derive(GpuUniform)]`（WGSL 16 B 总对齐、内部字段对齐与零填充编译期校验）与 2A 多 Group `#[derive(RgPassParams)]`（含 `#[rg(group = N)]`、`#[rg(from_blackboard)]`、`#[rg(uniform_pod = T)]`、`#[rg(read_ps_or_external)]`、`#[rg(storage_read_ps)]`、`#[rg(buffer_or_external)]`、按名绑定展开与逐 Group 双向契约 `collect_schema`），与渲染图内核解耦。 [RenderGraph 宏清单](../../../engine/macros/render-graph/Cargo.toml)
- `engine/tools/resource-build/`（`falx-build`）：基于磁盘 `WorkspaceStore` / `DiskCooker` 的目录工程流式扫描、`.meta` 规则管理（平台默认与显式覆写分离、块压缩尺寸对齐）、glTF/GLB 与 PNG/JPG/HDR 导入、纯 Rust BC1/3/4/5/7 与 ASTC 4x4/6x6 编码/解码、IBL 预计算、`.falx/cache/<platform>/<uid>.fcook` + `index.json` 懒构建缓存及多 `.fpak` v3 打包器。 [资源构建](../../../engine/tools/resource-build/Cargo.toml)
- `engine/tools/shader-build/`（`falx-shader-build`）：单文件 WESL 2.0 标注前端、自动多 Pass 合成、AST/IR 自动 Keyword 作用域推算、Naga `compact` + Blake3 去重、全反射 `MaterialLayout`/`ShaderUiSchema` 生成与 `FLXSHD02` 离线产物编译（Web WGSL、DX12 SM6 DXIL、PC/Android Vulkan SPIR-V）。 [Shader 构建](../../../engine/tools/shader-build/Cargo.toml) · [Shader 与材质 2.0](shader-and-material.md)
- `engine/tools/zstd-decoder/`（`falx-zstd-decoder`）：面向浏览器的超轻量纯 Rust `ruzstd` Wasm 解压模块，供 Web 编辑器与独立 Web 播放器共用 Web Worker 池（`zstd-pool.js` / `zstd-worker.js`）在主线程外并行无损解压 `.fcook`。 [Wasm Zstd 解压器](../../../engine/tools/zstd-decoder/Cargo.toml)
- `engine/editor/`（`falx-editor`）：轻量无原图引导（`DirectoryProject::from_bootstrap`）、Cooked 资产热更新与增量 O(1) 下游依赖发现、撤销/重做事务、实体子树复制、资源浏览器操作、贴图/模型/材质独立资产编辑器与多 World 预览管理，以及基于 Vite + React 19 + TypeScript + Zustand 的 Web 和 Windows 共用单工程工作台（将高频 `streamProgress` 隔离至独立节流 Store 避免流式加载期间触发工作台面板重绘）。 [Editor 清单](../../../engine/editor/Cargo.toml)
- `engine/tools/cli/`（`falx-cli`）与 `engine/launchers/`：CLI 提供单工程编辑器后端（`editor` / `serve --project <dir>`，含 `LazyCookVfs`、`/.falx/cache/<platform>/<uid>.fcook`、`/.falx/thumbnails/<uid>.png` 与全套 `/api/*`）以及 `cook`/`pack`/`inspect`/`export`；独立 Web 发布服务端 `falx-web-server`（`PakSliceVfs`）挂载 `*.fpak` v3 并按与编辑器完全一致的 `/.falx/cache/web/<uid>.fcook` 协议对外提供资产；Web、Windows（DX12/Vulkan）与 Android 启动器作为薄入口通过 `AsyncAssetStreamer` 统一异步流式加载并驱动 `Application` + `PbrRenderer`。 [CLI](../../../engine/tools/cli/Cargo.toml) · [独立 Web 发布服务](../../../engine/launchers/web-server/Cargo.toml) · [平台启动器](../../../engine/launchers)

```mermaid
flowchart LR
    EditorUI["Web Editor UI (React 19 / Wasm)"] -- "GET /.falx/cache/web/<uid>.fcook + /api/*" --> ProjectSrv["falx-cli ProjectServer (LazyCookVfs)"]
    ProjectSrv --> Build["falx-build (DiskCooker / .meta / .fpak v3)"]
    CLI["falx-cli"] --> Build
    CLI --> ShaderBuild["falx-shader-build (WESL 2.0 / FLXSHD02 / DXIL / SPIR-V)"]
    WebPlayer["Web Player (Wasm)"] -- "GET /.falx/cache/web/<uid>.fcook" --> WebSrv["falx-web-server (PakSliceVfs -> *.fpak v3)"]
    Native["DX12 / Vulkan / Android Launchers"] -- "AssetIO Thread (PakMount)" --> Runtime
    EditorUI --> Runtime
    WebPlayer --> Runtime
    CLI --> Deploy[".falx/deploy"]
    WebSrv -- "云包按摘要读取" --> Cloud["serve-cloud / ProjectServer"]
    Cloud --> Deploy
    Play -- "Gameplay ABI" --> Gameplay["falx-gameplay / Rust"]
    subgraph Runtime["falx-runtime"]
        Streamer["AsyncAssetStreamer + LoadPolicy"] --> App["Application"]
        Vfs["VfsRouter / CacheDirectoryMount / PakMount"] --> Streamer
        App --> World["World (Component ECS)"]
        App --> Store["AssetStore (AssetHandle<T> + version)"]
        World -- "2-Bucket SceneDelta (Transform + RenderState)" --> RenderScene["RenderScene (Dense ScenePrimitive + Arc Snapshot)"]
        RenderScene --> Pipeline["render/pipeline (MainPbr / Preview)"]
        Pipeline --> Features["render/features + render/view + render/shader (ShaderIndex / PipelineCache / Shadow / Planar / Deferred / Tiles / Forward / Post)"]
        Features --> SceneDraw["render/scene_draw (CoarseCull / IMR SortKey / PersistentObjectStorage 192B / Slot1)"]
        SceneDraw --> RenderGraph["render/graph v2 (Compile / Empty-List Cull / TBDR Opt / Pool / FLXRG001)"]
        Features --> RenderGraph
        Store -. "Orthogonal Hot-Swap" .-> GpuCache["render/resource + render/material (Global MaterialHeap + Shared Group 1 + DynamicMaterial)"]
        Features --> GpuCache
        RenderGraph --> RHI["RHI gpu::Device / ShaderModule / Queue (PipelineLayout Cache / Slot1 / Dynamic Offsets)"]
        Wgpu["WgpuDevice"] --> RHI
        World --> ECS["bevy_ecs 0.20.1 (vendored minimal)"]
        App --> Play["PlaySession (Rust Behaviors / GameInstance / Input)"]
        Play --> UI["ECS-UI (Taffy / Cosmic-Text / UiStack)"]
        UI --> RenderGraph
        ECS --> Foundation["Foundation (glam math / log / binary)"]
    end
```

### Foundation 的代码放在哪里

先看工具依赖什么、调用者按什么用途查找它。文件长短和调用次数只作参考。标准库能直接表达的操作优先用标准库，例如 `Default::default()`。归属还不明确的新代码先放在使用方附近，出现共同需求后再提取。

| 判断顺序 | 归属 | 仓库中的例子 |
| --- | --- | --- |
| 依赖某个系统的具体类型或生命周期 | 放在该系统内部 | [ParallelCommands](../../../engine/runtime/ecs/system/commands/parallel_scope.rs) 需要 ECS 的世界和命令队列 |
| 已有模块负责这类能力 | 放进对应模块 | [`Parallel<T>`](../../../engine/runtime/foundation/tasks/parallel.rs) 管理各线程的独立数据，归 `tasks`。容器归 `collections` |
| 多个系统可以独立使用，且有一组围绕同一用途的接口 | 在 `foundation/` 下建具名模块 | [hash.rs](../../../engine/runtime/foundation/hash.rs) 提供哈希器和预哈希键，[math.rs](../../../engine/runtime/foundation/math.rs) 提供数学类型和运算 |
| 单一用途、跨领域、没有更合适的归属 | 放进 `foundation/utils/` | [一次性执行和退出清理](../../../engine/runtime/foundation/utils/utils.rs)、[原子 ID](../../../engine/runtime/foundation/utils/atomic_id.rs)、[字节数显示](../../../engine/runtime/foundation/utils/memory_size.rs) |

[foundation.rs](../../../engine/runtime/foundation/foundation.rs) 集中声明模块、导出常用类型并定义基础错误和标识。当一个小工具发展出一组相关接口时，再考虑独立成模块。例如 `MemorySize` 只负责换算和显示字节数，将来的显存预算和资源回收逻辑应由管理资源的模块负责。

[DebugName](../../../engine/runtime/foundation/utils/debug_name.rs) 只处理名称和显示，保持在 `utils`。对需要拼接的名称使用 `DebugName::from_fn(|| format!(...))`，关闭 `ecs-monitor` 时会跳过闭包。

### 影响 World 的操作从哪里进入

| 来源 | 执行位置 | 宿主职责 |
| --- | --- | --- |
| 游戏帧 | [应用 Schedule](../../../engine/runtime/application/systems.rs) 选择世界并处理切图。[World Schedule](../../../engine/runtime/application/world_frame.rs) 处理输入、UI、玩法、动画、变换、流送与绑定。项目扩展排在动画和层级传播之间 | 提交输入和帧间隔，接收场景增量与 UI 绘制列表 |
| 打开场景、进入 Play、暂停、相机和异步结果 | [运行时命令](../../../engine/runtime/application/commands.rs) 经同步 Schedule 执行 | IO 读取和解码，GPU 上传与绘制，携带请求票据或版本回报完成状态 |
| 编辑工程 | 全部地图使用 [EditorChanges](../../../engine/editor/service/editor_changes.rs) 提交增量命令，World 调度处理游离和归回。普通场景只有一个常驻 Cell | 界面提交操作，工程服务维护源文件、工程版本、地图索引和构建缓存 |
| 预览 | [模型预览](../../../engine/editor/web/animation_preview.rs)、[投影控制](../../../engine/editor/web/projection.rs)、[UI 预览](../../../engine/editor/web/editor_web.rs) 在编辑器专用命令中更新对应槽位 | 编辑器外壳转发操作和显示结果 |

[工程服务](../../../engine/tools/cli/project_server/map_cache.rs) 负责解析源文件、版本校验和调用[分区器](../../../engine/tools/resource-build/partition/partition.rs)。编辑、Play、发布分别选择构建用途。编辑视口和 Play 使用独立 World 和地图会话，相机位置、Level、Cell、档位和材质需求由客户端 ECS 判定。Play 把尚未保存的组件变更交给临时构建，正式版本保持原样。

## 编辑态 World 与组件注册

[派生宏](../../../engine/macros/component/lib.rs)生成 [FalxComponent](../../../engine/runtime/fileloader/ecs_asset.rs) 的类型键、版本和属性描述。[组件注册表](../../../engine/runtime/scene/components/components.rs)中每个概念只注册一次。`PERSISTENT` 决定组件是否参与持久化，`#[falx(transient)]` 可排除整个组件或单个字段。临时字段重载后取默认值，仍占用运行内存。例如 `TransformAnimator` 保存动作、速度和播放选项，播放时间不写入文件。

[组件持久化](../../../engine/runtime/scene/components/persistence.rs)使用稳定的 `falx.*` 键、资产 UID 和材质槽。`falx.transform` 直接对应 `Pose`，编辑和玩法都改这一份局部变换。层级系统由它计算 `WorldTransform`。挂载时每个文件实例独立解析实体引用，卸载时释放映射。

[编辑器服务](../../../engine/editor/service/editor_service.rs)从编辑态 World 读组件，在应用事务前检查变换、父链、版本和引用。渲染预览和 Play 使用独立的 World。[组件面板](../../../engine/editor/ui/src/panels/ComponentInspector.tsx)与已有的专用属性控件共享编辑事务。逐实体格式、行为绑定和只读预览见[玩法与 UI](gameplay-and-ui.md)。

## 目录式工程与双标识资产系统

项目采用类 Unity 目录布局，彻底移除旧单文件 `project.falx`（v1/v2）：

- `project.toml`：工程元信息、入口场景 `entry_scene` UID、可选默认环境 UID，以及可选编辑器默认打开场景 `editor_startup_scene` 与默认字体 `default_font`。
- `settings/render.toml`：阴影分辨率、项目级渲染画质与管线开关（`RenderQualitySettings` 8 项，含 `ssr_full_res`）及多 `.fpak` 分包规则 `pak_groups`；可选 `settings/shader_globals.toml` 声明命名化全局着色器参数并自动映射至 `UserGlobals.custom[0..8]` 与 `falx::globals`。
- `settings/window.toml`：窗口标题、窗口/无边框全屏模式、初始/最小逻辑尺寸、缩放开关、`PresentMode`（`vsync`/`mailbox`/`immediate`）、前后台帧率上限及全屏快捷键开关，统一经紧凑 TOML 落盘并在导出时写入 `boot.json` 的 `window` 字段。
- `gameplay/` 存放 Rust 行为入口、辅助 `.rs` 模块与 `include*!` 数据文件。`AssetRegistry` 自动识别行为入口并仅对其生成 `.rs.meta`；Cook 写入 `FLXBHV01` 属性元数据，构建工具全目录镜像并哈希快照后独立编译项目代码。
- `assets/`：工程自由目录树。原生 TOML 资产（`.scene.toml`、`.material.toml`、`.shader.toml`、`.anim.toml`、`.ui.toml`）直接内嵌 `uid`，不生成 `.meta`；外部原始资源（`.png`、`.jpg`、`.hdr`、`.glb`、`.gltf`、`.ttf`、`.otf`）使用 `source + .meta` 伴生文件。
- `.falx/`：完全可丢弃重建的派生目录，纳入 `.gitignore` 且不参与 `authoring_hashes()` 脏追踪与源码 ZIP 打包。已彻底移除旧 `.falx/manifest.json`，仅保留：
  - `registry.json`：后端启动时由磁盘流式扫描生成的资产注册表（不将超大工程全量读入内存，无 256 MiB 上限）。
  - `cache/<platform>/<uid>.fcook` 与 `cache/<platform>/index.json`：按平台与 `AssetUid` 命中的磁盘级 Cooked 缓存与哈希校验索引（`<platform>` 为 `web` / `pc` / `android`）。
  - `thumbnails/<uid>.png` 与 `thumbnails/index.json`：由后端直接从源资产或缓存生成并按 UID 路由的预览缩略图。

双标识、零原图暴露与按平台懒 Cook 不变量：

1. **文件内引用一律记录 `AssetUid`（128-bit）**：移动或重命名源文件（同步移动伴生 `.meta`）时，Package Path 自动更新而 `AssetUid` 保持不变，零断链。
2. **零原始资源暴露与统一 Cooked 协议**：Web 编辑器与 Web 发布播放器**在任何情况下都不通过 HTTP 读取原始 `.png`/`.jpg`/`.hdr`/`.glb`/`.gltf` 或 `.fpak` 文件**（服务端对 `/assets/*`、`/project.toml`、`/settings/*` 与 `*.fpak` 返回 `403`，对 `/.falx/manifest.json` 返回 `404`）。所有运行时资产一律按 `AssetUid` 通过 `/.falx/cache/<platform>/<uid>.fcook`（Web 端）或本地/APK `.fpak` v3（Native/Android 端）获取自有二进制 Cooked 资产。
3. **`.meta` 贴图类型、平台默认与显式覆写分离**：后端启动扫描为缺少伴生 `.meta` 的原始资源自动生成 `.meta`，优先按材质槽位与光照图引用、其次按文件名推断并持久化 `texture_type`（`color`/`normal`/`masks`/`grayscale`/`height`/`lightmap`/`ui`/`custom`），默认不写入 `[texture.platforms.<p>]` 表（`platforms` 为空时在 TOML 中省略）。编辑器与 `DiskCooker` 共用 `texture-defaults.json` 预设：每个平台独立继承贴图类型的默认值（例如 `color`/`masks` 在 PC 默认 `bc7`、Web 默认 `bc3`、Android 默认 `astc4x4`，`normal` 在 PC/Web 默认 `bc5`，`grayscale`/`height` 默认 `bc4`，`lightmap`/`ui` 与「高度转细节」默认 `rgba8`），且**绝不回写默认格式到 `.meta`**；若 `.meta` 显式覆写某平台格式（例如显式覆写 `rgba8_unorm`）或切换至 `custom`，后端严格按该规则 Cook 为 `.fcook` 落盘并从缓存提供。块压缩格式自动将基底尺寸对齐到块尺寸倍数（`4×4` / `6×6`）。`DiskCooker` 以 `SHA-256(source + effective_platform_rule + cook_version)` 校验缓存，修改单个平台仅失效该平台缓存，并结合服务端 Singleflight 去重并发请求。

## VFS 路由、`.fpak` v3 与三端统一异步流式加载

`engine/runtime/filesystem/filesystem.rs` 提供统一前缀路由 `VfsRouter`，配合 `engine/runtime/fileloader/` 中的挂载与流式加载组件打通三种运行模式：

- **单文件无损 zstd `.fcook` 与 `.fpak` v3 容器**：`COOKER_VERSION = 4` 起，磁盘缓存（`.falx/cache/<platform>/<uid>.fcook`）与 `.fpak` v3 条目统一只保存**单份无损 zstd 压缩文件**（16 字节 Falx 自有封装头 `FLXZ0001` + `u64 LE` 原长度 + RFC 8878 zstd level 3 帧，无冗余 `.gz` 伴生文件，且兼容旧未压缩与裸 zstd 载荷）；`CookedAsset::decode_auto` 通过纯 Rust `ruzstd` 在全平台透明解压。`engine/runtime/fileloader/mount.rs` 定义小端二进制 `.fpak` v3 容器（魔数 `FLXPACK1`，版本 `3`，目标标识 `1=Web / 2=DX12 / 3=Android / 4=PC Vulkan`），同时包含 Package Path -> `AssetUid` 表与 `AssetUid` -> 偏移/长度/类型/依赖表；`MultiMountLoader` 与 `CacheDirectoryMount<F>` 共同实现 `CookedAssetSource`。 [VFS 路由](../../../engine/runtime/filesystem/filesystem.rs) · [多包与缓存目录挂载](../../../engine/runtime/fileloader/mount.rs) · [Cooked 资产格式](../../../engine/runtime/fileloader/cooked.rs)
- **统一异步流式加载器与低内存直传**：`engine/runtime/fileloader/streamer.rs` 提供 `AsyncAssetStreamer<P: LoadPolicy>`（默认 `LoadAllAsyncPolicy`），采用依赖驱动队列与 `generation` 世代号管理。服务端 `StaticServer` 支持 64 并发 HTTP/1.1 Keep-Alive 与磁盘命中零分配流式直出，全部 `.fcook` 与 `/api/*` 强制 `Cache-Control: no-store`（编辑器与完整包不使用前端持久缓存）。Web 编辑器与 Web 播放器在启动期并行拉取运行时、Shader、引导清单并预热 4~6 个 `zstd-worker.js` 后台 Worker，通过 Transferable `ArrayBuffer` 零拷贝并行解压；解压后的 `FLXTEX01` 经 `TextureAssetRef` 借用解析直传 WebGPU，并由 `release_cpu_textures_after_upload` 在上传后立即释放 CPU 像素（同时在 `AssetStore` 保留版本号供 `GpuResourceCache` 命中），将大型场景的 Wasm 线性内存峰值控制在 ~150 MiB。 [异步流式加载器](../../../engine/runtime/fileloader/streamer.rs) · [HTTP Keep-Alive 服务端](../../../engine/runtime/platform/http_server.rs) · [共享 Zstd Worker 池](../../../engine/launchers/web/host/zstd-pool.js)
- **工程和发布包的加载路径**：
  1. **纯 Web 单工程编辑器**：`falx-cli editor --project <dir>`（开发热更）与 `falx-cli serve --project <dir>`（生产，默认 `--host 0.0.0.0 --port 8810`，支持 `--read-only`）由后端 `ProjectServer` 挂载单工程 `LazyCookVfs`，支持跨机器按 `Host` 同源访问；前端仅拉取轻量 `/api/project/bootstrap`（纯文本 TOML/JSON 与 `AssetRegistry`，零二进制）后通过 `/.falx/cache/web/<uid>.fcook` 异步流式加载并渐进渲染。
  2. **Web 完整包**：`falx-cli export --platform web` 产出独立包，内含可单独启动的轻量静态/切片服务端 `FalxWebServer.exe`（`engine/launchers/web-server`）、Web Player 静态文件、`boot.json`、`paks.json` 与 `*.fpak` v3（发布着色器库统一归入 `game.fpak`，消除 `player/shaders.fshader` 重复拷贝）。`FalxWebServer` 在后端以 `PakSliceVfs` 挂载所有 `.fpak` v3（拒绝直接下载 `.fpak`），并将 `GET /.falx/cache/web/<uid>.fcook` 零拷贝切片映射到对应 `.fpak` 载荷，使 Web 发布端与 Web 编辑器共用完全相同的加载协议。
  3. **Native（Windows DX12 / PC Vulkan）与 Android 完整包**：客户端启动时仅同步解码入口 `SceneAsset` 并立即启动渲染，`AsyncAssetStreamer` 控制每批读取数量，`IoTaskPool` 通过 `PakMount` 读取本地磁盘或 APK 资产并解码，再由流送线程经有界通道逐帧投递至 `Application::assets`。
  4. **[四端云包](asset-loading.md#完整包和云包)** 在开发机导出时固定上游和公钥。[构建工具](../../../engine/tools/cli/release.rs)生成平台清单与按摘要存储的内容（分区世界同步发布 `WorldManifest` 与独立的 `CellAsset` 对象）。[独立服务](../../../engine/runtime/fileloader/release.rs)和工程服务共享只读路由，提供最近一次成功构建的版本。原生启动器直接取回已签名版本，Web 随包服务执行验签并向浏览器提供同源读取接口。设备用远端平台 Shader 库创建管线，按需加载独立玩法模块和项目内容。
- **驻留与世界流送**　[资源生命周期](../../../engine/runtime/residency/residency.rs)按消费者管理持有与回收，[流送系统](../../../engine/runtime/scene/streaming/streaming.rs)协调 Level、Cell、LOD 和 HLOD。Web 和 Windows 共用[地图客户端](../../../engine/editor/ui/src/core/mapClient.ts)与[增量层级](../../../engine/editor/ui/src/core/worldHierarchy.ts)。版本化地图的入口、常驻文件与局部表见[世界流送与资源生命周期](world-streaming-and-lifecycle.md)。

### 从 UE 关卡生成大学办公室本地示例

用与 C7 项目版本匹配的 `UnrealEditor-Cmd` 打开本地 `.uproject`，通过 `-run=pythonscript -script=<ue_export_office.py 的绝对路径> -nop4 -unattended -NullRHI` 运行[关卡导出脚本](../../../engine/tools/ue_export_office.py)。脚本读取主关卡和已加载的子关卡，将网格、组件世界变换、实例、材质覆盖、贴图和灯光导出到 `build/office-raw/`，不保存 UE 资产。

导入需要 Python 3.11 及以上版本、Pillow 和 NumPy。在仓库根目录运行 `python engine/tools/ue_import_office.py`，然后用 Falx 编辑器打开 `examples/college-office/`。再次运行导入脚本会重建示例，手动编辑前请另存工程。Git 忽略这两个目录，美术资产只保留在本机。

[导入脚本](../../../engine/tools/ue_import_office.py)按 glTF 坐标约定交换 Y、Z 轴，将 UE 的长度单位从厘米换算为米。脚本将静态网格和实例化组件展开为可编辑实体，实体共享网格资源，只使用 LOD0 对应的材质槽。若贴图导出失败，先核对 `scene.json` 中的错误和 LOD0 引用。导入器允许跳过未使用的远景替身贴图。若缺少当前使用的资源，导入会中止。

[材质转换脚本](../../../engine/tools/ue_scene_materials.py)将常见 UE 参数映射到内置 Lit 的贴图和标量参数。窗玻璃使用不透明背光材质。场景沿用 UE 方向光的朝向和最多 8 盏局部灯的位置，用宽角聚光灯近似矩形灯。默认导入时，导入器用房间的 HDR 环境贴图和[地面静态遮蔽](../../../engine/tools/ue_office_occlusion.py)近似间接光。若未导出 HDR，脚本会生成简化的室内环境贴图。大幅移动家具后，应重新烘焙遮蔽，或移除地板和地毯的接触遮蔽贴图。场景未直接移植 Lumen、粒子系统、体积雾和后处理。

导入普通贴图时，脚本保留源图分辨率，根据材质槽写入贴图类型。脚本优先按材质参数识别法线贴图，再检查文件名后缀。转换时会翻转绿色通道、重建 Z 分量，并将输出标记为 Normal。GI 光照图使用 Lightmap，高度细节图使用 Height 并启用“高度转细节”。

通过单工程编辑器后端浏览办公室时，后端按 `.meta` 与平台默认规则在磁盘上懒 Cook 纹理并持久化至 `.falx/cache/web/<uid>.fcook`，浏览器仅按 UID 异步拉取 Cooked 资产，不再下载原始 PNG 文件。

`cameras.json` 保存四个对拍机位。导入时用 `--camera angle|fireplace|window|wide` 选择入口相机。对拍采用 16∶9 画幅和 80° 水平视场角。

### 大学办公室的高画质编辑器预览

[高画质导入器](../../../engine/tools/ue_office_cinematic.py)使用相同的 UE 导出数据生成独立工程。通过 `falx-cli editor --project <输出目录>` 或 `falx-cli serve --project <输出目录>`（可加 `--read-only`）启动单工程后端即可跨机器在浏览器中编辑或预览，访问 `/?screen=1` 可直接进入沉浸机位预览，按 Esc 回到工作台。机位、镜头轨迹和画幅写入 `settings/views.json`，相机预览不改写场景。渲染设置保存在 `settings/render.toml`。

项目使用烘焙间接光、室内 HDR 反射探针和实时直射光。平面反射、透明折射、太阳光束、点光源软阴影与后处理随视角更新。移动物体会使它自身的光照贴图失效，还原变换后恢复。其他表面上的间接光和反射探针保持静态，改变布局或主光照后需要重新烘焙。

在具有源素材的工作树内，可按以下步骤重建。高清贴图目录 `build/office-film/detail` 和 UE 美术资源仅保存在本机。没有高清贴图时，去掉两处 `--detail`，只用全屋烘焙和探针。示例使用 Blender 5 的 Cycles，支持的 GPU 可追加 `--device OPTIX`。

```powershell
python -B engine/tools/ue_office_cinematic.py --prepare --work build/studio/input --heat build/studio/heat --detail build/office-film/detail
blender --background --factory-startup --python-exit-code 1 --python engine/tools/ue_office_cycles.py -- bake --work build/studio/input --out build/studio/room --heat build/studio/heat --config engine/tools/ue_office_quality.json
blender --background --factory-startup --python-exit-code 1 --python engine/tools/ue_office_cycles.py -- probe --work build/studio/input --out build/studio/probe --heat build/studio/heat --config engine/tools/ue_office_probe.json
python -B engine/tools/ue_office_cinematic.py --bake build/studio/room --probe build/studio/probe/room.hdr --heat build/studio/heat --detail build/office-film/detail --output build/studio/office
```

近景增强烘焙沿用同一个输入，分别以 `ue_office_close.json` 和 `ue_office_botany.json` 为配置执行 `bake`，每次指定不同的输出目录。最后一条命令追加两组 `--close-bake <目录>` 即可覆盖对应物件。要对拍离线渲染，使用同一脚本的 `reference --views room hearth`，并指定相同的输入和独立输出目录。

## 组件化场景、双桶增量同步与间接句柄热更新

[ecs 模块](../../../engine/runtime/ecs/ecs.rs)使用随引擎提供的 `bevy_ecs 0.20.1` 处理组件存储、层次关系（`ChildOf` 和 `Children`）、系统资源与变更追踪。需要跨世界保存的实体引用用 [EntityHandle](../../../engine/runtime/scene/scene.rs) 记录来源世界的实例号、实体索引和代数。

`World` 通过 `Pose`、`WorldTransform` 和 `ChildOf`/`Children` 保存实体的空间关系。模型、灯光、相机和行为按需要添加组件。Play 的 ECS-UI 和玩法组件共用这个 World。[帧调度](../../../engine/runtime/application/world_frame.rs)在角色动画和挂点更新后传播变换，提交 Level 与 Cell，更新选档、资源绑定与蒙皮，再提取 `RenderScene` 需要的增量。详细例子见 [ECS 入门与实现指南](ecs.md)。

1. **`Transform` 桶**：仅同步 `WorldTransform` 发生变化的实体矩阵（高频路径，覆盖动画与层级拖动）。
2. **`RenderState` 桶**：粗粒度同步渲染组件增删、可见性、材质槽绑定、光源与环境参数变化。

`RenderScene` 将网格代理持久化为连续的 `Vec<ScenePrimitive>` 与 `entity_to_slot: HashMap<Entity, u32>`（`swap_remove` O(1) 删除），随 `Transform` / `RenderState` 增量桶及 `AssetStore` 网格代数变化增量维护世界空间 AABB 与 `render_layer_mask: u32`（默认 `1`）。同时，`RenderScene` 缓存不可变快照 `Arc<[PbrDrawItem]>`，仅在 `apply_delta` 修改原语、变换或包围盒时重建，使多相机与静态帧直接共享只读切片。

**正交的资产内容热更新**：实体与 `ScenePrimitive` 仅持有间接句柄 `AssetHandle<T>`（内含 `AssetUid`）。当编辑器修改材质参数、重压缩贴图或替换网格时，`AssetStore` 原地递增版本号并覆盖内容；下一帧绘制前，`GpuResourceCache` 按 `(AssetUid, version)` 自动更新全局持久化 `MaterialHeap` 中的对应脏 qword 区间或重建贴图，并按单调版本号失效 `@group(1)` 材质组缓存，全程零场景实体标脏，且无裸指针地址复用问题。 [ECS](../../../engine/runtime/ecs/ecs.rs) · [场景](../../../engine/runtime/scene/scene.rs) · [双桶同步](../../../engine/runtime/render/sync.rs) · [GPU 资源缓存](../../../engine/runtime/render/resource/resource.rs) · [全局材质堆](../../../engine/runtime/render/material/heap.rs)

### 模型预览中的骨骼动画

[模型预览世界](../../../engine/editor/web/animation_preview.rs) 按默认场景装配网格，单件视图只改变显隐。播放时间、相机跟随、选中关节和骨骼辅助线都属于预览会话，不写入用户场景或资产元数据。

[运行时姿态求解](../../../engine/runtime/rig.rs) 按源节点索引采样平移、旋转和缩放，支持 STEP、LINEAR 和 CUBICSPLINE。未受驱动的分量沿用节点初始值。CPU 先计算父节点再计算子节点，刚性挂件直接使用节点全局变换。每个蒙皮实例的关节矩阵按关节表顺序排列，由关节全局矩阵乘对应的逆绑定矩阵得到。

[蒙皮计算通道](../../../engine/runtime/render/skinning.rs) 共享只读的源顶点与权重，为每个视图中的网格实例保留独立的关节矩阵缓冲和变形顶点缓冲。[计算着色器](../../../engine/assets/shaders/system/skinning.wesl) 更新位置、法线和切线，保留 UV 与顶点色。渲染图跟踪计算写入和顶点读取，已启用的前向、深度和阴影通道复用同一结果。蒙皮网格跳过基于静态包围盒的剔除。

## RenderGraph v2、RendererList 场景调度与 RHI

原生刚性绘制还可走[GPU 驱动提交](gpu-driven-rendering.md)。准备阶段在阴影前选定整模档，按各个视锥分别生成可见数据与间接参数。RenderGraph 中即使直接绘制列表为空，含间接命令、补深度或清除的工作仍需执行。保留原有相邻合并路径作为对照。

渲染模块位于 `engine/runtime/render/`，采用严格单向分层 `rhi` ← `render/{graph,shader,material,resource,scene_draw}` ← `render/view` ← `render/features` ← `render/pipeline`（`engine/runtime/fileloader/` 保持纯粹的离线格式解码与流式加载边界，不混入 GPU 运行时对象）：

- **`render/shader/`**（[shader.rs](../../../engine/runtime/render/shader/shader.rs) · [index.rs](../../../engine/runtime/render/shader/index.rs) · [pipeline_cache.rs](../../../engine/runtime/render/shader/pipeline_cache.rs)）：封装运行时 `PbrShaders` / `StageProgram`、O(1) `ShaderIndex` 变体路由（含非 Surface 严格查表 `fullscreen_key` / `system_key` / `compute_key` 与加载期双向契约校验 `validate_present_contracts`）和严格 Default 几何 Pass 回退门控，以及基于一等 `gpu::ShaderModule`（按 32 字节 Blake3 摘要 O(1) 缓存）同时托管图形与计算管线（`ComputePipelineKey`）的统一 `PipelineCache`。
- **`render/material/`**（[material.rs](../../../engine/runtime/render/material/material.rs) · [heap.rs](../../../engine/runtime/render/material/heap.rs) · [dynamic.rs](../../../engine/runtime/render/material/dynamic.rs)）：维护全局唯一的持久化 `MaterialHeap`（`array<vec4<u32>>`，16 B 分段空闲链表与连续脏区间合并上传）、反射驱动的 `@group(1)` `MaterialBindGroupCache`，以及 RAII 强校验 `DynamicMaterial` / `MaterialInstanceHandle`（稀疏覆写、批量 `edit`、标量直写快路径，析构时自动投递 `AssetStore` 待回收队列并由帧末同步释放 GPU 材质堆槽位）。
- **`render/resource/`**（[resource.rs](../../../engine/runtime/render/resource/resource.rs) · [decode.rs](../../../engine/runtime/render/resource/decode.rs)）：承载 `GpuResourceCache`（网格、纹理、IBL、引擎 Fallback 视图与 4 个静态采样器）及独立的 BC/ASTC 软解回退模块。
- **`render/view/`**（[view.rs](../../../engine/runtime/render/view/view.rs) · [queue.rs](../../../engine/runtime/render/view/queue.rs) · [view_pass.rs](../../../engine/runtime/render/view/view_pass.rs) · [setup.rs](../../../engine/runtime/render/view/setup.rs)）：统一承载跨 Feature 共享的视图准备流程，包括 `FrameQueue` 场景收集与系统管线预热、`ViewPassResources`（3472 B `View` 含 `planar_receivers[8]` 与[烘焙光遮挡](shader-and-material.md#烘焙光遮挡)数据、IBL、天空盒与平面捕获视图装配）以及 `FrameRendererLists` 两段粗裁剪与 SRP-Batcher 2.0 列表编译。材质变体与 PSO 由存活的列表[按需请求](shader-and-material.md#从材质到绘制管线)，纯延迟绘制可以独立于 Forward 程序运行。
- **`render/graph/`（纯内核，零上层渲染耦合）**：由跨帧复用平坦 `Vec` 容量的 `RenderGraphCache` 与单帧即建即用的 `RenderGraph<'a, Env>` 构成，以 `RgRead<T>`/`RgWrite<T>` 实现编译期读写权限隔离，并在 `PassBuilder` 声明期即校验跨帧陈旧句柄。内核内置一等 `RgHandle<RendererListTag>` 与 `RendererListCullPolicy`：仅当 Pass 不含 `KeepPassIfEmpty` 列表、至少绑定一个 `CullPassIfEmpty` 列表且全部绑定列表为空时才裁掉该 Pass，并自动级联裁掉无消费方的 `OpaqueSnapshot`、`PlanarCapture`、`ShadowMap` 等上游 Pass；`KeepPassIfEmpty` 则保留清屏与同 RT 合并语义，同时跳过空列表的构建与提交。在 `plan_allocations` 之后、`Execute` 之前，`compile_and_execute_with_lists` 回调仅触发存活且非空列表的批处理构建，并传入含 `final_texture_redirects` 的只读 `RgResolvedResources`，确保 Ping-Pong 最终重定向视图与 `Execute` 一致。执行期通过只读 `RgPassResources` 与 `RenderPass`/`Env` 无克隆拆分借用，配合 `falx-rg-macros` 的 `#[derive(RgPassParams)]`、`#[rg(from_blackboard)]` 及跨帧内容哈希 `FrameBindGroupCache` 统一管理 `@group(0)` Pass 级绑定。编译期同时完成 RAW/WAR/WAW 依赖构建、反向 RAW 死节点裁剪、相邻同 RT RenderPass 合并（5 项条件含 Barrier Hoist）、多 Subpass 与 Framebuffer Fetch 降级、按 `caps.load_op_dont_care` 推导 `LoadOp::DontCare` / `StoreOp::Discard` 与 5 条件 `Memoryless`（`TRANSIENT`）、隐式后端 Barrier 元数据合成、基于生命周期的瞬态池、按 `(view_key, slot_name)` 托管的 `HistoryRegistry`、`ImmediateMode` 调试直通以及保持 v1 向后兼容的 `FLXRG001` 快照协议。 [RenderGraph 内核](../../../engine/runtime/render/graph/graph.rs) · [编译与空列表裁剪](../../../engine/runtime/render/graph/compile.rs) · [执行与跨帧绑定](../../../engine/runtime/render/graph/execute.rs) · [快照编解码](../../../engine/runtime/render/graph/snapshot.rs)
- **`render/scene_draw/`（场景绘制核心层）**：[ParallelRunner](../../../engine/runtime/render/scene_draw/parallel.rs) 默认复用 `ComputeTaskPool`。工作量超过阈值时按连续区间分块，每块独占一个结果位置，合并顺序与输入相同。显式指定线程上限时使用独立的 Tasks 池，`wasm32` 顺序执行。`build_alive_lists` 在存活列表数不少于 `2` 且总绘制数达到 `512` 时并行分发。`CoarseCuller` / `ViewCull` 执行两段早期粗裁剪：Stage 1 裁剪主相机与仅脏时的阴影瓦片视锥，Stage 2 仅基于主相机可见集派生并裁剪镜面/双投影透镜 Planar 捕获视锥；蒙皮网格与激活 WPO 的着色器保守绕过静态包围盒剔除。`RendererListFilter` / `MatchedDrawList` 负责轻量 Setup 过滤，按 `RenderQueueRange`、`render_layer_mask`、`exclude_slot` 等谓词匹配可见绘制，携带 `PassTag`（含 `ExtraPass(u16)`）及可选 `color_format`/`depth_format` 覆写供后续 PSO 路由使用，并即时产出 `has_transmissive` 与 `planar_indices` 供 RG 精确声明读取依赖。分平台 64-bit `SortKey` 在全平台不透明通道严格保证 `Opaque` 先于 `AlphaTest`：桌面 IMR 在 `!reuse_depth` 时按 `[AlphaTest(1b) | Pipeline(15b) | CoarseLogDepth(6b) | MaterialGroup(18b) | Mesh(16b) | ObjGroup(8b)]` 执行 PSO 优先 + 6-bit 对数深度粗分桶，TBDR 与 `reuse_depth = true` 自动切换纯状态最小化优先（`1+16+18+18+11`）；Transparent 全平台严格按 `queue_priority`（接入 `MaterialRenderState::queue_offset`）、24-bit 由远及近深度与稳定平局键排序，并支持 `SortMode` 覆写（`FrontToBack`/`BackToFront` 完整保留 15-bit `pso_sort_id`）。缓冲与索引层整合至 [object_storage.rs](../../../engine/runtime/render/scene_draw/object_storage.rs)（已移除遗留 `ObjectUniformSlab` / `LegacyUniform` 死代码），包含按 `view_key` 持久化的 `PersistentObjectStorage` 与 `ObjectStorageBindGroupCache`：`PersistentObjectStorage` 每槽位精简为 **192 字节**（3×64 B cache line，含 3×4 `model_rows`、`normal_meta` 位域压缩、3×4 `prev_model_rows`、`lightmap_uv` 与 32 B `custom_data`），按 CPU 快照差异合并连续脏区间上传，静态帧零上传，支持 2 倍上限受保护扩容与 120 帧空闲槽位回收。Vertex Buffer Slot 1 的 `DrawInstanceBuffer` 每帧单次上传，每绘制占 8 字节 `DrawInstance { object_index, material_index }`（其中 `material_index` 为全局 `MaterialHeap` 的 `qword_offset`），采用 `VertexStepMode::Instance` 与 `@location(7) draw_ids: vec2<u32>`，提交时由 `setup.rs` 与 `IndexedDrawSubmitter` 将相邻同管线/模板/材质组/对象组/几何且 `instance_slot` 连续的绘制合并为单次 `draw_indexed(..., first..(first + count))`，在 WebGPU、DX12 SM6 DXIL 与 PC/Android Vulkan 上一致工作并规避 DX12 `SV_InstanceID` 忽略 `first_instance`；`RenderState.vertex_buffers` 扩展 3 槽纳入蒙皮 Slot 2 去重。 [场景绘制调度](../../../engine/runtime/render/scene_draw/scene_draw.rs) · [持久化对象缓冲与 Slot 1](../../../engine/runtime/render/scene_draw/object_storage.rs) · [两段粗裁剪](../../../engine/runtime/render/scene_draw/cull.rs) · [排序键编码](../../../engine/runtime/render/scene_draw/sort.rs)
- **`render/features/`** 聚焦几何与全屏渲染特性（Shadow、Planar、LightTiles、GBuffer/Forward、SsrFeature、OpaqueSnapshot、Transparent、Skybox、PostProcess、CustomPostFeature、ToneMap、UI）。每个视图先完成尺寸、TAA 抖动 `view_proj` 与 `ShadowAtlas` 脏检测（单级方向光裁剪视锥原点取 `lights.sun_eye = center + sun_dir * 20.0`，多级按页构建投影与裁剪视锥），再由 `FrameRendererLists::prepare_view` 执行两段粗裁剪，**仅对 Stage 1 + Stage 2 可见对象并集**构建 `FilterObjectMeta` 与 `ViewObjectRecord`（跳过视锥剔除对象）；随后 `Recipe` 执行各特性的 `prepare` 与 `add_passes`，通过 `view.create_renderer_list` 注册列表。图编译完成后，`prepare_alive_lists` 仅为存活非空列表按需解析 PSO，单次刷新持久化 `PersistentObjectStorage` 与全局唯一 `MaterialHeap` 脏区间，通过 `GpuResourceCache` 按纹理版本共享 `@group(1)`（`PreDepth`、`PlanarDepth` 和 `Velocity` 的不透明绘制显式绑定共享空 `BindGroup`），并行构建与排序 `CompiledRendererList` 并单次上传 Slot 1 `DrawInstanceBuffer`。执行期几何 Pass 按兼容布局复用 `@group(0)` 并绑定 Slot 1 顶点缓冲，再由 `IndexedDrawSubmitter` 合并提交连续实例。 [渲染特性接口](../../../engine/runtime/render/features/features.rs) · [前向几何特性](../../../engine/runtime/render/features/forward/forward.rs) · [公共全屏通道](../../../engine/runtime/render/features/common/common.rs)
- **`render/pipeline/`** 负责编排管线。每帧共用一张 RenderGraph，向根 `Blackboard` 发布单一真相源 `FrameGlobals`，每个视图通过 `with_scope` 建立独立作用域并原地借用 `FrameSlot`（每帧槽独立持有 `DrawInstanceBuffer`，同一设备在提交前遇到错误时回滚历史并保留已有的离屏输出与缓冲槽）。默认的 [MainPbrPipeline](../../../engine/runtime/render/pipeline/main_pbr.rs) 负责完整场景，[PreviewPipeline](../../../engine/runtime/render/pipeline/preview.rs) 跳过预通道、平面捕获、透射快照和后处理。[PbrRenderer](../../../engine/runtime/render/pipeline/pipeline.rs) 驱动两条管线，支持 `FeatureExtensions` 的 `prewarm` 钩子与受控 `DrawResources` UBO 池化分配，并在每帧与 `sync_gpu_residency` 中同步回收 `AssetStore` 投递的已析构 `DynamicMaterial` 槽位；持久化持有 `ShaderIndex`、`PipelineCache`、`ParallelRunner` 及按 `view_key` 索引的 `PersistentObjectStorage` / `ObjectStorageBindGroupCache`。提交成功后通过 `retire_missing_view_histories` 回收离场视图的历史纹理，并由 `PbrRenderer` 同步清理离场视图的 `PersistentObjectStorage` 与 `ObjectStorageBindGroupCache`（对存活视图回收空闲槽位），在 `reset_shaders()` 或切换 `ShaderLibrary` 时同步清理 `PipelineCache` 与材质绑定组缓存。

**扩展渲染管线**

- **场景扩展**　实现 `RenderFeature`，通过 `renderer.extensions.insert(kind, point, feature)` 按管线注册，可在 `add_passes` 中调用 `view.create_renderer_list(graph, name, filter)` 按 `PassTag`、渲染队列与 `render_layer_mask` 筛选可见几何、绑定 `RgHandle<RendererListTag>` 参与 RG 空列表裁剪并在执行期经 `env.submit_renderer_list` 提交，也可通过 `graph.history_slot(view.pass.view_key, slot_name, mode)` 托管独立的跨帧历史纹理（视图切换后自动回池）。可选的 [插入位置](../../../engine/runtime/render/pipeline/composition.rs) 有 `AfterOpaque`（天空盒之后，主管线若有透射快照则在快照之前）、`BeforePost`（透明绘制之后、后处理或色调映射之前）和 `AfterOutput`（显示变换之后）。同一位置按注册顺序构图。扩展名称不能为空，在同一管线内须唯一，且不得与内建特性同名。用 `renderer.extensions.remove(kind, name)` 移除扩展。
- **内建与自定义后处理**　在 [后处理特性](../../../engine/runtime/render/features/post/effects.rs) 中按序注册独立 `RenderFeature`（各效果对应 `engine/assets/shaders/system/post_*.wesl` 单文件着色器、`#[derive(GpuUniform)]` 小体积 Uniform 与 2A 多 Group `#[derive(RgPassParams)]` 参数块），通过 RenderGraph `Blackboard` 上的 `PostChainState` 传递当前颜色链与可选辅助目标（`auto_exposure`、`bloom_glow`、`local_guided`），未启用效果零 RT/UBO 分配。AO（`PostPreAoFeature`）在不透明绘制前执行；SSR（独立 `SsrFeature`：`post_ssr_trace` + `post_ssr_denoise`）在 `GBuffer BasePass` 后、`TiledLighting` 前生成单张全分辨率 `ScreenSsr`；自定义 `eval_post` 材质由 `CustomPostFeature` 在 `BeforeTransparency`、`BeforeTonemap` 与 `AfterTonemap` 三个固定注入点按 `post_order` 链式执行（`weight <= 0` 跳过零开销）；雾、时序处理、自动曝光、景深、运动模糊、泛光、局部曝光、调色和最终输出在透明绘制后按设置执行；后处理关闭时由 `ToneMapFeature` 输出。
- **验证**　在 RenderGraph 面板抓取一帧，按扩展名称或 `PostProcess` 下的特性作用域检查 Pass、裁剪标记（`is_culled`）及其资源读写。AO 使用独立的 `PostAO` 作用域。一个特性可以生成多个 Pass，图编译器也可以把相邻的兼容 Pass 合并到一个物理渲染通道中。[扩展测试](../../../engine/runtime/render/pipeline/tests/extensions.rs) · [后处理与历史测试](../../../engine/runtime/render/pipeline/tests/post_stack.rs)

### 离屏输出与提交顺序

[`PbrRenderer::output(id)`](../../../engine/runtime/render/pipeline/pipeline.rs) 只返回最近一次成功提交的帧中对应的离屏纹理。多个帧并行时，`acquire_slot` 会优先复用编号较小的空闲槽，槽号无法代表提交顺序。渲染器先在暂存表中准备本帧目标，提交成功才交换输出表并记录实际槽位。

同一设备上跳过绘制或在提交前失败时，可继续读取上一帧的目标。下次提交缺少该目标时，查询返回 `None`。切换设备或调用 `reset_shaders()` 会清空已有结果。读取端还需等待 GPU 完成读回。[原生离屏校验](../../../engine/launchers/native/native_launcher.rs) · [多槽、尺寸变化与失败回归](../../../engine/runtime/render/pipeline/tests/offscreen_output.rs)

### 主视图与平面捕获的光照路径

[主渲染器](../../../engine/runtime/render/pipeline/pipeline.rs) 默认使用 `LightingPath::Deferred`。延迟主视图即使关闭后处理也先运行 `PrePassVelocity`，写入深度和速度。开启 AO 时，`PostPreAoFeature` 在延迟几何之前生成 `ScreenAO`。Opaque 与 Mask 的 `GBuffer` BasePass 以 `Equal` 比较预通道深度，复用同一 [`Depth24PlusStencil8` 附件](shader-and-material.md#3-bit-stencil-单-renderpass-延迟分发与-depth24plusstencil8)，只更新模板值。

BasePass 将 HDR `Emissive + BakedDiffuse + Unlit` 写入 `@location(0) SceneColor`。烘焙漫反射已计入接触 AO、多散射能量与清漆衰减。平面捕获还叠加雾基底，并在 Alpha 中保留 `opaque_alpha`。公共模块 [gbuffer.wesl](../../../engine/assets/shaders/include/gbuffer.wesl) 将表面 BRDF 与 `ShadingModelID` 写入 `GBufferA..D`。仅 `SceneColor` 与 `GBufferC` 需要清屏。

`TiledLighting` 与 `PlanarLighting` 通过深度、模板和 `GBufferC.a` 排除天空、`Unlit` 和发散透镜非当前场的像素。`DefaultLit` 与 `Foliage` 可以从 `GBufferD` 取回前向路径使用的插值几何法线，用于阴影偏移、光照方向判断和反射遮蔽。缺少有效编码或模型另有通道用途时，从相邻深度重建。`GBufferA` 独立保存受法线贴图影响的着色法线与经过高光抗锯齿的粗糙度。[两类法线的编码与回退](shader-and-material.md#几何法线与着色法线)在主视图和延迟平面捕获中相同。

光照阶段结合 `LightTiles`、阴影、IBL、GTAO、独立 `SsrFeature` 产出的 `ScreenSsr` 与 4 槽 `planar_receivers`，以 `Blend::AdditiveRgb` 仅累加 RGB 辐射度并保留平面捕获 Alpha。关闭后处理时使用独立 `ToneMap`；`DebugViewMode::Velocity` 由独立 `post_debug_velocity` 通道呈现。

[LightTiles](../../../engine/assets/shaders/system/light_tiles.wesl) 每个 16×16 像素块计算两个 32 位掩码。不透明物体使用预深度覆盖的世界坐标包围盒，透明物体使用整块视锥，避免近处玻璃被背后的表面深度剔除。两张表共用一块存储缓冲，支持最多 32 盏局部灯。主方向光独立求值。视图没有局部灯时跳过分块计算。镜子和透镜使用各自的捕获矩阵，发散透镜近场和远场分别生成灯表。

工程在 `settings/render.toml` 中用 [`max_lights`](../../../engine/tools/resource-build/project.rs) 限制每台相机的局部灯数量，取值 1–32。旧工程与旧启动清单省略此项时沿用 32。编辑器打开或刷新工程时读取配置，发布时[写入启动清单](../../../engine/tools/cli/project_assets.rs)。[相机选灯](../../../engine/runtime/render/light_budget.rs)在生成 `PbrPass` 前排除零能量局部灯。超限时先判断照射范围能否进入视锥，再按预计覆盖和强度排序，以稳定实体 ID 破除平局。闪烁相位不改变排名。表面、阴影和雾共用筛选结果。直接提交的 `PbrPass` 仍按 32 盏上限处理。

[Lit](../../../engine/assets/shaders/surface/lit.wesl) 与自定义延迟着色器共用固定 5-MRT BasePass（`SceneColor` + 4×32-bit GBuffer）。四张 GBuffer 共占 16 B/px，计入 `SceneColor` 后主视图为 20 B/px，平面捕获与 HDR 格式回退时为 24 B/px。几何法线复用现有通道，无需增加附件或 RenderGraph Pass。拆出独立 `SsrFeature` 后，延迟光照阶段采样纹理槽由 16 槽降至 **15/16**（保留 1 槽余量），普通受光 Forward 材质可用贴图上限增至 **8 张**，`Unlit`/`CustomForward` 自动启用 Forward-Lite（0 引擎纹理）上限达 **14–16 张**。WebGPU 的 `target_pixel_byte_cost` 对五个 BasePass 附件各计 8 B/sample，设备需支持 `max_color_attachment_bytes_per_sample = 40`。旧的 6-RT `deferred_layered` / `tiled_lighting_layered` 变体和 15-bit ID 槽位编码已移除。

| 目标 | 格式与字节 | 加载策略 | 通道布局与用途 |
| --- | --- | --- | --- |
| `@location(0) SceneColor` | 主视图 `Rg11b10Ufloat`（4 B，缺 `RG11B10UFLOAT_RENDERABLE` 自动回退 `Rgba16Float`）；平面捕获固定 `Rgba16Float`（8 B） | `Clear` | BasePass 写入 HDR `Emissive + BakedDiffuse + Unlit` 与平面 `opaque_alpha`；Lighting Pass 通过 `Blend::AdditiveRgb` 累加直射与动态 IBL |
| `@location(1) GBufferA` | `Rgb10a2Unorm`（4 B） | `DontCare` | `RG` 存放每轴 10 位的八面体着色法线，`B` 存放 10 位过滤后粗糙度，`A` 的 bit 0 与 bit 1 分别表示 `ReceiveShadow` 和 `HasBake` |
| `@location(2) GBufferB` | `Rgba8Srgb`（4 B） | `DontCare` | `RGB` 硬件 sRGB BaseColor，`A` 线性 MaterialAO（`DefaultLit`/`ClearCoat`）或 StaticAO |
| `@location(3) GBufferC` | `Rgba8`（4 B） | `Clear([0;4])` | `R` 为 Metallic，`G` 为 Specular（`F0 = 0.08 * Specular`，`SpecularTint` 用作 `F90`），`B` 为模型扩展参数。`A` 的 `[3:0]` 存 `ShadingModelID`，`[6:4]` 存 `MirrorSlot/DivergingFar`，`[7]` 是按模型解释的 `SelectiveFlag` |
| `@location(4) GBufferD` | `Rgba8`（4 B） | `DontCare` | `DefaultLit` 可用 RGBA 存每轴 16 位的八面体几何法线。`Foliage` 在 R 保留烘焙 `horizon`，GBA 可存每轴 12 位的几何法线。两者以 `GBufferC.a` 的 bit 7 标记法线有效。其他模型沿用清漆、织物、各向异性、着色高光或次表面散射数据 |

[材质队列](../../../engine/runtime/render/view/queue.rs) 启用延迟路径需要可采样深度、5 个颜色附件、40 B/sample 的附件预算、16 个片元采样纹理槽，以及对应的分块、速度和延迟着色器。能力不足时按可用条件选择 `TiledForward` 或 `Forward`。支持延迟的表面共用 [GBuffer 打包与模型分发](shader-and-material.md#surface-20-协议与-8-种延迟-shadingmodel)。透明、透射及不支持延迟的自定义材质走 Forward。`deferred_primary` 只为主视图启用延迟路径，平面捕获走前向。

通过 `PbrRenderer::set_lighting_path` 或编辑器的「项目设置 → 渲染」切换路径。编辑器会清空跨路径的后处理历史，将 `lighting_path` 写入 `settings/render.toml`，支持撤销和重做。可选值为 `deferred`、`deferred_primary`、`tiled_forward`、`forward`。[打包器](../../../engine/tools/resource-build/pak.rs)把光照路径写入 `FLXSCN03` v8 场景载荷。导出器同时写入 `boot.json`，Windows 原生播放器可用 `--lighting-path <mode>` 临时覆写，Android 与 Web 启动器默认继承工程设置。

RHI（`gpu::Device` / `WgpuDevice`）支持一等 `gpu::ShaderModule` 句柄（`Device::create_shader_module`，彻底移除线性源码/字节码匹配）、`gpu::Surface` 运行时 `PresentMode` 查询与重配（`VSync`/`Mailbox`/`Immediate` 及硬件不支持时透明回退 `Fifo`）、BC1–BC7、ASTC 4x4/6x6、Cubemap、`Texture2DArray`（`D2Array` 视图与逐层上传）、`Depth32Float`、`Rgb10a2Unorm`、`Rg11b10Ufloat`（按适配器能力自动请求 `RG11B10UFLOAT_RENDERABLE`）、异构 MRT `ColorTarget`、RGB 独占加性混合 `Blend::AdditiveRgb`、阴影通道硬件 `DepthBias`、比较采样器与多级 Mip 上传；硬件不支持某压缩格式时，由 `GpuResourceCache` 自动透明软解回退至 RGBA8。顶点与绑定层扩展了 `VertexStepMode::{Vertex, Instance}`、`VertexFormat::{Uint32, Uint32x2}`、三槽位顶点缓冲（Slot 0 网格顶点 + Slot 1 实例索引 + Slot 2 蒙皮上一帧位置 `prev_position`）、`InlineDynamicOffsets`（零堆分配内联动态偏移）、`BindingLayoutEntry::has_dynamic_offset`、`RenderPass::set_bind_group_with_offsets`（按组槽位 0..4 绑定与偏移去重）、`WgpuDevice` 的 `PipelineLayout` 跨 PSO 缓存复用与 `Binding::BufferSlice { buffer, offset, size }`。此外，RHI 还支持 `LoadOp::DontCare`、`TextureUsage::TRANSIENT`（对接 `wgpu::TextureUsages::TRANSIENT_ATTACHMENT`）及 `Capabilities::{min_uniform_buffer_offset_alignment, is_tile_based, load_op_dont_care, transient_attachments, native_subpasses, framebuffer_fetch, rg11b10ufloat_renderable}`。

### 透射快照与镜中玻璃

[主视图](../../../engine/runtime/render/pipeline/main_pbr.rs)在天空和 `AfterOpaque` 扩展之后、`Transparent` 之前，按需生成一份 [`OpaqueSnapshot`](../../../engine/runtime/render/features/forward/forward.rs)。[视图队列](../../../engine/runtime/render/view/queue.rs)要求 HDR 颜色与深度可采样，且着色器库包含 `opaque_snapshot`。快照的 [RGB 存 HDR 场景色，Alpha 存 `1 - depth`](../../../engine/assets/shaders/system/post_snapshot.wesl)。[透明列表](../../../engine/runtime/render/scene_draw/filter.rs)只有匹配到透射绘制才声明读取。玻璃移出视野后，即使还有普通半透明物体，图编译器也能裁掉没有消费者的快照。需要写入快照的自定义绘制可放在 `AfterOpaque`。

| 观察位置 | [背景来源](../../../engine/runtime/render/view/setup.rs)与限制 |
| --- | --- |
| 主视图中的普通玻璃 | 折射采样同一份快照。多个透明绘制混排时，`Replace` 和 `Alpha` 路径采用预乘混合，保留后方已绘制的透明贡献，无法逐层重算折射 |
| 主视图中的成像透镜 | 有效的透镜接收槽使用独立裁剪的透镜图像。没有对应变换时使用主视图快照，避免将局部图像当作全屏背景 |
| 反射视图、预览或无可用背景纹理的玻璃 | 不递归采样当前附件。[玻璃着色](../../../engine/assets/shaders/include/passes.wesl)将菲涅耳和吸收折算为背景保留比例，用预乘混合保留反射高光与自发光。透过玻璃的背景没有折射位移 |

[StandardLit 玻璃设置](shader-and-material.md#standardlit-的纹理过滤与玻璃透射) · [混合与覆盖率](../../../engine/runtime/render/features/planar/optics.rs) · [渲染列表测试](../../../engine/runtime/render/pipeline/tests/optics.rs) · [WebGPU 画面测试](../../../engine/tools/optics.test.mjs)

### 平面反射的取景与裁剪

[网格组件](../../../engine/runtime/scene/components/core.rs)的 `reflection_plane = [nx, ny, nz, d]` 是局部空间平面，满足 `dot(n, p) + d = 0`。例如局部高度为零、朝上的水平镜面填 `[0.0, 1.0, 0.0, 0.0]`。相机须位于正面。排查倒影缺失时先检查法向、网格包围盒与平面的交集，以及相机反射层掩码。

1. [取景](../../../engine/runtime/render/features/planar/planar.rs)从主相机可见集发现接收面，将平面与网格包围盒的交多边形在齐次裁剪空间内裁到视锥，再求屏幕矩形。同一世界平面的接收面用合并后的外接矩形共用一次捕获。开启 TAA 时镜面用无抖动投影，外扩滤波余量并对齐像素网格。相距很远的共面小块也可能占用接近全屏的捕获目标。
2. [第二轮剔除](../../../engine/runtime/render/view/setup.rs)用镜像视锥和反射层独立筛选场景，主相机画外的物体仍可能入镜。可复用深度时，不透明物与 Mask 在 `PlanarDepth` 裁掉平面背侧。透明物和无法复用深度的前向绘制依靠 [`USE_PLANAR_CLIP`](../../../engine/tools/shader-build/synthesize.rs)。
3. [主视图接收表](../../../engine/assets/shaders/include/scene_common.wesl)有 8 个变换槽。[延迟光照](../../../engine/assets/shaders/system/deferred_lighting.wesl)只绑定前 4 张镜面纹理，超过这 4 个槽的接收面转入前向。没有有效变换时无法采样对应平面，仍可按材质与视图条件使用屏幕空间反射和[环境高光](reflection-probes.md)。
4. 普通镜面捕获的[不透明着色](../../../engine/assets/shaders/include/passes.wesl)用位移后的世界位置乘捕获视图投影矩阵，把 `2 + clamp(W, 0, 10000)` 写入 Alpha。[接收端](../../../engine/assets/shaders/include/lighting.wesl)据此估算反射行程，控制法线扰动和粗糙模糊。跨后端时不能假定片元 `position.w` 总是 `1/W`。成像透镜使用独立的带符号距离编码。[投影与模糊测试](../../../engine/tools/post-processing.test.mjs)

### 阴影图集与局部更新

[阴影图集](../../../engine/runtime/render/features/shadow/shadow.rs)按 `view_key` 跨帧保留一张 `Depth32Float` 纹理。方向光和局部灯均无投影页时仅分配 1 × 1 的占位纹理。有投影页时，顶部方形区域留给方向光，下方排列局部阴影页。开启投影时，外半角不超过 60° 的聚光灯用一页，更宽的聚光灯和点光源各用六页。矩形灯不投实时阴影。

方向光默认使用单级 24 × 24 米投影。调用 [`PbrRenderer::set_sun_cascades(count, distance, overlap)`](../../../engine/runtime/render/pipeline/pipeline.rs) 可请求 1、2 或 4 级。距离须为有限正数，多级沿主相机前向以米计，最远取相机远平面。重叠比例为 0 至 0.5，控制各段末尾向下一级的混合及最后一级向无遮蔽的淡出。修改配置会清除后处理历史。`active_sun_cascades(view_key)` 返回该视图上次绘制实际分配的级数，未分配方向光页时为 0。

[方向光分级布局](../../../engine/runtime/render/features/shadow/cascades.rs)以等距分割正交视锥，透视视锥按 40% 等距、60% 对数划分。首段在近裁剪矩形能放下时再限制范围，维持原有近处纹素密度。表面、镜面捕获和雾按同一世界点在主相机的深度选级。需要旧版阴影接收着色器时，[整个视图回退单级](../../../engine/runtime/render/shader/index.rs)。

远级追加在局部灯区域下方。每视图 D32 图集的默认逻辑上限为 128 MiB，同时受设备纹理尺寸约束。布局优先保留近级和局部灯的分辨率，空间不足时先降低远级分辨率，再减少级数。单级布局也放不下时才缩小基础图集。

灯表顺序与物理页号分开维护。局部网格的宽度、末行边界、页边长和方向光页的有无均不变时，`retain_slots` 先为投影相同的灯保留原槽，再为新增或变化的投影分配空槽。六面投影优先取得连续六格，单页聚光灯随后填空。若空槽过于分散，整套分配回退到紧凑布局，再按实际槽位判定失效。采样应读灯表中的页号，不能从灯的排列顺序推算。级联数改变时，即使纹理尺寸相同也需要全量更新。

| RenderGraph 中的 `ShadowMap` | 条件与处理 |
| --- | --- |
| 复用，无更新通道 | 投影与投影物不变时可复用。单改灯色或强度无需更新深度。删灯或换序后，若所有在用槽的投影仍匹配且投影物不变，也可跳过更新 |
| 局部更新，加载原深度 | 网格兼容且有可复用页时，仅重绘失效页。上一帧未占用的槽即使还存有深度，新占用时也必须先清除。刚体移动用新旧包围盒分别测试，任一相交即失效。用 [`shadow_clear`](../../../engine/assets/shaders/system/shadow.wesl) 限定视口与裁剪矩形逐页清深度，再绘制当前投影物。变空的在用页也要清除旧影 |
| 整图更新，清深度 | 首帧、图集尺寸或页边长改变、方向光投影启停、投影物增减、网格或剔除方式改变、蒙皮姿态变化、所有页失效或包围盒检查超出预算。需要更新且局部清除管线未就绪时也走此路径 |

[投影物收集](../../../engine/runtime/render/view/queue.rs)会为 Alpha 裁剪、顶点位移或像素深度偏移记录材质与纹理版本。涉及自定义裁剪或位移时还跟踪全局参数和对象数据。扩展阴影程序时，影响深度的新增输入也要纳入 `material_stamp`。[渲染器](../../../engine/runtime/render/pipeline/pipeline.rs)仅在提交成功后接受新缓存。投影物管线未就绪导致漏绘时，下一帧在原图集上重试整图更新。[缓存回归测试](../../../engine/runtime/render/pipeline/tests/tests.rs)覆盖插灯与删灯、空槽重用、刚体移出、清除管线等待和提交失败重试。

对需要绘制的点光和聚光阴影页，[绘制列表编译](../../../engine/runtime/render/view/setup.rs)还会裁掉大网格首尾不可见的索引段。[上传时](../../../engine/runtime/render/resource/resource.rs)为至少 16,384 个三角形的刚体子网格按原索引顺序每 1,024 个三角形建立一份 [CPU 包围盒](../../../engine/runtime/render/scene_draw/shadow_blocks.rs)，随网格版本共享。每个实例用自己的模型矩阵和阴影视锥测试。所有块都在视锥外时跳过绘制。两个可见块之间若有超过 32,768 个连续不可见的三角形，再跳过最长的一段。每个子网格最多形成两条 `DrawItem`，沿用原索引和基准顶点，排序后共享同一实例槽。RHI 逐条统计 `DrawIndexed`。蒙皮、顶点位移、无效索引和异常变换退回原范围。方向光、主视图与镜面不走这一步。[分块测试](../../../engine/runtime/render/scene_draw/shadow_blocks_tests.rs)覆盖跨近面三角形、正负基准顶点、远坐标误差、内部间隔阈值和末尾不足一块的情形。

### Volume 与逐视口后处理

[Volume 与 ECS 参数绑定](volume-and-binding.md)采用内核与具体系统解耦设计：`volume/` 通过 `VolumeConsumer` 协议服务上层消费方，仅负责空间、时间与天气参数场求值；`binding/` 通过类型擦除的 `TargetRegistry` 将校验后的槽位原地写入任意已注册组件的 `Resolved<C>`（内建 `LightProfile` 与 `Light`/`Pose`/`Environment` 目标注册归属 `scene/components/volume_bindings.rs`）。World 持有时钟、天气、绑定图和采样缓存，`CompiledTable` 拆分 `layout_generation` 与 `data_revision` 以避免流送加载局部 Profile 时触发绑定图重绑；`publish_volumes` 单次发布后由独立的 `propagate_resolved_poses` 系统增量传播受影响子树的世界变换。场景 v8 列保存声明，Profile 是独立的可复用资产。

[视图提取](../../../engine/runtime/application/systems.rs)与 [`render_params`](../../../engine/runtime/environment/render_params.rs) 为每台相机组装 `ViewPostProcess`。其中包括工程的 [8 项画质设置](../../../engine/runtime/render/post_process.rs)、[8 组 Volume 的 74 个参数](volume-and-binding.md)和自定义 `eval_post` 后处理。未覆盖字段使用各自的 `Definition` 默认值。提取后按模块处理字段依赖、平台限制与旁路。`global_render_params` 与 `settings/shader_globals.toml` 注册的 `shader_globals` 支持 `VolumeTarget::View` 空间混合，缺少局部 Volume 时回退到 `World`。Anchor 决定采样点，切换 Anchor 不会转移相机的投影和历史。

在编辑器的「项目设置 → 渲染」中调整光照路径与 8 项画质/管线开关，在 Volume Profile 中按需编排 8 组原生后处理、`custom_post` 自定义后处理与 `shader_globals` 全局着色器参数，并用 Volume Debugger 按组/按单字段追踪视图结果。Volume 编辑器已接入统一 `PropertySheet` 控件（支持拖拽实时预览 `commit=false`，松开后只记录一次撤销操作）。临时旁路不改变工程设置。材质、模型和纹理预览不继承主视图的镜头效果。

保存工程时，编辑器将光照路径与 8 项 `RenderQualitySettings` 写入 `settings/render.toml` 的 `[post_process]`（加载时宽容忽略旧版大气/调色键）。[打包工具](../../../engine/tools/resource-build/pak.rs)从缓存中取出场景后，将当前渲染设置写入待发布的场景副本。`.fpak` 容器仍为 v3，场景签名仍为 `FLXSCN03`。[场景解码器](../../../engine/runtime/fileloader/cooked.rs)只接受 v8 的 ECS 场景载荷，需从新版源资产重新构建旧包。

[Android Vulkan 兼容模式](../../../engine/runtime/environment/render_params/view.rs)保留手动曝光、色调映射、白平衡、调色与暗角等最终颜色处理。自动曝光改用手动 EV 补偿，关闭 TAA、SSR、AO、物理天空、雾、景深、运动模糊、Bloom、镜头光晕和局部曝光。调整原因随视图记录，工程配置保留原值。完整旁路仍会恢复默认设置。

[后处理特性模块](../../../engine/runtime/render/features/post/post.rs)按需创建深度、速度与中间瞬态资源，全部交由 RenderGraph 瞬态资源池自动别名复用，并通过 `HistoryRegistry`（`RgHistorySlot`）托管跨帧 TAA 与自动曝光历史纹理（帧提交成功后原子提交、失败回滚，切换镜头/改变尺寸自动回退 Fallback）。GTAO 在 [post_ao.wesl](../../../engine/assets/shaders/system/post_ao.wesl) 中从深度重建几何信息，并复用切片地平线角同步积分世界空间 Bent Normal。`post_ao` 将 `(ao, view_depth, oct_bent.xy)` 打包写入 `Visibility`（`Rgba16Float`）；`post_denoise` 结合深度梯度执行联合双边滤波，按 `ao_strength` 混合后向 `ScreenAo` 输出 `(ao_final, bent_world.xyz)`，保留 `.r` 通道兼容且不新增 Pass 或纹理。[内置 Lit 着色器](../../../engine/assets/shaders/surface/lit.wesl)读取 `ScreenAo` 后，对环境光与漫反射 IBL 沿用与材质遮蔽取较小值的标量遮蔽，并对 Base IBL、Clearcoat IBL、glTF Sheen 环境高光、无阴影矩形灯以及含烘焙漫反射的无阴影点/聚光的高光计算归一化 Cone-vs-Cone 方向性 Specular Occlusion（与基于材质遮蔽和烘焙地平线的静态标量 Specular Occlusion 取较小值）。纯 SSR 命中仅作保守衰减；已解析的平面反射（`planar_reflection`）在反射命中上沿用原有标量 `visibility`，在解析光源高光上保留原有 `plane_visibility`，均不额外叠加方向性 Specular Occlusion。屏幕空间 AO 关闭（1×1 白色回退）时，回退为仅基于材质遮蔽与烘焙地平线的标量 Specular Occlusion。

TAA 在曝光和调色之前处理场景线性 HDR 颜色。启用后处理时，渲染器将前向材质和天空原有的曝光增益设为 1，改由模块化后处理着色器（[post_exposure.wesl](../../../engine/assets/shaders/system/post_exposure.wesl)、[post_bloom.wesl](../../../engine/assets/shaders/system/post_bloom.wesl)、[post_local_exposure.wesl](../../../engine/assets/shaders/system/post_local_exposure.wesl)、[post_color.wesl](../../../engine/assets/shaders/system/post_color.wesl)）统一应用曝光、合成高光与调色，将画面映射到显示范围并编码输出。

先按[导出步骤](#从-ue-关卡生成大学办公室本地示例)准备本地 UE 资源并另存手动修改。重新导入会覆盖示例的场景和渲染设置。运行 `python engine/tools/ue_import_office.py --post-process` 可生成大学办公室的标定工程，使用实时 GTAO 和原材质遮蔽。省略该参数时，地面沿用静态接触遮蔽。

构建编辑器后，运行 `npm run test:post` 可验证面板拖动、撤销、临时旁路和工程保存，并用合成纹理检查已发布的 WebGPU 着色器。

#### 时域抗锯齿与高光拖影

[TAA](../../../engine/assets/shaders/system/post_taa.wesl) 与[运动模糊](../../../engine/assets/shaders/system/post_motion_blur.wesl)共用已扣除投影抖动的运动向量。不透明和遮罩表面使用[共享速度通道](../../../engine/assets/shaders/system/velocity.wesl)或[材质生成的速度通道](../../../engine/tools/shader-build/synthesize.rs)。透明水膜、玻璃高光和扫过的灯光没有独立的运动向量。

材质用 `eval_vertex` 改变顶点位置时，速度通道分别计算当前帧与上一帧位移。刚体复用顶点的局部坐标，蒙皮读取上一帧局部坐标。两条路径都用上一帧物体变换还原上一帧世界位置，再传入上一帧时间求位移。变换失效或上一帧位置在相机背后时不复用历史。[速度与透明边缘像素测试](../../../engine/tools/temporal-velocity.test.mjs)覆盖这些条件。

[项目设置](../../../engine/runtime/render/post_process.rs)默认关闭 TAA 和 [SSR](reflection-probes.md#屏幕空间反射的边缘过渡)。启用任一项都会运行 [TemporalAA](../../../engine/runtime/render/features/post/effects.rs)，用同一张[历史纹理](../../../engine/runtime/render/features/post/setup.rs)保存颜色和深度。单开 SSR 时不抖动投影，也不混合历史颜色。开启 TAA 后，`history_weight` 控制全画面的历史权重，默认 0.9。调低它可加快响应，也可能让细线闪烁。设为 0 仍有投影抖动。

高光消退后仍有拖影时，可在“抗锯齿 → 时域抗锯齿 · TAA”调高“高光拖影抑制”（`taa_reactivity`，0 到 1，默认 0）。着色器比较重投影前后四个 2×2 邻域的亮度变化，将消退区裁剪后的历史颜色向当前帧 3×3 邻域均值靠拢，保留原历史权重。只有四处共同变暗时才放宽峰值限制，放宽量取决于最小降幅，最多为一个邻域亮度标准差。沿单轴突变的细线、快速运动、高反差和深度不连续处会减弱或跳过修正。[扫光回放测试](../../../engine/tools/temporal-sweep.test.mjs)同时检查切镜、遮挡恢复、轮辐和玻璃边缘。

仅当 TAA 开启且两项参数均大于 0 时，[管线](../../../engine/runtime/render/features/post/params.rs)才选择 `TAA_REACTIVE` 变体。每个候选像素最多增加 8 次双线性采样，强度复用 `TaaParams.eye.w`，无需新增 Pass、纹理或缓冲。若兼容的着色器库缺少该变体，运行时回退到基础 TAA。[时域测试](../../../engine/tools/temporal-response.test.mjs)

#### 物理天空与空气透视

在 Volume Profile 的 `fog` 组中打开 `sky_atmosphere`。此开关默认关闭，独立于局部雾。用 `sky_sea_level` 设定地表切点的世界 Y 高度，单位为米。方向光控制太阳方向与颜色，日盘角半径由 `atan(source_radius)` 还原，零值回退到 0.00465 弧度。主视图在不透明几何之后、玻璃快照之前合成天空和空气透视，后续统一曝光。平面捕获仍用原天空盒。

[天空模块](../../../engine/runtime/render/features/sky_atmosphere.rs)按视图保存三张 RGBA16F 查找表。透射率表为 256 × 64，多重散射表为 32 × 32，天空视图表为 192 × 108，合计 298 KiB。改变瑞利散射、米氏散射密度或臭氧时重算三张表。地表反照率变化重算后两张。高度或太阳仰角变化只重算最后一张。单独旋转相机或调曝光可以复用全部表。

太阳圆盘在屏幕分辨率下单独绘制。透视视图中，[日盘着色](../../../engine/assets/shaders/system/sky_atmosphere.wesl)对边缘像素计算像素投影与地平线上方圆盘的重叠面积和大气透射率。日盘小于一个像素时仍能随相机移动保持亮度稳定。完全覆盖和完全遮挡的像素跳过边缘积分。

将 `sky_aerial_perspective` 设为 0 可只替换背景。无法采样场景深度或缺少空气透视入口时也只绘制背景。缺少必要的天空角色时回退原天空盒。可对照[原生离屏测试](../../../engine/tools/shader-build/tests/sky_atmosphere.rs)和[浏览器像素测试](../../../engine/tools/sky-atmosphere-webgpu.test.mjs)。

#### 局部灯雾散射

在 Volume Profile 的 `fog` 组（[`engine.post_fog`](../../../engine/runtime/environment/render_params/post_process.rs)）中调整 `fog_local`。[取值范围](../../../engine/runtime/render/post_process.rs)为 0 至 10，默认 0。这个值控制点光和聚光的单次散射，独立于控制阳光的 `fog_sun`。仅提高它不会自动打开雾。

[视图筛选](../../../engine/runtime/render/features/post/post.rs)要求 `fog = true`、`fog_density > 0`、`fog_local > 0`，着色器库同时提供 `post_local_scatter` 和 `post_fog_local`。点光或聚光必须进入主视图的灯光预算，分到阴影页，且闪烁调制后的辐射强度和照射范围均为正。运行时用影响球对视锥内的雾段做保守剔除。矩形灯和关闭投影的局部灯不参与。

| RenderGraph 通道 | 着色器角色与依赖 |
| --- | --- |
| `FogScatter` | 沿用 `post_scatter`，按主视图宽高各一半计算阳光散射 |
| `FogLocalScatter` | 仅有参与灯时运行 `post_local_scatter`，宽高各约四分之一。复用主视图、深度与阴影图集。有分块灯表时取完整视锥掩码 `LightTiles.y`，避免用不透明表面的深度范围排除空中的灯。无灯表时直接遍历筛选后的灯掩码 |
| `FogComposite` | 有局部散射时用 `post_fog_local` 按路径深度加权上采样，与原雾一并合成。无参与灯或缺少任一新增角色时沿用 `post_fog`，不分配局部散射纹理 |

[雾着色器](../../../engine/assets/shaders/system/post_atmosphere.wesl)用 `fog_ray` 统一计算阳光散射、局部灯散射、消光和室外雾的路径。透视射线从相机出发。正交投影按像素还原相机平面上的起点，沿平行射线计算路径。[标准主视图](../../../engine/runtime/application/systems.rs)在正交投影下也遵循 Volume 的 `fog` 开关，默认关闭。[视图限制](../../../engine/runtime/environment/render_params/view.rs)在 Android 兼容模式或缺少可采样深度时关闭雾。项目旁路和预览仍跳过雾通道。[正交深度回退](../../../engine/runtime/render/pipeline/tests/post_stack/volume.rs)和 [Vulkan 像素回归](../../../engine/tools/shader-build/tests/orthographic_fog.rs)分别覆盖设备限制和路径长度。

启用室外雾且设置环境探针盒时，[盒内路径](../../../engine/assets/shaders/include/post_common.wesl)只从盒内起点积分到首个盒壁或可见表面。`fog_distance` 限制室内积分距离，不把超出距离的室内部分算作室外雾。局部散射再将路径裁到灯的影响球和聚光锥内，沿有效区间取 8 个等角度样本并查询阴影。

[通道编排](../../../engine/runtime/render/features/post/effects.rs) · [默认值与契约测试](../../../engine/runtime/render/features/post/tests.rs) · [四条光照路径与正交范围测试](../../../engine/runtime/render/pipeline/tests/post_stack.rs) · [WebGPU 像素对照](../../../engine/tools/post-processing.test.mjs)

### Shader 与材质 2.0：SRP Batcher 2.0、全反射绑定与严格默认回退

Shader 与材质 2.0 彻底移除 1.0 固定 816 字节材质缓冲、`layer_texels`、`FLXMAT01` 及遗留 Uniform 自定义着色器兼容层，所有几何 Pass（内置 `StandardLit`/`Unlit` 与用户单文件 `.wesl` 2.0 着色器）统一走四级拆频 Storage ABI（`effective_layout_groups_v2`）：

- **`@group(0)`（Pass / View / Global 组）**　Surface、Deferred 光照、独立 `SsrFeature`、自定义 `eval_post`、光源分块和局部灯雾散射共用 3472 B 的 `View` 布局。[烘焙光遮挡](../../../engine/runtime/render/baked_light_occlusion.rs)随视图上传，沿用现有 RenderGraph Pass 和绑定。Forward Full（`b8` 合并为单张 `screen_ssr`，材质上限 8 张）与 Forward Lite（0 引擎纹理，供 `Unlit`/`CustomForward` 使用，材质上限 14–16 张）由编译器按需选用；Deferred 光照采样纹理降至 15/16；Forward 和 Deferred 光照共用 22 号只读存储绑定。升级至 `FLXSHD02` v7 时按[着色器库 ABI](shader-and-material.md#内置-shader-目录四分区与-shaderdomain)重编。
- **`@group(1)`（全反射材质组与全局 `MaterialHeap`）**：所有 Surface 与 `eval_post` 着色器共享全局唯一持久化 `MaterialHeap`（`@binding(0) array<vec4<u32>>`，16 B 分段空闲链表，编译器自动生成 `falx_load_material(draw_ids.y)`），并按活跃贴图与自定义采样器共享 `@group(1)` 绑定组；支持 `Texture2D` 与 `Texture2DArray`。
- **`@group(2)`（Object 组）与 Slot 1 / Slot 2 连续实例合批**：按 `view_key` 持久化的 **192 字节** `PersistentObjectStorage`（3×64 B cache line，含 3×4 仿射矩阵、位域压缩 `normal_meta` 与由可选持久化组件 `RenderCustomData` 驱动的 32 B `custom_data`）配合 Slot 1 `draw_ids: vec2<u32>`（`(object_index, material_qword_offset)`）与蒙皮 Slot 2 `prev_position`，在执行期合并相邻同状态绘制为单次 `draw_indexed(..., first..first+count)`。
- **自动作用域、严格回退、多层继承与 RAII 动态材质**：编译器自动推算每个 Pass 实际引用的最小 Keyword 集合，仅当 IR 静态证明 `!has_wpo && !has_alpha_clip && !has_pdo && !is_transparent` 时回退引擎共享默认 `ShadowDepth`/`PreDepth`/`Velocity` 管线；激活 WPO/AlphaClip/PDO 的变体自动运行各自合成的几何 Pass。材质支持任意深度 `parent` 稀疏继承、3+ 层 `lock_static_switches`、RAII 强校验 `DynamicMaterial`/`MaterialInstanceHandle`、`eval_post` 自定义后处理、`falx::globals` 命名全局参数及全反射编辑器工作台。完整规范见 [Shader 与材质 2.0](shader-and-material.md)。

## 浏览器编辑器工作台与四端宿主

[视口导航](../../../engine/editor/ui/src/core/navigation.ts)按标签页和漫游状态分配输入。在场景视口内按住右键时，视口捕获当前指针，松开右键即结束漫游。只有工具栏的「锁定漫游」按钮会请求 Pointer Lock。场景漫游期间 WASD 和 Q/E 控制相机，退出漫游后 Q/W/E/R 切换编辑工具。

[标准视图](../../../engine/editor/web/projection.rs)记录切换前的透视机位和临时正交高度。切换视图、缩放或聚焦均不修改场景相机。正交模式保留局部雾开关，临时跳过景深、TAA、SSR、运动模糊、浮尘和室外雾，回到透视视图后沿用工程设置。

[拾取、轮廓绘制](../../../engine/editor/viewport.rs)和[视口辅助绘制](../../../engine/editor/ui/src/core/sceneTools.ts)共用无抖动的视图投影矩阵和运行时世界变换。拾取先用包围盒排除候选，再求最近的可见网格三角形交点。轮廓显示选中网格的投影，复杂度超出预算时退回包围盒。变换手柄和属性面板拖动都先预览，松手后才写入场景并记录一次撤销。

`cargo run --release --locked`、`cargo run --release --locked -- editor --project <dir>` 和 `restart_editor.ps1` 共用[静态编辑器入口](../../../engine/tools/cli/cli.rs)。CLI 默认选择当前工程或 `examples/small-scene`。`falx-cli serve --project <dir>` 直接复用已有构建。两者默认监听 `0.0.0.0:8810`，支持 `--host`、`--port` 和 `--read-only`。同一个 Rust 服务提供静态工作台、`/api/*`、Profiler WebSocket、`/.falx/cache/<platform>/<uid>.fcook` 和缩略图。工程写操作保留同源校验，资产源目录对浏览器保持关闭。

日常启动和 `cargo run --release --locked -- build` 都调用[编辑器构建流程](../../../engine/tools/cli/web_build.rs)。Vite 仅执行生产构建，将 `build/editor-ui/` 中的前端与 Wasm、宿主脚本和 Shader 库一起发布到 `dist/editor/`，最后生成 Brotli 和 gzip 文件。前端源码修改后重启服务并刷新页面。

- **纯 Web 单工程编辑器**：基于 Vite + React 19 + TypeScript + Zustand 的深炭灰可扩展工作台（`engine/editor/ui/`），已彻底移除浏览器本地目录（`showDirectoryPicker`）、本地另存、ZIP 打开、HTTP 目录打开、新建空白工程与浏览器端 Wasm 压缩 Worker；工程读写、资产导入/移动/删除、Shader 编译、模型检查器、源码 ZIP 下载与四端导出由同源后端提供，使用 `/api/*`，状态栏实时展示异步资产流式加载进度与只读态，贴图检查器明确区分「平台默认」与「显式覆写」并支持覆写后触发后端重压热更或一键恢复平台默认。底部工作台内置 **RenderGraph 可视化调试面板**（`panels/renderGraph/`，经 Wasm 线性内存直读 `FLXRG001` 快照）与 **Profiler 实时性能分析面板**（`panels/profiler/`，通过专用 Web Worker 解析 `FLXPF001` 流，支持本地内存直通、远端单连接与 `falx-web-server` 多实例中转、浏览器本机流式录制与 `File.slice()` 按需回放），场景视口右下角常驻独立性能 HUD（`panels/ViewportHud.tsx`）；默认导出包由 Cargo Feature `profiler` 在编译期彻底剔除采集与远端中转。前端仍保留 `?mock=1` `MockEngineBridge` 以便零 Wasm 毫秒级 UI 调试。 [单工程后端服务](../../../engine/tools/cli/project_server.rs) · [编辑服务](../../../engine/editor/service/editor_service.rs) · [编辑器 UI 入口](../../../engine/editor/ui/src/App.tsx) · [RenderGraph 面板](../../../engine/editor/ui/src/panels/renderGraph/RenderGraphPanel.tsx) · [实时 Profiler 与 HUD](profiler.md)
- **贴图编辑器**优先读取场景 `AssetStore` 中的 Web 贴图；当场景 Web 贴图上传 WebGPU 后已释放 CPU 像素时，按需拉取单张 `.fcook` 并暂存于有界工作缓冲 `TEXTURE_VARIANTS`（切换工程/重新扫描/保存 `.meta` 时清空），使切换 Mip、通道或缩放均在浏览器内完成而无需重复下载。尚未加载时，预览和场景按平台与 UID 共用一次 `/.falx/cache/<platform>/<uid>.fcook` 请求；PC 和 Android 的预览同样使用该独立工作缓冲，不替换场景贴图。保存贴图 `.meta` 后，客户端清除该 UID 的旧预览并与场景共用更新后的 Web 资源。资源浏览器通过共享单实例 `IntersectionObserver` 仅为可见卡片按需获取缩略图。 [请求队列](../../../engine/editor/ui/src/core/projectStorage.ts) · [Wasm 预览](../../../engine/editor/web/editor_web.rs) · [贴图视图](../../../engine/editor/ui/src/panels/TextureEditorView.tsx)
- **Web 完整包与独立发布服务**：发布包内含可独立启动的 `falx-web-server`（`PakSliceVfs`）与浏览器 WebGPU 播放器。播放器读取 `boot.json`（含 `window` 配置）后，经 `CacheDirectoryMount<HttpFileSystem>` + `AsyncAssetStreamer` 按 `AssetUid` 异步拉取 `/.falx/cache/web/<uid>.fcook` 及内嵌于 `game.fpak` 的发布着色器库（服务端直接从 `*.fpak` v3 切片返回），支持 `viewport-fit=cover` 与 CSS `safe-area-inset-*` 安全区同步、Fullscreen API 与 `F11`/`Alt+Enter`、Pointer Lock 相对位移、`compositionend` 中文 IME、归一化滚轮与页面标题/可见性同步。Web 与 Windows 编辑器 PIE 统一采用微任务异步输入批送（消除同步 XHR 阻塞）并严格隔离外框窗口命令。 [独立 Web 发布服务](../../../engine/launchers/web-server/web_server.rs) · [浏览器运行时](../../../engine/runtime/application/browser.rs) · [Web 宿主输入桥接](../../../engine/launchers/web/host/engine.js)
- **Windows DX12 / PC Vulkan 完整包**：Win32 窗口（Per-Monitor V2 DPI、`WindowConfig` 驱动窗口/无边框全屏切换与位置恢复、`WM_GETMINMAXINFO`/`WM_DPICHANGED`/`WM_MOUSELEAVE`/`WM_MOUSEHWHEEL`/UTF-16 代理对 `WM_CHAR`、RawInput + `ClipCursor` 光标锁定、`F11`/`Alt+Enter` 抑制与安全退出）+ Game/Render/RHI 三线程（`timeBeginPeriod(1)` + `MsgWaitForMultipleObjects` + 截止时间混合帧控与失焦/最小化降频、运行时 `PresentMode` Swapchain 重配）及独立后台 `AssetIO` 流式线程；内嵌离线 SM6 DXIL / SPIR-V `shaders.fshader`，读取 `boot.json` 后经 `EntryWorld` 将 `GameplayFactory` 传递至 Game 线程并激活渲染（含单通道 2D UI 叠加），后台从同目录多 `.fpak` v3 异步流式解码其余资产，支持 `--verify-gpu` 与 `--verify-offscreen` 硬件回归验证。 [原生启动器](../../../engine/launchers/native/native_launcher.rs) · [Gameplay 与 ECS-UI](gameplay-and-ui.md)
- **Android ARM64 Vulkan 完整包**：`NativeActivity`（`FalxTheme` 全屏与 API 28+ `shortEdges` 刘海延伸主题、由 `content_rect` 推导逻辑安全区、非阻塞 `poll_events` 截止时间帧控、完整修饰键/导航键/F1–F12 映射且不吞掉音量等未处理系统键、运行时 `PresentMode`/`RequestExit` 消费）+ Game/Render 与后台 `AssetIO` 线程，从 APK `assets/boot.json` 与非压缩 16 KiB 对齐 `.fpak` v3 异步流式加载 ASTC、UI 与脚本资源，在 Play 模式下转发多指触控/按键并使用内嵌离线 SPIR-V `shaders.fshader` 渲染 3D 与 2D UI。 [Android 启动器](../../../engine/launchers/android/android_launcher.rs)
