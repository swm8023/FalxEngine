import React, { useState } from "react";
import { DragNumberInput } from "@/components/properties/DragNumberInput";
import { PropertyRow } from "@/components/properties/PropertySheet";
import { useEditorStore } from "@/core/editorStore";
import { useStreamingStore } from "@/core/streamingStore";
import { VOLUME_ENTITY_MIME, type VolumeAddress, type VolumeListener, type SoftEntityRef, type VolumePoint } from "@/core/volume";
import { droppedReference, referencePath, sampleLabel, volumeComponent } from "@/core/volumeScene";

export function EntitySlot({ owner, target, value, label, placeholder, disabled, onDrop, clear }: {
  owner: VolumeAddress; target?: SoftEntityRef; value?: SoftEntityRef | null;
  label: string; placeholder: string; disabled: boolean;
  onDrop: (ref: SoftEntityRef) => void; clear?: () => void;
}) {
  const [over, setOver] = useState(false);
  const [error, setError] = useState("");
  const maps = useEditorStore(s => s.bridge?.maps);
  const path = value && referencePath(owner, value, target);
  const key = path?.join("/");
  const row = key && maps?.tree.get(key);
  const local = useEditorStore(s => !maps && path?.length === 1 && s.snapshot.scene?.entities.find(e => e.id === path[0]));
  const mounted = useStreamingStore(s => !maps && key && s.snapshot?.mounted_entities.find(e => e.path === key));
  const name = row ? row.name : local ? local.name : mounted ? mounted.name : undefined;
  const status = row && !row.live ? " · 未流入" : !name ? " · 等待解析" : "";
  const address = value?.kind === "self" ? "Self" : value?.kind === "local" ? "Local" : "InstancePath";
  const text = path ? (name ? name + " · " : "") + address + " #" + key + status : placeholder;
  return <>
    <div className="vol-line">
      <div className={"vol-slot" + (over ? " over" : "")} role="group" aria-label={label} aria-disabled={disabled}
        title={text + " · 从层级拖入实体"} data-volume-slot={label}
        onDragOver={e => {
          if (disabled || !e.dataTransfer.types.includes(VOLUME_ENTITY_MIME)) return;
          e.preventDefault();
          e.stopPropagation();
          e.dataTransfer.dropEffect = "copy";
          setOver(true);
        }}
        onDragLeave={() => setOver(false)}
        onDrop={e => {
          setOver(false);
          if (disabled || !e.dataTransfer.types.includes(VOLUME_ENTITY_MIME)) return;
          e.preventDefault();
          e.stopPropagation();
          try {
            const ref = droppedReference(owner, e.dataTransfer, target);
            if (ref) onDrop(ref);
            setError("");
          } catch (err) { setError(String(err)); }
        }}
      >{text}</div>
      {clear && value && <button type="button" className="btn xs" aria-label={"清除 " + label}
        disabled={disabled} onClick={clear}>清除</button>}
    </div>
    {error && <div role="alert" className="prop-diagnostic error">{error}</div>}
  </>;
}

export function SampleStatus({ point }: { point?: VolumePoint | null }) {
  return <div className={point && !point.fallback ? "vol-note" : "prop-diagnostic warn"}>{sampleLabel(point)}</div>;
}

export function LayerMask({ mask, disabled, change }: { mask: number; disabled: boolean; change: (n: number) => void }) {
  return <PropertyRow label="层掩码" description="32 位无符号整数，掩码有交集的层生效。" fieldKey="layer_mask">
    <DragNumberInput label="层掩码" value={mask} integer min={0} max={0xffffffff} disabled={disabled} onCommit={change}/>
  </PropertyRow>;
}

export function Sampling({ owner, target, value, disabled, change, override }: {
  owner: VolumeAddress; target?: SoftEntityRef; value?: VolumeListener | null; disabled: boolean;
  change: (value: VolumeListener | null) => void; override?: boolean;
}) {
  const listener = { ...volumeComponent("falx.volume_listener"), ...value };
  const inherit = override && !value;
  return <>
    <PropertyRow label="采样方式">
      <select aria-label="采样方式" disabled={disabled} value={inherit ? "" : listener.mode}
        onChange={e => {
          const mode = e.target.value as VolumeListener["mode"] | "";
          change(mode ? { ...listener, mode, anchor: mode === "anchor" ? listener.anchor : null } : null);
        }}>
        {override && <option value="">跟随目标 Listener</option>}
        <option value="world">World · 全局</option>
        <option value="self">Self · 目标自身</option>
        <option value="anchor">Anchor · 指定实体</option>
      </select>
    </PropertyRow>
    <PropertyRow label="Anchor">
      <EntitySlot label="Anchor" owner={owner} target={target} disabled={disabled}
        value={listener.anchor} placeholder={listener.mode === "anchor" ? "拖入实体 · 空时用 Self" : "拖入实体切换至 Anchor"}
        onDrop={anchor => change({ ...listener, mode: "anchor", anchor })}
        clear={() => change({ ...listener, anchor: null })}/>
    </PropertyRow>
    {!inherit && <LayerMask mask={listener.layer_mask} change={layer_mask => change({ ...listener, layer_mask })} disabled={disabled}/>}
  </>;
}
