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

探针保存线性 RGB 的 `E/π`，常量白色天空对应 1。烘焙时把 Blender World 的强度和方向对齐到引擎中期望的场景照度。运行时只对探针乘烘焙参数 `gain`，不会再乘全局 `ibl_intensity`。[局部镜面反射探针](reflection-probes.md)和实时反射继续独立工作。更改静态几何、天空或灯位后需要重新烘焙，移动物体从网格采样，无法实时改写网格中的反弹光。

## 在 Blender 烘焙

从仓库根目录运行 [bake_irradiance.py](../../../engine/tools/bake_irradiance.py)。当前场景应处于物体模式，几何体、材质、World 和灯光应能在 Cycles 中正确渲染。命令中的工程路径和物体名称应替换为实际内容。

```powershell
blender -b --disable-autoexec scene.blend --python-exit-code 1 --python engine/tools/bake_irradiance.py -- examples/my-scene/assets/env/street.hdr.irradiance.bin --min -4 -6 -1 --max 4 12 5 --spacing 0.6 --samples 128 --device CPU --exclude Door --exclude Headlight
```

- 边界和间距采用 Blender 原始坐标单位。按 `(x, z, -y)` 转成 Falx 坐标，忽略 `scale_length`。实际网格会缩小间距以包含两端。建议在使用范围外留出至少一个网格间距，墙体和门口附近适当加密。
- 默认将全部灯光物体视作混合灯。先采集全部间接光，再隐藏混合灯采集直射，保留天空与纯静态光源的直接照明。重复 `--mixed-light 名称` 可指定混合灯列表，未列出的灯烘入直射和反弹。`--all-static` 则把所有灯光都烘入。引擎中应避免再给未烘焙物体添加这些纯静态灯的直射。
- 重复 `--exclude 名称` 可完全排除移动物体、动态灯和可切换的发光网格。发光材质默认会贡献直射和反弹，若同一灯泡同时有实时代理灯，应排除对应发光网格或校准其能量。
- `--fade-cells` 默认 0.75，控制边界过渡宽度。`--normal-bias` 默认 0.12，沿几何法线偏移最短格距的相应比例，减少表面采样穿墙。`--gain` 默认 1。需要非均匀间距时从 Blender Python 调用 `bake_volume`，传入 Blender XYZ 顺序的三元组 `spacing`。

## 让一组灯的反弹光随开关变化

给两种探针烘焙命令传入相同的一组 `--switch-light 名称`。每盏灯必须是可见、未排除的混合灯。状态 A 保留这些灯，状态 B 关闭这些灯，其余光源、天空和几何保持不变。漫反射只重算该组开关前后的间接光，两态共用一份天空和纯静态灯的直射结果。单独控制发光网格与实时直射时，应排除对应发光网格，防止关灯后仍从烘焙数据发光。

玩法中令 `amount` 表示实时灯强度相对开灯时的比例，取值从 0 到 1。每次改变灯强时同步调用[玩法接口](../../../engine/runtime/gameplay/api.rs)。

```rust
ctx.set_baked_lighting_blend(1.0 - amount);
```

此方法直接更新当前世界的 `GlobalRenderParams.baked_lighting_blend`，无返回值。0 选 A，1 选 B，中间值在线性照明空间插值，可随时反向。有限值夹到闭区间 [0, 1]，非有限值回到 0。新建世界和重新进入 Play 时默认为 0。主视图和对应平面捕获通过 `View.probe_max.w` 获得同一数值，保留用户自定义槽位。双态 Lightmap、辐照度和局部反射共用这一进度，单态资产始终使用自身数据。一个世界只支持一组同步变化的烘焙照明，无法借此实时改变墙体遮挡或独立调节组内各灯的反弹光。

