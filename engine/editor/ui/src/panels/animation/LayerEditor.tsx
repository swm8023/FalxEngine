import React, { useRef, useState } from "react";
import { unique, type GraphSource } from "@/core/animationGraph";
import { exportMontage, importMontage, segmentsOf } from "@/core/animationMontage";
import { bypassPoseNode, deletePoseNode } from "@/core/poseGraph";
import { eulerDegToQuat, quatToEulerDeg } from "@/core/gizmoMath";
import { Bone, NameField, NumberField, Order, Pick, Remove, Section, TextField, Vector, type BoneProps } from "./Fields";
import { BoneTreePicker, type BoneNode } from "./BoneTreePicker";
import type { GizmoTarget } from "./ViewportGizmoOverlay";

type LayerExtra = {
  boneNodes?: BoneNode[];
  onHoverBone?: (bone: string | null) => void;
  activeMaskName?: string;
  onToggleMaskHeatmap?: (maskName: string) => void;
};

export function Layers({ source, edit, bones, boneNodes, onHoverBone, activeMaskName, onToggleMaskHeatmap }: BoneProps & LayerExtra) {
  const { masks, slots } = source;
  return <>
    <Section title="骨骼遮罩" add={() => edit(g => {
      g.masks.push({ name: unique(g.masks, "Mask"), branches: [{ bone: bones[0] || "", weight: 1 }] });
    })}>
      <p>分支权重作用于所选骨骼及其子树。重名骨骼可输入完整路径。</p>
      {masks.map((m, i) => <div className="ag-item" key={i}>
        <div className="ag-row">
          <NameField source={source} edit={edit} list="masks" index={i} />
          {onToggleMaskHeatmap && (
            <button type="button" aria-pressed={activeMaskName === m.name}
              title="在 3D 视口以骨骼热图可视化当前遮罩权重"
              onClick={() => onToggleMaskHeatmap(m.name)}>
              3D 热图
            </button>
          )}
          <Remove label="遮罩" onClick={() => edit(g => {
            for (const slot of g.slots) if (slot.mask === m.name) slot.mask = null;
            for (const node of g.pose_graph?.nodes ?? []) {
              if (node.kind === "blend" && node.mask === m.name) node.mask = null;
            }
            g.masks.splice(i, 1);
          })} />
        </div>
        {m.branches.map((branch, j) => <div className="ag-row" key={j}>
          {boneNodes?.length ? (
            <BoneTreePicker bones={boneNodes} value={branch.bone} compact onHoverBone={onHoverBone}
              onChange={v => edit(g => { g.masks[i].branches[j].bone = v; })} />
          ) : (
            <Bone value={branch.bone} change={v => edit(g => { g.masks[i].branches[j].bone = v; })} />
          )}
          <NumberField label="权重" value={branch.weight} min={0} max={1}
            change={(v, k) => edit(g => { g.masks[i].branches[j].weight = v; }, k)} />
          <Remove label="分支" onClick={() => edit(g => { g.masks[i].branches.splice(j, 1); })} />
        </div>)}
        <button onClick={() => edit(g => {
          const bone = bones.find(name => !m.branches.some(b => b.bone === name)) || "";
          g.masks[i].branches.push({ bone, weight: 1 });
        })}>＋ 骨骼分支</button>
      </div>)}
    </Section>
    <Section title="动作槽" add={() => edit(g => {
      g.slots.push({ name: unique(g.slots, "Slot"), additive: false, mask: null });
    })}>
      <p>{source.pose_graph ? "姿态图的连线决定叠加顺序。新增的槽需要在姿态图中接入。"
        : "从第 1 层向上叠加，排在后面的槽最后生效。"}</p>
      {slots.map((slot, i) => <div className="ag-item" key={i}>
        <div className="ag-row">
          <b>{i + 1}</b>
          <NameField source={source} edit={edit} list="slots" index={i} />
          <Order index={i} length={slots.length} move={to => edit(g => {
            g.slots.splice(to, 0, g.slots.splice(i, 1)[0]);
          })} />
          <Remove label="槽" onClick={() => edit(g => {
            const graph = g.pose_graph;
            const node = graph?.nodes.find(n => n.kind === "slot" && n.slot === slot.name);
            if (graph && node && !bypassPoseNode(graph, node.id, "input")) deletePoseNode(graph, node.id);
            g.slots.splice(i, 1);
            for (const a of g.actions) {
              a.blocks = a.blocks.filter(b => b !== slot.name);
              if (a.slot === slot.name) a.slot = "";
            }
          })} />
        </div>
        <div className="ag-row">
          <Pick label="遮罩" options={masks} value={slot.mask ?? ""} empty="全身"
            change={v => edit(g => { g.slots[i].mask = v || null; })} />
          <label className="ag-check">
            <input type="checkbox" checked={slot.additive}
              onChange={e => edit(g => { g.slots[i].additive = e.target.checked; })} />加法叠加
          </label>
        </div>
      </div>)}
    </Section>
  </>;
}

