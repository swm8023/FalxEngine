import React, { useEffect, useRef, useState, useSyncExternalStore } from "react";
import { useEditorStore } from "@/core/editorStore";
import type { EnvironmentSettings, PreviewInput, VolumeBridge, VolumeState, VolumeWorld } from "@/core/volume";
import { initialEnvironment, previewStep, weatherInput } from "@/core/volumeAuthoring";
import { Numeric } from "./ValueEditor";

type Send = (input: PreviewInput) => void;
type Weights = Record<string, number>;

export function WeightsDisplay({ weights }: { weights: Weights | null }) {
  return <span className="vol-weights">{weights ? Object.entries(weights).map(([key, weight]) =>
    <span key={key} title={String(weight)}>{key} <b>{Number((100 * weight).toFixed(3))}%</b></span>) : "等待天气快照"}</span>;
}

function Weather({ state, send }: { state: VolumeState; send: Send }) {
  const [rows, setRows] = useState(() => Object.entries(state.target));
  const [seconds, setSeconds] = useState(0);
  const [name, setName] = useState("");
  const [error, setError] = useState("");
  function preview(next: [string, number][]) {
    setRows(next);
    try {
      send(weatherInput(next, seconds));
      setError("");
    } catch (e) { setError((e as Error).message); }
  }
  return <div className="vol-box">
    <div className="vol-row">
      <strong>天气目标</strong>
      <label>过渡秒数<Numeric label="过渡秒数" min={0} value={seconds} onChange={setSeconds} /></label>
      <button className="btn xs" onClick={() => preview(rows)}>预览天气</button>
      <small>权重由 World 归一化。非零过渡需播放预览。</small>
    </div>
    {rows.map(([key, weight], i) => {
      function change(n: number) {
        const next = rows.slice();
        next[i] = [key, n];
        preview(next);
      }
      return <div key={key} className="vol-row">
        <strong>{key}</strong>
        <input type="range" min={0} max={Math.max(1, weight || 0)} step={0.01} aria-label={key + " 权重滑块"}
          value={weight || 0} onChange={e => change(e.target.valueAsNumber)} />
        <Numeric label={key + " 天气权重"} value={weight} min={0} onChange={change} />
        <button className="btn ghost xs" aria-label={"移除天气 " + key} onClick={() => preview(rows.filter((_, j) => j !== i))}>移除</button>
      </div>;
    })}
    <form className="vol-row" onSubmit={e => {
      e.preventDefault();
      if (!name.trim() || rows.some(([key]) => key === name)) return setError("天气键不能为空或重复");
      setRows([...rows, [name, 0]]);
      setName("");
      setError("");
    }}>
      <input aria-label="新天气键" placeholder="天气键，如 rain" value={name} onChange={e => setName(e.target.value)} />
      <button type="submit" className="btn xs">＋ 添加天气</button>
    </form>
    {error && <div role="alert">{error}</div>}
    {state.progress < 1 && <div className="vol-row">
      <progress max={1} value={state.progress} /> 过渡目标 <WeightsDisplay weights={state.target} />
    </div>}
  </div>;
}

const noSubscribe = () => () => {};
const noSnapshot = () => 0;
function InitialSettings({ api, state }: { api: VolumeBridge; state: VolumeState }) {
  const maps = useEditorStore(s => s.bridge?.maps);
  const readOnly = useEditorStore(s => s.isReadOnly);
  const selected = useEditorStore(s => s.snapshot.scene?.entities.find(e => e.id === s.selectedEntityId));
  useSyncExternalStore(maps?.listen ?? noSubscribe, maps?.snapshot ?? noSnapshot);
  useEffect(() => maps?.watch("tools"), [maps]);
  const entity = maps ? maps.selectedEntity : selected;
  const current = entity?.components?.["falx.environment_settings"] as Partial<EnvironmentSettings> | undefined;
  const [key, setKey] = useState<string>();
  const [paused, setPaused] = useState<boolean>();
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");
  const [notice, setNotice] = useState("");
  useEffect(() => {
    setKey(undefined); setPaused(undefined); setNotice(""); setError("");
  }, [entity?.id]);
  const defaultKey = key ?? current?.default_weather ?? "default";
  const startPaused = paused ?? current?.paused ?? false;
  async function write() {
    if (!entity) return;
    setBusy(true);
    setNotice(""); setError("");
    try {
      const latest = api.state({ world: 1, instance: state.instance });
      await api.scene(initialEnvironment([entity.id], latest, defaultKey, startPaused));
      setKey(undefined); setPaused(undefined);
      setNotice("已更新实体 " + entity.id + " 的初始设置，可撤销");
    } catch (e) { setError(String(e)); }
    finally { setBusy(false); }
  }
  return <details className="vol-box">
    <summary>场景初始设置 · 仅显式写入</summary>
    <p>每个源场景可在一个本层实体上存放初值。写入使用当前已发布的时刻、倍速和天气权重。</p>
    {!entity ? <small>在层级中选中已挂载的本层实体。</small> : <>
      <div className="vol-row">
        <strong>{entity.name} · #{entity.id}</strong>
        {current ? <small>初值 {current.hour} h · {current.speed}× · {current.default_weather} · {JSON.stringify(current.weights)}</small>
          : <small>将添加初始设置组件</small>}
      </div>
      <div className="vol-row">
        <label>默认天气<input value={defaultKey} aria-label="初始默认天气" onChange={e => setKey(e.target.value)} /></label>
        <label><input type="checkbox" checked={startPaused} onChange={e => setPaused(e.target.checked)} />启动时暂停</label>
        <button className="btn xs" disabled={readOnly || busy || !state.weights} onClick={write}>将预览写入场景初值</button>
      </div>
      {notice && <div role="status">{notice}</div>}
      {error && <div role="alert">{error}</div>}
    </>}
  </details>;
}

