import React, { useEffect, useLayoutEffect, useMemo, useRef, useState } from "react";
import { createPortal } from "react-dom";
import { Icon, type IconName } from "@/components/Icon";
import { useContextMenuStore } from "@/components/ContextMenu";
import { commandRegistry } from "@/core/commandRegistry";
import { WindowControls } from "@/shell/WindowControls";
import { clamp, type GraphSource, type Pair, type PoseGraph as Graph, type PoseNode, type Snapshot } from "@/core/animationGraph";
import {
  copyPoseNodes,
  createV2PoseNode,
  pastePoseNodes,
  renameV2References,
  type CommentBox,
  type PoseNodeClipboard,
  type V2GraphSource,
  type V2PoseNode,
  type V2PoseNodeKind,
} from "@/core/animationGraphV2";
import type { Edit } from "@/core/animationDocuments";
import type { AssetRecord } from "@/core/types";
import {
  addPoseSource, arrangePoseGraph, bypassPoseNode, canConnect, connectPose, defaultPoseGraph, deletePoseNode,
  freeSlots, inputActive, inputsOf, insertStage, motionBones, poseProblems, POSE_LIMIT, V2_POSE_LIMIT, stageAllowed, unusedPoseNodes,
  type InputPort, type MotionBones, type Socket, type Stage,
} from "@/core/poseGraph";
import { BoneTreePicker, type BoneNode } from "./BoneTreePicker";
import { NumberField, Pick } from "./Fields";
import { LocomotionFields } from "./LocomotionFields";
import {
  BlendMeshSpaceField,
  ClipV2PlaybackEditor,
  IkConstraintsSubsetEditor,
  isV2EditorNodeKind,
  V2PoseNodeEditor,
} from "./V2PoseNodeEditors";
import "@/styles/animation-pose-graph.css";

type Tab = "节点" | "动作" | "IK" | "分层" | "片段";
type Props = {
  source: GraphSource; frame?: Snapshot; edit: Edit; readOnly: boolean; open: (tab: Tab) => void; bones: string[];
  boneNodes?: BoneNode[]; onHoverBone?: (bone: string | null) => void; assets?: AssetRecord[];
  onSelectCollider?: (nodeId: string, colliderIndex: number) => void;
};
type Selection = { node: string; port?: InputPort };
type Port = { node: string; port: InputPort | "out" };
const labels: Record<PoseNode["kind"], string> = {
  machine: "状态机", rest: "静息姿态", slot: "动作槽", clip: "片段", ik: "IK", blend: "双输入混合", output: "最终输出",
  inertial: "惯性过渡", gait: "步幅朝向", ground: "脚锁接地",
  blend_list: "多路切换", cached_pose: "缓存姿态", use_cached_pose: "引用缓存", sub_graph: "子动画图",
  aim_offset: "瞄准偏移", fabrik: "FABRIK 链", twist: "扭转骨骼", modify_bone: "骨骼修改", spring_bone: "弹簧骨骼",
};
const icons: Record<PoseNode["kind"], IconName> = {
  machine: "hierarchy", rest: "cube", slot: "layers", clip: "film", ik: "locate", blend: "sliders", output: "activity",
  inertial: "activity", gait: "move", ground: "lock",
  blend_list: "layers", cached_pose: "copy", use_cached_pose: "link", sub_graph: "externalLink",
  aim_offset: "locate", fabrik: "link", twist: "rotate", modify_bone: "sliders", spring_bone: "activity",
};
const tabs: Partial<Record<PoseNode["kind"], Tab>> = { machine: "节点", clip: "片段", slot: "动作", ik: "IK", blend: "分层" };
const percent = (n: number) => Math.round(n * 100) + "%";
const portLabel = (p: InputPort) => p === "input" ? "输入" : p.startsWith("in_") ? "分支 " + p.slice(3) : "输入 " + p.toUpperCase();

let sharedPoseClipboard: PoseNodeClipboard | null = null;

function loadComments(uid: string): CommentBox[] {
  try {
    const raw = window.localStorage.getItem("falx.apg.comments:" + uid);
    if (!raw) return [];
    const parsed = JSON.parse(raw);
    return Array.isArray(parsed) ? parsed : [];
  } catch {
    return [];
  }
}

function saveComments(uid: string, comments: CommentBox[]) {
  try {
    window.localStorage.setItem("falx.apg.comments:" + uid, JSON.stringify(comments));
  } catch { /* ignore storage quota */ }
}

function detail(n: PoseNode, { source, frame }: Props, active = true) {
  const quality = active ? frame?.quality : null;
  switch (n.kind) {
    case "machine": return n.machine ? "次级 · " + n.machine : (frame?.graph.state || source.initial || "未设置入口");
    case "rest": return "骨架默认姿态";
    case "clip": return n.clip;
    case "slot": return n.slot;
    case "ik": return (n.constraints?.length ? n.constraints.length + " 选定约束" : (source.ik?.length ?? 0) + " 个约束");
    case "inertial": return n.duration.toFixed(2) + " s" + (quality ? " · 残留 " + percent(quality.inertia) : "");
    case "gait": return (quality?.stride ?? n.stride).toFixed(2) + "× · " + (quality?.yaw ?? n.yaw).toFixed(2) + " rad";
    case "ground": return quality ? "锁定 " + quality.locked + " / " + n.legs.length + " 脚" : n.legs.length + " 条腿链";
    case "blend": return (n.additive ? "叠加" : n.mesh_space ? "模型空间" : "混合") + " · " + (n.parameter || percent(n.alpha ?? 0.5));
    case "blend_list": return (n.index || "索引") + " · " + n.inputs.length + " 分支";
    case "cached_pose": return "保存 · " + (n.name || "未命名");
    case "use_cached_pose": return "读取 · " + (n.name || "未命名");
    case "sub_graph": return n.graph ? n.graph.slice(0, 8) + "…" : "未选子图";
    case "aim_offset": return (n.x || "X") + "/" + (n.y || "Y") + " · " + n.samples.length + " 点";
    case "fabrik": return n.chains.length + " 条 FABRIK 链";
    case "twist": return n.rules.length + " 条扭转规则";
    case "modify_bone": return n.ops.length + " 项骨骼修改";
    case "spring_bone": return n.chains.length + " 链 · " + n.colliders.length + " 碰撞体";
    case "output": return "模型姿态";
  }
}

