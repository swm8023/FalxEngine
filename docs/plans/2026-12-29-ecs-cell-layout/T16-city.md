# T16 · 百万城市真实文件与性能对照

[批准规格](../../scope/2026-12-29-ecs-cell-layout.md) · [任务图与执行规则](dag.md) · [T15](T15-projects.md)

## 实施范围

1. 候选实测前确认真实地图版本和路线一致。父会话在独立基线工作树运行 183aaf8 同口径测试，两个版本各用本树构建和地图。手工合成路径不替代真实文件。
2. 按可复跑顺序交替执行各版本。先生成文件再跑首次路线，随后全量校验。区分 OS 页缓存和应用冷启动。正常 ECS 路线关闭绘制，堆分配、系统插桩和 Vulkan 像素回归分进程单测。
3. 统计 Cook、原始及压缩字节、首轮就绪、读取、解压、解码、重映射、列写入、层级、提交、卸载。分别列驻点与移动时的内联、堆、峰值与帧分布。附实际挂载行数、车辆更新、资源集合、慢帧、轮次和波动，注明未能对齐的计时。

## 写入边界

限父会话分配的独立工作树。以下范围只改与本任务直接相关的调用点和测试。需要扩大范围时先反馈文件与原因。

- `engine/runtime/tests/city_roam.rs`
- `engine/runtime/tests/city_roam`
- `engine/tools/resource-build/tests/city_cook.rs`
- `engine/tools/shader-build/tests/city_gpu.rs`
- `engine/tools/cell-layout-benchmark.ps1`

## 验收

- H3 2,048 m 城区、64 个 Level、4,096 个街区、1,048,576 个静态实例、524,288 个随 Cell 活动的动态实例、四档 LOD、两层 HLOD。真实文件逐帧检查覆盖、切档、活动和释放。
- H4 主线 183aaf8 与候选多轮交替，分开普通计时、堆、插桩和 GPU。报告各阶段成本、内存、帧中位数、P95、P99、最大值与退化。

## 验证

按顺序运行下列命令。新增的测试入口在本任务中创建，核对实际运行的测试数及跳过项。

```powershell
cargo test --release --locked -p falx-build --test city_cook -- --ignored --exact city_cook --nocapture --test-threads=1
cargo test --release --locked -p falx-runtime --test city_roam -- --ignored --exact city_hlod_files --nocapture --test-threads=1
cargo test --release --locked -p falx-build --test city_cook -- --ignored --exact city_verify --nocapture --test-threads=1
cargo test --release --locked -p falx-runtime --test city_roam -- --ignored --exact city_hlod_heap --nocapture --test-threads=1
cargo test --release --locked -p falx-shader-build --features city-gpu --test city_gpu -- --ignored --exact city_hlod_files_gpu --nocapture --test-threads=1
```

## 交付

交付可复核的原始计数摘要、版本、命令和对照结果。父会话在更新性能 wiki 前复核，测试产生的地图与日志遵循验证目录规则。

回报本地提交、改动文件、实际命令与结果、未通过或未验证项。保留任务图和 wiki 给父会话维护。
