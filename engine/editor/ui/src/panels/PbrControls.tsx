import React, { useState } from "react";
import type { AssetRecord, MaterialData, PbrFeatures, PbrMap } from "@/core/types";
import { ScalarInput } from "./SurfaceControls";

export const defaultPbr: PbrFeatures = {
  unlit: false, emissive_strength: 1, specular: 1, specular_color: [1, 1, 1],
  ior: 1.5, transmission: 0, thickness: 0, attenuation_color: [1, 1, 1],
  dispersion: 0, coat_normal_scale: 1, sheen_color: [0, 0, 0], sheen_roughness: 0,
  iridescence: 0, iridescence_ior: 1.3, thickness_min_nm: 100, thickness_max_nm: 400,
  anisotropy: 0, anisotropy_rotation: 0, retroreflection: 0, maps: {},
};
const identity: PbrMap = {
  uv: 0, offset: [0, 0], scale: [1, 1], rotation: 0, wrap: [10497, 10497], mag_filter: 9729, min_filter: 9987,
};
const slots = {
  base: "底色", normal: "法线", metal_rough: "粗糙度 G · 金属度 B", occlusion: "遮蔽 R",
  emissive: "自发光", coat: "清漆 R", coat_roughness: "清漆粗糙度 G", coat_normal: "清漆法线",
  specular: "镜面强度 A", specular_color: "镜面颜色", sheen_color: "织物光泽颜色",
  sheen_roughness: "织物粗糙度 A", transmission: "透射 R", thickness: "厚度 G",
  iridescence: "虹彩 R", iridescence_thickness: "薄膜厚度 G", anisotropy: "各向异性 RGB",
  retroreflection: "逆反射 R",
};
type Slot = keyof typeof slots;
const core = {
  base: "base_color_texture", normal: "normal_texture", metal_rough: "metallic_roughness_texture",
  occlusion: "occlusion_texture", emissive: "emissive_texture",
} as const;
type Numeric = { [K in keyof PbrFeatures]-?: PbrFeatures[K] extends number ? K : never }[keyof PbrFeatures];

