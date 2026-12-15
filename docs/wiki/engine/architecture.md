> 摘要：本页记录 FalxEngine 的模块依赖、目录式资产管线与 VFS 懒 Cook 缓存、三端统一异步流式加载、组件化场景与双桶同步、间接句柄热更新、前向 PBR 管线、项目级后处理、RHI、实时 Profiler 与四端宿主架构。

# 公共架构与数据流

## Runtime、Editor 与 Tools 边界

- `engine/runtime/`（`falx-runtime`）：单一运行时库，包含 `foundation`、`ecs`、`platform`、`filesystem`、`fileloader`、`scene`、`render`（按单向三层 `render/graph` ← `render/features` ← `render/pipeline` 组织）、`rhi`、`wgpu_backend` 与 `application`。**严格单向依赖**：`falx-runtime` 永不依赖 `falx-editor` 或 `falx-build`，仅消费 Cooked 资产格式。 [Runtime 清单](../../../engine/runtime/Cargo.toml)
- `engine/macros/render-graph/`（`falx-rg-macros`）：轻量独立过程宏 crate，向 `falx-runtime` 提供 `#[derive(RgPassParams)]`（含 `#[rg(from_blackboard)]` 与按名绑定展开），与渲染图内核解耦。 [RenderGraph 宏清单](../../../engine/macros/render-graph/Cargo.toml)
- `engine/tools/resource-build/`（`falx-build`）：基于磁盘 `WorkspaceStore` / `DiskCooker` 的目录工程流式扫描、`.meta` 规则管理（平台默认与显式覆写分离、块压缩尺寸对齐）、glTF/GLB 与 PNG/JPG/HDR 导入、纯 Rust BC1/3/4/5/7 与 ASTC 4x4/6x6 编码/解码、IBL 预计算、`.falx/cache/<platform>/<uid>.fcook` + `index.json` 懒构建缓存及多 `.fpak` v3 打包器。 [资源构建](../../../engine/tools/resource-build/Cargo.toml)
- `engine/tools/shader-build/`（`falx-shader-build`）：WESL 模块链接、Naga 校验与反射、材质/管线变体笛卡尔积展开，以及 Web WGSL、DX12 SM6 DXIL（DXC）与 Vulkan SPIR-V 离线产物编译。 [Shader 构建](../../../engine/tools/shader-build/Cargo.toml)
- `engine/tools/zstd-decoder/`（`falx-zstd-decoder`）：面向浏览器的超轻量纯 Rust `ruzstd` Wasm 解压模块，供 Web 编辑器与独立 Web 播放器共用 Web Worker 池（`zstd-pool.js` / `zstd-worker.js`）在主线程外并行无损解压 `.fcook`。 [Wasm Zstd 解压器](../../../engine/tools/zstd-decoder/Cargo.toml)
- `engine/editor/`（`falx-editor`）：轻量无原图引导（`DirectoryProject::from_bootstrap`）、Cooked 资产热更新与增量 O(1) 下游依赖发现、撤销/重做事务、实体子树复制、资源浏览器操作、贴图/模型/材质独立资产编辑器与多 World 预览管理，以及基于 Vite + React 19 + TypeScript + Zustand 的纯 Web 单工程工作台（将高频 `streamProgress` 隔离至独立节流 Store 避免流式加载期间触发工作台面板重绘）。 [Editor 清单](../../../engine/editor/Cargo.toml)
- `engine/tools/cli/`（`falx-cli`）与 `engine/launchers/`：CLI 提供单工程纯 Web 编辑器后端（`editor` / `serve --project <dir>`，含 `LazyCookVfs`、`/.falx/cache/<platform>/<uid>.fcook`、`/.falx/thumbnails/<uid>.png` 与全套 `/api/*`）以及 `cook`/`pack`/`inspect`/`export`；独立 Web 发布服务端 `falx-web-server`（`PakSliceVfs`）挂载 `*.fpak` v3 并按与编辑器完全一致的 `/.falx/cache/web/<uid>.fcook` 协议对外提供资产；Web、Windows（DX12/Vulkan）与 Android 启动器作为薄入口通过 `AsyncAssetStreamer` 统一异步流式加载并驱动 `Application` + `PbrRenderer`。 [CLI](../../../engine/tools/cli/Cargo.toml) · [独立 Web 发布服务](../../../engine/launchers/web-server/Cargo.toml) · [平台启动器](../../../engine/launchers)