function useEditor(props: Props) {
  const { source, frame, edit, readOnly } = props;
  const graph = useMemo(() => source.pose_graph ?? defaultPoseGraph(source), [source]);
  // A bad bone edit temporarily invalidates the preview. Keep the last
  // hierarchy for this model so the user can still pick a chain to repair it.
  const [bound, setBound] = useState<{ bones: string[]; rig: MotionBones }>();
  const rig = useMemo(() => bound && bound.bones === props.bones ? bound.rig : motionBones(props.bones, frame?.joints),
    [bound, props.bones, frame?.joints]);
  useLayoutEffect(() => {
    if (rig.hierarchy && bound?.rig !== rig) setBound({ bones: props.bones, rig });
  }, [rig, bound, props.bones]);
  const issues = useMemo(() => poseProblems(graph, source, rig), [graph, source, rig]);
  const live = new Map(frame?.pose_graph?.nodes.map(n => [n.id, n]));
  const [pick, setPick] = useState<Selection>();
  const [notice, setNotice] = useState("");
  const select = (next?: Selection) => { setPick(next); setNotice(""); };
  const selected = graph.nodes.find(n => n.id === pick?.node) ?? graph.nodes.find(n => n.kind === "output") ?? graph.nodes[0];
  const port = selected && pick?.node === selected.id && pick.port;
  const edge = port && inputsOf(selected).find(p => p.port === port && p.from)
    ? { node: selected.id, port } : undefined;
  // A picked wire wins. Continue a motion chain in insertion order so the
  // last stage (typically foot contact) runs last.
  const insertion = useMemo(() => {
    const first = selected && inputsOf(selected)[0];
    const inputSocket = first?.from ? { node: selected.id, port: first.port } : undefined;
    if (first && selected.kind !== "inertial" && selected.kind !== "gait" && selected.kind !== "ground") return inputSocket;
    for (const node of graph.nodes) {
      const input = inputsOf(node).find(p => p.from === selected?.id);
      if (input) return { node: node.id, port: input.port };
    }
    return inputSocket;
  }, [graph, selected]);
  const to = edge ?? insertion;
  const change = (run: (draft: Graph) => void, group?: object) => {
    if (!readOnly) edit(g => run(g.pose_graph ??= defaultPoseGraph(g)), group);
  };
  const connect = (from: string, socket: Socket) => {
    if (readOnly) return;
    if (!canConnect(graph, from, socket)) {
      setNotice("无法连接。请检查方向，避免形成循环。");
      return;
    }
    const target = graph.nodes.find(n => n.id === socket.node)!;
    if (!inputsOf(target).some(p => p.port === socket.port && p.from === from)) {
      change(g => connectPose(g, from, socket));
    }
    select(from ? socket : { node: socket.node });
  };
  const insert = (kind: Stage) => {
    if (!to || readOnly) return;
    change(g => {
      const added = insertStage(g, source, to, kind, rig.names);
      if (added) select({ node: added.id });
      else setNotice("请选择一条已连接的有效输入。");
    });
  };
  const remove = () => {
    if (readOnly || !selected) return;
    if (edge) return connect("", edge);
    if (selected.kind === "output" || (selected.kind === "machine" && !selected.machine)) return;
    change(g => deletePoseNode(g, selected.id));
    select();
  };
  const addV2Node = (kind: V2PoseNodeKind, position: Pair) => {
    if (readOnly || graph.nodes.length >= V2_POSE_LIMIT) return;
    let addedId = "";
    change(g => {
      const ids = new Set(g.nodes.map(n => n.id));
      let id = kind;
      for (let i = 2; ids.has(id); i++) id = kind + "_" + i;
      const created = createV2PoseNode(kind, id, [Math.round(position[0]), Math.round(position[1])], {
        clip: source.clips[0]?.name,
        slot: freeSlots(g, source)[0]?.name ?? source.slots[0]?.name,
        machine: source.machines?.[0]?.name ?? null,
        parameter: source.parameters.find(p => "int" in p.default || "bool" in p.default)?.name ?? source.parameters[0]?.name,
        x: source.parameters.find(p => "float" in p.default)?.name,
        y: source.parameters.filter(p => "float" in p.default)[1]?.name ?? source.parameters.find(p => "float" in p.default)?.name,
        bones: props.bones,
        cacheName: g.nodes.find(n => n.kind === "cached_pose")?.kind === "cached_pose"
          ? (g.nodes.find(n => n.kind === "cached_pose") as Extract<PoseNode, { kind: "cached_pose" }>).name
          : "BasePose",
      });
      g.nodes.push(created as PoseNode);
      addedId = id;
    });
    if (addedId) select({ node: addedId });
  };
  return { props, graph, selected, select, edge, to, live, rig, issues, notice, setNotice, change, connect, insert, remove, addV2Node };
}
type Editor = ReturnType<typeof useEditor>;

function BlendFields({ node, editor }: { node: Extract<PoseNode, { kind: "blend" }>; editor: Editor }) {
  const { props: { source }, change } = editor;
  const drag = useRef({});
  const patch = (values: Partial<Pick<typeof node, "alpha" | "parameter" | "mask" | "additive">>, group?: object) =>
    change(g => Object.assign(g.nodes.find(n => n.id === node.id)!, values), group);
  const alpha = node.alpha ?? 0.5;
  return <>
    <Pick label="权重来源" value={node.parameter ?? ""} empty="常量"
      options={source.parameters.filter(p => "float" in p.default)} change={v => patch({ parameter: v || null })} />
    {!node.parameter && <div className="apg-range">
      <input type="range" aria-label="调整混合权重" min="0" max="1" step="0.01" value={alpha}
        onPointerDown={() => { drag.current = {}; }} onKeyDown={e => { if (!e.repeat) drag.current = {}; }}
        onChange={e => patch({ alpha: e.target.valueAsNumber }, drag.current)} />
      <NumberField label="权重" min={0} max={1} value={alpha} change={(v, group) => patch({ alpha: v }, group)} />
    </div>}
    <Pick label="骨骼遮罩" options={source.masks} value={node.mask ?? ""} empty="全身"
      change={v => patch({ mask: v || null })} />
    <label className="ag-check"><input type="checkbox" checked={!!node.additive}
      onChange={e => patch({ additive: e.target.checked })} />叠加混合</label>
    <BlendMeshSpaceField
      node={node as Extract<V2PoseNode, { kind: "blend" }>}
      readOnly={editor.props.readOnly}
      onChange={next => change(g => {
        const i = g.nodes.findIndex(n => n.id === node.id);
        if (i >= 0) g.nodes[i] = next as PoseNode;
      })}
    />
    <p>{node.additive ? "以 A 为基础，按权重叠加 B。" : "权重从 0 到 1，姿态由 A 过渡至 B。"}</p>
  </>;
}

