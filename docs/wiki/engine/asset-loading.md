> 摘要：FalxEngine 资源标识与存储格式、签名云包的部署和增量加载、编辑器和发布包共用的 Rust 资源调度（含多阶段 `GpuReady` 状态机、取消票据与 Web `4 MiB` 分片读取）、图形管线异步准备、缩略图加载与各平台的测量方法。

# 资源加载流程、优化与多平台处理

FalxEngine 各平台共用 Rust 资源解码和异步调度。Web 编辑器与完整包保持无前端持久资产缓存，云包单独启用缓存。当前 Cook 格式版本为 7，完整包沿用 `.fpak` v3。

## 完整包和云包

在编辑器「导出 → 云包与高级配置」选择目标平台和资源方式。快捷导出仍生成完整包。云包先填入当前工程服务地址，打包时可改为独立部署服务的地址。支持内网 IPv4、内部 VPN 和回环地址，默认 HTTP 端口为 8810。Android 上 localhost 指设备本身，Web 上指运行随包服务的机器。

```powershell
falx-cli export --platform android --project examples/gameplay-ui-demo --output dist/demo-cloud.apk --cloud-server http://192.168.1.100:8810
falx-cli serve-cloud --directory examples/gameplay-ui-demo/.falx/deploy --host 0.0.0.0 --port 8810
```

CLI 的目标为 `web`、`dx12`、`vulkan` 或 `android`。省略 `--cloud-server` 即可导出完整包。云包保留平台启动器和通用引擎。小型 `boot.json` 只含协议、工程、平台、Cook 版本和验签公钥。[导出器](../../../engine/tools/cli/export.rs)将固定来源和该文件的摘要绑定到原生程序或 Web 随包服务。玩家无需填写服务器，修改 `boot.json`将导致校验失败。该机制不隐藏地址，内部 HTTP 链路不加密。

### 更新同一个启动器的内容

导出云包会在工程的 `.falx/deploy` 中生成独立部署目录。ZIP 工程使用同名的 `.deploy` 目录。此后在编辑器点「构建云资源」或在原开发机对同一工程执行下列命令，即可更新一个平台，无须重新生成客户端。

```powershell
falx-cli build-cloud --platform android --project examples/gameplay-ui-demo
```

- [资源构建](../../../engine/tools/cli/release.rs)在开发机生成平台 Shader、独立 Gameplay 和多地图依赖。DX12 用 DXIL，Vulkan 和 Android 用 SPIR-V，Web 用 WGSL。Android 保留移动端光照着色器优化。运行设备创建 PSO。
- [部署服务](../../../engine/runtime/fileloader/release.rs)仅支持 GET、HEAD 读取 `/cloud/{目标}.manifest` 和 `/cloud/objects/{摘要}`。工程服务器也映射这两条路径。保存工程不切版，旧编辑器的 `/.falx/cache/` 按需 Cook 路径继续独立工作。编辑器的 `--read-only` 仍有工程接口，公开部署只读内容应使用 `serve-cloud`。
- 构建成功后才替换目标清单。同步到其他机器时先复制 `objects`，最后替换对应的 `.manifest`，保留正在使用的旧文件。构建工具不自动上传。部署端只需复制适用该机器的 `falx-cli` 可执行文件和部署目录，无需私钥、工程源码、编辑器或 Shader 编译器。
- [签名密钥](../../../engine/tools/cli/native_project.rs)属于开发机构建账户，工程 ID 来自规范化工程路径。迁移部署目录不改变它们。切换绑定来源、工程标识、信任公钥或不兼容的协议和模块接口时需重新出包。

### 版本选择与懒加载

每个目标的清单由 64 字节 Ed25519 签名和 JSON 正文组成。正文包括入口和默认配置、场景与 UI 映射、渲染设置、模块接口版本，以及文件长度和 SHA-256 摘要。启动时校验已缓存的清单并发起一次条件读取。未变时返回 304，变化时验签并核对目标与工程。一次会话只使用这一版本。

清单更新只替换索引。首次进入时取当前平台的 Shader 库、玩法模块、入口场景和所需依赖。场景切换后按需读取其他文件，未用到的地图不产生下载。缓存损坏只重新获取受影响的对象。断网时可使用已验证的清单和已缓存的内容，缺少必需项会报告错误。不会从不同版本拼接缺项。

| 客户端 | 持久存储 |
| --- | --- |
| Windows DX12 和 Vulkan | `%LOCALAPPDATA%/FalxEngine/releases/` |
| Android ARM64 | 应用私有目录的 `cache/releases/` |
| Web | [随包服务](../../../engine/launchers/web-server/web_server.rs)在当前用户的 FalxEngine 目录校验和缓存内容，[浏览器](../../../engine/launchers/web/host/cloud-cache.js)按来源、命名空间和内容摘要使用 IndexedDB。离线使用时仍需启动随包服务 |

