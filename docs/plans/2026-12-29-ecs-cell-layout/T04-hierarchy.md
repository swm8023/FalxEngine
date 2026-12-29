# T04 · 层级实测与单份关系

[批准规格](../../scope/2026-12-29-ecs-cell-layout.md) · [任务图与执行规则](dag.md) · [T02](T02-ecs-batch.md)、[T03](T03-pose.md)

## 实施范围

1. 新增 hierarchy_layout 独立测试。在同一批浅宽树和深树上比较按需 Children、首子下一兄弟、连续子区间，覆盖同级调整、动态换父和整批卸载。正式计时安排在独占窗口。
2. 先验证结果，再依据多轮内存和耗时选择。收益落在噪声内或关键操作明显退化时保留现有子列表。其他候选限于基准代码。
3. 把正式关系操作和删除语义收归一套接口，根无父引用，叶子不分配列表。保留编辑持久 ID、原始顺序与未保存状态，拒绝成环和错误级联。

## 写入边界

限父会话分配的独立工作树。以下范围只改与本任务直接相关的调用点和测试。需要扩大范围时先反馈文件与原因。

- `engine/runtime/scene/hierarchy.rs`
- `engine/runtime/scene/scene.rs`
- `engine/runtime/scene/components/components.rs`
- `engine/runtime/scene/components/persistence.rs`
- `engine/runtime/scene/components/streaming.rs`
- `engine/runtime/scene/streaming/level.rs`
- `engine/runtime/scene/streaming/detached.rs`
- `engine/runtime/scene/streaming/edit_residency.rs`
- `engine/runtime/ecs/hierarchy.rs`
- `engine/runtime/ecs/relationship`
- `engine/runtime/tests/hierarchy_layout.rs`
- `engine/runtime/gameplay`
- `engine/runtime/ui`
- `engine/editor/service`
- `engine/editor/ui/src/core/worldHierarchy.test.mjs`

## 验收

- D1 三种候选在相同树和操作序列下返回相同顺序与关系。记录容量、堆、结构改动、遍历和尾延迟，说明取舍。
- D2 Play 与 Release 没有重复源 Hierarchy。换父、跨 Cell 游离、重挂、回滚、UI 子树和父级销毁无悬挂或误删。

## 验证

按顺序运行下列命令。新增的测试入口在本任务中创建，核对实际运行的测试数及跳过项。

```powershell
cargo test --release --locked -p falx-runtime --test hierarchy_layout -- --include-ignored --nocapture --test-threads=1
cargo test --release --locked -p falx-runtime --lib hierarchy
node --test engine/editor/ui/src/core/worldHierarchy.test.mjs
```

## 交付

交付选型数据、父引用和有序子树接口、可失败的换父边界。T07 处理矩阵数值，T08 和 T12 沿用同一顺序。

回报本地提交、改动文件、实际命令与结果、未通过或未验证项。保留任务图和 wiki 给父会话维护。
