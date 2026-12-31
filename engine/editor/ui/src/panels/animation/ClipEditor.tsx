import React, { useMemo, useState } from "react";
import { appendClip, duration, unique } from "@/core/animationGraph";
import type { AssetRecord, ModelInspection } from "@/core/types";
import { Bone, NameField, NumberField, Remove, Section, TextField, type EditorProps } from "./Fields";
import { BoneTreePicker, type BoneNode } from "./BoneTreePicker";

const shortName = (a: AssetRecord) => a.subName || a.packagePath.split("/").at(-1) || a.uid;

function Asset({ label, value, options, change }: {
  label: string; value: string; options: AssetRecord[]; change: (uid: string) => void;
}) {
  const items = useMemo(() => options.map(a => <option key={a.uid} value={a.uid}>
    {a.subName ? a.sourceFile.split("/").at(-1) + " · " + a.subName : a.packagePath}
  </option>), [options]);
  return <label className="ag-field" title={value} onDragOver={e => {
    if (e.dataTransfer.types.includes("application/x-falx-asset")) e.preventDefault();
  }} onDrop={e => {
    e.preventDefault();
    const data = e.dataTransfer.getData("application/x-falx-asset");
    if (!data) return;
    try {
      const { uid } = JSON.parse(data);
      if (options.some(a => a.uid === uid)) change(uid);
    } catch { /* Ignore drags from other apps. */ }
  }}>
    {label}
    <select aria-label={label} value={value} onChange={e => change(e.target.value)}>
      {!value && <option value="" disabled>{options.length ? "请选择…" : "暂无匹配资产"}</option>}
      {value && !options.some(a => a.uid === value) && <option value={value} disabled>缺失 · {value}</option>}
      {items}
    </select>
  </label>;
}

export const ClipEditor = React.memo(function ClipEditor({
  source, edit, index, select, model, assets, boneNodes, onHoverBone,
}: EditorProps & {
  index: number; select: (i: number) => void; model?: ModelInspection; assets: AssetRecord[];
  boneNodes?: BoneNode[]; onHoverBone?: (bone: string | null) => void;
}) {
  const [query, setQuery] = useState("");
  const [chosen, choose] = useState("");
  const meshes = useMemo(() => assets.filter(a => a.kind === "Mesh" && !!a.subName && !a.builtin), [assets]);
  const animations = useMemo(() => assets.filter(a => a.kind === "AnimationClip" && !a.builtin).sort((a, b) =>
    Number(b.sourceFile === model?.source_file) - Number(a.sourceFile === model?.source_file)
  ), [assets, model]);
  const matches = useMemo(() => animations.filter(a =>
    (a.packagePath + " " + a.sourceFile + " " + a.subName).toLowerCase().includes(query.trim().toLowerCase())
  ), [animations, query]);
  const selected = matches.find(a => a.uid === chosen) ?? matches[0];
  const meta = (uid: string) => model?.animations.find(([, id]) => id === uid);
  const clip = source.clips[index];
  const info = clip && meta(clip.asset);
  return <>
    <Section title="角色骨架">
      <Asset label="骨架网格" value={source.skeleton} options={meshes} change={uid => {
        choose("");
        edit(g => { g.skeleton = uid; });
      }} />
      {!source.skeleton && <p>选择含骨架的网格。绑定角色后，可从下方添加动作片段。</p>}
      {model && <p>{model.source_file} · {model.animations.length} 个内嵌动作</p>}
    </Section>
    <Section title="片段" disabled={!selected} add={() => {
      if (!selected) return;
      const data = meta(selected.uid);
      select(source.clips.length);
      edit(g => appendClip(g, selected.uid, data?.[0] || shortName(selected), data?.[2] ?? 1));
    }}>
      <input type="search" aria-label="搜索动作资产" placeholder="搜索动作名或源文件…" value={query} onChange={e => setQuery(e.target.value)} />
      <Asset label="动作资产" value={selected?.uid || ""} options={matches} change={choose} />
      {!source.clips.length && <p>点击「＋ 添加」建立第一个片段和入口状态。</p>}
      <div className="ag-clip-list">
        {source.clips.map((item, i) => <button key={i} aria-pressed={i === index} onClick={() => select(i)}>
          <strong>{item.name}</strong><span>{item.looping ? "↻" : "→"} {duration(item).toFixed(3)} s</span>
        </button>)}
      </div>
      {clip && <>
        <div className="ag-row">
          <NameField source={source} edit={edit} list="clips" index={index} />
          <button title="复用此资产并保留时间轴" onClick={() => {
            select(source.clips.length);
            edit(g => { g.clips.push({ ...structuredClone(clip), name: unique(g.clips, clip.name) }); });
          }}>复制</button>
          <Remove label="片段" onClick={() => {
            select(Math.max(0, index - 1));
            edit(g => { g.clips.splice(index, 1); });
          }} />
        </div>
        <Asset label="源资产" options={animations} value={clip.asset} change={uid => edit(g => {
          g.clips[index].asset = uid;
          const data = meta(uid);
          if (data) { g.clips[index].start = 0; g.clips[index].end = data[2]; }
        })} />
        <div className="ag-row">
          <NumberField label="起点秒" min={0} value={clip.start} change={(n, k) => edit(g => { g.clips[index].start = n; }, k)} />
          <NumberField label="终点秒" min={0} value={clip.end} change={(n, k) => edit(g => { g.clips[index].end = n; }, k)} />
        </div>
        <p>{info ? "源时长 " + info[2].toFixed(3) + " s" : "请按源资产时长设置范围"} · 裁剪范围为源文件绝对秒数</p>
        <div className="ag-row">
          <NumberField label="速率" step={0.1} value={clip.speed} change={(n, k) => edit(g => { g.clips[index].speed = n; }, k)} />
          <label className="ag-check"><input type="checkbox" checked={clip.looping}
            onChange={e => edit(g => { g.clips[index].looping = e.target.checked; })} />循环</label>
          <label className="ag-check" title="启用后该片段按需流式加载并在空载后驱逐">
            <input type="checkbox" checked={!!clip.streaming}
              onChange={e => edit(g => { g.clips[index].streaming = e.target.checked || undefined; })} />流式驻留
          </label>
        </div>
        <TextField label="同步组" value={clip.sync_group ?? ""} placeholder="如 Locomotion（可选）"
          change={s => edit(g => { g.clips[index].sync_group = s || null; })} />
        {boneNodes?.length ? (
          <label className="ag-field">运动骨骼
            <BoneTreePicker bones={boneNodes} value={clip.motion_bone ?? ""} allowEmpty emptyLabel="无（手动轨迹）"
              onHoverBone={onHoverBone}
              onChange={s => edit(g => { g.clips[index].motion_bone = s || null; })} />
          </label>
        ) : (
          <Bone label="运动骨骼" value={clip.motion_bone ?? ""} change={s => edit(g => { g.clips[index].motion_bone = s || null; })} />
        )}
        <p>可指定提取根运动的骨骼，或在时间轴编辑位移和偏航。</p>
      </>}
    </Section>
  </>;
});
