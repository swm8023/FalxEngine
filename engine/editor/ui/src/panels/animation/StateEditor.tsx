import React, { useRef, useState } from "react";
import {
  asValue, clamp, scalar, unique, valueKind, type BlendPoint, type Condition, type Expr, type GraphSource,
  type Inputs, type Pose, type Snapshot, type StateGroup, type TransitionCurve, type ValueKind,
} from "@/core/animationGraph";
import { BlendSpaceCanvas } from "./BlendSpaceCanvas";
import { ConditionExprEditor, TransitionCurveSelect } from "./ConditionExprEditor";
import { NameField, NumberField, Order, Pick, Remove, Section, TypedValue, type EditorProps } from "./Fields";
import "@/styles/animation-nodes.css";

const types = { float: "浮点", int: "整数", bool: "布尔", trigger: "触发器" };
export const kinds = { clip: "单片段", blend1d: "一维混合", blend2d: "二维混合", select: "条件选择", reference: "引用姿态" };
const comparisons = { eq: "＝", ne: "≠", lt: "＜", le: "≤", gt: "＞", ge: "≥" };
export type StateProps = EditorProps & {
  inputs: Inputs; override: (values: Inputs) => void; active?: string; frame?: Snapshot;
};

export function Parameters({ source, edit }: EditorProps) {
  return <Section title="参数" add={() => edit(g => {
    g.parameters.push({ name: unique(g.parameters, "speed"), default: { float: 0 } });
  })}>
    <p>默认值会随图保存。调试时可在「预览输入」单独覆盖。</p>
    {source.parameters.map((p, i) => <div className="ag-item" key={i}>
      <div className="ag-row">
        <NameField source={source} edit={edit} list="parameters" index={i} />
        <select aria-label="参数类型" value={valueKind(p.default)} onChange={e => edit(g => {
          const value = asValue(e.target.value as ValueKind);
          g.parameters[i].default = value;
          for (const t of g.transitions) for (const c of t.conditions) if (c.parameter === p.name) {
            c.value = value;
            c.op = "eq";
          }
        })}>
          {Object.entries(types).map(([v, text]) => <option key={v} value={v}>{text}</option>)}
        </select>
        <Remove label="参数" onClick={() => edit(g => { g.parameters.splice(i, 1); })} />
      </div>
      <div className="ag-row">
        <TypedValue label="默认值" value={p.default} change={(v, group) => edit(g => { g.parameters[i].default = v; }, group)} />
        {valueKind(p.default) === "trigger" && (
          <label className="ag-check" title="触发器被状态转移消耗后自动复位">
            <input type="checkbox" checked={p.auto_reset ?? true}
              onChange={e => edit(g => { g.parameters[i].auto_reset = e.target.checked; })} />自动复位
          </label>
        )}
      </div>
    </div>)}
  </Section>;
}

// A reference is legal only if the whole chain resolves and does not
// return to the definition being edited. Imported cycles stay repairable.
function resolvePose(source: GraphSource, pose: Pose, owner?: string) {
  const seen = new Set<string>();
  while (pose.kind === "reference") {
    const name = pose.name;
    if (name === owner || seen.has(name)) return;
    seen.add(name);
    const next = source.poses?.find(p => p.name === name);
    if (!next) return;
    pose = next.pose;
  }
  return pose;
}

