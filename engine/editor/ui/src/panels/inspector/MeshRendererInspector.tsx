import React, { useMemo, useState } from "react";
import { useEditorStore } from "@/core/editorStore";
import { useConsoleStore } from "@/core/consoleStore";
import type { MapClient } from "@/core/mapClient";
import type { MeshProjection } from "@/core/types";
import { assignSlot, bindingState, usedSlots } from "./meshSlots";
import { MeshDefinitionEditor } from "./MeshDefinitionEditor";
import { MaterialInspector2 } from "../MaterialInspector2";
import "./meshRenderer.css";

const sources: Record<string,string> = {
  GameplayLod:"玩法单档", Gameplay:"玩法共享", InstanceLod:"实例单档",
  Instance:"实例共享", ModelLod:"模型单档",
  Model:"模型默认", Fallback:"引擎回退",
};
const lodLabel = (lod: number | null) => lod == null ? "—" : "LOD" + lod;
const error = (e: unknown) => useConsoleStore.getState().push(String(e), "error");

// Opening a document or a preview is the only action here which needs asset data.
async function openAsset(uid: string) {
  const state = useEditorStore.getState();
  const bridge = state.bridge;
  if (!bridge || state.playStatus !== "editing") return;
  try {
    if (!state.snapshot.assets.some(a => a.uid === uid)) {
      await bridge.queryAssets?.("", uid);
      if (bridge !== useEditorStore.getState().bridge) return;
      state.syncFromBridge();
    }
    const latest = useEditorStore.getState();
    const asset = latest.snapshot.assets.find(a => a.uid === uid);
    if (!asset) throw new Error("找不到资产 " + uid);
    if (latest.playStatus === "editing") await latest.openAssetTab(asset);
  } catch (e) { error(e); }
}

function Override({maps, view, slot, lod, disabled}: {
  maps: MapClient; view: MeshProjection; slot:string; lod?: number; disabled:boolean;
}) {
  const [choose, setChoose] = useState(false);
  const [inline, setInline] = useState(false);
  const assets = useEditorStore(s => s.snapshot.assets);
  const current = view.component.material_overrides?.find(item=>item.slot === slot && item.lod === lod);
  const value = current?.material ?? (lod === undefined ? view.model.slots.find(s=>s.id===slot)?.default_material : null);
  const material = assets.find(a => a.uid === value);
  const label = lod === undefined ? "实例共享" : "单档例外";
  const change = (uid: string | null) => {
    if (disabled || !uid && !current || current?.material === uid) return;
    try {
      maps.edit("falx.mesh_renderer", assignSlot(view.component, slot, lod, uid));
      useEditorStore.getState().syncFromBridge();
      setChoose(false);
      setInline(false);
    } catch (e) { error(e); }
  };
  async function browse() {
    setChoose(!choose);
    if (choose) return;
    const state = useEditorStore.getState();
    try {
      await state.bridge?.queryAssets?.("", "", "Material");
      if (state.bridge === useEditorStore.getState().bridge) state.syncFromBridge();
    } catch (e) { error(e); }
  }
  return <div data-override={lod ?? "shared"} data-slot={slot}>
    <div className="mesh-line">
      <span>{label}</span>
      <button className="btn xs" disabled={disabled} onClick={browse}>{choose ? "关闭" : current ? "更换" : "设置"}</button>
      {material && !material.builtin && !material.subName && !disabled &&
        <button type="button" className="btn xs ghost" aria-expanded={inline}
          onClick={() => setInline(!inline)}>{inline ? "收起" : "调参"}</button>}
      <button className="btn xs ghost" disabled={disabled || !current} onClick={()=>change(null)}>恢复继承</button>
    </div>
    {current && <code>{current.material}</code>}
    {inline && material && !disabled && <div className="mat-inline-embed" data-inline-material={value}>
      <MaterialInspector2 key={material.uid} uid={material.uid} embedded/>
    </div>}
    {choose && <select aria-label={label + " " + slot} value={current?.material ?? ""} disabled={disabled}
      onChange={e=>change(e.target.value)}>
      <option disabled value="">选择材质…</option>
      {assets.filter(a=>a.kind==="Material").map(a=><option key={a.uid} value={a.uid}>{a.packagePath}</option>)}
    </select>}
  </div>;
}

