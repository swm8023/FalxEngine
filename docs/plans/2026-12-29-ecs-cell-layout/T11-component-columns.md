# T11 · 实际组件列与共享资源表

[批准规格](../../scope/2026-12-29-ecs-cell-layout.md) · [任务图与执行规则](dag.md) · [T09](T09-attachments.md)

## 实施范围

1. 列出当前场景可持久化组件与运行时列的对应关系。给名称、Pose、灯光、动画、相机、环境、Level、UI 和玩法等接上通用数值、字符串、引用或必要的特例编解码。
2. 模型、覆盖、规则、组与附件在所属模块声明共享表、真实引用和安装参数。保留模型默认、实例例外、状态初值与热更新区分，兼容 T05 的通用组件测试。
3. 执行规格中的 256 行用例，打印各批组件、列字节、表条数、重映射次数及缺列负例。再测多档、两次放置与资源释放。将业务模块适配器置于各自组件目录，留给 T12 接入挂载点。

### 同步主线后的第 2 轮

保留首轮提交和验收。主线 `6d613d9` 新增三个持久化组件，当前源注册表已有 32 个组件。父会话在工作区实测 `every_persistent_component_has_a_versioned_scene_column` 报 `unknown component falx.character_animator`。

先用上述用例核实缺口，再让 CharacterAnimator、SkinPart、SocketBinding 走真实的 v8 注册、Cook、校验、挂载和卸载。按类型选择数值、字符串、资源引用列。动画图保留 AnimationGraph 资源类型和依赖，检查非法引用、stride 等无效配置不能产生半挂载。不得遗漏字段或为旧格式增加分支。补测 Edit、Play 和 Release 中角色、子部件、挂点的值、父子关系及资源标识，并确保未使用动画的批次没有额外列。使用原三组验证命令和 `cargo test --release --locked -p falx-build --test animation`。编辑器接口、预览和最终浏览器验收分别交 T14、T15。

## 写入边界

限父会话分配的独立工作树。以下范围只改与本任务直接相关的调用点和测试。需要扩大范围时先反馈文件与原因。

- `engine/runtime/scene/components`
- `engine/runtime/fileloader/ecs_asset.rs`
- `engine/runtime/fileloader/cooked.rs`
- `engine/runtime/fileloader/world_format`
- `engine/runtime/fileloader/world_format.rs`
- `engine/runtime/scene/mesh_descriptors.rs`
- `engine/tools/resource-build/cook/map.rs`
- `engine/runtime/animation/character.rs`
- `engine/tools/resource-build/tests/animation.rs`
- `engine/tools/resource-build/partition`
- `engine/tools/resource-build/tests/cell_cook.rs`
- `engine/runtime/tests/cell_columns.rs`
- `engine/runtime/tests/cell_batches.rs`

## 验收

- A1 192 个单档灯杆、48 个光源、16 个逻辑实体生成三批。灯杆共用一份模型，无多余 LOD 和附件列。
- A2 逻辑组件从注册到最终安装均不依赖 Cell 核心专用分支。A3 跨批引用及显式覆盖正确。
- G1 业务列均有明确安装和所有权策略，模型、规则和材质按共享表解析。E2 单档跳过选档，继承者与显式覆盖可区分。

## 验证

按顺序运行下列命令。新增的测试入口在本任务中创建，核对实际运行的测试数及跳过项。

```powershell
cargo test --release --locked -p falx-runtime --test cell_batches
cargo test --release --locked -p falx-runtime --test cell_columns
cargo test --release --locked -p falx-build --test cell_cook
```

## 交付

交付生产列清单、模型和规则表到 World 的重映射接口、可被事务调用的持有及释放入口，供 T12、T13 使用。

回报本地提交、改动文件、实际命令与结果、未通过或未验证项。保留任务图和 wiki 给父会话维护。
