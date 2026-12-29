# T03 · Pose 直接持久化和读写

[批准规格](../../scope/2026-12-29-ecs-cell-layout.md) · [任务图与执行规则](dag.md) · 无前置任务

## 实施范围

1. 通过现有源文档和层级行为测试固定默认值、旋转顺序与换父表现。补充 pose 序列化往返、变更检测、动画采样和隔离测试。
2. 把 scene/components/core.rs 的 Pose 注册为直接可写的持久组件，移除 scene.rs 的 LocalTransform 包装及安装投影。数学值转换不得引入第二份 World 状态。
3. 逐项更新编辑、玩法、服务测试、已跟踪样例和城市构造代码，搜索残留。保留世界矩阵布局和层级存储供后续独立变更。
4. 将 ECS Monitor 的搜索、弹出窗口、表和组件断言同步到 Pose。匹配具体组件名，防止其他同名后缀通过测试。

## 写入边界

限父会话分配的独立工作树。以下范围只改与本任务直接相关的调用点和测试。需要扩大范围时先反馈文件与原因。

- `engine/runtime/foundation/math.rs`
- `engine/runtime/scene`
- `engine/runtime/fileloader/cooked.rs`
- `engine/runtime/application/application.rs`
- `engine/runtime/gameplay`
- `engine/runtime/render/sync.rs`
- `engine/runtime/tests/city_roam`
- `engine/gameplay`
- `engine/editor/service`
- `engine/editor/viewport.rs`
- `engine/editor/web`
- `engine/tools/cli/project_server/map_cache`
- `engine/tools/gameplay-ui.test.mjs`
- `examples/after-the-rain/gameplay`
- `examples/gameplay-ui-demo/gameplay`

## 验收

- B1 编辑、动画、换父、玩法与程序化创建都读写同一 Pose，保存、撤销、重开和 Play 隔离正确。
- C1 Pose 为 36 B，源键 falx.transform、旋转单位、默认缩放和真实变换保持一致。

## 验证

按顺序运行下列命令。新增的测试入口在本任务中创建，核对实际运行的测试数及跳过项。

```powershell
cargo test --release --locked -p falx-runtime --lib pose
cargo test --release --locked -p falx-editor --lib
cargo check --workspace --all-targets --release --locked
node --check engine/tools/gameplay-ui.test.mjs
```

## 交付

交付唯一姿态类型及读写示例，报告受影响的脚本和生成器。私有玩法交由 T14 在隔离副本中核对。

回报本地提交、改动文件、实际命令与结果、未通过或未验证项。保留任务图和 wiki 给父会话维护。
