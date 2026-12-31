import React, { useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState } from "react";
import { Icon } from "@/components/Icon";
import type { EngineBridge } from "@/core/engineBridge";
import { useEditorStore } from "@/core/editorStore";
import { useConsoleStore } from "@/core/consoleStore";
import { useWorkbenchStore } from "@/core/workbenchStore";
import { editGraph, graphHistory, saveGraph, useGraphDocuments, type Edit } from "@/core/animationDocuments";
import {
  clamp, duration, handoffTime, prepareRig, previewCycle, previewInputs, soloClip, wrapPreview,
  type Inputs, type Instance, type PreviewCycle, type PreviewSample, type PreviewTerrainPreset, type SkinMode, type Snapshot,
} from "@/core/animationGraph";
import { quatFromAxisAngle, quatMul, type GizmoAxis, type GizmoMode, type Vec3 as GizmoVec3 } from "@/core/gizmoMath";
import { ClipEditor } from "./ClipEditor";
import { Parameters, StateEditor } from "./StateEditor";
import { GraphCanvas } from "./GraphCanvas";
import { PoseGraph } from "./PoseGraph";
import { IKEditor } from "./IKEditor";
import { playbackTime } from "@/core/animationMontage";
import { Actions, Layers, Sockets } from "./LayerEditor";
import { Timeline } from "./Timeline";
import { Diagnostics } from "./Diagnostics";
import { PoseHistory } from "./PoseHistory";
import { NumberField, TypedValue } from "./Fields";
import {
  AnimationToolsPanel,
  type CompressionStats,
  type CompressionTier,
  type MorphTargetPreviewItem,
  type RetargetRequest,
  type RetargetResult,
} from "./AnimationToolsPanel";
import type { BoneNode } from "./BoneTreePicker";
import type { GizmoTarget } from "./ViewportGizmoOverlay";
import "@/styles/animation.css";
import "@/styles/animation-3d.css";

