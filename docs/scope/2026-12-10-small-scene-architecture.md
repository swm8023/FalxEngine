> 由 scope skill 于 2026-12-10 生成
> 状态：已批准 2026-12-10
> 读者：实施 Agent 与审阅者

# FalxEngine 小型场景工程架构、资产管线、场景渲染组织与编辑器工作台

## 目标

将 FalxEngine 从仅支持内置原语和单文件工程快照的原型演进为完整的资产驱动 3D 场景体系。建立统一的目录式工程结构、原生 TOML 与外部源资源 `.meta` 规则、按平台懒压缩 Cook 管线、支持多 `.fpak` 挂载的运行加载层、组件化场景与极简两桶增量渲染组织，以及包含资源浏览器与独立贴图/模型/材质编辑器的浏览器工作台；最终交付可编辑、可预览并可导出到 Web（WebGPU）、Windows（DX12 / PC Vulkan）与 Android（ARM64 Vulkan）的标准小型 3D PBR 场景。

## 决策基线

### 需求决策

| 编号 | 结论 |
| --- | --- |
| R1 | 将工程目录与资产管线、场景与渲染数据组织、编辑器资源工具链、小型场景样例合并为同一规格统一收敛与交付。 |
| R2 | 小型场景能力边界定位为展示增强档：支持静态外部模型（glTF/GLB，多子网格与多材质槽）、完整 PBR 贴图通道（BaseColor / Normal / MetallicRoughness / Occlusion / Emissive）、多光源（方向光 + 点光源 + 聚光灯）、方向光实时阴影（Shadow Map）、环境天空盒与 IBL 反射、基础节点变换动画（TRS 关键帧）、场景父子层级与多场景工程，并覆盖 Web、DX12、PC Vulkan、Android Vulkan 四端导出运行。 |
| R3 | 明确不做：游戏脚本运行、物理系统、音频系统、骨骼蒙皮动画、延迟渲染、多人实时协作编辑。 |
| R4 | 工程目录采用统一结构：根目录包含 `project.toml`、`assets/`、`scripts/`、`settings/` 和 `.falx/`。`assets/` 内完全由项目自由组织，不强制固定子目录名；`scripts/` 与 `assets/` 同级作为后续脚本系统占位目录，本期扫描与打包自动忽略且不报错。 |
| R5 | 编辑器采用四区工作台（左场景层级树、底资源浏览器、右上下文属性检视器、中间多标签视口区），支持在独立标签页中预览和编辑贴图、模型与材质资产；浏览器编辑器沿用零前端打包链的模块化原生 HTML/CSS/ESM JS + Rust/Wasm。 |
| R6 | 彻底移除旧单文件快照 `project.falx`（v1/v2）和兼容顶点色管线（`Legacy`）；本地目录（File System Access API / OPFS）与 HTTP 目录工程直接迁移到目录式工程，同时保留工程 ZIP 导入/导出作为分发手段。 |
| R7 | 将现有 `examples/pbr/` 迁移到新目录工程格式，并新增 `examples/small-scene/` 作为完整小型 PBR 3D 场景的四端验收基准。 |

### 技术决策

