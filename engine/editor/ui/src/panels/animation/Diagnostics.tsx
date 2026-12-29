import React, { useEffect, useState } from "react";
import type { EngineBridge } from "@/core/engineBridge";
import type { GraphSource, Instance, Snapshot } from "@/core/animationGraph";
import { useGraphDocuments } from "@/core/animationDocuments";

const percent = (n: number) => (n * 100).toFixed(1) + "%";
const coords = (values: number[]) => values.map(n => n.toFixed(3)).join("  ");

export function Diagnostics({ frame, source }: { frame: Snapshot; source?: GraphSource }) {
  const { graph, actions, motion, events } = frame;
  const transition = graph.transition;
  const sockets = Object.entries(frame.sockets);
  return <div className="ag-diagnostics">
    <div className="ag-summary">
      <div><span>状态</span><strong>{graph.state}</strong><code>{percent(graph.phase)}</code></div>
      <div><span>主片段</span><strong>{graph.leader}</strong><code>{graph.time.toFixed(3)} s</code></div>
      {graph.marker && <div><span>同步标记</span><strong>{graph.marker}</strong></div>}
      {transition && <div><span>转移</span><strong>{transition.from} → {transition.to}</strong><code>{percent(transition.progress)}</code></div>}
    </div>
    <h4>实时权重</h4>
    {frame.samples.map((s, i) => <div className="ag-weight" key={i} data-slot={s.slot != null}>
      <div className="ag-row">
        <span>{s.slot == null ? "基础" : source?.slots[s.slot]?.name ?? "槽 " + (s.slot + 1)}</span>
        <strong>{source?.clips[s.clip]?.name ?? "片段 " + (s.clip + 1)}</strong>
        <code>{s.time.toFixed(3)} s</code><code>{percent(s.weight)}</code>
      </div>
      <progress value={s.weight} max={1} aria-label={"片段权重 " + (s.clip + 1)} />
    </div>)}
    {actions.active.map(a => <div className="ag-item" key={a.token}>
      <div className="ag-row"><strong>{a.slot} · {a.name}</strong><code>#{a.token}</code></div>
      <span>{a.clip}　{a.section}　{a.cancel_window && "可取消"}</span>
    </div>)}
    <div className="ag-row"><h4>事件</h4><span>{events.length} 条 · {actions.windows.length} 个活动区间</span></div>
    {events.map((e, i) => <div className="ag-row" key={i}>
      <strong>{source?.clips[e.clip]?.events[e.notify]?.name ?? "#" + e.clip + "." + e.notify}</strong>
      <span>{e.edge} · 循环 {e.cycle}</span><code>+{e.offset.toFixed(4)} s</code>
    </div>)}
    {actions.markers.map((m, i) => <div key={i}>◆ {m.name} · +{m.offset.toFixed(3)} s</div>)}
    <h4>根运动</h4>
    <code>{coords(motion.translation)}　{motion.yaw.toFixed(3)} rad</code>
    {!!sockets.length && <details open>
      <summary>挂点 · 模型空间 ({sockets.length})</summary>
      {sockets.map(([name, matrix]) => <div className="ag-row" key={name}>
        <strong>{name}</strong><code>{coords(matrix.slice(12, 15))}</code>
      </div>)}
    </details>}
    {frame.ik && <p>瞄准 {frame.ik.aim} · 肢体 IK {frame.ik.limbs}</p>}
    <details><summary>完整快照</summary><pre>{JSON.stringify(frame, null, 2)}</pre></details>
  </div>;
}

// A read-only overlay on the running scene. Activating an asset tab would
// stop Play, so inspection must never select an asset or open the preview rig.
export function PlayDiagnostics({ bridge }: { bridge: EngineBridge }) {
  const [open, setOpen] = useState(false);
  const [frozen, freeze] = useState(false);
  const [frames, setFrames] = useState<Instance[][]>([]);
  const [index, setIndex] = useState(0);
  const [entity, choose] = useState("");
  const [error, setError] = useState("");
  const instances = frames[frozen ? index : frames.length - 1] ?? [];
  const current = instances.find(item => item.entity === entity) ?? instances[0];
  const source = useGraphDocuments(docs => current && docs[current.graph]?.saved);
  useEffect(() => {
    if (!open || frozen || !bridge.animationGraph) return;
    const sample = () => {
      try {
        const items = bridge.animationGraph!({ op: "inspect" });
        setFrames(old => [...old.slice(-79), items]);
        setError("");
      } catch (err) {
        setError(String(err));
      }
    };
    sample();
    const timer = window.setInterval(sample, 125);
    return () => clearInterval(timer);
  }, [open, frozen, bridge]);
  return <div className="ag-play">
    <button id="animation-inspect" aria-expanded={open} onClick={() => setOpen(!open)}>动画实例 {open ? "▴" : "▾"}</button>
    {open && <aside aria-label="Play 动画实例">
      <div className="ag-row">
        <strong>Play · {instances.length} 个角色</strong>
        <button onClick={() => { setIndex(frames.length - 1); freeze(!frozen); }} disabled={!frames.length}>
          {frozen ? "实时" : "暂停回看"}
        </button>
      </div>
      {frozen && <input type="range" aria-label="诊断历史" min={0} max={frames.length - 1} value={index}
        onChange={e => setIndex(+e.target.value)} />}
      {error ? <p role="alert">{error}</p> : !current ? <p>当前 Play 世界没有角色动画实例</p> : <>
        <select aria-label="选择动画实例" value={current.entity} onChange={e => choose(e.target.value)}>
          {instances.map(item => <option key={item.entity} value={item.entity}>{item.name || "角色"} · {item.entity}</option>)}
        </select>
        <p>动画图　{current.graph}</p>
        {current.error && <p role="alert">{current.error}</p>}
        {current.snapshot ? <Diagnostics frame={current.snapshot} source={source} /> : !current.error && <p>正在绑定骨架和片段…</p>}
      </>}
    </aside>}
  </div>;
}
