> 由 scope skill 于 2026-12-14 生成
> 状态：已批准 2026-12-14
> 读者：实施 Agent 与审阅者

# VFS 路由、Cook 磁盘缓存与三端统一异步加载改造

## 目标

- **受影响对象**：`falx-runtime` 的虚拟文件系统、资产加载与渲染缺省回退层，`falx-build` 的目录扫描、`.meta` 规则与 Cook 缓存系统，`falx-editor` 的 Rust/Wasm 编辑内核与 React 工作台 UI，`falx-cli` 的编辑器/预览/构建/导出后端，以及 Web/Native/Android 发布启动器与新增的独立 Web 发布服务端。
- **当前问题**：
  1. Web 编辑器依赖 `.falx/manifest.json` 枚举静态目录并全量拉取原始 PNG/JPG/HDR/GLB 文件到浏览器 WASM 内存，在浏览器 Worker 中现场解码生成 Mipmap，全程绕过 `.falx/cache/` 且在全部贴图上传完成前阻塞首帧；大型工程（如超过 1 GiB 原图的 `examples/college-office`）还会触及 CLI `MAX_PROJECT_BYTES = 256 MiB` 整工程入内存上限。
  2. 编辑器同时维护本地目录直读、ZIP 读入、静态 HTTP 清单多套状态路径，且本地后端绑定 `127.0.0.1`，无法从任意可达机器直接打开项目 Web 编辑器；自动生成的 `.meta` 将默认平台格式硬写入文件，而缺失 Web 规则时回退未压缩 `rgba8`。
  3. Web 发布与 Native 发布启动阶段均阻塞等待 `load_with_deps()` 全部解码完毕才渲染首帧，且 Web 编辑器、Web 发布与 Native 发布三端的资产路由、Cook 缓存与加载链路彼此割裂。
- **预期结果**：建立基于 `VfsRouter`、`DiskCooker`（`.falx/cache/<platform>/<uid>.fcook`）与 `AsyncAssetStreamer` 的统一资产架构：彻底移除 `.falx/manifest.json` 与前端原图读取；编辑器以单项目 Server 模式支持任意可达机器浏览器访问与全托管编辑闭环；Web 发布通过自带独立轻量 Server 将打包 `.fpak` 透明路由为与编辑器一致的 `/.falx/cache/web/<uid>.fcook` 异步流式加载；Native 发布从本地 `.fpak` 接入同一套异步流式加载底座，并在加载器预留后续加载控制策略扩展点。

## 决策基线

### 需求决策

1. **三模式统一架构边界**
   - **编辑器模式（纯 Web，单项目 Server）**：每个项目目录独立启动后端 Server（开发态 `falx-cli editor --project <dir>` 含 Vite HMR 代理，生产态 `falx-cli serve --project <dir>` 复用同一项目后端；未传 `--project` 时优先检测当前工作目录是否存在 `project.toml`）。默认监听 `0.0.0.0`（支持 `--host`、`--port`、`--read-only` 覆盖），放行任意可连接机器的同源访问，不内置登录鉴权（自动化测试显式传 `--host 127.0.0.1`）。
   - **Web 发布模式（独立轻量 Server + `.fpak` v3）**：`falx-cli export --platform web` 产出包含可独立启动的轻量服务端二进制、Web Player 静态文件、`boot.json`、`shaders.fshader` 与打包好的 `*.fpak` v3（含全部预 Cook `.fcook`，不含零散 `.fcook` 或源文件）的发布包。独立 Server 默认支持 `--host` / `--port` 一键启服，通过只读 VFS 路由将 `/.falx/cache/web/<uid>.fcook` 透明映射至 `.fpak` 对应切片，使 Web 发布前端与 Web 编辑器使用完全一致的按 UID 异步加载协议。
   - **Native 发布模式（Win DX12 / PC Vulkan / Android APK）**：继续将离线 Cook 的 `.fcook` 打包进本地 `.fpak` v3 容器（`paks.json` + `*.fpak`），本地只读挂载并接入同一套异步流式加载管线。