function Wiring({ editor, node }: { editor: Editor; node: PoseNode }) {
  const { props: { source, readOnly }, graph, change, select, connect } = editor;
  const inputs = inputsOf(node);
  const options = useMemo(() => {
    if (!inputs.length) return [];
    const socket = { node: node.id, port: inputs[0].port };
    return graph.nodes.filter(n => canConnect(graph, n.id, socket));
  }, [graph, node]);
  if (!inputs.length) return null;
  return <div className="apg-group">
    <div className="apg-heading">
      <h4>输入连接</h4>
      <span className="apg-spacer" />
      {node.kind === "blend" && <button disabled={readOnly} onClick={() => change(g => {
        const blend = g.nodes.find(n => n.id === node.id);
        if (blend?.kind === "blend") [blend.a, blend.b] = [blend.b, blend.a];
      })}>交换 A / B</button>}
    </div>
    {inputs.map(({ from, port }) => {
      const socket = { node: node.id, port };
      const label = portLabel(port);
      const active = editor.edge?.node === node.id && editor.edge.port === port;
      return <React.Fragment key={port}>
        <div className="apg-input">
          <button aria-pressed={active} title="选中连线后可在此插入节点" disabled={!from}
            onClick={() => select(socket)}>{label}</button>
          <select value={from} aria-label={label + "来源"} disabled={readOnly} onChange={e => connect(e.target.value, socket)}>
            <option value="" disabled>选择来源</option>
            {from && !options.some(n => n.id === from) && <option value={from} disabled>无效输入</option>}
            {options.map(n => <option key={n.id} value={n.id}>{labels[n.kind]} · {n.id}</option>)}
          </select>
          <button title={"断开" + label} aria-label={"断开" + label} disabled={readOnly || !from}
            onClick={() => connect("", socket)}><Icon name="close" /></button>
        </div>
        {!from && <div className="apg-actions">
          {(["clip", "rest"] as const).map(kind => <button key={kind}
            disabled={readOnly || graph.nodes.length >= POSE_LIMIT || (kind === "clip" && !source.clips.length)}
            onClick={() => change(g => { addPoseSource(g, source, socket, kind); })}>
            <Icon name="plus" size="sm" />新建{labels[kind]}
          </button>)}
        </div>}
      </React.Fragment>;
    })}
  </div>;
}

function Inspector({ editor }: { editor: Editor }) {
  const { props: { source, frame, readOnly, open, bones, boneNodes, onHoverBone, assets, onSelectCollider }, graph, selected: node, change, select, live, issues } = editor;
  const unused = useMemo(() => unusedPoseNodes(graph), [graph]);
  const detached = graph.nodes.filter(n => (n.kind !== "machine" || !!n.machine) && n.kind !== "output" && n.kind !== "cached_pose" && unused.has(n.id));
  if (!node) return <aside className="apg-side"><div className="apg-group">请恢复默认链路。</div></aside>;
  const record = live.get(node.id);
  const tab = tabs[node.kind];
  const protectedNode = (node.kind === "machine" && !node.machine) || node.kind === "output";
  const slot = node.kind === "slot" ? source.slots.find(s => s.name === node.slot) : undefined;
  const renderBonePicker = (value: string, onChange: (bone: string) => void, allowEmpty?: boolean) =>
    boneNodes?.length ? (
      <BoneTreePicker bones={boneNodes} value={value} allowEmpty={allowEmpty} compact onHoverBone={onHoverBone} onChange={onChange} />
    ) : (
      <input type="text" list="ag-bones" value={value} placeholder="骨骼名" onChange={e => onChange(e.target.value)} />
    );
  const bypass = (port: InputPort) => change(g => {
    if (bypassPoseNode(g, node.id, port)) select();
    else editor.setNotice("旁路后必须保留状态机和有效输入。");
  });
  return <aside className="apg-side" aria-label="姿态节点属性" data-kind={node.kind}>
    <div className="apg-side-title"><Icon name="sliders" />节点属性
      <select aria-label="选中节点" value={node.id} onChange={e => select({ node: e.target.value })}>
        {graph.nodes.map(n => <option key={n.id} value={n.id}>{n.id}</option>)}
      </select>
    </div>
    <div className="apg-side-body" key={node.id}>
      <div className="apg-group">
        <div className="apg-heading"><Icon name={icons[node.kind]} size="lg" /><strong>{labels[node.kind]}</strong>
          {record && <output data-active={record.active}>{record.active ? "活跃" : "未激活"} · {percent(record.weight)}</output>}
        </div>
        {issues.has(node.id) && <p role="alert">{issues.get(node.id)}</p>}
        {node.kind === "machine" && <>
          <p>当前状态　{detail(node, editor.props)}<br />主片段　{frame?.graph.leader ?? "—"}</p>
          <V2PoseNodeEditor
            node={node as V2PoseNode}
            source={source as unknown as V2GraphSource}
            readOnly={readOnly}
            assets={assets}
            bones={bones}
            renderBonePicker={renderBonePicker}
            onOpenMachine={() => open("节点")}
            onChange={(next, group) => change(g => {
              const i = g.nodes.findIndex(n => n.id === node.id);
              if (i >= 0) g.nodes[i] = next as PoseNode;
            }, group)}
          />
        </>}
        {node.kind === "rest" && <p>提供骨架的静息姿态，可用于对照或混合。</p>}
        {node.kind === "ik" && <>
          <p>在此处求解 {node.constraints?.length || source.ik?.length || 0} 个约束。
            {frame?.ik && " 当前瞄准 " + frame.ik.aim + "，肢体 " + frame.ik.limbs + "。"}</p>
          <IkConstraintsSubsetEditor
            node={node as Extract<V2PoseNode, { kind: "ik" }>}
            source={source as unknown as V2GraphSource}
            readOnly={readOnly}
            onChange={next => change(g => {
              const i = g.nodes.findIndex(n => n.id === node.id);
              if (i >= 0) g.nodes[i] = next as PoseNode;
            })}
          />
        </>}
        {node.kind === "output" && <>
          <p>沿连线从左到右组合姿态。选中连线即可插入混合、动作槽、运动修正或 IK；右键画布可添加全部 V2 节点。</p>
          <dl className="apg-facts">
            <dt>当前状态</dt><dd>{frame?.graph.state || source.initial || "—"}</dd>
            <dt>已接入动作槽</dt><dd>{graph.nodes.filter(n => n.kind === "slot" && !unused.has(n.id)).length} / {source.slots.length}</dd>
            <dt>活跃节点</dt><dd>{frame?.pose_graph ? [...live.values()].filter(n => n.active).length : "—"}</dd>
            <dt>姿态缓冲</dt><dd>{frame?.pose_graph?.buffers ?? "—"}</dd>
          </dl>
        </>}
        {(node.kind === "inertial" || node.kind === "gait" || node.kind === "ground") &&
          <LocomotionFields node={node} source={source} edit={editor.props.edit} rig={editor.rig} frame={frame} readOnly={readOnly} boneNodes={boneNodes} onHoverBone={onHoverBone} />}
        {node.kind !== "machine" && isV2EditorNodeKind(node.kind) && (
          <V2PoseNodeEditor
            node={node as V2PoseNode}
            source={source as unknown as V2GraphSource}
            readOnly={readOnly}
            assets={assets}
            bones={bones}
            renderBonePicker={renderBonePicker}
            onSelectCollider={onSelectCollider}
            onOpenMachine={() => open("节点")}
            onRenameCachedPose={(oldName, nextName) => editor.props.edit(g => {
              renameV2References(g as unknown as V2GraphSource, "cached_pose", oldName, nextName);
            })}
            onChange={(next, group) => change(g => {
              const i = g.nodes.findIndex(n => n.id === node.id);
              if (i >= 0) g.nodes[i] = next as PoseNode;
            }, group)}
          />
        )}
        {(node.kind === "clip" || node.kind === "slot" || node.kind === "blend") && <fieldset disabled={readOnly}>
          {node.kind === "clip" && <>
            <Pick label="采样片段" options={source.clips} value={node.clip}
              change={clip => change(g => Object.assign(g.nodes.find(n => n.id === node.id)!, { clip }))} />
            <ClipV2PlaybackEditor
              node={node as Extract<V2PoseNode, { kind: "clip" }>}
              readOnly={readOnly}
              onChange={next => change(g => {
                const i = g.nodes.findIndex(n => n.id === node.id);
                if (i >= 0) g.nodes[i] = next as PoseNode;
              })}
            />
          </>}
          {node.kind === "slot" && <>
            <Pick label="动作槽" options={freeSlots(graph, source, node.id)} value={node.slot}
              change={slot => change(g => Object.assign(g.nodes.find(n => n.id === node.id)!, { slot }))} />
            <p>{slot?.mask ?? "全身"} · {slot?.additive ? "叠加" : "覆盖"}<br />
              当前动作　{frame?.actions.active.find(a => a.slot === node.slot)?.name || "无"}</p>
          </>}
          {node.kind === "blend" && <BlendFields node={node} editor={editor} />}
        </fieldset>}
        {tab && <div className="apg-actions">
          <button onClick={() => open(tab)}><Icon name="externalLink" />{node.kind === "machine" ? "打开状态图" : "打开" + tab}</button>
          {node.kind === "slot" && <button onClick={() => open("分层")}><Icon name="layers" />编辑分层</button>}
        </div>}
      </div>
      <Wiring editor={editor} node={node} />
      {!protectedNode && <div className="apg-group">
        <h4>节点操作</h4>
        <div className="apg-actions">
          {inputsOf(node).map(({ port, from }) => <button key={port} disabled={!from || readOnly} onClick={() => bypass(port)}>
            <Icon name="link" />{port === "input" ? "旁路节点" : "旁路保留 " + port.toUpperCase()}
          </button>)}
          <button disabled={readOnly} onClick={() => {
            change(g => deletePoseNode(g, node.id));
            select();
          }}><Icon name="trash" />删除节点</button>
        </div>
        {node.kind === "blend" && <p>旁路会移除当前混合及另一侧独占的分支，共用节点会保留。</p>}
      </div>}
      {!!issues.size && <div className="apg-group apg-issues">
        <h4>待处理 · {issues.size}</h4>
        {[...issues].map(([id, problem]) => <button key={id} onClick={() => id && select({ node: id })}>
          <Icon name="warning" />{id && id + " · "}{problem}
        </button>)}
        {!!detached.length && <button disabled={readOnly} onClick={() => {
          const removed = new Set(detached.map(n => n.id));
          change(g => { g.nodes = g.nodes.filter(n => !removed.has(n.id)); });
          select();
        }}>清理未连接节点 ({detached.length})</button>}
      </div>}
    </div>
  </aside>;
}

