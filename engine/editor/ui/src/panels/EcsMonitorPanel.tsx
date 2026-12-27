import React, { useEffect, useMemo, useState } from "react";
import { useEditorStore } from "@/core/editorStore";
import { stageTotal, storageStats, timingStats, type EcsComponent, type EcsSnapshot } from "@/core/ecsMonitor";
import "@/styles/ecsMonitor.css";

const views = ["性能分析", "Archetype", "Table", "组件"] as const;
type View = (typeof views)[number];
const worlds: Record<number, string> = { 1: "编辑场景", 2: "模型预览", 3: "材质预览", 4: "Play", 5: "UI 预览" };

function ms(ns: number | null | undefined) {
  if (ns == null) return ns === null ? "跳过" : "—";
  return ns > 0 && ns < 1000 ? "<0.001" : (ns / 1e6).toFixed(3);
}

const percent = (value: number, total: number) => total ? (value * 100 / total).toFixed(1) + "%" : "—";
const shortName = (name: string) => name.replace(/(?:\w+::)+(?=\w)/g, "");

function Meter({ value, total }: { value: number; total: number }) {
  return <div className="ecs-meter">
    <span><i style={{ width: total ? percent(value, total) : 0 }} /></span>{percent(value, total)}
  </div>;
}

function History({ snap, selected, select }: {
  snap: EcsSnapshot; selected: number; select: (index: number) => void;
}) {
  const totals = snap.frames.map(stageTotal);
  const max = Math.max(1, ...totals);
  return <div className="ecs-history" title="各阶段耗时之和，含 Schedule。点击柱形冻结并检查该帧，存储统计保留最近快照。">
    <span>{totals.length} 帧</span>
    <svg viewBox="0 0 120 24" preserveAspectRatio="none" aria-label="ECS 各帧耗时">
      {totals.map((ns, index) => {
        const height = Math.max(1, ns / max * 23);
        return <g key={index} transform={`translate(${120 - totals.length + index}, 0)`}
          onClick={() => select(index)} className={index === selected ? "selected" : ns === max ? "peak" : ""}>
          <title>#{snap.frames[index].id} · {ms(ns)} ms</title>
          <rect width="1" height="24" fill="transparent" />
          <rect y={24 - height} width=".85" height={height} fill="currentColor" />
        </g>;
      })}
    </svg>
    <button className="ecs-link" disabled={!totals.length} onClick={() => select(totals.indexOf(Math.max(...totals)))}
      title="冻结并定位窗口内 ECS 总耗时最高的一帧">峰值 {ms(totals.length ? Math.max(...totals) : undefined)} ms</button>
  </div>;
}

function Performance({ snap, query, selected, sort, select }: {
  snap: EcsSnapshot; query: string; selected: number; sort: string; select: (index: number) => void;
}) {
  const rows = timingStats(snap, selected).filter(row => row.name.toLowerCase().includes(query));
  if (sort === "mean" || sort === "peak") rows.sort((a, b) => (b[sort] ?? -1) - (a[sort] ?? -1));
  if (!snap.frames.length) return <div className="ecs-empty">等待当前世界执行首帧…</div>;
  const total = stageTotal(snap.frames[selected]);
  return <table className="ecs-table ecs-timing">
    <thead><tr>
      <th>顺序</th><th>来源</th><th className="ecs-left">执行项</th>
      <th title="浏览器时钟分辨率有限，0.000 表示本次未测出时间差">本帧 ms</th><th>平均 ms</th><th>P95 ms</th><th>峰值 ms</th>
      <th title="仅统计实际执行的帧，跳过的帧不计入平均值和分位数">执行帧数</th><th>本帧占比</th>
    </tr></thead>
    <tbody>
      {rows.map(row => <tr key={row.order} className={row.system ? "ecs-system" : ""}>
        <td>{row.order}</td>
        <td><span>{row.system ? "System" : "阶段"}</span></td>
        <td className="ecs-left" title={row.name}>
          <span>{row.system ? shortName(row.name) : row.name}</span>
          {row.name === "Schedule::run" && <small>含 {snap.systemCount} 个 System</small>}
        </td>
        <td className="ecs-current">{ms(row.current)}</td>
        <td>{ms(row.mean)}</td><td>{ms(row.p95)}</td>
        <td><button className="ecs-link" title="定位该项最慢的一帧" disabled={row.peakIndex < 0}
          onClick={() => select(row.peakIndex)}>{ms(row.peak)}</button></td>
        <td>{row.runs} / {snap.frames.length}</td>
        <td>{row.current != null ? <Meter value={row.current} total={total} /> : "—"}</td>
      </tr>)}
      {!rows.length && <tr><td colSpan={9} className="ecs-empty">没有匹配的阶段或系统</td></tr>}
    </tbody>
  </table>;
}

function Types({ types }: { types: EcsComponent[] }) {
  return <div className="ecs-types">{types.length ? types.map(c =>
    <span key={c.id} className={c.sparse ? "sparse" : ""}
      title={`${c.name} · #${c.id} · ${c.sparse ? "SparseSet" : "Table"} · ${c.bytes} B`}>
      {shortName(c.name)}{c.sparse && " · S"}
    </span>) : "无组件"}</div>;
}