| 编号 | 结论 |
| --- | --- |
| T1 | 原生 TOML 资产（`.scene.toml`、`.material.toml`、`.shader.toml`、`.anim.toml`）直接内嵌 `uid` 与配置，不生成 `.meta`；外部原始资源（`.png`、`.jpg`、`.hdr`、`.glb`、`.gltf`）采用 `源文件 + .meta`，资源类型由扩展名与 `.meta` 识别。 |
| T2 | 复合外部源资源（如 `.glb`/`.gltf`）在单个 `.meta` 中声明多个子资产，以无扩展名的逻辑 Package Path 暴露主资产与点号子路径（如 `/assets/arts/hero`、`/assets/arts/hero.body`、`/assets/arts/hero.idle`），支持在 `.meta` 重定向材质槽及一键提取为独立文件。内置引擎资产挂载于 `/engine/...`。 |
| T3 | 资产文件内部跨资产关联仅存储稳定 `AssetUid`（128-bit UUID），不冗余写入易过期路径；运行时与编辑器加载 API 统一通过逻辑 Package Path 经 `AssetRegistry` 映射为 `AssetUid`，严格只从编译后存储（`.falx/cache/<platform>/` 或 `.fpak`）读取，从不直接加载源文件。 |
| T4 | 贴图 `.meta` 定义通用采样/色彩/Mipmap/最大尺寸规则及分平台压缩目标（PC：`bc1`/`bc3`/`bc4`/`bc5`/`bc7`/`rgba8`/`rgba16f`；Android：`astc_4x4`/`astc_6x6`/`rgba8`/`rgba16f`；Web：按适配器能力选择 `bc`/`astc` 或回退 `rgba8`）。Cook 按 `(源内容哈希, 目标平台规则哈希)` 执行按平台 Lazy 压缩与 IBL 离线预计算，结果落入 `.falx/cache/<platform>/`。 |
| T5 | 运行资源（Mesh、Texture、IBL、Material、ShaderLib、Animation、Scene）各自编码为独立 typed 二进制条目并记录显式依赖图；`FileLoader` 抽象统一的多源挂载层，编辑态挂载 `.falx/cache/<platform>/`，发布态支持按优先级挂载单个或多个 `.fpak` 包。 |
| T6 | 场景层 `World` ECS 彻底组件化（`Name`、`LocalTransform`/`WorldTransform`、`Hierarchy`、`MeshRenderer`、`Light`、`Camera`、`Environment`、`TransformAnimator`），实体仅持轻量间接句柄 `AssetHandle<T>` / `AssetUid`，移除 `Application` 外挂材质表。 |
| T7 | 自研 `SparseSet<T>` 增加组件级自动 `changed_tick` 与移除追踪。`World → RenderScene` 增量同步仅保留两个桶：**Transform 桶**（矩阵更新）与 **RenderState 桶**（渲染组件增删及状态变化时整块替换对应 `RenderProxy`）。 |
| T8 | 资源内容更新与场景同步正交解耦：加载或热更新资源时直接在 `AssetStore` 与 `GpuResourceCache` 的间接句柄槽位原地替换底层 CPU/GPU 对象（含 `GpuMaterial` 内部的贴图与 PSO 变体重绑），无需触发场景实体标脏。 |
| T9 | 渲染管线统一为基于 `RenderGraph` 调度的前向 PBR 管线：`ShadowMapPass` → `ForwardOpaquePass`（标准 PBR 多贴图 + 多光源 + 方向光阴影 + IBL）→ `SkyboxPass` → `ToneMapPass`。 |

## 设计视图

### 功能设计

#### 1. 工程组织、打开、保存与导出
- 用户可在浏览器编辑器中通过“新建工程”（暂存 OPFS）、“打开目录”（File System Access API 授权本地工程目录）、“打开 HTTP 工程”（通过工程清单按需读取，支持条件 PUT 写回单文件）或“导入/导出工程 ZIP”管理同一个目录式工程。
- 扫描或打开工程时，编辑器自动校验 `project.toml`，扫描 `assets/` 自由目录树（跳过 `.falx/`、`scripts/`、隐藏目录）：对缺少 `.meta` 的外部源资源自动生成默认 `.meta` 与 `AssetUid`，重建内存与 `.falx/registry.json` 的 `PackagePath ↔ AssetUid` 映射；若同一目录内出现同名冲突导致 Package Path 碰撞，给出明确诊断并拒绝注册冲突项。
- 导出 Web、DX12、PC Vulkan 或 Android APK 时，CLI 与本地编辑器同源导出 API 共用同一构建入口：从入口场景及工程引用的全部资产收集依赖闭包，按目标平台执行 Lazy Cook（命中 `.falx/cache/<platform>/` 直接复用），输出平台对应的 `.fpak` 包、Shader 产物与运行宿主。

