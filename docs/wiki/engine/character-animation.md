> 摘要：说明 FalxEngine 角色动画 V2 架构（`FLXAGR02` v6、`FLXANM02` 量化压缩、`FLXRIG01`、`FLXMRP01` Morph Target、DQS 双四元数蒙皮、宿主机 `ufbx` FBX 导入）、19 种 V2 姿态图节点与多状态机、表达力与 3D 动态 Motion Warping、大规模人群 CPU/GPU 蒙皮优化（URO/BoneLOD/CrowdPosePool/剔除先于蒙皮与单次批处理 Compute Pass）、离线 IK Rig 重定向，以及双端共享的 3D 视口 Gizmo / PIE 实时调试工作台。

# 角色动画图与骨骼运行时

从仓库根目录生成两名信使的临时样例。生成器输出一个独立工程路径。工程里保留了旧节点动画，两个角色共用一张动画图。

```powershell
$demo = node engine/tools/character-animation/project.mjs
.\restart_editor.ps1 -Project $demo -Web
```

Windows 桌面端去掉 `-Web`。打开资源浏览器的 `assets/animations/locomotion.animgraph.json`。把预览参数 `speed` 设为 0、1、3，分别检查待机、步行、跑步。设为 2 可以观察走跑权重和左右脚同步标记。叠加 `Fire` 看上身和枪口，切到 `Roll` 看全身动作和时间轴。预览支持暂停、步进、拖动和循环，预览输入不会写回默认参数。保存后运行场景，在「动画实例」切换角色并暂停回看最近的诊断快照。暂停回看只冻结诊断采集，场景继续运行。

## 制作与检查三段换弹

```powershell
$range = node engine/tools/character-animation/project.mjs --scenario
.\restart_editor.ps1 -Project $range
```

打开同名动画图，在「动作」选择 `Reload`。首段松开弹匣，`Insert` 装入，`Close` 收尾。预览 0.25、0.75、1.25 秒，对照诊断中的当前片段和时间轴。运行场景后，青色信使尝试在翻滚中开火，橙色信使独立完成换弹。按 1 或 2 接管，WASD 移动，Shift 加速，F 开火，R 换弹，空格翻滚，T 恢复自动演练。工程 README 列出每个观察点。

- **蒙太奇**。首段仍由 `action.clip` 指定。首段的 `sections` 是片段内跳转点。追加的 `segments` 各自指定段名、片段、混合秒数和取消窗。选择段条后，时间轴编辑该段的取消窗和对应片段的事件。重复使用同一片段时，事件定义共享，取消窗独立。
- **跳转与时长**。多片段按顺序各播一次，保留每个片段的速率和逆播方向，禁止零速。转场从新段开始时混合，不扣减总时长。未追加段的动作沿用原有循环行为。使用原动作令牌调用 `jump(token, "Insert")` 可以进入装入段，跳过的事件和根运动不会补发。首段片段名、首段跳转点与后续段名在同一动作内须能唯一定位。
- **同骨架复用**。「导出蒙太奇」生成 `.montage.json`，包含动作和它引用的片段定义、挂点、槽、遮罩。源模型和动作资源沿用 UID，目标工程需要能解析这些引用。导入时同名且内容相同的依赖复用，内容不同会报错，重复动作名自动加后缀。合并结果通过图编译校验才写入草稿，可一步撤销。导入后仍需保存动画图。

## 连接姿态图

在双角色演练工程打开同一资产，切到「姿态图」。状态机输出同时接到混合节点的 A 口和上身槽。上身槽经过头部瞄准 IK 接 B 口。混合结果再经过全身槽和最终输出。选择 `Fire`，将 `speed` 设为 1，暂停在 0.25 秒。把预览输入 `upperWeight` 依次设为 1、0.5、0，观察举枪、半抬手、行走摆臂。权重为 0 时，上身槽和 IK 会在节点和诊断中标成跳过。全身槽仍能执行翻滚。

