import React, { createContext, useContext, useState } from "react";
import { AssetRefInput } from "@/components/properties/AssetRefInput";
import type { ProfileField, VolumeField, VolumeKinds, VolumeTrack, VolumeValue } from "@/core/volume";
import { dayHour, kindOf } from "@/core/volumeAuthoring";

export const ReadOnly = createContext(false);
export const initialValues: { [K in keyof VolumeKinds]: { [P in K]: VolumeKinds[K] } } = {
  float: { float: 0 }, int: { int: 0 }, bool: { bool: false }, angle: { angle: 0 },
  vec2: { vec2: [0, 0] }, vec3: { vec3: [0, 0, 0] }, vec4: { vec4: [0, 0, 0, 0] },
  color: { color: [1, 1, 1] }, quaternion: { quaternion: [0, 0, 0, 1] },
  enum: { enum: "default" }, resource: { resource: "" },
};

interface NumericProps {
  label: string; value?: number | null; onChange: (n: number) => void;
  min?: number | null; max?: number | null; step?: number; placeholder?: string;
}

export function Numeric({ label, value, min, max, step, placeholder, onChange }: NumericProps) {
  const [text, setText] = useState<string>();
  return <input type="number" aria-label={label} title={label} placeholder={placeholder}
    step={step ?? "any"} min={min ?? undefined} max={max ?? undefined}
    value={text ?? (value == null || !Number.isFinite(value) ? "" : value)}
    aria-invalid={value != null && !Number.isFinite(value)}
    onChange={event => {
      setText(event.target.value);
      onChange(event.target.valueAsNumber);
    }}
    onBlur={() => setText(undefined)} onKeyDown={e => { if (e.key === "Enter") e.currentTarget.blur(); }} />;
}

// Keep the hue visible on an SDR display even if every channel exceeds 1.
// This scale only affects the chip. The numeric controls edit linear HDR.
function swatch(v: number[]) {
  const peak = Math.max(1, ...v);
  return "color(srgb-linear " + v.map(n => n / peak).join(" ") + ")";
}

interface ValueProps {
  field: VolumeField; label: string; value: VolumeValue; change: (v: VolumeValue) => void;
}
export function ValueEditor({ field, label, value, change }: ValueProps) {
  const disabled = useContext(ReadOnly);
  if ("bool" in value) return <label>
    <input type="checkbox" aria-label={label} checked={value.bool} onChange={e => change({ bool: e.target.checked })} />
    {String(value.bool)}
  </label>;
  if ("enum" in value) return <select aria-label={label} value={value.enum} onChange={e => change({ enum: e.target.value })}>
    {!field.choices?.includes(value.enum) && <option value={value.enum}>无效 · {value.enum}</option>}
    {field.choices?.map((choice, i) => <option key={i}>{choice}</option>)}
  </select>;
  if ("resource" in value) return <div className="vol-resource">
    <AssetRefInput label={label} disabled={disabled} value={value.resource} onChange={resource => change({ resource: resource ?? "" })} />
    <input aria-label={label + " UID"} placeholder="资源 UID" value={value.resource}
      onChange={e => change({ resource: e.target.value })} />
  </div>;
  const kind = kindOf(value);
  const raw: number | number[] = Object.values(value)[0];
  const range = { min: field.min, max: field.max };
  if (!Array.isArray(raw)) return <Numeric label={label} value={raw} {...range} step={kind === "int" ? 1 : undefined}
    onChange={n => change({ [kind]: n } as VolumeValue)} />;
  const color = kind === "color";
  return <span className="vol-vector">
    {color && <i className="vol-swatch" title={"线性 HDR · " + raw.join(", ")} style={{ background: swatch(raw) }} />}
    {raw.map((n, i) => {
      const channel = (color ? "RGB" : "XYZW")[i];
      return <label key={i}>{channel}<Numeric label={label + " " + channel} value={n} {...range}
        onChange={x => {
          const next = [...raw];
          next[i] = x;
          change({ [kind]: next } as VolumeValue);
        }} /></label>;
    })}
  </span>;
}