function makePose(source: GraphSource, kind: Exclude<Pose["kind"], "reference">, old: Pose): Pose {
  const clip = (i: number) => source.clips[i]?.name ?? source.clips[0]?.name ?? "";
  const parameter = (type: "float" | "bool", name: string, except = "") => {
    const existing = source.parameters.find(p => valueKind(p.default) === type && p.name !== except);
    if (existing) return existing.name;
    const key = unique(source.parameters, name);
    source.parameters.push({ name: key, default: asValue(type) });
    return key;
  };
  if (kind === "clip") return { kind, clip: "samples" in old ? old.samples[0]?.clip ?? clip(0) : clip(0) };
  if (kind === "select") return { kind, parameter: parameter("bool", "enabled"), off: clip(0), on: clip(1) };
  const x = "x" in old ? old.x : parameter("float", "speed");
  const samples = "samples" in old ? [...old.samples] : [
    { x: 0, y: 0, clip: old.kind === "clip" ? old.clip : clip(0) }, { x: 1, y: 0, clip: clip(1) },
  ];
  if (kind === "blend1d") return { kind, x, samples };
  if (samples.length >= 2 && samples.every(p => p.y === samples[0].y))
    samples.push({ x: samples[0].x, y: samples[0].y + 1, clip: clip(samples.length) });
  return { kind, x, y: parameter("float", "direction", x), samples };
}

type Blend = Extract<Pose, { samples: BlendPoint[] }>;
function BlendPad({ pose, inputs, override, source, frame }: StateProps & { pose: Blend }) {
  const two = pose.kind === "blend2d";
  const xs = pose.samples.map(p => p.x);
  const ys = pose.samples.map(p => p.y);
  const x0 = Math.min(...xs), y0 = Math.min(...ys);
  const dx = Math.max(...xs) - x0 || 1, dy = Math.max(...ys) - y0 || 1;
  const point = (x: number, y: number) => ({
    left: clamp((x - x0) / dx, 0, 1) * 100 + "%",
    bottom: two ? clamp((y - y0) / dy, 0, 1) * 100 + "%" : "50%",
  });
  const set = (e: React.PointerEvent<HTMLDivElement>) => {
    const r = e.currentTarget.getBoundingClientRect();
    const v = (u: number, start: number, size: number) => ({ float: +(start + size * clamp(u, 0, 1)).toFixed(3) });
    const values: Inputs = { [pose.x]: v((e.clientX - r.left) / r.width, x0, dx) };
    if (two) values[pose.y] = v((r.bottom - e.clientY) / r.height, y0, dy);
    override(values);
  };
  if (!pose.samples.length) return null;
  const x = scalar(inputs[pose.x] ?? { float: 0 });
  const y = two ? scalar(inputs[pose.y] ?? { float: 0 }) : 0;
  // Draw the compiled triangulation and use the actual clip contributions.
  // Repeated sample points can contribute to the same clip. The player
  // already merged these weights, so show each clip exactly once.
  const triangles = two ? frame?.graph.triangles ?? [] : [];
  const weights = new Map<string, number>();
  for (const sample of frame?.samples ?? []) {
    if (sample.slot != null) continue;
    const name = source.clips[sample.clip]?.name;
    if (name) weights.set(name, (weights.get(name) ?? 0) + sample.weight);
  }
  const liveX = scalar(frame?.graph.parameters[pose.x] ?? { float: x });
  const liveY = two ? scalar(frame?.graph.parameters[pose.y] ?? { float: y }) : 0;
  return <div className="ag-pad">
    <div className={two ? "ag-domain" : "ag-domain ag-1d"} aria-label="拖动调整混合预览"
      onPointerDown={e => { e.currentTarget.setPointerCapture(e.pointerId); set(e); }}
      onPointerMove={e => { if (e.currentTarget.hasPointerCapture(e.pointerId)) set(e); }}>
      {two && <svg className="agn-triangles" viewBox="0 0 100 100" preserveAspectRatio="none" aria-label="运行时混合三角形">
        {triangles.map((tri, i) => {
          if (tri.length !== 3) return null;
          const sides = tri.map(([a, b], j) => {
            const [c, d] = tri[(j + 1) % 3];
            return (c - a) * (liveY - b) - (d - b) * (liveX - a);
          });
          const inside = sides.every(n => n >= 0) || sides.every(n => n <= 0);
          return <polygon key={i} data-active={inside} vectorEffect="non-scaling-stroke"
            points={tri.map(([a, b]) => [(a - x0) / dx * 100, 100 - (b - y0) / dy * 100].join(",")).join(" ")} />;
        })}
      </svg>}
      {pose.samples.map((s, i) => <span key={i} style={point(s.x, s.y)} title={s.clip}
        data-contributing={!!weights.get(s.clip)}>{i + 1}</span>)}
      <i style={point(x, y)} />
    </div>
    <output>拖动预览　{pose.x} {x.toFixed(2)}{two && "　" + pose.y + " " + y.toFixed(2)}</output>
    {two && <small>{triangles.length ? "运行时三角形 · " + triangles.length : "激活此姿态后显示运行时三角形"}</small>}
    {frame && <div className="agn-weights" aria-label="基础层实际片段权重">
      {[...weights].map(([name, weight]) => <div key={name}>
        <span title={name}>{name}</span><progress max={1} value={weight} /><code>{(weight * 100).toFixed(1)}%</code>
      </div>)}
    </div>}
  </div>;
}