#### 2. 资源浏览器与导入工作流
- 底部资源浏览器仅展示 `assets/` 目录树与当前目录内的受管资产（隐藏原始 `.meta` 伴生文件），支持文件夹导航、网格/列表切换、按资产类型（Scene / Model / Mesh / Texture / HDRI / Material / Shader / Animation）与关键字筛选、以及查看每个资产的 Package Path 与 `AssetUid`。
- 支持拖入或按钮导入本地 `.glb`/`.gltf`、`.png`/`.jpg`、`.hdr` 文件至当前目录，自动落盘源文件、生成 `.meta`、注册资产并立即可见；支持新建文件夹、新建 `.material.toml` / `.scene.toml`、重命名、移动、删除（删除前检查反向引用并提示受影响资产）。
- 重命名或移动资产时，源文件和对应 `.meta` 同步移动并刷新 `AssetRegistry`，因为引用方 TOML 存的是 `AssetUid`，无需批量改写引用文件即可保持全工程不断链。
- 支持从资源浏览器直接将模型拖拽到主视口或场景树生成实例化层级，或将材质/贴图/动画/IBL 拖拽至 Inspector 对应资产槽位。

#### 3. 独立资产编辑器与场景编辑
- **主场景编辑标签页**：左侧场景树支持父子拖拽挂载、重命名、显隐切换、新增空节点/模型实例/方向光/点光源/聚光灯/相机/环境节点与删除；中间 3D 视口支持轨道与漫游相机、点击拾取、变换调节及当前场景节点变换动画的播放/暂停/进度预览；右侧 Inspector 按选中实体动态展示 Transform、Hierarchy 与各组件属性。
- **贴图编辑器标签页**：双击贴图或 HDRI 打开；显示当前目标平台编译后预览（以及通道切换：RGBA / R / G / B / A、Mipmap 级数切换、分辨率/格式/字节占用统计），右侧编辑 `.meta` 的色彩空间、Mipmap、最大尺寸、采样器与 PC/Android/Web 压缩格式，应用后触发当前平台 Lazy Re-cook 并即时刷新贴图预览与主场景中所有使用该贴图的材质。
- **模型编辑器标签页**：双击 `.glb`/`.gltf` 打开；独立 3D 预览视口支持轨道观察、线框/法线/包围盒可视化切换、以及内嵌变换动画播放；侧栏展示模型节点树与 `.meta` 声明的子资产列表（如 `hero.body`、`hero.idle`），支持将任意材质槽重定向到工程内的材质资产，或一键将内嵌材质/贴图/动画提取为独立资产文件。
- **材质编辑器标签页**：双击 `.material.toml` 打开；独立 3D 预览视口（支持球体/立方体切换与环境光预览），右侧选择内置或自定义 Shader、实时调节 BaseColor / Metallic / Roughness / NormalScale / OcclusionStrength / Emissive / AlphaCutoff 参数并绑定各贴图槽，修改通过间接句柄原地更新并同步反映到主场景视口。
- **撤销/重做与失败处理**：场景结构编辑与资产参数修改纳入编辑历史事务；权限失效、HTTP 条件写入冲突、损坏源文件、缺失依赖资产或压缩失败时返回带资产路径与阶段的可见错误，不破坏磁盘已有文件与未保存状态。

### 技术设计

#### 整体方案

系统保持 `falx-runtime` 与 `falx-editor` / `engine/tools/` 严格单向依赖：`runtime` 仅认识运行资源格式、`AssetUid`、Package Path 索引和挂载源，不解析 `.meta`、`.glb`、`.png` 或 `.hdr`；所有源资源导入、`.meta` 维护、分平台 Lazy Cook 与 `.fpak` 打包由 `falx-build`（供 CLI 与浏览器 Wasm 编辑器共用）和 `falx-shader-build` 完成。

