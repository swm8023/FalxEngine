import React, { useState } from "react";
import { useEditorStore } from "@/core/editorStore";
import type { FieldReference, TargetKey, VolumeBridge, VolumeCatalog, VolumeDefinition,
  VolumeField, VolumeKinds, VolumeOperation } from "@/core/volume";
import { kindOf, typeId } from "@/core/volumeAuthoring";
import { initialValues, Numeric, ValueEditor } from "./ValueEditor";

export function References({ items }: { items: FieldReference[] }) {
  const { openVolumeAsset, selectEntity, snapshot } = useEditorStore();
  if (!items.length) return <small>没有引用</small>;
  return <ul className="vol-refs">{items.map((item, i) => {
    const entity = item.entity;
    const source = entity === null ? item.path : item.path + " · 实体 " + entity + " · 声明 " + item.declaration;
    return <li key={i}>
      {entity === null ? <button className="btn xs" onClick={() => openVolumeAsset(item.asset)}>{source}</button>
        : item.asset === snapshot.activeScene ? <button className="btn xs" onClick={() => selectEntity(entity)}>{source}</button>
        : source}
      {" · " + item.group}{item.field && "." + item.field}
      {item.target && " → " + item.target.component + "." + item.target.field}
      {entity !== null && " · 在所属场景的检查器中核对绑定"}
    </li>;
  })}</ul>;
}

export function Matching({ api, catalog, definition, group }: {
  api: VolumeBridge; catalog: VolumeCatalog; definition: VolumeDefinition; group: string;
}) {
  const components = Object.keys(catalog.targets);
  const [component, setComponent] = useState(components[0]);
  const [hits, setHits] = useState<TargetKey[]>();
  const [error, setError] = useState("");
  const run = async () => {
    setError("");
    try {
      setHits(await api.request({ op: "match", key: definition.key, declaration: { group }, component }));
    } catch (e) { setHits(undefined); setError(String(e)); }
  };
  if (!components.length) return null;
  return <div className="vol-row">
    <select aria-label="匹配组件" value={component} onChange={e => {
      setComponent(e.target.value); setHits(undefined); setError("");
    }}>
      {components.map(c => <option key={c}>{c}</option>)}
    </select>
    <button className="btn xs" onClick={run}>预览同名匹配</button>
    <small>按已应用的定义</small>
    {hits && <span>{hits.map(h => h.field).join(" · ") || "无兼容项"}</span>}
    {error && <span role="alert">{error}</span>}
  </div>;
}

const operations: VolumeOperation[] = ["override", "multiply", "add", "lerp"];

interface DetailsProps {
  catalog: VolumeCatalog;
  field: VolumeField;
  change: (patch: Partial<VolumeField>) => void;
}
function FieldDetails({ catalog, field, change }: DetailsProps) {
  const kind = kindOf(field.default);
  const linear = ["float", "int", "vec2", "vec3", "vec4", "color"].includes(kind);
  const allowed = field.operations ?? ["override"];
  const targets = field.targets ?? [];
  const available = Object.entries(catalog.targets).flatMap(([component, meta]) =>
    meta.map(m => ({ component, field: m.key, meta: m })));
  const label = field.key + " ";
  return <>
    <div className="vol-row">
      <label>稳定键<input aria-label={label + "稳定键"} value={field.key} onChange={e => change({ key: e.target.value })} /></label>
      <label>显示名<input aria-label={label + "显示名"} value={field.display_name ?? ""}
        onChange={e => change({ display_name: e.target.value })} /></label>
      <label>类型<select aria-label={label + "类型"} value={kind} onChange={e => {
        const next = e.target.value as keyof VolumeKinds;
        change({ default: initialValues[next], choices: next === "enum" ? ["default"] : [],
          min: null, max: null, operations: ["override"], targets: [],
          semantic: next === "color" ? "linear_rgb" : "", unit: next === "angle" ? "rad" : "" });
      }}>
        {Object.keys(initialValues).map(k => <option key={k} value={k}>{k === "color" ? "color · HDR" : k}</option>)}
      </select></label>
    </div>
    <div className="vol-row">
      <label>语义<input aria-label={label + "语义"} value={field.semantic ?? ""} onChange={e => change({ semantic: e.target.value })} /></label>
      <label>单位<input aria-label={label + "单位"} value={field.unit ?? ""} onChange={e => change({ unit: e.target.value })} /></label>
      {(linear || kind === "angle") && <>
        <label>最小<Numeric label={label + "最小值"} value={field.min} placeholder="不限"
          onChange={n => change({ min: Number.isNaN(n) ? null : n })} /></label>
        <label>最大<Numeric label={label + "最大值"} value={field.max} placeholder="不限"
          onChange={n => change({ max: Number.isNaN(n) ? null : n })} /></label>
      </>}
      {kind === "enum" && <label>选项<input aria-label={label + "枚举选项"} placeholder="用逗号分隔"
        value={field.choices?.join(",") ?? ""} onChange={e => {
          const choices = e.target.value.split(/[,，]/);
          change({ choices, default: "enum" in field.default && choices.includes(field.default.enum)
            ? field.default : { enum: choices[0] } });
        }} /></label>}
    </div>
    <div className="vol-row">默认值<ValueEditor field={field} value={field.default} label={label + "默认值"}
      change={value => change({ default: value })} /></div>
    <div className="vol-row">允许操作
      {operations.map(op => <label key={op}>
        <input type="checkbox" aria-label={label + op} checked={allowed.includes(op)}
          disabled={(op === "multiply" && !linear) || (op === "add" && !linear && kind !== "angle")}
          onChange={e => {
            const operations = e.target.checked ? [...allowed, op] : allowed.filter(o => o !== op);
            change({ operations, targets: targets.map(t => t.operation === op && !operations.includes(op)
              ? { ...t, operation: null } : t) });
          }} />{op}
      </label>)}
    </div>
    {targets.map((target, i) => {
      const meta = available.find(t => target.component === t.component && target.field === t.field)?.meta;
      return <div className="vol-row" key={i}>
        <span>{target.component}.{target.field}</span>
        <select value={target.operation ?? ""} aria-label={label + "目标操作 " + (i + 1)} onChange={e => {
          const operation = (e.target.value || null) as VolumeOperation | null;
          change({ targets: targets.map((t, index) => index === i ? { ...t, operation } : t) });
        }}>
          <option value="">仅候选</option>
          {allowed.filter(op => meta?.operations.includes(op) || target.operation === op).map(op => <option key={op}>{op}</option>)}
        </select>
        <button className="btn xs ghost" onClick={() => change({ targets: targets.filter((_, j) => j !== i) })}>移除目标</button>
      </div>;
    })}
    <label>目标提示<select aria-label={label + "添加候选目标"} value="" onChange={e => {
      const { component, field } = available[Number(e.target.value)];
      change({ targets: [...targets, { component, field }] });
    }}>
      <option value="" disabled>＋ 添加候选目标</option>
      {available.map((t, i) => <option key={i} value={i}
        disabled={targets.some(x => x.component === t.component && x.field === t.field)}>
        {t.component}.{t.field} · {t.meta.kind} {t.meta.semantic} {t.meta.unit}
      </option>)}
    </select></label>
  </>;
}