缓存按来源、工程、平台、信任密钥和格式版本隔离。独立服务与客户端没有自动清理旧内容的策略。Android 宿主在应用私有目录为 SO 创建只读文件，在写入前设置只读权限，加载前重新计算摘要，参见 [Android 动态代码加载建议](https://developer.android.com/about/versions/14/behavior-changes-14#safer-dynamic-code-loading)。加载独立 SO 的云包用于内部演示和开发，受 [Google Play 可执行代码分发限制](https://support.google.com/googleplay/android-developer/answer/16559646?hl=en) 约束。

## Windows 编辑器的 PC 资源

[Windows 编辑器](native-editor.md)在本机用工程服务器提供的注册表和轻量文本创建场景。PC 资产从 `/.falx/cache/pc/<uid>.fcook` 按需取得。[客户端缓存](../../../engine/launchers/editor-win/project.rs)按服务器、工程标识、Cook 版本与 UID 隔离。条件请求使用缓存字节的 SHA-256，响应为 304 时复用本地文件。下载成功后校验响应摘要，再通过临时文件替换缓存。

[构建服务](../../../engine/tools/cli/native_project.rs)签署工程标识、目标后端、协议版本及 Shader 库摘要。客户端核对已信任的 Ed25519 公钥、目标与产物格式后才安装原生程序。HTTP 本身不提供服务器身份或传输保护。

### 编辑器和发布包的职责

[EditorStream](../../../engine/editor/web/asset_stream.rs) 在 Windows 和 WebAssembly 中复用 [AsyncAssetStreamer](../../../engine/runtime/fileloader/streamer.rs)。Rust 负责按 UID 分类、去重、调度票据和统计进度。预览可提升队列优先级或复用在途读取。重新导入只撤销受影响 UID 的请求，重扫时按版本更新。旧请求的编号不再匹配时，返回的数据直接丢弃。

- Windows 的 [Rust 会话](../../../engine/launchers/editor-win/streaming.rs) 同时请求工程引导数据和签名 Shader 库。8 个读取线程负责缓存校验、网络和解压，场景队列最多容纳 12 个在途请求。会话线程每轮分批安装成品，约 4 ms 后让出执行机会。单次上传可以超过该预算。WebView2 收到工程标签、保存所需的文件版本、进度和用户主动查看的预览数据。场景的压缩包、解压结果和原生 Shader 包均留在 Rust。
- 纯 Web 编辑器将 Rust 队列编译到 Wasm。[浏览器宿主](../../../engine/launchers/web/host/engine.js) 根据读取编号执行 HTTP 和取消操作，复用 Web 播放器的 [文件适配器](../../../engine/launchers/web/host/file-system.js) 与 Rust Wasm 解压 Worker。React 接收进度，提交编辑操作。[下载器](../../../engine/launchers/web/host/download.js) 在连接中断、读取响应体失败、HTTP 408、429 或可重试的服务端错误时，分别等待 0.5、1、2 秒后重试，最多额外请求三次。取消读取和 404 不重试。[工程 Shader](shader-and-material.md#独立-shader-cook-与发布合并) 下载重试用尽时可在视口单独重试。
- Windows 和 Android 本地包从挂载的 `.fpak` 读取。两个启动器共用 [stream_root_asset_with_commands](../../../engine/runtime/fileloader/native_stream.rs)，默认并行读取和解码 6 个依赖，通过有界通道向 Game 线程移交成品所有权。此路径无需 WebView 或工程服务器。

### 渲染和加载如何并行

Windows 的[会话时钟](../../../engine/launchers/editor-win/session.rs)在视口可绘制时按约 60 Hz 尝试渲染。会话在绘制期间[请求 1 ms 计时精度](https://learn.microsoft.com/en-us/windows/win32/api/timeapi/nf-timeapi-timebeginperiod)，停止绘制或退出后释放请求。`recv_timeout` 允许编辑命令提前唤醒会话。Profiler 中 `Frame::Tick` 只覆盖帧内工作，实际调度间隔要看相邻两次 Tick 的开始时间。有在途读取时，下一帧前预留本帧渲染用时的四分之一，最多 16.7 ms，用于继续合入成品或响应编辑命令。若本帧原有的空闲时间足够，则沿用原定帧间隔。页面提供窗口尺寸并查询帧号、HUD 和覆盖层几何。暂停页面查询时，原生视口仍可提交帧。视口尺寸为零时停止绘制，资源队列继续运行。

[图形管线队列](../../../engine/runtime/rhi/wgpu/pipeline_jobs.rs) 在原生平台复用 `AsyncComputeTaskPool`，WebGPU 使用 `createRenderPipelineAsync`。交互帧的必要系统管线未就绪时，[渲染器](../../../engine/runtime/render/pipeline/pipeline.rs) 保留上一帧。材质管线由[实际可见的绘制列表按需请求](shader-and-material.md#从材质到绘制管线)。同一视图的子网格在深度和颜色管线都就绪后绘制，未完成的阴影图下一帧重绘。热更新时先用候选库检查必要系统管线，切换后首次使用的材质可能稍后显示。纯离屏帧同步创建管线。

验收时分开记录三项数据。首帧按第一次成功提交或桌面视口帧号递增计时。资源收敛看 `assetsSettled`、加载总数和失败数。当前画面所需的图形管线看 `psoWarm`。比较材质像素前应同时等资源和管线就绪。桌面端从点击连接开始测量并注明 PC 缓存状态，浏览器从页面导航开始测量。两端的起点和资源格式不同。

## 核心不变量与边界

目录式工程已移除旧单文件 `project.falx` 与 `.falx/manifest.json`，所有加载路径共同遵守四条硬约束：

1. **双标识与 UID 引用**：每个资产同时拥有稳定的 128-bit `AssetUid` 和可读的 `Package Path`。场景、材质、模型槽位等所有跨资产引用一律写入 `AssetUid`；移动或重命名源资产（同步移动伴生 `.meta`）时仅更新 `Package Path`，不产生断链。
2. **运行时只消费 Cooked 资产**：Web 编辑器与 Web 播放器在任何情况下都不通过 HTTP 读取原始 `.png`、`.jpg`、`.hdr`、`.glb`、`.gltf` 或未拆包的 `.fpak`。`ProjectServer` 对 `/assets/*`、`/project.toml`、`/settings/*` 返回 `403`，对 `/.falx/manifest.json` 等非缓存 `/.falx/*` 返回 `404`；独立 Web 发布端 `falx-web-server`（`PakSliceVfs`）对 `*.fpak`、`/paks.json`、`*.exe` 及非白名单 `/.falx/*` 统一返回 `403`。
3. **Web 的缓存范围**。Web 编辑器和完整包继续使用 `fetch` 的 `cache: "no-store"`，不将资源写入持久存储。云包仅对验证通过的 Cooked 资源启用独立的 IndexedDB 缓存。
4. **单文件无损压缩且零画质降级**：磁盘缓存与 `.fpak` v3 条目只保留单份无损 zstd 压缩文件，不生成重复 `.gz` 伴生文件。压缩优化不降低纹理分辨率、Mip 层数或像素格式精度，解压后的二进制载荷与原始 Cooked 载荷逐字节一致。

## 资产构建、封装格式与存储层

### 源资产与磁盘懒 Cook 缓存

模型预览和平台 Cook 在解码导入选项后的几何上共用 [Hybrid 派生缓存](../../../engine/tools/resource-build/hybrid_cache.rs)。缓存位于工程的 `.falx/cache/geometry/`，按源几何、布局内容和派生版本复用，缺失或损坏由工具侧补建。逻辑 Mesh 的“支持 Cluster 渲染”默认打开，重导保留设置。关闭后其他引用相同几何的模型仍可使用缓存。详见[几何与提交路径](gpu-driven-rendering.md)。

工程目录下的资产分为两类：

- **原生文本资产**（`.scene.toml`、`.ui.toml`、`.material.toml`、`.shader.toml`、`.anim.toml`、`.animgraph.json`、`.ikrig.json`、`.retarget.json`）：文件内直接嵌入 `uid` 或结构化定义，不生成 `.meta`。Web 编辑器在引导期即可直接解析并在内存中使用。
- **外部原始资产**（`.png`、`.jpg`、`.hdr`、`.glb`、`.gltf`，以及宿主机专用的 `.fbx`）：后端启动时流式扫描磁盘（不将整个工程读入内存），自动补齐伴生 `.meta` 文件并登记到 `.falx/registry.json`（`.fbx` 由 `falx-build` 宿主机 `ufbx` 在 Cook 期转码，`falx-runtime`/`wasm32`/Android 保持 100% 纯 Rust）。

构建与服务端通过 [DiskCooker](../../../engine/tools/resource-build/cook.rs) 维护按平台隔离的磁盘缓存 `.falx/cache/<platform>/<uid>.fcook` 与校验索引 `.falx/cache/<platform>/index.json`（`<platform>` 为 `web`、`pc` 或 `android`）：

- 每条缓存索引记录 `kind`、`source_hash`、`rule_hash`（基于当前平台有效 `.meta` 规则计算）、`cooker_version`、`content_hash` 与 `byte_len`。
- 请求命中且文件长度与索引一致时直接复用；未命中或规则变化时，[ProjectServer](../../../engine/tools/cli/project_server.rs) 按 `(platform, uid)` 分组，通过 Singleflight 互斥对并发构建去重，待 Cook 完成后原子写入磁盘并刷新 `index.json`。

### GLB 与 glTF 模型

[导入器](../../../engine/tools/resource-build/import_gltf.rs) 支持浮点 UV 和归一化的 8 位、16 位无符号整数 UV。模型使用 glTF 材质槽中的索引关联底色、法线、金属度与粗糙度、环境遮蔽和自发光贴图。没有材质的槽位使用引擎默认材质。

[材质导入器](../../../engine/tools/resource-build/gltf_material.rs) 按 glTF 的贴图索引查找图像，再把图像转换为项目 UID。底色与自发光使用 sRGB。金属度取 B 通道，粗糙度取 G 通道，遮蔽取 R 通道。顶点色 `COLOR_0` 与底色因子、底色贴图逐分量相乘。18 个贴图槽各自保存坐标集（`TEXCOORD_0` 到 `TEXCOORD_3`）、缩放、旋转、偏移、寻址和过滤方式。`KHR_texture_transform.texCoord` 优先于贴图原有的坐标集。

[内置 Lit](../../../engine/assets/shaders/surface/lit.wesl) 处理金属度与粗糙度、清漆、镜面反射、织物光泽、各向异性、虹彩、逆反射、自发光倍率、折射率、透射、体积衰减和色散。Unlit 模式只使用底色、顶点色和透明设置。材质贴图由编译器反射按实际激活变体直接绑定至 `@group(1)`（详见 [Shader 与材质 2.0](shader-and-material.md)）。透射读取屏幕内的不透明物体，虹彩采用三个代表波长近似计算。

模型检查器的“材质变体”把选择写到 `model.active_variant`，影响整个模型。[构建器](../../../engine/tools/resource-build/cook.rs) 优先应用单独指定的材质槽，其次查找所选变体的映射。未映射的图元沿用原始材质。内嵌材质只读，点击“提取”后，编辑器生成独立的 `.material.toml`，并在模型的 `.meta` 中用 `extracted_to` 记录新 UID。双击提取的材质即可在[材质面板](../../../engine/editor/ui/src/panels/MaterialInspector2.tsx) 编辑。源模型和已有 UID 保持不变。

[资源浏览器](../../../engine/editor/ui/src/panels/ContentBrowserPanel.tsx) 默认折叠模型。点击缩略图右侧的箭头可展开网格、材质、贴图和动作。搜索和类型筛选也能找到折叠的子资产。主资源对应第一个网格。各网格的[缩略图](../../../engine/tools/cli/mesh_thumbnail.rs)与动画片段/动画图的[姿态缩略图](../../../engine/tools/cli/animation_thumbnail.rs) 按需生成，统一缓存在 `.falx/thumbnails/<uid>.png`。

[缩略图管线](../../../engine/editor/ui/src/core/thumbnailPipeline.ts) 独立于场景资源队列。大目录的网格和列表只挂载视区及其附近的行。未命中缓存的卡片在视区停留 80 ms 后才发起请求，最多并发 4 个，按 UID 和内容哈希复用，最多保留 256 个结果。卡片离开视区、检查器切换或工程重置时释放请求，最后一个消费者离开后取消读取。状态栏单独订阅计数。工程服务允许缓存命中直接返回，同一工程同时只生成一张冷缩略图，索引序列化和落盘在工程写锁之外完成。

[模型元数据](../../../engine/tools/resource-build/meta.rs) 中的 `model.info` 记录蒙皮名称、关节列表、绑定网格、带权重的图元数量、是否提供逆绑定矩阵，以及动作名称、时长、轨道数和关键帧总数；`model.animation_compression` 记录整模型与逐片段的 `FLXANM02` 压缩档位（`lossless` / `high` / `standard` / `compact`）。模型检查器读取这些摘要，无需逐段构建动作缓存。旧版 `.meta` 缺少摘要时，[编辑器服务](../../../engine/tools/cli/project_server.rs) 在检查模型时解析源文件，重新导入后写入摘要。

[构建器](../../../engine/tools/resource-build/cook.rs) 按原有 UID 分别缓存网格（`MeshAsset` v7，含二进制 `FLXRIG01` 骨架与可选稀疏 `FLXMRP01` Morph Target）、量化动作片段（`FLXANM02`）与编译动画图（`FLXAGR02` v6）。动作目录从访问器读取时长与关键帧数，打开模型时无需解码所有动作。选中片段后，[预览控制器](../../../engine/editor/ui/src/core/motion.ts) 请求该片段的构建产物。顺序播放和全部循环会按筛选结果预取下一段。切换模型或片段后，晚到的旧请求不能改变当前姿态。

在资源浏览器双击模型可查看完整角色。双击内嵌网格可单独查看该部件，双击动作会打开所属模型并播放。动作页的搜索框决定播放范围。停止会回到当前片段起点，恢复绑定姿态会解除动画驱动。骨骼页和视口可以相互定位关节，部件页可单独控制网格显隐。

Root Motion 默认关闭，预览会抵消运动根节点相对片段起点的水平位移，保留高度和旋转。开启后可观察轨迹并让相机跟随。无法确定运动根节点时保留原始姿态。绑定无效或蒙皮程序不可用时，检查器或视口会显示原因，模型仍可静态查看。

### `FLXZ0001` 单文件无损压缩与 `.fpak` v3 容器

缓存构建版本从 4 升到 5 后，旧缓存会在下次请求时自动重建。所有经 [cook.rs](../../../engine/tools/resource-build/cook.rs) 落盘或打入 `.fpak` v3 的 `.fcook` 文件遵循统一编码规则：

- 当原始 Cooked 载荷长度不小于 `128` 字节，且经 RFC 8878 zstd（level `3`）压缩后满足 `16 + compressed.len() < raw.len()` 时，写入 Falx 统一的 16 字节封装头及压缩帧：
  - 字节 `0..8`：魔数 `FLXZ0001`（与 `FLXSCN03`、`FLXMSH01`、`FLXTEX01`、`FLXIBL01`、`FLXMAT01`、`FLXANM02`、`FLXAGR02`、`FLXRIG01`、`FLXMRP01`、`FLXPACK1` 保持一致的 8 字节 `FLX*` 自描述前缀）。
  - 字节 `8..16`：`u64` 小端原始未压缩字节长度，供解码端一次性精准预分配输出缓冲。
  - 字节 `16..`：标准 RFC 8878 zstd 压缩帧。
- 极小或不可压缩载荷保持原始未压缩 `FLX*` 字节，不产生负压缩开销。
- 运行时 [CookedAsset::decode_auto](../../../engine/runtime/fileloader/cooked.rs) 通过 `decompress_fcook_if_zstd` 统一处理三种输入：`FLXZ0001` 封装帧、裸 RFC 8878 zstd 帧（魔数 `28 B5 2F FD`）与旧未压缩 `.fcook`；其中压缩载荷经纯 Rust `ruzstd` 透明还原，随后统一按 8 字节资产魔数分派解码。

离线发布通过 [build_paks_v3](../../../engine/tools/resource-build/pak.rs) 与 [PakV3Writer](../../../engine/runtime/fileloader/mount.rs) / `PakMount` 构建并挂载 `.fpak` v3 容器（魔数 `FLXPACK1`，版本 `3`，目标标识 `1=Web`、`2=DX12`、`3=Android`、`4=PC Vulkan`）。文件内保存 `Package Path -> AssetUid` 索引表与 `AssetUid -> (偏移, 长度, 类型, 依赖列表)` 资产表，每个条目的载荷与磁盘 `.fcook` 完全同构。多包分包规则由 `settings/render.toml` 的 `pak_groups` 与输出目录 `paks.json` 驱动，按挂载优先级支持后包覆盖前包。

## 组件依赖和游戏用资产

场景源文档使用版本 2，布局源文档使用版本 1。地图入口、层级索引与 Cell 分别使用版本 8 的独立二进制文件，加载时检查版本与摘要。用于构建和预制对象的 Cooked 场景版本为 8，UI、行为和启动清单的版本为 2。源资产与缓存格式各自校验版本。行为和字体继续使用伴生元数据，编辑器在删除前扫描完整的源资产引用。

[构建工具](../../../engine/tools/resource-build/cook.rs)从全部可切换场景及工程默认资源出发。Play 与导出先剔除仅供编辑器使用的实体子树，检查剩余引用，再沿组件、行为参数、布局、字体与材质依赖收集资源。动态加载的资源可通过行为的 `asset` 属性声明。发布包的 [boot.json](../../../engine/tools/cli/project_assets.rs) 根据实际包索引生成可用路径，入口由 `entry_scene` 指定。编辑器 Play 从当前场景的未保存快照启动。

## 从打开工程到切换场景

| 操作 | 客户端读取 | 后续触发条件 |
| --- | --- | --- |
| 打开工程 | `GET /api/project/bootstrap` 获取工程身份、版本与入口等摘要 | 服务端维护完整工程索引。客户端无需下载全部注册表、源文件、伴生 Meta 和哈希 |
| 自动进入场景 | [工程请求](../../../engine/editor/ui/src/core/projectRequests.ts)先以 `GET /api/project/document?root=1&revision=…` 获取设置。所有场景都用 `POST /api/project/map` 确认目标版本 | 首先取得入口和常驻 Cell。未分区地图只有一个常驻 Cell。按需读取层级索引，打开模型定义才请求其源文档 |
| 使用视口 | 显示当前文件的 ECS 世界，读取有效 Level、选档网格、环境、动画等需求 | 网格到达后解析所用材质槽，材质到达后申请有效纹理。布局、未选动作、备选装备、其他地图有独立触发条件 |
| 浏览资产 | `/api/project/catalog` 取得指定目录的条目。打开文档、预览、缩略图各有独立请求 | 目录查询不会自动打开其中每个文档。预览允许复用在途文件 |
| Play | `/api/project/gameplay` 获取场景和 UI 的路径映射，按版本准备玩法模块 | 以当前快照创建游戏世界，行为和页面由激活的组件驱动。切图只先申请目标入口 |
| 重连与保存 | 客户端提交已知版本、打开的文档和待确认变更 | [工程服务](../../../engine/tools/cli/project_server/documents.rs)按相同工程身份返回有变化的记录和删除项。保存回执只确认对应版本，保留在途编辑 |

[地图服务](../../../engine/tools/cli/project_server/map_cache.rs)按工程版本、场景、平台、构建用途和输入取得成品。服务端单独记录引用的模型源哈希和几何版本。只改一个模型时，重新编码引用它的 Cell，未变化的 Cell 沿用原有内容对象。回执包含 `next_id` 和 `next_order`，即使远处的 Cell 没有挂载也能分配新实体号和同级顺序。可写工程在 `.falx/cache/maps-v8` 存放可重建的内容对象与版本索引。只读服务用临时存储。`GET /api/project/map/<version>/<uid>` 通过指定版本解析文件。客户端按命令票号接收结果，验证文件身份和摘要，迟到响应不得写入新会话。服务端缓存命中和外部浏览器的 `no-store` 可以同时生效。

[地图入口、层级和 Cell](../../../engine/runtime/fileloader/world_format/cell_codec.rs)各自封装文件头、版本、长度和摘要。入口记录目标平台、用途、常驻文件和各对象哈希。服务可按需返回编辑导航用的层级。发布包从场景沿入口依赖找到运行所需的 Cell。v7 缓存需要用当前工具重新 Cook。

[Cell 列目录](../../../engine/runtime/fileloader/world_format/columns.rs)按批记录源 ID 与实际组件列，另存共享块和依赖。依赖包含 UID、类型、构建摘要和估计字节。读取时核验归属、版本、范围和引用。文件内的索引只在本文件有效，不能直接当作 World 的实体号或模型句柄。解码可以借用载荷字节，安装仍要准备类型化列、解析引用和构造持有值。参见[挂载与撤回](world-streaming-and-lifecycle.md#同一帧内怎样选择和挂载-cell)。

[地图事务](../../../engine/editor/service/editor_changes.rs)冻结本次修改，`PUT /api/project/map` 按当前源版本和触及的组件核对。只在比较和生成回执时统一 JS 安全整数范围内的整数浮点写法。例如 `-0.0` 和 `0` 表示同一位置。没有浮点容差，真实差异仍引起冲突。丢失回执后可重试相同事务，结构变更要等 ECS 确认。

编辑器优先使用配置有效的 `editor_startup_scene`，游戏入口使用 `entry_scene`。工程数据请求的实现见 [projectRequests.ts](../../../engine/editor/ui/src/core/projectRequests.ts) 和 [projectStorage.ts](../../../engine/editor/ui/src/core/projectStorage.ts)。外部编辑器请求使用 `no-store`。同一会话中，已打开的文档、在途票据和运行时内存仍可复用。

### 从组件声明到画面

1. [World](../../../engine/runtime/scene/scene.rs) 挂载一个文件的全部实体。文件内记录的 UID 可以用于构建和查询。只有当前需求取得租约，详情见[世界流送](world-streaming-and-lifecycle.md)。
2. [驻留管理器](../../../engine/runtime/residency/residency.rs) 区分 CPU 读取和 GPU 使用。用 `SoftAssetRef::status` 查询不会触发加载。申请 Hard 引用、准备动作或切换 LOD 时，系统合并同一资源的请求。一个使用者可以在另一使用者仍等待 GPU 时开始采样。
3. [Web 与 Windows 编辑器](../../../engine/editor/web/asset_stream.rs)、[Web 播放器](../../../engine/runtime/application/browser.rs)以及 [Native 和 Android](../../../engine/runtime/fileloader/native_stream.rs) 消费读取、取消和淘汰动作。[地图会话](../../../engine/editor/service/map_session.rs)通过入口和对象请求供给 Cell，兼容工作台可使用已打开的文档。其他 UID 通过平台适配器读取成品。
4. [选档与需求](../../../engine/runtime/scene/streaming/lod_cut/selection.rs)分别决定要哪一档、哪些依赖需要持有。`LodLeases` 由[绑定系统](../../../engine/runtime/scene/streaming/lod_cut/binding.rs)更新。相邻档的预取和旧档的保留租约可同时存在，几何加载进度只统计目标档与固定模型的去重资源。安装网格不会自动遍历其全部素材。渲染准备根据实际绑定产生下游请求。显式的离线依赖分析与预览工具仍能遍历引用。运行时的文件完成票据只结算该次读取。
5. 在相机保持不动时，帧循环也会处理完成回执。上传成功才切换已提交的 GPU 表现。Streaming 面板可查看目标阶段、来源和失败信息。单个使用者退出后，其他持有相同文件的使用者仍可继续。
6. 发布端从启动清单的场景 UID 找到 Release 地图入口。启动、切图和嵌套 Level 先取各自入口及常驻 Cell 0，随后由 ECS 决定其他 Cell 的请求。未分区场景的全部实体都在常驻文件里。

[驻留计费](../../../engine/runtime/scene/assets.rs)包括解码后的组件映射、嵌套容器、字符串和局部表。成品文件长度不能代表内存用量。原生多线程版在写入资源仓库前用计算线程池分块累加大文件的容量，小文件及 Wasm 走串行路径。两条路径采用相同估算公式。持有者清零后还需经过宽限期和逐帧回收队列，判断泄漏时要同时检查延迟回收、列容量和仍在使用的租约。

[需求系统](../../../engine/runtime/scene/streaming/demand.rs)分别处理 Hard、环境、动画、Play、行为与 UI。玩法声明动作，动画采样只读取已经绑定的片段。资产安装、移除和就绪状态有独立的变更记录，各 World 按自己的进度消费。消费者落后超出记录范围时，重新检查相关依赖。

`geometry_progress` 统计固定网格和目标 LOD 租约中的资源，按 UID 和类型去重。共享资源保留到最后一个使用者退出，其他档位的预取不阻塞进度。连续帧按目标档和租约的差量更新计数。上传回执和预取档变化未影响目标档的持有集合时，跳过该档的重复扣减和添加。Cell 卸载时先收集它持有的目标，再释放租约。移除事件与记录不符、已有固定租约被修改、外部直接编辑 LOD，或大批量退出时，从现有租约重新统计。

同一模型可以同时持有选中档、保底档和预取档。只有网格发生变化、变更记录完整且渲染组件输入保持不变时，依赖解析可以复用其他档位的结果。复用前要匹配档位和网格 UID。材质槽编辑、成品热更和变更记录溢出仍会触发相应检查。

[租约](../../../engine/runtime/residency/residency.rs)的 `lease_id` 是包含代次的临时句柄。槽位复用后，迟到的旧回执无法释放新持有者。调用方只应原样交还句柄，跨会话标识资源仍使用 UID。

最后一个世界结束后，`pump_evictions` 按总内存和宽限期选择闲置成品。[回收队列](../../../engine/runtime/residency/eviction.rs)在租约、固定状态、CPU 或 GPU 回执变化时更新候选和字节计数。优先回收上次使用时间最早的成品，同帧依次按空闲起始时间、UID 和类型排序。重新请求会移出候选。排队索引占用额外内存，换来稳定帧无需遍历和排序整张资源表。

[上传队列](../../../engine/runtime/residency/residency.rs)只检查有 GPU 需求且 CPU 成品已就绪的候选。同一版本交给宿主后，等待回执期间不会逐帧重发。交接取消、失败重试、换版和设备重建会重新判定。成功和失败回执都带版本号。设备恢复时，有 CPU 内容的资源可以重传，已释放像素的资源需要重新读取。

### 怎样核算流量

对每次用户操作独立记录请求开始、首个可用画面、所需文件准备完成和可见材质切换。使用网络响应的编码后字节计算传输量，另记 HTTP 解码后体积、引擎解压后的成品字节和 GPU 驻留字节。浏览器的 `decodedBodySize` 仍可能包含 `FLXZ0001`。统计流量时将编辑器静态文件、工程 API、Shader、资源成品、缩略图和玩法模块分开。全局队列空闲只表示该时刻没有网络工作。

## 核心性能优化点与实测数据

历史测量中，在原开发态 `editor`（Vite 模式）下通过抓包与 Chrome CDP CPU Profile 分析 `examples/college-office`（682 个注册资产、469 个场景实际引用 `.fcook`，原始总计 `1,674.98 MiB`，含 9 张 4K `rgba8_unorm` 光照图共 `576 MiB`），定位到三大瓶颈：React 全树高频重绘（开发态下占 ~24s / 70%，含开发版 JSX 校验开销）；1.67 GiB 未压缩传输在 1 Gbps LAN 上天然需要 ~17.5s，且造成 1.96 GiB Wasm 内存驻留；单次短连接 HTTP 与 O(N²) 依赖重扫。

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

[Web 构建](../../../engine/tools/cli/web_build.rs) 与 [Web 导出](../../../engine/tools/cli/export.rs) 在宿主文件写完后执行同一个[预压缩脚本](../../../engine/tools/precompress-web.mjs)。静态编辑器和完整或云播放器都为 Wasm、JS、CSS、`.fshader` 生成 Brotli 和 Gzip 两份副本。缓存位于 `build/web-compression/`，命中时校验原件和压缩数据的 SHA-256。每次启动 `editor` 都会执行预压缩并复用未变化的文件。

[HTTP 协商](../../../engine/runtime/platform/http_server/encoding.rs) 按浏览器声明的优先级选取文件，优先级相同时优先 Brotli。各版本使用独立的 ETag，均返回 `Vary: Accept-Encoding`。允许原件时，Range 按原文件偏移读取。压缩副本缺失或比原件旧时可回退。签名云资源与 `.fpak` 仍走原有哈希校验和分段读取流程。

[工程 API 压缩](../../../engine/tools/cli/project_server/compression.rs)为工程摘要和入口文档分别缓存 Brotli 4、gzip 5 响应体，内容摘要相同的请求可以复用。其他成功的文本和 JSON 响应达到 1 KiB 时按请求协商编码。浏览器按 `Content-Encoding` 解压，工程 API 继续返回 `Cache-Control: no-store`。已编码的响应和 `.fcook` 资源不走这条文本压缩路径。

- [StaticServer](../../../engine/runtime/platform/http_server.rs) 由原先的固定 8 线程 + `Connection: close` 升级为 **64 并发受限动态线程池 + HTTP/1.1 Keep-Alive**（单连接最多 512 请求、5s 空闲超时、250ms 轮询以保证 `Shutdown::stop()` 快速退出）：内存响应路径（`RouteResult::Handled`）将响应头与首块载荷合并为单次写出；文件响应路径（`RouteResult::StaticFile`）按上限 `256 KiB` 缓冲分块流式写出。
- [ProjectServer](../../../engine/tools/cli/project_server.rs) 在缓存索引命中且请求未携带 `If-None-Match` 时，直接经 `RouteResult::StaticFile` 流式直出，避免每次请求分配 27 MiB 级整文件临时 `Vec<u8>`。在启用 HTTP/1.1 Keep-Alive 与 `FLXZ0001` 后（尚未引入 `StaticFile` 路径前），本机 6 并发拉取全盘 674 个 `.fcook`（`717.5 MiB`）已实测仅需 **`1.69s`**（**`425.6 MiB/s`**）。

### 4. 零拷贝 `TextureAssetRef` 到达即上传 GPU 与 CPU 像素释放

- 此前每张纹理需经历 `engine_input` 零填充分配 → JS 写入 Wasm 内存 → `TextureAsset::decode` 二次 `.to_vec()` 拷贝 → 长期驻留 `AssetStore` 等待下一帧 `rAF` 上传且永不释放，造成主线程多拷贝 `1,617 MiB` 且 Wasm 线性内存膨胀至 `1,965.5 MiB`。
- 优化后：
  1. [TextureAssetRef](../../../engine/runtime/fileloader/cooked.rs) 直接借用输入切片校验并解析 Mip 布局，零 `.to_vec()` 分配。
  2. `try_upload_input_texture_zero_copy`（[browser.rs](../../../engine/runtime/application/browser.rs)）在纹理到达 `editor_apply_cooked_asset` 时立即直传 WebGPU，[AssetStore](../../../engine/runtime/scene/assets.rs) 仅递增并保留版本号供 [GpuResourceCache](../../../engine/runtime/render/resource/resource.rs) 命中，上传后释放完整 CPU 载荷。为支持后续绑定扩展贴图，GPU 资源缓存对每张适用的二维纹理保留一层最长边不超过 512 像素的 Mip。非直传路径（如 IBL 与 Web 播放器）也启用 `release_cpu_textures_after_upload`。
  3. `BrowserState::input` 对 `<= 8 MiB` 输入复用同一切片高水位缓冲，避免重复 `dlmalloc` 与零填充；遇到超大 4K 光照图时，在上传后立即归还内存。
- **收益**：主线程 Wasm 线性内存峰值由 `1,965.5 MiB` 降至 **`151.2 ~ 166.3 MiB`**（下降 92%）。

### 5. 隔离 React 流式进度与文件读取

- **React 渲染隔离**：新建 [streamProgressStore.ts](../../../engine/editor/ui/src/core/streamProgressStore.ts)，将高频变动的 `streamProgress` 从 [editorStore.ts](../../../engine/editor/ui/src/core/editorStore.ts) 迁出，并在 `ProjectClient.reportProgress()` 内做 `100ms` 节流（`settled` 与状态翻转瞬间直刷，`canvas.dataset` 保持同步更新）。状态栏进度标签（[WorkbenchShell.tsx](../../../engine/editor/ui/src/shell/WorkbenchShell.tsx)）与视口角标（[ViewportStage.tsx](../../../engine/editor/ui/src/panels/ViewportStage.tsx)）拆分为独立叶子订阅组件，主要工作台面板收窄 `useShallow` 订阅；同时，[ContentBrowserPanel.tsx](../../../engine/editor/ui/src/panels/ContentBrowserPanel.tsx) 全部资源卡片改为共用单实例 `IntersectionObserver`。上述改动消除了流式加载期间的全树重绘（优化前开发态下约占 24s）以及按资产卡片逐一创建观察器（`college-office` 共 682 个注册资产）的开销。
- [资源操作](../../../engine/editor/asset_ops.rs)将明确请求的预览与视口需求分开。已完成文件的下游需求由对应的 ECS 系统评估。

### 6. 启动阶段并行化与流式期间视口重绘节流

- [WasmEngineBridge.init](../../../engine/editor/ui/src/core/wasmBridge.ts) 在 `t = 0` 并行执行 `createEngine`、`shaders.fshader` 拉取、`/api/project/bootstrap` 拉取与 `getSharedZstdPool().prewarm()`，使 4~6 个后台 Worker 在 WebGPU 设备初始化期间即完成 Wasm 编译预热。
- [engine.js](../../../engine/launchers/web/host/engine.js) 在编辑器流式加载期间（`assetsSettled === "false"`）将 `engine_tick` 重绘节奏控制在约 `25 FPS`（`40ms` 间隔），在保持渐进渲染流畅的同时，释放主线程与 GPU 命令队列给纹理上传；全部资产收敛后立即恢复全速 `requestAnimationFrame`。

### `examples/college-office` 实测汇总

#### 2026-12-22 编辑器复测

历史测试环境为本机 Windows、RTX 5070、Vite 开发服务，服务端 Cook 缓存已热。739 个实体、883 个注册资产。场景引用 469 个不同的外部资产，包括 348 张纹理（含 9 张光照图）、120 个网格和 1 份 IBL。统计截止到 `assetsSettled`，耗时包含首帧之后的渐进加载。Web 从导航开始计时，桌面端从点击连接开始计时。

| 路径 | 本轮优化前 | 本轮优化后 | 成品数据量 |
| --- | --- | --- | --- |
| Windows DX12，客户端缓存已热，视口约 33 帧/秒 | 17.8–20.2 秒 | 3.38–3.74 秒（首轮改造） | 918.26 MiB 本地缓存，场景成品经过 WebView2 的字节数为 0 |
| Windows DX12，客户端缓存为空 | 未测 | 4.26 秒（首轮改造，单次） | 918.26 MiB 写入客户端缓存 |
| Windows DX12，客户端缓存已热，视口约 7 帧/秒 | 8.16–9.80 秒（仅缺慢帧调度） | 6.28–6.99 秒（三次） | 同一份 918.26 MiB 缓存副本 |
| Edge WebGPU，无前端缓存 | 11–12.5 秒 | 6.41–6.82 秒 | 716.25 MiB，原图请求为 0 |

Web 首次 GPU 提交在 1.19–1.29 秒，当前帧所需图形管线全部就绪在 3.63–6.35 秒。桌面端暂停页面帧查询 950 ms，原生帧号在两组测试中分别前进 31–32 帧和 5–8 帧。低帧率下最终版三次首帧用时 1.65–1.93 秒。另一次对照中管线冷启动，资源在 3.55 秒时已全部就绪，首帧直到 6.41 秒才出现，因此单独记录。以上为同机样本，首次 GPU 提交不代表画面完整。

独立缩略图测试使用 128 张服务端已缓存的图，耗时由约 6.0 秒降到 0.33–0.52 秒。场景默认首屏只请求几张图，不能把这项批量测试的收益加到场景耗时上。

#### 2026-12-14 历史基线

测试条件：Windows 本机，Edge 无头 WebGPU，服务端磁盘热缓存态（优化后使用 release `falx-cli`），全请求与响应禁用缓存（`no-store`）且零浏览器缓存，682 注册资产 / 469 场景实际引用 `.fcook`。

| 场景 | 历史 `psoWarm` | 完整收敛 `settled` | `.fcook` 传输量 | Wasm 内存峰值 | 前端缓存 / 原图请求 |
| --- | --- | --- | --- | --- | --- |
| 优化前基准（历史开发态 `editor`，Vite 模式） | `1.15 ~ 1.94s` | `40.0 ~ 42.2s` | `1,674.98 MiB` | `1,965.5 MiB` | `0 / 0` |
| **优化后：历史开发态 `editor`（Vite HMR）** | **`2.26s`** | **`6.44s`** | **`715.93 MiB`** | **`153.3 MiB`** | **`0 / 0`** |
| **优化后：本地 `serve`（纯净测量）** | **`0.82s`**（冷首开 `1.67s`） | **`4.69s`**（冷首开 `6.27s`） | **`715.93 MiB`** | **`151.2 MiB`** | **`0 / 0`** |
| **优化后：模拟 1 Gbps LAN（`100 MiB/s`, `1ms`）** | **`0.99s`** | **`9.22s`** | **`715.93 MiB`** | **`166.3 MiB`** | **`0 / 0`** |

## 多平台处理策略

### 1. 各平台的贴图格式、尺寸与硬件回退

编辑器与 [DiskCooker](../../../engine/tools/resource-build/cook.rs) 共用 [texture-defaults.json](../../../engine/tools/resource-build/texture-defaults.json) 预设。「项目设置 → 贴图压缩」按 PC、Web、Android 分开设置 Auto 最长边、各类型的最低 PSNR 和默认格式。项目覆写保存在 `settings/textures.json`，未配置的项继承引擎预设。下表中的 PSNR 依次为 PC、Web、Android 的门槛。

| 贴图类型（`texture_type`） | 色彩空间 | 默认 Mips | 最低 PSNR（dB） | PC（DX12 / Vulkan）默认 | Web（WebGPU）默认 | Android（Vulkan）默认 |
| --- | --- | --- | --- | --- | --- | --- |
| `color`（颜色 / 反照率） | sRGB | 开 | 42 / 38 / 36 | `bc7_rgba_unorm_srgb` | `bc3_rgba_unorm_srgb` | `astc4x4_unorm_srgb` |
| `normal`（法线） | Linear | 开 | 44 / 40 / 38 | `bc5_rg_unorm` | `bc5_rg_unorm` | `astc4x4_unorm` |
| `masks`（金属度/粗糙度/遮蔽） | Linear | 开 | 44 / 40 / 38 | `bc7_rgba_unorm` | `bc3_rgba_unorm` | `astc4x4_unorm` |
| `grayscale`（灰度） | Linear | 开 | 43 / 39 / 37 | `bc4_r_unorm` | `bc4_r_unorm` | `astc4x4_unorm` |
| `height`（高度） | Linear | 开 | 46 / 42 / 40 | `bc4_r_unorm` | `bc4_r_unorm` | `astc4x4_unorm` |
| `lightmap`（烘焙光照图） | Linear | 关 | 44 / 40 / 38 | `rgba8_unorm` | `rgba8_unorm` | `astc4x4_unorm` |
| `ui`（界面贴图） | sRGB | 关 | 48 / 45 / 44 | `rgba8_unorm_srgb` | `rgba8_unorm_srgb` | `rgba8_unorm_srgb` |
| 高度转细节（`packed_detail`） | Linear | 依配置 | 46 / 42 / 40 | `rgba8_unorm` | `rgba8_unorm` | `astc4x4_unorm` |
| `custom`（自定义） | 依配置 | 依配置 | 44 / 40 / 38 | 逐图指定 | 逐图指定 | 逐图指定 |

新贴图默认使用 Auto。PC 最长边上限为 2048，Web 和 Android 为 1024。编辑器显示当前查看平台的实际 Cook 尺寸。单张贴图优先取 `[texture.platforms.<p>]`，其次取通用的 `[texture]`。未填 `max_size` 时继承，指定数字时跳过自动选档，`0` 表示不限。平台可用 `auto_size = true` 单独恢复 Auto。格式和尺寸独立继承。已有显式设置继续生效。

[自动选档](../../../engine/tools/resource-build/texture_auto_size.rs) 先限制最长边，按块对齐，用目标平台的实际格式编码和解码作为基准。随后按 2 的幂逐档降低最长边，最低尝试 64 像素。候选结果解码后按像素中心双线性采样回基准尺寸，各通道 PSNR 都达标才继续。仅统计发生变化的像素时，均方根误差最多为全图容许值的两倍，避免大块纯色掩盖小面积发光或遮罩细节。已选择的尺寸用于生成后续 Mip 层，结果随有效规则缓存，不改原图。最终整份 `.fcook` 尝试用 Zstd 无损压缩，包含封装头后确实变小才采用。

为保证跨 GPU 架构兼容，管线额外处理两项边界条件：

- **块尺寸对齐**：BC 压缩要求基底尺寸为 `4×4` 倍数，ASTC 4x4 / 6x6 要求为 `4×4` / `6×6` 倍数，Cook 阶段自动将非整倍原图对齐到块尺寸倍数；未压缩 `rgba8` 保留原始尺寸。
- **运行时压缩格式软解回退**：[GpuResourceCache](../../../engine/runtime/render/resource/resource.rs)（软解实现见 [decode.rs](../../../engine/runtime/render/resource/decode.rs)）上传前检查当前设备能力（`compressed_bc` / `compressed_astc` 与有效块对齐尺寸）。若目标硬件不支持该压缩格式（例如在仅支持 BC 的桌面浏览器中预览 Android ASTC 贴图，或在不支持 BC 的设备上打开 Web 场景），则自动通过纯 Rust 软解器透明解码为 `RGBA8` 上传，确保始终可用。

### 2. 编辑器和完整包的运行时、容器、Shader 与解压策略对照

| 维度 | Web 编辑器（`editor` / `serve`） | 独立 Web 发布（`falx-web-server`） | Windows 原生（DX12 / PC Vulkan） | Android（ARM64 Vulkan APK） |
| --- | --- | --- | --- | --- |
| **Cook 平台** | `web`（支持按需预览 `pc`/`android`） | `web` | `pc` | `android` |
| **资产来源** | 磁盘 `.falx/cache/<p>/<uid>.fcook`（懒 Cook） | 后端 `PakSliceVfs` 切片读取 `*.fpak` v3 | 同目录 `*.fpak` v3（`LocalFileSystem`） | APK `assets/*.fpak` v3（非压缩，`AssetManager`） |
| **`.fpak` 目标 ID** | 不适用（导出时打包） | `1`（`WEB_PACKAGE_TARGET`） | `2`（DX12）/ `4`（PC Vulkan） | `3`（`ANDROID_PACKAGE_TARGET`） |
| **Shader 产物** | 内置 `shaders.fshader` 与 `/api/shaders/manifest` 指向的工程增量对象 | 离线 WGSL `shaders.fshader` | 内嵌离线 SM6 DXIL / SPIR-V | 内嵌离线 SPIR-V |
| **zstd 解压方式** | 4~6× `zstd-worker.js` 并行解压（`falx-zstd-decoder`） | 共用同一 `zstd-pool.js` 后台 Worker 池 | 后台 `AssetIO` 线程池纯 Rust `ruzstd` | 后台 `AssetIO` 线程池纯 Rust `ruzstd` |
| **并发与投递** | `EditorStream` 最大 24 并发 + Keep-Alive | `AsyncAssetStreamer`（`max_in_flight: 10`） | `AsyncAssetStreamer`（`max_in_flight: 6`）+ `sync_channel(32)` | `AsyncAssetStreamer`（`max_in_flight: 6`）+ `sync_channel(32)` |
| **纹理上传与内存** | `TextureAssetRef` 零拷贝直传 WebGPU，释放 CPU 像素 | 上传后释放 CPU 像素（`release_cpu_textures_after_upload`） | 按帧由 `GpuResourceCache` 按需上传 | 按帧由 `GpuResourceCache` 按需上传（采样器各向异性上限 4x） |

### 3. 局域网与浏览器兼容性处理

- **不依赖 HTTP `Content-Encoding: zstd`**：Chromium / Edge 在明文 `http://` 局域网下不会发送 `Accept-Encoding: zstd` 请求头。采用统一的 `FLXZ0001` 单文件存储，配合客户端 Web Worker 中的 `ruzstd` 解压后，本机 `127.0.0.1`、明文局域网 `http://<LAN-IP>:8810` 与 `https://` 具备完全一致的压缩率、并发解压速度与协议行为。
- **局域网同源与 WebGPU 上下文**：服务端通过 `Host` / `Origin` 同源校验允许跨机器局域网访问，同时不放宽跨站写权限；非 `localhost` 的明文 `http://` 来源受浏览器安全上下文限制，会隐藏 `navigator.gpu`，因此局域网访问需配合 HTTPS，或在 Chromium/Edge 中将目标源加入 `#unsafely-treat-insecure-origin-as-secure` 白名单。

## 相关文档与代码索引

- 总体架构：[公共架构与数据流](architecture.md) · [资源生命周期与世界流送分区](world-streaming-and-lifecycle.md)（含确定性 `AssetLease`、CPU/VRAM 预算淘汰、`WorldManifest`/`CellAsset` 数值距离分桶、浏览器 `4 MiB` 分片解除 `16 MiB` 上限与 `falx-cli analyze`）
- 规格与实施记录：[资源生命周期与世界流送分区](../../scope/2026-12-25-resource-lifecycle-and-world-streaming.md) · [VFS/Cook/异步流式架构](../../scope/2026-12-14-vfs-cook-async-streaming.md) · [10 秒内 zstd 流式加载优化规格](../../scope/2026-12-14-zstd-streaming-under-10s.md)
- 核心实现：[cooked.rs](../../../engine/runtime/fileloader/cooked.rs) · [mount.rs](../../../engine/runtime/fileloader/mount.rs) · [streamer.rs](../../../engine/runtime/fileloader/streamer.rs) · [cook.rs](../../../engine/tools/resource-build/cook.rs) · [project_server.rs](../../../engine/tools/cli/project_server.rs) · [web_server.rs](../../../engine/launchers/web-server/web_server.rs) · [zstd-pool.js](../../../engine/launchers/web/host/zstd-pool.js) · [projectStorage.ts](../../../engine/editor/ui/src/core/projectStorage.ts)