旧图只显示状态机、按列表排序的动作槽、IK、输出这条默认链路。单纯查看不会修改图源。选择生成默认图或编辑节点后，文档写入 `pose_graph.nodes`。拖动卡片改布局，从输出端口拖到输入端口建立或替换连接。也可以直接在节点属性里选择输入。选中连线后插入片段或参考姿态会自动创建双输入混合。旁路时选择保留的输入。操作支持撤销、重做，恢复默认可回到按槽顺序计算的模式。

| 节点 | 执行规则 |
| --- | --- |
| 状态机 `machine` | 从主状态机或 `machines[]` 中指定的次级状态机（如上半身独立状态机）取得基础姿态；多个下游共享一次求解。 |
| 参考姿态 `rest`、片段 `clip` | 分别取绑定骨架的静止姿态、或采样指定片段（V2 支持独立 `looping` 与 `sync_to_machine` 控制）。 |
| 动作槽 `slot` | 把当前动作按该槽的遮罩和加法配置叠到输入；支持中段循环蒙太奇（`looping`）与 `NotifyStateTick` 逐帧持续事件。 |
| 混合 `blend` | A 为基础，B 为目标，支持 0..1 常量/浮点参数、骨骼遮罩、加法混合及 `mesh_space` 模型空间分层混合（消除转身斜歪）。 |
| 多路切换 `blend_list` | 按整型或布尔参数在多路输入间按指定时长和 `TransitionCurve` 平滑切换（如武器/姿态切换）。 |
| 缓存姿态 `cached_pose` / `use_cached_pose` | 命名缓存中间姿态并多处复用，避免上游子图重复求值。 |
| 子动画图 `sub_graph` | 在 Cook 期展开外部 `.animgraph.json` 子图并映射参数，支持模块化动画库复用。 |
| 瞄准偏移 `aim_offset` | 2D 参数驱动的叠加式上下左右瞄准姿态偏移（支持遮罩与权重参数）。 |
| 约束 `ik` | 可在姿态图多个位置按 `constraints[]` 子集分阶段求解模型空间 Aim 与双骨 Limb IK（支持 `soft` 软阻尼与 `max_stretch` 拉伸上限）。 |
| 多骨链表 `fabrik` | 基于 FABRIK 迭代求解多骨链（含 `cone` 锥形与 `hinge` 铰链关节限位）。 |
| 扭转骨骼 `twist` | 将源骨绕指定轴的扭转分量按权重分发到多节前臂/大腿/颈部扭转骨，消除糖果纸塌陷。 |
| 程序化修改 `modify_bone` | 在局部或模型空间对指定骨骼执行替换或叠加平移/旋转/缩放。 |
| 弹簧骨骼 `spring_bone` | 轻量级 Verlet 链式弹簧模拟（头发/披风/挂件），支持重力、风场、最大偏角与球体/胶囊体碰撞。 |
| 惯性过渡 `inertial` | 上游状态或动作切换时，从已显示姿态和速度衰减到新姿态；支持 `TransitionCurve::Inertialize` 与五次 `Hermite` 等过渡曲线。 |
| 步态 `gait` | 沿模型前方调整步幅，支持 `spines[]` 多节脊柱权重分摊与 1..=8 条腿链（适配四足/多足生物）。 |
| 接地 `ground` | 固定支撑脚（1..=8 条腿链），按腿长可达区间调整骨盆，求解腿部双骨 IK，依赖外部地面查询。 |
| 输出 `output` | 生成全局骨骼变换、曲线绑定结果与 Morph 权重，供挂点、材质与 GPU 蒙皮使用。 |

V2 姿态图取消旧版 128 节点与单例限制，单图最多支持 **512 个节点**、多 `machine`、多阶段 `ik` 及任意多路复用 DAG。节点 `id` 唯一，`position` 仅用于画布布局。编译从输出端反查依赖（含 `use_cached_pose -> cached_pose` 拓扑边），拒绝环路、断线、无效名称和错误参数类型；绑定时按最后一次使用分配可复用的姿态缓存。

状态转移除兼容简单条件列表外，还支持 V2 递归布尔表达式 `expr`（`all` / `any` / `not` / `compare`，支持 `param`、`const`、`remaining_time`、`remaining_ratio`）、5 种过渡曲线 `curve`（`linear`、`ease_in_out`、`cubic`、`hermite`、`inertialize`）、触发器 `auto_reset` 自动复位，以及跨状态 `sync_group` 同步组对齐。