export function MeshRendererInspector({ maps, view, disabled }: {
  maps: MapClient; view: MeshProjection; disabled: boolean;
}) {
  const [filter,setFilter] = useState("all");
  const play = useEditorStore(s => s.playStatus !== "editing");
  // Only use names already in the editor's catalog. Inspecting a tier must
  // never fetch its asset document or create another streaming consumer.
  const assets = useEditorStore(s => s.snapshot.assets);
  const paths = useMemo(() => new Map(assets.map(a => [a.uid, a.packagePath])), [assets]);
  function ref(uid: string | null, empty = "引擎回退") {
    if (!uid) return <span className="mesh-empty">{empty}</span>;
    const path = paths.get(uid);
    return <span className="mesh-ref" title={path ? path + "\n" + uid : uid}>
      {path && <span className="mesh-path">{path}</span>}
      <code>{uid}</code>
    </span>;
  }
  const {model,tiers} = view;
  const percent = (value: number) => Number((value * 100).toFixed(2)) + "%";
  const unit = model.lod.metric.toLowerCase().includes("screen") ? "" : " m";
  return <section className="mesh-inspector">
    <div className="mesh-block">
      <strong>MeshRenderer · 逻辑 Mesh</strong>
      <div data-mesh={model.uid}>{ref(model.uid)}</div>
      <div>{model.lod.metric} · 默认范围 {model.lod.lod_range ?? "不限"} · 入口 {lodLabel(model.lod.entry_lod)}</div>
      <div>生效范围 {view.range == null ? "不限" : view.range+" m"} · 距离倍率 ×{view.multiplier ?? 1}</div>
      <div>滞回 {percent(model.lod.hysteresis_ratio)} · 预取余量 {percent(model.lod.preload_margin_ratio)}</div>
      <MeshDefinitionEditor key={model.uid} uid={model.uid} disabled={disabled}/>
      <strong>共享材质槽</strong>
      {model.slots.map(s=><div key={s.id} className="mesh-slot">
        <b>{s.display_name || "槽"} · {s.id}</b>
        <div>模型默认</div>{ref(s.default_material)}
        <Override maps={maps} slot={s.id} view={view} disabled={disabled}/>
      </div>)}
    </div>
    <div className="mesh-block" data-binding={view.bound_geometry ?? ""}>
      <div className="mesh-line"><strong>已提交绑定</strong><b>{bindingState(view)}</b></div>
      <div className="mesh-line">
        <span>当前 {lodLabel(view.active_lod)}</span>
        <span>目标 {lodLabel(view.target_lod)}</span>
        <span>预取 {lodLabel(view.prefetch_lod)}</span>
      </div>
      {ref(view.bound_geometry, "暂无几何")}
      {view.bound_materials?.map((m,i)=><div key={i}>段 {i} · 材质{ref(m)}</div>)}
    </div>
    <div className="mesh-line">
      <strong>逐档解析</strong>
      <select aria-label="查看 LOD" value={filter} onChange={e=>setFilter(e.target.value)}>
        <option value="all">全部档位</option>
        {tiers.map(t=><option key={t.lod} value={t.lod}>LOD{t.lod}</option>)}
      </select>
    </div>
    {tiers.filter(t=>filter==="all" || String(t.lod)===filter).map(t=>
      <div key={t.lod} className="mesh-block" data-tier={t.lod}>
        <div className="mesh-line">
          <strong>LOD{t.lod} · 阈值 {t.threshold == null ? "—" : t.threshold + unit}</strong>
          <button className="btn xs" disabled={play} onClick={()=>openAsset(t.geometry)}>预览几何</button>
        </div>
        <div className="mesh-line">
          <span>几何</span>
          <span className="mesh-flags">
            {t.lod === view.active_lod && <span className="mesh-active">当前</span>}
            {t.lod === view.target_lod && <span>目标</span>}
            {t.lod === view.prefetch_lod && <span>预取</span>}
          </span>
        </div>
        {ref(t.geometry)}
        <span>模型阈值 {model.lod.thresholds[t.lod] == null || model.lod.thresholds[t.lod] > 1e30 ? "—" : model.lod.thresholds[t.lod]+unit}</span>
        {usedSlots(t).map(({slot,draws})=>{
          const source = model.levels[t.lod]?.exceptions?.find(s=>s.id===slot);
          return <div className="mesh-slot" key={slot}>
            <b>槽 {slot}</b>
            {source && <div>模型单档默认{ref(source.default_material)}</div>}
            {draws.map(i=>{
              const range = t.ranges[i];
              return <div key={i} data-source={range.source} data-material={range.material ?? ""}>
                <div className="mesh-line">
                  <span>段 {i} · {sources[range.source] ?? range.source}</span>
                  {range.material && <button className="btn xs ghost" disabled={disabled}
                    onClick={()=>openAsset(range.material!)}>编辑材质资产</button>}
                </div>
                {ref(range.material)}
              </div>;
            })}
            <Override maps={maps} slot={slot} lod={t.lod} view={view} disabled={disabled}/>
          </div>;
        })}
      </div>)}
  </section>;
}