function PoseEditor({ props, list, index, choosePose }: {
  props: StateProps; list: "states" | "poses"; index: number; choosePose: (index: number) => void;
}) {
  const { source, edit, frame } = props;
  const item = source[list]![index];
  const { pose } = item;
  const poses = source.poses ?? [];
  const owner = list === "poses" ? item.name : undefined;
  const options = poses.filter(p => p.name !== owner && resolvePose(source, p.pose, owner));
  const resolved = resolvePose(source, pose, owner);
  const current = source.states.find(s => s.name === frame?.graph.state);
  const live = list === "states" ? current === item : !!(current && resolved && resolvePose(source, current.pose) === resolved);
  const change = (next: Pose, group?: object) => edit(g => { g[list]![index].pose = next; }, group);
  const floats = source.parameters.filter(p => valueKind(p.default) === "float");
  const bools = source.parameters.filter(p => valueKind(p.default) === "bool");
  const dragGroups = useRef(new Map<string, object>());
  const groupFor = (token?: string) => {
    if (!token) return undefined;
    let obj = dragGroups.current.get(token);
    if (!obj) {
      obj = {};
      dragGroups.current.set(token, obj);
    }
    return obj;
  };
  const liveXVal = scalar(props.inputs[("x" in pose ? pose.x : "")] ?? { float: 0 });
  const liveYVal = pose.kind === "blend2d" ? scalar(props.inputs[pose.y] ?? { float: 0 }) : 0;
  const setSample = (i: number, patch: Partial<BlendPoint>, group?: object) => {
    if ("samples" in pose) change({ ...pose, samples: pose.samples.map((s, j) => j === i ? { ...s, ...patch } : s) }, group);
  };
  return <>
    <div className="ag-row">
      <NameField source={source} edit={edit} list={list} index={index} />
      <label className="ag-field">姿态
        <select aria-label="姿态类型" value={pose.kind} onChange={e => edit(g => {
          const state = g[list]![index];
          const kind = e.target.value as Pose["kind"];
          state.pose = kind === "reference"
            ? { kind, name: options[0].name }
            : makePose(g, kind, resolvePose(g, state.pose) ?? state.pose);
        })}>
          {Object.entries(kinds).map(([key, label]) =>
            <option key={key} value={key} disabled={key === "reference" && !options.length}>{label}</option>)}
        </select>
      </label>
    </div>
    {pose.kind === "reference" ? <>
      <Pick label="共享姿态" options={options} value={pose.name} change={name => change({ kind: "reference", name })} />
      <div className="ag-row">
        <button disabled={!poses.some(p => p.name === pose.name)}
          onClick={() => choosePose(poses.findIndex(p => p.name === pose.name))}>编辑共享姿态</button>
        <button disabled={!resolved} onClick={() => resolved && change(structuredClone(resolved))}>转为独立姿态</button>
      </div>
      {!resolved && <p role="alert">引用缺失或形成循环，请重新选择姿态。</p>}
      {resolved && "samples" in resolved && <BlendPad {...props} frame={live ? frame : undefined} pose={resolved} />}
    </> : <button onClick={() => {
      edit(g => {
        const library = g.poses ??= [];
        const name = unique(library, item.name + "_Pose");
        const state = g[list]![index];
        library.push({ name, pose: state.pose });
        state.pose = { kind: "reference", name };
      });
      choosePose(poses.length);
    }}>提取为共享姿态</button>}
    {pose.kind === "clip" && <Pick label="播放片段" value={pose.clip} options={source.clips} change={clip => change({ ...pose, clip })} />}
    {pose.kind === "select" && <>
      <Pick label="开关" options={bools} value={pose.parameter} change={parameter => change({ ...pose, parameter })} />
      <div className="ag-row">
        <Pick label="关闭" options={source.clips} value={pose.off} change={off => change({ ...pose, off })} />
        <Pick label="开启" options={source.clips} value={pose.on} change={on => change({ ...pose, on })} />
      </div>
    </>}
    {"samples" in pose && <>
      <div className="ag-row">
        <Pick label="X 轴" value={pose.x} options={floats} change={x => change({ ...pose, x })} />
        {pose.kind === "blend2d" && <Pick label="Y 轴" value={pose.y} options={floats}
          change={y => change({ ...pose, y })} />}
      </div>
      {pose.kind === "blend2d" ? (
        <BlendSpaceCanvas
          samples={pose.samples}
          clips={source.clips.map(c => c.name)}
          xParam={pose.x}
          yParam={pose.y}
          liveX={liveXVal}
          liveY={liveYVal}
          runtimeTriangles={live ? frame?.graph.triangles : undefined}
          onChangeSamples={(next, token) => change({ ...pose, samples: next }, groupFor(token))}
          onScrubParams={(x, y) => props.override({ [pose.x]: { float: x }, [pose.y]: { float: y } })}
        />
      ) : (
        <BlendPad {...props} frame={live ? frame : undefined} pose={pose} />
      )}
      {pose.samples.map((p, i) => <div className="ag-row" key={i}>
        <b>{i + 1}</b>
        <Pick label="采样" value={p.clip} options={source.clips} change={clip => setSample(i, { clip })} />
        <NumberField label="X" value={p.x} change={(x, group) => setSample(i, { x }, group)} />
        {pose.kind === "blend2d" && <NumberField label="Y" value={p.y} change={(y, group) => setSample(i, { y }, group)} />}
        <Remove label="采样点" onClick={() => change({ ...pose, samples: pose.samples.filter((_, j) => j !== i) })} />
      </div>)}
      <button onClick={() => change({ ...pose, samples: [...pose.samples, {
        x: Math.max(-1, ...pose.samples.map(p => p.x)) + 1, y: 0, clip: source.clips[0]?.name || "",
      }] })}>＋ 采样点</button>
    </>}
  </>;
}