```mermaid
flowchart LR
    EditorUI["Web Editor UI (React 19 / Wasm)"] -- "GET /.falx/cache/web/<uid>.fcook + /api/*" --> ProjectSrv["falx-cli ProjectServer (LazyCookVfs)"]
    ProjectSrv --> Build["falx-build (DiskCooker / .meta / .fpak v3)"]
    CLI["falx-cli"] --> Build
    CLI --> ShaderBuild["falx-shader-build (WESL / DXIL / SPIR-V)"]
    WebPlayer["Web Player (Wasm)"] -- "GET /.falx/cache/web/<uid>.fcook" --> WebSrv["falx-web-server (PakSliceVfs -> *.fpak v3)"]
    Native["DX12 / Vulkan / Android Launchers"] -- "AssetIO Thread (PakMount)" --> Runtime
    EditorUI --> Runtime
    WebPlayer --> Runtime
    subgraph Runtime["falx-runtime"]
        Streamer["AsyncAssetStreamer + LoadPolicy"] --> App["Application"]
        Vfs["VfsRouter / CacheDirectoryMount / PakMount"] --> Streamer
        App --> World["World (Component ECS)"]
        App --> Store["AssetStore (AssetHandle<T> + version)"]
        World -- "2-Bucket SceneDelta (Transform + RenderState)" --> RenderScene["RenderScene (Persistent Proxies)"]
        RenderScene --> Pipeline["render/pipeline (MainPbr / Preview)"]
        Pipeline --> Features["render/features (Shadow / Planar / Forward / Post)"]
        Features --> RenderGraph["render/graph v2 (Compile / TBDR Opt / Pool / FLXRG001)"]
        Store -. "Orthogonal Hot-Swap" .-> GpuCache["GpuResourceCache"]
        Features --> GpuCache
        RenderGraph --> RHI["RHI gpu::Device / Queue"]
        Wgpu["WgpuDevice"] --> RHI
        World --> ECS["SparseSet ECS (auto changed_tick)"]
        ECS --> Foundation["Foundation (glam math / log / binary)"]
    end
```

## 目录式工程与双标识资产系统

项目采用类 Unity 目录布局，彻底移除旧单文件 `project.falx`（v1/v2）：

- `project.toml`：工程元信息、入口场景 `entry_scene` UID 与可选默认环境 UID。
- `settings/render.toml`：阴影分辨率、项目级后处理及多 `.fpak` 分包规则 `pak_groups`。
- `scripts/`：根目录脚本占位目录，扫描与打包默认忽略。
- `assets/`：工程自由目录树。原生 TOML 资产（`.scene.toml`、`.material.toml`、`.shader.toml`、`.anim.toml`）直接内嵌 `uid`，不生成 `.meta`；外部原始资源（`.png`、`.jpg`、`.hdr`、`.glb`、`.gltf`）使用 `source + .meta` 伴生文件。
- `.falx/`：完全可丢弃重建的派生目录，纳入 `.gitignore` 且不参与 `authoring_hashes()` 脏追踪与源码 ZIP 打包。已彻底移除旧 `.falx/manifest.json`，仅保留：
  - `registry.json`：后端启动时由磁盘流式扫描生成的资产注册表（不将超大工程全量读入内存，无 256 MiB 上限）。
  - `cache/<platform>/<uid>.fcook` 与 `cache/<platform>/index.json`：按平台与 `AssetUid` 命中的磁盘级 Cooked 缓存与哈希校验索引（`<platform>` 为 `web` / `pc` / `android`）。
  - `thumbnails/<uid>.png` 与 `thumbnails/index.json`：由后端直接从源资产或缓存生成并按 UID 路由的预览缩略图。

双标识、零原图暴露与按平台懒 Cook 不变量：

