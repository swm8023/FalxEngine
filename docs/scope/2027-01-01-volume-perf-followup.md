> 由 scope skill 于 2027-01-01 生成
> 状态：已批准 2027-01-01
> 读者：实施 Agent 与审阅者

# Volume 三项热点性能优化（只读槽位前缀复用、动静空间索引拆表与大规模并行绑定）

## 目标

面向 FalxEngine `main`（Volume 定版 `2b4b320` 之后）大规模场景压测识别出的三处高负载边界瓶颈，完成一轮内部性能收敛，在零外部 API / 资产破坏性变更与 100% 数值等价的前提下达成如下预期结果：

1. **高频只读点查询（M6）**：消除 `Volumes::query_slot` / `query` 命中局部 Volume 时的消费组前缀未命中、`TrackCache` 整表堆分配、临时 `SlotGlobalPrefix`（含 `WeatherWeights`）克隆与 `QueryScratch` 重复分配，将 500V 三天气 100% 局部命中态单槽位点查询（原 `2.13 µs`）显著压缩至 `< 1.0 µs` 量级并拉开相对全组查询的加速比。
2. **高频移动局部 Volume（M4-A 诊断项）**：消除少量局部 Volume 每帧位移引发的全量 `Source::read` 扫描、排序与静态 BVH 重建（原 1,000V 移动 1 个达 `555.2 µs`），将稳态单/少量移动 Volume 帧耗压回接近静态帧水平。
3. **万级区域内独立 `Self` 绑定光源（M4-B `Self Inside` 及万级动态绑定）**：消除大规模绑定目标在单线程串行执行下的线性瓶颈（原 10,000L `Self Inside` 达 `8.88 ms`，`World Multiply` 达 `1.50 ms`），在原生多核环境下实现多倍加速，同时保证小规模与 `wasm32` / 单线程端零退化。

## 决策基线

### 需求决策

- **范围**：同步落地上述三项性能瓶颈优化，并在实施后使用同口径大规模 Release 基准（覆盖 M1/M2/M4-A/M4-B/M5/M6）完成优化前后实测对比，并更新项目 wiki `docs/wiki/engine/volume-and-binding.md`。
- **零外部破坏性变更**：
  - 不改动 `.scene.toml`、`.volume.toml`、`.volume-type.toml`、`settings/render.toml` 持久化格式与编辑器 UI；
  - 不新增 `Volume` 静态/动态手工标记字段，动态局部 Volume 由空间索引内部自动识别晋升与空闲回迁；
  - `Volumes::query` / `Volumes::query_slot`、`GameplayContext::volume_query` 及所有既有公共签名与只读语义保持不变（零 `Cache` 变更、零 `VolumeStats` 计数副作用）。
- **确定性与等价性约束**：
  - 三项优化对求值结果、`VolumeSortKey` 叠加顺序、`Resolved<C>` 写入内容、结构性增删（插入/移除 `Resolved<C>`、清理孤儿 `Bound<C>`）以及诊断错误集合的排序均须与串行/原实现严格一致；
  - 大规模并行绑定在冷动画帧下允许各并行分片按需预热线程局部全局前缀（`VolumeStats.prefixes` 最多为实际参与并行的工作分片数），并行结束后归并回主缓存，低于并行阈值的小规模场景统计口径不变。
- **跨平台约束**：同时通过 Windows 原生 Release 与 `wasm32-unknown-unknown` Release 编译与 `clippy -D warnings` 检查；`wasm32` 或禁用 `multi_threaded` 特性时自动保持串行快路径。
- **明确不做**：不改动 `examples/` 本机样例工程与资产；不引入新的第三方并行依赖（复用仓库既有 `ComputeTaskPool`、`Parallel<T>` 与 `QueryState::par_iter_mut`）；不修改核心解耦边界（`volume/` 与 `binding/` 仍零引用具体渲染或场景组件）。

### 技术决策

