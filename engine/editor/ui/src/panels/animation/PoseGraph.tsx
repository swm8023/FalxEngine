import React, { useLayoutEffect, useMemo, useRef, useState } from "react";
import { Icon, type IconName } from "@/components/Icon";
import { clamp, type GraphSource, type Pair, type PoseGraph as Graph, type PoseNode, type Snapshot } from "@/core/animationGraph";
import type { Edit } from "@/core/animationDocuments";
import {
  addPoseSource, arrangePoseGraph, bypassPoseNode, canConnect, connectPose, defaultPoseGraph, deletePoseNode,
  freeSlots, inputActive, inputsOf, insertStage, motionBones, poseProblems, POSE_LIMIT, stageAllowed, unusedPoseNodes,
  type InputPort, type MotionBones, type Socket, type Stage,
} from "@/core/poseGraph";
import { NumberField, Pick } from "./Fields";
import { LocomotionFields } from "./LocomotionFields";
import "@/styles/animation-pose-graph.css";

type Tab = "节点" | "动作" | "IK" | "分层" | "片段";
type Props = { source: GraphSource; frame?: Snapshot; edit: Edit; readOnly: boolean; open: (tab: Tab) => void; bones: string[] };
type Selection = { node: string; port?: InputPort };
type Port = { node: string; port: InputPort | "out" };
const labels = {
  machine: "状态机", rest: "静息姿态", slot: "动作槽", clip: "片段", ik: "IK", blend: "双输入混合", output: "最终输出",
  inertial: "惯性过渡", gait: "步幅朝向", ground: "脚锁接地",
};
const icons: Record<PoseNode["kind"], IconName> = {
  machine: "hierarchy", rest: "cube", slot: "layers", clip: "film", ik: "locate", blend: "sliders", output: "activity",
  inertial: "activity", gait: "move", ground: "lock",
};
const tabs: Partial<Record<PoseNode["kind"], Tab>> = { machine: "节点", clip: "片段", slot: "动作", ik: "IK", blend: "分层" };
const percent = (n: number) => Math.round(n * 100) + "%";
const portLabel = (p: InputPort) => p === "input" ? "输入" : "输入 " + p.toUpperCase();