1. **文件内引用一律记录 `AssetUid`（128-bit）**：移动或重命名源文件（同步移动伴生 `.meta`）时，Package Path 自动更新而 `AssetUid` 保持不变，零断链。
2. **零原始资源暴露与统一 Cooked 协议**：Web 编辑器与 Web 发布播放器**在任何情况下都不通过 HTTP 读取原始 `.png`/`.jpg`/`.hdr`/`.glb`/`.gltf` 或 `.fpak` 文件**（服务端对 `/assets/*`、`/project.toml`、`/settings/*` 与 `*.fpak` 返回 `403`，对 `/.falx/manifest.json` 返回 `404`）。所有运行时资产一律按 `AssetUid` 通过 `/.falx/cache/<platform>/<uid>.fcook`（Web 端）或本地/APK `.fpak` v3（Native/Android 端）获取自有二进制 Cooked 资产。
3. **`.meta` 贴图类型、平台默认与显式覆写分离**：后端启动扫描为缺少伴生 `.meta` 的原始资源自动生成 `.meta`，优先按材质槽位与光照图引用、其次按文件名推断并持久化 `texture_type`（`color`/`normal`/`masks`/`grayscale`/`height`/`lightmap`/`ui`/`custom`），默认不写入 `[texture.platforms.<p>]` 表（`platforms` 为空时在 TOML 中省略）。编辑器与 `DiskCooker` 共用 `texture-defaults.json` 预设：每个平台独立继承贴图类型的默认值（例如 `color`/`masks` 在 PC 默认 `bc7`、Web 默认 `bc3`、Android 默认 `astc4x4`，`normal` 在 PC/Web 默认 `bc5`，`grayscale`/`height` 默认 `bc4`，`lightmap`/`ui` 与「高度转细节」默认 `rgba8`），且**绝不回写默认格式到 `.meta`**；若 `.meta` 显式覆写某平台格式（例如显式覆写 `rgba8_unorm`）或切换至 `custom`，后端严格按该规则 Cook 为 `.fcook` 落盘并从缓存提供。块压缩格式自动将基底尺寸对齐到块尺寸倍数（`4×4` / `6×6`）。`DiskCooker` 以 `SHA-256(source + effective_platform_rule + cook_version)` 校验缓存，修改单个平台仅失效该平台缓存，并结合服务端 Singleflight 去重并发请求。

## VFS 路由、`.fpak` v3 与三端统一异步流式加载

`engine/runtime/filesystem/vfs.rs` 提供统一前缀路由 `VfsRouter`，配合 `engine/runtime/fileloader/` 中的挂载与流式加载组件打通三种运行模式：

- **单文件无损 zstd `.fcook` 与 `.fpak` v3 容器**：`COOKER_VERSION = 4` 起，磁盘缓存（`.falx/cache/<platform>/<uid>.fcook`）与 `.fpak` v3 条目统一只保存**单份无损 zstd 压缩文件**（16 字节 Falx 自有封装头 `FLXZ0001` + `u64 LE` 原长度 + RFC 8878 zstd level 3 帧，无冗余 `.gz` 伴生文件，且兼容旧未压缩与裸 zstd 载荷）；`CookedAsset::decode_auto` 通过纯 Rust `ruzstd` 在全平台透明解压。`engine/runtime/fileloader/mount.rs` 定义小端二进制 `.fpak` v3 容器（魔数 `FLXPACK1`，版本 `3`，目标标识 `1=Web / 2=DX12 / 3=Android / 4=PC Vulkan`），同时包含 Package Path -> `AssetUid` 表与 `AssetUid` -> 偏移/长度/类型/依赖表；`MultiMountLoader` 与 `CacheDirectoryMount<F>` 共同实现 `CookedAssetSource`。 [VFS 路由](../../../engine/runtime/filesystem/vfs.rs) · [多包与缓存目录挂载](../../../engine/runtime/fileloader/mount.rs) · [Cooked 资产格式](../../../engine/runtime/fileloader/cooked.rs)
- **统一异步流式加载器、零前端缓存与低内存直传**：`engine/runtime/fileloader/streamer.rs` 提供 `AsyncAssetStreamer<P: LoadPolicy>`（默认 `LoadAllAsyncPolicy`），采用依赖驱动队列与 `generation` 世代号管理。服务端 `StaticServer` 支持 64 并发 HTTP/1.1 Keep-Alive 与磁盘命中零分配流式直出，全部 `.fcook` 与 `/api/*` 强制 `Cache-Control: no-store`（前端严格零 IndexedDB / Cache API / HTTP 缓存）。Web 编辑器与 Web 播放器在启动期并行拉取运行时、Shader、引导清单并预热 4~6 个 `zstd-worker.js` 后台 Worker，通过 Transferable `ArrayBuffer` 零拷贝并行解压；解压后的 `FLXTEX01` 经 `TextureAssetRef` 借用解析直传 WebGPU，并由 `release_cpu_textures_after_upload` 在上传后立即释放 CPU 像素（同时在 `AssetStore` 保留版本号供 `GpuResourceCache` 命中），将大型场景的 Wasm 线性内存峰值控制在 ~150 MiB。 [异步流式加载器](../../../engine/runtime/fileloader/streamer.rs) · [HTTP Keep-Alive 服务端](../../../engine/runtime/platform/http_server.rs) · [共享 Zstd Worker 池](../../../engine/launchers/web/host/zstd-pool.js)
- **三种运行模式协议统一**：
  1. **纯 Web 单工程编辑器**：`falx-cli editor --project <dir>`（开发热更）与 `falx-cli serve --project <dir>`（生产，默认 `--host 0.0.0.0 --port 8810`，支持 `--read-only`）由后端 `ProjectServer` 挂载单工程 `LazyCookVfs`，支持跨机器按 `Host` 同源访问；前端仅拉取轻量 `/api/project/bootstrap`（纯文本 TOML/JSON 与 `AssetRegistry`，零二进制）后通过 `/.falx/cache/web/<uid>.fcook` 异步流式加载并渐进渲染。
  2. **独立服务 Web 发布模式**：`falx-cli export --platform web` 产出独立包，内含可单独启动的轻量静态/切片服务端 `FalxWebServer.exe`（`engine/launchers/web-server`）、Web Player 静态文件、`boot.json`、`shaders.fshader`、`paks.json` 与 `*.fpak` v3。`FalxWebServer` 在后端以 `PakSliceVfs` 挂载所有 `.fpak` v3（拒绝直接下载 `.fpak`），并将 `GET /.falx/cache/web/<uid>.fcook` 零拷贝切片映射到对应 `.fpak` 载荷，使 Web 发布端与 Web 编辑器共用完全相同的加载协议。
  3. **Native（Windows DX12 / PC Vulkan）与 Android 发布模式**：客户端启动时仅同步解码入口 `SceneAsset` 并立即启动渲染，独立后台 `AssetIO` 线程通过 `AsyncAssetStreamer` + `PakMount`（本地磁盘或 APK 资产）异步解码其余资产，经有界无锁通道逐帧投递至 `Application::assets`。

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