```mermaid
flowchart LR
    subgraph Authoring["工程目录 (本地 / OPFS / HTTP)"]
        Proj["project.toml + settings/"]
        Assets["assets/ (自由目录: TOML + 源文件/.meta)"]
        Scripts["scripts/ (占位忽略)"]
    end

    subgraph Pipeline["AssetRegistry 与 Lazy Cook (falx-build / falx-shader-build)"]
        Reg["AssetRegistry (PackagePath ↔ AssetUid)"]
        Cook["分平台 Lazy Cooker (Mesh / BC-ASTC Texture / IBL / Anim / Material / Scene)"]
        Cache[".falx/cache/<platform>/"]
        Paks["多 .fpak 包 (导出)"]
    end

    subgraph Runtime["falx-runtime (Web / DX12 / PC Vulkan / Android Vulkan)"]
        Mount["FileLoader (多源/多Pak挂载表)"]
        Store["AssetStore + GpuResourceCache (间接句柄槽位)"]
        World["World ECS (组件 + changed_tick)"]
        Render["RenderScene (RenderProxy)"]
        Graph["RenderGraph: Shadow → ForwardPBR → Skybox → ToneMap"]
    end

    Assets --> Reg
    Assets --> Cook
    Proj --> Cook
    Cook --> Cache
    Cook --> Paks
    Cache --> Mount
    Paks --> Mount
    Reg --> Mount
    Mount -->|按间接句柄原地更新| Store
    World -->|Transform / RenderState 两桶增量| Render
    Render -->|绘制时解引用句柄| Store
    Render --> Graph
```

#### 关键结构

##### 1. 工程与元数据布局
- `project.toml`：记录工程 `name`、`engine_version`、`entry_scene`（`AssetUid`）、默认环境与渲染配置入口。
- `settings/`：保存渲染默认设置（如阴影分辨率、最大光源数、曝光/ToneMap 默认值）与各平台导出/打包分包规则配置。
- 原生 TOML 资产（无 `.meta`）：
  - `.scene.toml`：`uid`、实体树（`id`、`parent`、`name`、本地 `transform`、挂载组件 `mesh_renderer` / `light` / `camera` / `environment` / `animator`，所有外部引用均为 `AssetUid`）。
  - `.material.toml`：`uid`、`shader`（`AssetUid`）、标量与颜色参数、各 PBR 贴图槽（`base_color`、`normal`、`metallic_roughness`、`occlusion`、`emissive` 的 `AssetUid`）、双面与裁剪选项。
  - `.shader.toml`：`uid`、`source`（`.wesl` 相对路径）、Pass 与变体声明。
  - `.anim.toml`：`uid`、`duration`、`looping`、目标路径与 TRS 关键帧轨道。
- 外部源资产 `.meta`（与源文件同名追加 `.meta`，如 `tiles.png.meta`、`house.glb.meta`）：
  - 通用头：`uid`、`kind`（`texture` / `hdri` / `model`）、`importer_version`。
  - 贴图配置：`color_space`（`srgb`/`linear`）、`generate_mips`、`max_size`、`sampler`（wrap/filter）、`[platforms.pc]` / `[platforms.android]` / `[platforms.web]` 的格式与质量覆盖（`bc1`/`bc3`/`bc4`/`bc5`/`bc7`/`astc_4x4`/`astc_6x6`/`rgba8`/`rgba16f`）。
  - HDRI 配置：`skybox_size`、`prefilter_size`、`irradiance_size` 及平台格式规则。
  - 模型配置：`scale`、`generate_tangents`、`[[sub_assets]]`（每项含 `sub_name`、`kind`、`uid`、可选提取状态）以及 `[material_overrides]`（槽位到外部材质 `AssetUid` 的映射）。

