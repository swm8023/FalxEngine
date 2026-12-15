import React from "react";
import { ScrubberInput } from "@/components/ScrubberInput";
import type { EnvironmentData, LightData, MaterialData } from "@/core/types";

/** Preserve unrounded engine values when a field merely receives focus. */
export function ScalarInput({ id, value, min, max, step, label, onCommit }: {
  id: string; value: number; min: number; max: number; step: number; label: string;
  onCommit: (v: number) => void | false;
}) {
  return <input id={id} aria-label={label} type="number" key={value} min={min} max={max} step={step}
    defaultValue={value}
    onKeyDown={ev => {
      if (ev.key === "Escape") ev.currentTarget.value = String(value);
      if (ev.key === "Enter" || ev.key === "Escape") ev.currentTarget.blur();
    }}
    onBlur={ev => {
      const v = ev.currentTarget.valueAsNumber;
      if (!Number.isFinite(v) || v < min || v > max || (step === 1 && !Number.isInteger(v))) {
        ev.currentTarget.value = String(value);
      } else if (v !== value && onCommit(v) === false) {
        ev.currentTarget.value = String(value);
      }
    }}
  />;
}

type Plane = [number, number, number, number];
const AXES: Array<[string, [number, number, number]]> = [
  ["+Y", [0, 1, 0]], ["−Y", [0, -1, 0]], ["+Z", [0, 0, 1]],
  ["−Z", [0, 0, -1]], ["+X", [1, 0, 0]], ["−X", [-1, 0, 0]],
];

/** Signed local distance along the plane normal. A tilted imported plane
 * keeps its normal unless an axis is explicitly selected. */
export function PlaneControls({ value, commit }: {
  value?: Plane; commit: (next: Plane | null) => void;
}) {
  const axis = AXES.findIndex(([, n]) => value && n.every((v, i) => Math.abs(v - value[i]) < 1e-6));
  return <>
    <label className="field-grid" title="在此网格的指定平面上绘制实时倒影。表面越粗糙，倒影越模糊。">
      <span className="field-label">平面反射</span>
      <input type="checkbox" id="ins-planar" checked={!!value}
        onChange={e => commit(e.target.checked ? [0, 1, 0, 0] : null)} />
    </label>
    {value && <>
      <label className="field-grid">
        <span className="field-label">局部法线</span>
        <select id="ins-planar-axis" value={axis}
          onChange={e => commit([...AXES[Number(e.target.value)][1], value[3]])}>
          {axis < 0 && <option disabled value={-1}>自定义</option>}
          {AXES.map(([name], i) => <option key={name} value={i}>{name}</option>)}
        </select>
      </label>
      <label className="field-grid" title="沿局部法线，从网格原点量起">
        <span className="field-label">平面距离</span>
        <ScalarInput id="ins-planar-distance" label="平面距离" value={-value[3]} step={0.001}
          min={-Number.MAX_VALUE} max={Number.MAX_VALUE}
          onCommit={d => commit([value[0], value[1], value[2], -d])} />
      </label>
    </>}
  </>;
}