function Transitions({ editor, from }: { editor: NodeEditor; from: string }) {
  const { source, edit } = editor.props;
  const parameters = source.parameters;
  const targets = [...source.states, ...source.groups ?? []];
  const to = targets.find(s => s.name !== from)?.name;
  const exits = source.transitions.map((t, i) => ({ t, i })).filter(({ t }) => t.from === from);
  const condition = (i: number, j: number, patch: Partial<Condition>, group?: object) =>
    edit(g => Object.assign(g.transitions[i].conditions[j], patch), group);
  return <Section title="转移" disabled={!to} add={() => to && editor.connect(from, to)}>
    <p>{from === "*" ? "全局转移" : editor.list === "groups" ? from + " 的成员共享这些转移" : "从 " + from + " 出发"}。
      先判断状态，再由内到外判断组，最后判断全局。同级从上到下，需满足全部条件。</p>
    {exits.map(({ t, i }, order) => <div key={i} className="ag-item agn-exit" data-selected={editor.edge === i}>
      <div className="ag-row">
        <button aria-label={"选中转移 " + (order + 1)} aria-pressed={editor.edge === i}
          onClick={() => editor.go(from, i)}>{order + 1} →</button>
        <Pick label="目标" value={t.to} options={targets} change={v => edit(g => { g.transitions[i].to = v; })} />
        <Order index={order} length={exits.length} move={next => {
          const j = exits[next].i;
          edit(g => { [g.transitions[i], g.transitions[j]] = [g.transitions[j], g.transitions[i]]; });
          editor.go(from, j);
        }} />
        <Remove label="转移" onClick={() => editor.removeEdge(i)} />
      </div>
      <div className="ag-row">
        <NumberField label="淡化秒" min={0} value={t.duration} change={(v, k) => edit(g => { g.transitions[i].duration = v; }, k)} />
        <TransitionCurveSelect value={t.curve}
          onChange={(curve: TransitionCurve) => edit(g => { g.transitions[i].curve = curve; })} />
        <label className="ag-check" title="允许此转移抢占正在进行的过渡"><input type="checkbox"
          checked={!!t.interrupt} onChange={e => edit(g => { g.transitions[i].interrupt = e.target.checked; })} />允许打断</label>
        <label className="ag-check"><input type="checkbox" checked={t.exit_phase != null}
          onChange={e => edit(g => { g.transitions[i].exit_phase = e.target.checked ? 1 : null; })} />退出相位</label>
        {t.exit_phase != null && <NumberField label="相位" value={t.exit_phase} min={0} max={1}
          change={(v, k) => edit(g => { g.transitions[i].exit_phase = v; }, k)} />}
      </div>
      {t.expr ? (
        <div className="ag-expr-wrap">
          <div className="ag-row">
            <strong>V2 条件表达式</strong>
            <button type="button" onClick={() => edit(g => { g.transitions[i].expr = null; })}>切换为简单条件</button>
          </div>
          <ConditionExprEditor
            expr={t.expr}
            parameters={parameters}
            onChange={(nextExpr: Expr | null) => edit(g => { g.transitions[i].expr = nextExpr; })}
          />
        </div>
      ) : <>
        {t.conditions.map((c, j) => <div key={j} className="ag-row">
          <Pick label="参数" options={parameters} value={c.parameter} change={parameter =>
            condition(i, j, { parameter, op: "eq", value: parameters.find(p => p.name === parameter)!.default })} />
          <select aria-label="比较" value={c.op} onChange={e => condition(i, j, { op: e.target.value as Condition["op"] })}>
            {Object.entries(comparisons).slice(0, ["bool","trigger"].includes(valueKind(c.value)) ? 2 : 6)
              .map(([op, text]) => <option key={op} value={op}>{text}</option>)}
          </select>
          <TypedValue label="值" value={c.value} change={(value, k) => condition(i, j, { value }, k)} />
          <Remove label="条件" onClick={() => edit(g => { g.transitions[i].conditions.splice(j, 1); })} />
        </div>)}
        <div className="ag-row">
          <button disabled={!parameters.length} title={!parameters.length ? "先添加参数" : undefined} onClick={() => edit(g => {
            const p = parameters[0];
            const kind = valueKind(p.default);
            g.transitions[i].conditions.push({
              parameter: p.name, op: "eq", value: asValue(kind, kind === "bool" || kind === "trigger" ? 1 : 0),
            });
          })}>＋ 条件</button>
          <button type="button" title="启用 AND/OR/NOT 组合与 remaining_time 表达式" onClick={() => edit(g => {
            const first = parameters[0];
            const seed: Expr = first
              ? { kind: "compare", lhs: { kind: "param", name: first.name }, op: "eq", rhs: { kind: "const", value: first.default } }
              : { kind: "compare", lhs: { kind: "remaining_ratio" }, op: "le", rhs: { kind: "const", value: { float: 0.2 } } };
            g.transitions[i].expr = { kind: "all", items: [seed] };
          })}>改用 V2 表达式</button>
        </div>
      </>}
    </div>)}
  </Section>;
}

