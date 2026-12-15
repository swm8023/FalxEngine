> 摘要：本页说明 FalxEngine 的资源标识与单文件无损压缩存储格式、三类运行模式的异步流式加载链路、面向 10 秒内收敛的核心优化点，以及 Web、Windows（DX12 / PC Vulkan）与 Android 多平台格式与运行时处理。

# 资源加载流程、优化与多平台处理

FalxEngine 的资源加载体系围绕三个核心目标设计：跨平台共用同一套运行时解码与异步流式机制；Web 端在零前端缓存且零原图暴露的前提下，实现大型场景 10 秒内完整收敛；不同图形后端按各自硬件能力获取最优纹理与 Shader 产物。下文说明均基于当前代码库（`COOKER_VERSION = 6`、`.fpak` v3）。

## Windows 编辑器的 PC 资源

[Windows 编辑器](native-editor.md)在本机用工程服务器提供的注册表和轻量文本创建场景。PC 资产从 `/.falx/cache/pc/<uid>.fcook` 按需取得。[客户端缓存](../../../engine/launchers/editor-win/project.rs)按服务器、工程标识、Cook 版本与 UID 隔离。条件请求使用缓存字节的 SHA-256，响应为 304 时复用本地文件。下载成功后校验响应摘要，再通过临时文件替换缓存。

[构建服务](../../../engine/tools/cli/native_project.rs)签署工程标识、目标后端、协议版本及 Shader 库摘要。客户端核对已信任的 Ed25519 公钥、目标与产物格式后才安装原生程序。HTTP 本身不提供服务器身份或传输保护。

## 核心不变量与边界

目录式工程已移除旧单文件 `project.falx` 与 `.falx/manifest.json`，所有加载路径共同遵守四条硬约束：

1. **双标识与 UID 引用**：每个资产同时拥有稳定的 128-bit `AssetUid` 和可读的 `Package Path`。场景、材质、模型槽位等所有跨资产引用一律写入 `AssetUid`；移动或重命名源资产（同步移动伴生 `.meta`）时仅更新 `Package Path`，不产生断链。
2. **运行时只消费 Cooked 资产**：Web 编辑器与 Web 播放器在任何情况下都不通过 HTTP 读取原始 `.png`、`.jpg`、`.hdr`、`.glb`、`.gltf` 或未拆包的 `.fpak`。`ProjectServer` 对 `/assets/*`、`/project.toml`、`/settings/*` 返回 `403`，对 `/.falx/manifest.json` 等非缓存 `/.falx/*` 返回 `404`；独立 Web 发布端 `falx-web-server`（`PakSliceVfs`）对 `*.fpak`、`/paks.json`、`*.exe` 及非白名单 `/.falx/*` 统一返回 `403`。
3. **严格零前端资产缓存**：Web 编辑器与 Web 播放器的全部 `/.falx/cache/<platform>/<uid>.fcook` 与 `/api/*` 请求均在前端 `fetch` 中显式携带 `cache: "no-store"`，浏览器端不将资产写入 IndexedDB、Cache API、HTTP 缓存或 `localStorage`。响应侧方面，编辑器服务端（`ProjectServer` / `StaticServer`）同步强制返回 `Cache-Control: no-store`；独立 Web 发布端 `PakSliceVfs` 返回 `ETag` 与 `Cache-Control: public, max-age=31536000, immutable`，但客户端 `HttpFileSystem` 仍以 `cache: "no-store"` 拉取，不落入浏览器缓存。
4. **单文件无损压缩且零画质降级**：磁盘缓存与 `.fpak` v3 条目只保留单份无损 zstd 压缩文件，不生成重复 `.gz` 伴生文件。压缩优化不降低纹理分辨率、Mip 层数或像素格式精度，解压后的二进制载荷与原始 Cooked 载荷逐字节一致。

## 资产构建、封装格式与存储层

### 源资产与磁盘懒 Cook 缓存

工程目录下的资产分为两类：

- **原生 TOML 资产**（`.scene.toml`、`.material.toml`、`.shader.toml`、`.anim.toml`）：文件内直接嵌入 `uid`，不生成 `.meta`。Web 编辑器在引导期即可直接解析并在内存中使用。
- **外部原始资产**（`.png`、`.jpg`、`.hdr`、`.glb`、`.gltf`）：后端启动时流式扫描磁盘（不将整个工程读入内存），自动补齐伴生 `.meta` 文件并登记到 `.falx/registry.json`。

构建与服务端通过 [DiskCooker](../../../engine/tools/resource-build/cook.rs) 维护按平台隔离的磁盘缓存 `.falx/cache/<platform>/<uid>.fcook` 与校验索引 `.falx/cache/<platform>/index.json`（`<platform>` 为 `web`、`pc` 或 `android`）：

- 每条缓存索引记录 `kind`、`source_hash`、`rule_hash`（基于当前平台有效 `.meta` 规则计算）、`cooker_version`、`content_hash` 与 `byte_len`。
- 请求命中且文件长度与索引一致时直接复用；未命中或规则变化时，[ProjectServer](../../../engine/tools/cli/project_server.rs) 按 `(platform, uid)` 分组，通过 Singleflight 互斥对并发构建去重，待 Cook 完成后原子写入磁盘并刷新 `index.json`。