- **只读轨道查询抽象**：在 `Evaluator` 中将轨道查找抽象为只读/可变双态 `TrackLookup`（`Mut(&mut TrackCache)` 与 `ReadOnly(&TrackCache)`），只读点查询优先命中已发布帧 `cache.tracks`，未命中则直接栈上调用 `CompiledTrack::at(hour)`，绝不按全表轨道数堆分配新 `TrackCache`。
- **消费组前缀直取单槽位**：为 `Evaluator` 增加直接读取 `&GlobalPrefix` 中单字段 `slot.index` 分支状态的方法，在栈上 `InlineBranches<State>` 内完成局部叠加与收尾；前缀未命中回退路径直接串联 globals 与 locals 单槽位求值，消除临时 `SlotGlobalPrefix` 及其 `WeatherWeights` `BTreeMap` 克隆。
- **线程局部只读查询缓冲**：只读查询通过 `thread_local!` 可复用 `RefCell<ReadonlyScratch>` 承载 `QueryScratch` 与 `global_hits`，重入时通过 `try_borrow_mut()` 安全回退栈局部缓冲，兼顾原生与 `wasm32` 零分配。
- **动静局部 Volume 内部双层空间索引**：
  - `Index` 保持 `locals: Vec<Source>` 严格按 `VolumeSortKey` 排序（数组下标即全局确定秩），以 `static_tree: SpatialIndex<usize>` 索引静态集、以 `is_dynamic: Vec<bool>` 在查询期 O(1) 屏蔽已晋升条目，从而在**首帧晋升与后续位移帧均免重建 `static_tree`**；
  - 动态集保存在紧凑 `dynamic_locals: Vec<DynamicLocal>`（缓存世界 AABB 与连续静止帧数 `idle_frames`）；当动态条目数超过线性扫描拐点（`DYNAMIC_TREE_THRESHOLD = 64`）时，仅对动态集构建独立的 `dynamic_tree: SpatialIndex<usize>`；连续静止超过 `IDLE_DEMOTE_FRAMES = 60` 帧的动态条目按批回迁至 `static_tree`；
  - `Index::refresh` 将脏状态拆分为结构性变更与热属性变更（仅既有实体的 `WorldTransform` 或不改变优先级/有效性的局部 `Volume` 变更），热路径通过 `contiguous_iter()` 仅处理脏行。
- **基于 `QueryState::par_iter_mut` + `Parallel<T>` 的无锁分片并行绑定**：
  - 仅在 `all(not(target_arch = "wasm32"), feature = "multi_threaded")`、`ComputeTaskPool::get().thread_num() > 1` 且待执行查询匹配实体数达到并行阈值（初定 `>= 256`，以 M1/M4-B 实测微调锁定）时启用并行路径；
  - 扩展 `BindingSampler` 增加只读并行工厂能力，各工作线程通过线程局部 `WorkerSampler` 共享不可变 `Sync` 的 `&Graph`、`&Inputs` 与已发布 `&Cache` 只读快照，各自持有私有 `QueryScratch`、本地 `TrackCache`（读穿共享 `&cache.tracks`）、本地槽位/仿射缓存与 `VolumeStats`；
  - 并行遍历期间无锁原地覆写已有 `Mut<Resolved<C>>`，将结构变更、`committed` 与 `errors` 暂存于线程局部聚合器；并行结束后统一按 `Entity` 排序提交结构变更与结果列表，并将 `stats` 与轻量全局缓存项（`prefixes`/`global_*`/`tracks`）归并回主 `Cache`（避免对万级独立坐标 `local_*` 做高开销串行重哈希）。

## 设计视图

### 功能设计

1. **Gameplay 与外部只读查询行为**：
   - 调用 `Volumes::query_slot` / `GameplayContext::volume_query` 查询任意世界坐标（无论位于局部 Volume 内外、属于 8 组后处理消费组或自定义绑定组）时，返回与原实现完全一致的类型化值，且保持严格只读（不改 `Cache`、不递增 `VolumeStats`、不产生跨调用状态泄漏）。
   - 调用 `Volumes::query` 全组查询同样享受只读 `TrackCache` 查表与零分配 `ReadonlyScratch`，结果与原先完全一致。
2. **动态移动与动画 Volume 行为**：
   - 随载具/角色/机关每帧位移的局部 `Box`/`Sphere` Volume，或每帧平滑调节 `weight` / `blend_distance` 的局部 Volume，均无需任何额外配置即可实时更新空间影响范围与边界混合权重；
   - 当局部 Volume 发生启用开关切换、`weight` 归零/非法、`priority` 改变、形状种类变化、新增/删除、流送挂卸或存在重复键诊断时，自动进入完整结构重建，保持与原实现一致的诊断信息与排序行为；
   - 停止移动的局部 Volume 在稳定后自动平滑回迁静态空间索引，不造成长期查询退化；编辑器 `trace_candidates`（Volume Debugger）对静态与动态局部 Volume 一视同仁，展示完整的候选列表、距离与权重。