##### 2. 运行资源二进制格式与多 `.fpak` 容器
- 包容器 `FLXPACK1`（升级为版本 3）：包头 + 平台标识 + 挂载清单区（`PackagePath → AssetUid` 字符串表，支持无目录清单运行）+ 条目索引区（`AssetUid`、`ResourceKind`、`offset`、`length`、`content_hash`、`dependencies: Vec<AssetUid>`）+ 数据区；解除旧版 16 MiB 单条目硬上限（提升至适合带 Mipmap 贴图与中型网格的安全上限，仍保持单条与总包边界校验）。
- 独立 `ResourceKind` 二进制载荷：
  - `Mesh`：位置、法线、切线（`vec4`）、UV0 顶点流、索引流、子网格区间与默认材质槽列表、局部 AABB。
  - `Texture`：宽度、高度、Mip 级数、维度（2D/Cube）、`PixelFormat`（含 `Bc1`/`Bc3`/`Bc4`/`Bc5`/`Bc7`/`Astc4x4`/`Astc6x6`/`Rgba8Unorm`/`Rgba8UnormSrgb`/`Rgba16Float`）、采样器参数与各 Mip 字节区间。
  - `Ibl`：Skybox CubeMap、Specular Prefilter CubeMap Mip 链、Diffuse Irradiance（CubeMap 或 SH 系数）与 BRDF LUT 引用/数据。
  - `Material`：`shader_uid`、参数块、贴图槽 `AssetUid` 列表与渲染状态（双面/AlphaMode/AlphaCutoff）。
  - `ShaderLibrary`：Web 交付链接后 WGSL 与反射元数据；DX12/Vulkan 原生播放器按目标嵌入离线 DXIL/SPIR-V 并通过 `AssetUid` 匹配。
  - `AnimationClip`：时长、循环标志与按节点路径索引的平移/旋转/缩放关键帧采样表。
  - `Scene`：实体表、父子索引与组件运行快照（仅引用上述运行资源的 `AssetUid`）。
- 多源/多包挂载层 `FileLoader`：维护按优先级排序的 `CookedMount` 列表（编辑态挂载 `.falx/cache/<platform>/` + 内置引擎资源源；发布态挂载 `engine.fpak`、`game.fpak` 或按配置拆分的多个 `.fpak`）。解析 `PackagePath` 时查合并索引得 `AssetUid`，再按高优先级命中对应挂载源并按拓扑序异步加载依赖。

##### 3. 场景层、间接句柄资产池与渲染层结构
- **间接句柄与资产池**：
  - `AssetHandle<T>` 为紧凑槽位句柄（关联唯一 `AssetUid`），由 `AssetStore` 分配与维护。
  - `AssetStore` 保存 CPU 侧已加载运行资产（含占位回退资源如默认白图/默认灰材质），`GpuResourceCache` 按同一槽位/UID 维护对应 `GpuMesh`、`GpuTexture`、`GpuIbl`、`GpuMaterial`。
  - 资产加载完成或编辑态 Re-cook 后，直接原地替换槽位内容并释放旧 GPU 资源（延后至在途帧提交完成后回收），不触发场景同步事件。
- **场景层（`World` ECS）**：
  - `SparseSet<T>` 增加 `ticks: Vec<u64>`（`insert` 与 `get_mut` 自动写入当前 `world_tick`）和每组件类型移除列表。
  - 核心组件：`Name`、`LocalTransform`、`WorldTransform`、`Parent` / `Children`、`MeshRenderer { mesh: AssetHandle<Mesh>, materials: Vec<AssetHandle<Material>>, visible, cast_shadow, receive_shadow }`、`Light { kind: Directional | Point | Spot, color, intensity, range, inner_cone, outer_cone, cast_shadow, shadow_bias }`、`Camera`、`Environment { ibl: AssetHandle<Ibl>, skybox_intensity, ibl_intensity, ambient_fallback }`、`TransformAnimator { clip: AssetHandle<AnimationClip>, time, speed, playing, looping }`。
  - 每帧 Game 调度顺序：`TransformAnimator` 采样更新 `LocalTransform` → `Hierarchy` 拓扑传播更新 `WorldTransform`（仅向下传播脏子树）→ 提取两桶增量交接包。