2. **全自有格式与零原图暴露约束**
   - 彻底移除 `.falx/manifest.json` 的生成与读取，移除浏览器端原图读取、本地目录直读（`showDirectoryPicker`）、另存为本地目录、浏览器打开 ZIP、打开 HTTP 目录工程以及浏览器端 `previewTexture.worker` / WASM 纹理压缩路径。
   - 前台始终只加载引擎自有 `.fcook` 二进制资产，原图（`.png`/`.jpg`/`.hdr`/`.glb`/`.gltf`）仅在后端本地 Cook 时读取，HTTP 路由禁止直接访问项目源文件目录。
   - 客户端请求资产时仅携带 `platform`（Web 端固定 `web`），不上报 WebGPU 压缩特性能力；端侧硬件不支持目标压缩块格式时沿用 `GpuResourceCache` 既有软解回退。
3. **后端启动注册与 `.meta` 默认/覆写分离**
   - 后端启动或触发重扫时自动扫描工程目录：为缺失 `.meta` 的原始资源自动生成并写盘，注册全部资产到 `AssetRegistry` 并持久化 `.falx/registry.json`；解除 `256 MiB` 整工程入内存限制。
   - **平台默认格式与 `.meta` 显式覆写严格分离**：自动生成的 `.meta` 保持 `platforms` 为空，**不向 `.meta` 写入默认目标平台格式**；当 `.meta` 未配置某平台规则时，按该平台默认压缩规则执行（Web 默认法线 `bc5_rg_unorm`、其余 `bc7_rgba_unorm` / `bc7_rgba_unorm_srgb`；PC 默认 `bc5` / `bc7`；Android 默认 `astc4x4`）且不回写 `.meta`。
   - 当 `.meta` 已显式配置某平台格式（包括显式写死 `rgba8_unorm` / `rgba8_unorm_srgb`）时，后端严格按 `.meta` 执行，但仍经 Cook 产物化为 `.fcook` 落盘 `.falx/cache/<platform>/<uid>.fcook` 并从缓存返回，不直接返回原图源文件。
   - 块压缩格式在 Cook 时自动将基础宽高规整为块尺寸（4×4 或 6×6）整数倍，保障 WebGPU 硬件直传不触发非对齐软解。
4. **全资产异步渐进加载**
   - 编辑器、Web 发布与 Native 发布全部采用异步流式加载：先获取轻量入口与场景骨架即刻激活视口可交互（不阻塞首帧），状态栏展示后台加载进度。
   - 未到达的 `MeshAsset` 暂跳过绘制（不得绘制占位立方体），到达后实体逐步浮现；未到达的 `TextureAsset` 使用 1×1 白/平法线/黑占位图，到达即按 UID 热更新；未到达的 `IblAsset` 使用中性环境回退，到达即切换；未到达的 `MaterialAsset` 回退默认材质，到达即热更新。
   - 本阶段统一全量异步加载可达依赖，加载器预留策略扩展点以承接后续视锥/距离/显存预算加载控制。
5. **编辑器后端全托管闭环**
   - 可写模式下，保存场景/材质/渲染设置/`.meta` 增量写回后端磁盘；修改贴图 `.meta` 触发后端按新规则重 Cook 并返回热更；上传导入新原始资源由后端落盘、自动生成空 `platforms` 的 `.meta` 并注册 UID；缩略图（缓存 `.falx/thumbnails/`）与贴图检查器指定 Mip 预览由后端按 UID 提供；贴图检查器 UI 清晰展示「当前生效格式（继承平台默认 / 显式覆写）」并支持设定覆写与一键恢复默认；Shader 编译、目标平台导出（Web/DX12/Vulkan/Android）与工程 ZIP 下载全部由后端基于磁盘工程直接执行。
   - `--read-only` 模式下拒绝所有写操作并由 UI 明确标识只读状态。
6. **明确不做**
   - 不在本阶段实现基于相机视锥、屏幕占比或显存预算的细粒度流送淘汰与 LOD 切换（仅预留策略接口）。
   - 不内置用户账号体系、OAuth 或多租户权限管理。
   - 不引入 WebP/AVIF/KTX2/BasisU 等新外部贴图编码依赖，沿用现有纯 Rust BC/ASTC 与 `.fcook` 格式体系。
   - 不在单一编辑器后端实例内同时挂载或切换多个不相关的本地工程目录。

### 技术决策

