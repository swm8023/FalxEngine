import React, { useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState } from "react";
import { Icon } from "@/components/Icon";
import type { EngineBridge } from "@/core/engineBridge";
import { useEditorStore } from "@/core/editorStore";
import { useConsoleStore } from "@/core/consoleStore";
import { useWorkbenchStore } from "@/core/workbenchStore";
import { editGraph, graphHistory, saveGraph, useGraphDocuments, type Edit } from "@/core/animationDocuments";
import {
  clamp, duration, handoffTime, prepareRig, previewCycle, previewInputs, soloClip, wrapPreview,
  type Inputs, type PreviewCycle, type PreviewSample, type Snapshot,
} from "@/core/animationGraph";
import { ClipEditor } from "./ClipEditor";
import { Parameters, StateEditor } from "./StateEditor";
import { GraphCanvas } from "./GraphCanvas";
import { PoseGraph } from "./PoseGraph";
import { IKEditor } from "./IKEditor";
import { playbackTime } from "@/core/animationMontage";
import { Actions, Layers, Sockets } from "./LayerEditor";
import { Timeline } from "./Timeline";
import { Diagnostics } from "./Diagnostics";
import { NumberField, TypedValue } from "./Fields";
import "@/styles/animation.css";

type Binding = Awaited<ReturnType<typeof prepareRig>>;
type Props = { uid: string; bridge: EngineBridge };
const tabs = ["片段", "姿态图", "节点", "状态", "参数", "分层", "动作", "挂点", "IK"] as const;
type Tab = (typeof tabs)[number];
const errorText = (err: unknown) => err instanceof Error ? err.message : String(err);
const step = 1 / 60;

function useBinding({ bridge, uid }: Props, skeleton: string, clips: string, reload: number) {
  const [binding, setBinding] = useState<Binding>();
  const [error, setError] = useState("");
  const [catalog, setCatalog] = useState(false);
  useEffect(() => {
    let live = true;
    setCatalog(false);
    setError("");
    void (async () => {
      try {
        await bridge.queryAssets?.("", "", "Mesh,AnimationClip");
        if (!live) return;
        useEditorStore.getState().syncFromBridge();
        setCatalog(true);
      } catch (e) {
        if (live) setError(errorText(e));
      }
    })();
    return () => { live = false; };
  }, [bridge, reload]);
  useEffect(() => {
    let live = true;
    setBinding(undefined);
    if (!catalog) return;
    setError("");
    if (!skeleton) return;
    const active = () => {
      const state = useEditorStore.getState();
      return live && state.bridge === bridge && state.playStatus === "editing" && state.activeTabId === "animation:" + uid;
    };
    void prepareRig(bridge, skeleton, clips.split(","), active).then(result => {
      if (active()) setBinding(result);
    }).catch(e => { if (active()) setError(errorText(e)); });
    return () => { live = false; };
  }, [bridge, uid, skeleton, clips, catalog]);
  return { binding, error };
}

export function AnimationWorkbench(props: Props) {
  const doc = useGraphDocuments(docs => docs[props.uid]);
  return doc && <Studio {...props} doc={doc} />;
}

