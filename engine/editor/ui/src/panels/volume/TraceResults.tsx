import React from "react";
import type { FieldTrace, TraceStep, VolumeCandidate, VolumePoint, VolumeState, VolumeTrace, VolumeValue } from "@/core/volume";
import { valueText, weatherBranches } from "@/core/volumeAuthoring";
import { useEditorStore } from "@/core/editorStore";
import { WeightsDisplay } from "./Timeline";

const outcomes: Record<string, string> = {
  Applied: "已贡献", Inherited: "继承下层", Disabled: "覆盖已关闭", ProfileUnavailable: "Profile 未就绪",
  ResourceUnavailable: "资源未就绪", BelowThreshold: "低于离散阈值", ZeroWeight: "权重为零",
};
const counters: Record<keyof VolumeState["stats"], string> = {
  candidates: "候选", distance_tests: "测距", track_samples: "轨道采样", programs: "程序",
  waiting: "等待", conflicts: "冲突", rebinds: "重绑", writes: "派生写入", removals: "移除",
  samples: "样本", cache_hits: "缓存命中", prefixes: "前缀",
};
const entityName = (entity: string | null, path: number[] | null) =>
  path?.join("/") ?? (entity ? "@" + entity : "World");

function Point({ point }: { point: VolumePoint }) {
  return <div className="vol-row">
    <span>Anchor <code title={point.entity ?? undefined}>{entityName(point.entity, point.path)}</code></span>
    <span>位置 <code>{point.position?.join(", ") ?? "World"}</code></span>
    <span>层掩码 <code>0x{point.mask.toString(16)}</code></span>
    {point.fallback && <span className="vol-warning">回退 · {point.fallback}</span>}
  </div>;
}

function Candidates({ items }: { items: VolumeCandidate[] }) {
  if (!items.length) return <small>没有候选 Volume</small>;
  return <div className="vol-table">
    <table aria-label="候选 Volume">
      <thead><tr><th>候选实体</th><th>范围</th><th>优先级</th><th>距离</th><th>有效权重</th><th>来源</th></tr></thead>
      <tbody>{items.map((c, i) => <tr key={i}>
        <td title={c.entity}>{entityName(c.entity, c.path)}</td><td>{c.local ? "局部" : "全局"}</td>
        <td>{c.priority}</td><td>{c.distance}</td><td>{c.weight}</td><td>{c.source}</td>
      </tr>)}</tbody>
    </table>
  </div>;
}

function Steps({ steps }: { steps: (TraceStep & { candidate?: VolumeCandidate })[] }) {
  const open = useEditorStore(s => s.openVolumeAsset);
  if (!steps.length) return <small>沿用基线</small>;
  return <ol className="vol-steps">{steps.map((step, i) => <li key={i} data-outcome={step.outcome} data-origin={step.origin}>
    <code title={step.source}>{step.candidate ? entityName(step.candidate.entity, step.candidate.path) : step.source}</code>
    <span>{step.origin === "Variant" ? "天气变体" : step.origin === "Default" ? "默认" : step.origin} · {step.weight}</span>
    <strong title={step.outcome}>{outcomes[step.outcome] ?? step.outcome}</strong>
    {step.profile && <button className="btn xs ghost" title={step.profile}
      onClick={() => open(step.profile!)}>Profile {step.profile.slice(0, 8)}…</button>}
  </li>)}</ol>;
}

function FieldResult({ field, candidates, final }: { field: FieldTrace; candidates: VolumeCandidate[]; final?: VolumeValue }) {
  return <>
    <div className="vol-row">
      基线 <code>{valueText(field.baseline)}</code>
      {field.contributed ? "有实际贡献" : "无贡献"}
      <span>合成值 <code>{valueText(field.value)}</code></span>
      {final && <strong>最终值 <output>{valueText(final)}</output></strong>}
    </div>
    <div className="vol-branches">
      {weatherBranches(field, candidates).map(branch => <div className="vol-box" key={branch.weather} data-weather={branch.weather}>
        <strong>{branch.weather}</strong> · 权重 {branch.weight} · 分支值 <code>{valueText(branch.value)}</code>
        {branch.unrounded_int != null && <small> 取整前 {branch.unrounded_int}</small>}
        <Steps steps={branch.steps} />
      </div>)}
    </div>
    {!!field.overrides.length && <div className="vol-box">
      <strong>临时覆盖</strong><Steps steps={field.overrides} />
    </div>}
  </>;
}

function Bindings({ trace }: { trace: VolumeTrace }) {
  return <>
    {trace.declarations.map(d => <div key={d.index} className="vol-box">
      <strong>声明 {d.index} · {d.group}</strong> → {d.entity ? entityName(d.entity, d.path) : "目标未解析或未激活"}
      <code> {JSON.stringify(d.target)}</code>
      {d.point && <Point point={d.point} />}
    </div>)}
    {trace.bindings.map((b, i) => <details key={i} className="vol-box" open={b.owners.some(o =>
      o.group === trace.group && Object.hasOwn(trace.fields, b.source))}>
      <summary>绑定 · {b.source} → {entityName(b.entity, b.path)} · {b.component}.{b.field} · {b.operation} · 权重 {b.weight}</summary>
      <div className="vol-row">
        <strong>{b.resolved ? "已派生" : "沿用基础组件"}</strong>
        <span>基础值 <code>{JSON.stringify(b.base[b.field] ?? b.base)}</code></span>
        <span>最终值 <code>{JSON.stringify(b.final[b.field] ?? b.final)}</code></span>
      </div>
      <small>所有者 {b.owners.map(o => entityName(o.entity, o.path) + " · " + o.group + " #" + o.index).join(" / ")}</small>
      <Point point={b.point} />
      <FieldResult field={b.trace} candidates={b.candidates} />
      <Candidates items={b.candidates} />
    </details>)}
  </>;
}

export function WorldStats({ state }: { state: VolumeState }) {
  return <>
    <div className="vol-row">
      风 <code>{state.globals.wind.join(", ")}</code> 烘焙混合 <code>{state.globals.baked_lighting_blend}</code>
    </div>
    <div className="vol-row vol-counters" aria-label="World 性能计数">
      {Object.entries(state.stats).map(([k, n]) => <span key={k} title={k}>
        {counters[k as keyof VolumeState["stats"]]} <code>{n}</code>
      </span>)}
    </div>
  </>;
}

export function TraceResults({ trace }: { trace: VolumeTrace }) {
  const { state } = trace;
  return <div className="vol-results">
    <div className="vol-row">
      <strong>快照 · World {state.world} / {state.instance}</strong>
      <span>{state.hour} h</span>
      <WeightsDisplay weights={state.weights} />
      <small>{state.ready ? "资源就绪" : "等待必需资源"}</small>
    </div>
    {state.diagnostics.map((message, i) => <div role="alert" key={i}>{message}</div>)}
    <Point point={trace.point} />
    {Object.entries(trace.fields).map(([key, field]) => <section key={key} data-field={key}>
      <strong>{trace.group}.{key}</strong>
      <FieldResult field={field} final={field.final} candidates={trace.candidates} />
      {trace.adjustments.filter(a => a.fields.includes(key)).map((a, i) =>
        <div key={i} className="vol-warning">视图限制 · {key} · {a.reason}</div>)}
    </section>)}
    <Candidates items={trace.candidates} />
    <Bindings trace={trace} />
    <WorldStats state={state} />
  </div>;
}