- **统一缓存路径与新鲜度索引**：磁盘 Cooked 缓存路径统一为 `.falx/cache/<platform>/<uid>.fcook`（单 UID 单文件，写盘采用同目录临时文件 + 原子重命名覆盖，避免历史版本垃圾堆积），并由同目录 `.falx/cache/<platform>/index.json` 记录每项 `uid` 的 `kind`、`source_hash`、`rule_hash`（基于生效规则而非仅显式覆写）、`cooker_version`、`content_hash` 与 `byte_len`。索引缺失、损坏或字段不匹配时视为缓存未命中并安全重 Cook。
- **磁盘按需 `WorkspaceStore` 与单飞并发去重**：`falx-build` 引入 `WorkspaceStore` 抽象解耦 `LazyCooker` 对全量内存 `BTreeMap<String, Vec<u8>>` 的依赖，提供 `DiskWorkspaceStore`（扫描阶段流式计算哈希而不滞留大文件字节，Cook 未命中时才按需读单文件）与 `MemoryWorkspaceStore`（单测复用）。后端 `CookService` 按 `(CookPlatform, AssetUid)` 维护单飞锁，确保并发请求同一未命中资产只执行一次 Cook 并共享落盘结果。
- **公共 VFS 路由抽象与服务端双实现**：在 `falx-runtime::filesystem` 扩展前缀路由 `VfsRouter`，服务端基于统一路由模型提供两种只读缓存路由实现——Editor Server 的 `LazyCookVfs`（拦截 `/.falx/cache/<platform>/<uid>.fcook`，校验新鲜度命中直出或触发单飞 Cook）与 Web Release Server 的 `PakSliceVfs`（只读挂载 `*.fpak` v3，按 UID 从 `.fpak` 偏移区间直接切片输出 `/.falx/cache/web/<uid>.fcook`）。
- **自描述 `.fcook` 解码与统一 `CookedMount`**：在 `falx-runtime::fileloader::cooked` 新增 `CookedAsset::decode_auto(&[u8])`，依据既有 8 字节魔数（`FLXSCN03`、`FLXMSH01`、`FLXMAT01`、`FLXTEX01`、`FLXIBL01`、`FLXANM01`）直接识别类型解码；新增 `CacheDirectoryMount<F: FileSystem>` 与既有 `PakMount<F: FileSystem>` 共用 `CookedMount` / 异步加载抽象，Web 编辑器与 Web 发布共享 `CacheDirectoryMount<HttpFileSystem>`，Native 发布使用 `PakMount<LocalFileSystem / ApkAssetFs>`。
- **统一异步流式加载器与 `LoadPolicy` 接口**：在 `falx-runtime::fileloader` 提供状态机驱动的 `AsyncAssetStreamer`（追踪每项 `AssetUid` 的 `Missing | Queued | Loading | Loaded | Failed`、代际取消号 `generation` 与收敛计数 `pending_count`）及可插拔 `LoadPolicy` trait（本阶段默认 `LoadAllAsyncPolicy`，静态优先级 `Scene > Material > Ibl/Mesh > Texture`，有界并发度）。Web 端由浏览器异步并发池驱动并通过既有 `hot_swap_asset` / `stage_texture` 写入 GPU；Native 端（Windows/Android）在首帧激活场景后由后台 I/O 线程异步从本地 `.fpak` 读取解码，经无阻塞通道每帧批量合入 `Application::assets`。
- **同源跨机 HTTP 服务升级**：`StaticServer` 支持可配置绑定地址 `host:port`（默认 `0.0.0.0`）与通用请求路由回调（支持 `GET`/`HEAD`/`POST`/`PUT`/`DELETE`）；写请求与 `/api/*` 校验 `Origin` 与实际请求 `Host` 同源（不再硬编码 `127.0.0.1`/`localhost`），并在 `--read-only` 开启时统一返回 `403`。
- **独立轻量 Web 发布 Server**：新增仅依赖 `falx-runtime`（不依赖 `falx-build`、`falx-editor`、`falx-shader-build`）的薄二进制启动器 `falx-web-server`，随 `falx-cli export --platform web` 编入发布包。

## 设计视图

### 功能设计