function Storage({ stats, view, query, sort, includeEmpty, navigate }: {
  stats: ReturnType<typeof storageStats>; view: View; query: string; sort: string;
  includeEmpty: boolean; navigate: (view: View, filter: string) => void;
}) {
  const visible = (item: {entities: number}) => includeEmpty || item.entities > 0;
  const matches = (ids: string[], types: EcsComponent[]) => {
    if (/^#\d+$/.test(query)) return types.some(c => "#" + c.id === query);
    if (/^[at]\d+$/.test(query)) return ids.includes(query);
    return ids.some(id => id.includes(query)) || types.some(c => c.name.toLowerCase().includes(query));
  };
  const byCount = (a: { entities: number; id: number }, b: typeof a) =>
    (sort === "id" ? 0 : b.entities - a.entities) || a.id - b.id;
  let columns: string[];
  let rows: React.ReactNode[];
  if (view === "Archetype") {
    columns = ["原型", "实体", "存储表", "组件数", "组件组合 · S 表示 SparseSet"];
    rows = stats.archetypes.filter(a => visible(a) && matches(["a" + a.id, "t" + a.table], a.types))
      .sort(byCount).map(a => <tr key={a.id}>
        <td>A{a.id}</td><td>{a.entities}</td>
        <td><button className="ecs-link" onClick={() => navigate("Table", "T" + a.table)}>T{a.table} ↗</button></td>
        <td>{a.components.length}</td><td><Types types={a.types} /></td>
      </tr>);
  } else if (view === "Table") {
    columns = ["存储表", "实体", "容量", "空槽", "使用率", "列宽之和", "关联原型", "密集组件列"];
    rows = stats.tables.filter(t => visible(t) && matches(["t" + t.id], t.columns))
      .sort((a, b) => sort === "free" ? b.free - a.free : byCount(a, b))
      .map(t => <tr key={t.id}>
        <td>T{t.id}</td><td>{t.entities}</td><td>{t.capacity}</td><td>{t.free}</td>
        <td><Meter value={t.entities} total={t.capacity} /></td>
        <td title="每行密集组件的内联字节数，不含实体 ID、变更标记和堆分配">{t.rowBytes} B</td>
        <td><button className="ecs-link" onClick={() => navigate("Archetype", "T" + t.id)}>
          {t.archetypes.filter(id => visible(stats.archetypes[id])).length} 个 ↗
        </button></td><td><Types types={t.columns} /></td>
      </tr>);
  } else {
    columns = ["ID", "组件类型", "存储", "内联大小", "实体", "关联原型"];
    rows = stats.components.filter(c => visible(c) && matches([], [c])).sort(byCount)
      .map(c => <tr key={c.id}>
        <td>#{c.id}</td><td className="ecs-left" title={c.name}>{shortName(c.name)}</td>
        <td>{c.sparse ? "SparseSet" : "Table"}</td><td>{c.bytes} B</td>
        <td>{c.entities}</td><td><button className="ecs-link" disabled={!c.archetypes.length}
          onClick={() => navigate("Archetype", "#" + c.id)}>
          {c.archetypes.filter(id => visible(stats.archetypes[id])).length} 个 ↗
        </button></td>
      </tr>);
  }
  return <table className="ecs-table ecs-storage">
    <thead><tr>{columns.map(c => <th key={c} className={c === "组件类型" ? "ecs-left" : ""}>{c}</th>)}</tr></thead>
    <tbody>{rows.length ? rows : <tr><td colSpan={columns.length} className="ecs-empty">没有匹配项</td></tr>}</tbody>
  </table>;
}

export function EcsMonitorPanel() {
  const bridge = useEditorStore(s => s.bridge);
  const ready = useEditorStore(s => s.ready);
  const epoch = useEditorStore(s => s.projectEpoch);
  const [latest, setLatest] = useState<EcsSnapshot | null>(null);
  const [error, setError] = useState("");
  const [frozen, setFrozen] = useState<{ snap: EcsSnapshot; index: number } | null>(null);
  const snap = frozen?.snap ?? latest;
  const [view, setView] = useState<View>("性能分析");
  const [search, setSearch] = useState("");
  const [sort, setSort] = useState("");
  const [includeEmpty, setIncludeEmpty] = useState(false);
  const live = frozen === null;
  const timing = view === "性能分析";

  useEffect(() => {
    setLatest(null);
    setFrozen(null);
    setError("");
  }, [bridge, ready, epoch]);

  useEffect(() => {
    const read = bridge?.readEcsMonitor?.bind(bridge);
    if (!live || !ready || !read) return;
    let stopped = false;
    let timer = 0;
    const poll = async () => {
      try {
        const next = await read(true);
        if (stopped) return;
        setLatest(next);
        setError("");
      } catch (err) {
        if (stopped) return;
        const message = String(err);
        const outdated = message.includes("unknown editor command editor_ecs_monitor");
        setError(outdated
          ? "当前 Windows 编辑器版本过旧，请先保存工程，再重新构建并启动编辑器。"
          : message);
        setLatest(null);
        if (!outdated) {
          void read(false).catch(() => {});
          timer = window.setTimeout(poll, 3000);
        }
        return;
      }
      timer = window.setTimeout(poll, 250);
    };
    void poll();
    return () => {
      stopped = true;
      window.clearTimeout(timer);
      void read(false).catch(() => {});
    };
  }, [bridge, ready, live, epoch]);

  const stats = useMemo(() => snap && storageStats(snap), [snap]);
  const selected = frozen?.index ?? (snap?.frames.length ?? 0) - 1;
  const frame = snap?.frames[selected];
  const freeze = (index: number) => {
    if (snap?.frames[index]) setFrozen({ snap, index });
  };
  const query = search.trim().toLowerCase();
  const switchView = (next: View, filter = "") => {
    setView(next);
    setSearch(filter);
    setSort("");
  };

  return <section id="ecs-monitor" data-world={snap?.world} data-frame={frame?.id} data-entities={snap?.entities}>
    <div className="ecs-toolbar">
      <div className="ecs-views">
        {views.map(v => <button key={v} aria-pressed={view === v} onClick={() => switchView(v)}>{v}</button>)}
      </div>
      <span className={live && snap ? "ecs-live" : ""} title="当前世界及实例号">
        {snap ? `${worlds[snap.world] ?? "World " + snap.world} · ${snap.instance}` : "未连接"}
      </span>
      <button className="btn xs" disabled={!frame} title="仅控制监视器采集，不影响场景运行"
        onClick={() => live ? freeze(selected) : setFrozen(null)}>{live ? "冻结" : "继续"}</button>
      <div className="ecs-controls">
        {!timing && <label><input type="checkbox" checked={includeEmpty}
          onChange={e => setIncludeEmpty(e.target.checked)} /> 含空项</label>}
        <select aria-label="排序" value={sort} onChange={e => setSort(e.target.value)}>
          <option value="">{timing ? "执行顺序" : "实体最多"}</option>
          {timing ? <><option value="mean">平均最慢</option><option value="peak">峰值最高</option></>
            : <option value="id">按 ID</option>}
          {view === "Table" && <option value="free">空槽最多</option>}
        </select>
        <input type="search" aria-label="搜索 ECS" placeholder={timing ? "查找阶段或 System" : "查找组件或编号"}
          value={search} onChange={e => setSearch(e.target.value)} />
      </div>
    </div>
    {snap && stats ? <>
      <div className="ecs-summary">
        <span title="当前世界全部存活实体，含 UI、资源实体和引擎内部实体">实体 <b>{snap.entities}</b></span>
        <span title={`所有 Table 的容量之和 · ${stats.capacity - snap.entities} 个空槽`}>容量 <b>{stats.capacity}</b> · {percent(snap.entities, stats.capacity)}</span>
        <span title="非空表 / 全部 Table。当前 ECS 没有固定大小的 Chunk。">Table <b>{snap.tables.filter(t => t.entities).length} / {snap.tables.length}</b></span>
        <span title="非空原型 / 全部原型">Archetype <b>{snap.archetypes.filter(a => a.entities).length} / {snap.archetypes.length}</b></span>
        <span title="已注册组件类型，含资源类型">组件 <b>{snap.components.length}</b></span>
        <span>资源 <b>{snap.resources}</b></span>
        {timing && frame?.mounts && <span title={`挂载 ${frame.mounts.mounted_entities} 个实体，累计 ${(frame.mounts.elapsed_us / 1000).toFixed(3)} ms，最慢单格 ${(frame.mounts.slowest_cell_us / 1000).toFixed(3)} ms`}>
          Cell 挂载 <b>{frame.mounts.mounted_cells}</b> · 延后 <b>{frame.mounts.deferred_cells}</b> · 超预算 <b>{frame.mounts.oversized_cells}</b>
        </span>}
        <span title="Bevy 调度表中的执行项，包含自动插入的 ApplyDeferred">Bevy System <b>{snap.systemCount}</b></span>
        {frozen && <span>存储快照 #{snap.frames.at(-1)?.id}</span>}
      </div>
      {timing && <div className="ecs-timebar">
        <span>#{frame?.id ?? "—"} <b>{ms(frame && stageTotal(frame))} ms</b></span>
        <History snap={snap} selected={selected} select={freeze} />
        <span className="ecs-help">阶段合计 · System 已计入 Schedule</span>
      </div>}
      <div className="ecs-scroll" key={view}>
        {timing ? <Performance snap={snap} selected={selected} query={query} sort={sort} select={freeze} />
          : <Storage stats={stats} view={view} query={query} sort={sort} includeEmpty={includeEmpty}
              navigate={switchView} />}
      </div>
    </> : <div className="ecs-empty">{error || (bridge?.mode === "mock"
      ? "模拟模式没有 ECS 运行时。请打开本地工程查看实时监控。" : "等待场景世界加载…")}</div>}
  </section>;
}