const width = 188, height = 120;
function nodeHeight(node: PoseNode): number {
  if (node.kind === "blend_list" && node.inputs.length > 2) {
    return Math.max(height, 64 + node.inputs.length * 24);
  }
  return height;
}
function portY(port: Port["port"]): number {
  if (port === "a") return 72;
  if (port === "b") return 100;
  if (port === "input" || port === "out") return 86;
  if (port.startsWith("in_")) return 58 + Number(port.slice(3)) * 24;
  return 86;
}
type Camera = { x: number; y: number; scale: number };
type Drag = { id: number; start: Pair; view: Camera } & (
  | { kind: "pan" }
  | { kind: "marquee"; worldStart: Pair }
  | { kind: "move"; origins: { id: string; position: Pair }[] }
  | { kind: "wire"; startPort: Port }
);

function fit(nodes: PoseNode[], w: number, h: number): Camera {
  const xs = nodes.map(n => n.position[0]), ys = nodes.map(n => n.position[1]);
  const x = xs.length ? Math.min(...xs) : 0, y = ys.length ? Math.min(...ys) : 0;
  const dx = (xs.length ? Math.max(...xs) - x : 0) + width;
  const dy = (ys.length ? Math.max(...ys) - y : 0) + height;
  const scale = Math.min(1.22, w / (dx + 104), h / (dy + 104));
  return { x: w / 2 - (x + dx / 2) * scale, y: h / 2 - (y + dy / 2) * scale, scale };
}

function zoom(view: Camera, amount: number, x: number, y: number) {
  const scale = clamp(view.scale * amount, 0.02, 2.5);
  return { x: x - (x - view.x) * scale / view.scale, y: y - (y - view.y) * scale / view.scale, scale };
}

function anchor(node: PoseNode, port: Port["port"]): Pair {
  return [node.position[0] + (port === "out" ? width : 0), node.position[1] + portY(port)];
}

function curve([x, y]: Pair, [a, b]: Pair) {
  if (x <= a) {
    const d = Math.max(32, (a - x) * 0.48);
    return "M" + [x, y] + " C" + [x + d, y, a - d, b, a, b];
  }
  const bend = Math.abs(y - b) < height ? Math.max(y, b) + 77 : (y + b) / 2;
  return "M" + [x, y] + " C" + [x + 50, y, x + 50, bend, x, bend] +
    " H" + a + " C" + [a - 50, bend, a - 50, b, a, b];
}

function readPort(el: Element | null): Port | undefined {
  const port = el?.closest<HTMLElement>("[data-port]")?.dataset.port as Port["port"] | undefined;
  const node = el?.closest<HTMLElement>("[data-pose-node]")?.dataset.poseNode;
  if (port && node) return { port, node };
}