### GLB 与 glTF 模型

[导入器](../../../engine/tools/resource-build/import_gltf.rs) 支持浮点 UV 和归一化的 8 位、16 位无符号整数 UV。模型使用 glTF 材质槽中的索引关联底色、法线、金属度与粗糙度、环境遮蔽和自发光贴图。没有材质的槽位使用引擎默认材质。

[材质导入器](../../../engine/tools/resource-build/gltf_material.rs) 按 glTF 的贴图索引查找图像，再把图像转换为项目 UID。底色与自发光使用 sRGB。金属度取 B 通道，粗糙度取 G 通道，遮蔽取 R 通道。顶点色 `COLOR_0` 与底色因子、底色贴图逐分量相乘。18 个贴图槽各自保存坐标集（`TEXCOORD_0` 到 `TEXCOORD_3`）、缩放、旋转、偏移、寻址和过滤方式。`KHR_texture_transform.texCoord` 优先于贴图原有的坐标集。

[内置 Lit](../../../engine/assets/shaders/lit.wesl) 处理金属度与粗糙度、清漆、镜面反射、织物光泽、各向异性、虹彩、逆反射、自发光倍率、折射率、透射、体积衰减和色散。Unlit 模式只使用底色、顶点色和透明设置。五个核心贴图槽直接采样平台纹理。为适配 WebGPU 的采样纹理数量限制，[扩展贴图](../../../engine/runtime/render/material_maps.rs) 共享一个只读缓冲，每张图最长边为 512 像素，同一材质内重复引用的图像只存一份。透射读取屏幕内的不透明物体，虹彩采用三个代表波长近似计算。

模型检查器的“材质变体”把选择写到 `model.active_variant`，影响整个模型。[构建器](../../../engine/tools/resource-build/cook.rs) 优先应用单独指定的材质槽，其次查找所选变体的映射。未映射的图元沿用原始材质。内嵌材质只读，点击“提取”后，编辑器生成独立的 `.material.toml`，并在模型的 `.meta` 中用 `extracted_to` 记录新 UID。双击提取的材质即可在[材质面板](../../../engine/editor/ui/src/panels/PbrControls.tsx) 编辑。源模型和已有 UID 保持不变。

[资源浏览器](../../../engine/editor/ui/src/panels/ContentBrowserPanel.tsx) 默认折叠模型。点击缩略图右侧的箭头可展开网格、材质、贴图和动作。搜索和类型筛选也能找到折叠的子资产。主资源对应第一个网格。各网格的[缩略图](../../../engine/tools/cli/mesh_thumbnail.rs) 按需生成，缓存在 `.falx/thumbnails/<uid>.png`。

[模型元数据](../../../engine/tools/resource-build/meta.rs) 中的 `model.info` 记录蒙皮名称、关节列表、绑定网格、带权重的图元数量、是否提供逆绑定矩阵，以及动作名称、时长、轨道数和关键帧总数。模型检查器读取这些摘要，无需逐段构建动作缓存。旧版 `.meta` 缺少摘要时，[编辑器服务](../../../engine/tools/cli/project_server.rs) 在检查模型时解析源文件，重新导入后写入摘要。

[构建器](../../../engine/tools/resource-build/cook.rs) 按原有 UID 分别缓存网格和动作片段。构建版本 6 会重新生成旧版缓存。网格可携带场景根、节点层级、关节表、逆绑定矩阵和顶点权重。动作目录从访问器读取时长与关键帧数，打开模型时无需解码所有动作。选中片段后，[预览控制器](../../../engine/editor/ui/src/core/motion.ts) 请求该片段的构建产物。顺序播放和全部循环会按筛选结果预取下一段。切换模型或片段后，晚到的旧请求不能改变当前姿态。

在资源浏览器双击模型可查看完整角色。双击内嵌网格可单独查看该部件，双击动作会打开所属模型并播放。动作页的搜索框决定播放范围。停止会回到当前片段起点，恢复绑定姿态会解除动画驱动。骨骼页和视口可以相互定位关节，部件页可单独控制网格显隐。

Root Motion 默认关闭，预览会抵消运动根节点相对片段起点的水平位移，保留高度和旋转。开启后可观察轨迹并让相机跟随。无法确定运动根节点时保留原始姿态。绑定无效或蒙皮程序不可用时，检查器或视口会显示原因，模型仍可静态查看。

### `FLXZ0001` 单文件无损压缩与 `.fpak` v3 容器

缓存构建版本从 4 升到 5 后，旧缓存会在下次请求时自动重建。所有经 [cook.rs](../../../engine/tools/resource-build/cook.rs) 落盘或打入 `.fpak` v3 的 `.fcook` 文件遵循统一编码规则：