- **编辑器模式（纯 Web）**：
  - 启动方式：在工程根目录运行 `falx-cli editor`（或任意目录运行 `falx-cli editor --project <dir> [--host 0.0.0.0] [--port 8810] [--read-only]`）；生产态使用 `falx-cli serve --project <dir> [--host 0.0.0.0] [--port 8810] [--read-only]` 直接托管构建好的 `dist/editor` 与同一项目后端。
  - 打开与渐进渲染：任意可达机器浏览器打开编辑器地址即刻连接当前项目；首帧仅等待轻量 Bootstrap（工程元信息、`AssetRegistry`、场景/材质/设置文本与内置/项目 Shader），随即进入可交互 3D 视口（可立即旋转相机、浏览层级树与选中实体）。角落/状态栏显示后台资产流式加载进度（如已加载数量/总任务数），未到达网格暂不显示，未到达贴图以占位色渲染，随资源到达逐步完整呈现。
  - 编辑与资产操作：
    - 顶部工程菜单保留「保存工程」「重新扫描工程」「导出（Web / DX12 / Vulkan / Android）」「下载工程 ZIP」，移除「新建目录工程」「打开本地目录」「另存为本地目录」「打开 ZIP」「打开 HTTP 目录」。
    - 资源浏览器缩略图经 `/.falx/thumbnails/<uid>.png` 异步拉取（首次未命中由后端生成并持久化缓存）。
    - 贴图检查器展示目标平台、尺寸、Mip 数、压缩字节数、指定 Mip 解压预览，并明确区分**当前生效格式**（标注“平台默认”或“显式覆写”）与**覆写控件**；用户修改覆写或点击“恢复平台默认”并保存后，后端更新 `.meta`（恢复默认时删除对应 `[texture.platforms.<p>]` 条目）、失效并重 Cook 对应 `.fcook`，前端收到新版本后立刻热更新视口贴图。
    - 拖拽或按钮上传新原始文件（`.png`/`.jpg`/`.hdr`/`.glb` 等）时上传至后端写入磁盘 `assets/`，后端自动生成空 `platforms` 的 `.meta` 并注册 UID，前端刷新资源树并按需拉取其 `.fcook`。
    - 只读模式（`--read-only`）下显示只读标识并禁用保存、导入、删除与 `.meta` 写入，后端对写接口返回 `403`。
  - 失败与异常收敛：单张贴图或单个网格加载失败时记录到控制台日志并保留占位/跳过绘制，不中断其余资产流式加载或视口交互；后端写盘冲突或源文件损坏返回清晰 HTTP 状态码与错误信息。
- **Web 发布模式**：
  - `falx-cli export --platform web --project <dir> --output <game-web.zip>` 产出解压即运行的独立目录结构，包含独立轻量服务端可执行文件、Web Player 静态文件、`boot.json`、`shaders.fshader`、`paks.json` 与 `*.fpak` v3。
  - 运行独立服务端后，任意可达机器打开地址即可进入全屏播放器：加载 `boot.json` 与 `shaders.fshader`、拉取入口场景 `.fcook` 后立即出首帧，其余 Mesh / IBL / Texture 按 UID 从 `/.falx/cache/web/<uid>.fcook` 异步到达并逐步显示（同时暴露收敛状态供自动化渲染验证等待全部资源就绪）。
- **Native 发布模式**：
  - `falx-cli export --platform dx12|vulkan|android` 继续输出本地可执行程序/APK 与打包好的 `*.fpak` v3；启动时仅同步读取入口场景即打开窗口并渲染首帧，后台线程异步读取解码其余资产并逐帧投递至主线程更新 GPU（`--verify-offscreen` / `--verify-gpu` 等验证模式在等待所有异步资产收敛后再执行截图或像素断言）。

### 技术设计

#### 整体方案

系统保持 `falx-runtime` 严守单向依赖（不依赖 `falx-build` 或 `falx-editor`，仅消费 Cooked 资产格式）的分层边界，将文件系统路由、Cook 磁盘缓存与异步加载收口为四层协作：

