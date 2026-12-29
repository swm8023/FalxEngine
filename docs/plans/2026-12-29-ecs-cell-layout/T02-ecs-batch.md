# T02 · ECS 批量创建与生命周期

[批准规格](../../scope/2026-12-29-ecs-cell-layout.md) · [任务图与执行规则](dag.md) · 无前置任务

## 实施范围

1. 以普通 spawn 和 spawn_batch 建对照，新增 column_batch 测试。同一批混合定长、标记、拥有内存和有 Hook 的组件，记录初始化及销毁次数。
2. 先用 world/spawn_batch.rs、bundle/spawner.rs、storage/table/column.rs 核对位置、容量、变化 tick 和关系副作用。按实际组合缓存布局，显式区分预留、成段写入与逐项初始化。
3. 在每个可失败阶段注入中断。未初始化的列不得被观察或析构，已转移的值恰好释放一次。隔离并说明涉及裸指针的内存、别名和生命周期前提。

## 写入边界

限父会话分配的独立工作树。以下范围只改与本任务直接相关的调用点和测试。需要扩大范围时先反馈文件与原因。

- `engine/runtime/ecs/world`
- `engine/runtime/ecs/bundle`
- `engine/runtime/ecs/storage`
- `engine/runtime/ecs/archetype.rs`
- `engine/runtime/ecs/entity`
- `engine/runtime/ecs/component`
- `engine/runtime/ecs/ecs.rs`

## 验收

- G2 与标准创建对照，必需组件、稀疏存储、关系、Hook、观察者、变更检测和析构行为一致。
- G1 普通定长列成段初始化。实体位置和所有权可核验，失败时无双重析构或泄漏。

## 验证

按顺序运行下列命令。新增的测试入口在本任务中创建，核对实际运行的测试数及跳过项。

```powershell
cargo test --release --locked -p falx-runtime --lib column_batch
cargo test --release --locked -p falx-runtime --lib ecs::
```

## 交付

交付只依赖 ECS 的批量接口、支持矩阵、回滚责任与计数。T05 负责适配已解码列，T12 负责整文件事务。

回报本地提交、改动文件、实际命令与结果、未通过或未验证项。保留任务图和 wiki 给父会话维护。