- 当原始 Cooked 载荷长度不小于 `128` 字节，且经 RFC 8878 zstd（level `3`）压缩后满足 `16 + compressed.len() < raw.len()` 时，写入 Falx 统一的 16 字节封装头及压缩帧：
  - 字节 `0..8`：魔数 `FLXZ0001`（与 `FLXSCN03`、`FLXMSH01`、`FLXTEX01`、`FLXIBL01`、`FLXMAT01`、`FLXANM01`、`FLXPACK1` 保持一致的 8 字节 `FLX*` 自描述前缀）。
  - 字节 `8..16`：`u64` 小端原始未压缩字节长度，供解码端一次性精准预分配输出缓冲。
  - 字节 `16..`：标准 RFC 8878 zstd 压缩帧。
- 极小或不可压缩载荷保持原始未压缩 `FLX*` 字节，不产生负压缩开销。
- 运行时 [CookedAsset::decode_auto](../../../engine/runtime/fileloader/cooked.rs) 通过 `decompress_fcook_if_zstd` 统一处理三种输入：`FLXZ0001` 封装帧、裸 RFC 8878 zstd 帧（魔数 `28 B5 2F FD`）与旧未压缩 `.fcook`；其中压缩载荷经纯 Rust `ruzstd` 透明还原，随后统一按 8 字节资产魔数分派解码。

离线发布通过 [build_paks_v3](../../../engine/tools/resource-build/pak.rs) 与 [PakV3Writer](../../../engine/runtime/fileloader/mount.rs) / `PakMount` 构建并挂载 `.fpak` v3 容器（魔数 `FLXPACK1`，版本 `3`，目标标识 `1=Web`、`2=DX12`、`3=Android`、`4=PC Vulkan`）。文件内保存 `Package Path -> AssetUid` 索引表与 `AssetUid -> (偏移, 长度, 类型, 依赖列表)` 资产表，每个条目的载荷与磁盘 `.fcook` 完全同构。多包分包规则由 `settings/render.toml` 的 `pak_groups` 与输出目录 `paks.json` 驱动，按挂载优先级支持后包覆盖前包。

## 端到端资源加载流程

FalxEngine 在 Web 编辑器、独立 Web 发布包与 Native/Android 客户端三种模式下共享同一套核心运行时（`AssetStore` + 间接句柄 `AssetHandle<T>` + `GpuResourceCache`）与异步流式语义。首帧仅需 `SceneAsset` 即可激活渲染：尚未到达的网格在 `RenderScene` 中自动跳过，尚未到达的贴图与材质平滑回退到默认占位资源；资产到达后按 `(AssetUid, version)` 原地热更新，无需标脏场景实体。

```mermaid
flowchart LR
    Src["源工程 assets/ + .meta"] --> Build["falx-build DiskCooker / PakV3Writer"]
    Build --> Cache[".falx/cache/{platform}/{uid}.fcook (FLXZ0001)"]
    Build --> Pak["*.fpak v3 + paks.json (内含 FLXZ0001 .fcook)"]

    subgraph WebEditor["模式 1：纯 Web 单工程编辑器"]
        ProjSrv["falx-cli ProjectServer (Keep-Alive + StaticFile 流式直出)"]
        EditorClient["ProjectClient + 4~6x zstd-worker.js"]
        Cache --> ProjSrv
        ProjSrv -- "GET /.falx/cache/web/{uid}.fcook (no-store)" --> EditorClient
    end

    subgraph WebRelease["模式 2：独立 Web 发布"]
        WebSrv["falx-web-server (PakSliceVfs)"]
        WebHost["file-system.js + 4~6x zstd-worker.js"]
        Pak --> WebSrv
        WebSrv -- "GET /.falx/cache/web/{uid}.fcook (切片, no-store)" --> WebHost
    end

    subgraph NativeAndroid["模式 3：Windows DX12/Vulkan & Android"]
        AssetIO["后台 AssetIO 线程 (MultiMountLoader + ruzstd)"]
        Pak --> AssetIO
    end

    subgraph Runtime["falx-runtime 统一核心"]
        Store["AssetStore (AssetHandle + version)"]
        GpuCache["GpuResourceCache (按 version 上传/软解回退)"]
        RHI["RHI -> WebGPU / DX12 / Vulkan"]
        Store --> GpuCache --> RHI
    end

    EditorClient -- "TextureAssetRef 零拷贝直传 / hot_swap_asset_owned" --> Runtime
    WebHost -- "AsyncAssetStreamer -> upsert_cooked_owned" --> Runtime
    AssetIO -- "sync_channel(32) -> Game 线程 upsert_cooked" --> Runtime
```

### 模式 1：纯 Web 单工程编辑器（`falx-cli editor` / `falx-cli serve`）

Web 编辑器由 [WasmEngineBridge](../../../engine/editor/ui/src/core/wasmBridge.ts) 与 [ProjectClient](../../../engine/editor/ui/src/core/projectStorage.ts) 驱动：开发态（`editor`）由 Vite 代理转发至 Rust 后端，生产态（`serve`）直接由内置 [StaticServer](../../../engine/runtime/platform/http_server.rs) 提供静态前端与后端 API。

