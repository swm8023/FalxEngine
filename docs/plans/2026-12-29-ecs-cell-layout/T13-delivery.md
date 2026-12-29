# T13 · 缓存、独立 Play 与发布交付

[批准规格](../../scope/2026-12-29-ecs-cell-layout.md) · [任务图与执行规则](dag.md) · [T11](T11-component-columns.md)

## 实施范围

1. 用 T08 和 T11 的产物接口核对工程服务 map_cache.rs、保存事务和发布索引。将有效的列版本及影响产物的规则纳入缓存失效条件。
2. 为冷建、热命中、模型或组件变化、Cell 0、无源旧缓存、损坏数据及失败重试建立交付测试。验证 Edit 保留 EditorOnly，Play 和 Release 剔除其子树且不留无效引用。
3. 核对 map_session.rs 中独立 Play 快照、切图、迟到回执和保存替换，不把客户端流送判断挪入服务端。以 v8 夹具验证缓存和发布路径，不提前修改公共生产版本号。

## 写入边界

限父会话分配的独立工作树。以下范围只改与本任务直接相关的调用点和测试。需要扩大范围时先反馈文件与原因。

- `engine/tools/cli/project_server`
- `engine/tools/cli/project_server.rs`
- `engine/tools/resource-build/cook.rs`
- `engine/tools/resource-build/pak.rs`
- `engine/tools/resource-build/store.rs`
- `engine/tools/resource-build/tests/map_delivery.rs`
- `engine/editor/service/map_session.rs`
- `engine/editor/service/streaming_commands.rs`
- `engine/editor/project`
- `engine/runtime/fileloader/release.rs`
- `engine/runtime/fileloader/streamer.rs`
- `engine/tools/web-compression.test.mjs`
- `engine/tools/cli.test.mjs`

## 验收

- H2 服务区分平台、用途、版本和组件依赖。冷建、热复用、局部失效、旧版本拒绝及无源错误均可复现。
- B1 Edit 保存期间新增的修改不丢失，未保存快照在 Play 和切图中可用，停止后编辑数据不变。
- H2 外部 no-store、预压缩、散列校验、失败重试及按需获取 Level 行为保留。

## 验证

按顺序运行下列命令。新增的测试入口在本任务中创建，核对实际运行的测试数及跳过项。

```powershell
cargo test --release --locked -p falx-cli --bin falx-cli map_cache
cargo test --release --locked -p falx-build --test map_delivery
cargo test --release --locked -p falx-editor --lib
node --test engine/tools/web-compression.test.mjs
```

## 交付

交付缓存键、服务及分发测试和可供 T14 复验的请求记录。World 挂载事务由并行的 T12 实现。

回报本地提交、改动文件、实际命令与结果、未通过或未验证项。保留任务图和 wiki 给父会话维护。