export function SurfaceControls({ mat, commit, drag, builtinLit }: {
  builtinLit: boolean;
  mat: MaterialData; commit: (m: MaterialData) => void; drag: (m: MaterialData) => void;
}) {
  const opacity = mat.base_color[3];
  const frames = mat.emissive_animation;
  const intensity = Math.max(...mat.emissive_factor);
  const slider = (id: string, label: string, value: number, onChange: (v: number) => void) =>
    <label key={id} className="field-grid">
      <span className="field-label">{label}</span>
      <div className="range-row">
        <input type="range" id={id} aria-label={label} min={0} max={1} step={0.01}
          value={value} onChange={ev => onChange(ev.currentTarget.valueAsNumber)} />
        <span className="range-val">{value.toFixed(2)}</span>
      </div>
    </label>;
  return <>
    <label className="field-grid">
      <span className="field-label">混合模式</span>
      <select id="mat-alpha" value={mat.alpha_mode}
        onChange={ev => commit({ ...mat, alpha_mode: ev.target.value as MaterialData["alpha_mode"],
          transmission: ev.target.value === "blend" ? mat.transmission : undefined })}>
        <option value="opaque">不透明</option>
        <option value="mask">遮罩</option>
        <option value="blend">半透明</option>
        <option value="additive">叠加发光</option>
      </select>
    </label>
    {mat.alpha_mode !== "opaque" && slider("mat-opacity", "不透明度", opacity, v =>
      drag({ ...mat, base_color: [mat.base_color[0], mat.base_color[1], mat.base_color[2], v] }))}
    {!mat.pbr?.unlit && mat.alpha_mode === "blend" && (!mat.pbr || mat.transmission) && (
      <label className="field-grid" title="基础色表示吸收距离上的透光颜色。不透明度控制整层玻璃的覆盖率。">
        <span className="field-label">玻璃折射</span>
        <input type="checkbox" id="mat-transmit" checked={!!mat.transmission}
          onChange={ev => commit({ ...mat, transmission: ev.target.checked
            ? { amount: 1, ior: 1.5, thickness: 0.008, attenuation_distance: 0.1 } : undefined })} />
      </label>
    )}
    {!mat.pbr?.unlit && mat.transmission && <>
      {slider("mat-transmission", "透射率", mat.transmission.amount, amount =>
        drag({ ...mat, transmission: { ...mat.transmission!, amount } }))}
      {([["ior", "折射率", 1, 3], ["thickness", "厚度 (m)", 0, 100],
         ["attenuation_distance", "吸收距离 (m)", 0.0001, 10000],
         ["lens_radius", "镜面曲率半径 (m)", 0, 1000], ["dispersion", "色散 Δn", 0, 0.2]] as const).map(([k, label, min, max]) =>
        <label className="field-grid" key={k} title={k === "lens_radius"
          ? "平板玻璃设为 0。双凸透镜的光轴沿模型 Z 轴，中心厚度不能超过两倍曲率半径。"
          : k === "dispersion" ? "蓝光和红光的折射率之差，0 关闭色散" : undefined}>
          <span className="field-label">{label}</span>
          <ScalarInput id={"mat-" + k} value={mat.transmission![k] ?? 0} label={label}
            min={min} max={max} step={0.001} onCommit={v =>
              commit({ ...mat, transmission: { ...mat.transmission!, [k]: v } })} />
        </label>)}
    </>}
    {mat.alpha_mode === "mask" && slider("mat-cutoff", "裁切阈值", mat.alpha_cutoff, v =>
      drag({ ...mat, alpha_cutoff: v }))}
    {!mat.pbr?.unlit && mat.alpha_mode !== "additive" && ([
      ["occlusion_strength", "遮蔽强度"], ["clearcoat", "清漆强度"], ["coat_roughness", "清漆粗糙度"],
      ["sheen", "织物光泽"], ["translucency", "薄材质透光"],
    ] as const).filter(([k]) => !builtinLit || (k !== "clearcoat" && k !== "coat_roughness"))
      .map(([k, name]) => k === "coat_roughness" && mat.clearcoat === 0 ? null :
      slider("mat-" + k, name, mat[k], v => drag({ ...mat, [k]: v })))}
    {["UV 缩放", "UV 偏移"].map((label, row) => (
      <div className="vec3-row" key={label}>
        <span className="field-label">{label}</span>
        {(["x", "y"] as const).map((axis, i) => {
          const index = 2 * row + i;
          return <ScrubberInput key={axis} id={"mat-uv-" + index} axis={axis} value={mat.uv_transform[index]}
            step={0.01} onChange={v => {
              const uv: MaterialData["uv_transform"] = [...mat.uv_transform];
              uv[index] = Math.max(-65536, Math.min(65536, v));
              drag({ ...mat, uv_transform: uv });
            }} />;
        })}
      </div>
    ))}
    {!mat.pbr?.unlit && <>
    <div className="field-grid">
      <label className="field-label" htmlFor="mat-energy">自发光强度</label>
      <ScalarInput id="mat-energy" label="自发光强度" value={intensity} min={0} max={65504} step={0.1}
        onCommit={v => {
          const factor = (n: number) => intensity > 0 ? n * v / intensity : v;
          commit({ ...mat, emissive_factor: mat.emissive_factor.map(factor) as MaterialData["emissive_factor"] });
        }} />
    </div>
    <label className="field-grid">
      <span className="field-label">发光序列图</span>
      <input id="mat-sequence" type="checkbox" checked={!!frames}
        onChange={ev => commit({ ...mat, emissive_animation: ev.currentTarget.checked
          ? { columns: 4, rows: 4, fps: 24 } : undefined })} />
    </label>
    {frames && ([["columns", "每行帧数"], ["rows", "总行数"], ["fps", "每秒帧数"]] as const).map(([key, label]) =>
      <div key={key} className="field-grid">
        <span className="field-label">{label}</span>
        <ScalarInput id={"mat-" + key} label={label} value={frames[key]} min={key === "fps" ? 0 : 1}
          max={key === "fps" ? 240 : 256} step={key === "fps" ? 0.1 : 1}
          onCommit={v => commit({ ...mat, emissive_animation: { ...frames, [key]: v } })} />
      </div>)}
    </>}
  </>;
}