function endpoints(first: Port, last?: Port) {
  if (!last) return;
  if (first.port === "out" && last.port !== "out") return { from: first.node, to: { node: last.node, port: last.port } };
  if (last.port === "out" && first.port !== "out") return { from: last.node, to: { node: first.node, port: first.port } };
}

function Card({ node, editor, hover, armed, multiSelected }: {
  node: PoseNode; editor: Editor; hover?: Port; armed?: Port; multiSelected?: boolean;
}) {
  const { props, selected, issues, live } = editor;
  const record = live.get(node.id);
  const problem = issues.get(node.id);
  const subtitle = detail(node, props, record?.active);
  const h = nodeHeight(node);
  const port = (name: Port["port"], filled: boolean) =>
    <span key={name} className="apg-port" data-port={name} data-filled={filled}
      data-hot={(hover?.node === node.id && hover.port === name) || (armed?.node === node.id && armed.port === name)}
      title={name === "out" ? "拖到输入端口" : portLabel(name) + " · 拖到来源端口"}
      style={{ top: portY(name), left: name === "out" ? width : 0 }}>
      <i />{name === "out" ? "输出" : name === "input" ? "输入" : name.startsWith("in_") ? name.slice(3) : name.toUpperCase()}
    </span>;
  const isPressed = node.id === selected?.id || !!multiSelected;
  return <div className="apg-card" data-pose-node={node.id} data-kind={node.kind} data-active={record?.active}
    data-error={!!problem} aria-pressed={isPressed} role="button" tabIndex={0}
    aria-label={labels[node.kind] + " " + node.id} title={problem || node.id}
    style={{ width, height: h, transform: "translate(" + node.position[0] + "px," + node.position[1] + "px)" }}>
    <div className="apg-card-head">
      <Icon name={icons[node.kind]} size="lg" /><strong>{labels[node.kind]}</strong>
      {problem ? <Icon name="warning" /> : record && <output>{percent(record.weight)}</output>}
    </div>
    <div className="apg-card-detail" title={subtitle}>
      {record && (node.kind === "slot" || node.kind === "blend") &&
        <span className="apg-inline-weight">{percent(record.weight)} · </span>}
      {subtitle}
    </div>
    {inputsOf(node).map(p => port(p.port, !!p.from))}
    {node.kind !== "output" && port("out", true)}
    {node.kind === "blend" && <div className="apg-meter"><i style={{
      width: percent(record?.weight ?? node.alpha ?? 0.5),
    }} /></div>}
    {node.kind === "machine" && <span className="apg-phase">{node.machine || props.frame?.graph.leader || "基础层"}</span>}
    {node.kind === "output" && <span className="apg-result"><Icon name="activity" size="lg" />姿态</span>}
    {record?.active && <div className="apg-bar" style={{ width: percent(record.weight) }} />}
  </div>;
}

const stages: { kind: Stage; label: string; hint: string }[] = [
  { kind: "clip", label: "片段混合", hint: "A 保留上游姿态，B 新建片段采样" },
  { kind: "rest", label: "静息混合", hint: "A 保留上游姿态，B 新建静息姿态" },
  { kind: "slot", label: "动作槽", hint: "插入一个未使用的动作槽" },
  { kind: "inertial", label: labels.inertial, hint: "在切换时平滑衰减姿态偏差" },
  { kind: "gait", label: labels.gait, hint: "调整步幅、骨盆朝向与上身反向补偿" },
  { kind: "ground", label: labels.ground, hint: "锁定支撑脚并适配骨盆高度" },
  { kind: "ik", label: "IK", hint: "在此执行 IK，每张图仅限一个全量 IK" },
];

const V2_ADD_MENU_KINDS: { kind: V2PoseNodeKind; label: string }[] = [
  { kind: "blend_list", label: "多路切换 (BlendList)" },
  { kind: "cached_pose", label: "缓存姿态 (CachedPose)" },
  { kind: "use_cached_pose", label: "引用缓存 (UseCachedPose)" },
  { kind: "sub_graph", label: "子动画图 (SubGraph)" },
  { kind: "aim_offset", label: "瞄准偏移 (AimOffset)" },
  { kind: "fabrik", label: "FABRIK 骨骼链" },
  { kind: "twist", label: "扭转骨骼 (Twist)" },
  { kind: "modify_bone", label: "程序化修改骨骼 (ModifyBone)" },
  { kind: "spring_bone", label: "弹簧骨骼 (SpringBone)" },
  { kind: "machine", label: "次级状态机 (Machine)" },
  { kind: "ik", label: "分阶段 IK (Subset IK)" },
  { kind: "blend", label: "双输入混合 (Blend)" },
];

function posePopupHost() {
  const child = window.open("", "_blank", "popup=yes,resizable=yes,width=1320,height=820");
  if (!child) return null;
  try {
    const doc = child.document;
    doc.title = "统一姿态图 · FalxEngine";
    doc.documentElement.className = document.documentElement.className;
    doc.documentElement.style.cssText = document.documentElement.style.cssText;
    doc.body.className = document.body.className + " tool-window";
    for (const node of document.head.querySelectorAll('link[rel="stylesheet"],style')) {
      doc.head.append(doc.importNode(node, true));
    }
    return doc.body;
  } catch {
    child.close();
    return null;
  }
}

