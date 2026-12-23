import { confirmRemoval } from "@/core/entityReferences";
import { Fragment } from "react";
import { useEditorStore } from "@/core/editorStore";
import { useConsoleStore } from "@/core/consoleStore";
import type { ComponentType, ComponentValue, FieldHint, SceneEntity } from "@/core/types";

type Binding = { key: number; behavior: string; enabled: boolean; overrides?: ComponentValue };
const BEHAVIORS = "falx.behaviors";
const names: Record<string, string> = {
  "falx.camera": "Camera", "falx.light": "Light", "falx.environment": "Environment",
  "falx.mesh_renderer": "MeshRenderer", "falx.animator": "Animator",
  "falx.ui_document": "UiDocument", "falx.editor_only": "仅编辑器", [BEHAVIORS]: "Rust 行为",
};
const specialised = new Set(["falx.camera", "falx.light", "falx.environment", "falx.mesh_renderer", "falx.animator"]);
const label = (key: string) => names[key] ?? key;

export function ComponentInspector({ entity }: { entity: SceneEntity }) {
  const { snapshot, bridge, syncFromBridge, openAssetTab } = useEditorStore();
  const types = (snapshot.componentTypes ?? []).filter(t => t.addable);
  const attached = entity.components ?? {};
  const bindings = (attached[BEHAVIORS]?.bindings ?? []) as Binding[];
  const assets = (kind: string) => snapshot.assets.filter(a => !kind || a.kind === kind);
  const change = (key: string, value: ComponentValue | null) => {
    if (!bridge) return;
    try {
      if (value == null && !confirmRemoval(snapshot.scene?.entities ?? [], entity.id, key)) return;
      bridge.changeComponent(entity.id, key, value);
      syncFromBridge();
    } catch (err) { useConsoleStore.getState().push(String(err), "error"); }
  };
  const edit = (key: string, path: string[], value: unknown, binding?: number) => {
    if (!bridge) return;
    try {
      bridge.editComponentField(entity.id, key, path, value, binding);
      syncFromBridge();
    } catch (err) { useConsoleStore.getState().push(String(err), "error"); }
  };
  const save = (items: Binding[]) => change(BEHAVIORS, items.length ? { bindings: items } : null);
  function field(name: string, kind: string, value: unknown, set: (v: unknown) => void, hint?: FieldHint) {
    if (hint?.choices.length) {
      return <select aria-label={name} value={String(value)} onChange={ev => set(ev.target.value)}>
        {hint.choices.map(item => <option key={item} value={item}>{item}</option>)}
      </select>;
    }
    if (hint?.color && Array.isArray(value) && value.length >= 3) {
      const hex = value.slice(0, 3).map(v => Math.round(Math.max(0, Math.min(1, v)) * 255).toString(16).padStart(2, "0")).join("");
      return <input aria-label={name} type="color" value={"#" + hex} onChange={ev =>
        set([1, 3, 5].map(i => parseInt(ev.target.value.slice(i, i + 2), 16) / 255).concat(value.slice(3)))} />;
    }
    const ref = value as { entity?: number; asset?: string } | undefined;
    if (kind.startsWith("component(") || kind === "entity") {
      const key = kind === "entity" ? "" : "falx." + kind.slice(10, -1).replace(/[A-Z]/g, (c, i) => (i ? "_" : "") + c.toLowerCase());
      const rows = snapshot.scene?.entities.filter(e => !key || e.components?.[key]) ?? [];
      return <select aria-label={name} value={ref?.entity ?? ""} onChange={ev => set(ev.target.value ?
        { entity: Number(ev.target.value), ...(key ? { component: key } : {}) } : undefined)}>
        <option value="">请选择{key ? " " + label(key) : "实体"}</option>
        {ref?.entity && !rows.some(e => e.id === ref.entity) && <option value={ref.entity}>引用失效 #{ref.entity}</option>}
        {rows.map(e => <option key={e.id} value={e.id}>{e.name} · #{e.id}</option>)}
      </select>;
    }
    if ((kind.startsWith("asset") || kind === "AssetUid")) {
      const current = String((kind === "asset" ? ref?.asset : value) ?? "");
      const list = assets(kind.split(":")[1] ?? "");
      return <select aria-label={name} value={current}
        onChange={ev => set(kind === "asset" ? { asset: ev.target.value } : ev.target.value)}>
        <option value="" disabled>选择资产</option>
        {current && !list.some(a => a.uid === current) && <option value={current}>缺失 {current}</option>}
        {list.map(a => <option key={a.uid} value={a.uid}>{a.packagePath}</option>)}
      </select>;
    }
    if (kind === "bool") return <input aria-label={name} type="checkbox" checked={!!value} onChange={ev => set(ev.target.checked)} />;
    if (kind === "vec3" || Array.isArray(value)) {
      const array = (value as unknown[] | undefined) ?? [0, 0, 0];
      return <div style={{display:"flex", gap:3}}>{array.map((n, i) =>
        <Fragment key={i}>{field(name + "[" + i + "]", "float", n, x => set(array.map((prev,j) => i === j ? x : prev)))}</Fragment>)}</div>;
    }
    const number = typeof value === "number" || /^(float|int|[ifu]\d+)$/.test(kind);
    return <input aria-label={name} key={String(value)} style={{minWidth:0,width:"100%"}} type={number ? "number" : "text"}
      min={hint?.min ?? undefined} max={hint?.max ?? undefined} step={kind === "int" || /^[iu]\d+$/.test(kind) ? 1 : "any"} defaultValue={String(value ?? "")}
      onKeyDown={ev => { if (ev.key === "Enter") ev.currentTarget.blur(); }}
      onBlur={ev => {
        if (!ev.currentTarget.validity.valid) {
          ev.currentTarget.value = String(value ?? "");
          return;
        }
        const v = ev.currentTarget.value;
        if (v !== String(value ?? "") && (!number || v !== "")) set(number ? Number(v) : v);
      }} />;
  }
  function defaults(type: ComponentType): ComponentValue | undefined {
    const [x,y,z] = entity.position;
    const first = (kind: string) => assets(kind)[0]?.uid;
    switch (type.key) {
      case "falx.camera": return { eye:[x,y,z], look_at:[x,y,z-1], is_main:!snapshot.scene?.entities.some(e => e.camera?.is_main) };
      case "falx.light": return { kind:"point" };
      case "falx.environment": return {};
      case "falx.mesh_renderer": return first("Mesh") ? { mesh:first("Mesh") } : undefined;
      case "falx.animator": return first("AnimationClip") ? { clip:first("AnimationClip") } : undefined;
      case "falx.ui_document": return first("UiLayout") ? { asset:first("UiLayout") } : undefined;
      case BEHAVIORS: return first("Behavior") ? { bindings:[...bindings, {
        key:Math.max(0,...bindings.map(b => b.key))+1, behavior:first("Behavior"), enabled:true, overrides:{}
      }] } : undefined;
    }
    const fields: ComponentValue = {};
    for (const [name, kind] of type.fields) {
      const hint = type.hints?.find(h => h.field === name);
      if (hint?.choices.length) fields[name] = hint.choices[0];
      else if (hint?.color) fields[name] = kind.endsWith("4]") ? [1,1,1,1] : [1,1,1];
      else if (kind.startsWith("asset:") || kind === "AssetUid") {
        const uid = first(kind === "AssetUid" ? "" : kind.slice(6));
        if (!uid) return undefined;
        fields[name] = uid;
      } else fields[name] = kind === "bool" ? false : kind === "String" ? "" : Math.max(hint?.min ?? -Infinity, Math.min(hint?.max ?? Infinity, 0));
    }
    return fields;
  }
  const addable = types.filter(t => (t.key === BEHAVIORS || !attached[t.key]) && defaults(t));
  return <>
    {snapshot.scene?.diagnostic && <div role="alert" style={{color:"var(--warning,#faa)"}}>{snapshot.scene.diagnostic}</div>}
    {types.filter(t => t.key !== BEHAVIORS && attached[t.key]).map(type => {
      const item = attached[type.key];
      const ui = type.key === "falx.ui_document" && snapshot.assets.find(a => a.uid === item.asset);
      return <div key={type.key} className="field-grid">
        <span className="field-label">{label(type.key)}</span>
        <div>
          {ui && <button className="btn" onClick={() => openAssetTab(ui)}>只读预览</button>}
          <button className="btn" aria-label={"移除 " + label(type.key)} onClick={() => change(type.key,null)}>移除</button>
        </div>
        {type.fields.filter(([name]) => !specialised.has(type.key) || name === "mesh").map(([name,kind]) => {
          const hint = type.hints?.find(h => h.field === name);
          return <Fragment key={name}><span className="field-label">{hint?.label ?? name}</span>
            {field(name,kind,item[name],v => edit(type.key,[name],v),hint)}
          </Fragment>;
        })}
      </div>;
    })}
    {bindings.map((binding, i) => {
      const schema = snapshot.behaviors?.[binding.behavior];
      const overrides = binding.overrides ?? {};
      const setProperty = (name: string, value: unknown) => edit(BEHAVIORS,["overrides",name],value,binding.key);
      const move = (step: number) => {
        const next = [...bindings];
        next.splice(i,1); next.splice(i+step,0,binding); save(next);
      };
      return <section key={binding.key} data-binding={binding.key} style={{marginBlock:8}}>
        <div style={{display:"flex",alignItems:"center",gap:4}}>
          <label style={{flex:1}}><input type="checkbox" checked={binding.enabled} onChange={ev => edit(BEHAVIORS,["enabled"],ev.target.checked,binding.key)} /> 行为 #{binding.key}</label>
          <button className="btn" disabled={!i} onClick={() => move(-1)}>上移</button>
          <button className="btn" disabled={i===bindings.length-1} onClick={() => move(1)}>下移</button>
          <button className="btn" onClick={() => save(bindings.filter(b => b.key !== binding.key))}>移除</button>
        </div>
        <div className="field-grid behavior-fields">
          <span className="field-label">Rust</span>
          {field("行为资产","asset:Behavior",binding.behavior,behavior => edit(BEHAVIORS,["behavior"],behavior,binding.key))}
          {schema?.properties?.map(p => <Fragment key={p.name}>
            <div className="property-name">
              <span className="field-label" title={p.name + " · " + p.kind}>{p.name}</span>
              {p.name in overrides ? <button className="btn" aria-label={"重置 " + p.name}
                title={p.default == null ? "清除引用或参数" : "恢复默认值"} onClick={() => setProperty(p.name,undefined)}>↺</button> : p.default == null ? " *" : ""}
            </div>
            {field(p.name,p.kind,overrides[p.name] ?? p.default,v => setProperty(p.name,v))}
          </Fragment>)}
        </div>
        {(!schema || schema.error || entity.bindingErrors?.[binding.key]) &&
          <div role="alert">{schema?.error ?? entity.bindingErrors?.[binding.key] ?? "未加载行为声明"}</div>}
        {schema?.properties && Object.keys(overrides).filter(k => !schema.properties?.some(p => p.name === k)).map(k =>
          <button key={k} className="btn" onClick={() => setProperty(k,undefined)}>清除未声明的参数 {k}</button>)}
      </section>;
    })}
    <div className="field-grid">
      <span className="field-label">添加组件</span>
      <select aria-label="添加组件" value="" onChange={ev => {
        const type = addable.find(t => t.key === ev.target.value);
        if (type) change(type.key, {version:type.version,...defaults(type)});
      }}>
        <option value="" disabled>选择组件…</option>
        {addable.map(t => <option key={t.key} value={t.key}>{label(t.key)}</option>)}
      </select>
    </div>
  </>;
}