`engine/runtime/ecs/ecs.rs` 在 `SparseSet<T>` 内置单调 `changed_tick` 与移除追踪：所有 `insert`、`get_mut` 与 `remove` 自动记录变更，业务代码无需手动维护脏标记。

`World` 采用纯组件化实体模型（`Name`、`LocalTransform`、`WorldTransform`、`Parent`/`Children`、`Visibility`、`MeshRenderer`、`Light`、`Camera`、`Environment`、`TransformAnimator`），每帧依次运行 TRS 节点动画与层级矩阵传播，随后向 `RenderScene` 提取严格的**两类增量桶**：

1. **`Transform` 桶**：仅同步 `WorldTransform` 发生变化的实体矩阵（高频路径，覆盖动画与层级拖动）。
2. **`RenderState` 桶**：粗粒度同步渲染组件增删、可见性、材质槽绑定、光源与环境参数变化。

**正交的资产内容热更新**：实体与 `RenderProxy` 仅持有间接句柄 `AssetHandle<T>`（内含 `AssetUid`）。当编辑器修改材质参数、重压缩贴图或替换网格时，`AssetStore` 原地递增版本号并覆盖内容，`GpuResourceCache` 在下一帧绘制前按 `(AssetUid, version)` 自动重建 GPU 资源——整个过程**零场景实体标脏**。 [ECS](../../../engine/runtime/ecs/ecs.rs) · [场景](../../../engine/runtime/scene/scene.rs) · [双桶同步](../../../engine/runtime/render/sync.rs) · [GPU 缓存](../../../engine/runtime/render/cache.rs)

### 模型预览中的骨骼动画

[模型预览世界](../../../engine/editor/web/animation_preview.rs) 按默认场景装配网格，单件视图只改变显隐。播放时间、相机跟随、选中关节和骨骼辅助线都属于预览会话，不写入用户场景或资产元数据。

[运行时姿态求解](../../../engine/runtime/rig.rs) 按源节点索引采样平移、旋转和缩放，支持 STEP、LINEAR 和 CUBICSPLINE。未受驱动的分量沿用节点初始值。CPU 先计算父节点再计算子节点，刚性挂件直接使用节点全局变换。每个蒙皮实例的关节矩阵按关节表顺序排列，由关节全局矩阵乘对应的逆绑定矩阵得到。

[蒙皮计算通道](../../../engine/runtime/render/skinning.rs) 共享只读的源顶点与权重，为每个视图中的网格实例保留独立的关节矩阵缓冲和变形顶点缓冲。[计算着色器](../../../engine/assets/shaders/skinning.wesl) 更新位置、法线和切线，保留 UV 与顶点色。渲染图跟踪计算写入和顶点读取，已启用的前向、深度和阴影通道复用同一结果。蒙皮网格跳过基于静态包围盒的剔除。

## RenderGraph v2、前向 PBR 管线与 RHI

