import React, { useRef, useState } from "react";
import { asValue, clamp, rename, scalar, valueKind, type GraphSource, type NamedList, type Value } from "@/core/animationGraph";
import type { Edit } from "@/core/animationDocuments";

export type EditorProps = { source: GraphSource; edit: Edit };
export type BoneProps = EditorProps & { bones: string[] };

export function Section({ title, add, disabled, children }: {
  title: string; add?: () => void; disabled?: boolean; children: React.ReactNode;
}) {
  return <section className="ag-section">
    <div className="ag-row ag-heading"><strong>{title}</strong>
      {add && <button disabled={disabled} onClick={add} aria-label={"添加" + title}>＋ 添加</button>}
    </div>
    {children}
  </section>;
}

export function Remove({ label, onClick }: { label: string; onClick: () => void }) {
  return <button className="ag-remove" title={"删除" + label} aria-label={"删除" + label} onClick={onClick}>×</button>;
}

export function NumberField({ label, value, change, min, max, step = 0.01 }: {
  label: string; value: number; change: (n: number, group: object) => void;
  min?: number; max?: number; step?: number;
}) {
  const group = useRef({});
  const [draft, setDraft] = useState<string>();
  return <label className="ag-field">{label}
    <input type="number" aria-label={label} value={draft ?? +value.toFixed(6)} min={min} max={max} step={step}
      onFocus={() => { group.current = {}; }}
      onChange={e => {
        setDraft(e.target.value);
        const n = e.target.valueAsNumber;
        if (Number.isFinite(n)) change(clamp(n, min ?? -Infinity, max ?? Infinity), group.current);
      }}
      onKeyDown={e => { if (e.key === "Enter") e.currentTarget.blur(); }}
      onBlur={() => setDraft(undefined)} />
  </label>;
}

export function TextField({ label, value, change, list, placeholder, invalid }: {
  label: string; value: string; change: (s: string) => void; list?: string; placeholder?: string;
  invalid?: (s: string) => boolean;
}) {
  const [draft, setDraft] = useState<string>();
  const commit = () => {
    if (draft !== undefined && !invalid?.(draft.trim())) change(draft.trim());
    setDraft(undefined);
  };
  const bad = draft !== undefined && !!invalid?.(draft.trim());
  return <label className="ag-field">{label}
    <input type="text" list={list} value={draft ?? value} placeholder={placeholder} aria-label={label}
      aria-invalid={bad} title={bad ? "名称不能为空或重复" : value}
      onChange={e => setDraft(e.target.value)} onBlur={commit}
      onKeyDown={e => {
        if (e.nativeEvent.isComposing) return;
        if (e.key === "Enter") e.currentTarget.blur();
        if (e.key === "Escape") setDraft(undefined);
      }} />
    {bad && <small role="alert">名称为空或重复</small>}
  </label>;
}

export function NameField({ source, edit, list, index }: EditorProps & { list: NamedList; index: number }) {
  const items = source[list] ?? [];
  const item = items[index];
  if (!item) return null;
  const others = list === "groups" ? source.states : list === "states" ? (source.groups ?? []) : [];
  return <TextField label="名称" value={item.name}
    invalid={v => !v || items.some((other, i) => i !== index && other.name === v) ||
      others.some(other => other.name === v) || ((list === "states" || list === "groups") && v === "*")}
    change={v => edit(g => rename(g, list, index, v))} />;
}

export function Bone({ value, change, label = "骨骼" }: {
  value: string; change: (s: string) => void; label?: string;
}) {
  return <TextField label={label} value={value} list="ag-bones" placeholder="骨名或根/骨骼路径" change={change} />;
}

export function Pick({ label, value, options, change, empty }: {
  label: string; value: string; options: { name: string }[]; change: (name: string) => void; empty?: string;
}) {
  const missing = value && !options.some(p => p.name === value);
  return <label className="ag-field">{label}
    <select aria-label={label} aria-invalid={!!missing} value={value} onChange={e => change(e.target.value)}>
      {(empty || !value) && <option value="" disabled={!empty}>{empty || "请选择"}</option>}
      {missing && <option value={value} disabled>缺失 · {value}</option>}
      {options.map((p, i) => <option value={p.name} key={i}>{p.name}</option>)}
    </select>
  </label>;
}

export function Vector({ label, value, change }: {
  label: string; value: number[]; change: (index: number, n: number, group: object) => void;
}) {
  return <div className="ag-vector"><span>{label}</span><div className="ag-row">
    {value.map((n, i) => <NumberField key={i} label={"XYZW"[i]} value={n} change={(v, group) => change(i, v, group)} />)}
  </div></div>;
}

export function TypedValue({ value, label, change }: {
  value: Value; label: string; change: (value: Value, group?: object) => void;
}) {
  const kind = valueKind(value);
  const n = scalar(value);
  if (kind === "trigger" || kind === "bool") return <label className="ag-check">
    <input type="checkbox" checked={!!n} onChange={e => change(asValue(kind, +e.target.checked))} />{label}
  </label>;
  return <NumberField label={label} value={n} step={kind === "int" ? 1 : 0.05}
    change={(v, group) => change(asValue(kind, v), group)} />;
}

export function Order({ index, length, move }: { index: number; length: number; move: (to: number) => void }) {
  return <>
    <button disabled={!index} aria-label="上移" onClick={() => move(index - 1)}>↑</button>
    <button disabled={index >= length - 1} aria-label="下移" onClick={() => move(index + 1)}>↓</button>
  </>;
}
