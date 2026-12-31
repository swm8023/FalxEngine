import React, { useLayoutEffect, useRef, useState } from "react";
import {
  clamp, duration, retime, sortTrack, unique, type Action, type Clip, type GraphSource, type Handle, type Pair,
} from "@/core/animationGraph";
import { NumberField, Pick, Remove, TextField, Vector, type EditorProps } from "./Fields";
import { CurveGraphEditor } from "./CurveGraphEditor";

type Lane = "markers" | "events" | "motion" | "sections" | "cancel" | number;
type Selection = { lane: Lane; index: number };
type Coordinates = { time: number; end?: number | null };
type Point = Coordinates & { label: string; value?: number };
type Drag = Selection & {
  handle: Handle; anchor: number; pointer: number; original: Point;
  scale: [number, number]; startY: number; moved: boolean;
};
type Props = EditorProps & {
  clipIndex: number; actionIndex: number; segmentIndex?: number; time: number; seek: (seconds: number) => void;
  morphNames?: string[]; readOnly?: boolean;
};
const lanes = { markers: "同步标记", events: "事件", motion: "根运动", sections: "分段", cancel: "取消窗" };

function points(clip: Clip, action: Action | undefined, lane: Lane): Point[] {
  switch (lane) {
    case "events": return clip.events.map(e => ({ time: e.time, end: e.end, label: e.name }));
    case "motion": return clip.motion.map(key => ({ time: key.time, label: "根运动" }));
    case "markers": return clip.markers.map(m => ({ time: m.time, label: m.name }));
    case "sections": return action?.sections.map(m => ({ time: m.time, label: m.name })) ?? [];
    case "cancel": return action?.cancel.map(([time, end]) => ({ time, end, label: "可取消" })) ?? [];
    default: return clip.curves[lane]?.keys.map(([time, value]) => ({ time, value, label: String(+value.toFixed(3)) })) ?? [];
  }
}

// Return the new index after crossing a neighbor, so the same handle remains
// selected throughout a drag. Notifications retain their source index.
function place(clip: Clip, action: Action, { lane, index }: Selection, next: Coordinates, value?: number) {
  if (typeof lane === "number") {
    const keys = clip.curves[lane].keys;
    keys[index] = [next.time, value ?? keys[index][1]];
    return sortTrack(keys, keys[index]);
  }
  if (lane === "cancel") {
    action.cancel[index] = [next.time, next.end!];
    return sortTrack(action.cancel, action.cancel[index]);
  }
  if (lane === "events") {
    Object.assign(clip.events[index], next);
    return index;
  }
  const track = lane === "sections" ? action.sections : clip[lane];
  const key = track[index];
  key.time = next.time;
  return sortTrack<{ time: number }>(track, key);
}

function Payload({ value, change }: { value: unknown; change: (v: unknown) => void }) {
  const [draft, setDraft] = useState<string>();
  let invalid = false;
  if (draft !== undefined) {
    try { JSON.parse(draft); } catch { invalid = true; }
  }
  return <label className="ag-field">载荷
    <input aria-label="事件载荷 JSON" placeholder="JSON" value={draft ?? JSON.stringify(value)} aria-invalid={invalid}
      onChange={e => setDraft(e.target.value)} onKeyDown={e => { if (e.key === "Enter") e.currentTarget.blur(); }}
      onBlur={() => {
        if (draft !== undefined && !invalid) change(JSON.parse(draft));
        setDraft(undefined);
      }} />
    {invalid && <small role="alert">JSON 无效，失焦恢复</small>}
  </label>;
}

