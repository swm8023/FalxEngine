import React, { useState } from "react";
import {
  asValue, clamp, scalar, unique, valueKind, type BlendPoint, type Condition, type GraphSource,
  type Inputs, type Pose, type ValueKind,
} from "@/core/animationGraph";
import { NameField, NumberField, Order, Pick, Remove, Section, TypedValue, type EditorProps } from "./Fields";

const types = { float: "浮点", int: "整数", bool: "布尔", trigger: "触发器" };
const kinds = { clip: "单片段", blend1d: "一维混合", blend2d: "二维混合", select: "条件选择" };
const comparisons = { eq: "＝", ne: "≠", lt: "＜", le: "≤", gt: "＞", ge: "≥" };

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
      <TypedValue label="默认值" value={p.default} change={(v, group) => edit(g => { g.parameters[i].default = v; }, group)} />
    </div>)}
  </Section>;
}

function makePose(source: GraphSource, kind: Pose["kind"], old: Pose): Pose {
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
  const samples = "samples" in old ? old.samples : [
    { x: 0, y: 0, clip: clip(0) }, { x: 1, y: 0, clip: clip(1) },
  ];
  if (kind === "blend1d") return { kind, x, samples };
  if (samples.length === 2) samples.push({ x: 0, y: 1, clip: clip(2) });
  return { kind, x, y: parameter("float", "direction", x), samples };
}

type Blend = Extract<Pose, { samples: BlendPoint[] }>;
function BlendPad({ pose, inputs, override }: {
  pose: Blend; inputs: Inputs; override: (values: Inputs) => void;
}) {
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
  return <div className="ag-pad">
    <div className={two ? "ag-domain" : "ag-domain ag-1d"} aria-label="拖动调整混合预览"
      onPointerDown={e => { e.currentTarget.setPointerCapture(e.pointerId); set(e); }}
      onPointerMove={e => { if (e.currentTarget.hasPointerCapture(e.pointerId)) set(e); }}>
      {pose.samples.map((s, i) => <span key={i} style={point(s.x, s.y)} title={s.clip}>{i + 1}</span>)}
      <i style={point(x, y)} />
    </div>
    <output>拖动预览　{pose.x} {x.toFixed(2)}{two && "　" + pose.y + " " + y.toFixed(2)}</output>
  </div>;
}

