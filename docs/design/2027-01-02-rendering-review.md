# Falx 渲染特性审计与验收记录

2026-12-29 首轮审计基于 `666477d`。2027-01-02 开工前按 `38862c9` 复核，渲染源码与 `863c37d` 相同。下文保留这两个时间点的差异，便于判断哪些问题仍需复现。派发和验收分开记录。

## 本轮范围

| 方向 | 首批已派发 | 后续按同一模块衔接 |
| --- | --- | --- |
| 1 灯光与阴影 | R01、R02、R07 的灯数预算、局部阴影和空图集开销 | R08–R09 级联阴影及距离与过渡，R10 接触阴影，R11 光度单位、色温、IES 和 Cookie，R12 矩形灯投影，R13 多灯管理与分层 |
| 2 间接光、反射与材质 | GI 技术评审，比较动态反弹、漏光、缓存、兼容性和预算 | 评审后决定 GI 原型。另核对扩展贴图、SSR 出屏过渡、玻璃光程 |
| 3 天空、大气与雾 | 物理天空、太阳、大气散射与空气透视，保留原天空盒 | 天空环境光、雾与昼夜联动，体积云单独评估 |
| 4 基础管线与跨端 | R03–R06 平台限制、资产预算、深度能力和镂空材质对照 | 画质分档、实际路径与降级诊断、各端性能基线 |
| 5 后处理 | TAA 移动高光残影与稳定性 | 运动矢量、FXAA/SMAA、GTAO、曝光与镜头、调色 LUT、Volume，时域升频单独评估 |

本轮优先处理 P0 正确性和 P1 画质。GI 先研究。水体、粒子、GPU Driven、虚拟几何和虚拟纹理不纳入本组交付。天空组负责介质散射和雾，后处理组负责图像重建与颜色输出。反射组维护 SSR，涉及速度和历史颜色的改动由两组联合验收。

## 基线与待验证项

### 灯光与阴影

| 功能 | 开工前已具备 | 现有边界与核查入口 |
| --- | --- | --- |
| 方向光 | 单主光，纹素对齐，PCF 和软阴影 | [选灯与投影](../../engine/runtime/render/features/features.rs)使用单个 24 × 24 米正交范围。无方向光时仍有默认直射光。大场景检查阴影覆盖与稳定性 |
| 点光与聚光 | 点光六面，聚光外锥半角不超过 60° 时一页，更宽为六页。已有缓存、脏页更新和软阴影 | [图集布局](../../engine/runtime/render/features/shadow/shadow.rs)、[采样](../../engine/assets/shaders/include/lighting.wesl)和[局部阴影测试](../../engine/tools/local-shadows.test.mjs)。先检查灯的投影开关和物体的投射、接收开关 |
| 矩形灯与透明材质 | 矩形灯提供直接光，Opaque 与 Mask 可投影 | 矩形灯没有实时投影。透射表面不作为实体遮挡。见[投影队列](../../engine/runtime/render/view/queue.rs) |
| 多灯 | 每视图 1 盏方向光和至多 32 盏局部光，16 × 16 分块 | [工程设置](../../engine/tools/resource-build/project.rs)校验 `max_lights` 为 1–32，默认 8。旧[导出入口](../../engine/tools/cli/project_assets.rs)未传递该项。超限选择依赖灯光峰值，须检查画外亮灯挤占近灯的情形 |

按旧版 `grid` 和单采样 D32 计算，阴影尺寸 4096 时，每个独立相机图集即使没有任何投影页也保留 64 MiB。只有 1 盏投影点灯时约 106.66 MiB，4 盏时约 127.98 MiB，32 盏时约 127.88 MiB。容量按宽 × 高 × 4 字节估算，不含驱动开销。点灯数量增加会缩小每面分辨率，不能据此推断绘制成本不变。

### 材质、环境与渲染路径

