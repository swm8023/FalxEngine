# T05 · 非渲染组件端到端验证

[批准规格](../../scope/2026-12-29-ecs-cell-layout.md) · [任务图与执行规则](dag.md) · [T01](T01-column-format.md)、[T02](T02-ecs-batch.md)、[T03](T03-pose.md)

## 实施范围

1. 用 T01 和 T02 的接口贯通第一个用例。通过现有组件注册、编辑序列化和列编码入口创建带 Pose、数值组件和名称的批次，核对源修改可读回。
2. 将解码结果与当前 World 的安装布局分开，版本和类型只解析到所需粒度。对定长列直接批量安装，拥有内存的列明确移交和回滚。
3. 加入多批引用、两次放置、不同 World 注册顺序和失败析构测试。列准备阶段不访问 World，安装时不逐行还原 Record 或 JSON。

## 写入边界

限父会话分配的独立工作树。以下范围只改与本任务直接相关的调用点和测试。需要扩大范围时先反馈文件与原因。

- `engine/runtime/fileloader/ecs_asset.rs`
- `engine/runtime/fileloader/world_format/columns`
- `engine/runtime/fileloader/world_format/columns.rs`
- `engine/runtime/fileloader/world_format.rs`
- `engine/runtime/fileloader/world_format/column_install.rs`
- `engine/runtime/scene/components/core.rs`
- `engine/macros/component/lib.rs`
- `engine/runtime/tests/cell_columns.rs`
- `engine/tools/resource-build/tests/ecs_document.rs`

## 验收

- A2 在所属测试模块中声明并注册非渲染数值组件，完成编辑、编码、解码、挂载、查询和卸载，核心不添加业务分支。
- G2 从列适配器调用批量接口时，核对必需组件、Hook、变更标志和拥有值的析构次数。
- G1 定长列、变长列、引用列和标记混用。记录批量写入次数、逐项例外、组合准备次数与安装后的结构迁移。

## 验证

按顺序运行下列命令。新增的测试入口在本任务中创建，核对实际运行的测试数及跳过项。

```powershell
cargo test --release --locked -p falx-runtime --test cell_columns
cargo test --release --locked -p falx-build --test ecs_document
cargo test --release --locked -p falx-runtime --lib column_batch
```

## 交付

交付端到端可运行的小样、模块注册示例、预留及安装计数。T11 将接入实际业务类型。

回报本地提交、改动文件、实际命令与结果、未通过或未验证项。保留任务图和 wiki 给父会话维护。