function parentOf(groups: StateGroup[], name: string) {
  return groups.find(g => g.members.includes(name));
}

// Removing a group's only child would leave it without a legal entry.
// Dissolving the group explicitly promotes the child and preserves its pose.
function soleParent(groups: StateGroup[], name: string) {
  const parent = parentOf(groups, name);
  return parent?.members.length === 1 ? parent : undefined;
}

function ancestors(groups: StateGroup[], name: string) {
  const chain = new Set<string>();
  while (name && !chain.has(name)) {
    chain.add(name);
    name = parentOf(groups, name)?.name ?? "";
  }
  return chain;
}

function replaceMember(parent: StateGroup | undefined, name: string, members: string[], initial?: string) {
  if (!parent) return;
  parent.members.splice(parent.members.indexOf(name), 1, ...members);
  if (parent.initial === name) parent.initial = initial || parent.members[0] || "";
}

function reparent(g: GraphSource, member: string, target: string) {
  const groups = g.groups ?? [];
  const parent = parentOf(groups, member);
  if (parent?.name === target || parent?.members.length === 1 || ancestors(groups, target).has(member)) return;
  replaceMember(parent, member, []);
  const next = groups.find(group => group.name === target);
  if (next) {
    next.members.push(member);
    if (!next.initial) next.initial = member;
  }
}