```mermaid
flowchart LR
    subgraph Build["falx-build"]
        WS["WorkspaceStore\n(Disk / Memory)"]
        Reg["Scanner & AssetRegistry\n自动补齐空 platforms .meta"]
        Cook["DiskCooker\n.meta 显式覆写 vs 平台默认\n块尺寸对齐 + 原子写 .fcook"]
        WS <--> Reg
        WS <--> Cook
    end

    subgraph Servers["服务端路由层"]
        EdSrv["Editor Backend (falx-cli)\nLazyCookVfs + Singleflight\n/api/* 全托管读写与导出"]
        WebSrv["Web Release Server (falx-web-server)\nPakSliceVfs (只读 *.fpak 切片)\n静态前端 + boot.json"]
    end

    subgraph Runtime["falx-runtime"]
        Vfs["VfsRouter & FileSystem"]
        Mounts["CookedMount\nCacheDirectoryMount / PakMount"]
        Stream["AsyncAssetStreamer + LoadPolicy\n(LoadAllAsyncPolicy)"]
        Store["AssetStore & GpuResourceCache\n缺 Mesh 跳过 · 缺贴图占位 · 热更新"]
        Vfs --> Mounts --> Stream --> Store
    end

    Cook <--> EdSrv
    Cook -. 离线导出 .-> WebSrv
    Cook -. 离线打包 .-> Mounts
    EdSrv -- "/.falx/cache/web/<uid>.fcook" --> Vfs
    WebSrv -- "/.falx/cache/web/<uid>.fcook" --> Vfs
```

#### 关键结构

- **`WorkspaceStore` 与 `DiskCooker`（`falx-build`）**：
  - `WorkspaceStore` 定义轻量按需文件存取（`read_file`、`write_file_atomic`、`remove_file`、`exists`、`list_files`、`file_hash_streaming`），`DiskWorkspaceStore` 使用流式 SHA-256 扫描且不缓存大文件字节。
  - `TextureMeta::effective_rule(platform, source_path) -> EffectiveTextureRule { format, max_size, is_override }`：优先返回 `self.platforms[platform]`（`is_override = true`），缺失时按平台、法线/线性/sRGB 语义推导默认压缩格式（`is_override = false`）；`platform_rule_hash` 始终对生效规则计算哈希。
  - `CacheIndex`（`.falx/cache/<platform>/index.json`）：按 `AssetUid` 存储 `{ kind, source_hash, rule_hash, cooker_version, content_hash, byte_len }`；单条缓存文件固定路径 `.falx/cache/<platform>/<uid>.fcook`。
  - `CookService`：封装 `DiskWorkspaceStore` + `AssetRegistry` + 按 `(CookPlatform, AssetUid)` 分片的单飞条件锁（并发请求同一键时仅首个线程执行 Cook 并原子落盘，等待方直接读取落盘结果）。
- **VFS 路由与服务端契约（`falx-runtime::platform`、`falx-cli`、`falx-web-server`）**：
  - `VfsRouter`：按最长前缀匹配将虚拟路径分发至挂载的 `FileSystem` 或只读路由处理器。
  - 统一 Cooked 路由：`GET /.falx/cache/<platform>/<uid>.fcook`（支持 `HEAD`、`ETag`、Editor 下 `Cache-Control: no-store`，Web Release 下 `Cache-Control: public, max-age=31536000, immutable` 或配合 `ETag`）。
  - Editor 后端 API：
    - `GET /api/project/bootstrap`：返回工程名、`entry_scene`、`read_only`、`render_settings`、可选 `views`、`AssetRegistry` 与轻量原生文本文件（`.scene.toml`/`.material.toml`/`.anim.toml`/`.shader.toml`/`.wesl`/`.meta`），不含任何二进制原图或模型。
    - `GET /.falx/thumbnails/<uid>.png`：按 `source_hash + rule_hash` 校验 `.falx/thumbnails/<uid>.png` 缓存，未命中时后端生成 128×128 PNG 落盘返回。
    - `GET /api/textures/<uid>/inspect?platform=<p>&mip=<m>`：确保缓存已 Cook，解码目标 Mip 返回 RGBA8 预览与 `effective_format`、`is_override`、`compressed_bytes`、`meta`。
    - `PUT /api/project/files` / `DELETE /api/project/files`：增量写入或删除轻量工程文件（含 `.meta`），同步更新 `AssetRegistry`，对受影响贴图/资产返回最新版本号/缓存状态供前端拉取新 `.fcook` 热更。
    - `POST /api/assets/import`：写入上传的原始文件到磁盘 `assets/`，自动生成空 `platforms` 的 `.meta` 并注册 UID，返回新 `AssetRecord`。
    - `POST /api/project/rescan`、`POST /api/shaders/compile`、`POST /api/export/<target>`、`GET /api/project/archive.zip`：全部直接在后端磁盘工程上执行。
  - Web Release 引导文件 `boot.json`：包含 `entry_scene`（UID）、`platform`（`"web"`）、`shaders`（`"shaders.fshader"`）、`render_settings` 与轻量 `paths`（`PackagePath -> AssetUid`）及可选 `versions`（`uid -> content_hash`）。
