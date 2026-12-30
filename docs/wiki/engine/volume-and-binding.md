> 摘要：在 FalxEngine 用 Volume 组合项目默认值、昼夜轨道、天气和空间影响，按相机或实体采样，将 LightProfile 绑定到点光源、太阳和环境组件，并排查流送重绑与临时覆盖。
# Volume 与 ECS 参数绑定

## 从一盏路灯开始

目标是让两盏灯沿用各自的基础亮度，入夜后一起变暗。玩家进入室内时，镜头可以继续留在室外。

1. 在 [Volume 面板](../../../engine/editor/ui/src/panels/volume/VolumePanel.tsx)创建 Volume Profile。添加 `Light` 组，类型选 `LightProfile`。勾选 `intensity_scale`，用常量或 TOD 轨道设置倍率。未勾选的字段继承下层，勾选后填入 `0`、`false` 或默认值都是显式覆盖。
2. 放置 Global Volume，指定默认 Profile，在需要时添加雨天变体。局部区域可用 Box 或 Sphere，过渡距离用世界米表示。打开时间轴拖动时刻或调节天气比例。预览和 Play 各有自己的时钟。要改变下次启动值，保存根场景的 `EnvironmentSettings`。
3. 在灯上添加绑定，选择 `Light` 组，将 `intensity_scale` 映射到 `falx.light.intensity`，运算选 Multiply。也可以在 Volume 上拖入两个灯作为目标，统一配置映射。使用绝对亮度时，选 `intensity` 和 Override。同一字段只保留一个明确的写入规则。
4. 给灯选择 Self、World 或 Anchor。选择 Anchor 时从层级拖入玩家或相机。要让所有视口共用同一个太阳，可让太阳按 World 取值，并将 `rotation` 绑定到 `falx.transform.rotation`。在 [Inspector](../../../engine/editor/ui/src/panels/inspector/VolumeBindings.tsx)检查匹配结果，用 [Debugger](../../../engine/editor/ui/src/panels/volume/Debugger.tsx)检查每个天气分支、权重与最终值。

基础强度 60 和 120 乘以 0.5 后分别为 30 和 60。连续帧都从当帧基础组件出发，暂停时不会再乘一次。玩法可通过 `volume_light_scale` 单独调暗一盏灯，释放句柄后，下一次发布沿用当前环境结果。

## 采样点与求值顺序

| 采样方式 | 位置 | 用途 |
| --- | --- | --- |
| World | 无空间点，只使用全局来源 | 世界共享参数、太阳 |
| Self | 相机取 `Camera.pose.eye`，其他实体取世界坐标 | 逐视口后处理、局部灯 |
| Anchor | 直接读取指定对象的位置，忽略该对象的 Listener | 镜头跟随玩家所在区域，保留自己的投影和渲染历史 |

[Listener](../../../engine/runtime/scene/streaming/volume.rs) 的采样点与写入目标相互独立。集中声明默认沿用目标的采样设置。Anchor 暂时不可用时回退至目标自身，目标也缺少位置时只用全局来源。相机与玩家可同时得到不同值。

每个 World 共享 [WorldClock 和 WeatherState](../../../engine/runtime/environment/mod.rs)。各区域独立选择默认 Profile 和天气变体。按以下顺序对一个字段求值。

1. 从消费方的基线出发。后处理沿用 `settings/render.toml` 的 `[post_process]`，普通查询使用定义默认值，绑定由运算决定初值。
2. 过滤活动状态、启用开关和层掩码。先叠加 Global，再叠加局部，同类按优先级从低到高，平级按稳定的来源键排序。局部权重结合 [形状表面距离与衰减曲线](../../../engine/runtime/scene/components/volume.rs)。
3. 各非零天气分支分别求值。每个来源先找该天气启用的字段，缺失时查同一来源的默认 Profile，仍缺失时保留下层结果。以同一个时刻读取常量、TOD 或渐变，应用一次空间权重。
4. 合成天气分支，叠加临时覆盖，再处理视图能力限制。连续值按权重混合，离散值按规则选择。切换天气时从当前权重出发。详见 [求值器](../../../engine/runtime/volume/evaluate.rs) 和 [视图提取](../../../engine/runtime/application/systems.rs)。

例如晴、雨权重为 3∶1，全局雾密度为 0.004、0.012。森林只覆盖雨天至 0.024。走到森林过渡带正中，晴天保持 0.004，雨天变为 0.018，合成密度为 0.0075。洞穴若只配默认密度 0.002，进入全权重区域后两条分支都会得到 0.002。

## Rust 如何执行动态绑定

- 引擎与 Gameplay 可注册原生定义，编辑器还可新增纯数据的 `.volume-type.toml` 定义和 `.volume.toml` 资产。持久化使用类型键、组名、字段键和资产 UID。编辑器中重排字段或改显示名不改变键。
- [FalxComponent 宏](../../../engine/macros/component/lib.rs) 为显式开放的字段生成类型化访问器。加载和版本变化时通过描述表匹配类型、语义、单位与允许的运算，编译为槽位和访问器。增加可写原生字段需要代码注册。[执行程序](../../../engine/runtime/binding/program.rs)在常规帧按组件类型批量运行，无需逐帧解析字符串或反序列化组件。
- [内置 LightProfile](../../../engine/runtime/binding/builtins.rs) 可跨组件写入 `Light`、`Pose` 和 `Environment` 的派生值。相同声明合并，歧义和不兼容字段可在编辑与 Cook 时定位。最后一条有效绑定消失就移除派生结果，保留基础组件。
- [世界调度](../../../engine/runtime/application/world_frame.rs)在流送提交和动画之后、LOD 之前发布 Volume。先按绑定前的姿态求旋转，用四元数插值并转换为固定轴 XYZ 弧度，再传播子树的世界变换，刷新空间来源并求其他字段。渲染与调试读取同一帧的有效值。

## 流送、查询和排错

场景持有绑定声明，Profile 可跨地图复用。Local 地址相对声明所在文件实例解析，InstancePath 保存根场景和放置路径。同一子场景放置两次时各有自己的目标。软引用不固定 Cell。卸载会使旧实体句柄失效，重载后由[绑定图](../../../engine/runtime/binding/graph.rs)重新解析。持久化场景列只携带声明，运行时槽位、实体句柄和派生值都在各 World 重建。

[Cook](../../../engine/tools/resource-build/volume/scene.rs) 校验跨场景引用与写入冲突。全局基线与初始天气参与启动加载。局部 Profile 可随 Cell 预取，激活后才贡献数值。天气切换先准备目标资产。无效的替换版本保留上一份可用结果。遇到字段不生效，依次检查覆盖开关、采样位置与层掩码、目标活动状态、Profile 版本及视图降级记录。

[GameplayContext](../../../engine/runtime/gameplay/volume_api.rs) 提供类型化字段和点查询。持续覆盖用 `volume_acquire` 获取句柄，用 `volume_set` 写入，用 `volume_release` 释放。以下片段在返回 `Result` 的行为回调中读取指定位置的雾密度。

```rust
let fog = ctx.volume_slot::<f32>("post_process", "fog_density")?;
let density = ctx.volume_query(position, 1, fog)?;
```

完整的多视口、灯光调制与天气切换用法见[回归行为](../../../engine/tools/volume-system/probe.rs)。设计约定与边界见[规格](../../scope/2026-12-30-volume-system.md)。