动画曲线通过 `curve_bindings` 在运行时驱动四类目标：`material_param`（零重编驱动 `DynamicMaterial`）、`parameter`（写回动画图参数）、`ik_weight`（动态调节 IK 约束权重）与 `morph`（驱动 BlendShape 表情/变形权重）。

## 压缩、重定向、Morph Target、DQS 与 FBX 资产管线

- **`FLXANM02` 纯 Rust 量化压缩与流式驻留**：Cook 期使用纯 Rust [clip_codec.rs](../../../engine/runtime/fileloader/clip_codec.rs) 和 [anim_compress.rs](../../../engine/tools/resource-build/anim_compress.rs) 按四档精度（`Lossless` / `High` / `Standard` / `Compact`）执行恒定轨剥离、静息轨剔除、Smallest-Three 48-bit 四元数与量化平移/缩放/Morph 压缩，配合 `SampleCursor` 游标加速采样；可在模型 `.meta` 的 `animation_compression` 中按整模型或单片段覆写档位。片段支持 `streaming = true` 按需流式驻留，骨架拓扑采用紧凑二进制 `FLXRIG01` 编码。
- **离线跨骨架重定向（`IkRig` / `RetargetProfile`）**：通过 `.ikrig.json` 与 `.retarget.json` 定义骨盆、参考姿态偏移与骨骼链映射，使用 `falx-cli retarget` 或编辑器「工具 → 骨架重定向」将动作烘焙为标准 `.anim.toml`，支持骨盆高度比例缩放、旋转增量传递与双骨/FABRIK 末端 IK 精修（见 [retarget.rs](../../../engine/runtime/animation/retarget.rs)）。
- **稀疏 Morph Target（`FLXMRP01`）与 DQS 双四元数蒙皮**：`MeshAsset` v7 携带可选稀疏 CSR `FLXMRP01` 变形块，`TrackProperty::MorphWeight = 4` 支持动画驱动权重，`MorphState` 按 `overrides > curves > clips > defaults` 优先级合成。统一 8-binding 计算着色器 [skinning.wesl](../../../engine/assets/shaders/system/skinning.wesl) 在单次 Compute Pass 内先后执行顶点 CSR Morph 预变形与骨骼蒙皮（支持传统 64 B/关节 LBS 与 32 B/关节半球对齐 DQS，非均匀/镜像缩放自动回退 LBS），纯 Morph 无骨骼网格（`stride == 0`）同样维护双缓冲速度场顶点缓冲用于 TAA/Motion Blur，且 `SkinBounds` 自动计入 Morph 包络防止错误视锥剔除。
- **宿主机 `ufbx` FBX 导入**：[import_fbx.rs](../../../engine/tools/resource-build/import_fbx.rs) 仅在非 `wasm32` 宿主机编译并解析 Binary/ASCII `.fbx`（Y-up/米制归一化、`PreRotation`/`PostRotation`、>4 权重裁剪、BlendShape 与多 AnimStack 烘焙），`falx-runtime`、`wasm32` 与 Android 端始终保持 100% 纯 Rust 零 C/C++ 依赖。

## 3D 动画工作台与非破坏性 PIE 实时调试

