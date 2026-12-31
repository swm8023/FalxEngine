import React, { useMemo, useState } from "react";
import { unique, type IkConstraint, type Snapshot, type Vec3 } from "@/core/animationGraph";
import { Bone, NumberField, Remove, TextField, Vector, type EditorProps } from "./Fields";
import { BoneTreePicker, type BoneNode } from "./BoneTreePicker";
import type { GizmoTarget } from "./ViewportGizmoOverlay";
import "@/styles/animation-ik.css";

type Joints = NonNullable<Snapshot["joints"]>;
type Limb = Extract<IkConstraint, { kind: "limb" }>;
type Change = (patch: Partial<IkConstraint>, group?: object) => void;
type Handle = "target" | "pole" | "direction";
const planes = { XY: [0, 1], ZY: [2, 1], XZ: [0, 2] } as const;
type Plane = keyof typeof planes;
const empty: Joints = [];
const length = (v: Vec3) => Math.hypot(...v);
const difference = (a: Vec3, b: Vec3): Vec3 => [a[0] - b[0], a[1] - b[1], a[2] - b[2]];
const offset = (p: Vec3, v: Vec3, k: number): Vec3 => [p[0] + k * v[0], p[1] + k * v[1], p[2] + k * v[2]];

// Match Skeleton.resolve, including rigs where parents follow children in node order.
function boneTable(joints: Joints) {
  const ids = new Map<string, number>();
  const record = (key: string, i: number) => {
    if (key && !key.split("/").some(s => !s.trim())) ids.set(key, ids.has(key) ? -1 : i);
  };
  const lineage = joints.map(({ parent }, i) => {
    const path = [i];
    for (let p = parent; p != null && joints[p] && path.length < joints.length; p = joints[p].parent) {
      path.push(p);
    }
    return path.reverse();
  });
  const paths = joints.map(({ name }, i) => {
    if (!name.includes("/")) record(name, i);
    const parts = lineage[i].map(id => joints[id].name);
    if (parts.some(part => part.includes("/"))) return "";
    const path = parts.join("/");
    if (path !== name) record(path, i);
    return path;
  });
  const resolve = (name: string) => ids.get(name) ?? -1;
  const names = joints.map(({ name }, i) => resolve(name) === i ? name : resolve(paths[i]) === i ? paths[i] : "");
  const pathBetween = (parent: number, child: number) => {
    const path = lineage[child] ?? [];
    const start = path.indexOf(parent);
    return start >= 0 && parent !== child ? path.slice(start) : [];
  };
  return { resolve, names, lineage, pathBetween };
}
type Table = ReturnType<typeof boneTable>;

function chainAt(joints: Joints, names: string[], tip: number) {
  const mid = joints[tip]?.parent;
  const root = mid == null ? null : joints[mid]?.parent;
  if (mid == null || root == null || !names[root] || !names[mid] || !names[tip]) return;
  return {
    root: names[root], mid: names[mid], tip: names[tip],
    target: joints[tip].position, pole: joints[mid].position,
  };
}

function defaultLimb(joints: Joints, table: Table, options: string[], existing: IkConstraint[]) {
  const used = new Set(existing.flatMap(c => c.kind === "limb" ? [table.resolve(c.tip)] : []));
  const candidates = joints.map((joint, i) => ({ joint, i })).filter(({ i }) => chainAt(joints, table.names, i));
  const available = candidates.filter(({ i }) => !used.has(i));
  const candidate = available.find(({ joint }) => /hand|wrist|foot|ankle|手|脚|踝/i.test(joint.name))
    ?? available[0] ?? candidates[0];
  return (candidate && chainAt(joints, table.names, candidate.i)) ?? {
    root: options[0] ?? "", mid: options[1] ?? "", tip: options[2] ?? "",
    target: [0, 1, 0] as Vec3, pole: [0, 0, 1] as Vec3,
  };
}

