# P1.5 续作 · 统一姿态图

用户在查看上一轮的状态图和未覆盖的统一姿态连接后指示继续实施。以原预研第 5、16 课、[前轮](../2026-12-30-character-animation-p15/acceptance.md)与当前工作树为基线。图中连接决定状态机、额外片段、带遮罩的动作槽、姿态混合与 IK 的求解顺序，并在预览、Play 和 Cook 保持一致。动作逻辑、根运动和通知由现有状态机及时间线独立推进。额外片段仅按主片段相位采样，不再触发逻辑。保留旧资产与旧包。

## 分工

同一 main 工作树 163a31d。父负责共享类型、执行器、缓存、快照、编辑器挂接、演练工程、文档和全部编译验收。子会话继承已准备的 Git 上下文，只写各自 ownedFiles，禁止 Git 写入、再派发与外传摘要。wiki_target none。子不运行 Cargo，不改公共类型或其他人文件。所有 Cargo 仅由父通过 --release --locked 和根 target 执行。临时验证限定 build/verification/animation-pose-graph/。AGENTS.md 原有改动保留。不安装 Android。

## 类型契约

父定义 GraphSource.pose_graph 为 Rust Option<PoseGraph>，TS pose_graph?: PoseGraph | null。Rust PoseGraph {nodes:Vec<PoseNode>}。PoseNode {id:String, position:[f32;2], #[serde(flatten)] kind:PoseNodeKind}。PoseNodeKind 是带 kind 标签的 snake_case 内部标签枚举。Machine，Rest，Clip {clip:String}，Slot {input:String, slot:String}，Blend {a:String,b:String,alpha:f32,parameter:Option<String>,mask:Option<String>,additive:bool}，Ik {input:String}，Output {input:String}。parameter/mask 缺省 None，additive 缺省 false，alpha 缺省 0.5。id 是稳定字符串，input、a、b 为来源节点 id。输出节点唯一，禁止孤岛。引用名与既有动画图同一命名域。alpha 和浮点参数最终钳制到 0..1。编译计划细节见 T03.md。

TS 在 core/animationGraph.ts 导出 PoseGraph = {nodes: PoseNode[]}，PoseNode = {id:string; position:Pair} & ( {kind:"machine"} | {kind:"rest"} | {kind:"clip";clip:string} | {kind:"slot";input:string;slot:string} | {kind:"blend";a:string;b:string;alpha:number;parameter?:string|null;mask?:string|null;additive?:boolean} | {kind:"ik";input:string} | {kind:"output";input:string} )。Snapshot.pose_graph?: { nodes: {id:string;weight:number;active:boolean}[]; buffers:number } | null。weight 为实际局部混合权重或槽权重，active 为对最终姿态有贡献。提示可读取 frame.graph.state, frame.actions.active 和 frame.ik。旧图默认机器 → 按 slots 源顺序遍历 → IK → 输出。T06 在 core/poseGraph.ts 实现导出 defaultPoseGraph(source:GraphSource):PoseGraph；未编辑时仅显示默认结构。