- **统一异步加载器与渲染缺省行为（`falx-runtime`、`falx-editor`）**：
  - `CookedAsset::decode_auto(bytes: &[u8]) -> Result<CookedAsset>`：按 8 字节魔数自动识别并解码。
  - `CacheDirectoryMount<F: FileSystem>`：按 `format!(".falx/cache/{}/{}.fcook", platform, uid)` 异步读取任意 UID。
  - `LoadPolicy` trait 与 `LoadAllAsyncPolicy`：决定待拉取 UID 的入队判定、优先级与并发预算。
  - `AsyncAssetStreamer`：维护 `generation: u64`、每 UID 状态表、优先队列与在途任务表；每当收到一个 `CookedAsset`，自动提取 `asset.dependencies()` 递交给 `LoadPolicy` 继续发现下游依赖（`Scene -> Material/Mesh/Ibl/Anim -> Texture`），并产出 `(AssetUid, Arc<CookedAsset>)` 交由 `AssetStore::upsert_cooked` 入库。
  - `RenderScene` / `forward/setup.rs`：绘制收集阶段检查 `store.get_mesh(handle)`，未就绪的实体直接跳过本次绘制提交（不再调用 `cube_mesh` 回退），内置几何体在 `AssetStore` 初始化时预置。

#### 实现流程

1. **后端启动与磁盘扫描**：Editor Server 启动时以 `DiskWorkspaceStore` 扫描目标工程目录 → 跳过 `.falx/` 与 `scripts/`，流式计算各文件哈希 → 为缺失 `.meta` 的外部资源生成不含 `platforms` 覆写的 `.meta` 并写盘 → 构建 `AssetRegistry` 并持久化 `.falx/registry.json` → 加载现有 `.falx/cache/<platform>/index.json` → 绑定 `host:port`（默认 `0.0.0.0`）启动服务（开发态同时拉起 Vite HMR 代理，将 `/api/*` 与 `/.falx/*` 转发至后端）。
2. **Web 编辑器异步打开与流式渲染**：
   - 前端打开页面 → 请求 `GET /api/project/bootstrap` 并加载编辑器内置/项目 Shader → 将轻量原生文档与 `AssetRegistry` 装载进 Wasm 编辑器（不含原图）→ 立刻激活入口场景并开始渲染首帧。
   - 前端 `AsyncAssetStreamer`（`CacheDirectoryMount<HttpFileSystem>` + `LoadAllAsyncPolicy`）提取入口场景依赖，按 `Material → Ibl/Mesh → Texture` 优先级以有界并发请求 `GET /.falx/cache/web/<uid>.fcook`（携带 `generation` 取消保护）。
   - 服务端 `LazyCookVfs` 收到请求后校验 `CacheIndex` 与磁盘文件：命中则直接流式响应；未命中则经 `CookService` 单飞锁从磁盘读取原文件 + `.meta`（无平台覆写时采用 Web 默认压缩格式，压缩格式自动对齐块尺寸）→ Cook 为 `.fcook` 原子写盘并更新 `index.json` → 返回字节流。
   - 前端每收到一个 `.fcook` 即送入 Wasm 执行 `CookedAsset::decode_auto` → 发现新依赖（如材质引用的贴图 UID）入队 → 热更新到 `AssetStore` / `GpuResourceCache`，下一帧自动呈现，全部任务完成后清除状态栏加载进度并置位 `assetsSettled`。