- **两桶增量同步与渲染层（`RenderScene`）**：
  - 同步消息 `SceneDelta` 仅包含：
    1. `transforms: Vec<(Entity, Mat4, Mat4)>`（`WorldTransform` 发生变化的实体及其模型/法线矩阵）；
    2. `render_states: Vec<RenderStateDelta>`（`MeshRenderer` / `Light` / `Environment` / `Camera` 发生新增、修改或移除的实体及其整块代理描述）。
  - `RenderScene` 持有持久化的 `MeshProxy`、`LightProxy`、`EnvironmentProxy` 与 `CameraProxy`，按 `SceneDelta` 原地更新。
  - `RenderGraph` 每帧为每个活跃 `GameView`（包括编辑器主场景视口与各资产预览标签页视口）组织 Pass：
    1. `ShadowMapPass`：选取开启阴影的主方向光，按场景包围盒计算正交光空间矩阵，渲染所有可见且 `cast_shadow = true` 的 `MeshProxy` 到深度图（Depth32Float / Depth24）。
    2. `ForwardOpaquePass`：读取方向光阴影图、光源数组 Uniform、当前 `Environment` 的 `GpuIbl` 以及每个子网格的 `GpuMesh` 和 `GpuMaterial`（含 BaseColor / Normal / MetallicRoughness / Occlusion / Emissive 与法线切线空间计算、PCF 软阴影、Direct + IBL 合成），写入 HDR 线性场景色与深度附件。
    3. `SkyboxPass`：在深度等于远平面处采样 `GpuIbl` 天空盒补全背景。
    4. `ToneMapPass`：对 HDR 场景色执行曝光与 ACES 色调映射并输出到对应 `RenderTarget`（主窗口/Canvas 或编辑器标签页预览目标）。

#### 实现流程

##### 1. 资产导入与按平台 Lazy Cook 流程
1. 用户向 `assets/` 放入源文件或在资源浏览器拖入 `.glb`/`.png`/`.hdr`，编辑器或 CLI 扫描生成对应 `.meta`（含新 UUID 与默认平台规则）并更新 `AssetRegistry`。
2. 编辑器视口请求加载某 Package Path（如 `/assets/arts/brick`）时，`AssetRegistry` 将其解析为 `AssetUid`，结合当前运行目标平台（如 `web` 或 `pc`）计算 `(source_hash, platform_rule_hash)` 缓存键。
3. 查询 `.falx/cache/<platform>/<key>`：命中则直接反序列化运行资产；未命中则由纯 Rust Cooker 解码源资源、生成 Mipmap 与目标块压缩（或 IBL 预计算 / glTF 网格切线提取），写入缓存并通知 `AssetStore` / `GpuResourceCache` 原地填充句柄槽位。
4. 用户在贴图编辑器修改 `.meta` 压缩规则或修改 `.material.toml` 保存后，规则哈希变更触发当前平台 Lazy Re-cook，新产物写回缓存并原地替换句柄槽位，下一帧主场景与预览标签页自动呈现新效果。

