# T12 · 整 Cell 提交、卸载与失败回滚

[批准规格](../../scope/2026-12-29-ecs-cell-layout.md) · [任务图与执行规则](dag.md) · [T10](T10-activity.md)、[T11](T11-component-columns.md)

## 实施范围

1. 用测试把 v8 数据送到 cell_install.rs 和 cell_box.rs。IO 只准备数据，提交前核验世界、版本、路径和请求。先预留全文件实体，后填列、重映射父子和脚本引用，最后发布活动、成员、组与资源。
2. 在 T02 批量接口和 T11 共享表每个所有权转移点做失败注入，测试目录替换、卸载、跨 Cell 游离、旧版本保留和重试。精确记录实体、共享表、租约、回执和请求队列差异。
3. 对照独立 World 与应用调度。用游戏查询检查同帧多个文件、单个超预算文件及失败时只能看见完整内容。通过测试入口贯通真实事务，生产版本在 T14 切换。
4. 复核预加载距离内的驻留子 Cell 在目录替换后是否仍按新文件的激活距离流送，覆盖首次消费、靠近及显式固定。Play 挂载根文件后，首次调度前即可从 ECS 正确报告已启用的脚本，禁用或无脚本的场景不误报。失败替换保留旧会话状态。

## 写入边界

限父会话分配的独立工作树。以下范围只改与本任务直接相关的调用点和测试。需要扩大范围时先反馈文件与原因。

- `engine/runtime/scene/scene.rs`
- `engine/runtime/scene/assets.rs`
- `engine/runtime/scene/streaming`
- `engine/runtime/application`
- `engine/runtime/gameplay/session.rs`
- `engine/runtime/fileloader/mount.rs`
- `engine/runtime/fileloader/cooked.rs`
- `engine/runtime/tests/cell_commit.rs`
- `engine/runtime/tests/cell_batches.rs`

## 验收

- G1 正常挂载使用类型化批次，固定列成段安装，常规路径不生成逐行 Record、Value 或 PreparedRecord。
- G3 取消、乱序、重复、错误版本和提交中途失败均不污染旧版本，引用和进度可恢复，允许重试。
- G4 预算按完整 Cell 执行，单个超预算文件有慢帧记录。A3、D2 跨批、双放置及游离子树保持唯一。

## 验证

按顺序运行下列命令。新增的测试入口在本任务中创建，核对实际运行的测试数及跳过项。

```powershell
cargo test --release --locked -p falx-runtime --test cell_commit
cargo test --release --locked -p falx-runtime --test cell_batches
cargo test --release --locked -p falx-runtime --lib streaming
```

## 交付

交付 v8 挂载及卸载事务、故障注入证据和预算计数。保持 T13 的服务端发布边界独立。

回报本地提交、改动文件、实际命令与结果、未通过或未验证项。保留任务图和 wiki 给父会话维护。