```mermaid
sequenceDiagram
    participant UI as Browser Main Thread (ProjectClient)
    participant Pool as 4~6x zstd-worker.js
    participant Srv as ProjectServer (Keep-Alive)
    participant Wasm as falx-editor Wasm + WebGPU

    par 并行冷启动引导
        UI->>Wasm: createEngine (加载 editor-runtime_bg.wasm 与 WebGPU 设备)
        UI->>Srv: GET /shaders.fshader (no-store)
        UI->>Srv: GET /api/project/bootstrap (仅文本 TOML + Registry)
        UI->>Pool: prewarm() 预热加载 zstd-decoder_bg.wasm
    end

    UI->>Wasm: editor_load_shaders + editor_open_bootstrap
    Wasm-->>UI: 首帧激活主场景 + 返回初始待拉取 UID 列表

    loop 最大并发 24，按 Scene > Material > Ibl/Mesh > Texture 优先级
        UI->>Srv: GET /.falx/cache/web/{uid}.fcook (Keep-Alive, no-store)
        Srv-->>UI: FLXZ0001 zstd 字节流 (缓存命中走 StaticFile 流式直出)
        UI->>Pool: postMessage(ArrayBuffer 零拷贝移交)
        Pool-->>UI: 解压后 FLX* 字节流 (Transferable 移回)
        alt FLXTEX01 纹理
            UI->>Wasm: editor_apply_cooked_asset -> TextureAssetRef 零拷贝直传 WebGPU
            Wasm-->>UI: 仅在 AssetStore 递增版本号并释放 CPU 像素
        else Mesh / IBL / Animation 等
            UI->>Wasm: editor_apply_cooked_asset -> hot_swap_asset_owned + 增量依赖发现
            Wasm-->>UI: 返回新发现的下游 UID 列表
        end
    end
```

1. **零原图并行引导**：启动阶段并行初始化引擎、加载 `shaders.fshader`、拉取 `/api/project/bootstrap`（仅含 `AssetRegistry` 与 `.toml`/`.meta` 纯文本，不含二进制原图或模型），并预热后台 zstd Worker 池。
2. **首帧激活与优先级流式调度**：`editor_open_bootstrap` 在本地直接 Cook 内置资产与原生 `.material.toml`，立即激活主场景进入首帧渲染，同时输出外部资产 UID 队列。`ProjectClient` 按 `Scene(0) > Material(1) > Ibl/Mesh/AnimationClip(2) > Texture(3)` 排序，通过 HTTP/1.1 Keep-Alive 以最大 `24` 并发拉取 `.fcook`。
3. **后台并行解压与零拷贝入库**：`ProjectClient` 通过 Transferable `ArrayBuffer` 将收到的 `FLXZ0001` 缓冲零拷贝移交给 [zstd-pool.js](../../../engine/launchers/web/host/zstd-pool.js) 中的 `4~6` 个 [zstd-worker.js](../../../engine/launchers/web/host/zstd-worker.js) 并行解压。解压完成后，`FLXTEX01` 纹理经 `try_upload_input_texture_zero_copy` 直接解析借用切片并上传 WebGPU；非纹理资产经 `hot_swap_asset_owned` 写入 `AssetStore`，并由 `cook_new_deps_streaming` 仅对新到达资产的直接依赖做 O(1) 增量发现，持续向队列补充下游资产，直至 `assetsSettled === "true"`。
4. **贴图编辑器按需预览闭环**：由于场景 Web 贴图上传 GPU 后已释放 CPU 像素，双击某张贴图打开贴图编辑器时，[editor_texture_mip](../../../engine/editor/web/editor_web.rs) 依次查询 `AssetStore` 与有界工作缓冲 `TEXTURE_VARIANTS`（上限 `128 MiB`，始终保留最近打开的一张）。未命中时，`ProjectClient.inspectTexture` 以高优先级接入同一请求队列：若该贴图正在流式加载，则直接复用该请求并标记 `retainPreview`；否则单次拉取该 `.fcook` 并写入 `TEXTURE_VARIANTS`。随后切换 Mip 层级、RGBA 通道与缩放都在本地完成，不触发重复网络请求；保存 `.meta` 或重新扫描工程时，对应条目立即失效。

### 模式 2：独立 Web 发布模式（`falx-web-server` + `falx-web`）

`falx-cli export --platform web` 输出的独立部署包包含 `FalxWebServer.exe`（或 `falx-web-server`）、Web 播放器静态文件（含 `runtime_bg.wasm` 与共享的 `zstd-decoder_bg.wasm` / `zstd-worker.js` / `zstd-pool.js`）、`boot.json`、`shaders.fshader`、`paks.json` 与 `*.fpak` v3。运行时加载流程如下：