export function EmitterControls({ light, commit }: {
  light: LightData; commit: (data: LightData) => void;
}) {
  const directional = light.kind === "directional";
  const patch = (fields: Partial<LightData>) => commit({ ...light, ...fields });
  return <>
    <label className="field-grid">
      <span className="field-label">光源类型</span>
      <select id="ins-light-kind" value={light.kind} onChange={ev => {
        const kind = ev.currentTarget.value as LightData["kind"];
        patch({ kind, source_radius: 0, cast_shadow: kind === "directional" });
      }}>
        <option value="directional">方向光</option>
        <option value="point">点光源</option>
        <option value="spot">聚光灯</option>
        <option value="rect">矩形光源</option>
      </select>
    </label>
    {light.kind === "rect" && ["宽度 m", "高度 m"].map((label, index) =>
      <label key={label} className="field-grid">
        <span className="field-label">{label}</span>
        <ScalarInput id={"ins-rect-" + index} label={label} step={0.01}
          min={0.001} max={10000} value={light.rect_size[index]} onCommit={v => {
            const rect_size: [number, number] = [...light.rect_size];
            rect_size[index] = v;
            patch({ rect_size });
          }} />
      </label>)}
    <label className="field-grid">
        <span className="field-label">{directional ? "光源角直径 °" : light.kind === "rect" ? "边缘柔化 m" : "光源半径 m"}</span>
        <ScalarInput id="ins-radius" label="光源大小" step={0.001} min={0}
          max={directional ? 179 : 10000}
          value={directional ? Number((Math.atan(light.source_radius) * 360 / Math.PI).toFixed(4)) : light.source_radius}
          onCommit={v => patch({ source_radius: directional ? Math.tan(v * Math.PI / 360) : v })} />
    </label>
    {light.kind === "spot" && ([["inner_cone", "内锥半角 °"], ["outer_cone", "外锥半角 °"]] as const)
      .map(([key, label]) => <label key={key} className="field-grid">
        <span className="field-label">{label}</span>
        <ScalarInput id={"ins-" + key} label={label} step={0.1} min={0} max={90}
          value={Number((light[key] * 180 / Math.PI).toFixed(3))}
          onCommit={v => {
            const angle = v * Math.PI / 180;
            patch(key === "inner_cone" ? { inner_cone: angle, outer_cone: Math.max(angle, light.outer_cone) }
              : { inner_cone: Math.min(angle, light.inner_cone), outer_cone: angle });
          }} />
      </label>)}
    {!directional && <label className="field-grid">
      <span className="field-label">影响范围 m</span>
      <ScalarInput id="ins-lrange" label="影响范围" step={0.1} min={0.001} max={100000}
        value={light.range} onCommit={range => patch({ range })} />
    </label>}
    <label className="field-grid" title="有有效光照贴图时，抑制这部分实时漫反射，避免重复打光。">
      <span className="field-label">已烘焙漫反射</span>
      <ScalarInput id="ins-baked-diffuse" label="已烘焙漫反射" step={0.01} min={0} max={1}
        value={light.baked_diffuse} onCommit={baked_diffuse => patch({ baked_diffuse })} />
    </label>
    {!directional && <label className="field-grid">
      <span className="field-label">闪烁幅度</span>
      <ScalarInput id="ins-flicker" label="闪烁幅度" step={0.01} min={0} max={1}
        value={light.flicker} onCommit={flicker => patch({ flicker })} />
    </label>}
    {light.kind !== "rect" && <label className="field-grid">
      <span className="field-label">投射阴影</span>
      <input id="ins-lshad" type="checkbox" checked={light.cast_shadow}
        onChange={ev => patch({ cast_shadow: ev.currentTarget.checked })} />
    </label>}
  </>;
}

export function ProbeControls({ env, commit }: {
  env: EnvironmentData; commit: (e: EnvironmentData) => void;
}) {
  const box = env.probe;
  return <>
    <label className="field-grid" title="使用房间的世界坐标边界校正 HDR 反射。室外背景改用环境色。">
      <span className="field-label">局部反射探针</span>
      <input type="checkbox" id="ins-probe" checked={!!box}
        onChange={ev => commit({ ...env, probe: ev.currentTarget.checked
          ? { position: [0, 1.5, 0], min: [-5, 0, -5], max: [5, 3, 5] } : undefined })} />
    </label>
    {box && ([["position", "采集位置"], ["min", "最小边界"], ["max", "最大边界"]] as const)
      .map(([key, name]) => <div key={key} className="vec3-row">
        <span className="field-label">{name}</span>
        {(["x", "y", "z"] as const).map((axis, i) =>
          <ScrubberInput key={axis} axis={axis} id={`ins-probe-${key}-${axis}`} value={box[key][i]}
            step={0.02} onChange={v => {
              const next = { ...box, [key]: [...box[key]] };
              next[key][i] = v;
              if (next.min[i] < next.position[i] && next.position[i] < next.max[i]) {
                commit({ ...env, probe: next });
              }
            }} />)}
      </div>)}
  </>;
}
