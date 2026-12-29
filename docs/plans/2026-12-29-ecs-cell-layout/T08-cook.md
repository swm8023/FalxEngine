# T08 · 按最终组合 Cook 与重映射

[批准规格](../../scope/2026-12-29-ecs-cell-layout.md) · [任务图与执行规则](dag.md) · [T04](T04-hierarchy.md)、[T05](T05-typed-columns.md)

## 实施范围

1. 在 partition.rs 的 build_map_incremental 及 cook/map.rs 的模型解析边界接入可测试的 v8 产物生成。入口、层级和 Cell 分别校验，保留常驻 Cell 0、分区、HLOD 和外部放置。
2. 先根据用途处理 EditorOnly 子树和残留引用，再按组件声明的最终布局分组。建立确定的行号映射，编排依赖及模块共享块，保持持久 ID、原同级顺序和显式默认值。
3. 用 T05 的注册样本和实际场景子集逐列验证字节、哈希、重排和版本失效。测试缺失列定义时阻止错误产物。将新增测试放在 column_tests.rs 或 tests/cell_cook.rs。
4. 分区和层级索引都要沿完整父子仿射链求界。用父级缩放 (10, 1, 1)、子级平移 (3, 0, 0) 并绕 Z 旋转 90° 的局部包围盒 `[-1, 1]³` 复现。角点的世界 X 最大值应为 40。再覆盖多轴嵌套、负缩放和剪切。核对显式分区边界处的根姿态，不能把叠加欧拉角或丢失剪切的结果默认为正确的局部 Pose。保持与 T07 的运行时改动隔离。

## 写入边界

限父会话分配的独立工作树。以下范围只改与本任务直接相关的调用点和测试。需要扩大范围时先反馈文件与原因。

- `engine/tools/resource-build/partition/partition.rs`
- `engine/tools/resource-build/partition/bucketing.rs`
- `engine/tools/resource-build/partition/collect.rs`
- `engine/tools/resource-build/partition/column_tests.rs`
- `engine/tools/resource-build/cook/map.rs`
- `engine/tools/resource-build/registry.rs`
- `engine/tools/resource-build/tests/cell_cook.rs`
- `engine/runtime/fileloader/world_format/columns`
- `engine/runtime/fileloader/world_format/columns.rs`
- `engine/runtime/fileloader/world_format/cell_codec.rs`

## 验收

- A1 根据最终列集合成批，混合空节点、数值、灯光和模型时无关批次不付出模型索引开销。
- A3 列重排、跨批父子、嵌套 Level 和多次放置均能按文件局部身份恢复原顺序与引用。
- C2 用完整父子仿射矩阵变换局部 AABB 八角点，确认层级索引和分区边界都能覆盖它们。
- H2 影响格式的组件、平台、用途和依赖变化能够失效，未变 Cell 字节可以复用。

## 验证

按顺序运行下列命令。新增的测试入口在本任务中创建，核对实际运行的测试数及跳过项。

```powershell
cargo test --release --locked -p falx-build --test cell_cook
cargo test --release --locked -p falx-build --lib partition
```

## 交付

交付给 T11 的模块列输出接口和给 T13 的入口、目录、版本计算接口。生产默认版本留到 T14 同步切换。

回报本地提交、改动文件、实际命令与结果、未通过或未验证项。保留任务图和 wiki 给父会话维护。