[烘焙光遮挡](shader-and-material.md#烘焙光遮挡)可以模拟关门或拉上窗帘后局部变暗的效果。默认只衰减灯图。提高 `irradiance_strength` 后，盒内从网格取得的正、背面照度也会衰减，探针置信度和回退天光保持不变。单态和双态资产都可用。

雨巷示例的[生成入口](../../../engine/tools/after_rain/assemble.py)会让灯图和探针共用店内可切换灯清单。已有 Blender 导出时可只运行[探针脚本](../../../engine/tools/after_rain/irradiance.py)。加 `--single-state` 只生成开灯状态，加 `--quality preview` 可降低采样数和分辨率。用 `--only irradiance` 或 `--only reflections` 配合 `--output 文件` 可把单项结果放入验证目录。

```powershell
python -B engine/tools/after_rain/assemble.py --bake-probes --bake-lightmaps --device CPU --threads 6 --probe-quality final
python -B engine/tools/after_rain/irradiance.py --device CPU --threads 6 --quality final
```

示例脚本在每个 `.bin` 旁保存 `.bin.json`。其中记录静态场景摘要、探针内容摘要和采集参数。再次导出时只改镜头可沿用原结果，几何、光源、天空或材质变化时应重新采集。源文件在烘焙过程中变化会中止发布。两种探针一起烘焙时，先完成所有采集，再替换旧文件。

雨巷正式设置使用 30 × 16 × 47 个漫反射探针和 4 个首层 256 × 256 的局部反射探针。两项共用的 [GPU 只读缓冲](../../../engine/runtime/render/resource/resource.rs)在双态下约 9.59 MiB，单态约 4.80 MiB。这些数字不含全局环境贴图或表面灯图。

## 数据与运行时

[Cook 扫描器](../../../engine/tools/resource-build/registry.rs)将伴生文件摘要纳入 IBL 缓存键。新增、改写和移除文件后重新扫描工程即可触发重建，原有 HDR 的 UID 不变。[编辑器](../../../engine/editor/asset_ops.rs)与[项目服务器](../../../engine/tools/cli/project_server.rs)移动或移除 HDR 时，会一并处理已有的[两类探针文件](../../../engine/tools/resource-build/ibl.rs) `.irradiance.bin` 和 `.reflections.bin`。若移动目标已存在同名伴生文件则拒绝覆盖。[样例专用的 `.bin.json` 烘焙记录](shader-and-material.md#光照图与实时直射的权重)不会自动随 HDR 移动或移除。

[资源格式](../../../engine/runtime/fileloader/cooked.rs)在原有 `FLXIBL01` 四张贴图之后依次放入可选的局部反射图集与辐照度网格。两者都没有时保留原始格式，旧 IBL 仍可加载。应使用同一版引擎重新编译着色器库、玩法动态库和发布包。

| 偏移（字节） | 小端内容 |
| --- | --- |
| 0 | 8 字节 ASCII，单态为 `FLXIRR01`，双态为 `FLXIRR02` |
| 8 | 四个 f32，Falx 世界原点 xyz 与线性增益 |
| 24 | 四个 f32，格距 xyz 与边缘渐退格数 |
| 40 | 四个 f32，取整的探针数 nx、ny、nz 与法线偏移系数 |
| 56 起 | 每探针 96 字节，顺序为 +X、−X、+Y、−Y、+Z、−Z。每个方向存四个 f32，分别为线性 RGB 和该轴向首个遮挡距离，距离以对应方向的格距为单位 |

探针索引为 `x + nx * (y + ny * z)`。各轴至少两个探针，总数不超过 262,144。双态共用 56 字节头部，先写完整的 A 网格，再写完整的 B 网格。两态的遮挡距离需逐位相同。单态文件至多 25,165,880 字节，双态至多 50,331,704 字节。六向距离全零表示无效探针。烘焙工具只需探测相邻网格范围，未命中时填 2。

[RenderGraph 光照阶段](../../../engine/runtime/render/features/forward/forward.rs)通过 `@group(0) @binding(22)` 读取与环境资源同生命周期的只读存储缓冲。Forward、Deferred 和平面捕获共用[采样函数](../../../engine/assets/shaders/include/irradiance_volume.wesl)。跳过魔数后，辐照度和局部反射按顺序放入同一 `vec4<u32>` 数组，网格读取时按位转为 `vec4<f32>`，缺省绑定一个全零向量。每像素最多取一个网格单元的八个顶点，按三线性系数与可见性加权归一化。仅双态插值期间需要读取两份顶点数据，两个端点各只读一份。方向响应对各轴求和，每轴贡献为 `(n² * (正向 + 负向) + n * (正向 - 负向)) / 2`，可同时求得背面透光项。六向距离是遮挡近似，斜墙、薄片、透明物和偏离轴向的小遮挡物仍可能有漏光，需在实际机位检查。

## 验证

```powershell
cargo test --release --locked -p falx-runtime --lib irradiance
cargo test --release --locked -p falx-build --lib irradiance
cargo test --release --locked -p falx-runtime -p falx-build --lib baked_lighting
cargo test --release --locked -p falx-cli --bin falx-cli irradiance
cargo test --release --locked -p falx-shader-build --test system_contracts
node --test engine/tools/irradiance.test.mjs
python -B engine/tools/after_rain/irradiance_test.py
blender -b --factory-startup --disable-autoexec --python-exit-code 1 --python engine/tools/test_bake_irradiance.py -- build/verification/probes
```

这些检查覆盖旧包与非法数据、两种扫描和缓存路径、WebGPU 与 Vulkan 的着色器反射及资源上限、GPU 插值与遮挡，以及实际 Cycles 白色环境、混合灯、反弹和排除行为。

完成 Web 编辑器构建后，用 `node --test --test-name-pattern "WebGPU lit" engine/tools/post-processing.test.mjs` 测试编译过的 StandardLit。该用例在同一白色平面中心检查探针有无环境底色、实时灯的增量和 Lightmap 的优先级。双态测试覆盖端点、半程、反向调光和回到初始值，并验证单态灯图与双态局部反射可以配合使用。