3. **编辑、`.meta` 调参与导出闭环**：
   - 修改场景/材质/设置后点击保存 → 前端仅提交变更文本至 `PUT /api/project/files` 落盘；修改贴图 `.meta`（设定覆写或恢复默认）→ 后端写盘新 `.meta` 并使该 UID 缓存失效 → 前端重新拉取 `/.falx/cache/web/<uid>.fcook` 触发后端单飞重 Cook 并热更新视口贴图。
   - 导入新原图/模型 → 上传至 `POST /api/assets/import` 落盘生成空 `platforms` `.meta` 并返回新 `AssetRecord` → 前端按需拉取缩略图与 `.fcook`。
   - 触发导出 → `POST /api/export/<target>` 由后端直接在磁盘工程上执行 `DiskCooker` 闭包构建并返回发布包；Web 导出产出含 `falx-web-server` + `*.fpak` + `boot.json` + 静态前端的 ZIP，Native 导出产出含原生可执行程序/APK + `*.fpak` 的发布包。
4. **Web 发布与 Native 发布异步启动**：
   - Web 发布：启动 `falx-web-server` 挂载本地 `*.fpak` v3 → 浏览器加载 `boot.json`、`shaders.fshader` 与入口场景 `.fcook` 立即出首帧 → 复用与编辑器完全一致的 `CacheDirectoryMount` + `AsyncAssetStreamer` 按 UID 请求 `/.falx/cache/web/<uid>.fcook`，由 `PakSliceVfs` 直接切片返回并热更新。
   - Native 发布：启动器打开本地/APK `*.fpak` 索引，同步加载入口场景立刻激活窗口首帧 → 后台 I/O 线程运行 `AsyncAssetStreamer`（`PakMount` + `LoadAllAsyncPolicy`）异步读取解码其余资产，每帧通过通道无阻塞合入 `Application::assets` 完成渐进显示。

### 预估改动面

- **Cook 与资产管线层（`engine/tools/resource-build/`）**：引入 `WorkspaceStore`（磁盘/内存）、重构 `LazyCooker`/`DiskCooker` 与 `.falx/cache/<platform>/<uid>.fcook` + `index.json`、拆分 `.meta` 默认与覆写规则及块尺寸对齐、适配 `build_paks_v3` 去除全量内存依赖。
- **运行时文件系统、加载与渲染层（`engine/runtime/`）**：扩展 `filesystem` 的 `VfsRouter`、`fileloader` 的 `CookedAsset::decode_auto` / `CacheDirectoryMount` / `AsyncAssetStreamer` / `LoadPolicy`、`platform::http_server` 的通用路由与跨机同源/只读支持、`render/features/forward` 缺 Mesh 跳过绘制，以及 `application::browser` 异步流式接入。
- **服务端与导出 CLI 层（`engine/tools/cli/` 与新增 `engine/launchers/web-server/`）**：重构单项目编辑器后端（`CookService` 单飞去重、`LazyCookVfs`、全套 `/api/*` 与缩略图/检查器/导入/磁盘导出）、移除 256 MiB 限制与 `.falx/manifest.json` 写出、升级 `export --platform web` 打包 `*.fpak` + `boot.json` + 独立轻量 `falx-web-server`、统一 `editor` 与 `serve` 的 `--project` / `--host` / `--port` / `--read-only` 参数。
- **编辑器内核与 Web UI（`engine/editor/`、`engine/launchers/web/`）**：移除 Wasm/JS 端原图读取、`previewTexture.worker` 与本地目录/ZIP/HTTP 清单入口，改为轻量 Bootstrap + `CacheDirectoryMount` 异步流式加载 + 后端读写/导入/导出/缩略图对接，升级贴图检查器区分“平台默认”与“显式覆写”及恢复默认操作，移除 `file-system.js` 的 `readManifest` 依赖并同步 Web Player 入口至 `boot.json` + 异步流式加载。
- **Native / Android 启动器（`engine/launchers/native/`、`engine/launchers/android/`）**：接入后台 I/O 线程 + `AsyncAssetStreamer` 异步投递与验证模式收敛等待。
- **测试与脚本（`engine/tools/*.test.mjs`、`engine/tools/ue_office_cinematic.py` 及各 crate 单测）**：新增/更新 VFS 路由、单飞缓存、`.meta` 默认/覆写分离、异步渐进渲染、大工程超 256 MiB 磁盘 Cook、Web 独立发布 Server 与 Native 异步加载测试，移除旧 `manifest.json` 依赖。
- **Wiki 目标**：实施与验证完成后更新 `docs/wiki/engine/architecture.md`（目录结构、`.falx/` 缓存布局、默认/覆写 `.meta` 规则、VFS 路由、三端异步流式加载与独立 Web Server 架构）。

