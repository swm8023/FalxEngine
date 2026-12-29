import React, { useState } from "react";
import { AssetRefInput } from "@/components/properties/AssetRefInput";
import { DragNumberInput } from "@/components/properties/DragNumberInput";
import { useEditorStore } from "@/core/editorStore";
import { useConsoleStore } from "@/core/consoleStore";
import type { ModelDocument } from "@/core/types";
import "./meshRenderer.css";

// Reading an instance never opens this authoring file. Keep the original
// file hash with its draft even if a separate catalog query refreshes it.
export function MeshDefinitionEditor({ uid, disabled = false }: { uid: string; disabled?: boolean }) {
  const bridge = useEditorStore(s => s.bridge);
  const readOnly = useEditorStore(s => s.isReadOnly || s.playStatus !== "editing");
  const [draft, setDraft] = useState<ModelDocument>();
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");
  if (!bridge?.readModelDefinition || !bridge.writeModelDefinition || readOnly || disabled) return null;

  async function apply(write: boolean) {
    if (busy || !bridge?.readModelDefinition || !bridge.writeModelDefinition) return;
    setBusy(true);
    setError("");
    try {
      if (write && draft) {
        await bridge.writeModelDefinition(draft);
        setDraft(undefined);
        useConsoleStore.getState().push("模型定义已保存并重新挂载地图", "info");
      } else {
        setDraft(await bridge.readModelDefinition(uid));
      }
      if (bridge === useEditorStore.getState().bridge) useEditorStore.getState().syncFromBridge();
    } catch (e) {
      setError((e as Error).message);
      useConsoleStore.getState().push((e as Error).message, "error");
    } finally { setBusy(false); }
  }
  const update = (edit: (model: ModelDocument["model"]) => void) => setDraft(previous => {
    if (!previous) return previous;
    const next = structuredClone(previous);
    edit(next.model);
    return next;
  });
  const model = draft?.model;
  const screen = model?.lod.metric === "screen_size";
  return <div className="mesh-block">
    {!model ? <button type="button" className="btn xs" disabled={busy} onClick={() => void apply(false)}>
      {busy ? "正在读取…" : "编辑模型默认值"}
    </button> : <>
      <strong>Mesh 资产 · 所有引用此模型的实体共用</strong>
      <code>assets/meshes/{uid}.mesh.toml</code>
      <div className="mesh-line">
        <span>最大距离</span>
        <label><input type="checkbox" disabled={busy} checked={model.lod.lod_range == null}
          onChange={e => { const unlimited = e.currentTarget.checked; update(m => { m.lod.lod_range = unlimited ? null : 128; }); }} />不限</label>
        {model.lod.lod_range != null && <DragNumberInput min={1} unit="m" disabled={busy}
          value={model.lod.lod_range} onCommit={value => update(m => { m.lod.lod_range = value; })}/>}
      </div>
      <div className="mesh-line">
        <span>入口档位</span>
        <select disabled={busy} value={model.lod.entry_lod}
          onChange={e => { const value = Number(e.target.value); update(m => { m.lod.entry_lod = value; }); }}>
          {model.levels.map((_, i) => <option key={i} value={i}>LOD{i}</option>)}
        </select>
      </div>
      {(["hysteresis_ratio","preload_margin_ratio"] as const).map((key,i) => <div key={key} className="mesh-line">
        <span>{i ? "预取余量" : "滞回比例"}</span>
        <DragNumberInput disabled={busy} value={model.lod[key]} min={0} max={i ? 2 : 1} speed={0.01}
          onCommit={value => update(m => { m.lod[key] = value; })}/>
      </div>)}
      {model.slots.map((slot,i) => <div key={slot.id} className="mesh-slot">
        <b>共享槽 · {slot.id}</b>
        <input aria-label={"槽名称 " + slot.id} value={slot.display_name} disabled={busy}
          onChange={e => { const name = e.target.value; update(m => { m.slots[i].display_name = name; }); }}/>
        <AssetRefInput label="默认材质" assetKind="Material" nullable disabled={busy}
          value={slot.default_material} onChange={uid => update(m => { m.slots[i].default_material = uid; })}/>
      </div>)}
      {model.levels.map((level,i) => <div className="mesh-slot" key={i}>
        <div className="mesh-line"><b>LOD{i}</b>
          {model.lod.thresholds[i] != null && <DragNumberInput min={0} disabled={busy}
            unit={screen ? undefined : "m"} speed={screen ? 0.005 : 0.1}
            value={model.lod.thresholds[i]}
            onCommit={value => update(m => { m.lod.thresholds[i] = value; })}/>}
        </div>
        <code>{level.geometry}</code>
        {[...new Set(level.ranges)].map(id => {
          const exception = level.exceptions?.find(s => s.id === id);
          const base = model.slots.find(s => s.id === id)!;
          return <div key={id}>
            <label><input type="checkbox" disabled={busy} checked={!!exception}
              onChange={() => update(m => {
                const list = m.levels[i].exceptions ?? [];
                m.levels[i].exceptions = exception ? list.filter(s => s.id !== id) : [...list, {...base}];
              })}/>此档单独指定 · {id}</label>
            {exception && <AssetRefInput label="单档默认材质" assetKind="Material" nullable disabled={busy}
              value={exception.default_material}
              onChange={uid => update(m => { m.levels[i].exceptions!.find(s => s.id === id)!.default_material = uid; })}/>}
          </div>;
        })}
      </div>)}
      <div className="mesh-line">
        <button type="button" className="btn xs" disabled={busy} onClick={() => { setDraft(undefined); setError(""); }}>取消</button>
        <button type="button" className="btn xs primary" disabled={busy} onClick={() => void apply(true)}>保存模型并重载地图</button>
      </div>
    </>}
    {error && <div role="alert" className="prop-diagnostic warn">{error}</div>}
  </div>;
}