type ActionProps = BoneProps & {
  index: number; currentClip: string; segment: number; playhead?: number;
  select: (i: number, clip: string, part?: number) => void; preview: (i: number, section?: string) => void;
  validate: (graph: GraphSource) => void; readOnly: boolean;
};

function MontageFile({ source, edit, index, select, validate, readOnly }: ActionProps) {
  const input = useRef<HTMLInputElement>(null);
  const [error, report] = useState("");
  const download = () => {
    try {
      validate(source);
      const data = exportMontage(source, index);
      const url = URL.createObjectURL(new Blob([JSON.stringify(data, null, 2)], { type: "application/json" }));
      const link = document.createElement("a");
      link.href = url;
      link.download = data.action.name.replace(/[\\/:*?"<>|]/g, "_") + ".montage.json";
      link.click();
      window.setTimeout(() => URL.revokeObjectURL(url), 1000);
      report("");
    } catch (e) { report(String(e)); }
  };
  async function load(file: File) {
    try {
      const text = await file.text();
      if (!input.current) return;
      let added: { index: number; clip: string } | undefined;
      edit(g => {
        const merged = importMontage(g, text, validate);
        added = { index: g.actions.length, clip: merged.actions.at(-1)!.clip };
        Object.assign(g, merged);
      });
      if (added) select(added.index, added.clip);
      report("");
    } catch (e) { report(String(e)); }
  }
  return <div className="ag-row">
    <input hidden ref={input} type="file" accept=".json" aria-label="蒙太奇文件" onChange={e => {
      const file = e.currentTarget.files?.[0];
      e.currentTarget.value = "";
      if (file) void load(file);
    }} />
    <button disabled={readOnly || !source.skeleton} onClick={() => input.current?.click()}>导入蒙太奇</button>
    <button disabled={!source.actions[index]} onClick={download}>导出蒙太奇</button>
    <p>同骨架复用。文件包含所用片段定义、槽、遮罩和挂点，保留原资产引用。</p>
    {error && <p role="alert">{error}</p>}
  </div>;
}

function Sequence({ source, edit, index, segment, playhead, select, preview }: ActionProps) {
  const action = source.actions[index];
  const parts = action.segments ?? [];
  const rows = segmentsOf(source, action);
  const total = rows.at(-1)!.start + rows.at(-1)!.seconds;
  const reserved = [{ name: action.clip }, ...action.sections];
  const choose = (part: number) => select(index, rows[part].clip, part);
  return <Section title="蒙太奇片段" add={() => {
    const name = unique([...reserved, ...parts], "Segment");
    const clip = source.clips.find(c => c.name !== rows.at(-1)!.clip)?.name ?? action.clip;
    edit(g => { (g.actions[index].segments ??= []).push({ name, clip, blend: 0.1, cancel: [] }); });
    select(index, clip, parts.length + 1);
  }}>
    <p>共 {rows.length} 段 · {total.toFixed(3)} 秒。多片段动作按顺序各播一次。选中片段后，可在下方时间轴编辑该段的取消窗。</p>
    <div className="ag-sequence">
      {rows.map((row, i) => <button key={i} style={{ flex: row.seconds || 1 }}
        title={row.name + " · " + row.clip + " · " + row.seconds.toFixed(3) + " s"}
        aria-pressed={segment === i} onClick={() => choose(i)}>{i + 1} · {row.name}</button>)}
      {total > 0 && playhead != null && <i style={{ left: Math.min(100, playhead / total * 100) + "%" }} />}
    </div>
    <div className="ag-row">
      <button onClick={() => choose(0)}>首段 · {action.clip}</button>
      {action.sections.map(s => <button key={s.name} onClick={() => preview(index, s.name)}>从 {s.name} 播放</button>)}
    </div>
    {parts.map((part, i) => <div className="ag-item" key={i} data-current={i + 1 === segment}>
      <div className="ag-row">
        <strong>{i + 2}</strong>
        <TextField label="段名" value={part.name}
          invalid={v => !v || reserved.some(s => s.name === v) || parts.some((s, j) => i !== j && s.name === v)}
          change={v => edit(g => { g.actions[index].segments![i].name = v; })} />
        <Order index={i} length={parts.length} move={to => {
          edit(g => {
            const list = g.actions[index].segments!;
            list.splice(to, 0, list.splice(i, 1)[0]);
          });
          select(index, part.clip, to + 1);
        }} />
        <Remove label="蒙太奇片段" onClick={() => {
          edit(g => { g.actions[index].segments!.splice(i, 1); });
          choose(0);
        }} />
      </div>
      <Pick label="动作片段" options={source.clips} value={part.clip} change={clip => {
        edit(g => { g.actions[index].segments![i].clip = clip; });
        select(index, clip, i + 1);
      }} />
      <div className="ag-row">
        <NumberField label="混合秒" min={0} value={part.blend}
          change={(v, k) => edit(g => { g.actions[index].segments![i].blend = v; }, k)} />
        <button onClick={() => choose(i + 1)}>取消窗 · {part.cancel.length}</button>
        <button onClick={() => preview(index, part.name)}>从本段播放</button>
      </div>
    </div>)}
  </Section>;
}

export function Actions(props: ActionProps) {
  const { source, edit, index, currentClip, select, preview } = props;
  const a = source.actions[index];
  const { slots, actions, clips } = source;
  return <><Section title="动作" disabled={!clips.length} add={() => {
    const clip = currentClip || clips[0].name;
    edit(g => {
      if (!g.slots.length) g.slots.push({ name: "Body", mask: null, additive: false });
      g.actions.push({
        name: unique(g.actions, "Action"), clip, slot: g.slots[0].name, priority: 0,
        fade_in: 0.1, fade_out: 0.1, sections: [], cancel: [], blocks: [],
      });
    });
    select(actions.length, clip);
  }}>
    {!clips.length && <p>先在「片段」中选择动作资产。</p>}
    <div className="ag-row">
      {actions.map((item, i) => <button key={i} aria-pressed={i === index}
        onClick={() => select(i, item.clip)}>{item.name}</button>)}
    </div>
    {a && <>
      <div className="ag-row">
        <NameField source={source} edit={edit} list="actions" index={index} />
        <button onClick={() => preview(index)}>预览动作</button>
        <Remove label="动作" onClick={() => {
          edit(g => { g.actions.splice(index, 1); });
          select(0, actions[index === 0 ? 1 : 0]?.clip ?? currentClip);
        }} />
      </div>
      <div className="ag-row">
        <Pick label="片段" options={clips} value={a.clip} change={clip => {
          edit(g => { g.actions[index].clip = clip; });
          select(index, clip);
        }} />
        <Pick label="槽" options={slots} value={a.slot} change={v => edit(g => {
          g.actions[index].slot = v;
          g.actions[index].blocks = a.blocks.filter(b => b !== v);
        })} />
      </div>
      <div className="ag-row">
        <NumberField label="优先级" value={a.priority} step={1}
          change={(v, k) => edit(g => { g.actions[index].priority = Math.trunc(v); }, k)} />
        <label className="ag-check" title="开启后蒙太奇循环播放直至显式停止或跳出">
          <input type="checkbox" checked={!!a.looping}
            onChange={e => edit(g => { g.actions[index].looping = e.target.checked || undefined; })} />循环蒙太奇
        </label>
      </div>
      <div className="ag-row">
        <NumberField label="淡入秒" min={0} value={a.fade_in} change={(v, k) => edit(g => { g.actions[index].fade_in = v; }, k)} />
        <NumberField label="淡出秒" min={0} value={a.fade_out} change={(v, k) => edit(g => { g.actions[index].fade_out = v; }, k)} />
      </div>
        {source.pose_graph && a.slot && !source.pose_graph.nodes.some(n => n.kind === "slot" && n.slot === a.slot) &&
          <p role="status">槽 {a.slot} 未接入姿态图。此动作会推进时间和事件，角色外观保持不变。</p>}
        {slots.length > 1 && <div className="ag-row">
        <span>阻塞槽</span>
        {slots.filter(s => s.name !== a.slot).map(s => <label key={s.name} className="ag-check">
          <input type="checkbox" checked={a.blocks.includes(s.name)} onChange={e => edit(g => {
            g.actions[index].blocks = e.target.checked ? [...a.blocks, s.name] : a.blocks.filter(b => b !== s.name);
          })} />{s.name}
        </label>)}
      </div>}
      <p>首段有 {a.sections.length} 个跳转点和 {a.cancel.length} 个取消窗。在时间轴添加或拖动编辑。</p>
      {currentClip !== a.clip && <button onClick={() => select(index, a.clip)}>定位到动作片段</button>}
    </>}
  </Section>
    {a && <Sequence {...props} />}
    <Section title="动作文件"><MontageFile {...props} /></Section>
  </>;
}

export function Sockets({
  source, edit, bones, boneNodes, onHoverBone, onSelectGizmo,
}: BoneProps & {
  boneNodes?: BoneNode[];
  onHoverBone?: (bone: string | null) => void;
  onSelectGizmo?: (target: GizmoTarget) => void;
}) {
  return <Section title="挂点" add={() => edit(g => {
    g.sockets.push({ name: unique(g.sockets, "Socket"), bone: bones[0] || "", translation: [0, 0, 0], rotation: [0, 0, 0, 1] });
  })}>
    <p>相对骨骼设置局部偏移，支持在 3D 视口直接拖动平移/旋转 Gizmo。</p>
    {source.sockets.map((s, i) => {
      const euler = quatToEulerDeg(s.rotation);
      return <div key={i} className="ag-item">
        <div className="ag-row">
          <NameField source={source} edit={edit} list="sockets" index={i} />
          {onSelectGizmo && (
            <button type="button" title="在 3D 视口激活此挂点的平移/旋转 Gizmo"
              onClick={() => onSelectGizmo({ kind: "socket", name: s.name })}>
              3D 选中
            </button>
          )}
          <Remove label="挂点" onClick={() => edit(g => {
            for (const clip of g.clips) for (const e of clip.events) if (e.socket === s.name) e.socket = null;
            g.sockets.splice(i, 1);
          })} />
        </div>
        {boneNodes?.length ? (
          <label className="ag-field">挂点骨骼
            <BoneTreePicker bones={boneNodes} value={s.bone} onHoverBone={onHoverBone}
              onChange={v => edit(g => { g.sockets[i].bone = v; })} />
          </label>
        ) : (
          <Bone value={s.bone} change={v => edit(g => { g.sockets[i].bone = v; })} />
        )}
        <Vector label="位置" value={s.translation}
          change={(axis, v, k) => edit(g => { g.sockets[i].translation[axis] = v; }, k)} />
        <Vector label="旋转 · 欧拉角 (°)" value={euler}
          change={(axis, v, k) => {
            const nextEuler: [number, number, number] = [euler[0], euler[1], euler[2]];
            nextEuler[axis] = v;
            const q = eulerDegToQuat(nextEuler);
            edit(g => { g.sockets[i].rotation = q; }, k);
          }} />
        <Vector label="旋转 · 四元数" value={s.rotation}
          change={(axis, v, k) => edit(g => { g.sockets[i].rotation[axis] = v; }, k)} />
      </div>;
    })}
  </Section>;
}
