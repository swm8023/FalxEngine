import React, { useEffect, useMemo, useState } from "react";
import { PropertyRow } from "@/components/properties/PropertySheet";
import { DragNumberInput } from "@/components/properties/DragNumberInput";
import { allowedOperations, bindingSamples, changeMapping, sameTarget } from "@/core/volumeScene";
import type {
  BindingTrace, SoftEntityRef, TargetKey, VolumeAddress, VolumeBindingDeclaration as Declaration,
  VolumeBridge, VolumeCatalog, VolumeOperation, VolumeTrace, VolumeTypeKey,
} from "@/core/volume";
import { EntitySlot, SampleStatus, Sampling } from "./VolumeSampling";

const componentNames: Record<string, string> = {
  "falx.light": "Light", "falx.transform": "LocalTransform", "falx.environment": "Environment",
};
const componentName = (key: string) => componentNames[key] ?? key;
const operations = { override: "Override", multiply: "Multiply", add: "Add", lerp: "Lerp" };

function matchCandidates(api: VolumeBridge) {
  // Matching depends on the type and component, not the instance. The cache
  // belongs to one catalog revision, including any in-flight match request.
  const cache = new Map<string, Promise<TargetKey[]>>();
  return (key: VolumeTypeKey, group: string, component: string) => {
    const id = JSON.stringify([key, component]);
    let result = cache.get(id);
    if (!result) {
      result = api.request({ op: "match", key, component, declaration: { group } });
      cache.set(id, result);
      void result.catch(() => cache.delete(id));
    }
    return result;
  };
}