function BoneChoice({ label, value, options, boneNodes, onHoverBone, change }: {
  label: string; value: string; options: string[]; boneNodes?: BoneNode[];
  onHoverBone?: (bone: string | null) => void; change: (next: string) => void;
}) {
  const [manual, setManual] = useState(false);
  return <div className="ag-ik-bone">
    {!options.length || manual ? <Bone label={label} value={value} change={change} /> :
      boneNodes?.length ? (
        <label className="ag-field">{label}
          <BoneTreePicker bones={boneNodes} value={value} compact onHoverBone={onHoverBone} onChange={change} />
        </label>
      ) : (
        <label className="ag-field">{label}
          <select aria-label={label} value={value} title={value} onChange={e => change(e.currentTarget.value)}>
            {!options.includes(value) && <option value={value}>{value || "请选择"}</option>}
            {options.map(name => <option key={name} value={name}>{name}</option>)}
          </select>
        </label>
      )}
    {options.length > 0 && <button aria-label={label + (manual ? "选择骨骼" : "输入路径")}
      onClick={() => setManual(!manual)}>{manual ? "列表" : "路径"}</button>}
  </div>;
}

function Coordinates({ label, value, change }: {
  label: string; value: Vec3; change: (v: Vec3, group: object) => void;
}) {
  return <div role="group" aria-label={label}>
    <Vector label={label} value={value} change={(i, n, group) => {
      const next: Vec3 = [...value];
      next[i] = n;
      change(next, group);
    }} />
  </div>;
}

function LimbFields({ constraint: c, options, table, joints, boneNodes, onHoverBone, onSelectGizmo, change }: {
  constraint: Limb; options: string[]; table: Table; joints: Joints;
  boneNodes?: BoneNode[]; onHoverBone?: (bone: string | null) => void;
  onSelectGizmo?: (target: GizmoTarget) => void; change: Change;
}) {
  const tip = table.resolve(c.tip);
  const chain = chainAt(joints, table.names, tip);
  const mid = table.resolve(c.mid);
  const roots = table.lineage[mid]?.slice(0, -1).map(i => table.names[i]).filter(Boolean);
  const mids = table.pathBetween(table.resolve(c.root), tip).slice(1, -1).map(i => table.names[i]).filter(Boolean);
  const tips = table.names.filter((name, i) => name && table.lineage[i].length >= 3);
  return <>
    <BoneChoice label="末端" options={tips.length ? tips : options} boneNodes={boneNodes} onHoverBone={onHoverBone} value={c.tip} change={tip => {
      const next = table.resolve(tip);
      // Switching limbs as one edit keeps the new tip from invalidating its own preview.
      const replacement = chainAt(joints, table.names, next);
      change(replacement && !table.pathBetween(mid, next).length ? replacement : { tip });
    }} />
    <div className="ag-row ag-ik-fit">
      <button disabled={!chain} onClick={() => chain && change(chain)}
        title="以末端的两级父骨骼建立链，并从本帧取目标和极点">从末端匹配父链</button>
      <button disabled={!joints[tip]} onClick={() => change({ target: joints[tip].position })}>目标贴到末端</button>
      {onSelectGizmo && <>
        <button type="button" onClick={() => onSelectGizmo({ kind: "ik-target", name: c.name })}>3D 目标</button>
        <button type="button" onClick={() => onSelectGizmo({ kind: "ik-pole", name: c.name })}>3D 极点</button>
      </>}
    </div>
    <BoneChoice label="根骨" options={roots?.length ? roots : options} boneNodes={boneNodes} onHoverBone={onHoverBone} value={c.root} change={root => change({ root })} />
    <BoneChoice label="中段" options={mids.length ? mids : options} boneNodes={boneNodes} onHoverBone={onHoverBone} value={c.mid} change={mid => change({ mid })} />
    <Coordinates label="目标位置" value={c.target} change={(target, group) => change({ target }, group)} />
    <Coordinates label="极点位置" value={c.pole} change={(pole, group) => change({ pole }, group)} />
    <div className="ag-row">
      <NumberField label="Soft-IK 缓冲" value={c.soft ?? 0} min={0} max={1} step={0.02}
        change={(soft, group) => change({ soft }, group)} />
      <NumberField label="最大拉伸" value={c.max_stretch ?? 1} min={1} max={2} step={0.02}
        change={(max_stretch, group) => change({ max_stretch }, group)} />
    </div>
    <label className="ag-check">
      <input type="checkbox" checked={!!c.normal}
        onChange={e => change({ normal: e.target.checked ? [0, 1, 0] : null })} />
      末端 +Y 对齐地面法线
    </label>
    {c.normal && <Coordinates label="地面法线" value={c.normal} change={(normal, group) => change({ normal }, group)} />}
    {c.normal && !length(c.normal) && <p role="alert">法线不能为零。</p>}
  </>;
}