渲染模块位于 `engine/runtime/render/`，采用严格单向三层架构 `rhi` ← `render/graph` ← `render/features` ← `render/pipeline`：

- **`render/graph/`（纯内核，零上层渲染耦合）**：基于跨帧平坦 `Vec` 容量复用的 `RenderGraphCache` 与单帧即建即用 `RenderGraph<'a, Env>`，以 `RgRead<T>`/`RgWrite<T>` 实现编译期读写权限隔离并在 `PassBuilder` 声明期即校验跨帧陈旧句柄；执行期通过只读 `RgPassResources` 支持与 `RenderPass`/`Env` 无克隆拆分借用，配合 `falx-rg-macros` 的 `#[derive(RgPassParams)]` + `#[rg(from_blackboard)]` 与跨帧内容哈希 `FrameBindGroupCache`（基于 RHI `resource_key()` 精确哈希、按帧提交推进闲置 GC 并在切设备时清空）统一管理 Pass 级绑定。编译期自动完成 RAW/WAR/WAW 依赖构建、反向 RAW 死节点裁剪、相邻同 RT RenderPass 合并（5 项条件含 Barrier Hoist）、多 Subpass 与 Framebuffer Fetch 编排及单套流程自动降级（`wgpu` 下自动展开顺序 RenderPass 或瞬态 Ping-Pong 重定向，不兼容的 `OrderedOverlap` 显式报错）、按 `caps.load_op_dont_care` 安全推导 `LoadOp::DontCare` / `StoreOp::Discard` 与 5 条件 `Memoryless`（`TRANSIENT`）、隐式后端下按需合成 Barrier 元数据（Whole+Lazy Split 与 Look-Ahead 只读合并，Aliasing Barrier 精准映射原始 `PassNode::id`）、基于生命周期的纹理池与 `BufferSlice` 大块切片池（含闲置 GC）、按 `(view_key, slot_name)` 泛化托管的 `HistoryRegistry`（`RgHistorySlot` 原子提交/回滚、离场视图自动回池与首帧/Resize Fallback）、`ImmediateMode` 调试直通，以及零开销可关闭的紧凑二进制快照 `FLXRG001`（56 字节对齐 Header）。 [RenderGraph 内核](../../../engine/runtime/render/graph/graph.rs) · [编译与移动端优化](../../../engine/runtime/render/graph/compile.rs) · [执行与跨帧绑定](../../../engine/runtime/render/graph/execute.rs) · [快照编解码](../../../engine/runtime/render/graph/snapshot.rs)
- **`render/features/`** 定义渲染特性与可复用全屏通道（`common::add_fullscreen_pass`）。每个视图先在显式 `ViewPrepare` 阶段依次完成后处理抖动/命名历史导入、平面捕获剔除与主/阴影/反射统一绘制准备（写入结构化 `ViewBuildContext::prepared`，消除跨特性隐式反向修改），再由 `Recipe` 顺序调用各特性的 `RenderFeature::prepare`（仅声明各自瞬态句柄）→ 发布 `SceneTextures` 到视图 `Blackboard` → 顺序调用 `add_passes`。阴影图集通过 `RgPersistentTexture` 纳入 RenderGraph 并由所有消费方经 RG `RgRead` token 解析；Pass 级绑定（`ToneMap`、`OpaqueSnapshot`、`Skybox` 及强类型 `PostSlot` 驱动的后处理栈）统一走 RenderGraph 跨帧 `BindGroupCache`，Per-Draw 材质绑定保留在 `DrawResources`。[渲染特性接口](../../../engine/runtime/render/features/features.rs) · [绘制准备](../../../engine/runtime/render/features/forward/setup.rs) · [公共全屏通道](../../../engine/runtime/render/features/common/common.rs)
- **`render/pipeline/`** 负责编排管线。每帧共用一张 RenderGraph，向根 `Blackboard` 发布单一真相源 `FrameGlobals`，每个视图通过 `with_scope` 建立独立作用域并原地借用 `FrameSlot`（任意帧内错误回滚历史且不丢失已缓存的离屏输出与缓冲槽）。默认的 [MainPbrPipeline](../../../engine/runtime/render/pipeline/main_pbr.rs) 负责完整场景，[PreviewPipeline](../../../engine/runtime/render/pipeline/preview.rs) 跳过预通道、平面捕获、透射快照和后处理。两条管线都由 [PbrRenderer](../../../engine/runtime/render/pipeline/pipeline.rs) 提交并在成功后通过 `retire_missing_view_histories` 统一回收离场视图（含扩展）的历史纹理。