| 领域 | 已具备 | 限制与复核结论 |
| --- | --- | --- |
| 全局光照 | 双态灯图、方向性辐照度体、可动画遮挡盒、IBL | 插值与衰减无法生成移动车灯照墙后的新反弹光。参考[辐照度体](../wiki/engine/irradiance-volumes.md) |
| 反射与材质 | 局部反射探针、平面捕获、SSR、清漆、布料、植被、各向异性、次表面近似与透射 | 画外运动物体、多层玻璃、扩展贴图仍需专项对照。新主线已分离 [SSR 追踪和降噪](../../engine/assets/shaders/system/post_ssr.wesl)，旧屏幕空间指标须重新测量 |
| 天空与雾 | [天空盒](../../engine/runtime/render/features/skybox.rs)、太阳与具备阴影页的局部灯雾散射 | 需要独立验证天空辐亮度、空气透视和局部雾的合成，避免重复曝光或重复消光 |
| 后处理 | TAA、GTAO、曝光、景深、运动模糊、Bloom、调色等 | [Volume 与自定义后处理](../wiki/engine/volume-and-binding.md)已合入。Android 限制转入 [ViewLimits](../../engine/runtime/environment/render_params/view.rs)。编辑器开关不代表已在设备生效 |
| 几何与性能 | 视锥剔除、LOD/HLOD、计算蒙皮、RenderGraph、Profiler | [连续实例合批](../../engine/runtime/render/scene_draw/draw.rs)已接通。旧审计的逐实例提交判断已过期 |
| 跨端 | Forward、TiledForward、DeferredPrimary、Deferred | 延迟路径要求可采样深度、至少 5 个颜色附件、40 B/sample 和每阶段 16 个采样纹理槽等。主线[已检查两种深度格式](../../engine/runtime/render/pipeline/pipeline.rs)，应验证功能降级结果 |

## 如何判定交付

| 项目 | 对照方法 | 需要留存的证据 |
| --- | --- | --- |
| R01 选灯 | 40 盏局部灯，分别设置 8、16、32，打乱输入顺序、改变闪烁相位，增加远处亮灯 | 编辑器、发布包的生效数及淘汰原因，主光独立，雾与表面灯表一致，旧配置行为 |
| R02、R07 局部阴影 | 无投影、单点灯、混合多灯，跨过聚光 60° 边界，遮挡物移动与消失 | 六面接缝、旧轮廓清除、缓存与强制重建对照，尺寸、重绘页数与帧耗 |
| R03、R04 平台 | 空预算与显式覆盖分别启动，比较项目设置和最终效果，记录业务视图实际路径 | 资产驻留预算和整帧显存分列。WebGPU、Windows DX12、Windows Vulkan、Android Vulkan 分列。导出成功不能代替设备画面 |
| R05、R06 一致性 | Alpha 0.6、裁剪阈值 0.5 的 Mask 表面切换灯图，对比四条光照路径。分别限制 D24S8 与 D32F 可采样能力 | 留存与裁剪像素差分，降级后的通道和原因。未复现时保留测试与证据 |
| 天空 | 固定相机、曝光与地平线，比较正午、低太阳高度和日落后，改变观察高度及雾密度 | 旧天空回退、散射与透射趋势、LUT 更新、天空和远景衔接、编译目标及实测开销 |
| TAA | 固定高光运动、切镜和遮挡序列，比较响应开关，保留静止玻璃和轮辐 | 合成测试与场景回放分列。[雨后巷口评审](2026-12-28-rendering-review.md)的 59 个上沿窗口残留 P95 ≤ 5% 仅用于该场景 |
| GI 研究 | 比较 Lumen、DDGI、SSGI、RSM 和既有烘焙组合 | 来源、预算假设、失效与回退、避免重复计光、可证伪的原型和分平台建议 |

固定机位、分辨率、动画步长、预热和采样长度。性能记录 CPU/GPU P50 与 P95，切灯重绘帧单列。缺少设备或时间戳时明确标注。样例只按本机可用性选取，长期测试优先使用自包含输入。

## 交付记录

