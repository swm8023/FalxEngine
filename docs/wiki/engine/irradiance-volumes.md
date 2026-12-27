> 摘要：用 Blender Cycles 为 Falx 的环境资产烘焙带方向和遮挡信息的辐照度网格，给移动物体和未烘焙表面提供空间变化的漫反射光照。

# 混合光照与辐照度探针

## 选择每种光照的来源

一个环境资产可以携带一个世界坐标轴对齐的规则网格。示例中 `assets/env/street.hdr` 对应的网格文件是 `assets/env/street.hdr.irradiance.bin`。场景仍通过 `falx.environment.ibl` 引用同一个 UID。两个场景若共享天空但建筑布局不同，应各自使用携带对应网格的环境资产。

| 受光位置 | 漫反射环境光来源 | 实时光照 |
| --- | --- | --- |
| 有有效 Lightmap 的表面 | 继续用 Lightmap | 保留高光，灯光的 `baked_diffuse` 控制剩余实时漫反射直射 |
| 无 Lightmap 且位于网格内 | 用网格中的天光和反弹光取代原先的全局漫反射 IBL 与 ambient | 保留直射、阴影和高光 |
| 网格边界或探针受阻 | 按置信度过渡到原先的 IBL 和 ambient | 同上 |
| 无网格、增益为零或网格外 | 保留原有 IBL 和 ambient | 同上 |

探针保存线性 RGB 的 `E/π`，常量白色天空对应 1。烘焙时把 Blender World 的强度和方向对齐到引擎中期望的场景照度。运行时只对探针乘烘焙参数 `gain`，不会再乘全局 `ibl_intensity`。反射预过滤贴图和实时反射继续独立工作。更改静态几何、天空或灯位后需要重新烘焙，移动物体从网格采样，无法实时改写网格中的反弹光。

## 在 Blender 烘焙

从仓库根目录运行 [bake_irradiance.py](../../../engine/tools/bake_irradiance.py)。当前场景应处于物体模式，几何体、材质、World 和灯光应能在 Cycles 中正确渲染。命令中的工程路径和物体名称应替换为实际内容。

```powershell
blender -b --disable-autoexec scene.blend --python-exit-code 1 --python engine/tools/bake_irradiance.py -- examples/my-scene/assets/env/street.hdr.irradiance.bin --min -4 -6 -1 --max 4 12 5 --spacing 0.6 --samples 128 --device CPU --exclude Door --exclude Headlight
```

- 边界和间距采用 Blender 原始坐标单位。按 `(x, z, -y)` 转成 Falx 坐标，忽略 `scale_length`。实际网格会缩小间距以包含两端。建议在使用范围外留出至少一个网格间距，墙体和门口附近适当加密。
- 默认将全部灯光物体视作混合灯。先采集全部间接光，再隐藏混合灯采集直射，保留天空与纯静态光源的直接照明。重复 `--mixed-light 名称` 可指定混合灯列表，未列出的灯烘入直射和反弹。`--all-static` 则把所有灯光都烘入。引擎中应避免再给未烘焙物体添加这些纯静态灯的直射。
- 重复 `--exclude 名称` 可完全排除移动物体、动态灯和可切换的发光网格。发光材质默认会贡献直射和反弹，若同一灯泡同时有实时代理灯，应排除对应发光网格或校准其能量。
- `--fade-cells` 默认 0.75，控制边界过渡宽度。`--normal-bias` 默认 0.12，沿几何法线偏移最短格距的相应比例，减少表面采样穿墙。`--gain` 默认 1。需要非均匀间距时从 Blender Python 调用 `bake_volume`，传入 Blender XYZ 顺序的三元组 `spacing`。

## 数据与运行时

[Cook 扫描器](../../../engine/tools/resource-build/registry.rs)将伴生文件摘要纳入 IBL 缓存键。新增、改写和移除文件后重新扫描工程即可触发重建，原有 HDR 的 UID 不变。[资源格式](../../../engine/runtime/fileloader/cooked.rs)把完整的可选 `FLXIRR01` 块追加到原有 `FLXIBL01` 四张贴图之后。无网格时不追加数据，旧 IBL 仍可加载。应使用同一版引擎重新编译着色器库和发布包。

| 偏移（字节） | 小端内容 |
| --- | --- |
| 0 | 8 字节 ASCII `FLXIRR01` |
| 8 | 四个 f32，Falx 世界原点 xyz 与线性增益 |
| 24 | 四个 f32，格距 xyz 与边缘渐退格数 |
| 40 | 四个 f32，取整的探针数 nx、ny、nz 与法线偏移系数 |
| 56 起 | 每探针 96 字节，顺序为 +X、−X、+Y、−Y、+Z、−Z。每个方向存四个 f32，分别为线性 RGB 和该轴向首个遮挡距离，距离以对应方向的格距为单位 |

探针索引为 `x + nx * (y + ny * z)`。各轴至少两个探针，总数不超过 262,144，文件至多 25,165,880 字节。六向距离全零表示无效探针。烘焙工具只需探测相邻网格范围，未命中时填 2。

[RenderGraph 光照阶段](../../../engine/runtime/render/features/forward/forward.rs)通过 `@group(0) @binding(22)` 读取与环境资源同生命周期的只读存储缓冲。Forward、Deferred 和平面捕获共用[采样函数](../../../engine/assets/shaders/include/irradiance_volume.wesl)，跳过魔数后以 `vec4<f32>` 数组读取，缺省绑定一个全零向量。每像素最多取一个网格单元的八个顶点，按三线性系数与可见性加权归一化。方向响应对各轴求和，每轴贡献为 `(n² * (正向 + 负向) + n * (正向 - 负向)) / 2`，可同时求得背面透光项。六向距离是遮挡近似，斜墙、薄片、透明物和偏离轴向的小遮挡物仍可能有漏光，需在实际机位检查。

## 验证

```powershell
cargo test --release --locked -p falx-runtime --lib irradiance
cargo test --release --locked -p falx-build --lib irradiance
cargo test --release --locked -p falx-shader-build --test system_contracts
node --test engine/tools/irradiance.test.mjs
blender -b --factory-startup --disable-autoexec --python-exit-code 1 --python engine/tools/test_bake_irradiance.py -- build/verification/probes
```

这些检查覆盖旧包与非法数据、两种扫描和缓存路径、WebGPU 与 Vulkan 的着色器反射及资源上限、GPU 插值与遮挡，以及实际 Cycles 白色环境、混合灯、反弹和排除行为。

完成 Web 编辑器构建后，用 `node --test --test-name-pattern "WebGPU lit" engine/tools/post-processing.test.mjs` 测试编译过的 StandardLit。该用例在同一白色平面中心检查探针有无环境底色、实时灯的增量，以及有 Lightmap 时探针开启与关闭的像素值。