3. **大规模 ECS 绑定执行行为**：
   - 当单个绑定目标组件（如 `Light`、`Pose`、`Environment` 或自定义 `BindingTarget`）挂载的实体达到并行阈值且运行于原生多核环境时，自动并行求值并原地更新 `Resolved<C>`；
   - 无论是 `World` 采样、`Self` 区域外、`Self` 区域内、共享 `Anchor`、`Multiply`/`Add`/`Override`/`Lerp`（含线性仿射与非线性四元数），抑或触发首次插入/卸载 `Resolved<C>`、清理孤儿 `Bound<C>` 与校验报错，最终写入 ECS 的组件值、移除集合、提交列表与报错列表均与单线程执行完全一致；
   - 场景静止时表级与行级跳脏逻辑不受影响（静止帧 `writes == 0`、`samples == 0`），动态流送 Cell 挂卸继续保持 `rebinds == 0`。

### 技术设计

#### 整体方案

三项优化分别收敛在相互正交的模块边界内，不引入跨层循环依赖：

- **求值与采样层（`engine/runtime/volume/`）**：
  - `track.rs` 为 `TrackCache` 提供只读查询接口 `get(data_revision, index, hour) -> Option<Sample>` 与合并接口 `merge_from(&mut self, other: &TrackCache)`；
  - `evaluate.rs` 引入 `TrackLookup<'a>` 支撑可变与只读两类求值器构造，新增 `evaluate_slot_from_group_prefix_indexed`（直取 `GlobalPrefix` 单字段）与 `evaluate_slot_globals_and_locals_indexed`（免临时前缀直接双段求值）；
  - `sampling.rs` 优化 `query_readonly` / `query_readonly_slot` 复用消费组前缀、只读 `TrackCache` 与 `thread_local!` 缓冲，同时新增轻量 `WorkerCache`（读穿不可变 `&Cache`、写本地表、支持结束后归并全局项与 `VolumeStats`）；
  - `frame.rs` 让 `FrameSampler` 实现并行分片采样工厂接口，将 `&Graph`、`&Inputs`、`&Cache` 只读共享给并行工作线程，并在批次完成后统一归并 `WorkerCache` 与 `VolumeStats`。
- **空间索引层（`engine/runtime/scene/streaming/volume/`）**：
  - `index.rs` 将 `DirtyQueries` 拆出细粒度结构脏与热属性脏判定，把 `Index` 内部局部加速结构升级为「静态 `static_tree` + `is_dynamic` 掩码 + 紧凑 `dynamic_locals`（超阈值辅以 `dynamic_tree`）」双层模型，并提供增量化热刷新、`query_locals_into` / `trace_candidates` 统一查询及空闲回迁机制。
- **绑定执行层（`engine/runtime/binding/`）**：
  - `program.rs` 扩展 `BindingSampler`（提供可选并行上下文/工作采样器构造与归并协议，默认返回 `None` 兼容所有外部测试桩），在 `execute_with_query` 中根据实体规模、平台特性与线程池并发度自动分派串行路径或基于 `QueryState::par_iter_mut` + `Parallel<WorkerExecState<C>>` 的并行路径。

#### 关键结构

1. **`TrackLookup<'a>`（`volume/evaluate.rs`）**：
   - `Mut(&'a mut TrackCache)`：帧发布主路径与并行 worker 本地缓存使用，采样未命中时写入缓存并递增计数；
   - `ReadOnly(&'a TrackCache)`：只读点查询使用，先查 `cache.get(data_revision, index, hour)`，未命中直接算 `tracks[index].at(hour)`，零分配零写入。
2. **`DynamicLocal` 与双层 `Index` 状态（`scene/streaming/volume/index.rs`）**：
   - `DynamicLocal { index: usize, min: Vec3, max: Vec3, idle_frames: u16 }`；
   - `Index` 维护 `static_tree: SpatialIndex<usize>`、`is_dynamic: Vec<bool>`、`dynamic_locals: Vec<DynamicLocal>`、`dynamic_pos: HashMap<usize, usize>`（`locals` 下标到 `dynamic_locals` 槽位 O(1) 反查）、`dynamic_tree: SpatialIndex<usize>`、`dynamic_tree_dirty: bool` 及 `rebuilds` / `dynamic_updates`（测试可观测计数）。
3. **并行绑定状态与采样器（`binding/program.rs` & `volume/sampling.rs`）**：
   - `ParallelBindingSampler: Sync`（或 `BindingSampler::parallel_context` 返回只读 `Sync` 共享句柄），每个工作线程按需初始化 `WorkerExecState<C>`，包含本地 `WorkerSampler`、`writes: usize`、`committed: Vec<Entity>`、`structural: Vec<(Entity, Option<C>, bool, bool)>`、`errors: Vec<(Entity, Error)>`；
   - `WorkerCache` 内部仅存 `scratch: QueryScratch`、`global_hits`、本地 `TrackCache`（带共享 `&Cache::tracks` 只读兜底）、本地 `slot_prefixes`/`affine_prefixes`/`global_slots`/`global_affines`/`local_slots`/`local_affines` 与本地 `VolumeStats`。

