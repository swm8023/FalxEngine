> 摘要：将 Blender 中的静态环境烘焙成可视差修正的局部全景，为金属、清漆和光滑墙面提供随位置与粗糙度变化的镜面反射。

# 局部镜面反射探针

## 常见布置

在房间内部、开放的门口和室外分别放一只探针。每只探针都有拍摄位置和一个世界坐标轴对齐的盒子。让盒子贴近实际墙面，把门口盒子的宽度限制在两侧门框之间，向室内和室外各延伸少许。拍摄点必须在盒内，尽量靠近最需要清晰倒影的物体。

每个像素先用表面位置到盒壁的距离计算内侧渐隐，再用拍摄点距离和作者权重选出影响最大的两个盒子。反射射线与盒壁的交点决定采样方向。盒外没有局部反射，边缘逐渐回到原有单探针或全局环境。为便于控制过渡，重点区域宜只让两个盒子重叠。三个以上强度相近的盒子相交时，排序变化可能导致过渡不连续。

| 反射来源 | 生效方式 |
| --- | --- |
| 屏幕空间反射、平面反射 | 命中部分继续使用原有结果，完全命中时跳过局部图集 |
| 局部反射 | 在影响区内替换未命中部分的环境镜面项，作用于基础材质、清漆和布料，支持带 Lightmap 的物体 |
| 原有单探针或全局 IBL | 在局部盒外、未覆盖的边界和无伴生文件时沿用原有路径 |
| 漫反射 | 由 Lightmap、[辐照度网格](irradiance-volumes.md)或全局环境提供 |

局部探针记录静态拍摄点的可见表面。它能修正长方体房间的主要视差，无法重建复杂内凹遮挡或动态物体的实时倒影。单态捕获会一直保留拍摄时的亮度。需要开关一组灯时，可与辐照度网格一起烘焙两个状态，再由玩法同步改变反射亮度。

### 屏幕空间反射的边缘过渡