1. 服务端 [PakSliceVfs](../../../engine/launchers/web-server/web_server.rs) 启动时解析 `paks.json` 并挂载所有 `.fpak` v3，建立 `AssetUid -> (pak_path, offset, length, etag)` 内存索引，同时拒绝浏览器直接下载 `.fpak`（返回 `403`）。
2. 浏览器端 [engine.js](../../../engine/launchers/web/host/engine.js) 预热 `zstd-pool.js` 并拉取 `boot.json` 与 `shaders.fshader`，随后由 [browser.rs](../../../engine/runtime/application/browser.rs) 启动 `CacheDirectoryMount<HttpFileSystem>` 与 `AsyncAssetStreamer`（`max_in_flight: 10`）。
3. 服务端收到 `GET /.falx/cache/web/<uid>.fcook` 请求后，按精确偏移与长度从对应 `.fpak` 切片读取并返回，响应携带 `ETag` 与 `Cache-Control: public, max-age=31536000, immutable`。浏览器端 [file-system.js](../../../engine/launchers/web/host/file-system.js) 的 `op === 3`（全文件读取）在请求侧统一携带 `cache: "no-store"`（不写入浏览器缓存），收到字节后若识别到 `FLXZ0001` 或裸 zstd 帧，则自动经同一 `zstd-pool.js` 在后台 Worker 解压后交回 Wasm。
4. 资产进入 `BrowserState::pump_stream` 后经 `upsert_cooked_owned` 入库；纹理与 IBL 立即经 `preupload_texture` / `preupload_ibl` 上传 WebGPU 并释放 CPU 像素，使独立 Web 发布端与 Web 编辑器共用相同的 HTTP 加载协议，并获得一致的低内存特征与渐进渲染体验。

### 模式 3：Native（Windows DX12 / PC Vulkan）与 Android 发布模式

原生与移动端启动器不走 HTTP，而是直接通过 [MultiMountLoader](../../../engine/runtime/fileloader/mount.rs) 与 [AsyncAssetStreamer](../../../engine/runtime/fileloader/streamer.rs) 从本地 `.fpak` v3 异步加载：

- **Windows DX12 / PC Vulkan（[native_launcher.rs](../../../engine/launchers/native/native_launcher.rs)）**：启动时通过 `LocalFileSystem` 按 `paks.json` 挂载所有 `.fpak` v3（若该文件缺失，则按文件名排序扫描同目录 `*.fpak`），并校验目标标识（`DX12 = 2`、`PC Vulkan = 4`）。仅同步解码入口 `SceneAsset` 后即创建窗口并开始渲染；其余资产由后台 `AssetIO` 线程驱动 `AsyncAssetStreamer`（`LoadAllAsyncPolicy`，默认 `max_in_flight: 6`）读取，经 `CookedAsset::decode_auto`（内含 `ruzstd`）解压解码后，通过容量 `32` 的有界 `sync_channel` 发送至 Game 线程，由 Game 线程逐帧通过非阻塞 `try_recv()` 合入 `Application::assets`。
- **Android ARM64 Vulkan（[android_launcher.rs](../../../engine/launchers/android/android_launcher.rs)）**：通过 `NDK AssetManager` 读取 APK `assets/` 内的 `paks.json` 与非压缩 `*.fpak` v3（目标标识 `Android = 3`），装入 `MemoryFileSystem` + `PakMount` 后，沿用与 Windows 原生完全相同的异步流式模型：同步激活入口场景，由后台 `Falx AssetIO` 线程加载并经容量 `32` 的有界通道投递至 `Falx Game` 线程。

## 核心性能优化点与实测数据

优化前，在本地开发态 `editor`（Vite 模式）下通过抓包与 Chrome CDP CPU Profile 分析 `examples/college-office`（682 个注册资产、469 个场景实际引用 `.fcook`，原始总计 `1,674.98 MiB`，含 9 张 4K `rgba8_unorm` 光照图共 `576 MiB`），定位到三大瓶颈：React 全树高频重绘（开发态下占 ~24s / 70%，含开发版 JSX 校验开销）；1.67 GiB 未压缩传输在 1 Gbps LAN 上天然需要 ~17.5s，且造成 1.96 GiB Wasm 内存驻留；单次短连接 HTTP 与 O(N²) 依赖重扫。

针对上述根因实施了六项协同优化：

### 1. 单文件无损 zstd 压缩与 `FLXZ0001` 容器封装

- **收益**：`college-office` 场景 469 个 `.fcook` 传输总量由 `1,674.98 MiB` 压缩至 `715.93 MiB`（压缩率 `42.7%`），磁盘 674 个缓存文件由约 `1,680 MiB` 缩至 `717.52 MiB` 且无 `.gz` 冗余。
- **为什么加 16 字节 `FLXZ0001` 封装头而非裸写 `28 B5 2F FD`**：
  1. 与引擎所有 `FLX*` 二进制格式统一，并在头部 `8..16` 字节直接携带 `u64 LE` 原始长度，解压端无需猜测容量或反复扩容拷贝。
  2. 实测发现，当 Windows 终端安全 / WFP 网络流过滤驱动检测到 HTTP 响应体以通用裸 zstd 魔数（`28 B5 2F FD`）开头时，会整包缓冲并尝试解压查杀，导致单张 `1.26 MiB` 纹理在裸 zstd 魔数下响应耗时高达 `756.4 ms`，改加 `FLXZ0001` 封装头后降至 `13.1 ms`（快约 58×）；单张 `27.32 MiB` 4K 光照图本机吞吐也从 `33.9 MiB/s` 恢复至 **`439.6 MiB/s`**（约 13× 恢复）。

### 2. 独立超轻量 `falx-zstd-decoder` Wasm 与 Web Worker 并行解压池

