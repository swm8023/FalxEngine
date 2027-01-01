import React, { useState } from "react";
import { useEditorStore } from "@/core/editorStore";
import type { ProfileField, VolumeBridge, VolumeCatalog, VolumeDefinition, VolumeField,
  VolumeGroup, VolumeProfile } from "@/core/volume";
import { editField, isVolumeFieldVisible, kindOf, newGroup, typeId, valueText } from "@/core/volumeAuthoring";
import { Matching } from "./DefinitionEditor";
import { Numeric, SourceEditor } from "./ValueEditor";

function fits(entry: ProfileField, field: VolumeField) {
  const kind = kindOf(field.default);
  return "constant" in entry.source ? kindOf(entry.source.constant) === kind
    : entry.source.track.keys.every(k => kindOf(k.value) === kind);
}

function GroupFields({ definition, group, change, onPreview, onCancel }: {
  definition: VolumeDefinition;
  group: VolumeGroup;
  change: (next: VolumeGroup) => void;
  onPreview?: (next: VolumeGroup) => void;
  onCancel?: () => void;
}) {
  const [search, setSearch] = useState("");
  const entries = new Map(group.fields.map(f => [f.key, f]));
  const matching = definition.fields.filter(f =>
    [f.key, f.display_name, f.semantic].some(s => s?.toLowerCase().includes(search.trim().toLowerCase())));
  const fields = matching.filter(f => isVolumeFieldVisible(f, definition, group, search));
  const hiddenCount = matching.length - fields.length;
  function patch(field: VolumeField, update: Partial<ProfileField>, preview = false) {
    const next = structuredClone(group);
    editField(next, field, update);
    if (preview && onPreview) onPreview(next);
    else change(next);
  }
  const remove = (key: string) => change({ ...group, fields: group.fields.filter(f => f.key !== key) });
  return <>
    <div className="vol-row">
      <input type="search" aria-label={group.id + " 搜索字段"} placeholder="键、名称或语义" value={search}
        onChange={e => setSearch(e.target.value)} />
      <small>
        覆盖 {group.fields.filter(f => f.enabled).length} / {definition.fields.length}
        {hiddenCount > 0 ? ` · 已按条件隐藏 ${hiddenCount} 项` : ""} · 关闭后保留编辑值并继承下层
      </small>
    </div>
    {group.fields.map(entry => {
      const meta = definition.fields.find(f => f.key === entry.key);
      if (meta && fits(entry, meta)) return null;
      return <div className="vol-row vol-warning" key={entry.key}>
        <strong>{entry.key}</strong>{meta ? "类型已变更" : "定义缺少此字段"}
        <select aria-label={entry.key + " 迁移到"} value="" onChange={e => {
          const key = e.target.value;
          change({ ...group, fields: group.fields.map(f => f === entry ? { ...entry, key } : f) });
        }}>
          <option disabled value="">迁移原值到…</option>
          {definition.fields.filter(f => !entries.has(f.key) && fits(entry, f)).map(f => <option key={f.key}>{f.key}</option>)}
        </select>
        {meta && <button className="btn xs" onClick={() => patch(meta, { source: { constant: meta.default } })}>重置为定义默认值</button>}
        <button className="btn xs danger" onClick={() => remove(entry.key)}>移除旧值</button>
      </div>;
    })}
    {fields.map((field, i) => {
      const entry = entries.get(field.key);
      if (entry && !fits(entry, field)) return null;
      const name = group.id + "." + field.key;
      const range = field.min != null || field.max != null ? " [" + (field.min ?? "−∞") + ", " + (field.max ?? "∞") + "]" : "";
      return <div className="vol-field" key={i + field.key} data-field={field.key} data-enabled={!!entry?.enabled}>
        <div>
          <label><input type="checkbox" aria-label={"覆盖 " + name} checked={entry?.enabled ?? false}
            onChange={e => patch(field, { enabled: e.target.checked })} />
            <strong>{field.display_name || field.key}</strong></label>
          {field.display_name && <code>{field.key}</code>}
          <small>{kindOf(field.default)} {field.semantic} {field.unit}{range}</small>
        </div>
        <div>
          <SourceEditor field={field} name={name} source={entry?.source ?? { constant: field.default }}
            change={source => patch(field, { source, enabled: entry?.enabled ?? true })}
            onPreview={onPreview ? (source => patch(field, { source, enabled: entry?.enabled ?? true }, true)) : undefined}
            onCancel={onCancel} />
          <small>定义默认值 {valueText(field.default)}{!entry?.enabled && " · 继承下层"}</small>
          {entry && <button className="btn xs ghost" aria-label={"清除 " + name + " 编辑值"}
            onClick={() => remove(field.key)}>清除编辑值</button>}
        </div>
      </div>;
    })}
  </>;
}

