# T01 · Cell v8 列目录与注册

[批准规格](../../scope/2026-12-29-ecs-cell-layout.md) · [任务图与执行规则](dag.md) · 无前置任务

## 实施范围

1. 先固定 v7 入口行为。为新列目录添加混合批次、乱序列、空列、重复键、截断、计数溢出和互相覆盖的字节区间测试，测试名包含 cell_columns。
2. 沿用 ecs_asset 的 Descriptor 和 Registry，明确稳定类型键、版本、编码、字节序与对齐。共享数据块按组件注册，校验失败携带文件、批次和列上下文。
3. 提供独立可测的 v8 编解码入口。文件只存可移植字段和局部标识，剔除运行时句柄与内存填充。保留现有生产版本选择，统一切换由 T14 负责。

## 写入边界

限父会话分配的独立工作树。以下范围只改与本任务直接相关的调用点和测试。需要扩大范围时先反馈文件与原因。

- `engine/runtime/fileloader/world_format.rs`
- `engine/runtime/fileloader/world_format/cell_codec.rs`
- `engine/runtime/fileloader/world_format/columns`
- `engine/runtime/fileloader/world_format/columns.rs`
- `engine/runtime/fileloader/ecs_asset.rs`
- `engine/macros/component/lib.rs`

## 验收

- A1 数值、标记、变长和局部引用列可独立往返。没有模型的批次不预留模型字段。
- G3 头部、计数、偏移、列版本、必需类型和表索引损坏时，解码给出可定位错误且不访问 World。

## 验证

按顺序运行下列命令。新增的测试入口在本任务中创建，核对实际运行的测试数及跳过项。

```powershell
cargo test --release --locked -p falx-runtime --lib cell_columns
cargo test --release --locked -p falx-runtime --lib world_format
```

## 交付

向 T05 和 T08 交付列目录、注册和错误接口，附一个可复用的纯数字批次与字节统计。这里不依赖模型组件或 ECS 内部表。

回报本地提交、改动文件、实际命令与结果、未通过或未验证项。保留任务图和 wiki 给父会话维护。