- 2027-01-02，[动态间接漫反射预研](2027-01-02-rendering-gi-research.md)通过文档评审。保留双态烘焙，屏幕空间传光和画外单灯反弹按不同需求评估。复核了 GBuffer 插入点、历史颜色归属和逻辑内存估算，尚无 GI 实现或实机耗时。
- 同日复测 `node --test engine/tools/ssr.test.mjs`，旧用例仍从 `include/lighting.wesl` 提取已经迁移的函数，在执行像素断言前失败。交由反射负责人核对独立着色器边缘与历史覆盖。
- R01、R02、R07 首批通过代码与专项测试验收。[相机选灯](../../engine/runtime/render/light_budget.rs)在表面、雾和阴影分流前应用预算。显式限制 1–32 盏局部灯，旧工程与旧包未指定时保留 32 盏。修正聚光半角 60° 边界，空阴影图集缩至 1 × 1。4096 档空图集的逻辑容量由 64 MiB 降为 4 字节，实际显存由驱动分配。主管复跑运行时 49 项及 WebGPU 2 项通过，负责人另通过配置、编辑器与清单 3 项和 Web 编译检查。非空图集布局未变，四端实包、复杂场景帧耗与级联阴影仍待验证。
- SSR 修正用例入口、视口末段裁剪、自相交和历史深度检查。[权重](../../engine/tools/ssr.test.mjs)和[生产通道 WebGPU 回归](../../engine/tools/ssr-webgpu.test.mjs)共 20 项复跑通过。Intel Xe-LPG 上的合成地面与亮墙，1080p 半分辨率追踪，归一化亮度帧差的出屏全程峰值主带从 0.9997 降至 0.6486，次带从 0.9654 降至 0.5395。次带越界附近五帧峰值从 0.3482 升至 0.5395，旧版在该窗口之前已提前丢失部分命中。仅接收追踪修正和回归用例。[原场景平面参照](2026-12-28-rendering-review.md)的次带目标 0.012556 仍待独立验证。

- TAA 高光消退修正通过[单点](../../engine/tools/temporal-response.test.mjs)与[扫光](../../engine/tools/temporal-sweep.test.mjs) WebGPU 回归，共 14 项。主管用 `36e1274` 的着色器和新版分别开启高光响应，对照 12 组合成输入，每组 24 帧。上沿 59 窗最差 P95 从 6.159% 降至 4.887%，消退段 390 窗从 4.780% 降至 3.908%。零响应、切镜、遮挡恢复与静止细节断言通过。
- 负责人另用评片版运行器和兼容副本在 RTX 5070、Vulkan、1600 × 900 重放《雨后巷口》。独立选取的上沿 39 窗 P95 从 3.337% 降至 2.415%，消退段 331 窗从 3.337% 降至 3.249%。扩展水面 1,095 窗仍为 5.732%，后轮和玻璃边缘波动 P95 分别增加 0.138% 和 0.061%。未找到评片原始坐标，合成与独立取样均无法证明原 59 窗达标。DX12 尚缺同场景定量回放。

### 《雨后巷口》SSR 出屏位置复核

[原评片](2026-12-28-rendering-review.md)缺少原始 15 个世界点、53 × 21 扩区锚点与筛选脚本、逐帧无损图、预热帧数和额外平面组的场景副本。本次只复核空间位置与追踪条件。下列点位用于新对照，不能据此判定原主带 0.051298、次带 0.012556 的帧差目标。

本机 192 个实体，仅近洼有平面捕获。远洼的透明材质不写深度。主管按庭院眼点 (−0.36, 1.35, −1.31)、垂直视场 0.544 弧度和 1920 × 1080 无抖动透视投影复算。先切至庭院，按 60 Hz 右转 24 步、同时下转 22 步，再单独下转。以[门缝](../../engine/tools/after_rain/courtyard.py)发光面的中心线 X = 0.37、Z = −14.057 米与远洼平面 Y = −0.03175 米确定接收点。次带 X = 0.13766、Z = −10 米，主带 X = 0.21383、Z = −11.33 米。反射对应的门缝点分别在第 7.47 和 9.33 步越过画面上沿。

[追踪通道](../../engine/runtime/render/features/forward/forward.rs)取不透明 GBuffer 的法线和粗糙度，透明水面随后读取[已有反射结果](../../engine/assets/shaders/include/lighting.wesl)。为核查门缝是否能被追踪，主管对次带中心附近半分辨率的 3 × 3 个采样点求底层路面交点，用原始线性纹理的第 0 级双线性采样和 [StandardLit](../../engine/assets/shaders/surface/lit.wesl) 估算粗糙度。下表的距离上界只考虑[着色器](../../engine/assets/shaders/system/post_ssr.wesl)中的条件 `距离 × 粗糙度² < 0.17`。

| 俯转步 | 门缝点距上沿（像素，负值在画外） | 估算最低粗糙度 | 追踪距离上界（米） | 路面到发光面的最小 Z 轴距离（米） |
| --- | ---: | ---: | ---: | ---: |
| 7 | 11.67 | 0.326 | 1.60 | 3.96 |
| 8 | −13.32 | 0.346 | 1.42 | 3.95 |
| 9 | −38.47 | 0.335 | 1.52 | 3.95 |