- **设计**：新增仅依赖 `ruzstd` 与 `wasm-bindgen` 的 [falx-zstd-decoder](../../../engine/tools/zstd-decoder/Cargo.toml) crate，在 release 配置下将 `ruzstd` 与 `falx-zstd-decoder` 设为 `opt-level = 3`，编译出的 `zstd-decoder_bg.wasm` 仅 **165 KiB**。
- **并行与零拷贝**：[zstd-pool.js](../../../engine/launchers/web/host/zstd-pool.js) 按 `clamp(floor(hardwareConcurrency / 2), 4, 6)` 启动 4~6 个 [zstd-worker.js](../../../engine/launchers/web/host/zstd-worker.js)，通过 Transferable `ArrayBuffer` 零拷贝移交压缩与解压缓冲，完全不阻塞主线程，并在 `Worker` 不可用时安全降级。
- **实测解压能力**：在 Node/V8 下单线程 Wasm `ruzstd` 解压全套 674 个文件（`717.5 MiB -> 1,679.2 MiB`）耗时 `6.89s`（输出吞吐 `243.6 MiB/s`）；按 6 Worker 理想并行折算，纯计算时间约 `1.15s`。

### 3. 服务端 HTTP/1.1 Keep-Alive 与磁盘缓存分块流式直出

- [StaticServer](../../../engine/runtime/platform/http_server.rs) 由原先的固定 8 线程 + `Connection: close` 升级为 **64 并发受限动态线程池 + HTTP/1.1 Keep-Alive**（单连接最多 512 请求、5s 空闲超时、250ms 轮询以保证 `Shutdown::stop()` 快速退出）：内存响应路径（`RouteResult::Handled`）将响应头与首块载荷合并为单次写出；文件响应路径（`RouteResult::StaticFile`）按上限 `256 KiB` 缓冲分块流式写出。
- [ProjectServer](../../../engine/tools/cli/project_server.rs) 在缓存索引命中且请求未携带 `If-None-Match` 时，直接经 `RouteResult::StaticFile` 流式直出，避免每次请求分配 27 MiB 级整文件临时 `Vec<u8>`。在启用 HTTP/1.1 Keep-Alive 与 `FLXZ0001` 后（尚未引入 `StaticFile` 路径前），本机 6 并发拉取全盘 674 个 `.fcook`（`717.5 MiB`）已实测仅需 **`1.69s`**（**`425.6 MiB/s`**）。

### 4. 零拷贝 `TextureAssetRef` 到达即上传 GPU 与 CPU 像素释放

- 此前每张纹理需经历 `engine_input` 零填充分配 → JS 写入 Wasm 内存 → `TextureAsset::decode` 二次 `.to_vec()` 拷贝 → 长期驻留 `AssetStore` 等待下一帧 `rAF` 上传且永不释放，造成主线程多拷贝 `1,617 MiB` 且 Wasm 线性内存膨胀至 `1,965.5 MiB`。
- 优化后：
  1. [TextureAssetRef](../../../engine/runtime/fileloader/cooked.rs) 直接借用输入切片校验并解析 Mip 布局，零 `.to_vec()` 分配。
  2. `try_upload_input_texture_zero_copy`（[browser.rs](../../../engine/runtime/application/browser.rs)）在纹理到达 `editor_apply_cooked_asset` 时立即直传 WebGPU，[AssetStore](../../../engine/runtime/scene/assets.rs) 仅递增并保留版本号供 [GpuResourceCache](../../../engine/runtime/render/cache.rs) 命中，上传后释放完整 CPU 载荷。为支持后续绑定扩展贴图，GPU 资源缓存对每张适用的二维纹理保留一层最长边不超过 512 像素的 Mip。非直传路径（如 IBL 与 Web 播放器）也启用 `release_cpu_textures_after_upload`。
  3. `BrowserState::input` 对 `<= 8 MiB` 输入复用同一切片高水位缓冲，避免重复 `dlmalloc` 与零填充；遇到超大 4K 光照图时，在上传后立即归还内存。
- **收益**：主线程 Wasm 线性内存峰值由 `1,965.5 MiB` 降至 **`151.2 ~ 166.3 MiB`**（下降 92%）。

### 5. 隔离 React 流式进度状态与 O(1) 增量依赖发现

- **React 渲染隔离**：新建 [streamProgressStore.ts](../../../engine/editor/ui/src/core/streamProgressStore.ts)，将高频变动的 `streamProgress` 从 [editorStore.ts](../../../engine/editor/ui/src/core/editorStore.ts) 迁出，并在 `ProjectClient.emitProgress()` 内做 `100ms` 节流（`settled` 与状态翻转瞬间直刷，`canvas.dataset` 保持同步更新）。状态栏进度标签（[WorkbenchShell.tsx](../../../engine/editor/ui/src/shell/WorkbenchShell.tsx)）与视口角标（[ViewportStage.tsx](../../../engine/editor/ui/src/panels/ViewportStage.tsx)）拆分为独立叶子订阅组件，主要工作台面板收窄 `useShallow` 订阅；同时，[ContentBrowserPanel.tsx](../../../engine/editor/ui/src/panels/ContentBrowserPanel.tsx) 全部资源卡片改为共用单实例 `IntersectionObserver`。上述改动消除了流式加载期间的全树重绘（优化前开发态下约占 24s）以及按资产卡片逐一创建观察器（`college-office` 共 682 个注册资产）的开销。
- **O(1) 增量依赖发现**：[asset_ops.rs](../../../engine/editor/asset_ops.rs) 新增 `cook_new_deps_streaming`，在 `editor_apply_cooked_asset` 回调时仅扫描当前新资产返回的直接依赖，不再重复遍历全量 `loaded_keys`。