function detail(n: PoseNode, { source, frame }: Props, active = true) {
  const quality = active ? frame?.quality : null;
  switch (n.kind) {
    case "machine": return frame?.graph.state || source.initial || "未设置入口";
    case "rest": return "骨架默认姿态";
    case "clip": return n.clip;
    case "slot": return n.slot;
    case "ik": return (source.ik?.length ?? 0) + " 个约束";
    case "inertial": return n.duration.toFixed(2) + " s" + (quality ? " · 残留 " + percent(quality.inertia) : "");
    case "gait": return (quality?.stride ?? n.stride).toFixed(2) + "× · " + (quality?.yaw ?? n.yaw).toFixed(2) + " rad";
    case "ground": return quality ? "锁定 " + quality.locked + " / " + n.legs.length + " 脚" : n.legs.length + " 条腿链";
    case "blend": return (n.additive ? "叠加" : "混合") + " · " + (n.parameter || percent(n.alpha ?? 0.5));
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
    if (selected.kind === "output" || selected.kind === "machine") return;
    change(g => deletePoseNode(g, selected.id));
    select();
  };
  return { props, graph, selected, select, edge, to, live, rig, issues, notice, setNotice, change, connect, insert, remove };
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
  const { props: { source, frame, readOnly, open }, graph, selected: node, change, select, live, issues } = editor;
  const unused = useMemo(() => unusedPoseNodes(graph), [graph]);
  const detached = graph.nodes.filter(n => n.kind !== "machine" && n.kind !== "output" && unused.has(n.id));
  if (!node) return <aside className="apg-side"><div className="apg-group">请恢复默认链路。</div></aside>;
  const record = live.get(node.id);
  const tab = tabs[node.kind];
  const protectedNode = node.kind === "machine" || node.kind === "output";
  const slot = node.kind === "slot" ? source.slots.find(s => s.name === node.slot) : undefined;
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
        {node.kind === "machine" && <p>当前状态　{detail(node, editor.props)}<br />主片段　{frame?.graph.leader ?? "—"}</p>}
        {node.kind === "rest" && <p>提供骨架的静息姿态，可用于对照或混合。</p>}
        {node.kind === "ik" && <p>在此处求解 {source.ik?.length ?? 0} 个约束。
          {frame?.ik && " 当前瞄准 " + frame.ik.aim + "，肢体 " + frame.ik.limbs + "。"}</p>}
        {node.kind === "output" && <>
          <p>沿连线从左到右组合姿态。选中连线即可插入混合、动作槽、运动修正或 IK。</p>
          <dl className="apg-facts">
            <dt>当前状态</dt><dd>{frame?.graph.state || source.initial || "—"}</dd>
            <dt>已接入动作槽</dt><dd>{graph.nodes.filter(n => n.kind === "slot" && !unused.has(n.id)).length} / {source.slots.length}</dd>
            <dt>活跃节点</dt><dd>{frame?.pose_graph ? [...live.values()].filter(n => n.active).length : "—"}</dd>
            <dt>姿态缓冲</dt><dd>{frame?.pose_graph?.buffers ?? "—"}</dd>
          </dl>
        </>}
        {(node.kind === "inertial" || node.kind === "gait" || node.kind === "ground") &&
          <LocomotionFields node={node} source={source} edit={editor.props.edit} rig={editor.rig} frame={frame} readOnly={readOnly} />}
        {(node.kind === "clip" || node.kind === "slot" || node.kind === "blend") && <fieldset disabled={readOnly}>
          {node.kind === "clip" && <>
            <Pick label="采样片段" options={source.clips} value={node.clip}
              change={clip => change(g => Object.assign(g.nodes.find(n => n.id === node.id)!, { clip }))} />
            <p>跟随主片段相位采样，不触发额外事件或根运动。</p>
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
const portY = { a: 72, b: 100, input: 86, out: 86 };
type Camera = { x: number; y: number; scale: number };
type Drag = { id: number; start: Pair; view: Camera } & (
  | { kind: "pan" }
  | { kind: "move"; node: PoseNode }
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
  return [node.position[0] + (port === "out" ? width : 0), node.position[1] + portY[port]];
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

function Card({ node, editor, hover, armed }: { node: PoseNode; editor: Editor; hover?: Port; armed?: Port }) {
  const { props, selected, issues, live } = editor;
  const record = live.get(node.id);
  const problem = issues.get(node.id);
  const subtitle = detail(node, props, record?.active);
  const port = (name: Port["port"], filled: boolean) =>
    <span key={name} className="apg-port" data-port={name} data-filled={filled}
      data-hot={(hover?.node === node.id && hover.port === name) || (armed?.node === node.id && armed.port === name)}
      title={name === "out" ? "拖到输入端口" : portLabel(name) + " · 拖到来源端口"}
      style={{ top: portY[name], left: name === "out" ? width : 0 }}>
      <i />{name === "out" ? "输出" : name === "input" ? "输入" : name.toUpperCase()}
    </span>;
  return <div className="apg-card" data-pose-node={node.id} data-kind={node.kind} data-active={record?.active}
    data-error={!!problem} aria-pressed={node.id === selected?.id} role="button" tabIndex={0}
    aria-label={labels[node.kind] + " " + node.id} title={problem || node.id}
    style={{ width, height, transform: "translate(" + node.position[0] + "px," + node.position[1] + "px)" }}>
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
    {node.kind === "machine" && <span className="apg-phase">{props.frame?.graph.leader || "基础层"}</span>}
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
  { kind: "ik", label: "IK", hint: "在此执行 IK，每张图仅限一个" },
];

export function PoseGraph(props: Props) {
  const editor = useEditor(props);
  const { graph, select, edge, selected, issues, live, change, setNotice } = editor;
  const { source, readOnly, edit, frame } = props;
  const canvas = useRef<HTMLDivElement>(null);
  const drag = useRef<Drag | null>(null);
  const [size, setSize] = useState({ w: 980, h: 500 });
  const [manual, setManual] = useState<Camera>();
  const [moving, setMoving] = useState<PoseNode>();
  const [armed, setArmed] = useState<Port>();
  const [wire, setWire] = useState<{ start: Port; end: Pair; hover?: Port }>();
  const view = manual ?? fit(graph.nodes, size.w, size.h);
  const nodes = moving ? graph.nodes.map(n => n.id === moving.id ? moving : n) : graph.nodes;
  const byId = new Map(nodes.map(n => [n.id, n]));

  useLayoutEffect(() => {
    const el = canvas.current!;
    const observer = new ResizeObserver(() => {
      if (el.clientWidth && el.clientHeight) setSize({ w: el.clientWidth, h: el.clientHeight });
    });
    observer.observe(el);
    return () => observer.disconnect();
  }, []);
  useLayoutEffect(() => {
    const el = canvas.current!;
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
    setWire(undefined);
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
      select({ node: path.dataset.poseEdge!, port: path.dataset.input as InputPort });
      return;
    }
    if (node) {
      select({ node: node.id });
      if (readOnly) return;
      drag.current = startPort ? { ...initial, kind: "wire", startPort } : { ...initial, kind: "move", node };
    } else {
      if (edge) select({ node: edge.node });
      drag.current = { ...initial, kind: "pan" };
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
    } else if (state.kind === "move") {
      const node = state.node;
      const position: Pair = [Math.round(node.position[0] + dx / c.scale), Math.round(node.position[1] + dy / c.scale)];
      setManual(c);
      if (finish) change(g => {
        const item = g.nodes.find(n => n.id === node.id);
        if (item) item.position = position;
      });
      else setMoving({ ...node, position });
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
    if (e.key === "Escape") {
      resetDrag();
      setArmed(undefined);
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
        </div>
        <span className="apg-spacer" />
        <button data-action="layout" disabled={readOnly} onClick={() => { change(arrangePoseGraph); setManual(undefined); }}>
          <Icon name="layout" />自动排列
        </button>
        <button onClick={() => setManual(undefined)} data-action="fit"><Icon name="focus" />适应</button>
        <button aria-label="缩小姿态图" onClick={() => changeZoom(0.8)}><Icon name="minus" /></button>
        <output>{percent(view.scale)}</output>
        <button aria-label="放大姿态图" onClick={() => changeZoom(1.25)}><Icon name="plus" /></button>
      </div>
      <div className="apg-canvas" data-testid="pose-canvas" ref={canvas} tabIndex={0} onKeyDown={key}
        onPointerDown={down} onPointerMove={e => pointer(e, false)} onPointerUp={e => pointer(e, true)}
        onLostPointerCapture={resetDrag} onPointerCancel={resetDrag}
        style={{ backgroundPosition: view.x + "px " + view.y + "px", backgroundSize: Math.max(8, view.scale * 20) + "px " + Math.max(8, view.scale * 20) + "px" }}>
        <div className="apg-stats">
          <span><Icon name="hierarchy" />{authored ? "自定义姿态图" : "默认链路预览"}</span>
          <span>{nodes.length} 节点</span>
          {frame?.pose_graph && <span>{frame.pose_graph.buffers} 缓冲</span>}
          {readOnly && <span>只读</span>}
        </div>
        <div className="apg-world" data-compact={view.scale < 0.55} data-mini={view.scale < 0.36} style={{
          transform: "translate(" + view.x + "px," + view.y + "px) scale(" + view.scale + ")",
          "--apg-text": clamp(1 / view.scale, 1, 1.45),
        } as React.CSSProperties}>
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
          </svg>
          {nodes.map(node => <Card key={node.id} node={node} editor={editor} hover={wire?.hover} armed={armed} />)}
        </div>
      </div>
      <div className="apg-status">
        {!!issues.size && <button onClick={() => select({ node: [...issues.keys()][0] })}>
          <Icon name="warning" />{issues.size} 项待处理
        </button>}
        <span role="status">{editor.notice || (edge ? edge.node + " · " + portLabel(edge.port) + "　可在此插入节点"
          : wire || armed ? "选择另一端口完成连接 · Esc 取消"
          : readOnly ? "只读模式 · 拖动空白处平移，滚轮缩放"
          : "拖动端口连接或替换 · 选中连线后可插入节点 · 滚轮缩放")}</span>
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
