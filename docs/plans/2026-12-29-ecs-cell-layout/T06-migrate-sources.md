# T06 · 一次性迁移与生成器

[批准规格](../../scope/2026-12-29-ecs-cell-layout.md) · [任务图与执行规则](dag.md) · [T03](T03-pose.md)

## 实施范围

1. 先以隔离小样固定旧值与预期的新字段。对照 core.rs、cooked.rs 和真实生成代码，和 T09 共用规格中的两个键及同一份测试样本。
2. 为一次性工具提供检查和写入两种操作，先预检，报告项目、文件和实体冲突。旧字段只允许迁移入口读取。测试保持 UID、显式默认、注释所指配置、数值和无关字段。
3. 核对 ecs_scene、学院办公室和雨后生成器，修改仍写旧字段的出口及测试。使用隔离目录验证两次迁移、两次生成和冲突保护。此票仅交付工具与小样。

## 写入边界

限父会话分配的独立工作树。以下范围只改与本任务直接相关的调用点和测试。需要扩大范围时先反馈文件与原因。

- `engine/tools/ecs_scene.py`
- `engine/tools/test_ecs_scene.py`
- `engine/tools/migrate_cell_components.py`
- `engine/tools/test_migrate_cell_components.py`
- `engine/tools/after_rain`
- `engine/tools/ue_office_binding.py`
- `engine/tools/ue_office_mesh.py`
- `engine/tools/ue_office_cinematic.py`
- `engine/tools/ue_office_mobile.py`
- `engine/tools/test_ue_office_cinematic.py`
- `engine/tools/test_ue_office_mobile.py`

## 验收

- H1 对无附件、仅光照、仅反射和两者均有的旧文档，迁移后仅出现实际所需的组件。重复迁移无变化，冲突不覆盖源文件。
- E1 生成器重跑保持源 ID、逻辑模型、槽、光照和局部反射平面。输出与 T03 的 falx.transform 约定一致。

## 验证

按顺序运行下列命令。新增的测试入口在本任务中创建，核对实际运行的测试数及跳过项。

```powershell
python -B engine/tools/test_migrate_cell_components.py
python -B engine/tools/test_ecs_scene.py
python -B engine/tools/test_ue_office_mobile.py
python -B engine/tools/after_rain/lightmap_test.py
```

## 交付

提供可复跑的命令、字段映射、逐文件差异和冲突示例。已跟踪工程由 T09 更新，八工程完整验证交 T14。

回报本地提交、改动文件、实际命令与结果、未通过或未验证项。保留任务图和 wiki 给父会话维护。