function Studio({ uid, bridge, doc }: Props & { doc: ReturnType<typeof useGraphDocuments.getState>[string] }) {
  const { source } = doc;
  const assets = useEditorStore(s => s.snapshot.assets);
  const wide = useEditorStore(s => s.animationWide);
  const readOnly = useEditorStore(s => s.isReadOnly);
  const [tab, setTab] = useState<Tab>("片段");
  const [selectedClip, setClip] = useState(0);
  const [selectedAction, setAction] = useState(0);
  const [previewAction, playAction] = useState(-1);
  const [section, jump] = useState<string>();
  const [segment, setSegment] = useState(0);
  const retries = useRef(0);
  const [solo, setSolo] = useState(false);
  const [playing, play] = useState(false);
  const [time, setTime] = useState(0);
  const [rate, setRate] = useState(1);
  const [span, setSpan] = useState<number>();
  const [loop, setLoop] = useState(true);
  const [overrides, setOverrides] = useState<Inputs>({});
  const [reload, refresh] = useState(0);
  const [frame, setFrame] = useState<Snapshot>();
  const cycle = useRef<PreviewCycle | undefined>(undefined);
  const handoff = useRef<PreviewSample | undefined>(undefined);
  const clock = useRef(0);
  const [previewError, setPreviewError] = useState("");
  const [message, setMessage] = useState("");
  const [problem, setProblem] = useState("");
  const [monitor, setMonitor] = useState(false);
  const clipIndex = clamp(selectedClip, 0, source.clips.length - 1);
  const clip = source.clips[clipIndex];
  const actionIndex = clamp(selectedAction, 0, source.actions.length - 1);
  const action = source.actions[actionIndex];
  const preview = useMemo(() => solo && clip ? soloClip(source, clipIndex) : source, [source, solo, clipIndex]);
  const inputs = useMemo(() => previewInputs(source, overrides), [source, overrides]);
  const overlay = solo ? undefined : source.actions[previewAction];
  const actionName = overlay?.name;
  const entry = overlay && (overlay.sections.some(s => s.name === section) ||
    overlay.segments?.some(s => s.name === section)) ? section : undefined;
  const dependencies = [...new Set(source.clips.map(c => c.asset))].sort().join(",");
  const { binding, error } = useBinding({ bridge, uid }, source.skeleton, dependencies, reload);
  const bones = useMemo(() => binding?.rig.joints.map(j => j.name) ?? [], [binding]);
  const actionTime = overlay && playbackTime(source, overlay, entry);
  const total = solo ? duration(clip) : span ?? (actionTime || Math.max(1, ...source.clips.map(c =>
    duration(c) / (Math.abs(c.speed) || 1)
  )));
  const liveTime = clamp(time, 0, total);
  const active = tab === "动作" && action && action === overlay
    ? frame?.actions.active.find(a => a.name === action.name) : undefined;
  const part = tab === "动作" && action?.segments?.[(active?.segment_index ?? segment) - 1]
    ? (active?.segment_index ?? segment) : 0;
  const trackName = part ? action.segments![part - 1].clip : tab === "动作" && action ? action.clip : clip?.name;
  const trackIndex = source.clips.findIndex(c => c.name === trackName);
  const trackClip = source.clips[trackIndex];
  const actionTrack = action && (part || action.clip === trackName) ? actionIndex
    : source.actions.findIndex(a => a.clip === trackName);
  const sample = frame?.samples.slice().reverse().find(s => s.clip === trackIndex && s.slot != null)
    ?? frame?.samples.find(s => s.clip === trackIndex);
  const cursor = solo ? liveTime : sample && trackClip ? sample.time - trackClip.start : liveTime;
  const edit = useCallback<Edit>((fn, group) => {
    if (!readOnly) editGraph(uid, fn, group);
  }, [uid, readOnly]);
  const selectClip = useCallback((i: number) => {
    setClip(i);
    setSegment(0);
    playAction(-1);
    jump(undefined);
    setSolo(true);
    setTime(0);
    play(false);
  }, []);
  const seek = (v: number) => { play(false); setTime(clamp(v, 0, total)); };
  const scrub = (v: number) => {
    setClip(Math.max(0, trackIndex));
    setSegment(part);
    setSolo(true);
    play(false);
    setTime(v);
  };
  const selectAction = (i: number, name: string, part = 0) => {
    setAction(i);
    selectClip(Math.max(0, source.clips.findIndex(c => c.name === name)));
    setSegment(part);
    setSolo(false);
  };
  const startAction = (i: number, section?: string) => {
    const action = source.actions[i];
    if (action) {
      const part = action.segments?.findIndex(s => s.name === section) ?? -1;
      selectAction(i, action.segments?.[part]?.clip ?? action.clip, part + 1);
    }
    setSpan(undefined);
    jump(section);
    setSolo(false);
    playAction(i);
    setTime(0);
    play(true);
  };
  const override = (values: Inputs) => {
    handoff.current = frame && cycle.current && !solo && !actionName && Object.values(values).every(v => "float" in v)
      ? { frame, time: liveTime } : undefined;
    setSolo(false);
    setOverrides(prev => ({ ...prev, ...values }));
  };
  useEffect(() => { setProblem(""); setMessage(""); }, [source]);
  useLayoutEffect(() => {
    cycle.current = undefined;
    handoff.current = undefined;
  }, [binding, preview, actionName, entry]);
  useLayoutEffect(() => {
    const previous = handoff.current;
    handoff.current = undefined;
    if (!binding || !clip || !bridge.animationGraph) {
      setFrame(undefined);
      setPreviewError("");
      return;
    }
    try {
      const snapshot = bridge.animationGraph({
        op: "preview", source: preview, time: liveTime,
        parameters: solo ? {} : inputs, action: actionName, section: entry,
      });
      retries.current = 0;
      if (previous) {
        const target = handoffTime(preview, previous, snapshot, liveTime, total);
        if (target !== liveTime) {
          // Re-seek before paint, without exposing the intermediate pose.
          clock.current = target;
          setTime(target);
          return;
        }
      }
      cycle.current = previewCycle(preview, snapshot, liveTime, cycle.current);
      setFrame(snapshot);
      setPreviewError("");
    } catch (e) {
      if (/waiting for (clip|skeleton)/i.test(errorText(e)) && retries.current < 2) {
        retries.current++;
        refresh(n => n + 1);
        return;
      }
      setPreviewError(errorText(e));
      setFrame(undefined);
      play(false);
    }
  }, [bridge, binding, preview, clip, liveTime, solo, inputs, actionName, entry, total]);

  useEffect(() => {
    if (!playing || !binding || !total) return;
    let id = 0, previous = performance.now();
    clock.current = liveTime === total ? 0 : liveTime;
    function tick(now: number) {
      // Native commands share the WebView thread. Avoid repeated seeks within
      // the same display frame, and bound catch-up after a background tab.
      if (now - previous >= 1000 / 30 - 1) {
        const next = clock.current + Math.min((now - previous) / 1000, 0.15) * rate;
        previous = now;
        if (next >= total && !loop) { play(false); setTime(total); return; }
        clock.current = wrapPreview(next, total, !solo && !actionName && span == null ? cycle.current : undefined);
        setTime(clock.current);
      }
      id = requestAnimationFrame(tick);
    }
    id = requestAnimationFrame(tick);
    return () => cancelAnimationFrame(id);
  }, [playing, rate, total, loop, binding, actionName, solo, entry, span]);

  const validate = () => {
    setMessage("");
    setProblem("");
    try {
      if (!source.skeleton) throw Error("请先选择骨架网格");
      if (!bridge.animationGraph) throw Error("当前后端不支持动画图");
      bridge.animationGraph({ op: "validate", source });
      setMessage("编译校验通过");
    } catch (e) { setProblem(errorText(e)); }
  };
  const save = async () => {
    setMessage("");
    setProblem("");
    try {
      if (!source.skeleton) throw Error("请先选择骨架网格");
      await saveGraph(uid, bridge);
      const editor = useEditorStore.getState();
      editor.syncFromBridge();
      useConsoleStore.getState().push("已保存动画图 · " + useGraphDocuments.getState()[uid]?.path, "info");
    } catch (e) { setProblem(errorText(e)); }
  };
  const problemText = problem || doc.error || error || previewError;
  const dirty = doc.source !== doc.saved;
  const common = { source, edit, bones };
  const poseView = tab === "姿态图";
  const open = (t: Tab) => {
    setTab(t);
    if (t === "动作" && action) selectAction(actionIndex, action.clip);
    if (t !== "片段" && t !== "分层" && t !== "挂点") setSolo(false);
  };
  return <>
    <header className="ag-bar ag-tools">
      <b>角色动画</b>
      <span title={doc.path || uid}>{doc.path?.split("/").at(-1) || uid.slice(0, 8)}</span>
      <small>{readOnly ? "只读" : dirty ? "未保存" : "已保存"}</small>
      <button disabled={!doc.undo.length} onClick={() => graphHistory(uid, "undo")}>撤销</button>
      <button disabled={!doc.redo.length} onClick={() => graphHistory(uid, "redo")}>重做</button>
      <button onClick={validate}>校验</button>
      <button className="ag-primary" id="animation-save" onClick={save} disabled={readOnly || !!doc.saving || !dirty}>
        {doc.saving ? "写入中…" : "保存动画图"}
      </button>
      <button onClick={() => { retries.current = 0; refresh(n => n + 1); }} title="重新载入骨架和片段依赖">刷新预览</button>
      <span className="ag-fill">{message}</span>
      <button className="ag-show-monitor" onClick={() => setMonitor(!monitor)} aria-pressed={monitor}>诊断</button>
      <button
        id="animation-toggle-docks"
        type="button"
        aria-pressed={!wide}
        title={wide ? "展开左右与底部常规工作台面板" : "收起常规工作台面板以最大化动画工作区"}
        onClick={() => {
          const nextWide = !wide;
          useEditorStore.setState({ animationWide: nextWide });
          if (!nextWide) {
            useWorkbenchStore.setState({ focusMode: false, bottomOpen: true, bottomPanel: "browser" });
          }
        }}
      >
        <Icon name="layout" size="sm" />
        <span>{wide ? "展开工作台面板" : "收起工作台面板"}</span>
      </button>
      <button disabled={dirty || !!doc.saving} title={dirty ? "请先保存动画图" : "运行当前场景，在动画实例面板查看已挂载的角色"}
        onClick={() => void useEditorStore.getState().startPlay()}>运行场景</button>
    </header>
    {problemText && <div className="ag-error" role="alert" title={problemText}>{problemText}</div>}
    <aside className="ag-editor">
      <nav aria-label="动画制作">
        {tabs.map(t => <button aria-pressed={tab === t} key={t} onClick={() => open(t)}>{t}</button>)}
      </nav>
      {!poseView && <div className="ag-scroll" key={tab}>
        <datalist id="ag-bones">{bones.map((b, i) => <option key={i} value={b} />)}</datalist>
        {tab === "片段" && <ClipEditor source={source} edit={edit} index={clipIndex} select={selectClip} assets={assets} model={binding?.model} />}
        {tab === "节点" && <GraphCanvas {...common} inputs={inputs} override={override} active={frame?.graph.state} frame={frame} />}
        {tab === "状态" && <StateEditor {...common} inputs={inputs} override={override} active={frame?.graph.state} frame={frame} />}
        {tab === "IK" && <IKEditor {...common} frame={frame} />}
        {tab === "参数" && <Parameters {...common} />}
        {tab === "分层" && <Layers {...common} />}
        {tab === "动作" && <Actions {...common} index={actionIndex} currentClip={clip?.name || ""}
          select={selectAction} preview={startAction} segment={part} readOnly={readOnly}
          playhead={action && overlay === action ? liveTime + playbackTime(source, action) - (actionTime || 0) : undefined}
          validate={source => {
            if (!bridge.animationGraph) throw Error("当前后端不支持动画图");
            bridge.animationGraph({ op: "validate", source });
          }} />}
        {tab === "挂点" && <Sockets {...common} />}
      </div>}
    </aside>
    {poseView && <div className="ag-pose-surface">
      <PoseGraph source={source} frame={frame} readOnly={readOnly} edit={edit} open={open} bones={bones} />
    </div>}
    {!binding && <div className="ag-placeholder">
      <strong>{error ? "预览不可用" : source.skeleton ? "正在载入骨架与动作…" : "选择角色骨架"}</strong>
      <p>{error || (source.skeleton ? "" : "从「片段」选择骨架网格和动作资产，建立入口状态。")}</p>
      {error && <button onClick={() => refresh(n => n + 1)}>重试</button>}
    </div>}
    <aside className="ag-monitor ag-scroll" data-show={monitor}>
      <section className="ag-section">
        <div className="ag-heading ag-row">
          <strong>预览输入</strong>
          <button onClick={() => { setOverrides({}); setSpan(undefined); }}>恢复默认</button>
        </div>
        {!solo && <NumberField label="预览时长（秒）" min={step} step={0.5} value={total}
          change={n => { play(false); setSpan(n); }} />}
        {source.parameters.map(p => <div key={p.name} className="ag-input">
          <TypedValue value={inputs[p.name]} label={p.name} change={v => override({ [p.name]: v })} />
        </div>)}
        {source.actions.length > 0 && <label className="ag-field">叠加动作
          <select aria-label="叠加动作" value={actionName ? previewAction : -1} onChange={e => startAction(+e.target.value)}>
            <option value={-1}>仅状态机</option>
            {source.actions.map((a, i) => <option key={i} value={i}>{a.name}</option>)}
          </select>
        </label>}
        <p>{solo ? "当前仅回看片段，切回动画图可预览混合与转移。" : "预览与场景隔离，不派发玩法事件。"}</p>
      </section>
      {frame && <Diagnostics frame={frame} source={preview} />}
    </aside>
    <div className="ag-transport ag-tools" data-playing={playing}>
      {!poseView && <select aria-label="预览模式" value={solo ? "clip" : "graph"}
        onChange={e => { setSolo(e.target.value === "clip"); seek(0); }}>
        <option value="graph">动画图</option><option value="clip">当前片段</option>
      </select>}
      <button type="button" className="ag-icon-btn" aria-label="回到起点" title="回到起点" onClick={() => seek(0)}>
        <Icon name="reset" size="sm" />
      </button>
      <button type="button" className="ag-icon-btn" aria-label="上一帧" title="上一帧" onClick={() => seek(liveTime - step)}>
        <Icon name="chevronLeft" size="sm" />
      </button>
      <button type="button" className="ag-icon-btn ag-play-btn" id="animation-play" aria-label={playing ? "暂停预览" : "播放预览"}
        title={playing ? "暂停预览" : "播放预览"}
        disabled={!frame || !total} onClick={() => play(!playing)}>
        <Icon name={playing ? "pause" : "play"} size="sm" />
      </button>
      <button type="button" className="ag-icon-btn" aria-label="下一帧" title="下一帧" onClick={() => seek(liveTime + step)}>
        <Icon name="chevronRight" size="sm" />
      </button>
      <input type="range" aria-label="预览时间" step="any" min={0} max={total} value={liveTime}
        onPointerDown={() => play(false)} onChange={e => seek(+e.target.value)} />
      <output>{liveTime.toFixed(3)} s</output>
      <button type="button" className="ag-icon-btn" aria-label="预览循环" title="预览循环" aria-pressed={loop} onClick={() => setLoop(!loop)}>
        <Icon name="rotate" size="sm" />
      </button>
      <select aria-label="预览速度" value={rate} onChange={e => setRate(+e.target.value)}>
        {[0.25, 0.5, 1, 1.5, 2].map(n => <option key={n} value={n}>{n}×</option>)}
      </select>
    </div>
    {!poseView && <Timeline key={trackIndex + "/" + actionTrack + "/" + part} source={source} edit={edit}
      clipIndex={trackIndex} actionIndex={actionTrack} segmentIndex={part} time={cursor} seek={scrub} />}
  </>;
}