export function Timeline({ source, edit, clipIndex, actionIndex, segmentIndex = 0, time, seek, morphNames = [], readOnly = false }: Props) {
  const [selection, select] = useState<Selection>();
  const [snap, setSnap] = useState(false);
  const [zoom, setZoom] = useState(1);
  const [showCurveGraph, setShowCurveGraph] = useState(false);
  const curveDragGroups = useRef(new Map<string, object>());
  const drag = useRef<Drag | null>(null);
  const tracksRef = useRef<HTMLDivElement>(null);
  useLayoutEffect(() => {
    const box = tracksRef.current;
    const active = box?.querySelector('.ag-track [aria-pressed="true"]');
    if (!box || !active || drag.current) return;
    const row = active.getBoundingClientRect();
    const view = box.getBoundingClientRect();
    if (row.top < view.top + 25) box.scrollTop += row.top - view.top - 25;
    else if (row.bottom > view.bottom - 8) box.scrollTop += row.bottom - view.bottom + 8;
    if (row.left < view.left + 99 || row.left > view.right - 12) box.scrollLeft += row.left - view.left - 115;
  }, [selection, zoom]);
  const clip = source.clips[clipIndex];
  const length = duration(clip);
  function track(graph: GraphSource) {
    const action = graph.actions[actionIndex];
    const part = action?.segments?.[segmentIndex - 1];
    // Keep the original window array so drag/reorder operates on this segment.
    return part ? { ...action, name: part.name, cancel: part.cancel, sections: [] } : action;
  }
  const action = track(source);
  if (!clip || length <= 0)
    return <section className="ag-timeline ag-empty">添加片段并设置有效的起止时间，即可编辑时间轴。</section>;
  const position = (t: number) => clamp(t / length, 0, 1) * 100 + "%";
  const cursor = clamp(time, 0, length);
  const quantize = (t: number) => clamp(snap ? Math.round(t * 60) / 60 : +t.toFixed(6), 0, length);
  const tracks: Lane[] = ["markers", "events", ...clip.curves.map((_, i) => i), "motion"];
  if (action && !segmentIndex) tracks.push("sections");
  if (action) tracks.push("cancel");
  const point = selection && points(clip, action, selection.lane)[selection.index];
  const update = (sel: Selection, range: Coordinates, group?: object, value?: number) => {
    let next = sel.index;
    edit(g => { next = place(g.clips[clipIndex], track(g), sel, range, value); }, group);
    select({ lane: sel.lane, index: next });
    return next;
  };
  function add(lane: Lane, time = cursor, interval = false, value = 0) {
    let index = 0;
    const width = Math.min(0.25, length / 4);
    const start = interval ? Math.min(time, length - width) : time;
    edit(g => {
      const c = g.clips[clipIndex], a = track(g);
      if (lane === "events") {
        index = c.events.length;
        c.events.push({
          name: unique(c.events, interval ? "Window" : "Event"), time: start, end: interval ? start + width : null,
          socket: null, payload: null,
        });
      } else if (lane === "cancel") {
        const window: Pair = [start, start + width];
        a.cancel.push(window);
        index = sortTrack(a.cancel, window);
      } else if (typeof lane === "number") {
        if (!c.curves[lane]) c.curves.push({ name: unique(c.curves, "Curve"), keys: [] });
        const keys = c.curves[lane].keys;
        index = keys.findIndex(k => Math.fround(k[0]) === Math.fround(time));
        if (index < 0) {
          const key: Pair = [time, value];
          keys.push(key);
          index = sortTrack(keys, key);
        }
      } else {
        const track = lane === "sections" ? a.sections : c[lane];
        index = track.findIndex(k => Math.fround(k.time) === Math.fround(time));
        if (index >= 0) return;
        if (lane === "motion") c.motion.push({ time, translation: [0, 0, 0], yaw: 0 });
        else {
          const markers = lane === "sections" ? a.sections : c.markers;
          const reserved = lane === "sections" ? [...markers, ...a.segments ?? [], { name: a.clip }] : markers;
          markers.push({ time, name: unique(reserved, lane === "sections" ? "Section" : "Marker") });
        }
        index = sortTrack<{ time: number }>(track, track.at(-1)!);
      }
    });
    select({ lane, index });
    seek(start);
  }
  function remove({ lane, index }: Selection) {
    edit(g => {
      const c = g.clips[clipIndex];
      if (typeof lane === "number") {
        c.curves[lane].keys.splice(index, 1);
        if (!c.curves[lane].keys.length) c.curves.splice(lane, 1);
      } else if (lane === "sections" || lane === "cancel") track(g)[lane].splice(index, 1);
      else c[lane].splice(index, 1);
    });
    select(undefined);
  }
  const detail = (sel: Selection, p: Point) => {
    const { lane, index } = sel;
    const changeName = (name: string) => edit((g: GraphSource) => {
      const c = g.clips[clipIndex];
      if (lane === "sections") g.actions[actionIndex].sections[index].name = name;
      else if (typeof lane === "number") c.curves[lane].name = name;
      else if (lane === "markers" || lane === "events") c[lane][index].name = name;
    });
    const item = clip.events[index];
    const key = clip.motion[index];
    return <div className="ag-key ag-row">
      {lane !== "motion" && lane !== "cancel" && <TextField label={typeof lane === "number" ? "曲线名" : "名称"}
        value={typeof lane === "number" ? clip.curves[lane].name : p.label} change={changeName} />}
      <NumberField label={p.end == null ? "时间" : "开始"} value={p.time} min={0} max={length}
        change={(v, k) => { update(sel, retime(p, v, length, "start"), k); seek(v); }} />
      {p.end != null && <NumberField label="结束" value={p.end} min={0} max={length}
        change={(v, k) => update(sel, retime(p, v, length, "end"), k)} />}
      {lane === "events" && <>
        <Pick label="挂点" options={source.sockets} empty="无" value={item.socket ?? ""}
          change={v => edit(g => { g.clips[clipIndex].events[index].socket = v || null; })} />
        <Payload value={item.payload} change={v => edit(g => { g.clips[clipIndex].events[index].payload = v; })} />
      </>}
      {lane === "motion" && <>
        <Vector label="位移" value={key.translation}
          change={(i, v, k) => edit(g => { g.clips[clipIndex].motion[index].translation[i] = v; }, k)} />
        <NumberField label="偏航 rad" value={key.yaw}
          change={(v, k) => edit(g => { g.clips[clipIndex].motion[index].yaw = v; }, k)} />
      </>}
      {typeof lane === "number" && <NumberField label="数值" value={p.value!}
        change={(v, k) => update(sel, p, k, v)} />}
      <Remove label="当前关键点" onClick={() => remove(sel)} />
    </div>;
  };
  const relative = (e: React.PointerEvent<HTMLElement> | React.MouseEvent<HTMLElement>) => {
    const r = e.currentTarget.getBoundingClientRect();
    return (e.clientX - r.left) / r.width * length;
  };
  const onMove = (e: React.PointerEvent<HTMLDivElement>) => {
    const d = drag.current;
    if (!d || d.pointer !== e.pointerId || !e.currentTarget.hasPointerCapture(e.pointerId)) return;
    const offset = relative(e) - d.anchor;
    const dy = d.startY - e.clientY;
    if (!d.moved && Math.abs(offset / length * e.currentTarget.clientWidth) < 2 && Math.abs(dy) < 2) return;
    d.moved = true;
    const target = quantize((d.handle === "end" ? d.original.end! : d.original.time) + offset);
    const next = retime(d.original, target, length, d.handle);
    const value = d.original.value == null ? undefined
      : +(d.original.value + dy / e.currentTarget.clientHeight * (d.scale[1] - d.scale[0])).toFixed(4);
    d.index = update(d, next, d, value);
    seek(d.handle === "end" ? next.end! : next.time);
  };
  const renderLane = (lane: Lane) => {
    const entries = points(clip, action, lane);
    const curve = typeof lane === "number";
    const label = curve ? clip.curves[lane].name : lanes[lane];
    const values = entries.map(p => p.value ?? 0);
    const low = Math.min(0, ...values), high = Math.max(1, ...values);
    const y = (v: number) => 10 + 80 * (high - v) / (high - low);
    return <div className="ag-lane" key={lane} data-lane={curve ? "curve" : lane}>
      <button className="ag-lane-name" onClick={() => add(lane, cursor, lane === "cancel")}
        title={label + " · 在游标处添加"} aria-label={"在游标处添加" + label}>＋ {label}</button>
      <div className="ag-track" onPointerMove={onMove}
        onPointerDown={e => {
          if ((e.target as Element).closest("button")) return;
          select(undefined);
          seek(quantize(relative(e)));
        }}
        onLostPointerCapture={() => { drag.current = null; }}
        onDoubleClick={e => {
          if ((e.target as Element).closest("button")) return;
          const box = e.currentTarget.getBoundingClientRect();
          const v = high - (high - low) * ((e.clientY - box.top) / box.height - 0.1) / 0.8;
          add(lane, quantize(relative(e)), lane === "cancel" || (lane === "events" && e.shiftKey), +v.toFixed(3));
        }}>
        {curve && <svg viewBox="0 0 100 100" preserveAspectRatio="none">
          <polyline points={entries.map(p => p.time / length * 100 + "," + y(p.value!)).join(" ")}
            fill="none" stroke="currentColor" strokeWidth="1.4" vectorEffect="non-scaling-stroke" />
        </svg>}
        {entries.map((p, i) => <button key={i} className={p.end != null ? "ag-window" : "ag-point"}
          aria-pressed={selection?.lane === lane && selection.index === i}
          aria-label={label + " · " + p.label} title={p.label + " · " + p.time.toFixed(3) + " s"}
          style={{ left: position(p.time), width: p.end != null ? position(p.end - p.time) : undefined,
            top: curve ? y(p.value!) + "%" : undefined }}
          onClick={e => { if (!e.detail) { select({ lane, index: i }); seek(p.time); } }}
          onKeyDown={e => {
            const sel = { lane, index: i };
            if (e.key === "Delete") { e.stopPropagation(); remove(sel); }
            if (e.key !== "ArrowLeft" && e.key !== "ArrowRight") return;
            e.preventDefault();
            const next = retime(p, p.time + (e.key === "ArrowLeft" ? -1 : 1) / 60, length, "move");
            update(sel, next);
            seek(next.time);
          }}
          onPointerDown={e => {
            if (e.button !== 0) return;
            const row = e.currentTarget.parentElement!;
            const r = row.getBoundingClientRect();
            const handle = (e.target as HTMLElement).dataset.handle as Handle || "move";
            row.setPointerCapture(e.pointerId);
            drag.current = { lane, index: i, original: p, handle, pointer: e.pointerId, moved: false,
              anchor: (e.clientX - r.left) / r.width * length, scale: [low, high], startY: e.clientY };
            select({ lane, index: i });
            seek(handle === "end" ? p.end! : p.time);
          }}>
          {p.end != null && <i data-handle="start" />}
          <span>{p.label}</span>
          {p.end != null && <i data-handle="end" />}
        </button>)}
        <i className="ag-cursor" style={{ left: position(cursor) }} />
      </div>
    </div>;
  };
  const ticks = 6 * zoom;
  return <section className="ag-timeline" aria-label="片段时间轴">
    <div className="ag-tools">
      <strong title={clip.name}>{clip.name}</strong>
      <span>{cursor.toFixed(3)} / {length.toFixed(3)} s</span>
      <button onClick={() => add("markers")}>＋ 标记</button>
      <button onClick={() => add("events")}>＋ 点事件</button>
      <button onClick={() => add("events", cursor, true)}>＋ 区间</button>
      <button onClick={() => add(clip.curves.length)}>＋ 曲线</button>
      <button type="button" aria-pressed={showCurveGraph}
        title="展开多曲线贝塞尔曲线图与 CurveBinding 映射编辑器"
        onClick={() => setShowCurveGraph(v => !v)}>曲线图</button>
      <button onClick={() => add("motion")}>＋ 位移</button>
      {action && <>
        <strong>{action.name}</strong>
        {!segmentIndex && <button onClick={() => add("sections")}>＋ 分段</button>}
        <button onClick={() => add("cancel", cursor, true)}>＋ 取消窗</button>
      </>}
      <label className="ag-check"><input type="checkbox" checked={snap} onChange={e => setSnap(e.target.checked)} />吸附 60 帧</label>
      <select aria-label="时间轴缩放" value={zoom} onChange={e => setZoom(+e.target.value)}>
        {[1, 2, 4, 8].map(z => <option key={z} value={z}>{z}×</option>)}
      </select>
    </div>
    <div className="ag-tracks" ref={tracksRef}>
      <div style={{ width: zoom * 100 + "%" }}>
        <div className="ag-lane ag-ruler">
          <span className="ag-lane-name">相对秒</span>
          <div className="ag-track" onPointerDown={e => {
            e.currentTarget.setPointerCapture(e.pointerId);
            seek(quantize(relative(e)));
          }} onPointerMove={e => { if (e.currentTarget.hasPointerCapture(e.pointerId)) seek(quantize(relative(e))); }}>
            {Array.from({ length: ticks + 1 }, (_, i) =>
              <span key={i} style={{ left: i * 100 / ticks + "%" }}>{(length * i / ticks).toFixed(2)}</span>)}
            <i className="ag-cursor" style={{ left: position(cursor) }} />
          </div>
        </div>
        {tracks.map(renderLane)}
      </div>
    </div>
    {showCurveGraph && (
      <CurveGraphEditor
        curves={clip.curves}
        bindings={source.curve_bindings ?? []}
        duration={length}
        cursor={cursor}
        parameters={source.parameters.map(p => p.name)}
        ikNames={(source.ik ?? []).map(c => c.name)}
        morphNames={morphNames}
        readOnly={readOnly}
        onUpdateCurve={(curveIdx, nextKeys, token) => {
          let group: object | undefined;
          if (token) {
            group = curveDragGroups.current.get(token);
            if (!group) {
              group = {};
              curveDragGroups.current.set(token, group);
            }
          }
          edit(g => {
            if (g.clips[clipIndex]?.curves[curveIdx]) {
              g.clips[clipIndex].curves[curveIdx].keys = nextKeys;
            }
          }, group);
        }}
        onAddCurve={(name) => edit(g => {
          const c = g.clips[clipIndex];
          if (c) c.curves.push({ name: unique(c.curves, name || "Curve"), keys: [[0, 0], [length, 1]] });
        })}
        onRemoveCurve={(curveIdx) => edit(g => {
          g.clips[clipIndex]?.curves.splice(curveIdx, 1);
        })}
        onUpdateBindings={(nextBindings) => edit(g => {
          g.curve_bindings = nextBindings;
        })}
        onScrubTime={seek}
      />
    )}
    {selection && point ? detail(selection, point) : <p>拖动标尺回看片段 · 双击轨道添加 · 拖动关键点或区间两端调整时间 · 曲线可上下拖动</p>}
  </section>;
}
