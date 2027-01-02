# FalxEngine 动态间接漫反射技术评审

2027-01-02 · 预研评审通过 · 仅研究，未实施，未跑帧

**评审结论**　保留 G0 双态烘焙。G1 无历史对照列为候选实验，暂不进入实现。发光板对照只能验证可见表面传光，后续还要用白灯照红墙的对照判定真实反弹。若要求画外车灯转动时仍有反弹光，先验证 G2 的次级可见性。第 4 节中的耗时和内存数字均为设计估算或待检验目标。本文的 P0、P1 指无历史与有历史两轮实验，独立于[渲染任务优先级](2027-01-02-rendering-review.md)。

**建议只批准一个可撤销的实验。** 保留双态烘焙作为所有平台的默认档。在 Windows 主相机延迟路径，用半分辨率屏幕空间追踪验证「明确排除在烘焙之外的动态发光面，能否稳定照亮邻近漫反射面」。先做无历史、单次传光的对照，再凭噪声和拖影数据决定是否增加独立历史。未证明光源归属、离屏光必须持续、或最低档成本超标时，停止这条路线的产品化。首轮不承诺任意动态灯反弹、跨镜头稳定或多次反弹。

**选型分界**　常态场景继续用现有灯图、辐照体积及镜面链。若核心需求是镜头外单盏可投影灯，先验证带可见性检查的 RSM。若要求移动遮挡、多光源和离屏稳定同时成立，优先评估有真实求交能力的局部 DDGI。现阶段不投入完整 Lumen 类场景表示。各候选争取同一份动态漫反射能量，不能按画质逐层累加。

本报告行号锁定 `main 38862c9`，与 `863c37d` 的 `engine/` 无差异。复核时 HEAD 已前移至 `3b64367`，两者间提交也未改变 `engine/`。并行工作树中的天空等改动只作为接口线索。下文 `E` 代表 `engine/runtime`，`R` 代表 `engine/runtime/render`，`A` 代表 `engine/assets/shaders`，`T` 代表 `engine/tools`。所有试验参数、目标和预算均为提议。

## 1. 四条路线能解决什么