export function DefinitionEditor({ definition, catalog, api, change, created }: {
  definition: VolumeDefinition; catalog: VolumeCatalog; api: VolumeBridge; created: boolean;
  change: (def: VolumeDefinition) => void;
}) {
  const [selected, setSelected] = useState(0);
  const [impact, setImpact] = useState<{ label: string; items: FieldReference[] }>();
  const [error, setError] = useState("");
  const { fields } = definition;
  const index = Math.min(selected, fields.length - 1);
  const current = fields[index];
  function move(to: number) {
    const next = [...fields];
    next.splice(index, 1);
    next.splice(to, 0, current);
    setSelected(to);
    change({ ...definition, fields: next });
  }
  async function references(field?: string) {
    setError("");
    try {
      const items = await api.request({ op: "impact", key: definition.key, field });
      setImpact({ label: field ?? "全部字段", items });
    } catch (e) { setError(String(e)); }
  }
  return <>
    <div className="vol-row">
      <label>定义显示名<input aria-label="定义显示名" value={definition.display_name ?? ""}
        onChange={e => change({ ...definition, display_name: e.target.value })} /></label>
      <label>版本<Numeric label="定义版本" value={definition.version} min={1} step={1}
        onChange={version => change({ ...definition, version })} /></label>
      <button className="btn xs" onClick={() => {
        let n = fields.length + 1;
        while (fields.some(f => f.key === "field_" + n)) n++;
        change({ ...definition, fields: [...fields, { key: "field_" + n, default: { float: 0 } }] });
        setSelected(fields.length);
      }}>＋ 添加字段</button>
      {!created && <button className="btn xs" onClick={() => references()}>检查全部引用</button>}
    </div>
    {error && <div role="alert">{error}</div>}
    {impact && <div className="vol-box">
      {impact.label} · 已应用版本的引用
      <button className="btn ghost xs" onClick={() => setImpact(undefined)}>收起</button>
      <References items={impact.items} />
    </div>}
    {current ? <div className="vol-columns">
      <div className="vol-index" aria-label="定义字段">
        {fields.map((f, i) => <button key={i} className="btn ghost xs" aria-pressed={i === index}
          onClick={() => setSelected(i)}>
          <span>{f.display_name || f.key || "未命名"}</span><small>{kindOf(f.default)}</small>
        </button>)}
      </div>
      <div className="vol-box" key={index}>
        <div className="vol-row">
          <strong>{current.key}</strong>
          <button className="btn xs" disabled={!index} onClick={() => move(index - 1)}>上移</button>
          <button className="btn xs" disabled={index === fields.length - 1} onClick={() => move(index + 1)}>下移</button>
          {!created && <button className="btn xs" onClick={() => references(current.key)}>检查字段引用</button>}
          <button className="btn xs danger" onClick={() => {
            change({ ...definition, fields: fields.filter((_, i) => i !== index) });
            setSelected(Math.max(0, index - 1));
          }}>删除字段</button>
        </div>
        <FieldDetails catalog={catalog} field={current} change={patch =>
          change({ ...definition, fields: fields.map((f, i) => i === index ? { ...f, ...patch } : f) })} />
        <small>改显示名可保留引用。改类型会重置该字段的默认值和约束，应用前请检查引用。</small>
      </div>
    </div> : <small>添加首个字段，设置稳定键与默认值。</small>}
    {!created && <Matching api={api} catalog={catalog} definition={definition} group={typeId(definition.key)} />}
  </>;
}