export function IKEditor({ source, edit, bones = [], frame, boneNodes, onHoverBone, onSelectGizmo }: EditorProps & {
  bones?: string[]; frame?: Snapshot; boneNodes?: BoneNode[];
  onHoverBone?: (bone: string | null) => void; onSelectGizmo?: (target: GizmoTarget) => void;
}) {
  const constraints = source.ik ?? [];
  const [selection, select] = useState(0);
  const index = Math.min(selection, constraints.length - 1);
  const current = constraints[index];
  const aimIndex = constraints.slice(0, index).filter(c => c.kind === "aim").length;
  const aimError = frame?.ik?.aim_errors?.[aimIndex];
  const joints = frame?.joints ?? empty;
  const table = useMemo(() => boneTable(joints), [joints]);
  const options = Array.from(new Set((joints.length ? table.names : bones).filter(Boolean)));
  const change: Change = (patch, group) => edit(g => {
    const c = g.ik?.[index];
    if (c && c.kind === current.kind) Object.assign(c, patch);
  }, group);
  const add = (kind: IkConstraint["kind"]) => {
    const name = unique(constraints, kind === "aim" ? "Aim" : "Limb");
    const item: IkConstraint = kind === "aim"
      ? { kind, name, weight: 1, bone: options.find(n => /spine|chest|neck|脊|胸/i.test(n)) ?? options[0] ?? "",
        axis: [0, 0, 1], direction: [0, 0, 1] }
      : { kind, name, weight: 1, normal: null, ...defaultLimb(joints, table, options, constraints) };
    edit(g => { (g.ik ??= []).push(item); });
    select(constraints.length);
  };
  return <section className="ag-section ag-ik">
    <div className="ag-row ag-heading">
      <strong>IK 约束 · {constraints.length}</strong>
      <div className="ag-row">
        <button onClick={() => add("aim")} aria-label="添加瞄准约束">＋ 瞄准</button>
        <button onClick={() => add("limb")} aria-label="添加两骨 IK">＋ 两骨 IK</button>
      </div>
    </div>
    {current ? <div className="ag-row">
      <label className="ag-field">当前
        <select aria-label="IK 约束" value={index} onChange={e => select(+e.currentTarget.value)}>
          {constraints.map((c, i) => <option key={i} value={i}>{c.kind === "aim" ? "瞄准" : "两骨"} · {c.name}</option>)}
        </select>
      </label>
      <Remove label="IK 约束" onClick={() => {
        edit(g => { g.ik?.splice(index, 1); });
        select(Math.max(0, index - 1));
      }} />
    </div> : <p>添加瞄准来控制朝向，或用两骨 IK 调整握持和落脚位置。</p>}
    {joints.length > 0 ?
      <Projection key={source.skeleton + "/" + index + "/" + current?.kind}
        joints={joints} table={table} constraint={current} change={change} /> :
      <div className="ag-ik-empty"><strong>暂无关节预览</strong>
        <p>选择骨架和片段后可拖动目标。也可以直接填写骨骼路径和模型空间坐标。</p>
      </div>}
    {current && <div className="ag-item" key={index + "/" + current.kind}>
      <div className="ag-row">
        <TextField label="名称" value={current.name} change={name => change({ name })}
          invalid={name => !name || constraints.some((c, i) => i !== index && c.name.trim() === name)} />
        <NumberField label="权重" value={current.weight} min={0} max={1} step={0.05}
          change={(weight, group) => change({ weight }, group)} />
      </div>
      {current.kind === "limb" ?
        <LimbFields constraint={current} options={options} joints={joints} table={table}
          boneNodes={boneNodes} onHoverBone={onHoverBone} onSelectGizmo={onSelectGizmo} change={change} /> :
        <>
          <BoneChoice label="瞄准骨骼" options={options} boneNodes={boneNodes} onHoverBone={onHoverBone} value={current.bone} change={bone => change({ bone })} />
          {onSelectGizmo && (
            <button type="button" onClick={() => onSelectGizmo({ kind: "ik-aim", name: current.name })}>
              在 3D 视口选中瞄准方向
            </button>
          )}
          <Coordinates label="骨骼局部轴" value={current.axis} change={(axis, group) => change({ axis }, group)} />
          <Coordinates label="模型空间方向" value={current.direction}
            change={(direction, group) => change({ direction }, group)} />
          {aimError != null && <output title="求解后的骨骼局部轴与模型空间目标方向的夹角">
            瞄准误差 {aimError.toFixed(2)}°
          </output>}
          {(!length(current.axis) || !length(current.direction)) && <p role="alert">局部轴和瞄准方向都不能为零。</p>}
        </>}
    </div>}
  </section>;
}