##### 2. 运行时多 `.fpak` 加载与四端渲染流程
1. 导出器从 `project.toml` 入口场景及配置出发，遍历 `AssetUid` 依赖图，确保所有依赖资产均已针对目标平台完成 Lazy Cook，再按导出分包规则打入一个或多个 `.fpak`（Web/DX12/Vulkan/Android 各自携带对应平台纹理格式与 Shader 产物）。
2. 各平台 Launcher 启动后挂载对应 `.fpak` 集合（原生桌面与 Android 通过平台 `FileSystem` 挂载本地/APK 包，Web 通过 `HttpFileSystem` 范围读取挂载），向 `FileLoader` 注册合并后的 `PackagePath → AssetUid → (PakId, Entry)` 索引。
3. 运行时按入口场景 `AssetUid`（或 Package Path）拓扑加载场景及其依赖网格、贴图、IBL、材质和动画到 `AssetStore` 与 `GpuResourceCache`，实例化 `World` 实体。
4. 帧循环执行：Game 阶段驱动动画与层级矩阵 → 生成 `Transform` / `RenderState` 两桶 `SceneDelta` → Render 阶段更新 `RenderScene` 代理并构建 `RenderGraph` 帧工作 → RHI 阶段检查适配器压缩纹理特性、通过 `GpuResourceCache` 解引用常驻资源并执行 `ShadowMap → ForwardOpaque → Skybox → ToneMap` 提交呈现（原生端保持三线程有界通道交接，Web 端在 Wasm 串行驱动）。

##### 3. 编辑器多标签预览流程
1. 主场景标签页与已打开的贴图/模型/材质编辑标签页在 `falx-editor` 中各自对应独立的轻量 `World` / `GameView`（共享同一 `AssetStore`、`GpuResourceCache` 与 WebGPU `Device`）。
2. 仅当前激活的标签页驱动其对应 `GameView` 渲染到主 Canvas（或共享预览 Canvas），切换标签页无需重建 GPU 设备或重复上传资产；修改共享资产后所有关联视图自动看到最新内容。

### 预估改动面

| 模块 / 目录 | 预计变化 |
| --- | --- |
| `engine/runtime/ecs/`、`engine/runtime/scene/`、`engine/runtime/application/` | `SparseSet` 自动 `changed_tick` 与移除追踪；`World` 层级/光照/环境/动画/网格渲染组件；`AssetHandle`/`AssetStore`；移除 `Application` 外挂材质表与 `Legacy` 管线。 |
| `engine/runtime/fileloader/`、`engine/runtime/filesystem/` | `AssetUid`/Package Path 索引、独立 typed 运行资源（Mesh/Texture/IBL/Material/Animation/Scene）编解码、`.fpak` v3 与多源/多 `.fpak` 挂载表；扩展浏览器/原生目录读写与 HTTP 清单访问能力。 |
| `engine/runtime/render/`、`engine/runtime/rhi/`、`engine/assets/shaders/` | `GpuResourceCache`、两桶 `SceneDelta` 与持久 `RenderScene` 代理、`RenderGraph` 扩展 `ShadowMapPass`/`SkyboxPass`/多光源/完整 PBR 贴图与 IBL；RHI 补充 BC/ASTC 压缩纹理格式与 CubeMap/深度采样支持；升级内置 PBR、Shadow、Skybox 与 ToneMap WESL Shader。 |
| `engine/tools/resource-build/`、`engine/tools/shader-build/`、`engine/tools/cli/` | 工程扫描与 `AssetRegistry`、`.meta` 读写、glTF/GLB 与 PNG/JPG/HDR 导入、纯 Rust 跨平台 BC/ASTC 块压缩与 IBL 离线预计算、按平台 Lazy Cook 缓存（`.falx/cache/`）、多 `.fpak` 写包与四端导出升级。 |
| `engine/editor/` | 目录式工程服务（本地目录 / OPFS / HTTP / ZIP）、资源浏览器、场景树与上下文 Inspector、贴图/模型/材质独立标签页资产编辑器及对应 Wasm 桥接；移除旧 `project.falx` v1/v2 逻辑。 |
| `engine/launchers/` | Web、Windows（DX12 / PC Vulkan）、Android Vulkan 启动器切换至多 `.fpak` 挂载与新 `AssetStore` / `PbrRenderer` 初始化流程。 |
| `examples/` 与测试套件（`engine/tools/*.test.mjs`、`cargo test`） | 迁移 `examples/pbr/`，新增 `examples/small-scene/`；全面更新 Rust 单测与 CLI/宿主/浏览器/DX12/PC Vulkan/Android 端到端验证。 |
| 项目文档（wiki 目标） | 实施验证后更新 `docs/wiki/engine/architecture.md`、`docs/wiki/engine/roadmap.md`、`docs/wiki/engine/engine.md`。 |