type GroupProps = {
  catalog: VolumeCatalog; api: VolumeBridge; types: Map<string, VolumeDefinition>;
  profile: VolumeProfile; change: (next: VolumeProfile) => void;
  onPreview?: (next: VolumeProfile) => void;
  onCancel?: () => void;
};

export function ProfileGroups({ catalog, api, types, profile, change, onPreview, onCancel }: GroupProps) {
  const [key, setKey] = useState("");
  const [name, setName] = useState("");
  const [error, setError] = useState("");
  const open = useEditorStore(s => s.openVolumeAsset);
  const { groups } = profile;
  const def = types.get(key);
  const suggestions = catalog.groups.filter(([, type]) => typeId(type) === key).map(([id]) => id);
  const engine = new Set(catalog.engine_keys.map(typeId));
  function add() {
    if (!def || !name.trim()) return;
    if (groups.some(g => g.id === name)) return setError("组标识重复 · " + name);
    if (catalog.groups.some(([id, k]) => id === name && typeId(k) !== key))
      return setError("此组标识已用于其他类型 · " + name);
    change({ ...profile, groups: [...groups, newGroup(def, name)] });
    setName("");
    setError("");
  }
  return <>
    <div className="vol-row">
      <label>版本<Numeric label="Profile 版本" value={profile.version} min={1} step={1}
        onChange={version => change({ ...profile, version })} /></label>
      <label>参数类型<select aria-label="参数类型" value={key} onChange={e => {
        const next = e.target.value;
        setKey(next);
        setName(catalog.groups.find(([id, k]) => typeId(k) === next && !groups.some(g => g.id === id))?.[0] ?? "");
        setError("");
      }}>
        <option value="">选择定义…</option>
        {Array.from(types, ([id, d]) =>
          <option key={id} value={id}>
            {"dynamic" in d.key ? "数据" : engine.has(id) ? "引擎" : "Gameplay"} · {d.display_name || id} · v{d.version} {d.display_name && id}
          </option>)}
      </select></label>
      <label>组标识<input list="vol-groups" aria-label="新组标识" value={name} onChange={e => setName(e.target.value)} /></label>
      <datalist id="vol-groups">{suggestions.map(id => <option key={id} value={id} />)}</datalist>
      <button className="btn xs" disabled={!def || !name.trim()} onClick={add}>＋ 添加参数组</button>
    </div>
    {error && <div role="alert">{error}</div>}
    {!groups.length && <small>选择引擎、Gameplay 或纯数据定义。同一组标识跨 Profile 共享类型。</small>}
    {groups.map((group, i) => {
      const id = typeId(group.type_key);
      const type = types.get(id);
      const update = (next: VolumeGroup) => change({ ...profile, groups: groups.map((g, index) => index === i ? next : g) });
      const previewGroup = onPreview
        ? (next: VolumeGroup) => onPreview({ ...profile, groups: groups.map((g, index) => index === i ? next : g) })
        : undefined;
      return <details open className="vol-box" key={i + id}>
        <summary>{group.id} · {type?.display_name || id} · v{group.version}</summary>
        <div className="vol-row">
          <label>组标识<input aria-label={"组标识 " + (i + 1)} value={group.id}
            onChange={e => update({ ...group, id: e.target.value })} /></label>
          {"dynamic" in group.type_key && <button className="btn xs" onClick={() => open(id)}>打开定义</button>}
          {type && group.version !== type.version && <button className="btn xs" onClick={() =>
            update({ ...group, version: type.version })}>更新到 v{type.version}</button>}
          <button className="btn xs ghost" aria-label={"移除参数组 " + group.id} onClick={() =>
            change({ ...profile, groups: groups.filter((_, j) => j !== i) })}>移除组</button>
        </div>
        {type ? <>
          {catalog.definitions.some(d => typeId(d.key) === id) &&
            <Matching api={api} group={group.id} catalog={catalog} definition={type} />}
          <GroupFields definition={type} group={group} change={update} onPreview={previewGroup} onCancel={onCancel} />
        </> : <div role="alert">未找到定义 {id}，请恢复定义或移除参数组</div>}
      </details>;
    })}
  </>;
}