function chainInfo(joints: Joints, table: Table, c?: IkConstraint) {
  if (!c) return { chain: [], pins: [] };
  if (c.kind === "limb") {
    const pins = [c.root, c.mid, c.tip].map(table.resolve);
    const first = table.pathBetween(pins[0], pins[1]);
    const second = table.pathBetween(pins[1], pins[2]);
    if (!first.length || !second.length) return { chain: [], pins: [], problem: "请按父子关系选择根骨、中段与末端。" };
    return { pins, chain: first.concat(second.slice(1)) };
  }
  const bone = table.resolve(c.bone);
  if (bone < 0) return { chain: [], pins: [], problem: "找不到唯一的瞄准骨骼，请检查完整路径。" };
  const child = joints.findIndex(j => j.parent === bone && length(difference(j.position, joints[bone].position)) > 1e-6);
  return { pins: [bone], chain: child < 0 ? [bone] : [bone, child] };
}

type Point = [number, number];
const width = 320, height = 208;

function fit(points: Vec3[], plane: Plane) {
  const [x, y] = planes[plane];
  let left = Infinity, right = -Infinity, bottom = Infinity, top = -Infinity;
  for (const p of points) {
    left = Math.min(left, p[x]);
    right = Math.max(right, p[x]);
    bottom = Math.min(bottom, p[y]);
    top = Math.max(top, p[y]);
  }
  const scale = Math.min((width - 48) / Math.max(right - left, 0.01), (height - 48) / Math.max(top - bottom, 0.01));
  return { x, y, scale, cx: (left + right) / 2, cy: (bottom + top) / 2 };
}
type Camera = ReturnType<typeof fit>;
type Drag = {
  pointer: number; handle: Handle; start: Point; value: Vec3;
  camera: Camera; factor: number;
};

function pointInView(e: React.PointerEvent<SVGSVGElement>): Point | undefined {
  const matrix = e.currentTarget.getScreenCTM();
  if (!matrix) return;
  const p = new DOMPoint(e.clientX, e.clientY).matrixTransform(matrix.inverse());
  return [p.x, p.y];
}