[独立 SSR 通道](../../../engine/assets/shaders/system/post_ssr.wesl)在当前深度图中追踪反射射线。粗搜索跨过视口时保留最后一段画内射线，跳过接收像素自身，细化后再核对命中厚度。着色器按命中处的运动向量读取[上一帧颜色](architecture.md#时域抗锯齿与高光拖影)，拒绝无效的历史深度。平面捕获未完全覆盖的区域可以使用降噪后的结果。

当前命中点与历史采样点都要在画内，越靠近任一帧的画面边缘，SSR 的权重越低。向画外移动时，渐隐还参考粗搜索终点的边距。逼近裁剪点时减小这项修正，避免把视口边界当作射线越过表面的距离。可运行[边缘权重测试](../../../engine/tools/ssr.test.mjs)和[追踪、降噪像素测试](../../../engine/tools/ssr-webgpu.test.mjs)对照。

切镜后没有有效历史、深度不匹配或射线出画时，环境反射和光源高光仍然生效。若必须看见画外移动物体在平整表面的倒影，可用[平面捕获](architecture.md#平面反射的取景与裁剪)。

## 烘焙

从仓库根目录调用 [Blender 工具](../../../engine/tools/bake_reflections.py)，替换示例中的场景、路径和物体名称。当前场景应处于物体模式。下例使用两个探针和 CPU。

```powershell
blender -b --factory-startup --disable-autoexec scene.blend --python-exit-code 1 --python engine/tools/bake_reflections.py -- examples/my-scene/assets/env/street.hdr.reflections.bin --probe 3 0 1.3 2 -2 -.4 7 3 3.5 .3 1 1 --probe 1.9 0 1.2 1 -.8 -.4 3 .8 2.4 .3 1 1 --width 512 --size 256 --samples 64 --device CPU --exclude Door --exclude Headlight
```

每个 `--probe` 后跟 12 个值。依次为拍摄点 XYZ、盒子最小 XYZ、最大 XYZ、内侧渐隐距离、线性增益和影响权重。位置使用 Blender 原始世界坐标，工具按 `(x, z, -y)` 转成 Falx 坐标。线性增益控制亮度，局部全景已包含 Blender World 强度，运行时仅乘本探针增益。

**影响权重**同时决定局部反射贡献上限和相邻探针的相对优先级。取 0 可停用探针，0.5 最多覆盖一半的原有环境，1 允许完全替换，大于 1 仅提高相对优先级。各轴使用独立的平滑渐隐，再将三轴的结果相乘。两只各为 0.5 的探针在重叠区仍最多覆盖一半的原有环境。室外湿地或开门的室内适合从 0.4 到 0.6 开始调节，保留一部分天空倒影。远处的渐隐带投影到屏幕上会变窄，宜把盒壁移到视线以外或增大渐隐距离。

- `--width` 是等距柱状全景宽度，高度为一半。宽度可选 32 到 1024 的二次幂。`--size` 是八面体图集首层边长，可选 16 到 512 的二次幂，不能超过全景宽度。低粗糙度材料优先提高这两个值。
- 默认将全部灯光物体作为混合灯，关闭相机对灯光本体的直接可见性，保留周围表面的照明。可重复传入 `--mixed-light` 指定混合灯，也可用 `--all-static` 保留所有静态灯。重复 `--exclude` 排除门、车辆、动态灯和对应发光物体。单独保留窗框、灯罩和笼体，避免把实时灯硬光斑再烘一遍。
- 可重复传入 `--switch-light 名称` 选择一组可见且未排除的混合灯。工具先拍全部探针，再关闭这组灯，用相同的相机和盒子重拍一轮。[双态照明的玩法接口](irradiance-volumes.md)会在线性空间混合两个状态，0 对应开灯，1 对应关灯。实时灯和发光网格需由玩法同步调节。
- 采集不会改写源 Blend。更改静态材质、灯位或几何后需要重新采集。重新扫描工程会将两个可选伴生文件的内容变化纳入同一 HDR 资源的缓存键。[随 HDR 移动的探针文件](irradiance-volumes.md#数据与运行时)仅有 `.irradiance.bin` 和 `.reflections.bin`，样例的 `.bin.json` 烘焙记录仍留在原处。目标路径已存在伴生文件时，编辑器拒绝重命名并提示冲突。

## 数据与运行时

| 原始文件偏移 | 小端内容 |
| --- | --- |
| 0 | 8 字节 ASCII，单态为 `FLXRCP01`，双态为 `FLXRCP02` |
| 8 | 三个 u32，依次为探针数 1 到 8、图集首层边长、全景宽度 |
| 20 | 每探针 48 字节，三个 vec4，依次为拍摄点与增益、盒子最小值与内侧渐隐距离、盒子最大值与影响权重 |
| `20 + 48 × 探针数` | 按描述顺序存放线性 RGB16F 全景，首行朝 +Y，中心朝 +X，右侧四分之三位置朝 +Z |

[Cook](../../../engine/tools/resource-build/ibl.rs)复用全局环境的 GGX 预过滤核。每个方向按粗糙度采样，最低一层保留 4×4 像素。每级八面体贴图在四周附加一圈镜像边界像素，双线性插值可连续越过折叠接缝。Cook 后的单态 `FLXRFL01` 和双态 `FLXRFL02` 均包含四个 u32 组成的头部、所有探针描述和按探针排列的 RGBA16F 贴图。头部为数量、首层边长、每探针占用的 16 字节块数、最大层号。两种双态格式均只写一份描述，先写完 A 的全部探针，再写 B 的全部探针。两次预过滤各自独立。加载时会校验维度、边界、长度和数值范围。

[GPU 资源上传](../../../engine/runtime/render/resource/resource.rs)将去掉魔数的图集放到辐照度网格之后。只有镜面数据时，在首部保留一个全零向量。[着色器](../../../engine/assets/shaders/include/reflection_probes.wesl)通过 `probe_min.w` 获取图集起始的 vec4 索引，并复用 `@group(0) @binding(22)`。无图集时该索引为零，跳过选择与采样。每个镜面波瓣最多取两个探针，每探针每状态最多采相邻两层，每层四个像素。仅在双态进度介于两个端点之间时采样两份数据。Forward、Deferred、平面捕获共享光照函数，不需要新增纹理或采样器绑定。

## 验证

```powershell
cargo test --release --locked -p falx-runtime -p falx-build --lib local_reflection
cargo test --release --locked -p falx-cli --bin falx-cli local_reflection
cargo test --release --locked -p falx-shader-build --lib builtin_shaders_compile_v2_surface_and_system_across_backends
node --test engine/tools/reflection-probes.test.mjs engine/tools/irradiance.test.mjs
blender -b --factory-startup --disable-autoexec --python-exit-code 1 --python engine/tools/test_bake_reflections.py -- build/verification/probes
```

完成 Web 编辑器构建后可运行 `node --test --test-name-pattern "WebGPU lit" engine/tools/post-processing.test.mjs`。测试将全局贴图设为 4、局部图集设为 1，检查各材质波瓣的高光是否准确降至四分之一，并核验盒外、单探针、平面反射命中和 Lightmap 路径。