### 6. 启动阶段并行化与流式期间视口重绘节流

- [WasmEngineBridge.init](../../../engine/editor/ui/src/core/wasmBridge.ts) 在 `t = 0` 并行执行 `createEngine`、`shaders.fshader` 拉取、`/api/project/bootstrap` 拉取与 `preloadZstdWorkerPool()`，使 4~6 个后台 Worker 在 WebGPU 设备初始化期间即完成 Wasm 编译预热。
- [engine.js](../../../engine/launchers/web/host/engine.js) 在编辑器流式加载期间（`psoWarm === "true" && assetsSettled === "false"`）将 `engine_tick` 重绘节奏控制在约 `25 FPS`（`40ms` 间隔），在保持渐进渲染流畅的同时，释放主线程与 GPU 命令队列给纹理上传；全部资产收敛后立即恢复全速 `requestAnimationFrame`。

### `examples/college-office` 实测汇总

测试条件：Windows 本机，Edge 无头 WebGPU，服务端磁盘热缓存态（优化后使用 release `falx-cli`），全请求与响应禁用缓存（`no-store`）且零浏览器缓存，682 注册资产 / 469 场景实际引用 `.fcook`。

| 场景 | 首帧 `psoWarm` | 完整收敛 `settled` | `.fcook` 传输量 | Wasm 内存峰值 | 前端缓存 / 原图请求 |
| --- | --- | --- | --- | --- | --- |
| 优化前基准（本地开发态 `editor`，Vite 模式） | `1.15 ~ 1.94s` | `40.0 ~ 42.2s` | `1,674.98 MiB` | `1,965.5 MiB` | `0 / 0` |
| **优化后：本地开发态 `editor`（Vite HMR）** | **`2.26s`** | **`6.44s`** | **`715.93 MiB`** | **`153.3 MiB`** | **`0 / 0`** |
| **优化后：本地 `serve`（纯净测量）** | **`0.82s`**（冷首开 `1.67s`） | **`4.69s`**（冷首开 `6.27s`） | **`715.93 MiB`** | **`151.2 MiB`** | **`0 / 0`** |
| **优化后：模拟 1 Gbps LAN（`100 MiB/s`, `1ms`）** | **`0.99s`** | **`9.22s`** | **`715.93 MiB`** | **`166.3 MiB`** | **`0 / 0`** |

## 多平台处理策略

### 1. 按平台分离的纹理格式规则与硬件回退

编辑器与 [DiskCooker](../../../engine/tools/resource-build/cook.rs) 共用 [texture-defaults.json](../../../engine/tools/resource-build/texture-defaults.json) 预设。`.meta` 只持久化资产语义类别 `texture_type`，默认省略 `[texture.platforms.<p>]` 表，绝不把默认格式回写进 `.meta`；仅当需要为单一平台强制指定格式（如显式覆写 `rgba8_unorm`）时，才写入对应平台表，且仅使该平台的磁盘缓存失效。配置文件按线性变体记录基础格式，[TextureMeta::default_format](../../../engine/tools/resource-build/meta.rs) 会结合有效 `color_space` 自动对齐为下表所示的最终 Linear 或 sRGB 像素格式。

| 贴图类型（`texture_type`） | 色彩空间 | 默认 Mips | 默认最大尺寸 | PC（DX12 / Vulkan）默认 | Web（WebGPU）默认 | Android（Vulkan）默认 |
| --- | --- | --- | --- | --- | --- | --- |
| `color`（颜色 / 反照率） | sRGB | 开 | `2048` | `bc7_rgba_unorm_srgb` | `bc3_rgba_unorm_srgb` | `astc4x4_unorm_srgb` |
| `normal`（法线） | Linear | 开 | `2048` | `bc5_rg_unorm` | `bc5_rg_unorm` | `astc4x4_unorm` |
| `masks`（金属度/粗糙度/遮蔽） | Linear | 开 | `2048` | `bc7_rgba_unorm` | `bc3_rgba_unorm` | `astc4x4_unorm` |
| `grayscale` / `height`（灰度/高度） | Linear | 开 | `2048` | `bc4_r_unorm` | `bc4_r_unorm` | `astc4x4_unorm` |
| `lightmap`（烘焙光照图） | Linear | 关 | `4096` | `rgba8_unorm` | `rgba8_unorm` | `astc4x4_unorm` |
| `ui`（界面贴图） | sRGB | 关 | `2048` | `rgba8_unorm_srgb` | `rgba8_unorm_srgb` | `rgba8_unorm_srgb` |
| 高度转细节（`packed_detail`） | Linear | 依配置 | 依配置 | `rgba8_unorm` | `rgba8_unorm` | `astc4x4_unorm` |