function PoseGraphSurface({ props, editor, popButton }: {
  props: Props; editor: Editor; popButton: React.ReactNode;
}) {
  const { graph, select, edge, selected, issues, live, change, setNotice, addV2Node } = editor;
  const { source, readOnly, edit, frame } = props;
  const canvas = useRef<HTMLDivElement>(null);
  const drag = useRef<Drag | null>(null);
  const [size, setSize] = useState({ w: 980, h: 500 });
  const [manual, setManual] = useState<Camera>();
  const [moving, setMoving] = useState<Map<string, Pair>>();
  const [selectedIds, setSelectedIds] = useState<Set<string>>(() => new Set());
  const [marquee, setMarquee] = useState<{ start: Pair; end: Pair }>();
  const [armed, setArmed] = useState<Port>();
  const [wire, setWire] = useState<{ start: Port; end: Pair; hover?: Port }>();
  const [comments, setComments] = useState<CommentBox[]>(() => loadComments(source.uid));
  const [editingComment, setEditingComment] = useState<string | null>(null);
  useEffect(() => { setComments(loadComments(source.uid)); }, [source.uid]);
  const updateComments = (updater: (prev: CommentBox[]) => CommentBox[]) => {
    setComments(prev => {
      const next = updater(prev);
      saveComments(source.uid, next);
      return next;
    });
  };
  const view = manual ?? fit(graph.nodes, size.w, size.h);
  const nodes = moving
    ? graph.nodes.map(n => moving.has(n.id) ? { ...n, position: moving.get(n.id)! } : n)
    : graph.nodes;
  const byId = new Map(nodes.map(n => [n.id, n]));

  useLayoutEffect(() => {
    const el = canvas.current;
    if (!el) return;
    const observer = new ResizeObserver(() => {
      if (el.clientWidth && el.clientHeight) setSize({ w: el.clientWidth, h: el.clientHeight });
    });
    observer.observe(el);
    return () => observer.disconnect();
  }, []);
  useLayoutEffect(() => {
    const el = canvas.current;
    if (!el) return;
    const wheel = (e: WheelEvent) => {
      e.preventDefault();
      if (drag.current) return;
      const r = el.getBoundingClientRect();
      setManual(v => zoom(v ?? fit(graph.nodes, size.w, size.h), e.deltaY < 0 ? 1.13 : 1 / 1.13,
        e.clientX - r.left, e.clientY - r.top));
    };
    el.addEventListener("wheel", wheel, { passive: false });
    return () => el.removeEventListener("wheel", wheel);
  }, [graph, size]);

  const resetDrag = () => {
    drag.current = null;
    setMoving(undefined);
    setMarquee(undefined);
    setWire(undefined);
  };
  const doCopy = () => {
    const ids = selectedIds.size ? [...selectedIds] : selected ? [selected.id] : [];
    if (!ids.length) return;
    sharedPoseClipboard = copyPoseNodes(graph.nodes as V2PoseNode[], ids);
    setNotice(`已复制 ${sharedPoseClipboard.nodes.length} 个姿态节点`);
  };
  const doPaste = () => {
    if (readOnly || !sharedPoseClipboard || !sharedPoseClipboard.nodes.length) return;
    let pastedIds: string[] = [];
    change(g => {
      const res = pastePoseNodes(g.nodes as V2PoseNode[], sharedPoseClipboard!, [48, 48]);
      g.nodes = res.nodes as PoseNode[];
      pastedIds = res.pastedIds;
    });
    if (pastedIds.length) {
      setSelectedIds(new Set(pastedIds));
      select({ node: pastedIds[0] });
      setNotice(`已粘贴 ${pastedIds.length} 个姿态节点`);
    }
  };
  const down = (e: React.PointerEvent<HTMLDivElement>) => {
    if (e.button !== 0 || drag.current) return;
    e.currentTarget.focus({ preventScroll: true });
    const el = e.target as Element;
    const path = el.closest<SVGPathElement>("[data-pose-edge]");
    const node = byId.get(el.closest<HTMLElement>("[data-pose-node]")?.dataset.poseNode ?? "");
    const startPort = readPort(el);
    const start: Pair = [e.clientX, e.clientY];
    const initial = { id: e.pointerId, start, view };
    if (!startPort) setArmed(undefined);
    if (path) {
      setSelectedIds(new Set());
      select({ node: path.dataset.poseEdge!, port: path.dataset.input as InputPort });
      return;
    }
    if (node) {
      if (e.shiftKey) {
        setSelectedIds(prev => {
          const next = new Set(prev);
          if (next.has(node.id)) next.delete(node.id);
          else next.add(node.id);
          return next;
        });
        select({ node: node.id });
        return;
      }
      const groupIds = selectedIds.has(node.id) && selectedIds.size > 1
        ? [...selectedIds]
        : [node.id];
      if (!selectedIds.has(node.id)) setSelectedIds(new Set([node.id]));
      select({ node: node.id });
      if (readOnly) return;
      if (startPort) {
        drag.current = { ...initial, kind: "wire", startPort };
      } else {
        const origins = groupIds
          .map(id => byId.get(id))
          .filter((n): n is PoseNode => !!n)
          .map(n => ({ id: n.id, position: [...n.position] as Pair }));
        drag.current = { ...initial, kind: "move", origins };
      }
    } else {
      if (edge) select({ node: edge.node });
      if (e.shiftKey) {
        const r = e.currentTarget.getBoundingClientRect();
        const worldStart: Pair = [(e.clientX - r.left - view.x) / view.scale, (e.clientY - r.top - view.y) / view.scale];
        drag.current = { ...initial, kind: "marquee", worldStart };
        setMarquee({ start: worldStart, end: worldStart });
      } else {
        setSelectedIds(new Set());
        drag.current = { ...initial, kind: "pan" };
      }
    }
    e.currentTarget.setPointerCapture(e.pointerId);
  };
  const pointer = (e: React.PointerEvent<HTMLDivElement>, finish: boolean) => {
    const state = drag.current;
    if (!state || e.pointerId !== state.id) return;
    const dx = e.clientX - state.start[0], dy = e.clientY - state.start[1];
    const c = state.view;
    if (Math.hypot(dx, dy) < 3) {
      if (state.kind === "wire" && finish) {
        const link = armed && endpoints(armed, state.startPort);
        if (link) editor.connect(link.from, link.to);
        setArmed(link ? undefined : state.startPort);
      }
    } else if (state.kind === "pan") {
      setManual({ x: c.x + dx, y: c.y + dy, scale: c.scale });
    } else if (state.kind === "marquee") {
      const r = e.currentTarget.getBoundingClientRect();
      const worldEnd: Pair = [(e.clientX - r.left - c.x) / c.scale, (e.clientY - r.top - c.y) / c.scale];
      if (!finish) {
        setMarquee({ start: state.worldStart, end: worldEnd });
      } else {
        const minX = Math.min(state.worldStart[0], worldEnd[0]);
        const maxX = Math.max(state.worldStart[0], worldEnd[0]);
        const minY = Math.min(state.worldStart[1], worldEnd[1]);
        const maxY = Math.max(state.worldStart[1], worldEnd[1]);
        const hits = graph.nodes.filter(n =>
          n.position[0] + width >= minX && n.position[0] <= maxX &&
          n.position[1] + nodeHeight(n) >= minY && n.position[1] <= maxY
        ).map(n => n.id);
        setSelectedIds(new Set(hits));
        if (hits[0]) select({ node: hits[0] });
      }
    } else if (state.kind === "move") {
      const dWorldX = dx / c.scale;
      const dWorldY = dy / c.scale;
      const moved = new Map<string, Pair>();
      for (const o of state.origins) {
        moved.set(o.id, [Math.round(o.position[0] + dWorldX), Math.round(o.position[1] + dWorldY)]);
      }
      setManual(c);
      if (finish) change(g => {
        for (const [id, pos] of moved) {
          const item = g.nodes.find(n => n.id === id);
          if (item) item.position = pos;
        }
      });
      else setMoving(moved);
    } else {
      const r = e.currentTarget.getBoundingClientRect();
      const end: Pair = [(e.clientX - r.left - c.x) / c.scale, (e.clientY - r.top - c.y) / c.scale];
      const hover = readPort(e.currentTarget.ownerDocument.elementFromPoint(e.clientX, e.clientY));
      setArmed(undefined);
      if (!finish) setWire({ start: state.startPort, end, hover });
      else {
        const link = endpoints(state.startPort, hover);
        if (link) editor.connect(link.from, link.to);
        else if (hover) setNotice("请连接一个输出端口和一个输入端口。");
      }
    }
    if (finish) resetDrag();
  };
  const key = (e: React.KeyboardEvent<HTMLDivElement>) => {
    if ((e.ctrlKey || e.metaKey) && e.key.toLowerCase() === "c") {
      doCopy();
    } else if ((e.ctrlKey || e.metaKey) && e.key.toLowerCase() === "v") {
      doPaste();
    } else if (e.key === "Escape") {
      resetDrag();
      setArmed(undefined);
      setSelectedIds(new Set());
      select(selected && { node: selected.id });
    } else if (e.key === "Delete" || e.key === "Backspace") {
      if (!e.repeat && !drag.current) editor.remove();
    } else if (e.key === "Enter" || e.key === " ") {
      const id = (e.target as HTMLElement).dataset.poseNode;
      if (id) select({ node: id });
    } else return;
    e.preventDefault();
    e.stopPropagation();
  };
  const onContextMenu = (e: React.MouseEvent<HTMLDivElement>) => {
    if (readOnly) return;
    e.preventDefault();
    const r = e.currentTarget.getBoundingClientRect();
    const worldPos: Pair = [(e.clientX - r.left - view.x) / view.scale, (e.clientY - r.top - view.y) / view.scale];
    useContextMenuStore.getState().show(
      e.clientX,
      e.clientY,
      [
        ...V2_ADD_MENU_KINDS.map(item => ({
          label: "＋ " + item.label,
          onClick: () => addV2Node(item.kind, worldPos),
        })),
        { divider: true },
        {
          label: "添加注释框 (仅编辑器)",
          onClick: () => {
            const box: CommentBox = {
              id: "comment_" + Date.now(),
              title: "注释分组",
              x: Math.round(worldPos[0]),
              y: Math.round(worldPos[1]),
              w: 320,
              h: 200,
            };
            updateComments(prev => [...prev, box]);
          },
        },
        { label: "复制选中节点 (Ctrl+C)", onClick: doCopy },
        { label: "粘贴节点 (Ctrl+V)", disabled: !sharedPoseClipboard, onClick: doPaste },
      ],
      e.currentTarget.ownerDocument
    );
  };
  const wireNode = wire && byId.get(wire.start.node);
  const begin = wireNode && wire && anchor(wireNode, wire.start.port);
  const endpoint = wire?.hover && byId.get(wire.hover.node);
  const end = wire && (endpoint && wire.hover ? anchor(endpoint, wire.hover.port) : wire.end);
  const changeZoom = (delta: number) => setManual(zoom(view, delta, size.w / 2, size.h / 2));
  const authored = !!source.pose_graph;

  return <section className="apg" aria-label="统一姿态图" data-testid="pose-graph" data-readonly={readOnly}>
    <div className="apg-main">
      <div className="apg-tools">
        <button className={authored ? "" : "ag-primary"} disabled={readOnly} data-action="default"
          title={authored ? "移除自定义图，恢复按动作槽顺序求解。可撤销。" : "将当前默认链路写入文档"}
          onClick={() => {
            edit(g => { g.pose_graph = authored ? null : defaultPoseGraph(g); });
            select();
            setManual(undefined);
          }}>
          <Icon name={authored ? "resetCam" : "hierarchy"} />{authored ? "恢复默认" : "生成默认图"}
        </button>
        <span className="apg-divider" />
        <div className="apg-inserts" role="group" aria-label="插入姿态节点">
          {stages.map(s => <button key={s.kind} title={s.hint} data-insert={s.kind}
            disabled={readOnly || !editor.to || !stageAllowed(graph, source, s.kind)}
            onClick={() => { editor.insert(s.kind); setManual(undefined); }}>
            <Icon name={icons[s.kind]} />{s.label}
          </button>)}
          <select aria-label="添加 V2 节点" disabled={readOnly} value="" onChange={e => {
            const k = e.target.value as V2PoseNodeKind;
            if (!k) return;
            const anchorPos: Pair = selected ? [selected.position[0] + 220, selected.position[1] + 40] : [180, 120];
            addV2Node(k, anchorPos);
          }}>
            <option value="">＋ V2 节点…</option>
            {V2_ADD_MENU_KINDS.map(item => <option key={item.kind} value={item.kind}>{item.label}</option>)}
          </select>
        </div>
        <span className="apg-spacer" />
        <button type="button" title="复制选中节点 (Ctrl+C)" onClick={doCopy}><Icon name="copy" /></button>
        <button type="button" title="粘贴节点 (Ctrl+V)" disabled={readOnly || !sharedPoseClipboard} onClick={doPaste}><Icon name="plus" /></button>
        <button data-action="layout" disabled={readOnly} onClick={() => { change(arrangePoseGraph); setManual(undefined); }}>
          <Icon name="layout" />自动排列
        </button>
        <button onClick={() => setManual(undefined)} data-action="fit"><Icon name="focus" />适应</button>
        <button aria-label="缩小姿态图" onClick={() => changeZoom(0.8)}><Icon name="minus" /></button>
        <output>{percent(view.scale)}</output>
        <button aria-label="放大姿态图" onClick={() => changeZoom(1.25)}><Icon name="plus" /></button>
        {popButton}
      </div>
      <div className="apg-canvas" data-testid="pose-canvas" ref={canvas} tabIndex={0} onKeyDown={key}
        onContextMenu={onContextMenu}
        onPointerDown={down} onPointerMove={e => pointer(e, false)} onPointerUp={e => pointer(e, true)}
        onLostPointerCapture={resetDrag} onPointerCancel={resetDrag}
        style={{ backgroundPosition: view.x + "px " + view.y + "px", backgroundSize: Math.max(8, view.scale * 20) + "px " + Math.max(8, view.scale * 20) + "px" }}>
        <div className="apg-stats">
          <span><Icon name="hierarchy" />{authored ? "自定义姿态图" : "默认链路预览"}</span>
          <span>{nodes.length} 节点</span>
          {selectedIds.size > 1 && <span>已选 {selectedIds.size}</span>}
          {frame?.pose_graph && <span>{frame.pose_graph.buffers} 缓冲</span>}
          {readOnly && <span>只读</span>}
        </div>
        <div className="apg-world" data-compact={view.scale < 0.55} data-mini={view.scale < 0.36} style={{
          transform: "translate(" + view.x + "px," + view.y + "px) scale(" + view.scale + ")",
          "--apg-text": clamp(1 / view.scale, 1, 1.45),
        } as React.CSSProperties}>
          {comments.map(box => (
            <div key={box.id} className="apg-comment-box" style={{
              position: "absolute",
              left: box.x, top: box.y,
              width: box.w, height: box.h,
              border: "1px dashed var(--border-strong)",
              borderRadius: "var(--radius-md)",
              background: "color-mix(in srgb, var(--surface-elevated) 35%, transparent)",
              padding: "6px 8px",
              pointerEvents: "none",
            }}>
              <div style={{ display: "flex", alignItems: "center", gap: 6, pointerEvents: "auto" }}>
                {editingComment === box.id ? (
                  <input type="text" autoFocus defaultValue={box.title}
                    onBlur={e => {
                      const title = e.target.value.trim() || "注释";
                      updateComments(prev => prev.map(c => c.id === box.id ? { ...c, title } : c));
                      setEditingComment(null);
                    }}
                    onKeyDown={e => { if (e.key === "Enter") e.currentTarget.blur(); }} />
                ) : (
                  <strong style={{ fontSize: "var(--font-xs)", color: "var(--text-secondary)", cursor: "text" }}
                    onDoubleClick={() => setEditingComment(box.id)}>{box.title}</strong>
                )}
                <button type="button" aria-label="删除注释框"
                  onClick={() => updateComments(prev => prev.filter(c => c.id !== box.id))}>×</button>
              </div>
            </div>
          ))}
          <svg className="apg-wires" width="1" height="1">
            {nodes.map(target => <g key={target.id}>
              {inputsOf(target).map(({ from, port }) => {
                const start = byId.get(from);
                if (!start) return null;
                const d = curve(anchor(start, "out"), anchor(target, port));
                const record = live.get(target.id);
                const enabled = live.get(from)?.active && record?.active && inputActive(target, port, record.weight);
                return <g key={port} data-active={enabled} data-selected={edge?.node === target.id && edge.port === port}>
                  <path className="apg-wire-back" d={d} />
                  <path className="apg-wire" d={d} />
                  <path className="apg-wire-hit" d={d} data-pose-edge={target.id} data-input={port}>
                    <title>{from} → {target.id} · {portLabel(port)}</title>
                  </path>
                </g>;
              })}
            </g>)}
            {wire && begin && end && <path className="apg-wire-preview"
              d={wire.start.port === "out" ? curve(begin, end) : curve(end, begin)} />}
            {marquee && (
              <rect
                x={Math.min(marquee.start[0], marquee.end[0])}
                y={Math.min(marquee.start[1], marquee.end[1])}
                width={Math.abs(marquee.end[0] - marquee.start[0])}
                height={Math.abs(marquee.end[1] - marquee.start[1])}
                fill="color-mix(in srgb, var(--accent) 16%, transparent)"
                stroke="var(--accent)"
                strokeDasharray="4 3"
                strokeWidth={1.5}
              />
            )}
          </svg>
          {nodes.map(node => (
            <Card key={node.id} node={node} editor={editor} hover={wire?.hover} armed={armed}
              multiSelected={selectedIds.has(node.id)} />
          ))}
        </div>
      </div>
      <div className="apg-status">
        {!!issues.size && <button onClick={() => select({ node: [...issues.keys()][0] })}>
          <Icon name="warning" />{issues.size} 项待处理
        </button>}
        <span role="status">{editor.notice || (edge ? edge.node + " · " + portLabel(edge.port) + "　可在此插入节点"
          : wire || armed ? "选择另一端口完成连接 · Esc 取消"
          : readOnly ? "只读模式 · 拖动空白处平移，滚轮缩放"
          : "右键画布添加 V2 节点/注释 · Shift+框选多节点 · Ctrl+C/V 复制粘贴 · 滚轮缩放")}</span>
        {edge && <button disabled={readOnly} onClick={editor.remove} data-action="disconnect">
          <Icon name="trash" />删除连线
        </button>}
        <span className="apg-spacer" />
        <span className="apg-legend"><i />活跃路径</span>
      </div>
    </div>
    <Inspector editor={editor} />
  </section>;
}