type Binding = Awaited<ReturnType<typeof prepareRig>>;
type Props = { uid: string; bridge: EngineBridge };
const tabs = ["片段", "姿态图", "节点", "状态", "参数", "分层", "动作", "挂点", "IK", "工具"] as const;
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
  const playStatus = useEditorStore(s => s.playStatus);
  const livePie = playStatus !== "editing";
  const effectiveReadOnly = readOnly || livePie;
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
  const [terrain, setTerrain] = useState<PreviewTerrainPreset>({ kind: "flat" });
  const [skinMode, setSkinMode] = useState<SkinMode>("linear");
  const [morphOverrides, setMorphOverrides] = useState<Record<string, number>>({});
  const [activeMaskName, setActiveMaskName] = useState<string | undefined>();
  const [selectedGizmo, setSelectedGizmo] = useState<GizmoTarget | null>(null);
  const [hoveredBone, setHoveredBone] = useState<string | null>(null);
  const [gizmoMode, setGizmoMode] = useState<GizmoMode>("translate");
  const [showBones, setShowBones] = useState(true);
  const [showMaskHeatmap, setShowMaskHeatmap] = useState(false);
  const [compressionStats, setCompressionStats] = useState<CompressionStats | null>(null);
  const [compressionTier, setCompressionTier] = useState<CompressionTier>("standard");
  const [retargetResult, setRetargetResult] = useState<RetargetResult | null>(null);
  const [liveInstances, setLiveInstances] = useState<Instance[]>([]);
  const [liveEntity, setLiveEntity] = useState("");
  const [liveFrozen, setLiveFrozen] = useState(false);
  const [liveHistory, setLiveHistory] = useState<Snapshot[]>([]);
  const [liveHistoryIdx, setLiveHistoryIdx] = useState(0);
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
  const { binding, error } = useBinding({ bridge, uid }, livePie ? "" : source.skeleton, dependencies, reload);

  // Live PIE polling (non-destructive read-only inspection of running WORLD_PLAY actors).
  useEffect(() => {
    if (!livePie || !bridge.animationGraph) {
      setLiveInstances([]);
      setLiveHistory([]);
      setLiveFrozen(false);
      return;
    }
    if (liveFrozen) return;
    const poll = () => {
      try {
        const items = bridge.animationGraph!({ op: "inspect", entity: liveEntity || undefined });
        setLiveInstances(items);
        const preferred =
          items.find(it => it.entity === liveEntity) ??
          items.find(it => it.graph === uid) ??
          items[0];
        if (preferred && preferred.entity !== liveEntity) {
          setLiveEntity(preferred.entity);
          setLiveHistory([]);
        }
        const latest = preferred?.snapshot;
        if (latest) {
          setLiveHistory(old => {
            const last = old.at(-1);
            const reset = last?.version !== latest.version || last?.uid !== latest.uid ||
              (last?.tick != null && latest.tick != null && last.tick > latest.tick);
            const next = reset ? [] : [...old];
            for (const s of [...(preferred?.history ?? []), latest]) {
              if (s.tick == null || s.tick !== next.at(-1)?.tick) next.push(s);
            }
            return next.slice(-180);
          });
        }
      } catch { /* keep last live frame */ }
    };
    poll();
    const timer = window.setInterval(poll, 125);
    return () => window.clearInterval(timer);
  }, [livePie, liveFrozen, bridge, liveEntity, uid]);

  const liveCurrent = liveInstances.find(it => it.entity === liveEntity) ??
    liveInstances.find(it => it.graph === uid) ??
    liveInstances[0];
  const liveFrame = liveFrozen ? liveHistory[liveHistoryIdx] : liveCurrent?.snapshot ?? undefined;
  const displayFrame = livePie ? liveFrame : frame;

  const bones = useMemo(() => binding?.rig.joints.map(j => j.name) ?? displayFrame?.joints?.map(j => j.name) ?? [], [binding, displayFrame?.joints]);
  const boneNodes = useMemo<BoneNode[]>(() => {
    if (binding?.rig.joints.length) {
      return binding.rig.joints.map(j => ({ id: j.id, name: j.name, parent: j.parent }));
    }
    return (displayFrame?.joints ?? []).map((j, id) => ({ id, name: j.name, parent: j.parent }));
  }, [binding, displayFrame?.joints]);
  const morphTargets = useMemo<MorphTargetPreviewItem[]>(() => {
    const curveDriven = new Set(
      (source.curve_bindings ?? [])
        .filter(b => b.target.kind === "morph")
        .map(b => (b.target as { kind: "morph"; name: string }).name)
    );
    return (displayFrame?.overlay?.morph_targets ?? []).map(m => ({
      name: m.name,
      default_weight: m.default_weight,
      active_weight: m.active_weight,
      override_weight: Object.hasOwn(morphOverrides, m.name) ? morphOverrides[m.name] : null,
      curve_driven: curveDriven.has(m.name),
    }));
  }, [displayFrame?.overlay?.morph_targets, morphOverrides, source.curve_bindings]);
  const morphNames = useMemo(() => morphTargets.map(m => m.name), [morphTargets]);
  const actionTime = overlay && playbackTime(source, overlay, entry);
  const total = solo ? duration(clip) : span ?? (actionTime || Math.max(1, ...source.clips.map(c =>
    duration(c) / (Math.abs(c.speed) || 1)
  )));
  const liveTime = clamp(time, 0, total);
  const active = tab === "动作" && action && action === overlay
    ? displayFrame?.actions.active.find(a => a.name === action.name) : undefined;
  const part = tab === "动作" && action?.segments?.[(active?.segment_index ?? segment) - 1]
    ? (active?.segment_index ?? segment) : 0;
  const trackName = part ? action.segments![part - 1].clip : tab === "动作" && action ? action.clip : clip?.name;
  const trackIndex = source.clips.findIndex(c => c.name === trackName);
  const trackClip = source.clips[trackIndex];
  const actionTrack = action && (part || action.clip === trackName) ? actionIndex
    : source.actions.findIndex(a => a.clip === trackName);
  const sample = displayFrame?.samples.slice().reverse().find(s => s.clip === trackIndex && s.slot != null)
    ?? displayFrame?.samples.find(s => s.clip === trackIndex);
  const cursor = solo ? liveTime : sample && trackClip ? sample.time - trackClip.start : liveTime;
  const edit = useCallback<Edit>((fn, group) => {
    if (!effectiveReadOnly) editGraph(uid, fn, group);
  }, [uid, effectiveReadOnly]);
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
    if (livePie || !binding || !clip || !bridge.animationGraph) {
      if (!livePie) {
        setFrame(undefined);
        setPreviewError("");
      }
      return;
    }
    try {
      const vp = document.getElementById("viewport");
      const aspect = vp && vp.clientHeight > 0 ? vp.clientWidth / vp.clientHeight : 16 / 9;
      const snapshot = bridge.animationGraph({
        op: "preview", source: preview, time: liveTime,
        parameters: solo ? {} : inputs, action: actionName, section: entry,
        terrain: terrain.kind === "flat" ? undefined : terrain,
        morph_overrides: Object.keys(morphOverrides).length ? morphOverrides : undefined,
        skin_mode: skinMode,
        mask_name: showMaskHeatmap ? activeMaskName : undefined,
        aspect,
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
  }, [bridge, binding, preview, clip, liveTime, solo, inputs, actionName, entry, total, livePie, terrain, morphOverrides, skinMode, showMaskHeatmap, activeMaskName]);

  const handleGizmoTranslate = useCallback((target: GizmoTarget, delta: GizmoVec3, gestureId: object) => {
    if (effectiveReadOnly) return;
    edit(g => {
      if (target.kind === "socket") {
        const sock = g.sockets.find(s => s.name === target.name);
        if (sock) {
          sock.translation = [sock.translation[0] + delta[0], sock.translation[1] + delta[1], sock.translation[2] + delta[2]];
        }
      } else if (target.kind === "ik-target" || target.kind === "ik-pole" || target.kind === "ik-aim") {
        const c = (g.ik ?? []).find(item => item.name === target.name);
        if (!c) return;
        if (c.kind === "limb" && target.kind === "ik-target") {
          c.target = [c.target[0] + delta[0], c.target[1] + delta[1], c.target[2] + delta[2]];
        } else if (c.kind === "limb" && target.kind === "ik-pole") {
          c.pole = [c.pole[0] + delta[0], c.pole[1] + delta[1], c.pole[2] + delta[2]];
        } else if (c.kind === "aim" && target.kind === "ik-aim") {
          c.direction = [c.direction[0] + delta[0], c.direction[1] + delta[1], c.direction[2] + delta[2]];
        }
      } else if (target.kind === "collider") {
        const node = g.pose_graph?.nodes.find(n => n.id === target.nodeId);
        if (node?.kind === "spring_bone") {
          const col = node.colliders[target.index];
          if (col) {
            col.offset = [col.offset[0] + delta[0], col.offset[1] + delta[1], col.offset[2] + delta[2]];
            if (col.end_offset) {
              col.end_offset = [col.end_offset[0] + delta[0], col.end_offset[1] + delta[1], col.end_offset[2] + delta[2]];
            }
          }
        }
      }
    }, gestureId);
  }, [edit, effectiveReadOnly]);

  const handleGizmoRotate = useCallback((target: GizmoTarget, axis: GizmoAxis, angleRad: number, gestureId: object) => {
    if (effectiveReadOnly || target.kind !== "socket") return;
    const axisVec: GizmoVec3 = axis === "x" ? [1, 0, 0] : axis === "y" ? [0, 1, 0] : [0, 0, 1];
    const dq = quatFromAxisAngle(axisVec, angleRad);
    edit(g => {
      const sock = g.sockets.find(s => s.name === target.name);
      if (sock) sock.rotation = quatMul(sock.rotation, dq);
    }, gestureId);
  }, [edit, effectiveReadOnly]);

  useEffect(() => {
    useEditorStore.getState().setAnimationViewport({
      uid,
      overlay: displayFrame?.overlay ?? null,
      selectedTarget: selectedGizmo,
      hoveredBone,
      gizmoMode,
      showBones,
      showMaskHeatmap,
      readOnly: effectiveReadOnly,
      livePie,
      onSelectTarget: setSelectedGizmo,
      onHoverBone: setHoveredBone,
      onModeChange: setGizmoMode,
      onShowBonesChange: setShowBones,
      onShowMaskHeatmapChange: setShowMaskHeatmap,
      onTranslateDelta: handleGizmoTranslate,
      onRotateDelta: handleGizmoRotate,
    });
    return () => {
      const cur = useEditorStore.getState().animationViewport;
      if (cur?.uid === uid) useEditorStore.getState().setAnimationViewport(null);
    };
  }, [
    uid, displayFrame?.overlay, selectedGizmo, hoveredBone, gizmoMode, showBones,
    showMaskHeatmap, effectiveReadOnly, livePie, handleGizmoTranslate, handleGizmoRotate,
  ]);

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
      <button disabled={livePie ? false : (dirty || !!doc.saving)} title={livePie ? "停止当前 Play 回到编辑态" : dirty ? "请先保存动画图" : "运行当前场景，保持动画工作台实时调试高亮"}
        onClick={() => {
          if (livePie) useEditorStore.getState().stopPlay();
          else void useEditorStore.getState().startPlay();
        }}>{livePie ? "停止 Play" : "运行场景"}</button>
    </header>
    {livePie && (
      <div className="ag-live-banner" role="status" aria-label="LIVE PIE 实时调试">
        <span className="ag-live-pill">LIVE PIE</span>
        <strong>实时调试只读模式</strong>
        <select aria-label="选择调试角色" value={liveCurrent?.entity ?? ""} onChange={e => {
          setLiveEntity(e.target.value);
          setLiveFrozen(false);
          setLiveHistory([]);
        }}>
          {liveInstances.length === 0 && <option value="">等待场景中的角色实例…</option>}
          {liveInstances.map(inst => (
            <option key={inst.entity} value={inst.entity}>
              {inst.name || "角色"} ({inst.entity}){inst.graph === uid ? " · 当前图" : ""}
            </option>
          ))}
        </select>
        <button type="button" disabled={!liveHistory.length} onClick={() => {
          setLiveHistoryIdx(Math.max(0, liveHistory.length - 1));
          setLiveFrozen(f => !f);
        }}>{liveFrozen ? "恢复实时" : "暂停回看 (180帧)"}</button>
        {liveFrozen && liveHistory.length > 0 && <>
          <input type="range" aria-label="PIE 历史回看帧" min={0} max={Math.max(0, liveHistory.length - 1)}
            value={liveHistoryIdx} onChange={e => setLiveHistoryIdx(+e.target.value)} />
          <output>{liveHistoryIdx + 1} / {liveHistory.length}</output>
        </>}
      </div>
    )}
    {problemText && <div className="ag-error" role="alert" title={problemText}>{problemText}</div>}
    <aside className="ag-editor">
      <nav aria-label="动画制作">
        {tabs.map(t => <button aria-pressed={tab === t} key={t} onClick={() => open(t)}>{t}</button>)}
      </nav>
      {!poseView && <div className="ag-scroll" key={tab}>
        <datalist id="ag-bones">{bones.map((b, i) => <option key={i} value={b} />)}</datalist>
        {tab === "片段" && <ClipEditor source={source} edit={edit} index={clipIndex} select={selectClip} assets={assets} model={binding?.model} boneNodes={boneNodes} onHoverBone={setHoveredBone} />}
        {tab === "节点" && <GraphCanvas {...common} inputs={inputs} override={override} active={displayFrame?.graph.state} frame={displayFrame} />}
        {tab === "状态" && <StateEditor {...common} inputs={inputs} override={override} active={displayFrame?.graph.state} frame={displayFrame} />}
        {tab === "IK" && <IKEditor {...common} frame={displayFrame} boneNodes={boneNodes} onHoverBone={setHoveredBone} onSelectGizmo={setSelectedGizmo} />}
        {tab === "参数" && <Parameters {...common} />}
        {tab === "分层" && <Layers {...common} boneNodes={boneNodes} onHoverBone={setHoveredBone} activeMaskName={activeMaskName}
          onToggleMaskHeatmap={maskName => {
            if (activeMaskName === maskName && showMaskHeatmap) {
              setShowMaskHeatmap(false);
            } else {
              setActiveMaskName(maskName);
              setShowMaskHeatmap(true);
            }
          }} />}
        {tab === "动作" && <Actions {...common} index={actionIndex} currentClip={clip?.name || ""}
          select={selectAction} preview={startAction} segment={part} readOnly={effectiveReadOnly}
          playhead={action && overlay === action ? liveTime + playbackTime(source, action) - (actionTime || 0) : undefined}
          validate={source => {
            if (!bridge.animationGraph) throw Error("当前后端不支持动画图");
            bridge.animationGraph({ op: "validate", source });
          }} />}
        {tab === "挂点" && <Sockets {...common} boneNodes={boneNodes} onHoverBone={setHoveredBone} onSelectGizmo={setSelectedGizmo} />}
        {tab === "工具" && (
          <AnimationToolsPanel
            readOnly={effectiveReadOnly}
            terrain={terrain}
            onChangeTerrain={setTerrain}
            morphTargets={morphTargets}
            skinMode={skinMode}
            onSetMorphWeight={(name, weight) => {
              setMorphOverrides(prev => {
                const next = { ...prev };
                if (weight == null) delete next[name];
                else next[name] = weight;
                return next;
              });
            }}
            onResetAllMorphs={() => setMorphOverrides({})}
            onChangeSkinMode={setSkinMode}
            clipAssets={assets
              .filter(a => a.kind === "AnimationClip" && !a.builtin)
              .map(a => ({ uid: a.uid, name: a.subName || a.packagePath.split("/").at(-1) || a.uid, path: a.packagePath }))}
            selectedClipUid={clip?.asset}
            compressionTier={compressionTier}
            compressionStats={compressionStats}
            onInspectCompression={async (clipUid, tier) => {
              if (!bridge.inspectAnimationCompression) return;
              const res = await bridge.inspectAnimationCompression(clipUid, tier);
              setCompressionTier(res.tier);
              setCompressionStats(res);
              return res;
            }}
            onSetCompressionTier={async (clipUid, tier) => {
              if (!bridge.setAnimationCompressionTier) return;
              const res = await bridge.setAnimationCompressionTier(clipUid, tier);
              setCompressionTier(res.tier);
              setCompressionStats(res);
              useEditorStore.getState().syncFromBridge();
              return res;
            }}
            skeletonAssets={assets
              .filter(a => a.kind === "Mesh" && !!a.subName && !a.builtin)
              .map(a => ({ uid: a.uid, name: a.subName || a.packagePath.split("/").at(-1) || a.uid, path: a.packagePath }))}
            defaultSourceSkeleton={source.skeleton}
            defaultTargetSkeleton={source.skeleton}
            defaultRetargetClipUid={clip?.asset}
            retargetResult={retargetResult}
            onRunRetarget={async (req: RetargetRequest) => {
              if (!bridge.runAnimationRetarget) return;
              const res = await bridge.runAnimationRetarget(req);
              setRetargetResult(res);
              useEditorStore.getState().syncFromBridge();
              return res;
            }}
          />
        )}
      </div>}
    </aside>
    {poseView && <div className="ag-pose-surface">
      <PoseGraph source={source} frame={displayFrame} readOnly={effectiveReadOnly} edit={edit} open={open}
        bones={bones} boneNodes={boneNodes} onHoverBone={setHoveredBone} assets={assets}
        onSelectCollider={(nodeId, index) => setSelectedGizmo({ kind: "collider", nodeId, index })} />
    </div>}
    {!livePie && !binding && <div className="ag-placeholder">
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
        <p>{livePie ? "当前处于 LIVE PIE 实时调试状态，显示运行中的角色状态与姿态历史。" : solo ? "当前仅回看片段，切回动画图可预览混合与转移。" : "预览与场景隔离，不派发玩法事件。"}</p>
      </section>
      {livePie && displayFrame && <PoseHistory frame={displayFrame} history={liveFrozen ? liveHistory.slice(0, liveHistoryIdx + 1) : liveHistory} />}
      {displayFrame && <Diagnostics frame={displayFrame} source={preview} />}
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
      clipIndex={trackIndex} actionIndex={actionTrack} segmentIndex={part} time={cursor} seek={scrub}
      morphNames={morphNames} readOnly={effectiveReadOnly} />}
  </>;
}
