import React, { useEffect, useRef, useState } from "react";
import type { EngineBridge } from "@/core/engineBridge";
import type { Budget, BudgetSettings, GraphSource, Instance, Snapshot } from "@/core/animationGraph";
import { useGraphDocuments } from "@/core/animationDocuments";
import { PoseHistory } from "./PoseHistory";

const percent = (n: number) => (n * 100).toFixed(1) + "%";
const coords = (values: number[]) => values.map(n => n.toFixed(3)).join("  ");
const degrees = (radians: number) => (radians * 180 / Math.PI).toFixed(2) + "°";
const lengthText = (n: number) => n !== 0 && Math.abs(n) < 0.0001 ? n.toExponential(2) : n.toFixed(4);

function MotionQuality({ frame, source }: { frame: Snapshot; source?: GraphSource }) {
  const q = frame.quality;
  if (!q) return null;
  const history = frame.tick == null && source?.pose_graph?.nodes.some(n => n.kind === "inertial" || n.kind === "ground");
  const reused = frame.last_solved_tick != null && frame.last_solved_tick !== frame.tick;
  const metrics = [
    ["锁脚数量", String(q.locked), "当前锁定在地面的支撑脚数量"],
    ["支撑脚滑移", lengthText(q.slip), "连续锁定期间，相邻两次求解间最大的水平位移"],
    ["骨盆修正", lengthText(q.pelvis), "骨盆为适应地面高度所作的垂直修正"],
    ["手部误差", lengthText(q.hand_error), "动态双骨 IK 末端到目标的最大距离"],
    ["关节跳变", q.joint_delta_deg.toFixed(2) + "°", "相邻求解间最大的关节局部旋转角"],
    ["惯性残留", percent(q.inertia), "过渡中尚未衰减的惯性强度"],
    ["步幅倍率", q.stride.toFixed(3) + "×", "沿行进方向的步幅缩放比例"],
    ["偏航修正", degrees(q.yaw), q.yaw.toFixed(4) + " rad"],
  ];
  return <details className="ag-pose-trace" aria-label="运动质量" open>
    <summary>运动质量{reused && " · 复用第 " + frame.last_solved_tick + " 步姿态"}</summary>
    {history && <p>平地 Y = 0 · 60 Hz 重建 · 最长 10 秒</p>}
    <dl className="ag-summary" style={{ gridTemplateColumns: "repeat(2, minmax(0, 1fr))", margin: "4px 0" }}>
      {metrics.map(([label, value, hint]) => <div key={label} title={hint} style={{ display: "block" }}>
        <dt><span>{label}</span></dt>
        <dd style={{ margin: 0, overflowWrap: "anywhere" }}><code>{value}</code></dd>
      </div>)}
    </dl>
    <p>长度使用模型或场景单位。</p>
  </details>;
}

function RootDeviation({ motion, actual }: Pick<Snapshot, "motion" | "actual">) {
  if (!actual) return null;
  const [x, , z] = motion.translation;
  const distance = Math.hypot(actual.translation[0] - x, actual.translation[2] - z);
  const yaw = actual.yaw - motion.yaw;
  return <code title="本步实际运动与意图的距离差和最小偏航角差">
    平面位移差　{lengthText(distance)}　偏航差　{degrees(Math.abs(Math.atan2(Math.sin(yaw), Math.cos(yaw))))}
  </code>;
}

