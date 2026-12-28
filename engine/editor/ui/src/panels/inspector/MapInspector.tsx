import React, { useEffect, useSyncExternalStore } from "react";
import { useEditorStore } from "@/core/editorStore";
import { useConsoleStore } from "@/core/consoleStore";
import { VectorInput } from "@/components/properties/VectorInput";
import type { MapClient } from "@/core/mapClient";
import { MeshRendererInspector } from "./MeshRendererInspector";

export function MapInspector({maps}: {maps: MapClient}) {
  useSyncExternalStore(maps.listen, maps.snapshot);
  useEffect(() => maps.watch("inspector"), [maps]);
  const readOnly = useEditorStore(s => s.isReadOnly || s.playStatus !== "editing");
  const node = maps.tree.selected;
  if (!node) return <div className="empty-state">选择层级中的实体以检查组件</div>;
  const current = maps.selected;
  if (!current || current.row.entity !== node.live?.entity) return <div className="mesh-block">
    <strong>{node.name}</strong>
    <span>{node.live ? "读取组件中…" : node.cell ? "尚未流入 · 双击或按 F 聚焦" : "分区标记"}</span>
    {node.cell && <code>Cell · {node.cell}</code>}
  </div>;
  const { row, transform, mesh_renderer } = current;
  const disabled = readOnly || row.path?.length !== 1;
  function apply(action: () => void) {
    if (disabled) return;
    try {
      action();
      maps.refresh();
      useEditorStore.getState().syncFromBridge();
    } catch (error) { useConsoleStore.getState().push(String(error), "error"); }
  }
  return <div className="mesh-inspector">
    <div className="mesh-block">
      <input id="ins-name" aria-label="实体名称" key={row.entity+row.name} defaultValue={row.name}
        disabled={disabled} onKeyDown={e=>{ if (e.key === "Enter") e.currentTarget.blur(); }}
        onBlur={e=>{
          const value = e.target.value.trim();
          if (value && value !== row.name) apply(()=>maps.edit("falx.name",{value}));
        }}/>
      <div className="mesh-line"><span>{node.key} · {row.visible ? "显示" : "隐藏"}</span>
        {disabled && <span>只读</span>}
      </div>
      {node.cell && <code>Cell · {node.cell}</code>}
      {transform && (["translation","rotation","scale"] as const).map((field,i) =>
        <div key={field}>
          <span>{["位置 (m)","旋转 (rad)","缩放"][i]}</span>
          <VectorInput disabled={disabled} value={transform[field]} idPrefix={"map-"+field}
            onCommit={next=>apply(()=>maps.command("transform",{
              path:row.path, value:{...transform,[field]:next}, commit:true,
            }))}/>
        </div>)}
    </div>
    {mesh_renderer && <MeshRendererInspector key={node.key + mesh_renderer.model.uid}
      maps={maps} view={mesh_renderer} disabled={disabled}/>}
  </div>;
}
