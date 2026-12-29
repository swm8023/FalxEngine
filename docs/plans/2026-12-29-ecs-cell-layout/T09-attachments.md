# T09 · 拆分光照贴图与平面反射

[批准规格](../../scope/2026-12-29-ecs-cell-layout.md) · [任务图与执行规则](dag.md) · [T06](T06-migrate-sources.md)、[T07](T07-affine.md)、[T08](T08-cook.md)

## 实施范围

1. 以 T06 的四种样本和 T07 的世界变换验证新键 falx.lightmap 与 falx.planar_reflection。移除 MeshExtras 和渲染器嵌入字段，保留独立光照图的数据、局部反射平面与组件通知。
2. 贯通注册、检查器、保存、依赖、独立资源持有、提取和预览。仅有附件且无模型不产生绘制。比较四种组合和移动后的同机位画面。
3. 用 T06 工具更新实际含旧字段的已跟踪样例及测试，逐项核对 UID、槽与覆盖、光照和反射。运行 lod_cut 的 compact_tests 与 rule_tests，记录慢加载和失败时继续显示旧档的证据。
4. 核对检查器“添加组件”的实际入口。光照图需要有效纹理和四元素 UV 变换，反射平面需要有效的四元素局部平面方程。验证默认值、资源目录未打开时的按需查询和缺少纹理时的提示。

## 写入边界

限父会话分配的独立工作树。以下范围只改与本任务直接相关的调用点和测试。需要扩大范围时先反馈文件与原因。

- `engine/runtime/scene`
- `engine/runtime/application/application.rs`
- `engine/runtime/fileloader/cooked.rs`
- `engine/runtime/fileloader/streamer.rs`
- `engine/runtime/render`
- `engine/runtime/tests/city_roam`
- `engine/editor/service`
- `engine/editor/project`
- `engine/editor/web`
- `engine/editor/ui/src/panels/inspector`
- `engine/editor/ui/src/panels/ComponentInspector.tsx` 仅限两种独立附件的添加、默认值及显示。
- `engine/editor/ui/src/core`
- `engine/launchers/editor-win/commands.rs`
- `engine/tools/cli`
- `engine/tools/resource-build/registry.rs`
- `engine/tools/resource-build/cook.rs`
- `engine/tools/resource-build/pak.rs`
- `engine/tools/resource-build/partition/partition.rs`
- `engine/tools/shader-build/tests/dual_state_lightmap.rs`
- `engine/tools/optics.test.mjs`
- `engine/tools/post-processing.test.mjs`
- `examples/small-scene/assets/scenes`
- `examples/pbr/assets/scenes`
- `examples/gameplay-ui-demo/assets/scenes`
- `examples/shader-material-v2-demo/assets/scenes`
- `examples/world-streaming-demo/assets/scenes`

## 验收

- E1 分别增删、保存、撤销、重开和热替换两种组件。移动回退、双状态光照和反射正确，空附件不分配。
- C3 在平面反射和光照贴图同时启用的场景，复核纯平移与线性变化的法线重算次数和视觉结果。
- E2 MeshRenderer 仍为 16 B，普通多档模型的选档参数、状态和球共 44 B。稳定槽、显式覆盖、规则继承、换档重试及 HLOD 连续性通过。
- H1 使用 T06 迁移已跟踪场景，重跑无新增差异，旧内嵌字段退出正常读写。

## 验证

按顺序运行下列命令。新增的测试入口在本任务中创建，核对实际运行的测试数及跳过项。

```powershell
cargo test --release --locked -p falx-runtime --lib
cargo test --release --locked -p falx-editor --lib
npm run editor:typecheck
cargo test --release --locked -p falx-shader-build --features city-gpu --test dual_state_lightmap -- --ignored --nocapture --test-threads=1
```

## 交付

交付新源结构和运行时组件约定。T10 依此确定活动消费者，T11 依此决定真实列和依赖，T14 复验八个工程。

回报本地提交、改动文件、实际命令与结果、未通过或未验证项。保留任务图和 wiki 给父会话维护。