export function Diagnostics({ frame, source }: { frame: Snapshot; source?: GraphSource }) {
  const { graph, actions, motion, events, pose_graph: pose } = frame;
  const transition = graph.transition;
  const sockets = Object.entries(frame.sockets);
  return <div className="ag-diagnostics">
    <div className="ag-summary">
      <div><span>状态</span><strong>{graph.path?.join(" / ") || graph.state}</strong><code>{percent(graph.phase)}</code></div>
      <div><span>主片段</span><strong>{graph.leader}</strong><code>{graph.time.toFixed(3)} s</code></div>
      {graph.marker && <div><span>同步标记</span><strong>{graph.marker}</strong></div>}
      {transition && <div><span>转移</span><strong>{transition.from} → {transition.to}</strong><code>{percent(transition.progress)}</code></div>}
    </div>
    <MotionQuality frame={frame} source={source} />
    {pose && <details className="ag-pose-trace">
      <summary>姿态图 · 执行 {pose.nodes.filter(n => n.active).length}/{pose.nodes.length} · 缓存 {pose.buffers}</summary>
      {pose.nodes.map(n => <div className="ag-row" key={n.id} data-step={n.id}>
        <strong>{n.id}</strong><code>{n.active ? percent(n.weight) : "跳过"}</code>
      </div>)}
    </details>}
    <h4>{pose ? "状态机与动作采样" : "实时权重"}</h4>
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
      <span>{a.clip}　{a.segment}　{a.section}　{a.cancel_window && "可取消"}</span>
      {a.segment_time != null && <code>第 {(a.segment_index ?? 0) + 1} 段 · {a.segment_time.toFixed(3)} s</code>}
    </div>)}
    <div className="ag-row"><h4>事件</h4><span>{events.length} 条 · {actions.windows.length} 个活动区间</span></div>
    {events.map((e, i) => <div className="ag-row" key={i}>
      <strong>{source?.clips[e.clip]?.events[e.notify]?.name ?? "#" + e.clip + "." + e.notify}</strong>
      <span>{e.edge} · 循环 {e.cycle}</span><code>+{e.offset.toFixed(4)} s</code>
      {e.socket && <code>事件挂点　{coords(e.socket.slice(12, 15))}</code>}
    </div>)}
    {actions.markers.map((m, i) => <div key={i}>◆ {m.name} · +{m.offset.toFixed(3)} s</div>)}
    <h4>根运动</h4>
    <code>意图　{coords(motion.translation)}　{motion.yaw.toFixed(3)} rad</code>
    {frame.actual && <code>实际　{coords(frame.actual.translation)}　{frame.actual.yaw.toFixed(3)} rad</code>}
    <RootDeviation motion={motion} actual={frame.actual} />
    {!!sockets.length && <details open>
      <summary>挂点 · 模型空间 ({sockets.length})</summary>
      {sockets.map(([name, matrix]) => <div className="ag-row" key={name}>
        <strong>{name}</strong><code>{coords(matrix.slice(12, 15))}</code>
      </div>)}
    </details>}
    {frame.ik && <p>瞄准 {frame.ik.aim} · 肢体 IK {frame.ik.limbs}</p>}
    <RawFrame frame={frame} />
  </div>;
}

function RawFrame({ frame }: { frame: Snapshot }) {
  const [open, show] = useState(false);
  return <details onToggle={e => show(e.currentTarget.open)}><summary>完整快照</summary>
    {open && <pre>{JSON.stringify(frame, null, 2)}</pre>}
  </details>;
}

function BudgetControls({ budget, apply }: { budget: Budget; apply: (value: BudgetSettings) => void }) {
  return <details className="ag-quota">
    <summary>本帧求解 {budget.solved} · 活动 {budget.active} · 事件补采 {budget.event_solves}</summary>
    <p>{budget.bones} 根骨骼 · {budget.tracks} 条轨道。配额仅限当前 Play 的普通视觉求解，留空为不限。</p>
    <form className="ag-row" onSubmit={e => {
      e.preventDefault();
      const data = new FormData(e.currentTarget);
      const quota = data.get("quota");
      apply({ max_visual_solves: quota ? Number(quota) : null, hidden_stride: Number(data.get("stride")) });
    }}>
      <label>每帧配额 <input name="quota" type="number" min={0} max={4294967295} placeholder="不限"
        defaultValue={budget.max_visual_solves ?? ""} /></label>
      <label>隐藏间隔 <input required name="stride" type="number" min={1} max={4294967295}
        defaultValue={budget.hidden_stride} /></label>
      <button type="submit">应用配额</button>
    </form>
    <p>当前配额 {budget.max_visual_solves ?? "不限"} · 隐藏间隔 {budget.hidden_stride} 步</p>
  </details>;
}