这组估算提示追踪可能在出屏前已经终止。后续须在同一版运行时对照修正前后的 SSR、关闭 SSR 和远洼平面捕获，先核对实际 GBuffer、命中距离与置信度，再评价画面变化。采样层级、各向异性过滤、遮挡、波纹与时域抖动仍可能改变结果。

### glTF 清漆和透射贴图

[StandardLit](../../engine/assets/shaders/surface/lit.wesl) 接入清漆权重、清漆粗糙度、透射量和厚度四个线性贴图槽。主管复跑 [WebGPU 渐变对照](../../engine/tools/gltf-material-webgpu.test.mjs)，逐像素与等效标量材质比较，四项最大绝对误差均为 0。与移除贴图的对照相比，四项最大差值依次为 0.018707、0.024811、0.471924、0.309326。

[资源测试](../../engine/tools/resource-build/tests/gltf_material.rs) 7 项通过。只读核对 8 个本机工程的 707 份独立材质与 129 份嵌入材质。Web、PC、Android 的两条 Cook 路径均复测旧缓存，首次仅重建导入材质，再次命中材质、网格和纹理。全局版本保持 16。子材质显式清空扩展贴图后保存再读取，仍保留解绑状态。历史文件中已丢失的清空意图无法恢复。

[绑定与编译](../../engine/tools/shader-build/tests/gltf_material.rs)和[纹理过滤](../../engine/tools/shader-build/tests/standard_lit_filter.rs)共 5 项通过。Web、DX12、Vulkan、Android 各编译 30 个定向变体，理论上界为 64,552。Intel Graphics Vulkan 创建 14 条原生管线，前向材质实际绑定 0、2、4、6、8 张纹理，20 次解绑与恢复检查通过。另用 8 份旧 PC 和 Web 材质缓存命中无贴图变体。原生端尚未回读这些材质的像素。

编辑器共享开关已复验。四槽同时有图时，分别清空任一槽，`303e5b4` 的四份草稿均误关开关。[修复后](../../engine/editor/ui/src/core/materialSchema.ts)四份均保持开启。主管从 StandardLit 声明读取四个槽的条件，组合 64 种父材质状态与 81 种子材质覆盖，逐次核对初始值、解绑、切层和恢复继承，67,392 次检查均符合预期。

主管复跑[材质规则](../../engine/editor/ui/src/core/materialSchema.test.mjs)、[检查器交互](../../engine/editor/ui/src/panels/MaterialInspector2.test.mjs)、属性和网格槽位共 31 项通过，编辑器 TypeScript 检查通过。浏览器用真实检查器控件与内存模拟桥接，含父材质锁定与变体选择。此轮未在真实工程中写盘或验证引擎出图。

### 刚体运动矢量与时域回归

刚体使用世界位置驱动顶点位移时，原先求上一帧位移却传入了当前世界位置。[速度通道生成器](../../engine/tools/shader-build/synthesize.rs)改用上一帧基准世界位置。主管在 Intel 硬件 WebGPU 上复跑[运动矢量](../../engine/tools/temporal-velocity.test.mjs)、单点与扫光共 15 项，另通过 [Rust 路由回归](../../engine/tools/shader-build/tests/velocity_pixels.rs)。单独改变位置，以及同时改变位置和时间时，刚体速度从 (−4, 0)、(−3, 1) 像素变为 (−4, 1.9990)、(−3, 2.9980)，与蒙皮对照一致。

先前单点测试读取旧 `dist` 的 v6 库。[新夹具](../../engine/tools/temporal-shader-fixture.mjs)从源码生成 v7 的两种 TAA 变体，关闭、强度零、半强度、全强度的中心读数依次为 0.059357、0.059357、0.057159、0.054962。12 组合成扫光上沿 P95 最大值仍为 4.887%。共享测试读取器已核对一个 v6 Web 库和四个后端的 v7 库中的阶段引用。

玻璃仍沿用背景速度和深度。反向移动时前缘和尾缘的红通道绝对误差分别为 0.216736、0.193726。同向运动、切镜、深度不符和失效变换对照通过。此处仅建立玻璃回归基线，透明响应改善和原场景窗口仍待验证。

### 透明边缘的历史权重