export function PoseGraph(props: Props) {
  const editor = useEditor(props);
  const [popup, setPopup] = useState<HTMLElement | null>(null);
  const child = popup?.ownerDocument.defaultView;
  const pop = () => {
    if (child && !child.closed) return child.focus();
    const host = posePopupHost();
    if (host) setPopup(host);
  };
  useLayoutEffect(() => {
    if (!child) return;
    const close = () => setPopup(null);
    const shortcut = (e: KeyboardEvent) => {
      if (!e.ctrlKey && !e.metaKey) return;
      const k = e.key.toLowerCase();
      if (k !== "z" && k !== "y" && k !== "s") return;
      const element = e.target as HTMLInputElement;
      if (k === "s") element.blur?.();
      else if (element.type === "number") return;
      e.preventDefault();
      commandRegistry.execute(k === "s" ? "project.save" : k === "y" || e.shiftKey ? "editor.redo" : "editor.undo");
    };
    const dispose = () => {
      child.removeEventListener("pagehide", close);
      child.removeEventListener("keydown", shortcut);
      child.close();
    };
    child.addEventListener("pagehide", close);
    child.addEventListener("keydown", shortcut);
    window.addEventListener("pagehide", dispose);
    return () => {
      window.removeEventListener("pagehide", dispose);
      dispose();
    };
  }, [child]);
  return <>
    <PoseGraphSurface
      props={props}
      editor={editor}
      popButton={
        <button type="button" onClick={pop} title="将姿态图弹出到独立窗口">
          <Icon name="externalLink" />{child ? "定位窗口" : "弹出画布"}
        </button>
      }
    />
    {popup && child && createPortal(<>
      <header className="panel-header">
        <strong>统一姿态图</strong><span className="panel-header-spacer" />
        <WindowControls target={child} />
      </header>
      <div style={{ flex: 1, minHeight: 0, display: "flex" }}>
        <PoseGraphSurface
          props={props}
          editor={editor}
          popButton={<button type="button" onClick={() => setPopup(null)}>收起窗口</button>}
        />
      </div>
    </>, popup)}
  </>;
}