为保证跨 GPU 架构兼容，管线额外处理两项边界条件：

- **块尺寸对齐**：BC 压缩要求基底尺寸为 `4×4` 倍数，ASTC 4x4 / 6x6 要求为 `4×4` / `6×6` 倍数，Cook 阶段自动将非整倍原图对齐到块尺寸倍数；未压缩 `rgba8` 保留原始尺寸。
- **运行时压缩格式软解回退**：[GpuResourceCache](../../../engine/runtime/render/cache.rs) 上传前检查当前设备能力（`compressed_bc` / `compressed_astc` 与有效块对齐尺寸）。若目标硬件不支持该压缩格式（例如在仅支持 BC 的桌面浏览器中预览 Android ASTC 贴图，或在不支持 BC 的设备上打开 Web 场景），则自动通过纯 Rust 软解器透明解码为 `RGBA8` 上传，确保始终可用。

### 2. 四端运行时、容器、Shader 与解压策略对照

| 维度 | Web 编辑器（`editor` / `serve`） | 独立 Web 发布（`falx-web-server`） | Windows 原生（DX12 / PC Vulkan） | Android（ARM64 Vulkan APK） |
| --- | --- | --- | --- | --- |
| **Cook 平台** | `web`（支持按需预览 `pc`/`android`） | `web` | `pc` | `android` |
| **资产来源** | 磁盘 `.falx/cache/<p>/<uid>.fcook`（懒 Cook） | 后端 `PakSliceVfs` 切片读取 `*.fpak` v3 | 同目录 `*.fpak` v3（`LocalFileSystem`） | APK `assets/*.fpak` v3（非压缩，`AssetManager`） |
| **`.fpak` 目标 ID** | 不适用（导出时打包） | `1`（`WEB_PACKAGE_TARGET`） | `2`（DX12）/ `4`（PC Vulkan） | `3`（`ANDROID_PACKAGE_TARGET`） |
| **Shader 产物** | 预编 WGSL `shaders.fshader`（自定义 Shader 经 `/api/shaders/compile` 热编） | 离线 WGSL `shaders.fshader` | 内嵌离线 SM6 DXIL / SPIR-V | 内嵌离线 SPIR-V |
| **zstd 解压方式** | 4~6× `zstd-worker.js` 并行解压（`falx-zstd-decoder`） | 共用同一 `zstd-pool.js` 后台 Worker 池 | 后台 `AssetIO` 线程纯 Rust `ruzstd` | 后台 `Falx AssetIO` 线程纯 Rust `ruzstd` |
| **并发与投递** | `ProjectClient` 最大 24 并发 + Keep-Alive | `AsyncAssetStreamer`（`max_in_flight: 10`） | `AsyncAssetStreamer`（`max_in_flight: 6`）+ `sync_channel(32)` | `AsyncAssetStreamer`（`max_in_flight: 6`）+ `sync_channel(32)` |
| **纹理上传与内存** | `TextureAssetRef` 零拷贝直传 WebGPU，释放 CPU 像素 | 上传后释放 CPU 像素（`release_cpu_textures_after_upload`） | 按帧由 `GpuResourceCache` 按需上传 | 按帧由 `GpuResourceCache` 按需上传（采样器各向异性上限 4x） |

### 3. 局域网与浏览器兼容性处理

- **不依赖 HTTP `Content-Encoding: zstd`**：Chromium / Edge 在明文 `http://` 局域网下不会发送 `Accept-Encoding: zstd` 请求头。采用统一的 `FLXZ0001` 单文件存储，配合客户端 Web Worker 中的 `ruzstd` 解压后，本机 `127.0.0.1`、明文局域网 `http://<LAN-IP>:8810` 与 `https://` 具备完全一致的压缩率、并发解压速度与协议行为。
- **局域网同源与 WebGPU 上下文**：服务端通过 `Host` / `Origin` 同源校验允许跨机器局域网访问，同时不放宽跨站写权限；非 `localhost` 的明文 `http://` 来源受浏览器安全上下文限制，会隐藏 `navigator.gpu`，因此局域网访问需配合 HTTPS，或在 Chromium/Edge 中将目标源加入 `#unsafely-treat-insecure-origin-as-secure` 白名单。

## 相关文档与代码索引

- 总体架构：[公共架构与数据流](architecture.md)
- 规格与实施记录：[VFS/Cook/异步流式架构](../../scope/2026-12-14-vfs-cook-async-streaming.md) · [10 秒内 zstd 流式加载优化规格](../../scope/2026-12-14-zstd-streaming-under-10s.md)
- 核心实现：[cooked.rs](../../../engine/runtime/fileloader/cooked.rs) · [mount.rs](../../../engine/runtime/fileloader/mount.rs) · [streamer.rs](../../../engine/runtime/fileloader/streamer.rs) · [cook.rs](../../../engine/tools/resource-build/cook.rs) · [project_server.rs](../../../engine/tools/cli/project_server.rs) · [web_server.rs](../../../engine/launchers/web-server/web_server.rs) · [zstd-pool.js](../../../engine/launchers/web/host/zstd-pool.js) · [projectStorage.ts](../../../engine/editor/ui/src/core/projectStorage.ts)