主管在 Intel WebGPU 上复跑四组时域测试，16 项通过。[玻璃回归](../../engine/tools/temporal-glass.test.mjs)包含 19 组输入，每组 8 帧。透明边缘和不透明细纹可以产生相同的颜色、速度与深度输入。仅按颜色突变降低历史权重，虽能消除快速异向移动玻璃的前后缘误差，却将不透明细纹红通道均方根误差从 0.07469 提高到 0.07804。因此保留现有生产 TAA。

实验使用当前帧和上一帧透明覆盖率，校正抖动并检查邻域。七组运动对照的线性 RGB 边缘平均绝对误差降低 78.3%–100%。静止抖动、亚像素窄条和同速移动对照未误改采样点。两组亚像素相对运动的面积积分误差仍和基线相同。测试增加 120 次透明绘制，按两张全尺寸 RGBA8 估算，每视图在 1080p 占 15.82 MiB、4K 占 63.28 MiB。仅接收对照测试。接入前须验证多层折射、可选绑定、无透明物时的开销和视图历史失效。

### 天空与跨端联合验收

2027-01-02，主管在同一工作树执行 `cargo test --release --locked -p falx-runtime --lib`，796 项通过、3 项忽略。前次失败的两处已补齐完整名称集合和默认值检查，分别覆盖 82 个设置（74 个 Volume 参数和 8 个画质开关）与 30 个着色器角色。另运行 `falx-shader-build` 的 `city-gpu` 测试，`dual_state_lightmap`、`render_platform`、`sky_atmosphere` 和 `system_contracts` 合计 16 项通过，包含需要显式启用的 GPU 和旧库用例。

| 检查 | 实测与边界 |
| --- | --- |
| [物理天空](../../engine/runtime/render/features/sky_atmosphere.rs) | 主方向光的角半径由 `atan(source_radius)` 还原。Intel Graphics，161 × 91，Vulkan 和 DX12 均测得 0.53° 日盘宽 13 像素、15° 宽 39 像素。相机曝光翻倍与 +1 EV 一致。缺失空气透视入口与移除整个天空着色器时，[全帧回退](../../engine/tools/shader-build/tests/sky_atmosphere.rs)相对各自参照最大差值均为 0 |
| [WebGPU 天空](../../engine/tools/sky-atmosphere-webgpu.test.mjs) | Intel Xe-LPG 硬件适配器，生产着色器配合成深度，三张查找表与空气透视均有实测。日间天空上部和地平线与原生对应采样点相差至多 1/255，日盘宽度一致。未覆盖完整 Web 场景 |
| R03、R04 | [Android 视图限制](../../engine/runtime/environment/render_params/view.rs)保留手动曝光和颜色处理，关闭物理天空及高开销效果，保留项目原值。[驻留预算](../../engine/runtime/residency/budget.rs)按运行目标取默认值，显式配置优先。已验证目标选择、模拟视图及 Android 着色器编译，未运行 Android 实包 |
| R05、R06 | [WebGPU 深度读回](../../engine/tools/render-depth.test.mjs)分别为 0.25 和 0.75。运行时覆盖 D24S8、D32F 分别不可采样及恢复。Vulkan 和 DX12 [四种光照路径](../../engine/tools/shader-build/tests/dual_state_lightmap.rs)的 Mask 裁剪阈值为 0.5 时，Alpha 0.5、0.6 和 1.0 留存像素一致。切换灯图，裁剪区最大差值为 0，留存区为 173 |
| [旧库契约](../../engine/tools/shader-build/tests/render_platform.rs) | Web、DX12、Vulkan、Android 的四份 v7 旧库均通过校验，故意改变字段偏移后直接校验能拒绝。仅改变偏移时，四份库均未触发已缓存索引失效，热重载问题单列修复 |

本次接收物理天空主视图与跨端基础功能。Android 真机、旧工程编辑器截图、完整场景性能、平面捕获中的大气与动态天空环境光尚未验收。

### 太阳边缘与天空开销

主管使用同一份 [WebGPU 回归](../../engine/tools/sky-atmosphere-webgpu.test.mjs)分别加载 `08fff19` 和修正后的[天空着色器](../../engine/assets/shaders/system/sky_atmosphere.wesl)。0.53° 日盘在 160 × 90、垂直视角 90° 时仅宽 0.42 像素。真空、单位照度下，每次移动 1/8 像素，归一化的积分亮度范围由 0.000094–5.835062 收敛至 0.999752–1.001481。在 720p、60° 下由 0.981720–1.034627 收敛至 0.999842–0.999949。日心低于地平线 1.05 个半径时，带大气透射的漏光峰值由 0.00932 降至 0。地面和 120 千米高空均通过遮挡检查。另复跑原生 5 项通过，Vulkan 和 DX12 的日盘宽度与旧库回退结果保持不变。

