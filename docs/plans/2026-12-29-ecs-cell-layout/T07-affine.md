# T07 · 紧凑变换、世界球与法线

[批准规格](../../scope/2026-12-29-ecs-cell-layout.md) · [任务图与执行规则](dag.md) · [T04](T04-hierarchy.md)

## 实施范围

1. 新增 affine 差分测试，以完整矩阵和参考几何点为判据。覆盖不能用 Pose 表达的换父，失败时关系和值必须保持原样。
2. 采用 12 个 float 的完整仿射组合，避免对齐膨胀与舍弃剪切。按 T04 的关系接口只传播脏根和必要子树，分别维护 AABB 与 LOD 世界球。
3. 渲染提取按绘制对象缓存逆转置，覆盖镜像、预览、阴影、反射和奇异输入。核对增量更新计数及同机位输出。与 T08 并行时 partition/map_tests.rs 只在此票改矩阵读法。

## 写入边界

限父会话分配的独立工作树。以下范围只改与本任务直接相关的调用点和测试。需要扩大范围时先反馈文件与原因。

- `engine/runtime/foundation/math.rs`
- `engine/runtime/scene/components/components.rs` 仅允许更新 `pose_source_roundtrip_preserves_defaults_and_fixed_axis_radians` 测试中读取紧凑世界矩阵的方式，保留原参考矩阵和精度断言。
- `engine/runtime/scene/hierarchy.rs`
- `engine/runtime/scene/scene.rs`
- `engine/runtime/scene/streaming`
- `engine/runtime/scene/mesh_descriptors.rs`
- `engine/runtime/render`
- `engine/runtime/tests/city_roam`
- `engine/editor/service/editor_changes.rs`
- `engine/editor/viewport.rs`
- `engine/editor/web`
- `engine/tools/resource-build/partition/map_tests.rs`
- `engine/tools/shader-build/assets.rs`
- `engine/tools/shader-build/tests/dual_state_lightmap.rs`

## 验收

- C1 Pose、WorldTransform、WorldBounds 的内联大小分别为 36、48、16 B，ECS 不再保存逐实体法线矩阵。
- C2 非原点、镜像、非均匀缩放、剪切、放置偏移和固定球都满足几何覆盖与选档约定。
- C3 仅平移不重算法线，首次绘制和线性变化正确更新，奇异矩阵有稳定回退。

## 验证

按顺序运行下列命令。新增的测试入口在本任务中创建，核对实际运行的测试数及跳过项。

```powershell
cargo test --release --locked -p falx-runtime --lib affine
cargo test --release --locked -p falx-runtime --lib lod_cut
cargo test --release --locked -p falx-shader-build --features city-gpu --test dual_state_lightmap -- --ignored --nocapture --test-threads=1
```

## 交付

给出布局断言、脏传播和法线重算次数、几何误差与视觉证据，列清 Shader 输入如何保持。

回报本地提交、改动文件、实际命令与结果、未通过或未验证项。保留任务图和 wiki 给父会话维护。