type StateProps = EditorProps & { inputs: Inputs; override: (values: Inputs) => void; active?: string };
function PoseEditor({ source, edit, index, inputs, override }: StateProps & { index: number }) {
  const pose = source.states[index].pose;
  const change = (next: Pose, group?: object) => edit(g => { g.states[index].pose = next; }, group);
  const floats = source.parameters.filter(p => valueKind(p.default) === "float");
  const bools = source.parameters.filter(p => valueKind(p.default) === "bool");
  const setSample = (i: number, patch: Partial<BlendPoint>, group?: object) => {
    if ("samples" in pose) change({ ...pose, samples: pose.samples.map((s, j) => j === i ? { ...s, ...patch } : s) }, group);
  };
  return <>
    <div className="ag-row">
      <NameField source={source} edit={edit} list="states" index={index} />
      <label className="ag-field">姿态
        <select aria-label="姿态类型" value={pose.kind} onChange={e => edit(g => {
          const state = g.states[index];
          state.pose = makePose(g, e.target.value as Pose["kind"], state.pose);
        })}>
          {Object.entries(kinds).map(([key, label]) => <option key={key} value={key}>{label}</option>)}
        </select>
      </label>
    </div>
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
      <BlendPad pose={pose} inputs={inputs} override={override} />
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

function Transitions({ source, edit, from }: EditorProps & { from: string }) {
  const parameters = source.parameters;
  const to = source.states.find(s => s.name !== from)?.name;
  const exits = source.transitions;
  const condition = (i: number, j: number, patch: Partial<Condition>, group?: object) =>
    edit(g => Object.assign(g.transitions[i].conditions[j], patch), group);
  return <Section title="转移" disabled={!to} add={() => edit(g => {
    g.transitions.push({ from, to: to!, duration: 0.15, exit_phase: null, conditions: [] });
  })}>
    <p>从 {from} 出发，按列表顺序判断。每条转移需满足全部条件。</p>
    {exits.map((t, i) => t.from === from && <div key={i} className="ag-item">
      <div className="ag-row">
        <span>→</span>
        <Pick label="目标" value={t.to} options={source.states} change={v => edit(g => { g.transitions[i].to = v; })} />
        <Order index={i} length={exits.length} move={to => edit(g => {
          g.transitions.splice(to, 0, g.transitions.splice(i, 1)[0]);
        })} />
        <Remove label="转移" onClick={() => edit(g => { g.transitions.splice(i, 1); })} />
      </div>
      <div className="ag-row">
        <NumberField label="淡化秒" min={0} value={t.duration} change={(v, k) => edit(g => { g.transitions[i].duration = v; }, k)} />
        <label className="ag-check"><input type="checkbox" checked={t.exit_phase != null}
          onChange={e => edit(g => { g.transitions[i].exit_phase = e.target.checked ? 1 : null; })} />退出相位</label>
        {t.exit_phase != null && <NumberField label="相位" value={t.exit_phase} min={0} max={1}
          change={(v, k) => edit(g => { g.transitions[i].exit_phase = v; }, k)} />}
      </div>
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
      <button disabled={!parameters.length} title={!parameters.length ? "先添加参数" : undefined} onClick={() => edit(g => {
        const p = parameters[0];
        const kind = valueKind(p.default);
        g.transitions[i].conditions.push({
          parameter: p.name, op: "eq", value: asValue(kind, kind === "bool" || kind === "trigger" ? 1 : 0),
        });
      })}>＋ 条件</button>
    </div>)}
  </Section>;
}

export function StateEditor(props: StateProps) {
  const { source, edit, active } = props;
  const [selected, select] = useState(0);
  const [link, setLink] = useState(false);
  const index = Math.min(selected, source.states.length - 1);
  const state = source.states[index];
  return <>
    <Section title="状态" add={() => {
      select(source.states.length);
      edit(g => {
        const name = unique(g.states, "State");
        g.states.push({ name, pose: { kind: "clip", clip: g.clips[0]?.name || "" } });
        if (!g.initial) g.initial = name;
      });
    }}>
      <div className="ag-nodes">
        {source.states.map((s, i) => <button key={i} aria-pressed={i === index} data-live={s.name === active}
          onClick={() => {
            if (link && i !== index) {
              edit(g => { g.transitions.push({ from: state.name, to: s.name, duration: 0.15, exit_phase: null, conditions: [] }); });
            } else select(i);
            setLink(false);
          }}>
          <strong>{source.initial === s.name ? "▶ " : ""}{s.name}</strong>
          <small>{kinds[s.pose.kind]}</small>
          {source.transitions.filter(t => t.from === s.name).map((t, j) => <span key={j}>→ {t.to}</span>)}
        </button>)}
      </div>
      {state && <>
        <div className="ag-row">
          <button aria-pressed={state.name === source.initial} onClick={() => edit(g => { g.initial = state.name; })}>设为入口</button>
          <button disabled={source.states.length < 2} aria-pressed={link} onClick={() => setLink(!link)}>{link ? "点击目标状态" : "连接转移"}</button>
          <Remove label="状态" onClick={() => {
            setLink(false);
            edit(g => {
              g.states.splice(index, 1);
              g.transitions = g.transitions.filter(t => t.from !== state.name && t.to !== state.name);
              if (g.initial === state.name) g.initial = g.states[0]?.name ?? "";
            });
          }} />
        </div>
        <PoseEditor {...props} index={index} />
      </>}
    </Section>
    {state && <Transitions {...props} from={state.name} />}
  </>;
}