Intel Xe-LPG、Chromium 159、1280 × 720 离屏，使用 WebGPU 时间戳，预热 2 批后轮换采样 11 批，每批 3 帧。下表为主管复测的每帧 GPU 中位数，单位为毫秒，各列均含基准开销，不含引擎调度、色调映射与读回。可用环境变量 `FALX_SKY_BENCH=1` 复测。

| 画面 | 空白 | 复用查找表 | 刷新天空视图表 | 刷新三表 | 复用查找表并开启空气透视 |
| --- | ---: | ---: | ---: | ---: | ---: |
| 全天空 | 0.022 | 0.197 | 0.350 | 0.634 | 0.218 |
| 4.5 千米处不透明表面覆盖半屏 | 0.109 | 0.218 | 0.415 | 0.721 | 0.568 |

### 着色器库热重载

[运行时签名](../../engine/runtime/fileloader/shader_v2.rs)纳入反射字段、阶段、绑定类型、材质槽位和关键字。主管复跑 12 项运行时测试和 3 项[平台测试](../../engine/tools/shader-build/tests/render_platform.rs)。先前同地址修改 `user_globals` 字段偏移未触发失效的问题，在 Web、DX12、Vulkan、Android 的四份 v7 旧库中均已修复。测试分别检查变更后重建、拒绝无效布局、失败重试、恢复原值和后续稳定命中。未改变归档格式。

补充评审发现额外绘制通道只记录了数量，透射信息只记录了开关。单独调整名称、绘制状态或光学参数也会改变缓存中的绘制结果。签名补齐这些字段、顶点流与活跃槽位后，新增的[四组回归](../../engine/runtime/render/shader/index.rs)均通过。主管复跑同一 Release 运行时测试程序，811 项通过、3 项忽略，另复跑 3 项平台测试通过。

本机 Release 下，Web、DX12、Vulkan、Android 的旧库分别有 25、7、8、7 个变体。加入绑定元数据后，未变更索引单次命中耗时中位数依次为 60.6、23.6、17.9、23.7 微秒。补齐绘制与光学元数据后复测为 65.6、24.6、18.5、24.5 微秒。此处测量 CPU 索引检查，未包含绘制或大库整帧成本。

### Android 实包复验

在 PA2373（Android API 34）用 `small-scene` 的临时副本运行 [Volume 发布测试](../../engine/tools/volume-system.test.mjs)。首次本地安装在设备确认页超时。处理安装提示后重跑，本地导出、本地启动、回环导出、回环启动和总用例均通过。两次启动都使用离线 SPIR-V，Vulkan 实际出帧 2800 × 1968，所需图形管线预热完成。四份 Volume Profile 和一份类型定义的本地及回环对象摘要一致。

[逐帧核验](../../engine/tools/volume-system/release.mjs)确认两个包的点光强度依次为 60、30、30、60，聚光强度保持 120。兼容模式关闭雾，密度为 0.01，四帧均记录 1 条限制。景深关闭后保留解析出的焦距，依次为 7.5、2、2、12 米，已纠正原脚本固定为 4 米的预期。以上为运行时日志与出帧验证。未在移动端启用物理天空或多级阴影，未测弱网和持续帧耗。结束后已核对临时测试包和新增回环映射均已移除。

### 正交相机雾开关

标准正交主视图现在遵循 Volume 的 `fog` 开关。主管复跑 8 项运行时测试及 [Vulkan 离屏测试](../../engine/tools/shader-build/tests/orthographic_fog.rs)。Intel Graphics 上，沿相机轴向 2、6、2、12、24 米的五个点，在 8 米雾距离下蓝通道分别为 80、145、80、161、161。改变裁剪面后结果一致。距离缩至 3 米后读数为 80、104、80、104、104。默认、关闭、旁路与预览均为全零。深度格式受限与恢复由模拟设备覆盖，编辑器交互及其他图形后端未实测。

### 局部阴影缓存与强制重绘

