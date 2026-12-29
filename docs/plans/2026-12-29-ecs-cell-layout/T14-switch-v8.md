# T14 · 统一启用 v8 并移除旧路径

[批准规格](../../scope/2026-12-29-ecs-cell-layout.md) · [任务图与执行规则](dag.md) · [T12](T12-cell-commit.md)、[T13](T13-delivery.md)

## 实施范围

1. 将 T12 的真实安装事务与 T13 的发布交付合到同一生产版本切换。统一入口、树、数据文件、对象散列、平台缓存、编辑投影与动态替换。
2. 删除已替代的索引与投影。逐处核查 LocalIndices、DecodedCell.instances、PreparedRecord、LocalTransform、MeshExtras 及写死旧版本的断言。源文档、迁移器和拒绝旧版本的测试保留各自职责。
3. 从真实源文件完成打开、编辑、游离、保存、重开、Play、停止和发布读取。运行 T05、T11、T12 的用例并确认走正式路径。核对旧缓存无源错误、版本替换故障和预算事件。
4. 核对 CLI 发布与包分析中直接消费旧解码结果的调用点，保持模型、依赖和启动流量统计可验证。核查编辑器资产操作中的分区、预览和 Play 辅助入口，移除已被正式路径取代的旧投影。源场景的编辑、保存和撤销继续可用。

## 写入边界

限父会话分配的独立工作树。以下范围只改与本任务直接相关的调用点和测试。需要扩大范围时先反馈文件与原因。

- `engine/runtime/fileloader`
- `engine/runtime/scene`
- `engine/runtime/application`
- `engine/runtime/gameplay/session.rs`
- `engine/runtime/tests`
- `engine/tools/resource-build`
- `engine/tools/cli/project_server`
- `engine/tools/cli/project_server.rs`
- `engine/tools/cli/release.rs`
- `engine/tools/cli/analyze.rs`
- `engine/tools/map-examples.test.mjs`
- `engine/editor/asset_ops.rs`
- `engine/editor/service`
- `engine/editor/project`
- `engine/editor/web`
- `engine/launchers`

## 验收

- A1、G1 正常发布与 Play 读写路径均为 v8。全实体模型索引、逐行通用重建和 v7 双读分支已删除。
- H2 入口、层级、Cell、工程服务、编辑器、Play、发布包和城市夹具一致识别 v8。旧数据重建或给出明确错误。
- G3、G4 失败替换仍可重试，单个超预算 Cell 完整提交。

## 验证

按顺序运行下列命令。新增的测试入口在本任务中创建，核对实际运行的测试数及跳过项。

```powershell
cargo test --workspace --release --locked
cargo check --workspace --all-targets --release --locked
node --test engine/tools/map-examples.test.mjs
```

## 交付

交付唯一生产 v8 路径和可复现的版本证据，保留 v7 仅作旧数据拒绝与独立性能对照。

回报本地提交、改动文件、实际命令与结果、未通过或未验证项。保留任务图和 wiki 给父会话维护。
