import { Fragment } from "react";
import { useEditorStore } from "@/core/editorStore";
import { useConsoleStore } from "@/core/consoleStore";
import type { ComponentType, ComponentValue, SceneEntity } from "@/core/types";

type Binding = { key: number; script: string; enabled: boolean; overrides?: ComponentValue };
const SCRIPTS = "falx.scripts";
const names: Record<string, string> = {
  "falx.camera": "Camera", "falx.light": "Light", "falx.environment": "Environment",
  "falx.mesh_renderer": "MeshRenderer", "falx.animator": "Animator",
  "falx.ui_document": "UiDocument", "falx.editor_only": "仅编辑器", [SCRIPTS]: "Rhai 脚本",
};
const specialised = new Set(["falx.camera", "falx.light", "falx.environment", "falx.mesh_renderer", "falx.animator"]);
const label = (key: string) => names[key] ?? key;

export function ComponentInspector({ entity }: { entity: SceneEntity }) {
  const { snapshot, bridge, syncFromBridge, openAssetTab } = useEditorStore();
  const types = (snapshot.componentTypes ?? []).filter(t => t.addable);
  const attached = entity.components ?? {};
  const bindings = (attached[SCRIPTS]?.bindings ?? []) as Binding[];
  const assets = (kind: string) => snapshot.assets.filter(a => !kind || a.kind === kind);
  const change = (key: string, value: ComponentValue | null) => {
    if (!bridge) return;
    try {
      bridge.changeComponent(entity.id, key, value);
      syncFromBridge();
    } catch (err) { useConsoleStore.getState().push(String(err), "error"); }
  };
  const save = (items: Binding[]) => change(SCRIPTS, items.length ? { bindings: items } : null);
  function field(name: string, kind: string, value: unknown, set: (v: unknown) => void) {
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
    if (kind.startsWith("asset")) {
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
      step={kind === "int" ? 1 : "any"} defaultValue={String(value ?? "")}
      onKeyDown={ev => { if (ev.key === "Enter") ev.currentTarget.blur(); }}
      onBlur={ev => {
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
      case SCRIPTS: return first("Script") ? { bindings:[...bindings, {
        key:Math.max(0,...bindings.map(b => b.key))+1, script:first("Script"), enabled:true, overrides:{}
      }] } : undefined;
    }
    const fields: ComponentValue = {};
    for (const [name, kind] of type.fields) {
      if (kind.startsWith("asset:")) {
        const uid = first(kind.slice(6));
        if (!uid) return undefined;
        fields[name] = uid;
      } else fields[name] = kind === "bool" ? false : kind === "String" ? "" : 0;
    }
    return fields;
  }
  const addable = types.filter(t => (t.key === SCRIPTS || !attached[t.key]) && defaults(t));
  return <>
    {snapshot.scene?.diagnostic && <div role="alert" style={{color:"var(--warning,#faa)"}}>{snapshot.scene.diagnostic}</div>}
    {types.filter(t => t.key !== SCRIPTS && attached[t.key]).map(type => {
      const item = attached[type.key];
      const ui = type.key === "falx.ui_document" && snapshot.assets.find(a => a.uid === item.asset);
      return <div key={type.key} className="field-grid">
        <span className="field-label">{label(type.key)}</span>
        <div>
          {ui && <button className="btn" onClick={() => openAssetTab(ui)}>只读预览</button>}
          <button className="btn" aria-label={"移除 " + label(type.key)} onClick={() => change(type.key,null)}>移除</button>
        </div>
        {type.fields.filter(([name]) => !specialised.has(type.key) || name === "mesh").map(([name,kind]) =>
          <Fragment key={name}><span className="field-label">{name}</span>
            {field(name,kind,item[name],v => change(type.key,{...item,[name]:v}))}
          </Fragment>)}
      </div>;
    })}
    {bindings.map((binding, i) => {
      const schema = snapshot.scripts?.[binding.script];
      const update = (patch: Partial<Binding>) => save(bindings.map(b => b.key === binding.key ? {...b,...patch} : b));
      const overrides = binding.overrides ?? {};
      const setProperty = (name: string, value: unknown) => {
        const next = {...overrides};
        if (value === undefined) delete next[name]; else next[name] = value;
        update({overrides:next});
      };
      const move = (step: number) => {
        const next = [...bindings];
        next.splice(i,1); next.splice(i+step,0,binding); save(next);
      };
      return <section key={binding.key} data-binding={binding.key} style={{marginBlock:8}}>
        <div style={{display:"flex",alignItems:"center",gap:4}}>
          <label style={{flex:1}}><input type="checkbox" checked={binding.enabled} onChange={ev => update({enabled:ev.target.checked})} /> 脚本 #{binding.key}</label>
          <button className="btn" disabled={!i} onClick={() => move(-1)}>上移</button>
          <button className="btn" disabled={i===bindings.length-1} onClick={() => move(1)}>下移</button>
          <button className="btn" onClick={() => save(bindings.filter(b => b.key !== binding.key))}>移除</button>
        </div>
        <div className="field-grid">
          <span className="field-label">Rhai</span>
          {field("脚本资产","asset:Script",binding.script,script => update({script:String(script)}))}
          {schema?.properties?.map(p => <Fragment key={p.name}>
            <span className="field-label" title={p.kind}>{p.name}
              {p.name in overrides ? <button className="btn" title="恢复默认值" onClick={() => setProperty(p.name,undefined)}>↺</button> : p.default == null ? " *" : ""}
            </span>
            {field(p.name,p.kind,overrides[p.name] ?? p.default,v => setProperty(p.name,v))}
          </Fragment>)}
        </div>
        {(!schema || schema.error) && <div role="alert">{schema?.error ?? "未加载脚本声明"}</div>}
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