- **3D 视口 Gizmo 叠层与骨骼树**：WebGPU 与 Windows 桌面端共享 `editor_animation_graph` 协议，[overlay.rs](../../../engine/editor/service/animation_graph/overlay.rs) 随预览快照输出相机矩阵、投影关节、遮罩 `0..1` 权重、挂点、IK 目标/极点/瞄准与 SpringBone 碰撞体；[ViewportGizmoOverlay.tsx](../../../engine/editor/ui/src/panels/animation/ViewportGizmoOverlay.tsx) 在透明 3D 视口上绘制骨骼线框、遮罩热图与可拖拽 RGB 平移/旋转 Gizmo（单次拖拽合并为单个 Undo 步），并与层级搜索型 [BoneTreePicker.tsx](../../../engine/editor/ui/src/panels/animation/BoneTreePicker.tsx) 悬停高亮双向联动。
- **预览测试地形与 60 秒历史**：[terrain.rs](../../../engine/editor/service/animation_graph/terrain.rs) 提供 `Flat`、`Slope`、`Stairs`、`Wall` 四类程序化测试地形网格与解析高度场，预览历史时长上限由 10 秒放宽至 **60 秒**；「工具」面板统一集成地形预设、实时 Morph 滑块与 Linear/DQS 切换、`FLXANM02` 压缩档位对比与即时重 Cook，以及离线骨架重定向。
- **非破坏性 PIE 实时调试**：Play 运行期间切换到动画图标签不再终止 `WORLD_PLAY`，工作台自动进入只读 `LIVE PIE` 模式，按 125 ms 轮询选中角色实例并保留 180 帧暂停回看历史，在状态图、姿态图与诊断面板实时高亮活跃状态、过渡进度、活跃/剪枝节点与分支权重。
- **高效图与曲线编辑**：状态图支持可折叠 `StateGroup` 分组容器与双击下钻；2D 混合空间使用交互式 Delaunay [BlendSpaceCanvas.tsx](../../../engine/editor/ui/src/panels/animation/BlendSpaceCanvas.tsx)（拖拽样点、片段拖放、网格吸附、滚轮缩放）；时间轴支持展开多曲线 Bezier [CurveGraphEditor.tsx](../../../engine/editor/ui/src/panels/animation/CurveGraphEditor.tsx) 及内联 `CurveBinding` 编辑；姿态图支持独立弹出窗口、Shift 框选多节点移动、Ctrl+C/V 子图复制粘贴、右键菜单添加全部 V2 节点及仅本地保存的编辑器注释框。
- **姿态 PNG 缩略图**：工程服务 [animation_thumbnail.rs](../../../engine/tools/cli/animation_thumbnail.rs) 为 `AnimationClip` 与 `AnimationGraph` 离屏软件蒙皮并渲染 128×128 姿态 PNG，通过 `GET /.falx/thumbnails/<uid>.png` 提供给双端资源浏览器。

预览和 Play 诊断中的「姿态图」按执行顺序列出节点，显示上次求解的局部权重、跳过的节点与额外缓冲数量。状态机与动作的采样权重在进入图之前计算。关闭某条视觉分支不取消动作，也不会吞掉通知或根运动。改变玩法行为应使用取消或阻塞槽。需要回看原始片段时，在「片段」中选择目标即可隔离姿态图。

## 步态、脚锁和目标根运动

在仓库根运行 `node engine/tools/character-animation/project.mjs --locomotion`，用 `.\restart_editor.ps1 -Project <输出目录>` 打开运动演练。青色角色走平地，橙色角色经过 6 厘米台阶。按住 G 将步幅和朝向暂时恢复为 1 和 0。切到姿态图可看到全身槽依次连接惯性过渡、步态、接地、输出。把接地放在末端可避免后续混合再次移动支撑脚。

腿链按大腿、小腿、脚踝的顺序绑定，可配置一至两条。`pole` 是模型空间膝盖朝向参考点，`sole_height` 是踝关节到脚底的高度。使用 Y 轴向上、Z 轴向前的模型。脚底高度不超过 `plant` 时建立接触，超过 `release` 时释放。丢失地面、坡度超过 60°、目标偏移或根位置突变超过 `max_distance` 也会释放。`max_pelvis` 限制骨盆的垂直修正。锁点存于角色根的父空间，查询会刷新支撑高度。

含惯性或接地的图在编辑器中从零点按 60 Hz 重建，支持 Flat / Slope / Stairs / Wall 预览测试地形，最多回放 **60 秒**。查看更长动作可以切成单片段，真实场景阻挡可在 Play 与 `LIVE PIE` 模式下直接检查。把 `speed` 设为 1，分别定位到 0.125 和 0.625 秒。修改 `stride`、`yaw` 或旁路接地，检查运动质量中的锁脚数、持续锁定期间的最大水平滑移、骨盆偏移、相邻求解的最大关节角变化和惯性残量。手部误差取动态肢体 IK 末端到目标的最大距离。Play 同时显示本步意图与实际运动的平面距离差和偏航差。