| 方法与原始依据 | 动态响应和离屏信息 | 漏光、滞后和更新成本 | 对 Falx 的取舍 |
| --- | --- | --- | --- |
| [Epic · Lumen 技术细节](https://dev.epicgames.com/documentation/en-us/unreal-engine/lumen-technical-details-in-unreal-engine)、[GI 与反射](https://dev.epicgames.com/documentation/en-us/unreal-engine/lumen-global-illumination-and-reflections-in-unreal-engine) | 先做屏幕追踪，未命中再用软件距离场或硬件三角形求交。Surface Cache 提供命中表面光照，Final Gather 处理天空遮蔽和漫反射传播 | 网格离线生成 Cards，运行时分帧捕获、更新光照。覆盖洞会缺光，薄壁距离场易穿漏，快速移动时缓存追赶。硬件路径还需更新实例和变形几何 | UE 启用 Lumen GI 会隐藏预计算灯图。直接采用其全量光照语义会破坏双态工作流。Falx 当前缺少场景求交、卡片生产与更新链 |
| [Majercik 等 · DDGI 原论文](https://www.jcgt.org/published/0008/02/01/paper-lowres.pdf)、[生产扩展](https://research.nvidia.com/publication/2020-09_scaling-probe-based-real-time-dynamic-global-illumination-production-technical)、[RTXGI 更新责任](https://github.com/NVIDIAGameWorks/RTXGI-DDGI/blob/main/docs/DDGIVolume.md) | 世界空间探针发射射线，命中着色后更新八面体方向辐照度、距离一阶和二阶矩。按可见性插值八邻点，视野外仍可更新 | 矩估算无法完全隔墙。探针进墙需重定位，空区可分类休眠，滚动体积要重置新格，高历史权重导致关灯残留。应用须提供求交和着色 | 复用现有网格定位、边界衰减经验。现有六向首挡距离无法还原二阶矩。只用屏幕深度更新探针仍会遗漏离屏遮挡 |
| [Epic · SSGI，UE 4.27](https://dev.epicgames.com/documentation/en-us/unreal-engine/screen-space-global-illumination?application_version=4.27)、[Mara 等 · Deep G-Buffers](https://research.nvidia.com/publication/2014-06_fast-global-illumination-approximations-deep-g-buffers) | 以当前可见像素近似次级光源，支持发光物体，半分辨率、射线和步数可调。与静态光照配合 | 单层深度看不到背层和离屏面。遮挡揭露、细杆、边缘越界会丢光或漏光，增加步数不能补回几何。论文中多层深度会增加几何与存储成本 | 当前已有延迟材质、深度和速度。先只对受控增量做屏幕追踪，视野外平滑退回烘焙。后文算法为 Falx 提案 |
| [Dachsbacher 与 Stamminger · Reflective Shadow Maps，I3D 2005，原文镜像](https://users.soe.ucsc.edu/~pang/160/s13/proposal/mijallen/proposal/media/p203-dachsbacher.pdf#page=1)、[KIT 后续论文](https://cg.ivd.kit.edu/publications/2012/RSMC/RSMC.pdf) | 从灯的投影视图存法线、反射通量及位置或可逆深度，把受光纹素当作虚拟点光源。主相机外仍可贡献一次反弹 | 原论文省略次级路径遮挡，光源看得见墙两侧不代表两侧互见。动态灯、变动材质和移动投影物均可能使通量失效，点光还要六面 | 适合先固定一盏聚光灯。要验证次级可见性和通量归一化。现有深度阴影缓存单独使用会给出错误颜色或旧亮度 |

RSM 原文 DOI 为 `10.1145/1053427.1053460`。以上资料用于辨别算法边界。Epic 给出的 1080p 内部分辨率、30/60 FPS 对应 8/4 ms 是主机上 **GI 与反射等合计** 的目标，包含不透明、半透明与体积雾相关工作，不能用作本引擎单项预测。[Epic · Lumen 性能指南](https://dev.epicgames.com/documentation/en-us/unreal-engine/lumen-performance-guide-for-unreal-engine)

## 2. 主线实况与约束

### 2.1 已有间接光的数据归属

| 链路 | 经核对的现状和证据 |
| --- | --- |
| 离线生产 | `T/after_rain/lightmap_cycles.py:224-258`、`T/after_rain/lightmap_atlas.py:196-232`、`T/bake_irradiance.py:216-274`、`T/bake_reflections.py::bake_reflections`。Cycles 对混合灯可保留间接分量，其他灯、世界光和发光几何可能已经贡献能量。当前数据不能逐灯反解。`T/resource-build/ibl.rs:16-126,370-425` 与 `T/resource-build/cook.rs:375-386` 处理环境和配套数据 |
| 静态接收面 | `E/scene/components/core.rs:363-408`、`R/view/setup.rs:348-361` 校验有声明的烘焙模型匹配。`A/include/passes.wesl:44-62,161-176,260-317` 从 UV1 采样，双态左右页先对 RGB 平方解码再混合，A 提供地平线遮蔽。透明前向走非灯图路径。延迟 BasePass 已把灯图乘接收响应写入 SceneColor，后续加法光照跳过这份漫反射 |
| 非灯图接收面 | `A/include/irradiance_volume.wesl:7-106` 从单网格八邻点读取六向 RGB（按 E/π 使用）和首挡距离。双态共用可见性。`A/include/lighting.wesl:600-619,638,666,712-771` 按置信度在体积与全局辐照加环境项间混合。灯图面上的 `baked_diffuse` 影响直射漫反射权重，不能据此推断间接光是否已烘入 |
| 遮蔽和反射 | `R/baked_light_occlusion.rs:15,93-155` 与 `A/include/scene_common.wesl:68-84` 提供至多四个带羽化的烘焙遮蔽盒，灯图和网格各有作用位。它们只衰减已有烘焙项。`A/include/reflection_probes.wesl:26-95,132-168` 最多八盒选两个，视差校正后查八面体粗糙度图集。`A/include/lighting.wesl:600-619,735-771` 优先平面命中，无命中再用 SSR，剩余镜面能量回退局部探针和全局预滤波 |
| 存储和兼容 | `E/fileloader/cooked.rs:1008-1065,1073-1140` 校验网格及图集。`R/resource/resource.rs:1196-1215` 共用只读 storage，`A/include/irradiance_volume.wesl` 的 g0/b22 为 `array<vec4<u32>>`。`R/features/features.rs:866-870` 的 `probe_min.w` 是反射区偏移，`probe_max.w` 是双态混合。着色器依赖缓冲长度及分界推断第二态，动态探针应另设资源，追加在尾部会干扰布局推断，借用遮蔽通道会改变旧场景 |

本机可选样例 `examples/after-the-rain/` 已确认存在。只读检查 `assets/env/street.hdr.irradiance.bin` 为 `FLXIRR02`，30×16×47，`assets/env/street.hdr.reflections.bin` 为 `FLXRCP02`，4 个 256 面宽探针。按布局推算网格 `48 + 22560×6×16×2` 字节，反射 `16 + 4×48 + 4×2×8×Σ(m+2)²` 字节，m 从 256 逐级减半至 4。合计约 9.59 MiB，未含灯图、全局 IBL、驱动分配和其他副本。这是本地数据头与布局推算，不代表通用项目或实机显存。

### 2.2 插入点、绑定及历史

1. **帧序。** `R/pipeline/main_pbr.rs:18-41` 将阴影、预通道、AO、平面捕获排在不透明之前，之后依次天空、自定义透明前处理、AfterOpaque、快照、透明、后处理。`R/features/forward/forward.rs:247-260,350-459` 的主延迟分支在 `lighting.deferred() && scene.reuse_depth` 时执行 GBuffer、按条件独立 SSR、TiledLighting、ForwardOpaqueExtras。四张 GBuffer 只在这里一起可用，公开给后处理的是 A。常规透明前自定义后处理已错过干净的发光输入。
2. **读写边界。** `R/features/features.rs:40-59`、`A/include/gbuffer.wesl:3-31,169-224`。主 HDR 优先 Rg11b10Ufloat，回退 RGBA16F。A 为 RGB10A2 法线、粗糙度、接收阴影与 HasBake，B 为 sRGB 基色和线性 AO，C 为金属度、镜面参数、模型扩展值和标志，D 按模型复用。四张中仅 C 清零。先取 C.a 还原整数，看低四位模型，0 包括空白和 Unlit，1 才是 DefaultLit。不能用未覆盖的 A/B/D 决定有效性。MRT 没有独立发光、逐灯归属或稳定实例 ID。`R/view/setup.rs:1190-1219` 的相邻兼容实例可合批，不应按 draw 顺序推断光源身份。
3. **纹理槽位。** `A/include/passes.wesl:28-40` 的前向 g0/b8 为 SSR，g2/b1、b2 为灯图和平面。`A/system/deferred_lighting.wesl:33-56` 的 g0/b8 为深度，b9 为 SSR，b11 为灯分块，b13–16 为 GBuffer，b17 为平面参数，b18–21 为四张平面图。该组已声明 15 张采样纹理。超出四张绑定范围的主视图镜面接收物由 `R/view/setup.rs:519-542` 转入前向补绘。`R/features/features.rs::VIEW_UNIFORM_BYTES` 为 3472 B，`R/scene_draw/object_storage.rs::OBJECT_UNIFORM_BYTES` 为 192 B。保持两者和材质绑定不变，新增工作只在独立 pass 内绑定。
4. **SSR 追踪和滤波独立于材质着色。** `R/features/forward/forward.rs:389-418,566-656` 与 `A/system/post_ssr.wesl:19-35,191-227` 需要 Lit、SSR 开关、有效旧颜色、速度及两个角色。g0 为共享 View，g1/b0–7 依次为参数、A、C、深度、速度、旧颜色、采样器、原始结果。半宽高向上取整或全分辨率的 SsrRaw，再到全分辨率 ScreenSsr，两者均 RGBA16F。纯前向和分块前向不生成它，延迟之后的前向绘制可以读到它。`R/features/planar/planar.rs:585-586,709-719` 的捕获可走延迟，但主动解除主视图 AO、SSR、旧颜色、速度和平面图，不能从主视图借 GI。
5. **旧颜色含多种能量。** `R/features/post/post.rs:157-178,440-450` 的 temporal 为 `taa` 或 `ssr` 任一开启，仅开 SSR 时 TAA 混合权重为零，仍写颜色。`R/features/post/setup.rs:50-96,182` 显式将 old_taa 交给 SSR。`R/features/post/effects.rs:8-20,323-352`、`A/system/post_taa.wesl:111-126` 说明它在透明和雾之后、自动曝光之前写 RGB 与视深 A。直接拿它喂 GI 会把烘焙、反射、玻璃、天空、雾和前帧 GI 反复传播。
6. **历史生命周期。** `E/application/systems.rs:33-67` 按世界、激活、相机、目标和投影等构造视图键。`R/features/post/post.rs:592-600` 现有连续判据包含方向点积大于 0.8、位移小于 1.5、FOV 差小于 0.12、近平面与远平面相等。还需同尺寸、兼容设置、上帧确实写入且导入有效。`R/graph/history.rs:91-140,164-203`、`R/graph/graph.rs:226-288`、`R/pipeline/pipeline.rs:885-936` 已有按槽导入、提交、放弃及退役机制。GI 也应仅在成功提交后推进元数据。

### 2.3 画质和平台要经过两层筛选

- **相机与后处理。** `E/environment/render_params.rs:617-673`、`E/environment/render_params/post_process.rs:248-255,424-432` 区分质量开关和 Volume 可混合参数，SSR 的分辨率和启用状态不由局部强度替代。`E/environment/render_params/view.rs:95-163` 的 Android 兼容模式或旁路重置为默认后处理，正交相机禁用 SSR/TAA 等。`R/pipeline/pipeline.rs:416-441` 在 MainPbr 有后处理时，于预热前同时检查 Depth24PlusStencil8 和 Depth32Float 的采样及附件能力，缺一则限制整帧相关后处理。新开关需参与此判定，即使只开 GI。`R/pipeline/pipeline.rs:649-658` 还会遇到实际目标尺寸与预期不同。
- **几何路径。** `R/view/queue.rs:91-118,216-240,320-326,400-405` 与 `R/features/tiles.rs:10-22`。分块路径依赖完整渲染、场景深度可采样、灯分块及速度程序。延迟还需偏好允许、至少五个颜色附件、每样本颜色限额至少 40 B、每阶段至少 16 张采样纹理和完整延迟程序。没有可延迟材质时可回落 TiledForward，再不满足则 Forward。物理写入的 20/24 B 每像素与能力检查中的 40 B 是不同口径。Depth32Float 检查失败也可能保留分块照明。分块路径即使关闭后处理也会要求速度预通道，`R/features/post/setup.rs:15-32` 复用场景深度并为速度分配 RGBA16F。
- **预热时机。** `R/view/queue.rs:221-240` 先调用 `plan.warm`，到 `R/view/queue.rs:400-405` 才按材质决定是否放弃延迟。若照搬 `R/features/post/post.rs:219-222` 的 SSR 预热位置，无延迟材质的视图仍会创建 GI 管线。建议 GI 专用预热延后至路径确定，并让建图和尺寸重算共用同一个有效开关。
- **实际后端。** [WebGPU 规范](https://www.w3.org/TR/webgpu/) 的默认颜色附件字节限额为 32，每着色阶段采样纹理默认上限为 16。`E/rhi/wgpu/wgpu_device.rs:304-334` 可在支持时请求更高限额，时间戳也需可用特性。`E/rhi/api/gpu.rs:70-87,125-135`、`E/rhi/api/gfx.rs:115-138` 当前绑定抽象支持只读纹理和 storage buffer，未见通用加速结构、ray query、可写 storage texture 或 RG16F 格式。本提案使用光栅全屏 pass 和 RGBA16F。现有灯分块不提供深度层级，不能把规划中的 Hi-Z 算入收益。

| 平台 | 建议允许的实验与降级 |
| --- | --- |
| Windows DX12、Vulkan | 先选达到上述条件的独显，分别测两后端，再测集显。原型只用延迟和像素着色。DDGI 另立求交可行性评审，逐设备查 [DXR Tier](https://learn.microsoft.com/en-us/windows/win32/api/d3d12/ne-d3d12-d3d12_raytracing_tier) 或 [Vulkan 加速结构与射线扩展](https://docs.vulkan.org/guide/latest/extensions/ray_tracing.html)，并补齐 RHI、几何更新和命中着色 |
| 浏览器 WebGPU | 仅在设备实际授予限额、两类深度及 HDR 读写/混合格式、程序角色均通过后尝试 720p。默认限额设备保留烘焙。没有 GPU 时间戳时只报告 CPU、帧间隔与工作量，性能验收待补 |
| Android | 沿用后处理兼容策略，默认只用现有烘焙与可用反射。将来若单独批准移动实验，先测附件落地与回读、热稳态和功耗。RSM 也需额外灯视图及可见性成本，不自动替代 SSGI |

## 3. 建议的分档与可证伪原型

### G0　默认沿用烘焙

灯图面取已烘漫反射，其他面按现有体积置信度与全局环境混合。保持直射、镜面、透明、遮蔽盒和曝光各自路径。旧工程、旧包、旁路、预览、非 Lit 调试、正交、平面、纯前向、分块前向、资源或程序不全均回到此档。关闭要在预热和建图前生效，新增 GI pass、纹理、历史导入和专用管线预热次数均为零，之前的历史失效并退役。原有 TAA、SSR、AO 仍按各自条件运行。

### G1　只为已知增量做屏幕空间传光

**先约束光源。** 实验限定合成场景中唯一的动态自发光面，无代理点灯，明确从 A/B 两套灯图、辐照体积、环境和局部捕获中排除。`HasBake=0` 仅说明接收面没有灯图，无法证明它的发光没有被烘入别处。旧数据缺少光源清单，默认关闭。生产化前需要显式来源声明，存在混合来源时提供独立源掩码或仅绘制许可源的辐亮度缓冲。无法证明归属时该源贡献零。首次实验只验证从发光面到接收面的传光，按光路分类属于面光源直接照明的近似，不能证明灯照墙后再反弹的效果。

**P0 无历史。** 只在获准的主视图延迟分支，保留原 SSR 与 TiledLighting 的相对次序。

| 顺序 | 输入、输出与可检查的不变量 |
| --- | --- |
| ① GBuffer 后，TiledLighting 前做 GiTrace | g0 复用 View，g1 私有参数、C、A、D、深度、此时的 SceneColor。先拒绝非 DefaultLit 和镜面槽。命中发光源还需 HasBake 为零。此时该类像素 RGB 仅为自发光乘 `view.env_params.y`，见 `A/include/passes.wesl:260-317`、`R/view/view_pass.rs:117-164`。曝光系数有限且为正时除回线性场景值，否则拒绝。禁读后续光照结果、旧 TAA、SSR 和天空 |
| ② 半宽高 GiRaw | 每 2×2 选确定的有效前景代表点，边界向上取整。按接收法线余弦采样半球，几何法线偏移起点，屏幕投影逐段与线性视深比较。先测 3 m 最大距离、1 cm 起偏、2–8 cm 厚度容差，按项目单位换算。首次表面交点即停止，非发光遮挡、背面、出屏及深度不可信均记零。屏边最后 5% 渐隐。RGB 为所有射线辐亮度之和除以发射数，即 E/π 估计，A 存几何有效性。不能仅除以亮命中数 |
| ③ TiledLighting 后，ForwardOpaqueExtras 前做 GiApply | g1 私有绑定 GiRaw、深度、A/B/C/D、BRDF LUT 和采样器。依据同一代表点的深度、法线、模型做四邻域联合上采样，无兼容样本返回零。只给合法 DefaultLit 非镜面接收者加 `ΔL = (E新/π) × baseColor × k_d × 材质AO × 增益`，`k_d` 遵循 `A/include/lighting.wesl:712-725` 的能量分配，纯金属应为零。首轮省去多重散射补偿，不再乘屏幕 AO、灯图地平线或烘焙盒。输出乘一次当前曝光系数，保留目标 A |

GiTrace 只采样 SceneColor，GiApply 只把它作为 `ReadModifyWrite` 附件并使用 `AdditiveRgb`，依靠 RenderGraph 声明读写顺序，不在同一 pass 采样自己的颜色附件。见 `R/graph/compile.rs:51,310`、`R/features/common/common.rs:9-78`、`R/shader/index.rs:373-403,755-829`。默认全屏覆盖状态不能用于加法。全分辨率直接合成可省去一张全尺寸中间图，仍须测分割渲染通道导致的额外附件存取。

**P1 仅在 P0 几何和能量合格、噪声超标时试验。** GiTrace 与 GiApply 之间增加半分辨率时间滤波。每个视图独立两槽，分别为线性增量 RGB 加置信度、八面体法线 XY 加视深和类别。前后帧各一组。可用两次单目标光栅写出，避免默认全屏助手只支持单目标的问题。不可占用 TAA 的 A 或曝光历史。

- 对齐 `A/system/velocity.wesl:65-73`。XY 为去抖的当前 UV 减上帧 UV，Z 为旧 clip.w，W 表示有效。若历史存抖动后的像素，按 `旧UV = UV − XY + 旧抖动 − 当前抖动` 反投影，用静止带抖、匀移和奇数分辨率验证方向。无速度、越界、相对深度误差大于 2%、法线点积小于 0.9、类别变化均拒绝。通过后用当前 3×3 邻域裁剪，初始旧权重上限 0.75。遮挡揭露和确认无源立即清零，单条随机射线未命中不能等同源关闭。
- 复用视图键、连续判据和 ExactMatch。额外校验实际半尺寸、代表点规则、投影、模式、双态资源版本和光源版本。切镜、关灯、瞬切 A/B、目标重建、换路径、跳帧停用或导入任一槽失败时双槽一起无效。缓变使用当前能量并降低旧权重，不把每个微小混合变化当切镜。提交失败丢弃待写资源及对应版本，下一帧禁止取已跳过的旧内容。视图消失退役两槽。
- 即便 P0 无 GI 历史，旧 TAA 与下一帧 SSR 仍可能显示旧增量。需同时测合成前增量、最终画面和反射区。突变可与时序负责人约定让现有旧颜色在该视图拒用一帧，SSR 当帧自然回落探针，曝光历史保持。连续调光不应逐帧清空 TAA。该兼容判断需主管同意，不能只清 GI 便宣称消除了滞留。

**扩展到真正的一次漫反弹。** 另做受控测试，白灯照红墙，接收面看不见灯却看得见红墙。独立源缓冲只写获准动态灯在墙面的出射漫反射 `ρ墙 × E灯/π`，包含灯到墙的阴影，排除镜面、灯图、体积、天空、AO 后合成、历史和本轮 GI。用稳定灯标识复用构建 PbrPass 前已选中的同一批灯，禁止重扫场景、按临时灯槽认源或绕过 32 灯保护。墙的颜色只在源端乘一次，接收响应只在合成端乘一次。单独核算重算灯光与源缓冲成本，未通过这一关不能把 P0 推广为通用 GI。

### G2 / G3　离屏有硬需求时二选一

- **G2 单灯 RSM。** 先固定单盏聚光灯，512² 灯视图。由深度重建位置，存法线和已计入纹素投影面积的反射通量。以已知概率抽样虚拟点光，按采样概率补偿，包含两端余弦和距离衰减。用 256²/512²/1024² 的亮度差检查归一化。先用封闭房间解析墙体线段相交作可见性对照，再验证可部署的遮挡表示。仅主相机屏幕深度无法验证完整的离屏路径。无可用次级可见性且隔墙测试失败即止。`R/features/shadow/shadow.rs:1-44` 的深度缓存允许光色和强度变化。通量须另设版本，几何、变形、遮罩、反照率、灯位置方向、投影和辐射变化分别失效，纯强度变化可对单位通量重标。灯被预算剔除或缓存无效时输出零。
- **G3 局部 DDGI。** 先固定一个房间、单体积、单次反弹，世界与光照版本共享，分相机只读。先用解析盒验证插值和矩可见性，再验证真实网格，分别统计刚体实例更新、蒙皮/形变结构重建、命中材质取样和光照。静态网格复用底层结构，刚体更新顶层，变形重拟合或重建。每帧优先处理移动物体新旧包围盒、灯影响区及新滚入探针，余量按年龄轮转。超龄退回 G0，不能无限沿用。重定位或滚动后清空格子，遮挡突变重置辐照度和矩，未更新格子明确保留或拷贝，写完成才发布。大范围变暗先作废再渐进恢复。没有可用命中着色与真实遮挡前不立项全场景 DDGI。
- **切档与天空。** 同一光源集合只允许一种贡献。若以后确需过渡，先将同一来源的世界与屏幕估计统一为 E/π，再用屏幕可信度做归一化混合。无匹配世界增量时背后取零，G0 仍保留。若世界缓存包含整份天空和静态照明，必须先明确替换对应基底，无法拆分的灯图面禁用。基线 `R/features/skybox.rs`、`A/system/skybox.wesl:15-42` 绘制背景。并行草稿 `R/features/sky_atmosphere.rs::SkyGpu`、`SKY_VIEW`、`AERIAL` 有独立参数和查找表。背景变亮不能自动当作辐照、预滤波反射和双态烘焙已经同步。首轮天空只走自身链，太阳直射仍归方向灯，禁止再采太阳盘和雾作为发光源。后续如需天空照明，单独约定去太阳盘的线性环境、强度、更新版本、A/B 映射与切换时机。
- **反射与透射。** 平面捕获、局部镜面探针和 SSR 不写回漫反射源。首轮保持平面捕获无动态 GI，允许镜中缺失这部分反弹并单列画面对照。透明和折射只透过不透明快照看到一次合成结果，前向专有材质不额外受光。跨镜面对齐若是硬要求，优先世界空间方案。

## 4. 增量成本与停机条件

**以下全为纸面估算，没有计时、显存抓取或实机结果。** 单眼、单主视图、单采样、无 mip。N 为全分辨率像素数，H 为宽高各除二向上取整后的像素数。1 MiB = 1,048,576 B。P0 一张 RGBA16F，即 8H。P1 包含原始图、前后两组颜色和引导图，逻辑峰值上界按 40H，跨帧有效内容 16H。未计对齐、元数据、在途帧、驱动和池保留。

| 内部分辨率 | H | 每点射线 × 最大步数 | 每帧射线 / 深度步数上限 | P0 MiB | P1 峰值 / 跨帧 MiB |
| --- | ---: | ---: | ---: | ---: | ---: |
| 1280×720 | 230400 | 1 × 8 | 230400 / 1843200 | 1.76 | 8.79 / 3.52 |
| 1920×1080 | 518400 | 2 × 12 | 1036800 / 12441600 | 3.96 | 19.78 / 7.91 |
| 2560×1440 | 921600 | 2 × 12 | 1843200 / 22118400 | 7.03 | 35.16 / 14.06 |

- **1080p 带宽量级。** 无早退或细化，每步只算一次 4 B 深度读，约 47.46 MiB/帧。以假设的 100/25 GB/s 有效吞吐简单相除为 0.50/1.99 ms。命中率、缓存、依赖延迟、分支、GBuffer、历史、滤波、全分辨率混合和附件读回都会改变结果，不能当作 GPU 总时间或硬下界。仅一次全屏 RGBA16F 源缓冲就再加 15.82 MiB，若另存灯照墙的辐亮度，须重开预算评审。
- **现有负担。** 同分辨率 A–D 合计 31.64 MiB，加主 HDR 共 39.55 或 47.46 MiB。速度 15.82 MiB，前后 TAA 颜色 31.64 MiB，半分辨率 SSR 加全分辨率结果 19.78 MiB。各自寿命不同，不直接求和。GiApply 会延长 GBuffer 存活，需对照 RenderGraph 生命周期、`R/graph/graph.rs::transient_pool_bytes`、历史在途副本和驱动实际峰值。多视图按并存历史分别计，不能仅乘单帧平均值。

| 候选 | 明确的估算假设 | 新增成本量级与遗漏 |
| --- | --- | --- |
| RSM | 单投影 512²，D32、4 B 法线、8 B 通量，1080p 半分辨率每点取 16 个虚拟点光 | 4 MiB 灯图加 3.96 MiB 结果。829 万次候选，若每次读满 16 B 约 126.56 MiB/帧。点灯六面仅源图即 24 MiB。另需场景重绘、可见性及滤波 |
| DDGI | 16×8×16 共 2048 探针，间距 1 m。每帧更新 512 点，每点 64 射线。8² 辐照与 16² 距离矩各加一圈边框，均按 RGBA16F | 双缓冲 `2×2048×(10²+18²)×8` 为 13.25 MiB，射线结果 16 B/条共 0.50 MiB，元数据 16 B/点共 0.031 MiB。每帧 32768 次求交，朴素全方向累积约 1049 万次权重计算。另计加速结构、命中数据、未更新项复制和采样成本 |
| Lumen 类替代架构 | 仅示意 256 张 128² 卡片，每纹素基色、法线、深度各 4 B，光照 8 B，加一个 128³ 单通道 4 B 距离场 | 仅这两项约 80 + 8 MiB。每帧更新 1/8 卡片也要 8 帧轮转一次。未含网格距离场、加速结构、图集余量和最终收集，非 UE 内部配置 |

DDGI 即使均匀四帧刷新一次，旧权重 0.95 时需 `ceil(log(0.1)/log(0.95)) = 45` 次更新才降至 10% 以下，约 180 帧，即 60 FPS 下 3 秒。改用 0.6 也需 5 次更新，约 20 帧。故突变失效和优先更新必须早于调滤波参数。若需所有受影响探针在四帧内恢复，需报告最坏脏点数、每帧实际刷新数和最长年龄。

**建议首轮准入预算。** Windows 1080p 以 60 FPS 为实验目标，整帧 GPU 增量 P95 ≤ 2.0 ms，CPU 准备及提交增量 P95 ≤ 0.30 ms，新增逻辑资源峰值 ≤ 24 MiB/主视图。WebGPU 720p 对应 ≤ 1.5 ms、≤ 0.50 ms、≤ 12 MiB。1440p 的 P1 已超 24 MiB，先减内部尺寸或关闭，不能靠减少射线解决显存超额。Android 当前目标为零新增资源和 pass。若获批做 Android 720p 单独实验，先限定 P0、增量 GPU P95 ≤ 1.5 ms、逻辑峰值 ≤ 4 MiB，连续 15 分钟后复测。世界空间替代方案也必须计入更新、采样与合成的总成本，不能只报探针查询时间。

## 5. 可复现实验与否决标准

先固定相机轨迹、灯、材质、白平衡、手动曝光、内部尺寸、随机种子和帧序，禁用无关后处理。输出无 GI、原始增量、过滤增量、命中/拒绝原因、历史权重、合成 HDR 和最终图。测量用曝光归一后的线性 RGB，Y 为线性亮度。每个场景有对应关闭组。除特别注明，比较稳定后连续 120 帧的固定区域均值，亮区参考须非零。以下为拟议阈值，尚无通过记录。

| 合成用例 | 操作和判据 |
| --- | --- |
| 白地与红色发光板 | 单位米，2 m 见方单面板下沿贴地、板面垂直于地，地面粗糙非金属，AO 为 1。取距板 0.5、1、2 m 的地面块，取样块位于板中心线，每块 10 cm 见方，板和目标均在画面内。用 256² 板面面积积分 `Σ L板 cosθ板 cosθ地 ΔA / (π r²)` 乘同一接收响应作参考，限定在 3 m 射程内，剔除自遮挡。三块均值相对误差 ≤ 20%，发光强度翻倍后增量比 1.8–2.2。只统计参考值至少为本帧峰值 10% 的亮区，P1 静止亮区逐像素时间标准差与均值之比的 P95 ≤ 10% |
| 漏光与离屏 | 加 5 cm 和 20 cm 隔墙、窄门、移动遮挡、细栏杆。暗侧增量均值 ≤ 同位置去墙时的 5%。P0 关闭发光当帧增量为零，P1 与最终画面分别在 4 帧内降至关灯前的 5% 以下。镜头转开且仍能看见接收面时，G1 应退回 G0，不能拖住最后亮斑。若场景要求离屏持续，改测 G2/G3，转开后与原视角同世界点相差 ≤ 15% |
| 重复计光与材质 | 双态混合 0、0.5、1，开门、遮蔽盒、灯图面与网格面同测。禁用或来源未知时增量为零。独立新源固定时，同一接收面跨 A/B 的增量偏差 ≤ 5%。纯金属、Unlit、镜面槽、透明表面和前向专有材质无直接 GI 写入。切换 SSR、平面、天空和曝光后，固定板的曝光归一增量偏差 ≤ 5% |
| 真正反弹与候选淘汰 | 白灯仅打红墙，禁止灯直接照接收面。与同几何离线单反弹参考对比，接收区均值误差 ≤ 25%，关闭红墙受光后恢复 G0。RSM 分辨率翻倍亮度变化 ≤ 10%，隔墙仍须达标。DDGI 增加移动墙、探针穿墙、滚格和快速关灯，记录误差恢复到 10% 所需帧数。超过 4 帧先验证脏区调度，未达标不得默认启用 |
| 生命周期与回退 | 双相机交替、切镜、奇数尺寸、缩放、丢帧、模拟提交失败、禁用再启、旧包缺角色。首帧旧权重为零，无跨相机污染。依次模拟仅缺一种深度、32 B 附件限额、缺采样格式、无延迟材质、正交和旁路。应无 GI 预热、分配与绘制，G0 与关闭组同输入同后端一致。反复切换 100 次，待在途帧排空后活动历史不增长 |

**采样方法。** 每设备和后端分别记录适配器、驱动、浏览器或系统版本、能力、内部分辨率、角色缺失及实际降级原因。预热 120 帧，按同一轨迹开关各录 600 帧，交替顺序复测三组，按相同轨迹帧配对计算差值 P50/P95，同时报两组原始分布、整帧和各 pass GPU 时间、CPU 准备提交、峰值资源。切灯重绘、镜头切换、编译冷启动和稳态分列。任一必测后端缺计时或只跑模拟设备则标为未验证。无真实时间戳时不能把 CPU 等待时间充作 GPU 毫秒。

**证据分层。** 先用无私有资产依赖的合成场景证明能量、遮挡和状态机，再测真实设备和目标平台包。最后可只读对照本机 `examples/after-the-rain/assets/scenes/main.scene.toml:395,1427,1576`、`settings/render.toml:5-13`、`gameplay/practical.rs:31,263` 的双态、积水反射与开门。该样例没有为本试验声明光源排除关系，只能检验关闭兼容和视觉回归，不能作为无重复计光的证明。

## 6. 评审后才可分发的依赖

| 顺序 | 需协调的具体路径 | 所需更改与放行条件 |
| --- | --- | --- |
| 1　无历史对照 | `R/features/forward/forward.rs`、`R/features/post/params.rs`、`R/features/post/post.rs`、`R/view/queue.rs`、`R/pipeline/pipeline.rs`、`R/shader/index.rs` | 将最终可用性同时传给预热与建图，利用局部 MRT 安排追踪与加法合成，注册私有参数、两种主 HDR 格式和角色缺失回退。先通过板面、隔墙、无效像素和关闭零开销检查 |
| 1　程序和旧包 | 拟新增 `A/system/post-gi.shader.toml`、`A/system/post_gi.wesl`，对照 `E/fileloader/uid.rs:213`、`T/shader-build/build.rs:39-50`、`T/cli/project_assets.rs:237,314` | 注册内置 UID，使用自动发现，验证裁剪、预热和旧包缺整组角色时的兼容。不改 `E/fileloader/shader_v2.rs:1250-1269` 的前向材质布局 |
| 2　可选时间滤波与策略 | `R/features/post/setup.rs`、`R/features/post/post.rs`、`E/environment/render_params/view.rs`、`E/environment/render_params/post_process.rs`、`R/post_process.rs`、`T/resource-build/project.rs` | 仅 P0 达标后协调独立历史、突变拒用旧颜色、质量开关与 Volume 强度，旧工程缺字段默认关。不新增 View/Object 字段，不变更 TAA 绑定。通过热切换、失败回滚和跨视图检查 |
| 3　光源归属和离屏复审 | `T/bake_irradiance.py`、`T/after_rain/lightmap_cycles.py`、`T/bake_reflections.py`、`T/resource-build/ibl.rs`、`E/application/systems.rs`、`R/features/shadow/shadow.rs`、`R/features/skybox.rs` | 先由烘焙、选灯和天空负责人约定稳定来源、排除清单和版本失效信号。白灯红墙测试过关后，按离屏需求决定是否另批 RSM 或 DDGI。DDGI 还依赖 `E/rhi/api/gpu.rs` 和 `E/rhi/wgpu/wgpu_device.rs` 的设备与求交能力设计 |

可扩展的现有测试入口为 `R/pipeline/tests/post_stack.rs::ssr_feature_schedules_only_when_enabled_with_valid_history_and_honors_full_res`、`R/pipeline/tests/post_stack/volume.rs:77`、`T/shader-build/tests/system_contracts.rs`、`T/shader-build/tests/dual_state_lightmap.rs`、`T/post-processing.test.mjs`、`T/irradiance.test.mjs`、`T/reflection-probes.test.mjs` 与 `T/optics.test.mjs`。它们提供相邻功能的回归入口，本次只查阅源码。拟议 GI 尚无实现、测试结果、包验证或真机证据。

时间滤波、公开配置、数据协议及后端扩展分别依据前一步实验结果决定。
