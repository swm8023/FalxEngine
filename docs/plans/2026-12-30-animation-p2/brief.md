# P2 角色动画开发计划

依据 [预研第 20 课](../../design/character-animation-guide.html#c20)、[上轮验收](../2026-12-30-animation-pose-graph/acceptance.md) 与用户指示「规划一下P2的任务，进入P2吧」。当前实施 P2.0。后续两个阶段以实际素材、接触误差和性能数据决定优先级。

## P2.0　运动连续性和接触

| 任务 | 实施与验收 |
| --- | --- |
| 01 质量测量 | 记录关节角变化、支撑脚水平滑移、手部目标误差和根运动差值。用同一输入和固定步对照开启与关闭。 |
| 02 惯性过渡 | 在状态、动作切换时利用最近两次姿态的速度衰减偏差。验证打断、重复求解、单次事件及收敛。 |
| 03 脚锁 | 使用父空间的支撑点，离地、无命中、越界或瞬移要放开。 |
| 04 骨盆适配 | 综合两脚目标，限制骨盆修正，避免踩空或过伸。 |
| 05 步幅和 06 朝向 | 沿行进方向修正步长，用骨盆偏航和上身反向补偿适配斜向移动。参数可预览，零偏移下保留原始结果。 |
| 07 目标根运动 | 对有限动作的指定时间区间适配平面距离与朝向。碰撞仍由控制器决定，事件时刻匹配同一轨迹，无追补。 |
| 08 编辑和运行 | 姿态图可插入、编辑和旁路；真实预览按固定步重建历史。根运动作为玩法请求独立于可被预算跳过的视觉节点。保留老图与旧包。 |
| 09 联合验收 | 双角色可复现工程、Starfall 本地接入、WebGPU 和 Windows 制作与 Play、四端资源校验。Android 不安装。 |

## P2.1　资产复用和制作

1. 建立同动作两种比例骨架的对照工程。定义 IK Rig 链、参考姿态校正和映射编辑，先做离线重定向。验收四肢端点、根位移、左右链映射和导出回读。
2. 在现有双骨能力上补多段 FABRIK、Aim Offset、分骨过渡曲线。用枪托、手柄和视线目标测误差，验证不可达和退化链。
3. 建立子图输入输出和版本依赖，再放开多状态机。测试循环引用、独立时钟、热更和事件归属。
4. 收集实际素材的尺寸和误差。按压缩前后姿态、接触点和解码成本决定压缩策略，保留原始片段。

## P2.2　性能和规模

并行采集真实任务长跑、角色换装重入、不同距离与 1/10/50/100 人曲线。记录阶段 P50/P95/P99、驻留内存和调色板上传量。先做自适应配额与骨骼 LOD，再按瓶颈选择群体姿态共享、SIMD 或并行任务调度。强制保留关键角色、玩法通知和事件挂点精度。Android 实机由设备验收另行安排。运动匹配的起停、急转、支撑脚素材可提前盘点，检索与特征库留在 P3。

## 实施分工与接口

P2.0 的功能清单与下列按文件分配的工作票分开编号。沿用各子会话原编号。main 14edf53，同一工作树。父负责共享 schema、执行器与 ECS、步幅朝向、质量统计、程序集成与验证、文档。子只写各票 ownedFiles，零 Git 写，不运行 Cargo，不派生，不外传。仅允许在 build/verification/animation-p2/ 下临时验证，按票隔离。父独占 Cargo，全部 --release --locked，复用根 target。保留 AGENTS.md，Starfall 只在本机，禁止安装 APK。

父在 animation/schema.rs 添加公开 LegChain {thigh:String,shin:String,ankle:String,pole:[f32;3],sole_height:f32}，序列化为同名 snake_case，pole 是模型空间极点坐标。PoseNodeKind 新增如下三类，所有字段显式提供，Option 缺省 None。
- Inertial {input:String, duration:f32}。秒数 [0.01,1]。
- Gait {input:String,pelvis:String,spine:String,legs:Vec<LegChain>,stride:f32,yaw:f32,stride_parameter:Option<String>,yaw_parameter:Option<String>}。stride 比例 [0.25,2]，yaw 弧度 [-π,π]。局部 +Z 前向，Y 向上。
- Ground {input:String,pelvis:String,legs:Vec<LegChain>,plant:f32,release:f32,max_distance:f32,max_pelvis:f32}。plant、release 表示脚掌模型高度接触阈值，0<=plant<release<=max_distance，max_pelvis 在 [0,max_distance]。
每类最多一次，脚链 1~2 条，命名非空、不得重复，单链骨骼有序，sole_height 非负。父在 TS core/animationGraph.ts 导出 LegChain 同名字段，向量用 Vec3。PoseNode 的 kind 为 inertial/gait/ground；字段同 Rust，两个 parameter?:string|null。父处理参数重命名和 TS 快照。父实现 Player::requires_history(&self)->bool、solve_on(&mut self, model:glam::Mat4, ground:&dyn Fn(glam::Vec3)->Option<GroundHit>)->Result<()> 和 reset_pose_history(&mut self)。solve() 默认无地面，ECS 用 controller ground，预览可传 y=0 地面。附加片段、事件探针、重复求解不能改玩法或积累多次历史。

快照新增 quality?: {joint_delta_deg:number, hand_error:number, slip:number, pelvis:number, locked:number, inertia:number, stride:number, yaw:number} | null。slip 是在支撑脚持续锁定期间相邻求解位置的最大水平位移，hand_error 是动态 limb 最大末端与目标距离，inertia 为残留强度 0..1。计量单位为模型或场景长度，yaw 为弧度。
