# T10 · 统一流送活动判断

[批准规格](../../scope/2026-12-29-ecs-cell-layout.md) · [任务图与执行规则](dag.md) · [T09](T09-attachments.md)

## 实施范围

1. 用 streaming_activity 覆盖多个阻止条件和逐个解除。对照独立 World 和 application/world_frame.rs，确认各自挂载、活动更新和首次查询的次序。
2. 把 demand.rs 中按实体与按 Query 分别求值的路径汇合为 StreamingActivitySystem 的增量结果。保留放置、流送源、层和分组选择需要的原始输入。
3. 更新受活动条件影响的 LOD、需求、绑定、游戏、动画、光照和渲染消费者。记录静止、单层切换与新挂载的访问量及结构变化，禁止无条件地每帧扫描全部实体。

## 写入边界

限父会话分配的独立工作树。以下范围只改与本任务直接相关的调用点和测试。需要扩大范围时先反馈文件与原因。

- `engine/runtime/application`
- `engine/runtime/scene/streaming`
- `engine/runtime/scene/animation.rs`
- `engine/runtime/scene/scene.rs`
- `engine/runtime/render/sync.rs`
- `engine/runtime/render/baked_light_occlusion.rs`
- `engine/runtime/gameplay`
- `engine/runtime/tests/streaming_activity.rs`

## 验收

- F1 Level、源域、数据层按任意次序阻止和解除时，消费者读到相同结果。新挂载行在本帧首次消费前更新。
- F1 隐藏、Hard 持有、Soft 延迟、手动加载、固定和取消固定互相独立。无条件实体默认活动，停用不残留请求或输出。

## 验证

按顺序运行下列命令。新增的测试入口在本任务中创建，核对实际运行的测试数及跳过项。

```powershell
cargo test --release --locked -p falx-runtime --test streaming_activity
cargo test --release --locked -p falx-runtime --lib streaming
```

## 交付

交付活动查询入口、调度点、变更来源和撤销旧输出的规则。T12 在整个 Cell 完成后接入。

回报本地提交、改动文件、实际命令与结果、未通过或未验证项。保留任务图和 wiki 给父会话维护。