**扩展渲染管线**

- **场景扩展**　实现 `RenderFeature`，通过 `renderer.extensions.insert(kind, point, feature)` 按管线注册，并可直接通过 `graph.history_slot(view.pass.view_key, slot_name, mode)` 托管独立的跨帧历史纹理（视图切换后自动回池）。可选的 [插入位置](../../../engine/runtime/render/pipeline/composition.rs) 有 `AfterOpaque`（天空盒之后，主管线若有透射快照则在快照之前）、`BeforePost`（透明绘制之后、后处理或色调映射之前）和 `AfterOutput`（显示变换之后）。同一位置按注册顺序构图。扩展名称不能为空，在同一管线内须唯一，且不得与内建特性同名。用 `renderer.extensions.remove(kind, name)` 移除扩展。
- **内建后处理**　在 [后处理特性](../../../engine/runtime/render/features/post/effects.rs) 的 `post_chain!` 中指定顺序，并实现该特性的 `declare`。预热和构图共用步骤定义。AO 在不透明绘制前执行，雾、时序处理、自动曝光、景深、运动模糊、泛光、局部曝光、调色和最终输出按设置生成 Pass。后处理关闭时由 `ToneMapFeature` 输出。
- **验证**　在 RenderGraph 面板抓取一帧，按扩展名称或 `PostProcess` 下的特性作用域检查 Pass 及其资源读写。AO 使用独立的 `PostAO` 作用域。一个特性可以生成多个 Pass，图编译器也可以把相邻的兼容 Pass 合并到一个物理渲染通道中。[扩展测试](../../../engine/runtime/render/pipeline/tests/extensions.rs) · [后处理与历史测试](../../../engine/runtime/render/pipeline/tests/post_stack.rs)

四端共用上述前向 PBR 管线。关闭所有新增效果时，核心执行通道为 `ShadowMap`（按需更新）、合并的 `ForwardOpaque + Skybox (+ Transparent)` 与 `ToneMap`；支持 5 通道 PBR 贴图、1 盏主方向光（3x3 PCF 软阴影）+ 最多 32 盏点/聚/面光以及预计算 Cubemap IBL。

RHI（`gpu::Device` / `WgpuDevice`）支持 BC1–BC7、ASTC 4x4/6x6、Cubemap、Depth32Float、比较采样器与多级 Mip 上传，并扩展了 `Binding::BufferSlice { buffer, offset, size }`、`LoadOp::DontCare`、`TextureUsage::TRANSIENT`（对接 `wgpu::TextureUsages::TRANSIENT_ATTACHMENT`）及 `Capabilities::{load_op_dont_care, transient_attachments, native_subpasses, framebuffer_fetch}`；在硬件不支持某压缩格式时由 `GpuResourceCache` 自动透明软解回退至 RGBA8 保障预览可用。

### 项目级后处理

在编辑器的「项目设置 → 渲染」中调整主场景的后处理效果。拖动滑杆时可实时预览，松开后只记录一次撤销操作。临时旁路不改变工程设置。材质、模型和纹理预览不继承主视图的镜头效果。

保存工程时，编辑器将设置写入 `settings/render.toml` 的 `[post_process]`。默认沿用相机曝光，关闭所有新增效果。[打包工具](../../../engine/tools/resource-build/pak.rs)从缓存中取出场景后，将当前设置写入待发布的场景副本。`.fpak` 容器仍为 v3，场景签名仍为 `FLXSCN03`。[场景解码器](../../../engine/runtime/fileloader/cooked.rs)读取 v1 载荷时采用默认值。非默认设置写入 v2 载荷，需使用支持该版本的播放器。Android Vulkan 保留工程配置，运行时沿用原有的四个渲染通道。

[后处理特性模块](../../../engine/runtime/render/features/post/post.rs)按需创建深度、速度与中间瞬态资源，全部交由 RenderGraph 瞬态资源池自动别名复用，并通过 `HistoryRegistry`（`RgHistorySlot`）托管跨帧 TAA 与自动曝光历史纹理（帧提交成功后原子提交、失败回滚，切换镜头/改变尺寸自动回退 Fallback）。GTAO 从深度重建几何信息，经保边滤波后与材质遮蔽取较小值，只影响内置 Lit 的环境光和 IBL。TAA 与运动模糊共享运动向量。向量反映相机和刚体的运动，已扣除投影抖动。当前仅内置 Lit 材质提供有效的物体运动向量。自定义着色器对应的像素不复用 TAA 历史。