#### 实现流程

1. **只读单槽位点查询路径（`Inputs::query_readonly_slot`）**：
   1. 检查 `cache.get_local_snapshot(Base::Consumer(group), mask, pos_bits, scope)`，命中直接返回；
   2. 借用 `thread_local!` `ReadonlyScratch` 执行 `index.query_locals_into(point, &mut scratch)`；
   3. 若无局部命中，依次检查 `cache.get_global_snapshot(Base::Consumer(group), mask, scope)`；仍未命中再读取 `base.value(slot)` 检查 `cache.get_global_slot`；
   4. 若命中局部 Volume：
      - 优先检查 `cache.get_global_prefix(Base::Consumer(group), mask)`；命中后构造只读 `Evaluator::new_readonly(&g.table, &cache.tracks, hour, self.weather)` 直接调用 `evaluate_slot_from_group_prefix_indexed(slot, prefix, &local_sources)` 返回（零 `base.value` 克隆、零 `TrackCache` 分配、零 `WeatherWeights` 克隆）；
      - 若无组级前缀（如自定义非默认掩码或未发布消费组），再依次尝试 `cache.get_local_slot`、`cache.get_slot_prefix`；若仍未命中，使用同一个 `ReadonlyScratch.global_hits` 收集全局源并调用 `evaluate_slot_globals_and_locals_indexed` 一次求值返回。
2. **动静局部 Volume 刷新与查询路径（`Index::refresh` & `query_locals_into`）**：
   1. `DirtyQueries::check_dirty` 分别返回 `structural_dirty`（挂载/活动/计数变动/形状或绑定或键列变动/上帧有报错）与 `hot_dirty`（`transforms` 或 `volumes` 列有变更且计数不变）；
   2. 均无脏且 `dynamic_locals` 无需回迁时直接 O(1) 返回 `(0, 0)`；
   3. 仅 `hot_dirty` 且非 `structural_dirty` 时进入热刷新：
      - 通过 `contiguous_iter()` 仅扫描变更行；若发现任一变更的 `Volume` 改变了 `enabled`/`priority`/有效性（`<= 0` 或非有限值）或存在未收录的新增活动实体，立即退出热路径转入完整结构重建；
      - 否则对每个脏的已收录局部 Volume 仅重算其 `shape` 与 `bounds`，累加 `local_mask`：已在 `dynamic_locals` 中则 O(1) 更新 `(min, max)` 并清零 `idle_frames`；首次移动则置 `is_dynamic[idx] = true` 并加入 `dynamic_locals`；
      - 对本帧未移动的动态条目递增 `idle_frames`；当所有动态条目全部静止满 `IDLE_DEMOTE_FRAMES` 或回迁比例达到阈值时，在静态树重建合并并清空已静止项；当 `dynamic_locals.len() > 64` 且本帧有动态条目更新时仅重建 `dynamic_tree`；
   4. `query_locals_into` 先查 `static_tree` 过滤掉 `is_dynamic[i] == true` 的下标，再查 `dynamic_tree`（若启用）或线性 AABB 筛选 `dynamic_locals`，汇总后对 `scratch.indices` 排序并执行精确距离与权重计算；`trace_candidates` 复用同一候选收集逻辑。
3. **大规模绑定并行执行路径（`TypedTargetAdapter<C>::execute`）**：
   1. 延续原有表级 `can_try_skip` 检查（静止帧直接 O(1) 返回）；
   2. 判断并行资格：`multi_threaded && !wasm32 && ComputeTaskPool::get().thread_num() > 1 && matched_count >= PARALLEL_THRESHOLD` 且 `sampler` 提供并行共享上下文；
   3. 满足条件时在 `ecs.last_change_tick_scope(self.last_tick, ...)` 下调用 `query.par_iter_mut(ecs).for_each_init(|| parallel.borrow_local_mut(), ...)`：
      - 每个工作分片复用其 `WorkerExecState<C>`，先按 `SkipFilter` 跳过干净行，再使用 `WorkerSampler` 执行 `bound.program.steps`；
      - 仅当已有 `Mut<Resolved<C>>` 且无缺失基础组件时直接原地比较并写回 `resolved.0 = value`；其余结构变更、错误与已提交实体记入工作分片本地向量；
   4. 并行遍历结束后，主线程遍历 `parallel.iter_mut()`：
      - 汇总 `VolumeStats` 并把各分片的 `slot_prefixes`、`affine_prefixes`、`global_slots`、`global_affines` 与新采样 `tracks` 归并回主 `Cache`（仅保留全局级与轨道条目，避免万级独特坐标的 `local_*` 串行重哈希）；
      - 合并所有分片的 `structural`、`committed`、`errors`，按 `Entity` 排序后顺序应用结构性增删并回填 `Execution`。