2027-01-02，主管复跑 [Vulkan 离屏回归](../../engine/tools/shader-build/tests/local_shadow_cache.rs)。Intel Graphics，输出 256 × 128，D32 图集 512 × 768。一个点光占六页，一个聚光占一页。用交替的对象标识触发整图清除，按附件操作、绘制数和三角形数核对页数。缓存组与强制重建组的 RGBA8 画面逐像素相同。静止更新 0 页，移动、移出和返回各更新 1 页，删除对象触发 7 页全量更新。点光与聚光的旧轮廓分别覆盖 573 和 543 像素，移动后残留均为 0。

每组预热 4 次，再交替采集 32 对帧。下表为主管复跑的 GPU 时间戳，单位为微秒，按 P50 / P95 列示。颜色读回在测量区间外。这组小场景的数字仅用于比较两条更新路径。

| 状态 | 缓存整帧 | 重建整帧 | 缓存 ShadowMap | 重建 ShadowMap |
| --- | --- | --- | --- | --- |
| 点光静止 | 120.83 / 121.98 | 128.91 / 131.25 | 跳过 | 13.49 / 14.37 |
| 点光切换 | 123.07 / 124.11 | 129.01 / 130.36 | 4.74 / 5.00 | 13.59 / 14.27 |
| 聚光静止 | 119.64 / 122.08 | 129.43 / 130.68 | 跳过 | 13.39 / 13.96 |
| 聚光切换 | 120.89 / 123.18 | 129.64 / 132.81 | 4.74 / 5.21 | 13.44 / 14.32 |

### R08–R09 级联阴影投影与图集

接收[分级投影](../../engine/runtime/render/features/shadow/cascades.rs)、布局、剔除和缓存单元。1、2、4 级的[核心用例](../../engine/runtime/render/features/shadow/cascades/tests.rs)与[模拟设备渲染图用例](../../engine/runtime/render/pipeline/tests/csm.rs)覆盖透视和正交相机、重叠区域、亚像素移动、设备与容量限制、同尺寸切换级数、局部灯共存，以及 100 米处接收面和高 320 米的视锥外投影物。主管复跑 Release 专项 58 项通过，其中 9 项为新增回归。同一测试程序全量运行 807 项通过、3 项忽略。

2027-01-02 接收[运行时接口](../../engine/runtime/render/pipeline/pipeline.rs)、表面、镜面捕获及雾的接入。默认单级。请求多级后，表面与雾用同一主相机深度选级，旧接收端使整个视图回退到单级。独立的可选绑定 23 占 448 B，保留 View、Object、Atmosphere 的 3472、192、352 B 布局。主管复跑 Release 运行时 813 项通过、3 项忽略。[四端契约](../../engine/tools/shader-build/tests/system_contracts.rs)覆盖 Web、Windows Vulkan、显式 Android Vulkan 和 DX12 的编译与反射，含旧 DXIL 跨组寄存器映射。Forward Full 保留 8 个引擎纹理槽和 8 个材质纹理槽，StandardLit 变体上界仍为 64552。

主管在 Windows Intel Graphics 上复跑[像素对照](../../engine/tools/shader-build/tests/csm.rs)，DX12 和 Vulkan 均使用 256 × 128 RGBA8 离屏读回，覆盖 Forward、TiledForward、DeferredPrimary 和 Deferred。

| 对照 | 两后端实测 |
| --- | --- |
| `303e5b4` 旧表面源码与默认单级、恢复单级、静止缓存和精简库 | 各自对照的最大通道差均为 0 |
| 80 米接收面，单级、二级、四级、遮挡物移开、移除 | 中心红通道依次为 223、46、46、223、223 |
| 正交级间过渡与末级淡出 | 824 个中间像素，容差 2 以内无越界。末级红通道由 46 恢复至 223 |
| 正交与透视雾，镜面捕获 | 雾中心阴影与受光红通道为 184 和 223。两种镜面路径的阴影最大差均为 81 |
| 局部雾与方向光级数切换 | 点灯、聚光分别有 13520 和 2240 个贡献像素，单级与四级对照最大差为 0 |

本轮多级入口在 `PbrRenderer`，工程设置与编辑器尚未接入。浏览器复跑了局部阴影与材质用例。WebGPU 和 Android 的多级像素、完整历史发布包、无可靠包围盒的极端顶点形变以及多级帧耗仍待验证。