function Gradient({ track }: { track: VolumeTrack }) {
  // This strip locates authored stops. All evaluated colors come from trace().
  const stops = track.keys.flatMap(k => "color" in k.value && Number.isFinite(k.hour)
    ? [{ hour: dayHour(k.hour), rgb: k.value.color }] : []).sort((a, b) => a.hour - b.hour);
  if (!stops.length) return null;
  const last = stops[stops.length - 1];
  const cyclic = [{ ...last, hour: last.hour - 24 }, ...stops, { ...stops[0], hour: stops[0].hour + 24 }];
  const ramp = cyclic.map(s => swatch(s.rgb) + " " + s.hour / 24 * 100 + "%");
  return <div className="vol-gradient" aria-label="HDR 渐变色标" title="0–24 h 色标示意，按峰值缩放显示 · 精确采样请查看 Volume Debugger"
    style={{ background: "linear-gradient(to right in srgb-linear, " + ramp.join(", ") + ")" }}>
    {stops.map(({ hour, rgb }, i) => <i key={i} title={hour + " h · " + rgb.join(", ")} style={{ left: hour / 24 * 100 + "%" }} />)}
  </div>;
}

type Source = ProfileField["source"];
interface SourceProps {
  field: VolumeField; name: string; source: Source; change: (v: Source) => void;
}
export function SourceEditor({ field, name, source, change }: SourceProps) {
  const track = "track" in source ? source.track : null;
  const first = "constant" in source ? source.constant : source.track.keys[0]?.value ?? field.default;
  const discrete = ["bool", "enum", "resource"].includes(kindOf(field.default));
  function edit(fn: (t: VolumeTrack) => void) {
    const next = structuredClone(track!);
    fn(next);
    change({ track: next });
  }
  return <div className="vol-source">
    <div className="vol-row">
      <select aria-label={name + " 来源"} value={track ? "track" : "constant"}
        onChange={e => change(e.target.value === "track"
          ? { track: { interpolation: "linear", keys: [{ hour: 0, value: first }] } }
          : { constant: first })}>
        <option value="constant">常量</option>
        <option value="track">{"color" in field.default ? "HDR 渐变" : "TOD 轨道"}</option>
      </select>
      {!track ? <ValueEditor label={name + " 值"} field={field} value={first} change={constant => change({ constant })} />
        : <>
          {discrete ? <small>保持前键</small> :
            <select aria-label={name + " 插值"} value={track.interpolation ?? "linear"}
              onChange={e => edit(t => { t.interpolation = e.target.value as VolumeTrack["interpolation"]; })}>
              <option value="linear">线性</option><option value="smoothstep">Smoothstep</option>
            </select>}
          <button className="btn xs" aria-label={name + " 添加关键帧"} onClick={() => edit(t => {
            const last = t.keys.at(-1);
            const occupied = new Set(t.keys.map(k => dayHour(k.hour)));
            let hour = last ? dayHour(last.hour + 1) : 0;
            if (occupied.has(hour)) {
              hour = 0;
              const step = 24 / (occupied.size + 1);
              for (let i = 1; occupied.has(hour); i++) hour = i * step;
            }
            t.keys.push({ hour, value: last?.value ?? field.default });
          })}>＋ 关键帧</button>
          <small>跨日循环</small>
        </>}
    </div>
    {track && "color" in field.default && <Gradient track={track} />}
    {track?.keys.map((key, i) => {
      const label = name + " 关键帧 " + (i + 1);
      return <div className="vol-row" key={i}>
        <label><Numeric label={label + " 时刻"} value={key.hour} onChange={hour => edit(t => { t.keys[i].hour = hour; })} />h</label>
        <ValueEditor label={label + " 值"} field={field} value={key.value} change={value => edit(t => { t.keys[i].value = value; })} />
        <button className="btn xs ghost" aria-label={"删除 " + label}
          onClick={() => edit(t => { t.keys.splice(i, 1); })}>移除</button>
      </div>;
    })}
  </div>;
}