type Selection = { list: "states" | "groups" | "poses" | "global"; index: number; edge?: number };
const first: Selection = { list: "states", index: 0 };

// The list and both canvas viewports share one selection. Only edits to the
// source enter document history. Selection, drag previews and cameras do not.
export function useNodeEditor(props: StateProps) {
  const { source, edit, frame, active } = props;
  const groups = source.groups ?? [];
  const poses = source.poses ?? [];
  const [selection, setSelection] = useState<Selection>(first);
  const [link, setLink] = useState(false);
  const { list, index } = selection.list === "global" || source[selection.list]?.[selection.index] ? selection : first;
  const name = list === "global" ? "*" : source[list]?.[index]?.name;
  const from = list === "poses" ? undefined : name;
  const edge = selection.edge != null && source.transitions[selection.edge]?.from === from ? selection.edge : undefined;
  const nodes = [
    ...source.states.map(s => ({ name: s.name, detail: kinds[s.pose.kind], kind: "state" })),
    ...groups.map(g => ({ name: g.name, detail: "分组 · " + g.members.length + " 个成员", kind: "group" })),
    { name: "*", detail: "全局转移", kind: "global" },
  ];
  const live = new Set([...(frame?.graph.path ?? []), active ?? frame?.graph.state]);
  const select = (next: Selection, linking = false) => {
    setSelection(next);
    setLink(linking);
  };
  const choosePose = (index: number) => select({ list: "poses", index });
  const go = (name: string, edge?: number, linking = false) => {
    const state = source.states.findIndex(s => s.name === name);
    if (state >= 0) select({ list: "states", index: state, edge }, linking);
    else if (name === "*") select({ list: "global", index: 0, edge }, linking);
    else select({ list: "groups", index: groups.findIndex(g => g.name === name), edge }, linking);
  };
  const connect = (start: string, to: string) => {
    if (start === to || to === "*") return;
    edit(g => { g.transitions.push({ from: start, to, duration: 0.15, exit_phase: null, conditions: [], interrupt: false }); });
    go(start, source.transitions.length);
  };
  const choose = (target: string) => {
    if (link && from && target !== from && target !== "*") connect(from, target);
    else go(target);
  };
  const removeEdge = (i: number) => {
    edit(g => { g.transitions.splice(i, 1); });
    if (from) go(from);
  };
  const addState = () => {
    select({ list: "states", index: source.states.length });
    edit(g => {
      const name = unique(nodes, "State");
      g.states.push({ name, pose: { kind: "clip", clip: g.clips[0]?.name ?? "" } });
      if (!g.initial) g.initial = name;
      if (list === "groups" && from) reparent(g, name, from);
    });
  };
  const addGroup = () => {
    if (!from || from === "*") return;
    select({ list: "groups", index: groups.length });
    edit(g => {
      const name = unique(nodes, "Group");
      const items = g.groups ??= [];
      replaceMember(parentOf(items, from), from, [name], name);
      items.push({ name, initial: from, members: [from] });
      if (g.initial === from) g.initial = name;
    });
  };
  const addPose = () => {
    choosePose(poses.length);
    edit(g => {
      (g.poses ??= []).push({ name: unique(poses, "Pose"), pose: { kind: "clip", clip: g.clips[0]?.name ?? "" } });
    });
  };
  const remove = () => {
    if (list === "global" || !name || (list === "states" && soleParent(groups, name))) return;
    select(first);
    edit(g => {
      if (list === "poses") {
        const [removed] = g.poses!.splice(index, 1);
        // Keep other users of a shared pose playable when its definition goes away.
        for (const item of [...g.states, ...g.poses!]) {
          if (item.pose.kind === "reference" && item.pose.name === name) item.pose = structuredClone(removed.pose);
        }
        return;
      }
      const group = list === "groups" ? g.groups![index] : undefined;
      g[list]!.splice(index, 1);
      replaceMember(parentOf(g.groups ?? [], name), name, group?.members ?? [], group?.initial);
      if (g.initial === name) g.initial = group?.initial || g.states[0]?.name || "";
      g.transitions = g.transitions.filter(t => t.from !== name && t.to !== name);
      if (g.layout) delete g.layout[name];
    });
  };
  return {
    props, nodes, live, list, index, from, edge, link, setLink, choosePose, go, choose, connect,
    removeEdge, addState, addGroup, addPose, remove,
  };
}

