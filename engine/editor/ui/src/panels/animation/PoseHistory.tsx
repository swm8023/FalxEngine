import React, { useState } from "react";
import type { Snapshot, Vec3 } from "@/core/animationGraph";

const planes = { 正面: [0, 1], 侧面: [2, 1], 顶视: [0, 2] } as const;
type Plane = keyof typeof planes;
type Joints = NonNullable<Snapshot["joints"]>;

export function PoseHistory({ frame, history }: { frame: Snapshot; history: Snapshot[] }) {
  const [plane, project] = useState<Plane>("正面");
  const [joint, select] = useState(0);
  const [ghost, compare] = useState(true);
  const pose = frame.joints;
  if (!pose?.length) return null;
  const focus = Math.min(joint, pose.length - 1);
  const point = pose[focus];
  const frames = history.slice(-24).filter(s => s.uid === frame.uid && s.version === frame.version);
  const previous = frames.at(-2)?.joints;
  const trail = frames.flatMap(s => s.joints?.[focus] ? [s.joints[focus].position] : []);
  const [x, y] = planes[plane];
  const points = [...pose, ...previous ?? []].map(j => j.position).concat(trail);
  const span = (axis: number) => {
    let min = Infinity, max = -Infinity;
    for (const p of points) { min = Math.min(min, p[axis]); max = Math.max(max, p[axis]); }
    return { center: (max + min) * 0.5, width: max - min };
  };
  const u = span(x), v = span(y);
  const scale = Math.min(266 / Math.max(0.001, u.width), 138 / Math.max(0.001, v.width));
  function xy(p: Vec3) {
    return [144 + (p[x] - u.center) * scale, 80 - (p[y] - v.center) * scale];
  }
  function skeleton(joints: Joints, live: boolean) {
    return <g stroke={live ? "#70d4c5" : "#7994ad"} strokeWidth={live ? 1.8 : 1.1} opacity={live ? 1 : .5}>
      {joints.map(({ parent, position }, i) => {
        if (parent == null || !joints[parent]) return null;
        const [ax, ay] = xy(joints[parent].position), [bx, by] = xy(position);
        return <line key={i} x1={ax} y1={ay} x2={bx} y2={by} />;
      })}
    </g>;
  }
  return <div className="ag-pose">
    <div className="ag-row">
      {(Object.keys(planes) as Plane[]).map(p => <button key={p} aria-pressed={p === plane}
        onClick={() => project(p)}>{p}</button>)}
      <label className="ag-check"><input type="checkbox" checked={ghost} onChange={() => compare(!ghost)} />前一帧</label>
    </div>
    <svg viewBox="0 0 288 160" aria-label="骨架姿态回看">
      <path d="M0 80H288 M144 0V160" stroke="#34404d" strokeDasharray="3 4" />
      {previous && ghost && skeleton(previous, false)}
      {skeleton(pose, true)}
      <polyline fill="none" stroke="#ffbc71" points={trail.map(p => xy(p).join(",")).join(" ")} />
      {pose.map(({ name, position }, i) => {
        const [cx, cy] = xy(position);
        return <circle key={i} cx={cx} cy={cy} r={focus === i ? 4 : 2.2} fill={focus === i ? "#ffbc71" : "#c6f0e7"}
          onClick={() => select(i)}><title>{name}</title></circle>;
      })}
    </svg>
    <label className="ag-field">跟踪骨骼
      <select aria-label="跟踪骨骼" value={focus} onChange={e => select(+e.target.value)}>
        {pose.map((item, i) => <option key={i} value={i}>{item.name} · {i}</option>)}
      </select>
    </label>
    <code>XYZ　{point.position.map(v => v.toFixed(3)).join("　")}</code>
    {frame.tick !== frame.last_solved_tick && frame.last_solved_tick != null &&
      <p>该步复用第 {frame.last_solved_tick} 步姿态</p>}
  </div>;
}