#### 工程级联设置接口评审

2027-01-02 通过接口方案评审。下表列出待实现的接入点与验收条件。工程保存请求值，每个视图在绘制时按着色器能力及图集容量决定实际级数。实际级数降低时保留工程请求。

| 接入点 | 评审结论及验收条件 |
| --- | --- |
| [工程设置](../../engine/tools/resource-build/project.rs)与[四端清单](../../engine/tools/cli/project_assets.rs) | `settings/render.toml` 的 `[sun_cascades]` 与启动清单使用同一组 `count`、`distance`、`overlap`。缺省分别为 1、100 米、0.1。级数只取 1、2、4，距离为有限正数，过渡比例在 0 至 0.5 之间。逐键更新并保留同表扩展字段、其他表及旧后处理键。 |
| [旧包](../../engine/runtime/fileloader/ui_asset.rs)与[云包](../../engine/runtime/fileloader/release.rs) | 保留启动清单版本 2，缺表或缺字段取默认值。云包直接反序列化内嵌清单，须在反序列化时拒绝显式非法值。目录工程、ZIP 工程、普通发布与[云发布](../../engine/tools/cli/release.rs)分别核对。 |
| [Web](../../engine/runtime/application/browser.rs)、[Windows](../../engine/launchers/native/native_launcher.rs) 和 [Android](../../engine/launchers/android/android_launcher.rs) | 普通场景、分区地图和换场沿用项目请求。验证 Windows 窗口和离屏两条路径、Android 窗口重建及换工程恢复默认。编辑器主世界和 Play 可使用工程值，资产预览保持单级。多相机按稳定的 [view_key](../../engine/runtime/application/systems.rs) 隔离，配置变更只使对应视图历史失效一次。保留渲染器直接调用语义。 |
| [编辑器事务](../../engine/editor/service/editor_changes.rs)和[桥接](../../engine/editor/web/editor_web.rs) | 显示请求值，并区分主相机未绘制、无方向阴影和实际 1、2、4 级。单级保留距离与过渡。验证只读、Play、无地图会话、撤销与重做、保存及重载。交错编辑后处理与阴影时，撤销只恢复相应字段。首次创建设置文件后撤销须恢复其原始缺失状态。 |

[工程同步](../../engine/editor/project/project.rs)须分开验证全量替换、局部增量和本地待保存修改。全量重载缺设置时恢复默认，局部增量未携带设置时沿用原值。迟到的更新不得覆盖本地新编辑。SSR 场景回放期间先验证独立控件，工程、启动和宿主接入待回放交接后逐批验收。

#### 级联阴影独立控件

主管复跑[受控组件](../../engine/editor/ui/src/panels/SunCascadesSettings.tsx)的 TypeScript 类型检查及 [5 组离线交互测试](../../engine/editor/ui/src/panels/SunCascadesSettings.test.mjs)，均通过。初版会提交 `1e-60` 和 `1e60` 米，转成渲染器使用的单精度浮点数后分别为零和无穷大。修正后，独立挂载复测 12 个距离和 5 个过渡比例边界，两个非法距离均未提交，`1e-44` 与 `3.4028235e38` 米均按输入值各提交一次。实际级数变化不回写请求值。测试由内存中的父组件接收结果，工程写盘、宿主撤销及真实相机读数待接入后验证。

## 对标资料

- [Unity HDRP 阴影](https://docs.unity3d.com/Packages/com.unity.render-pipelines.high-definition@17.0/manual/Shadows-in-HDRP.html)与[渲染管线比较](https://docs.unity3d.com/6000.0/Documentation/Manual/render-pipelines-feature-comparison.html)用于比较光源、阴影页、过滤、质量分档与材质特性。
- [UE Sky Atmosphere](https://dev.epicgames.com/documentation/en-us/unreal-engine/sky-atmosphere-component-in-unreal-engine)与[参数说明](https://dev.epicgames.com/documentation/en-us/unreal-engine/sky-atmosphere-component-properties-in-unreal-engine)用于评审散射、吸收和空气透视。
- [UE Lumen 技术细节](https://dev.epicgames.com/documentation/en-us/unreal-engine/lumen-technical-details-in-unreal-engine)与[移动端渲染功能表](https://dev.epicgames.com/documentation/unreal-engine/rendering-features-reference)用于划分设备能力和回退策略。