TAA 在场景线性 HDR 空间中完成。启用新路径时，渲染器将前向材质和天空原有的曝光增益设为 1，改由[后处理着色器](../../../engine/assets/shaders/post.wesl)统一应用曝光。随后，着色器合成高光、调色，将画面映射到显示范围，再编码输出。

先按[导出步骤](#从-ue-关卡生成大学办公室本地示例)准备本地 UE 资源并另存手动修改。重新导入会覆盖示例的场景和渲染设置。运行 `python engine/tools/ue_import_office.py --post-process` 可生成大学办公室的标定工程，使用实时 GTAO 和原材质遮蔽。省略该参数时，地面沿用静态接触遮蔽。

构建编辑器后，运行 `npm run test:post` 可验证面板拖动、撤销、临时旁路和工程保存，并用合成纹理检查已发布的 WebGPU 着色器。

### 项目自有 Shader 与按材质路由

工程可在 `assets/**/*.shader.toml` + `.wesl` 中定义自定义前向着色器（通过 `import falx::pbr_lighting::...` 复用引擎公共 PBR 函数，并支持工程内跨 `.wesl` 模块链接），由 `.material.toml` 的 `shader = "<AssetUid>"` 引用。`falx-cli` 的 `project_shader_library()` 自动收集工程内自定义 `.shader.toml` 并按材质变体维编译为 Web WGSL / DX12 DXIL / Vulkan SPIR-V，同时在 `ShaderLibrary::shader_uids`（`#[serde(default)]` 向后兼容）中记录 `AssetUid -> manifest path` 映射；`PbrShaders::forward()` 按材质 `shader` UID 精准选择对应 `forward_opaque` 管线，当自定义变体缺失（如离线预览）时自动平滑回退至内置 `engine/lit.shader.toml`。 [Shader 库定义](../../../engine/runtime/fileloader/shader.rs) · [PBR 渲染器](../../../engine/runtime/render/pipeline/pipeline.rs) · [内置 Shader](../../../engine/assets/shaders/lit.wesl) · [项目 Shader 编译](../../../engine/tools/cli/project_assets.rs) · [RHI 实现](../../../engine/runtime/rhi/wgpu/gpu_device.rs)

## 浏览器编辑器工作台与四端宿主

[视口导航](../../../engine/editor/ui/src/core/navigation.ts)按标签页和漫游状态分配输入。在场景视口内按住右键时，视口捕获当前指针，松开右键即结束漫游。只有工具栏的「锁定漫游」按钮会请求 Pointer Lock。场景漫游期间 WASD 和 Q/E 控制相机，退出漫游后 Q/W/E/R 切换编辑工具。

[标准视图](../../../engine/editor/web/projection.rs)记录切换前的透视机位和临时正交高度。切换视图、缩放或聚焦均不修改场景相机。正交模式临时跳过景深、TAA、SSR、雾和运动模糊等效果，回到透视视图后沿用工程设置。

[拾取、轮廓绘制](../../../engine/editor/viewport.rs)和[视口辅助绘制](../../../engine/editor/ui/src/core/sceneTools.ts)共用无抖动的视图投影矩阵和运行时世界变换。拾取先用包围盒排除候选，再求最近的可见网格三角形交点。轮廓显示选中网格的投影，复杂度超出预算时退回包围盒。变换手柄和属性面板拖动都先预览，松手后才写入场景并记录一次撤销。

`cargo run` 和 `cargo run -- editor --project <dir>` 共用[开发入口](../../../engine/tools/cli/editor_dev.rs)（未传 `--project` 时默认指向 `examples/small-scene`），`falx-cli serve --project <dir>` 提供生产静态 UI 与后端服务，默认监听 `0.0.0.0:8810`（支持 `--host`、`--port`、`--read-only`）。开发模式下 Vite 监听外部端口提供前端源码与 HMR，Rust 后端监听内部端口提供单工程 `ProjectServer`（`/.falx/cache/<platform>/<uid>.fcook`、`/.falx/thumbnails/<uid>.png`、`/api/*` 与运行资源），[Vite 代理](../../../engine/editor/ui/vite.config.ts)保持 `Host`/`Origin` 原样转发，使局域网与远端浏览器均通过同源校验且永不暴露原始资产目录。

开发启动跳过前端打包。`cargo run -- build` 调用[编辑器构建流程](../../../engine/tools/cli/web_build.rs)，将 Vite 生产构建从 `build/editor-ui/` 复制到 `dist/editor/`，与 Wasm、宿主脚本和 Shader 库一起发布。

- **纯 Web 单工程编辑器**：基于 Vite + React 19 + TypeScript + Zustand 的深炭灰可扩展工作台（`engine/editor/ui/`），已彻底移除浏览器本地目录（`showDirectoryPicker`）、本地另存、ZIP 打开、HTTP 目录打开、新建空白工程与浏览器端 Wasm 压缩 Worker；工程读写、资产导入/移动/删除、Shader 编译、模型检查器、源码 ZIP 下载与四端导出由同源后端提供，使用 `/api/*`，状态栏实时展示异步资产流式加载进度与只读态，贴图检查器明确区分「平台默认」与「显式覆写」并支持覆写后触发后端重压热更或一键恢复平台默认。底部工作台内置 **RenderGraph 可视化调试面板**（`panels/renderGraph/`，经 Wasm 线性内存直读 `FLXRG001` 快照）与 **Profiler 实时性能分析面板**（`panels/profiler/`，通过专用 Web Worker 解析 `FLXPF001` 流，支持本地内存直通、远端单连接与 `falx-web-server` 多实例中转、浏览器本机流式录制与 `File.slice()` 按需回放），场景视口右下角常驻独立性能 HUD（`panels/ViewportHud.tsx`）；默认导出包由 Cargo Feature `profiler` 在编译期彻底剔除采集与远端中转。前端仍保留 `?mock=1` `MockEngineBridge` 以便零 Wasm 毫秒级 UI 调试。 [单工程后端服务](../../../engine/tools/cli/project_server.rs) · [编辑服务](../../../engine/editor/service/editor_service.rs) · [编辑器 UI 入口](../../../engine/editor/ui/src/App.tsx) · [RenderGraph 面板](../../../engine/editor/ui/src/panels/renderGraph/RenderGraphPanel.tsx) · [实时 Profiler 与 HUD](profiler.md)
- **贴图编辑器**优先读取场景 `AssetStore` 中的 Web 贴图；当场景 Web 贴图上传 WebGPU 后已释放 CPU 像素时，按需拉取单张 `.fcook` 并暂存于有界工作缓冲 `TEXTURE_VARIANTS`（切换工程/重新扫描/保存 `.meta` 时清空），使切换 Mip、通道或缩放均在浏览器内完成而无需重复下载。尚未加载时，预览和场景按平台与 UID 共用一次 `/.falx/cache/<platform>/<uid>.fcook` 请求；PC 和 Android 的预览同样使用该独立工作缓冲，不替换场景贴图。保存贴图 `.meta` 后，客户端清除该 UID 的旧预览并与场景共用更新后的 Web 资源。资源浏览器通过共享单实例 `IntersectionObserver` 仅为可见卡片按需获取缩略图。 [请求队列](../../../engine/editor/ui/src/core/projectStorage.ts) · [Wasm 预览](../../../engine/editor/web/editor_web.rs) · [贴图视图](../../../engine/editor/ui/src/panels/TextureEditorView.tsx)
- **Web 播放器与独立发布服务**：发布包内含可独立启动的 `falx-web-server`（`PakSliceVfs`）与浏览器 WebGPU 播放器。播放器读取 `boot.json` 与 `shaders.fshader` 后，经 `CacheDirectoryMount<HttpFileSystem>` + `AsyncAssetStreamer` 按 `AssetUid` 异步拉取 `/.falx/cache/web/<uid>.fcook`（服务端直接从 `*.fpak` v3 切片返回），实现与编辑器一致的零原图、零 `.fpak` 全量下载渐进渲染。 [独立 Web 发布服务](../../../engine/launchers/web-server/web_server.rs) · [浏览器运行时](../../../engine/runtime/application/browser.rs)
- **Windows DX12 / PC Vulkan 播放器**：Win32 窗口 + Game/Render/RHI 三线程与独立后台 `AssetIO` 流式线程，内嵌离线 SM6 DXIL / SPIR-V `shaders.fshader`，首帧仅同步解码入口场景即激活渲染，后台从同目录多 `.fpak` v3 异步流式解码并热投递其余资产，并支持 `--verify-gpu` 与 `--verify-offscreen` 收敛后硬件回归验证。 [原生启动器](../../../engine/launchers/native/native_launcher.rs)
- **Android ARM64 Vulkan 播放器**：`NativeActivity` + Game/Render 与后台 `AssetIO` 线程，从 APK `assets/paks.json` 与非压缩 16 KiB 对齐 `.fpak` v3 异步流式加载 ASTC 资源，使用内嵌离线 SPIR-V `shaders.fshader` 渲染。 [Android 启动器](../../../engine/launchers/android/android_launcher.rs)