export function PbrControls({ mat, textures, commit }: {
  mat: MaterialData; textures: AssetRecord[]; commit: (next: MaterialData) => void;
}) {
  const p = mat.pbr ?? defaultPbr;
  const set = (values: Partial<PbrFeatures>) => commit({ ...mat, pbr: { ...p, ...values } });
  const [selected, select] = useState<Slot>("base");
  const slot = p.unlit ? "base" : selected;
  const bound = (id: string) => id in core ? mat[core[id as keyof typeof core]] : p.maps[id]?.texture;
  const map = p.maps[slot] ?? identity;
  const field = core[slot as keyof typeof core];
  const texture = bound(slot);
  const change = (values: Partial<PbrMap>) =>
    set({ maps: { ...p.maps, [slot]: { ...map, ...values } } });

  const number = (key: Numeric, name: string, min = 0, max = 1) =>
    <label className="field-grid">
      <span className="field-label">{name}</span>
      <ScalarInput id={"pbr-" + key} label={name} min={min} max={max} step={0.01} value={p[key]}
        onCommit={v => {
          if (key === "ior" && v > 0 && v < 1) return false;
          set({ [key]: v });
        }} />
    </label>;
  const vector = (label: string, name: string, value: number[], update: (values: number[]) => void, rgb = false) =>
    <div className="field-grid"><span className="field-label">{label}</span>
      <div className="pbr-vector">{value.map((v, i) =>
        <ScalarInput key={i} id={"pbr-" + name + i} label={label + " " + (rgb ? "RGB" : "XY")[i]}
          value={v} min={rgb ? 0 : -65536} max={rgb ? 1 : 65536} step={0.01}
          onCommit={n => update(value.map((a, j) => j === i ? n : a))} />
      )}</div>
    </div>;

  return <div className="pbr-layers">
    {!p.unlit && <>
      {number("emissive_strength", "自发光倍率", 0, 65504)}
      <details open={p.specular !== 1 || mat.clearcoat > 0}>
        <summary>镜面反射与清漆</summary>
        {number("specular", "镜面强度")}
        {vector("镜面 RGB", "spec", p.specular_color, specular_color => set({ specular_color }), true)}
        {([["clearcoat", "清漆强度"], ["coat_roughness", "清漆粗糙度"]] as const).map(([key, label]) =>
          <label key={key} className="field-grid">
            <span className="field-label">{label}</span>
            <ScalarInput id={"mat-" + key} label={label} value={mat[key]} min={0} max={1} step={0.01}
              onCommit={v => commit({ ...mat, [key]: v })} />
          </label>)}
        {number("coat_normal_scale", "清漆法线强度", -32, 32)}
        {number("retroreflection", "逆反射")}
      </details>
      {!mat.transmission && <details open={p.transmission > 0 || p.ior !== 1.5}>
        <summary>透射、体积与色散</summary>
        {number("ior", "折射率", 0, 100)}
        {number("transmission", "透射率")}
        {number("thickness", "厚度 (m)", 0, 1e9)}
        {vector("衰减 RGB", "atten", p.attenuation_color, attenuation_color => set({ attenuation_color }), true)}
        <label className="field-grid"><span className="field-label">启用体积衰减</span>
          <input id="pbr-attenuation" type="checkbox" checked={p.attenuation_distance != null}
            onChange={e => set({ attenuation_distance: e.target.checked ? 1 : undefined })} />
        </label>
        {p.attenuation_distance != null && <label className="field-grid">
          <span className="field-label">衰减距离 (m)</span>
          <ScalarInput id="pbr-distance" label="衰减距离" value={p.attenuation_distance} min={1e-8}
            max={1e9} step={0.01} onCommit={attenuation_distance => set({ attenuation_distance })} />
        </label>}
        {number("dispersion", "色散", 0, 100)}
      </details>}
      <details>
        <summary>织物与各向异性</summary>
        {vector("光泽 RGB", "sheen", p.sheen_color, sheen_color => set({ sheen_color }), true)}
        {number("sheen_roughness", "光泽粗糙度")}
        {number("anisotropy", "各向异性")}
        {number("anisotropy_rotation", "旋转 (rad)", -1e5, 1e5)}
      </details>
      <details>
        <summary>薄膜虹彩</summary>
        {number("iridescence", "虹彩强度")}
        {number("iridescence_ior", "薄膜折射率", 1, 100)}
        {number("thickness_min_nm", "最薄 (nm)", 0, p.thickness_max_nm)}
        {number("thickness_max_nm", "最厚 (nm)", p.thickness_min_nm, 1e9)}
      </details>
    </>}
    <details key={p.unlit ? "unlit" : "lit"}>
      <summary>独立贴图与 UV</summary>
      <label className="field-grid"><span className="field-label">贴图槽</span>
        <select value={slot} id="pbr-slot" onChange={e => select(e.target.value as Slot)}>
          {Object.entries(slots).filter(([id]) => !p.unlit || id === "base").map(([id, name]) =>
            <option key={id} value={id}>{name}{bound(id) ? " · 已绑定" : ""}</option>)}
        </select>
      </label>
      <label className="field-grid"><span className="field-label">贴图</span>
        <select value={texture ?? ""} id="pbr-map" onChange={e => field
          ? commit({ ...mat, [field]: e.target.value || null })
          : change({ texture: e.target.value || null })}>
          <option value="">无贴图</option>
          {textures.map(t => <option key={t.uid} value={t.uid}>{t.packagePath}</option>)}
        </select>
      </label>
      <label className="field-grid"><span className="field-label">坐标集</span>
        <select value={map.uv} id="pbr-uv" onChange={e => change({ uv: Number(e.target.value) })}>
          {[0, 1, 2, 3].map(i => <option key={i} value={i}>TEXCOORD_{i}</option>)}
        </select>
      </label>
      {vector("偏移", "offset", map.offset, offset => change({ offset }))}
      {vector("缩放", "scale", map.scale, scale => change({ scale }))}
      <label className="field-grid"><span className="field-label">旋转 (rad)</span>
        <ScalarInput id="pbr-rotation" label="UV 旋转" value={map.rotation} min={-1e5} max={1e5}
          step={0.01} onCommit={rotation => change({ rotation })} />
      </label>
      {map.wrap.map((v, i) => <label key={i} className="field-grid">
        <span className="field-label">{"UV"[i]} 寻址</span>
        <select value={v} onChange={e => change({ wrap: map.wrap.map((n, j) => j === i ? Number(e.target.value) : n) })}>
          <option value={10497}>重复</option><option value={33071}>夹取</option><option value={33648}>镜像</option>
        </select>
      </label>)}
      <label className="field-grid">
        <span className="field-label">放大过滤</span>
        <select id="pbr-mag" value={map.mag_filter} onChange={e => change({ mag_filter: Number(e.target.value) })}>
          <option value={9728}>最近点</option><option value={9729}>线性</option>
        </select>
      </label>
      <label className="field-grid">
        <span className="field-label">缩小过滤</span>
        <select id="pbr-min" value={map.min_filter} onChange={e => change({ min_filter: Number(e.target.value) })}>
          <option value={9728}>最近点</option><option value={9729}>线性</option>
          <option value={9984}>最近点 · 单级 Mip</option><option value={9985}>线性 · 单级 Mip</option>
          <option value={9986}>最近点 · 跨级混合</option><option value={9987}>三线性</option>
        </select>
      </label>
    </details>
  </div>;
}
