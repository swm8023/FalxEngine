# 角色动画 P1 实施基线

2026-12-30。执行用户明确指定的父会话 01a2c216-b3f2-7f90-8736-1590c897b741 第 1 轮第 16 节 P1（仓库对照 [第 20 课](../../design/character-animation-guide.html#c20)）。全自研 Rust 编译器和运行时。保留内联 ECS、Rig、GPU 蒙皮、节点 Animator、旧资产和玩法入口。Starfall Front 在原本机忽略目录演练，公共验收独立生成可分发内容。P2、P3 不在本轮。

## 分工及约束

共享主工作树 E:/_Code/FalxEngine-KS，main 起点 f488abd。任务包统一是 implement approved-task，git_state prepared 受限，wiki_target none。每票仅写票内 ownedFiles，不处理已有 AGENTS.md，不 Git 写、不派生、不建独立 target。家长独占模块入口、整合、所有 Cargo 编译与测试、最终验证及 Git，子会话先写回归并在独占文件做局部验证（Rust 用 rustfmt --edition 2024 --config skip_children=true --check 逐文件，前端可 npm run editor:typecheck），回报未执行的编译。无需等待其他子会话写文件，按本契约并行实现。临时文件限 build/verification/animation-p1/<票号>/，不要泄露或提交本地素材。

## 设计与执行次序

1. A1 在 glTF 导入把索引与稳定路径同时保留，独立 Clip 保留插值，重导入拒绝歧义。图源为 UTF-8 *.animgraph.json，见 engine/runtime/animation/schema.rs。A4 在 Cook 编译引用、类型、状态、混合和槽位，A5 编译动作及时间轨，图依赖经 CookedAsset 进入包。Web 与桌面读取同一版本。参考 [Three.js 动作](https://threejs.org/docs/pages/AnimationAction.html)、[轨道绑定](https://threejs.org/docs/pages/PropertyBinding.html)、[片段裁剪](https://threejs.org/docs/pages/AnimationUtils.html)，不链接外部运行库。
2. A2 拓扑、参考姿态与关节映射只在绑定时生成。A3 每个角色一个 ECS 主实例，按需装配 Mesh 与挂点，资源晚到保持旧完整绑定。A4 移动状态机输出基础姿态，A5 Slot 自底向上做普通或加法覆盖。A6 世界固定步推进时间、事件和运动意图，控制器唯一写根，实际位移不追债。A8 FK 后瞄准、手脚和地面目标，再生成挂点和各 Skin 调色板。A9 可降频视觉求解，模拟事件照常走，成功提交推进历史。
3. A7 两端共用 Rust GraphSource/Program/Player 和 React 工作台，编辑或拖动不发玩法事件。A10 用自动化验收、引擎样例和本机 Starfall 检查。分别记录有效验证和外部限制。旧 ozz/ACL、专用物理引擎、特效编辑和 DCC 关键帧创作不引入。

## 共同接口（由家长维护 schema.rs、mod.rs、Player 及整合）

所有类型位于 falx_runtime::animation，各子模块通过父 mod.rs 的 pub use 导出，内部用 super::schema::* 等。错误用 crate::foundation::Result。时间单位秒，+Y 向上，右手弧度，Socket 和 IK 在角色模型空间。schema.rs 是公共源类型。图 uid 非空，skeleton 为含 Rig 的 Mesh 几何子资产 UID，入库图必须指定，Gameplay 内存图可直接给 Rig。参数 JSON 如 {"name":"speed","default":{"float":0}}。clips 中 start/end 是绝对源秒，所有标记、区间、曲线、事件和动作段时间相对 start。骨名可为唯一节点名或从根到目标的 / 分隔路径（无前置斜杠），含歧义拒绝。轨道 target_node 用相同语义，node_index 是提示，不能盲信。零长或未知片段应拒绝。

### T01 与父级资源管线

家长新增 ResourceKind::AnimationGraph = 13，CookedAsset::AnimationGraph(Program)，父维护 .fcook 头、图版本序列化、AssetStore、Streamer 与 runtime 下所有匹配。T01 写 falx-build 注册导入与 Cook，解析 GraphSource 调 Program::compile(source)，图依赖来自 Program.source.skeleton 和各 clip.asset。不要改 runtime 源。T07 负责 editor 以及 cli 下流程。T06 负责 TS 类型表和所有 UI。

### T02 pose.rs

公开 Skeleton::new(rig: &Rig) -> Result<Self>，字段 pub rig: Rig, pub rest: Vec<Local>。fn resolve(&self, bone: &str) -> Result<usize>；fn bind(&self, clip: &AnimationClipAsset) -> Result<Vec<usize>> 返回每轨目标索引；fn mask(&self, mask: &Mask) -> Result<Vec<f32>>；fn sample(&self, clip: &AnimationClipAsset, targets: &[usize], time: f32, out: &mut [Local]) -> Result<()>（先复位 rest）；fn fk(&self, local: &[Local], global: &mut [Mat4]) -> Result<()>；fn remap(&self, mesh: &Rig, skin: usize) -> Result<Vec<usize>>（逐 joint 在主骨架上的下标）。公开自由函数 blend(base: &mut [Local], layer: &[Local], rest: &[Local], weight: f32, mask: Option<&[f32]>, additive: bool)。公开 IkTargets: Clone+Debug+Default，pub aim: Vec<Aim>, pub limbs: Vec<Limb>。Aim { bone: usize, axis: Vec3, direction: Vec3, weight: f32 }，Limb { root: usize, mid: usize, tip: usize, target: Vec3, pole: Vec3, normal: Option<Vec3>, weight: f32 }。Skeleton::solve_ik(&self, local: &mut [Local], global: &mut [Mat4], ik: &IkTargets) -> Result<()>。

### T03 graph.rs 与 T04 timeline.rs

T03 定义 Program: Clone + Debug + PartialEq + Serialize + Deserialize，含 pub source: GraphSource 与编译后的索引执行计划。Program::compile(source: GraphSource) -> Result<Self> 内调 super::timeline::compile_actions(&source)? 存 pub actions: super::timeline::ActionPlan。Machine::new(program: &Program) -> Self，fn set(&mut self, program: &Program, name: &str, value: Value) -> Result<()>，fn step(&mut self, program: &Program, dt: f32, samples: &mut Vec<Sample>) -> Result<Option<Travel>>（追加基础贡献，返回唯一事件主片段的推进区间及循环信息，零 dt 不发事件），fn snapshot(&self, program: &Program) -> serde_json::Value（含 state、parameters、过渡进度、同步主片段等）。
T04 定义 ActionPlan: Clone + Debug + PartialEq + Serialize + Deserialize，pub fn compile_actions(source: &GraphSource) -> Result<ActionPlan>，pub struct Travel { pub clip: usize, pub from: f64, pub to: f64, pub entered: bool }（时间是相对 clip.start 的未取模秒，倒放 to < from，非循环先 clamp）。Timeline::new(program: &Program) -> Self，fn play(&mut self, program: &Program, name: &str) -> Result<u64>，fn cancel(&mut self, program: &Program, token: u64) -> bool，fn jump(&mut self, program: &Program, token: u64, section: &str) -> Result<()>，fn step(&mut self, program: &Program, dt: f32, base: Option<Travel>, samples: &mut Vec<Sample>, events: &mut Vec<Event>) -> Result<Option<Travel>>（追加槽样本与本次事件，返回动作优先于基础的运动轨道区间），fn snapshot(&self, program: &Program) -> serde_json::Value。父每步清空 samples 和 events。T04 自行约定 ActionPlan 内部结构。T03、T04 不直接实现根位移积分，家长消费 Travel。

### 家长 Player、角色与挂点组件、固定步、资源与验收

Player::new(program: Arc<Program>, rig: &Rig, clips: Vec<Arc<AnimationClipAsset>>) -> Result<Self>（clips 按 source.clips 顺序，可重复同 Arc），Player::from_store(program: Arc<Program>, store: &crate::scene::AssetStore) -> Result<Self>。方法 &mut self 的 set(name: &str, value: Value) -> Result<()>、play(name: &str) -> Result<u64>、cancel(token: u64) -> bool、jump(token: u64, section: &str) -> Result<()>、advance(dt: f32) -> Result<Motion>（只推进逻辑，更新 pub events: Vec<Event>），solve() -> Result<()>（读 pub ik: IkTargets 求姿态），sample_clip(name: &str, phase: f32) -> Result<()>（0..1 无事件，直接求姿态），公开只读方法 socket(name: &str) -> Option<Mat4>、palette(skin: usize) -> Result<Vec<Mat4>>、skeleton() -> &Skeleton、globals() -> &[Mat4]、snapshot() -> serde_json::Value（含 graph、actions、samples、events、motion、sockets）。pub fn motion_delta(clip: &Clip, from: f64, to: f64) -> Motion 对显式 motion 曲线积分。ECS 持久化主组件 CharacterAnimator，key falx.character_animator，graph 字段为 AssetUid；RuntimeAnimator 公开 player: Player；pub fn inspect_world(ecs: &mut crate::ecs::EcsWorld) -> serde_json::Value 返回数组 [{entity, name, snapshot}]。Parent 负责 T03/T04 的组合与资源验证、实际固定步控制器及回写、ECS、场景接线、发包检查、最终 Wiki。

### T06 UI 与 T07 双端 Rust 命令

共用 editor_animation_graph() -> i32 无参数 JSON input/output 命令，仿 editor_rig_sample，Windows 也要注册。请求 {op:"validate",source:GraphSource} 返回 {ok:true}，{op:"preview",source:GraphSource,time:number,parameters:Record<string,Value>,action?:string} 在模型预览世界用独立 Player 计算并呈现，返回 Player.snapshot()，时间相对预览开始。{op:"inspect"} 返回 inspect_world 数组。{op:"read",uid:string} 返回 GraphSource。{op:"write",source:GraphSource} 返回 {path:string,content:string}，校验并生成保存内容，新建 source.uid 由 UI 用 crypto.randomUUID()，新路径 assets/animations/<uid>.animgraph.json，已有路径按 uid 查。T06 通过项目服务现有持久化接口提交 path/content 并触发刷新，T07 保证新扩展名写入、读取、热更新、双端可用。T06 在 preview 前自行 loadPreviewAsset 载入 skeleton 和 clip 依赖并 openRig；T07 使用已载入的资产。错误走现有 engine.call 错误协议。