// A read-only overlay on the running scene. Activating an asset tab would
// stop Play, so inspection must never select an asset or open the preview rig.
export function PlayDiagnostics({ bridge }: { bridge: EngineBridge }) {
  const [open, setOpen] = useState(false);
  const [frozen, freeze] = useState(false);
  const [instances, setInstances] = useState<Instance[]>([]);
  const [frames, setFrames] = useState<Snapshot[]>([]);
  const [index, setIndex] = useState(0);
  const [entity, choose] = useState("");
  const [error, setError] = useState("");
  const pending = useRef<BudgetSettings | undefined>(undefined);
  const current = instances.find(item => item.entity === entity) ?? instances[0];
  const frame = frozen ? frames[index] : current?.snapshot;
  const source = useGraphDocuments(docs => current && docs[current.graph]?.saved);
  useEffect(() => {
    if (!open || frozen || !bridge.animationGraph) return;
    const sample = () => {
      try {
        const items = bridge.animationGraph!({ op: "inspect", entity: entity || undefined, budget: pending.current });
        pending.current = undefined;
        setInstances(items);
        const active = items.find(item => item.entity === entity) ?? items[0];
        if (active?.entity !== entity) {
          choose(active?.entity ?? "");
          setFrames([]);
        }
        const latest = active?.snapshot;
        if (latest) setFrames(old => {
          const last = old.at(-1);
          const reset = last?.version !== latest.version || last?.uid !== latest.uid ||
            (last?.tick != null && latest.tick != null && last.tick > latest.tick);
          const next = reset ? [] : [...old];
          // Extra ticks arrive as a batch. The last inspection snapshot can
          // contain all events in the batch, so prefer the per-tick copy.
          for (const s of [...active.history ?? [], latest]) {
            if (s.tick == null || s.tick !== next.at(-1)?.tick) next.push(s);
          }
          return next.slice(-180);
        });
        setError("");
      } catch (err) {
        setError(String(err));
      }
    };
    sample();
    const timer = window.setInterval(sample, 125);
    return () => clearInterval(timer);
  }, [open, frozen, bridge, entity]);
  return <div className="ag-play">
    <button id="animation-inspect" aria-expanded={open} onClick={() => {
      setOpen(!open); freeze(false); setFrames([]); setInstances([]);
    }}>动画实例 {open ? "▴" : "▾"}</button>
    {open && <aside aria-label="Play 动画实例">
      <div className="ag-row">
        <strong>Play · {instances.length} 个角色</strong>
        <button onClick={() => { setIndex(Math.max(0, frames.length - 1)); freeze(!frozen); }} disabled={!instances.length}>
          {frozen ? "实时" : "暂停回看"}
        </button>
      </div>
      {frozen && <>
        <input type="range" aria-label="诊断历史" min={0} max={Math.max(0, frames.length - 1)} value={index}
          onChange={e => setIndex(+e.target.value)} />
        <div className="ag-row">
          <button disabled={index <= 0} onClick={() => setIndex(index - 1)}>上一帧</button>
          <output>{frames.length ? index + 1 : 0} / {frames.length}</output>
          <button disabled={index + 1 >= frames.length} onClick={() => setIndex(index + 1)}>下一帧</button>
          {frame?.tick != null && <code>步 {frame.tick}</code>}
        </div>
      </>}
      {error ? <p role="alert">{error}</p> : !current ? <p>当前 Play 世界没有角色动画实例</p> : <>
        <select aria-label="选择动画实例" value={current.entity} onChange={e => {
          choose(e.target.value); freeze(false); setFrames([]);
        }}>
          {instances.map(item => <option key={item.entity} value={item.entity}>{item.name || "角色"} · {item.entity}</option>)}
        </select>
        <p>动画图　{current.graph}</p>
        {current.budget && !frozen && <BudgetControls budget={current.budget} apply={value => { pending.current = value; }} />}
        {current.error && <p role="alert">{current.error}</p>}
        {frame?.error && <p role="alert">{frame.error}</p>}
        {frame ? <>
          <PoseHistory frame={frame} history={frozen ? frames.slice(0, index + 1) : frames} />
          <Diagnostics frame={frame} source={source} />
        </> : !current.error && <p>正在绑定骨架和片段…</p>}
      </>}
    </aside>}
  </div>;
}