## 验收

- 后端启动扫描与 `.meta` 默认/覆写分离 → 启动单项目后端扫描无 `.meta` 原始贴图时自动生成 `platforms` 为空的 `.meta` 并注册到 `.falx/registry.json`，不生成 `.falx/manifest.json`；缺失 Web 平台规则时按 Web 默认压缩格式（法线 `bc5_rg_unorm`、其余 `bc7_rgba_unorm(_srgb)`）Cook 落盘且不回写 `.meta`；显式声明 `rgba8_unorm*` 的 `.meta` 严格按 `rgba8` Cook 为 `.fcook` 落盘并返回；非 4×4 对齐贴图在块压缩后基础尺寸自动对齐块大小倍数；通过 `falx-build` 单元测试与后端扫描集成测试验证。
- 零原图暴露与按 UID 单飞缓存命中 → 浏览器打开编辑器工程时网络请求仅包含 `/api/*`、`/.falx/cache/web/<uid>.fcook` 与 `/.falx/thumbnails/<uid>.png`，零请求原始 `.png`/`.jpg`/`.hdr`/`.glb` 与 `.falx/manifest.json`，直接请求 `/assets/<原图>` 返回拒绝状态码；首次访问未缓存 UID 触发单飞 Cook 并原子落盘 `.falx/cache/web/<uid>.fcook`，并发多请求同 UID 仅 Cook 一次，二次访问直接命中磁盘缓存且不重算；通过后端 HTTP 路由单测、并发单飞测试与浏览器 Playwright 网络拦截验证。
- 超过 256 MiB 大工程支持与按需磁盘读取 → 对总原图体积超过 256 MiB 的本地工程（如 `examples/college-office`）执行后端启动、按 UID 懒 Cook、缩略图生成与 CLI `cook`/`pack`/`export` 均成功且不再出现内存超限报错；通过 `falx-cli` 与 `DiskWorkspaceStore` 测试及大工程验证命令确认。
- 三端全异步渐进加载与缺省渲染容错 → Web 编辑器、Web 发布与 Native 发布在入口场景到达后立即渲染首帧且可交互（未到达 Mesh 的实体不绘制占位立方体，未到达 Texture 使用 1×1 占位，未到达 IBL 使用中性环境回退）；随着 `.fcook` 资产陆续到达，实体、环境光与贴图逐个热更新显示直至 `assetsSettled` 收敛；通过 `falx-runtime` 渲染/流式加载单测、无头浏览器节流渐进渲染验证与 Native `--verify-offscreen` 回归测试验证。
- 单项目后端跨机访问与全托管编辑闭环 → Server 默认监听 `0.0.0.0`（支持 `--host`/`--port`/`--read-only`），同源校验兼容非 loopback `Host`；编辑器 UI 移除本地目录/ZIP/HTTP 打开入口；可写模式下保存场景/材质、修改贴图 `.meta` 覆写与恢复默认（触发后端重 Cook 热更）、上传导入新原图、查看缩略图与检查器 Mip 预览、编译项目 Shader、导出目标平台与下载工程 ZIP 全链路成功；`--read-only` 模式拒绝写请求并展示只读状态；通过后端 API 集成测试与浏览器 E2E 测试验证。
- Web 发布独立 Server 与打包 `.fpak` 透明路由 → `falx-cli export --platform web` 输出包含独立轻量服务端可执行文件、静态前端、`boot.json`、`shaders.fshader` 与 `*.fpak` v3（不含源文件与散落 `.fcook`）；启动该独立 Server 后，浏览器播放器通过与编辑器一致的 `/.falx/cache/web/<uid>.fcook` 异步拉取资产并完整渲染出正确画面；通过 `falx-cli` 导出验证与启动独立 Server 的 Playwright 端到端渲染测试验证。
- Native 发布异步加载与四端兼容回归 → Windows DX12 / PC Vulkan / Android 目标编译与导出通过，Native 播放器经 `AsyncAssetStreamer` 从本地 `.fpak` v3 异步加载并收敛产出正确画面；通过 `cargo test`、`wasm32-unknown-unknown` 编译检查与 `falx-cli` 导出/离线渲染验证。
