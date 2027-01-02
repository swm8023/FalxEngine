> 摘要：解释 Falx 从实例段到原生索引间接绘制的路径选择、距离档所有权、Hybrid 几何、主影可见性和诊断口径。

# GPU 驱动渲染管线

## 怎样选择提交路径

[应用](../../../engine/runtime/application/systems.rs)负责世界更新，[PbrRenderer](../../../engine/runtime/render/pipeline/pipeline.rs) 负责绘制。自行组合两者的宿主应在帧边界同时设置 `Application::submission_mode` 和 `PbrRenderer::set_submission_mode`。两者默认沿用 `Legacy`。[Windows 原生启动器](../../../engine/launchers/native/native_launcher.rs)和 [Android 启动器](../../../engine/launchers/android/android_launcher.rs)显式请求 `Gpu`，允许 Cluster，优先让同一几何、只有一个叶子的兼容组复用完整索引范围。渲染模式与 Forward、Deferred 光照路径分别控制。

| 模式 | 视图筛选和绘制 |
| --- | --- |
| `Legacy` | 原 CPU 列表，只合并同状态、同几何且实例槽连续的相邻项 |
| `Cpu` | CPU 并行剔除，在可重排区间内归并状态与几何相同的实例，直接绘制 |
| `Gpu` | 原生 Compute 决定可见实例和间接参数，刚性 Opaque、Masked 的主视图和阴影可继续细筛 Cluster |

Web、缺少必要计算或间接绘制能力的设备可走 CPU。关闭 `ClusterOptions::enabled` 或单模型细筛仍可用 GPU 实例剔除。透射、透明、变形、镜面捕获和依赖顺序的操作沿用兼容路径，不跨这些边界重排。

GPU 持有上帧的实际档时，同步切到 CPU 会返回 `false`。此时在下一帧提交前等待 `switch_submission_mode(device, mode)` 交接历史，再改应用模式。设备更换会清空旧缓冲与历史。常规画帧无需读回选档和可见数。

## 从模型到视图

1. [工具侧派生](../../../engine/tools/resource-build/hybrid_cache.rs)按最终几何和 section 生成 Hybrid 数据。每个叶子最多 128 个三角形。顶点、属性和索引一起重排，原序映射保留有序绘制语义。共享几何只有一份网格布局，模型的 `cluster_rendering` 决定是否允许细筛。运行时不会重新聚簇。
2. [RenderScene](../../../engine/runtime/render/sync.rs) 接收 ECS 增量，共用带代际的实体身份和静止帧快照。[实例段](../../../engine/runtime/render/driven/ranges.rs)按流送 Cell、逻辑模型和规则版本组织。CPU 用真实成员的保守并界先筛 Cell 再筛段，段内参考中心范围用于距离判断。界不可靠时继续向下检查。移动、无 Cell 的成员可直送。
3. [资源交接](../../../engine/runtime/scene/streaming/lod_cut/commit.rs)保留每档的几何、材质与就绪状态。适用的多档距离模型带上 `Payload`。固定档、屏占比、HLOD 代理和组成员等读取 CPU 提交结果。涉及不支持的材质或捕获时按兼容规则处理整模。
4. [选档](../../../engine/runtime/render/driven/selection.rs)在阴影之前完成。每个主视图用自己的相机距离选择整模的一个可用档，包含主视锥外可能投影的对象。跨段合批不合并各自的可用档集合。主色、深度、速度和投影共用同一结果，再各自筛可见性。
5. [列表编译](../../../engine/runtime/render/view/setup.rs)按视图和 Pass 检查管线、动态模板参考值、材质纹理与采样器、灯图、对象页和几何。材质参数通过索引访问。相同模型、材质名或 Shader 名都不能单独确定合批。静态单视图在模板、成员、过滤器、对象页代际等条件一致时，可复用已完成帧槽的批次和调度，仍重新传入视锥、实际档和复位计数。动态变化、脏投影等情况下会重新准备列表。