export type NodeEditor = ReturnType<typeof useNodeEditor>;

function Membership({ editor, name }: { editor: NodeEditor; name: string }) {
  const { source, edit } = editor.props;
  const groups = source.groups ?? [];
  const parent = parentOf(groups, name);
  const group = editor.list === "groups" ? groups[editor.index] : undefined;
  const parents = groups.filter(g => !ancestors(groups, g.name).has(name));
  const path = ancestors(groups, name);
  const available = editor.nodes.filter(n => n.name !== "*" && !path.has(n.name) &&
    !group?.members.includes(n.name) && !soleParent(groups, n.name));
  return <>
    {parent?.members.length === 1 ? <div className="ag-row agn-member">
      <button onClick={() => editor.go(parent.name)}>所属组 · {parent.name}</button>
      <small>组内仅此成员。要移出，请先添加其他成员或删除所属组。</small>
    </div> : !!groups.length && <Pick label="所属组" value={parent?.name ?? ""} options={parents} empty="顶层"
      change={next => edit(g => reparent(g, name, next))} />}
    {group && <>
      <NameField {...editor.props} list="groups" index={editor.index} />
      <Pick label="入口成员" value={group.initial} options={group.members.map(name => ({ name }))}
        change={next => edit(g => { g.groups![editor.index].initial = next; })} />
      <Pick label="加入成员" value="" options={available} empty="从其他位置移入…"
        change={child => { if (child) edit(g => reparent(g, child, name)); }} />
      {group.members.map(member => <div className="ag-row agn-member" key={member}>
        <button onClick={() => editor.go(member)}>{group.initial === member && "▶ "}{member}</button>
        <button disabled={group.members.length === 1} title={group.members.length === 1 ? "分组至少需要一个成员" : undefined}
          onClick={() => edit(g => reparent(g, member, ""))}>移至顶层</button>
      </div>)}
      {!group.members.length && <p role="alert">分组需要至少一个成员。请选择成员或添加状态。</p>}
      <p>删除分组会保留成员，并移除该组的转移。</p>
    </>}
  </>;
}