function MappingFields({ match, catalog, value, change, disabled }: {
  match: ReturnType<typeof matchCandidates>; catalog: VolumeCatalog; value: Declaration; disabled: boolean;
  change: (next: Declaration) => void;
}) {
  const keys = [...(value.accepted ?? []), ...(value.rules?.map(r => r.target) ?? []), ...(value.disabled ?? [])];
  const components = [...new Set([...Object.keys(catalog.targets), ...keys.map(k => k.component)])];
  const [component, choose] = useState(keys[0]?.component ?? (components.includes("falx.light") ? "falx.light" : components[0]));
  const group = catalog.groups.find(([id]) => id === value.group);
  const definition = catalog.definitions.find(d => group && JSON.stringify(d.key) === JSON.stringify(group[1]));
  const [matches, setMatches] = useState<TargetKey[]>([]);
  const [error, setError] = useState("");
  // Request the complete same-name candidate set once per component and
  // definition. Acceptance/disable/override are local until the user applies.
  useEffect(() => {
    let active = true;
    setMatches([]);
    setError("");
    if (definition && component) {
      void match(definition.key, value.group, component)
        .then(result => { if (active) setMatches(result); })
        .catch(e => { if (active) setError(String(e)); });
    }
    return () => { active = false; };
  }, [match, component, definition, value.group]);
  const targets = catalog.targets[component] ?? [];
  const fields = definition?.fields ?? [];
  const missing = keys.filter((k, i) => keys.findIndex(o => sameTarget(k, o)) === i &&
    !catalog.targets[k.component]?.some(t => t.key === k.field));

  return <>
    <PropertyRow label="目标组件">
      <select aria-label="目标组件" disabled={disabled} value={component} onChange={e => choose(e.target.value)}>
        {components.map(c => <option key={c} value={c}>{componentName(c)} · {c}</option>)}
      </select>
    </PropertyRow>
    {components.some(c => c !== component && keys.some(k => k.component === c)) &&
      <div className="vol-note">另有映射 · {components.filter(c => c !== component && keys.some(k => k.component === c))
        .map(componentName).join("、")}</div>}
    {error && <div className="prop-diagnostic error" role="alert">{error}</div>}
    {missing.map(k => <div className="prop-diagnostic error" key={k.component + "." + k.field}>
      缺少 {k.component}.{k.field}
      <button className="btn xs" disabled={disabled} onClick={() => change(changeMapping(value, k, "clear"))}>移除</button>
    </div>)}
    {targets.map(meta => {
      const target = { component, field: meta.key };
      const isTarget = (k: TargetKey) => sameTarget(k, target);
      const rule = value.rules?.find(r => isTarget(r.target));
      const accepted = !!value.accepted?.some(isTarget);
      const off = !!value.disabled?.some(isTarget);
      const auto = matches.some(isTarget);
      const configured = accepted || !!rule;
      const source = rule?.source ?? (accepted ? meta.key : "");
      const choices = fields.map(field => ({ field, ops: allowedOperations(field, meta) }));
      const ops = choices.find(c => c.field.key === source)?.ops ?? [];
      const operation = rule?.operation ?? "override";
      const edit = (action: Parameters<typeof changeMapping>[2]) => change(changeMapping(value, target, action));
      const manual = (key: string) => {
        const option = choices.find(c => c.field.key === key);
        const hint = option?.field.targets?.find(isTarget)?.operation;
        if (!option?.ops.length) return;
        edit({ source: key, operation: hint && option.ops.includes(hint) ? hint : option.ops[0], weight: 1 });
      };
      return <div className="vol-mapping" key={component + "." + meta.key} data-volume-field={component + "." + meta.key}>
        <div className="vol-line">
          <strong>{meta.key}</strong>
          <span className="vol-note">{meta.kind} · {off ? "已禁用" : rule ? "手动" : accepted ? "自动" : auto ? "同名兼容" : "未绑定"}</span>
          {auto && !configured && !off && <button type="button" className="btn xs" disabled={disabled}
            aria-label={"接受自动匹配 " + meta.key} onClick={() => edit("accept")}>接受</button>}
          {(configured || auto || off) && <button type="button" className="btn xs" disabled={disabled}
            aria-label={(off ? "启用 " : "禁用 ") + meta.key} onClick={() => edit(off ? "enable" : "disable")}>{off ? "启用" : "禁用"}</button>}
        </div>
        <div className="vol-line">
          <select aria-label={meta.key + " 参数字段"} disabled={disabled || off} value={source}
            onChange={e => manual(e.target.value)}>
            <option value="" disabled>手动选择字段</option>
            {source && !fields.some(f => f.key === source) && <option value={source}>缺少 {source}</option>}
            {choices.map(({ field: f, ops }) => <option key={f.key} value={f.key} disabled={!ops.length}>
              {f.key} · {Object.keys(f.default)[0]}{ops.length ? "" : "（类型或语义不兼容）"}
            </option>)}
          </select>
          {configured && <select aria-label={meta.key + " 操作"} disabled={disabled || off} value={operation}
            onChange={e => edit({ source, operation: e.target.value as VolumeOperation, weight: rule?.weight ?? 1 })}>
            {[...new Set([operation, ...ops])].map(op =>
              <option key={op} value={op} disabled={!ops.includes(op)}>{operations[op]}</option>)}
          </select>}
        </div>
        {rule?.operation === "lerp" && <PropertyRow label="Lerp 权重">
          <DragNumberInput label={meta.key + " Lerp 权重"} value={rule.weight ?? 1} min={0} max={1} disabled={disabled || off}
            onCommit={weight => edit({ source, operation, weight })}/>
        </PropertyRow>}
        {configured && !ops.includes(operation) && <div role="alert" className="prop-diagnostic error">
          {value.group}.{source} → {component}.{meta.key} · 类型、语义或操作不兼容
        </div>}
        {configured && <div className="vol-line">
          <span className="vol-note">{rule ? (accepted ? "手动替代自动" : "显式规则") : "同名、同类型及语义"}</span>
          {rule && auto && <button className="btn xs" disabled={disabled} onClick={() => edit("automatic")}>恢复自动</button>}
          <button className="btn ghost xs" disabled={disabled} onClick={() => edit("clear")}>清除映射</button>
        </div>}
      </div>;
    })}
  </>;
}

function format(value: unknown): string {
  if (Array.isArray(value)) return value.map(format).join(", ");
  return typeof value === "number" ? String(+value.toFixed(5)) : String(value ?? "—");
}

export function BindingResult({ binding: b }: { binding: BindingTrace }) {
  const sources = [...new Set([
    ...Object.values(b.trace.branches).flatMap(branch => branch.steps.filter(s => s.outcome === "Applied").map(s => s.profile ?? s.source)),
    ...b.trace.overrides.filter(s => s.outcome === "Applied").map(s => s.source),
  ])];
  const unit = b.component === "falx.transform" && b.field === "rotation" ? " rad" : "";
  return <div className="vol-result">
    <strong>{b.owners[0]?.group}.{b.source} · {operations[b.operation]} → {componentName(b.component)}.{b.field}</strong>
    <div>基础值 {format(b.base[b.field])}{unit} → 最终值 {format(b.final[b.field])}{unit}</div>
    <div className="vol-note">采样值 {format(Object.values(b.trace.value)[0])}
      {b.operation === "lerp" && " · 权重 " + format(b.weight)}</div>
    <div className="vol-note">声明 {b.owners.map(o => "#" + (o.path?.join("/") ?? o.entity) + " [" + o.index + "]").join("、")}</div>
    <div className="vol-note">{b.trace.contributed ? "来源 " + (sources.join("、") || "当前样本") : "无环境贡献"}</div>
    <SampleStatus point={b.point}/>
  </div>;
}