玩法可以调用 `player.play_warped("Roll", Motion { translation: [0., 0., 1.5], yaw: 0.3 }, 0.15, 1.)`（以及支持 3D Y 轴爬墙/跳台目标、动态 `update_warp_target` 与 `motion_bone` 轨迹提取，还支持 `play_with_rate` 变速播放和 `root_motion_blend = weighted` 权重混合根运动）。取消、跳段或失去根运动控制权会停止适配。控制器决定实际位移，遇阻后不补走被拒绝的距离。

自建播放器通过 `solve_on(model, &ground)` 提供同一父空间下的角色变换和地面查询。`solve()` 不提供地面。重生或传送后可调用 `reset_pose_history()`。挂点事件使用步前历史独立补采，避免改变主姿态的惯性和锁脚状态。实现见 [步态](../../../engine/runtime/animation/player/gait.rs)、[接地](../../../engine/runtime/animation/player/grounding.rs)、[惯性](../../../engine/runtime/animation/player/inertia.rs) 和 [根运动窗口](../../../engine/runtime/animation/timeline/warp.rs)。

## 节点、状态与 IK

在「节点」拖动卡片，拖右端连接点到目标状态可建立转移。单击连线可选中或删除。坐标写入 `layout`。放大画布或弹出窗口时，仍与原工作台共用一份编辑历史。二维混合视图使用编译得到的三角形和当前基础层的实际权重。

状态或分组只能归属一个直接父组。`groups[].initial` 必须是直接成员。进入组时逐层找到入口叶状态。每个固定步依次检查叶状态、由内到外的分组以及 `from="*"` 的全局转移，同级按声明顺序，最多选中一条。过渡期间只有标记 `interrupt` 的候选边可以抢占，抢占从上一步的混合结果接续。多个状态可以通过 `{ "kind": "reference", "name": "Gait" }` 引用 `poses` 中的同一姿态。引用链和组层次都禁止形成环。共享姿态只共享采样定义，状态时钟与转移仍各自管理。

在「IK」添加瞄准或两骨约束。骨骼按唯一名称或完整路径绑定。瞄准的局部轴随骨骼变换，目标方向在模型空间。角度误差按求解后的实际局部轴计算。两骨约束沿祖先链指定根、中、末端，允许中间有辅助骨。拖动正、侧、俯投影的目标或极点会保留第三轴。末端误差以模型单位显示。`normal` 可将末端局部 +Y 对齐地面法线。

## 从文件到执行计划

- glTF 和 GLB 可同时含网格和动作，也可只含动作。独立 `.anim.toml` 保留目标路径、原节点索引、插值方式和关键帧数据。旧版缺字段时按无索引、线性插值处理。重导入优先匹配唯一原名，再匹配唯一轨道内容。遇到歧义，分开执行改名和改关键帧两次导入。
- `.animgraph.json` 自带 UID。`skeleton` 引用含 Rig 的几何子资产，`clips[].asset` 引用动作子资产。多个命名片段可以切自同一动作。`start` 与 `end` 使用源文件绝对秒，标记、事件、曲线和动作段使用片段内相对秒。重名骨骼使用从根开始的完整路径，例如 `Root/Hips/Spine`。
- `Program::compile` 检查参数、条件、表达式、多状态机、状态、采样点、遮罩、槽、曲线绑定与时间范围，生成索引、二维三角形、子图展开与动作计划。Cook 还会用真实骨架与各轨道做绑定检查。图以 `AnimationGraph` 资源写入包，采用 **`FLXAGR02`（v6）** 二进制格式保存完整编译计划与 V2 图源；旧版 `.animgraph.json` 可用幂等命令 `falx-cli migrate-animation --directory <project>`（支持 `--dry-run`）一次性迁移至 V2。
- 渲染侧对蒙皮管线采用 **先视锥剔除后蒙皮 + 单次批处理 Compute Pass + 静止角色跳过派发**，并为 AlphaClip / WPO / PDO 材质补全 `velocity_skinned` 变形速度场；高刷屏（120/144/240 Hz）下基于固定步 `alpha` 执行姿态渲染插值；大规模人群同时启用平铺连续数组 `Skeleton` + `FkCache` 脏子树前向运动学 + 4-wide `nlerp` + ECS `Query::par_iter_mut` 多线程并行、屏幕占比自适应 URO、CPU 骨骼 LOD 与 `CrowdPosePool` 共享池。
- Web 与 Windows 共用 `editor_animation_graph` 的校验、回读、保存准备、预览和 Play 检视。写盘走工程服务的基线校验及热更新。预览使用模型世界的独立 Player，从起点重放到指定时间，事件只供显示。预览世界为当前图的骨架和片段持有去重的 CPU 资源租约。切换时先申请新依赖，再释放原有依赖，退出预览时由所在世界回收。工作台按每批最多 6 个资源加载，切页后停止提交后续批次，为桌面端的输入和渲染保留请求容量。

