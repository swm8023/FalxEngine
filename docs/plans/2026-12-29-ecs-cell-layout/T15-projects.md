# T15 · 八工程与跨平台工作流验收

[批准规格](../../scope/2026-12-29-ecs-cell-layout.md) · [任务图与执行规则](dag.md) · [T14](T14-switch-v8.md)

## 实施范围

1. 在五个入库样例上复核自动测试。由父会话按需准备 college-office、after-the-rain、starfall-front 的隔离副本。让验证脚本能从 build/verification 读取私有副本，设置 FALX_LOCAL_EXAMPLES=1 再跑八工程，核对实际工程清单及场景数。
2. 按工程记录迁移前后组件数、UID 和覆盖、生成器与玩法结果。重复迁移和重建，核对三种用途的首次、复用与局部失效。验证编辑时保存归回、保存失败及 Play 独立性。
3. 用 Web、Windows 编辑器和发布包、Android 包分别核对实际读取阶段。Windows 补跑 node --test engine/tools/native-editor.test.mjs 和 npm run test:vulkan。明确区分编译、离线包检验、浏览器与设备运行，设备操作遵循实际授权。

### 第 1 轮复核后的续作

保留 `8a60a29` 的四份测试，等 T11、T14 通过后由父会话把该提交移到新整合点，回原会话复验。先确认主线动画模块已生效，再对照 Pose、模型投影、光照和反射的真实接口迁移《星陨前线》的玩法调用。私有玩法文件只可改在本工作树 `build/verification/ecs-cell-layout/local-examples/starfall-front/gameplay/` 下的隔离副本。保留原始备份、变更文件清单和复测依据供父会话核对。所有私有源码及其差异均不进入 Git。不得移除动画或依赖检查来绕过编译。

编辑器回归须保留原 GLB 子网格采样和星陨启动断言。分别报告原材料可用性、包检验和实机运行。设备已拒绝安装，后续只对 Android 做编译和离线包检验，不重试设备安装。保留本树的签名目录。

## 写入边界

限父会话分配的独立工作树。以下范围只改与本任务直接相关的调用点和测试。需要扩大范围时先反馈文件与原因。

- `engine/tools/map-examples.test.mjs`
- `engine/tools/browser.test.mjs`
- `engine/tools/native-editor.test.mjs`
- `engine/tools/android.test.mjs`
- `engine/tools/web-compression.test.mjs`
- `engine/tools/host.test.mjs`
- `engine/tools/pc-vulkan.test.mjs`
- `engine/tools/projection.test.mjs`
- `engine/editor/ui/src/core/worldHierarchy.test.mjs`
- `examples/after-the-rain/gameplay`
- `examples/college-office/gameplay`
- `examples/gameplay-ui-demo/gameplay`

## 验收

- H1 八工程逐一给出迁移、重生成、身份和字段对照结果。未纳入 Git 的内容始终留在隔离副本中。
- H2 Edit、Play、Release、Web、Windows、Android 产物给出构建与实际读取证据，未执行的平台明确列出。
- B1、D2、E1、E2、F1 检查编辑保存、撤销、远处聚焦、分层切换、附件、选档和资源释放。

## 验证

按顺序运行下列命令。新增的测试入口在本任务中创建，核对实际运行的测试数及跳过项。

```powershell
npm run editor:typecheck
cargo check --release --locked --target wasm32-unknown-unknown -p falx-web -p falx-editor
cargo check --release --locked --target aarch64-linux-android -p falx-android
node --test engine/tools/map-examples.test.mjs
npm run test:browser
node --test --test-name-pattern="ECS Monitor" engine/tools/gameplay-ui.test.mjs
npm run test:android
```

## 交付

交付逐工程逐平台矩阵、失败与未执行项。运行时代码问题回到原票修复并复测，候选版本随后冻结供 T16 使用。

回报本地提交、改动文件、实际命令与结果、未通过或未验证项。保留任务图和 wiki 给父会话维护。