export function Timeline({ api, world, state, expanded }: {
  api: VolumeBridge; world: VolumeWorld; state: VolumeState; expanded: boolean;
}) {
  const editing = useEditorStore(s => s.playStatus === "editing");
  const [running, setRunning] = useState(false);
  const [error, setError] = useState("");
  const [scrub, setScrub] = useState<number>();
  const seek = useRef(false);
  const canPreview = editing && world.world === 1 && world.active && !world.play;
  const instance = world.instance;
  function send(input: PreviewInput) {
    try {
      api.preview(input, instance);
      setError("");
    } catch (e) { setError(String(e)); setRunning(false); }
  }
  useEffect(() => {
    if (!canPreview) { setRunning(false); return; }
    if (!running) return;
    let previous = performance.now();
    let handle: number;
    const tick = (now: number) => {
      if (useEditorStore.getState().playStatus !== "editing") return;
      const input = previewStep(world, instance, Math.max(0, now - previous) / 1000);
      previous = now;
      if (input && !seek.current) send(input);
      handle = requestAnimationFrame(tick);
    };
    handle = requestAnimationFrame(tick);
    return () => cancelAnimationFrame(handle);
  }, [api, canPreview, instance, running]);
  const hour = scrub ?? state.hour;
  return <>
    <div className="vol-row vol-clock">
      <strong title="World 已发布时刻">{hour.toFixed(4)} h</strong>
      {canPreview ? <>
        <button className="btn xs" onClick={() => {
          send({ paused: running }); setRunning(!running);
        }}>{running ? "暂停预览" : "播放预览"}</button>
        <label>时刻<Numeric label="预览时刻" value={Number(hour.toFixed(6))} onChange={h => {
          if (Number.isFinite(h)) send({ hour: h });
        }} /></label>
        <label>倍速<Numeric label="预览倍速" value={state.speed} onChange={speed => {
          if (Number.isFinite(speed)) send({ speed });
        }} /></label>
        <button className="btn xs ghost" onClick={() => send({ speed: 3600 })}>3600×</button>
        {!state.ready && <button className="btn xs" onClick={() => send({ retry: true })}>重试加载</button>}
      </> : <small>只读 · {world.play ? "Play" : "非活动编辑 World"} · {state.speed}× {state.paused && "暂停"}</small>}
      <WeightsDisplay weights={state.weights} />
    </div>
    {error && <div role="alert">{error}</div>}
    {canPreview && <div className="vol-slider">
      <input type="range" aria-label="TOD 时间轴滑块" min={0} max={23.999} step={0.001} value={hour}
        onPointerDown={e => { seek.current = true; e.currentTarget.setPointerCapture(e.pointerId); }}
        onLostPointerCapture={() => { seek.current = false; setScrub(undefined); }}
        onChange={e => {
          const hour = e.target.valueAsNumber;
          if (seek.current) setScrub(hour);
          send({ hour, step: 0 });
        }} />
      {expanded && <div>{["00", "06", "12", "18", "24"].map(t => <span key={t}>{t}</span>)}</div>}
    </div>}
    {expanded && canPreview && <>
      <small>仅预览 · 拖动时刻不推进模拟，负倍速可倒放。进入 Play 后编辑预览停止推进。</small>
      <Weather state={state} send={send} />
      <InitialSettings api={api} state={state} />
    </>}
    {expanded && state.diagnostics.map((d, i) => <div key={i} role="alert">{d}</div>)}
  </>;
}