## 验收

- 工程目录规范与元数据隔离 → 工程目录按 `project.toml`、`assets/`（自由组织）、`scripts/`、`settings/`、`.falx/` 布局；原生 TOML 资产不产生 `.meta`，外部源资源自动生成 `.meta` 与稳定 `AssetUid`，`scripts/` 目录下的文件被扫描与打包安全忽略；通过单元与 CLI 集成测试核验目录扫描、`.meta` 生成及 `AssetRegistry` 索引输出。
- Package Path 加载与 UID 防断链 → 资产文件内部仅写入 `AssetUid`，代码与运行时统一经 Package Path（含复合模型点号子路径如 `/assets/arts/hero.body`）解析并只从 `.falx/cache/` 或 `.fpak` 加载，不读取源文件；在资源浏览器移动或重命名贴图/模型后，材质与场景文件无需改写且重新打开渲染正常；通过资产移动/重命名集成测试与源文件不可访问隔离测试验证。
- 分平台压缩规则与 Lazy Cook → 贴图 `.meta` 可独立配置 PC（如 `bc3`/`bc5`/`bc7`）、Android（如 `astc_4x4`/`astc_6x6`）与 Web 压缩格式；首次预览或导出指定平台时按需压缩并缓存到 `.falx/cache/<platform>/`，二次复用命中缓存，修改单平台规则仅重编该平台产物；通过 CLI Cook 缓存测试及各目标 `.fpak` 纹理格式头核查验证。
- 多 `.fpak` 挂载与独立资源依赖加载 → Mesh、Texture、IBL、Material、ShaderLib、Animation、Scene 各自以独立条目与依赖关系写入 `.fpak` v3；将同一场景资产拆分到多个 `.fpak` 并按优先级挂载时，`FileLoader` 能按依赖顺序完整加载并正确处理高优先级包覆盖；通过多包拆分挂载与依赖拓扑单测及集成测试验证。
- 场景层组件化、两桶增量同步与句柄原地热替换 → `World` 正确传播父子层级与节点变换动画；仅变动实体变换时 `SceneDelta` 只包含 Transform 桶，变动光源/可见性/材质绑定时包含对应 RenderState 桶；修改材质参数或 Re-cook 贴图时仅原地更新 `AssetStore`/`GpuResourceCache` 句柄槽位而不触发任何场景实体标脏，且下一帧渲染画面反映最新资源；通过 ECS 变更检测单测、同步统计断言与渲染回归验证。
- 编辑器四区工作台与独立资产编辑器 → 在浏览器打开本地目录与 HTTP 目录工程时，资源浏览器可浏览自由目录、导入 `.glb`/`.png`/`.hdr`、创建/移动/删除资产并拖拽装配场景；双击贴图、模型、材质分别在独立标签页中打开并正常工作（贴图通道/Mip/分平台规则编辑、模型 3D/线框/子资产/材质槽重定向与提取、材质 3D 预览与 PBR 参数/贴图实时联动）；通过 Playwright 浏览器自动化测试、交互截图与保存重开核对验证。
- 小型场景四端导出与渲染闭环 → 迁移后的 `examples/pbr/` 与新建的 `examples/small-scene/`（包含静态多子网格 glTF 模型、完整 PBR 贴图通道、方向光实时阴影、点/聚光灯、IBL 天空盒与节点变换动画）可通过 CLI 与编辑器导出为 Web、Windows DX12、Windows PC Vulkan 和 Android APK；各端独立运行均正常呈现阴影、IBL 反射、贴图材质与连续动画，且 `cargo test`、`cargo fmt`、`cargo clippy` 与现有四端自动化验证全量通过；以构建日志、各端运行截图/校验报告和包结构检查为证据。
