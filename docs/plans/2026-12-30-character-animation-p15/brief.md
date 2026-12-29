# 角色动画 P1 收尾与 P1.5 制作

源于 2026-12-30 用户指令，按本次对话中确认的开发顺序同步实施。原始范围见[预研第 20 课](../../design/character-animation-guide.html#c20)和[已验收基线](../2026-12-30-character-animation-p1/acceptance.md)。同一工作树 main，基线 6d613d9。现有 AGENTS.md 和所有任务外修改原样保留。子会话仅写各自 ownedFiles，无 Git 写入、不再分发，wiki_target none。父会话统一编译测试、Wiki、Git。所有 Cargo 操作仅限父使用 --release --locked 且共用根 target，临时验证限 build/verification/animation-p15/。仅检查与修改本票，优先添加行为回归，有接口疑问及时反馈。不要向外部服务发摘要。

## 计划与验收

第一波 9 个互斥写入范围同时推进，见 [任务图](dag.md)。公共接口以下文为准，父同步更新 Rust schema.rs 与 TypeScript core/animationGraph.ts、主工作台和通用数据。各票不依赖另一票的运行产物。第二波父整合多片段制作与可移植蒙太奇文件、IK、GraphCanvas、运行时姿态历史逐帧回看、事件时刻挂点与实际位移、预算接入，检查全部行为。第三步跑双端创作与 Play、真实负载、流送与四端资源验证，Android 保留构建签名、暂不安装。P2 与 P3 不在此轮。

## 共享格式

以下字段全部 serde(default) 兼容旧 JSON。TS 新字段均可选，读取 ?? []。父处理共享类型和重命名。Rust 手写结构字面量需要追加相应字段。由所有者负责各自范围。

- GraphSource 新增 groups: Vec<StateGroup>，poses: Vec<State>，layout: std::collections::BTreeMap<String,[f32;2]>，ik: Vec<IkConstraint>。StateGroup {name:String, initial:String, members:Vec<String>}。组名与状态名同一命名空间，直接成员可为状态或组，唯一父级。initial 指直接成员。全图入口或转移端可引用组。转移 from 也可为 * 代表全局，优先叶节点、内组到外组、全局，各层原顺序。Transition 新增 interrupt: bool，true 允许在已有过渡期间抢占。
- SourcePose 新增 Reference {name:String}，JSON {kind:"reference",name} 指向 poses 里的具名复用姿态，支持引用链，拒绝环。状态类型 State 不变。Machine 快照新增 graph.path?:string[] 和 graph.triangles?:number[][][]。TS 导出 State, StateGroup, Pose, GraphSource。
- Action 新增 segments: Vec<ActionSegment>，追加到首个 action.clip 之后。ActionSegment {name:String,clip:String,blend:f32,cancel:Vec<[f32;2]>}，blend 和 cancel 有默认值。段名可 jump，追加段各播一次，段内取消窗按片段相对秒，转场使用新段 blend 秒。单片段原语义不变。运行时快照 actions.active[] 新增 segment?:string、segment_index?:number、segment_time?:number。TS 导出 ActionSegment。GraphRequest 预览可选 section?:string。
- IkConstraint 为带 kind 标签的 enum，Rust Aim {name:String,bone:String,axis:[f32;3],direction:[f32;3],weight:f32} 和 Limb {name:String,root:String,mid:String,tip:String,target:[f32;3],pole:[f32;3],normal:Option<[f32;3]>,weight:f32}。TS 类型同名，kind 为 aim 或 limb，normal 为 Vec3|null。模型空间。父提供 Snapshot.joints?: {name:string,parent:number|null,position:Vec3}[]，按 rig.nodes 排列。T02 提供 bind_ik，父放到绑定与实例中，T07 预览自然生效。
- T04 提供 Timeline::motion_spans(&self)->&[Travel] 并确保 Timeline: Clone。父处理 Player 根轨迹积分、事件时刻采样与 ECS 接线。T05 的测试可访问父开放的 crate::animation::tests::{source,assets,GRAPH,MESH}。T06 导出 GraphCanvas 命名组件，T02 导出 IKEditor。父负责 AnimationWorkbench.tsx、Diagnostics.tsx、LayerEditor.tsx、Timeline.tsx 和原 animation.css，新组件样式自行导入。

## 证据

基线问题是 Starfall 十方向 (0.28,0.92) 右后跑 39.6%，以及 Pioneer 动画图长时间逐帧预览出现 waiting for clip。检查左右镜像、真实插值、热换与旧消息、受阻不补冲、步内事件、武器与地面目标、历史、预算、高分位 CPU/GPU 时间及内存。记录环境与实测范围，不能把构建等同实机。