## ECS 装配与执行次序

给带网格的角色根实体添加「角色动画」，选动画图。下例使用生成样例的 UID。`stride` 表示两次常规视觉采样至少相隔几个固定步。`critical` 让关键挂点每步更新。启用 `root_motion` 之前先确定玩法的移动控制器。

```toml
[entities.components]
"falx.character_animator" = { graph = "1b1db482-5dfe-47b9-90c6-142bed72ac33", stride = 1, critical = false, root_motion = false }
```

| 对象 | 组件及约定 |
| --- | --- |
| 角色根 | `CharacterAnimator` 保存配置，与 `falx.animator` 互斥。`RuntimeAnimator` 持有独立 Player、事件和实际位移，运行状态不落盘。 |
| 可换装部件 | 给直属子网格添加 `"falx.skin_part" = { skin = 0, skin_mode = "linear" }`（支持 `"dual_quaternion"` DQS 双四元数蒙皮）。关节按当前显示 LOD 的 Rig 重映射，主骨架和各部件可以有不同的关节排列；可选挂载 `MorphWeights` 驱动表情/变形。 |
| 装备挂点 | 给直接子实体添加 `"falx.socket_binding" = { socket = "Muzzle" }`。Play 时该实体局部变换由挂点接管。装备自身的缩放和美术偏移可放在下一层。 |

世界调度先处理场景和玩法输入，再绑定角色，按 60 Hz 推进状态机、槽、事件和运动。单帧最多补算 8 步，超出部分舍弃。基础姿态支持 Clip、布尔选择、1D 和 2D 混合。槽从下到上叠加，可指定子树遮罩或相对参考姿态的加法。运动由显式曲线或运动骨骼提取。`CharacterController::move_root` 负责裁决实际位移，受阻后不追补。默认控制器自由移动，`MovementBounds` 可限定角色中心范围。需要碰撞扫描或地面信息时在世界中替换 `CharacterPhysics` 的实现，传入的根位姿和查询位置均用根的父空间。

视觉求解按姿态图计算局部姿态。每个片段采样时剥离已提取的运动，IK 节点执行前先计算全局矩阵。`Player.ik` 使用模型空间的 `Aim` 与 `Limb`，手部可用武器握把和肘部极向量。存在接地节点时由图负责脚底约束。其他角色仍可在输出后通过 `FootPlacement` 和控制器 `ground` 查询接地，超过最大距离或查询未命中就放弃该次约束。随后更新挂点、传播层次变换，最后为选中的网格提交关节矩阵。

## 玩法接入

在玩法更新中通过 `ctx.animator(entity)` 取当前实例。依赖尚未到齐时可能返回空值。只在按键触发等边沿启动一次动作，保留返回的令牌供 `jump` 或 `cancel` 使用。

```rust
use falx_runtime::animation::Value;

if let Some(mut actor) = ctx.animator(entity) {
    actor.player.set("speed", Value::Float(speed))?;
    if fire_pressed {
        let token = actor.player.play("Fire")?;
        // 保存在当前实体的玩法状态中。
        self.fire_token = Some(token);
    }
}
```