直送实例只有姿态变化，且快照中的身份、档表和绑定仍匹配时，GPU 复用驻留的选档记录，更新对应页的直送参考中心。选择变换更新的路径时 CPU 仍会核对快照成员。更新世界界后重新生成剔除输入，不复用旧的可见结果。移动投影者还会更新投影记录。成员变化、静态归属变化或资源版本变化都会重新准备相关数据。

按[距离规则](../../../engine/runtime/render/driven/lod.rs)，先除相机来源倍率并判断最大距离，再除模型距离倍率。实际比较使用平方距离。进入阈值含等号，越过旧档退出阈值才退档。配置中永久缺少的档不参与分界。目标档暂时未就绪时优先合法旧档、就绪入口档，最后按可用档选。只有一档时直接采用，无可用档则隐藏。实际档按主视图、对象、模型、规则版本保存。

## 两种索引来源

- [完整实例](../../../engine/runtime/render/driven/submit.rs)复用原始 VB/IB 范围。Compute 压紧可见实例引用，间接参数给出实际实例数。
- [Cluster](../../../engine/runtime/render/driven/clusters.rs)只遍历已选档内的包围体层次结构（BVH）。父界完全在视锥外就跳过子树。叶子编码同一 section 的连续索引范围。CPU 的 Level/Cell 流送空间索引与这棵树用途不同。
- 同几何页内兼容的不同 Mesh 可共用临时 IB。[顶点拉取入口](../../../engine/tools/shader-build/v2/cluster.rs)从索引高 12 位取得页内实例和 section 引用，低 20 位取得局部顶点。相同的局部编号经各自引用访问几何、变换和材质。超出编码、节点或设备限制时可继续完整实例绘制。
- [细筛程序](../../../engine/assets/shaders/system/cluster_cull.wesl)先计数、扫描和核容，再并行写索引。未获配的实例 section 保留 GPU 已选档走完整实例命令，其他单元的结果不清零。空命令的有效计数为零。每批单独发出 Indexed Indirect，`firstInstance` 为零，不依赖多命令计数扩展。

## 阴影和遮挡

可能改变档位的投影者会让相关视图的旧 Atlas 失效。无法证明覆盖等价时复用纹理并清绘，允许整图更新。即使候选集合相同，也可能已经跨过迟滞边界。主视图深度不用于剔除阴影投影者。

`set_hiz(true)` 允许在有可复用预深度时开启[双阶段遮挡](../../../engine/runtime/render/driven/hiz.rs)。常规 Z 清值为 1，层次取最大值并保留奇数边缘。历史只推迟疑似遮挡项，保留待复查子树。本帧首批深度重建层次，重新检查后先补深度和速度，再让依赖完整深度的灯光及主色消费并集。首帧、视图不连续或投影和分辨率变化时跳过预测。没有可靠的预深度或采样能力时保留常规绘制。

## 核对实际工作量

在提交后按需调用 `submission_report(device)`。按 `view_key` 用 [FrameReport::main_shading](../../../engine/runtime/render/driven/diagnostics.rs) 统计一次主色。每条非空命令贡献 `indexCount × instanceCount / 3`，排除阴影、镜面、透明、深度和速度。`uploaded_bytes` 记录选档及可见性相关上传，`lod_uploaded_bytes` 单列其中的选档部分。对象常量、纹理等另计。`requested` 与 `actual` 区分请求和实际路径，`fallback` 记录能力或程序缺失导致的路径变化。`instance_only_items` 按 Pass 统计只进入完整实例路径的候选，`capacity_fallbacks` 统计 GPU 细筛后容量不足的单元。区分已编码和实际非空的命令。GPU 数量未知时仍需执行清除和间接绘制。

可参考[三端离屏断言](../../../engine/tools/shader-build/tests/common/driven.rs)和[性能统计口径](profiler.md)。诊断读回会等待设备，放在计时区间外。比较帧时还需固定镜头、画质、资源状态和设备，单列 CPU 提交、GPU 执行与在途内存。