export function VolumeBindings({ api, catalog, owner, central, saved, trace, disabled, save }: {
  api: VolumeBridge; catalog: VolumeCatalog; owner: VolumeAddress; central: boolean;
  saved: Declaration[]; trace?: VolumeTrace; disabled: boolean; save: (next: Declaration[]) => Promise<boolean>;
}) {
  const [draft, setDraft] = useState<Declaration[]>();
  const [review, setReview] = useState<{ draft: Declaration[]; error?: string }>();
  const declarations = draft ?? saved;
  const id = owner.path.join("/");
  const match = useMemo(() => matchCandidates(api), [api, catalog]);
  const samples = trace && bindingSamples(trace, owner.path);
  // Scope the review to this draft. Changes to a stale draft or a late
  // validation reply cannot authorize a different component replacement.
  useEffect(() => {
    if (!draft) return;
    let active = true;
    const timer = window.setTimeout(async () => {
      try {
        await api.write({ validate_only: true, scene: { path: owner.path, components: { "falx.volume_binding": { declarations: draft } } } });
        if (active) setReview({ draft });
      } catch (e) {
        if (active) setReview({ draft, error: String(e) });
      }
    }, 160);
    return () => { active = false; window.clearTimeout(timer); };
  }, [api, id, draft, catalog]);

  function add(target: SoftEntityRef) {
    const group = catalog.groups.find(([name]) => name === "Light")?.[0] ?? catalog.groups[0]?.[0];
    if (group) setDraft([...declarations, { group, target }]);
  }
  return <>
    {declarations.map((d, i) => {
      const update = (next: Declaration) => setDraft(declarations.map((item, n) => n === i ? next : item));
      const current = !draft && trace?.declarations[i];
      const results = current ? samples?.get(i) ?? [] : [];
      const target = d.target ?? { kind: "self" };
      return <div className="vol-declaration" key={i} data-volume-declaration={i}>
        <div className="vol-line">
          <strong>{central ? "集中绑定" : "对象绑定"} [{i}]</strong>
          <button className="btn ghost xs" disabled={disabled} onClick={() => setDraft(declarations.filter((_, n) => n !== i))}>移除声明</button>
        </div>
        <PropertyRow label="参数组">
          <select aria-label="参数组" disabled={disabled} value={d.group} onChange={e => update({ ...d, group: e.target.value })}>
            {!catalog.groups.some(([group]) => group === d.group) && <option value={d.group}>缺少 {d.group}</option>}
            {catalog.groups.map(([group, key]) => {
              const def = catalog.definitions.find(item => JSON.stringify(item.key) === JSON.stringify(key));
              return <option key={group} value={group}>{group} · {def?.display_name || ("native" in key ? key.native : key.dynamic)}</option>;
            })}
          </select>
        </PropertyRow>
        <PropertyRow label="绑定目标">
          {central || target.kind !== "self" ? <EntitySlot owner={owner} value={target} label="绑定目标" disabled={disabled}
            placeholder="拖入目标实体" onDrop={target => update({ ...d, target })}/> : <span>Self · 目标自身</span>}
        </PropertyRow>
        <Sampling owner={owner} target={target} value={d.sampling} override disabled={disabled}
          change={sampling => update({ ...d, sampling })}/>
        {current && (!current.entity ? <div className="prop-diagnostic warn">目标未挂载或未激活，保留引用等待恢复</div> :
          <SampleStatus point={current.point}/>)}
        <MappingFields match={match} catalog={catalog} value={d} change={update} disabled={disabled}/>
        {results.map(b => <BindingResult key={b.component + "." + b.field} binding={b}/>)}
      </div>;
    })}
    {central ? <EntitySlot owner={owner} label="添加绑定目标" placeholder="从层级拖入目标，添加集中绑定" disabled={disabled} onDrop={add}/> :
      <button type="button" className="btn xs" disabled={disabled} onClick={() => add({ kind: "self" })}>添加自身绑定</button>}
    {draft && <>
      {review?.draft === draft && review.error && <div className="prop-diagnostic error" role="alert">{review.error}</div>}
      <div className="vol-line">
        <span className="vol-note">{review?.draft !== draft ? "校验中…" : review.error ? "请修复绑定" : "待应用"}</span>
        <button type="button" className="btn xs" disabled={disabled} onClick={() => setDraft(undefined)}>取消</button>
        <button type="button" className="btn xs" disabled={disabled || review?.draft !== draft || !!review.error}
          onClick={async () => { if (await save(draft)) setDraft(undefined); }}>应用绑定</button>
      </div>
    </>}
  </>;
}