- 普通移动持续推进。翻滚示例封锁上身槽，0.75 秒后可被打断。跨越事件点会记录 `Point`，进入或退出持续区间会记录 `Begin` 或 `End`。打断会结束已有区间。混合时由主片段派发基础事件。
- 读取 `RuntimeAnimator.events` 获取上次推进批次的事件。用 `event.clip` 和 `event.notify` 访问图源中的通知名及载荷。事件带世界、实体、图版本、固定步、令牌、循环和步内偏移。动作合法性、弹药和伤害由玩法判断。事件挂点在事件偏移处重新采样，结果在根的父空间。多个同刻通知共用一次求解。`ctx.animation_socket` 读取最近已传播的世界空间挂点。
- 定制控制器可以覆盖只读的 `root_at`，按步内位移意图查询碰撞轨迹。缺省在已提交的起止位姿之间插值。`MovementBounds` 按事件时刻的运动量裁剪，可区分同一步内碰墙前后的枪口。仅 `move_root` 可以提交移动，事件查询不得重复更新玩法状态。
- 以程序构建角色时，也能直接使用 `Program::compile` 和 `Player::new`。每步由调用者执行 `advance`，需要显示时再执行 `solve`，调用 `palette` 或 `socket` 读取结果。`sample_clip` 提供无事件的 0 到 1 相位采样。

## 调试与资源生命周期

同一世界的同版图和依赖共享不可变绑定，每个实例单独维护采样数组、时钟、动作和事件。完整新绑定就绪前保留旧实例。切换图版本会重置动作并避免复用之前的令牌。失活、移除或卸载时释放绑定，重入重建。检查 `AnimationDiagnostic` 和实例快照可以定位错绑、缺轨道和控制器问题。

Play 的「动画实例」按实体选择跟踪对象。检查器从运行时批量取回每个固定步的状态、事件、意图与真实位移，并显示已求解关节的模型空间位置。用「暂停回看」逐步检查，切换视角、选骨和对比前一帧。因降频复用姿态时界面标出实际求解步。前端保留最近 180 份记录，运行时只为选中角色短暂录制，连续 24 步未读取就停止。回看期间玩法仍然推进。

通过 `AnimationBudget::configure(Some(25), 6)` 将当前世界的普通视觉求解限制为每显示帧 25 次，隐藏角色至少间隔 6 步。默认配额不限。检查器可临时修改当前 Play 配额，留空恢复不限。关键角色与挂点事件保留当步求解，事件时刻的附加采样单列为 `event_solves`。渲染根据关节影响盒更新动态范围，多视图共享变形结果，成功提交后才推进历史。通过 `PbrRenderer::last_skinning_stats()` 查看调度数、调色板上传量和显存估算。

使用 `node engine/tools/character-animation/crowd.mjs 100` 生成固定机位人群工程，人数可设为 1 至 100。将 Web 导出包在本机启动后，用 `node engine/tools/character-animation/performance.mjs http://127.0.0.1:8810/ 180` 采集 180 帧。替换为实际服务端口。GPU 时间戳不可用时报告空值。浏览器帧间隔包含显示调度，蒙皮计算时间仅覆盖对应的 GPU pass。

Windows 选择 DX12 或 Vulkan，导出时启用 `--profiler`，解压到验证目录。在仓库根目录运行以下命令，将示例路径和人数换成实际值。

```powershell
node engine/tools/character-animation/performance-native.mjs build/verification/animation-p15/run-dx12-100 100 180
```

脚本只启动指定目录的播放器，在本机回环地址分配临时端口，采样结束后关闭本次实例。着色器预热后略过 30 帧，再取指定数量的 CPU 与 GPU 配对帧。每帧的蒙皮 pass 数必须等于预期人数，否则报告采样不完整。仅启用分析器时，每帧可记录 512 个时间戳，最多覆盖 256 个 pass。时间戳不足或缺失时不要把局部计时当成完整的蒙皮耗时。不同平台的时钟精度、显示等待和提交开销不同，跨平台比较应同时记录分辨率、帧间隔、调色板字节数与采样覆盖率。

实现见 [图源类型](../../../engine/runtime/animation/schema.rs)、[编译与 Cook](../../../engine/tools/resource-build/animation_graph.rs)、[角色调度](../../../engine/runtime/animation/character.rs)、[渲染](../../../engine/runtime/render/skinning.rs) 和 [样例图](../../../engine/tools/character-animation/graph.mjs)。