### 预估改动面

- **`engine/runtime/volume/`**：`track.rs`（只读查表与归并）、`evaluate.rs`（`TrackLookup`、组前缀直取单槽位、双段单槽位求值）、`sampling.rs`（只读查询优化、`ReadonlyScratch`、`WorkerCache`）、`frame.rs`（`FrameSampler` 并行上下文与归并）及对应单元测试。
- **`engine/runtime/scene/streaming/volume/`**：`index.rs`（细粒度脏检测、动静局部双层空间索引、增量热更新、空闲回迁、统一查询与追踪）及对应单元测试。
- **`engine/runtime/binding/`**：`program.rs`（并行采样器协议、`execute_with_query` 并行分派与确定性归并）及对应单元测试。
- **性能基准验证**：在 `build/verification/` 临时验证目录复用同口径 Release 基准对比优化前后的 M1/M2/M4-A/M4-B/M5/M6 数据，完成后清理临时目录。
- **项目知识库（wiki）**：更新 `docs/wiki/engine/volume-and-binding.md`，补充只读槽位前缀/轨道复用、动静局部空间索引拆表与大规模并行绑定机制说明。

## 验收

- 只读单槽位与全组点查询功能等价性 → `Volumes::query_slot` 与 `Volumes::query` 在晴/雨/雪多天气、24h 动画轨道、跨掩码、含临时覆盖层、命中局部与未命中局部全场景下结果与原实现误差 `< 1e-6`，且调用前后 `VolumeStats` 完全不变；新增单元测试与现有 `volume` 回归测试全量通过。
- 只读单槽位局部命中性能（M6） → 在 500 局部 Volume + 三天气 100% 局部命中工况下，`Volumes::query_slot` 单次 p50 由 `2.13 µs` 显著下降至 `< 1.0 µs`（相对全组 `Volumes::query` 提速明显，且区域外保持 `~0.1 µs` 量级）；Release 基准实测对比数据作为验证证据。
- 动态移动局部 Volume 正确性与零重建性能（M4-A 诊断项） → 1,000 个局部 Volume 中单个/少量每帧位移时，`Index::rebuilds` 保持不变、空间查询与 `trace_candidates` 结果及 `VolumeSortKey` 顺序与全量重建逐项一致，且优先级/启用态/增删变更仍触发完整重建、停止移动超过空闲阈值后可正确回迁；1,000V 单 Volume 每帧位移端到端 p50 由 `555.2 µs` 降至 `< 100 µs`；单元测试 + Release 基准实测数据作为验证证据。
- 大规模绑定目标并行正确性与确定性 → 在 `>= 256` 至 `10,000` 实体规模下，覆盖 `World`/`Self`/`Anchor`、`Multiply`/`Override`/`Lerp`（含线性仿射与非线性 `Quat`）、首次插入/原地覆写/移除 `Resolved<C>`、孤儿 `Bound<C>` 清理与校验报错场景，并行结果、`committed` 列表与错误集合与单线程参考结果完全一致；新增多线程确定性对比单元测试通过。
- 大规模绑定目标并行性能（M1 / M4-B） → 在 Release 基准下，10,000L `Self Inside` 动态帧 p50 由 `8,875.6 µs` 显著加速（目标 `>= 3×` 提速，`< 3,000 µs`），10,000L `World Multiply` / `World Override` 动态帧同样显著提速，同时小规模（200L）、M1（1,067E+120V+500L）、M2 静态帧（`~23 µs`）与 M5 流送零重绑（`rebinds == 0`）无功能或性能回退；Release 基准前后对比数据作为验证证据。
- 全仓构建、双端编译与静态检查 → `cargo test --workspace --release --locked`、`cargo clippy --workspace --all-targets --release --locked -- -D warnings` 与 `cargo clippy --target wasm32-unknown-unknown -p falx-web -p falx-editor --release --locked -- -D warnings` 全部 0 失败 0 告警；命令执行输出作为验证证据。
- 知识库同步 → `docs/wiki/engine/volume-and-binding.md` 已准确反映三项新增热路径机制并通过 `wiki-tool.mjs` 校验；校验结果作为验证证据。