function Arrow({ start, end }: { start: Point; end: Point }) {
  const dx = end[0] - start[0], dy = end[1] - start[1];
  const distance = Math.hypot(dx, dy);
  if (distance < 1) return null;
  return <g transform={`translate(${start}) rotate(${Math.atan2(dy, dx) * 180 / Math.PI})`}>
    <line x2={distance} stroke="currentColor" strokeWidth={2} />
    {distance > 10 && <path d={`M ${distance} 0 l -7 -4 v 8 z`} fill="currentColor" />}
  </g>;
}

function Projection({ joints, table, constraint: c, change }: {
  joints: Joints; table: Table; constraint?: IkConstraint; change: Change;
}) {
  const [plane, setPlane] = useState<Plane>(c?.kind === "aim" ? "ZY" : "XY");
  const [focused, focus] = useState(false);
  const [pole, setPole] = useState(false);
  const [drag, setDrag] = useState<Drag>();
  const { pins, chain, problem } = chainInfo(joints, table, c);
  const positions = joints.map(j => j.position);
  const origin = positions[pins[0]], tip = positions[pins[2]];
  const aim = c?.kind === "aim" && origin ? c : undefined;
  const limb = c?.kind === "limb" && tip ? c : undefined;
  const reach = positions.reduce((r, p) => Math.max(r, length(difference(p, positions[0]))), 0.01);
  const factor = drag?.factor ?? (aim ? reach * 0.35 / (length(aim.direction) || 1) : 1);
  const direction = aim && offset(origin, aim.direction, factor);
  const normal = limb?.normal && offset(tip, limb.normal, reach * 0.13 / (length(limb.normal) || 1));
  const points = focused && chain.length ? chain.map(i => positions[i]) : positions.slice();
  if (direction) points.push(direction);
  if (limb) points.push(limb.target, limb.pole);
  if (normal) points.push(normal);
  const camera = drag?.camera ?? fit(points, plane);
  const project = (p: Vec3): Point => [
    width / 2 + (p[camera.x] - camera.cx) * camera.scale,
    height / 2 - (p[camera.y] - camera.cy) * camera.scale,
  ];
  const projected = positions.map(project);
  const active: Handle = aim ? "direction" : pole ? "pole" : "target";
  const handleValue = (handle: Handle) => handle === "direction" ? aim?.direction : limb?.[handle];
  const endpoint = (handle: Handle) => handle === "direction" ? direction : limb?.[handle];
  const primary = handleValue(active);

  // Freeze framing and the unprojected component for one gesture. A new live
  // pose can arrive between any two pointer events, including during playback.
  const move = (d: Drag, [px, py]: Point) => {
    const { x, y, scale } = d.camera;
    const v: Vec3 = [...d.value];
    v[x] += (px - d.start[0]) / (scale * d.factor);
    v[y] -= (py - d.start[1]) / (scale * d.factor);
    if (v.every(Number.isFinite) && (d.handle !== "direction" || length(v) > 1e-6)) {
      change({ [d.handle]: v }, d);
    }
  };
  const begin = (e: React.PointerEvent<SVGSVGElement>) => {
    if (drag || !e.isPrimary || e.button !== 0 || !primary) return;
    const hit = (e.target as Element).closest("[data-handle]")?.getAttribute("data-handle");
    const handle = hit === "target" || hit === "pole" || hit === "direction" ? hit : active;
    const value = handleValue(handle), point = endpoint(handle), at = pointInView(e);
    if (!value || !point || !at) return;
    e.preventDefault();
    e.currentTarget.setPointerCapture(e.pointerId);
    const gesture = { pointer: e.pointerId, start: hit ? at : project(point), camera, value, handle, factor };
    setPole(handle === "pole");
    setDrag(gesture);
    if (!hit) move(gesture, at);
  };
  const end = (e: React.PointerEvent<SVGSVGElement>) => {
    if (drag?.pointer === e.pointerId) setDrag(undefined);
  };
  const handleMark = (handle: Handle) => {
    const point = endpoint(handle);
    if (!point) return null;
    const title = handle === "direction" ? "瞄准方向" : handle === "pole" ? "极点" : "目标";
    return <g key={handle} data-handle={handle} data-active={handle === active}
      transform={`translate(${project(point)})`}>
      <title>{"拖动" + title}</title>
      <circle r={13} fill="transparent" />
      {handle === "pole" ? <path d="M0 -7 L7 0 0 7 -7 0 Z" /> :
        <><circle className="ag-ik-ring" r={7} /><path d="M-10 0 H10 M0 -10 V10" /></>}
    </g>;
  };
  const links = joints.map((j, i) => j.parent == null || !projected[j.parent] ? "" :
    `M${projected[j.parent]} L${projected[i]}`).join(" ");
  const goalError = limb && length(difference(tip, limb.target));
  return <div className="ag-ik-view">
    <div className="ag-row ag-ik-views">
      {(["XY", "ZY", "XZ"] as const).map((value, i) =>
        <button key={value} aria-pressed={plane === value} onClick={() => setPlane(value)}>
          {["正", "侧", "俯"][i]} {value}
        </button>)}
      <button disabled={!chain.length} aria-pressed={focused} onClick={() => focus(!focused)}>聚焦</button>
    </div>
    <svg className="ag-ik-plot" viewBox={`0 0 ${width} ${height}`} aria-label={plane + " 骨骼投影"}
      data-editable={!!primary} data-dragging={!!drag} onPointerDown={begin}
      onPointerMove={e => {
        if (drag?.pointer !== e.pointerId) return;
        const point = pointInView(e);
        if (point) move(drag, point);
      }} onPointerUp={end} onPointerCancel={end} onLostPointerCapture={end}>
      <path className="ag-ik-links" d={links} />
      {projected.map(([x, y], i) => <circle className="ag-ik-dot" key={i} cx={x} cy={y} r={2.5}>
        <title>{table.names[i] || joints[i].name}</title>
      </circle>)}
      {chain.length > 1 && <polyline className="ag-ik-link" points={chain.map(i => projected[i].join(",")).join(" ")} />}
      {pins.map((id, i) => <g key={id} transform={`translate(${projected[id]})`}>
        <circle className="ag-ik-joint" r="4" />
        <text x="7" y="-7">{limb ? ["根", "中", "末"][i] : "轴"}</text>
      </g>)}
      {limb && <>
        <path className="ag-ik-pole" d={`M${projected[pins[1]]} L${project(limb.pole)}`} />
        <path className="ag-ik-residual" d={`M${project(tip)} L${project(limb.target)}`} />
        {normal && <g className="ag-ik-normal"><Arrow start={project(tip)} end={project(normal)} /></g>}
        {handleMark(pole ? "target" : "pole")}
      </>}
      {direction && <Arrow start={project(origin)} end={project(direction)} />}
      {handleMark(active)}
      <g className="ag-ik-axes"><path d="M11 173 v24 h24" />
        <text x="7" y="169">{plane[1]}</text><text x="39" y="201">{plane[0]}</text>
      </g>
    </svg>
    {problem && <p role="alert">{problem}</p>}
    {limb && <div className="ag-row ag-ik-status">
      <button aria-pressed={!pole} onClick={() => setPole(false)}>目标</button>
      <button aria-pressed={pole} onClick={() => setPole(true)}>极点</button>
      <output title="当前帧末端与目标的三维距离，单位与模型相同">末端误差 {goalError?.toFixed(4)}</output>
    </div>}
    {primary && <p>拖动{aim ? "瞄准方向" : pole ? "极点" : "目标"}或点击投影定位，保留{"XYZ".replace(plane[0], "").replace(plane[1], "")} 坐标。</p>}
  </div>;
}