export function NodeInspector({ editor, children }: { editor: NodeEditor; children?: React.ReactNode }) {
  const { props, list, index, from, nodes, link, setLink, choosePose } = editor;
  const { source, edit } = props;
  const poses = source.poses ?? [];
  const node = from && from !== "*";
  return <>
    <Section title="状态" add={editor.addState}>
      {children}
      <div className="ag-row">
        <button onClick={editor.addGroup} aria-label="添加分组" disabled={!node}
          title="将选中的状态或组放入一个新分组">＋ 分组</button>
        <button onClick={editor.addPose} aria-label="添加共享姿态">＋ 共享姿态</button>
        {!!poses.length && <Pick label="姿态库" value={list === "poses" ? poses[index].name : ""}
          options={poses} change={name => choosePose(poses.findIndex(p => p.name === name))} />}
      </div>
      {from && <div className="ag-row">
        {node && <button aria-pressed={from === source.initial} onClick={() => edit(g => { g.initial = from; })}>设为入口</button>}
        <button disabled={!nodes.some(n => n.name !== "*" && n.name !== from)} aria-pressed={link}
          onClick={() => setLink(!link)}>{link ? "点击目标状态" : "连接转移"}</button>
        {node && (list === "groups" || !soleParent(source.groups ?? [], from)) &&
          <Remove label={list === "groups" ? "分组" : "状态"} onClick={editor.remove} />}
      </div>}
      {node && <Membership editor={editor} name={from} />}
      {list === "poses" && <div className="ag-row">
        <strong>共享姿态</strong>
        <small>删除时会将内容复制到引用处</small>
        <Remove label="共享姿态" onClick={editor.remove} />
      </div>}
      {(list === "states" || list === "poses") && source[list]?.[index] &&
        <PoseEditor key={list + index} props={props} list={list} index={index} choosePose={choosePose} />}
      {!from && list !== "poses" && <p>添加状态后可设置入口、分组和转移。</p>}
    </Section>
    {from && <Transitions editor={editor} from={from} />}
    <Section title="次级状态机 (V2)" add={() => edit(g => {
      const machines = g.machines ??= [];
      const name = unique(machines, "UpperBody");
      const firstClip = g.clips[0]?.name ?? "";
      machines.push({
        name,
        initial: firstClip || "Idle",
        states: [{ name: firstClip || "Idle", pose: { kind: "clip", clip: firstClip } }],
        groups: [],
        transitions: [],
      });
    })}>
      <p>可供 V2 姿态图中的次级状态机节点独立驱动（例如上半身瞄准/施法状态机）。</p>
      {(source.machines ?? []).map((m, mi) => (
        <div className="ag-item" key={mi}>
          <div className="ag-row">
            <NameField source={source} edit={edit} list="machines" index={mi} />
            <small>{m.states.length} 状态 · {m.transitions.length} 转移</small>
            <Remove label="次级状态机" onClick={() => edit(g => { g.machines?.splice(mi, 1); })} />
          </div>
          <div className="ag-row">
            <Pick label="入口状态" value={m.initial} options={m.states}
              change={initial => edit(g => { g.machines![mi].initial = initial; })} />
            <button type="button" onClick={() => edit(g => {
              const target = g.machines![mi];
              const stName = unique(target.states, "State");
              target.states.push({ name: stName, pose: { kind: "clip", clip: g.clips[0]?.name ?? "" } });
              if (!target.initial) target.initial = stName;
            })}>＋ 状态</button>
          </div>
        </div>
      ))}
    </Section>
  </>;
}

export function StateEditor(props: StateProps) {
  const editor = useNodeEditor(props);
  const { source } = props;
  return <NodeInspector editor={editor}>
    <div className="ag-nodes">
      {editor.nodes.map(n => <button key={n.name} aria-pressed={n.name === editor.from} data-live={editor.live.has(n.name)}
        onClick={() => editor.choose(n.name)}>
        <strong>{source.initial === n.name ? "▶ " : ""}{n.name === "*" ? "任意状态" : n.name}</strong>
        <small>{n.detail}</small>
        {source.transitions.filter(t => t.from === n.name).map((t, j) =>
          <span key={j}>{t.interrupt ? "⚡ " : ""}→ {t.to}</span>)}
      </button>)}
    </div>
  </NodeInspector>;
}
