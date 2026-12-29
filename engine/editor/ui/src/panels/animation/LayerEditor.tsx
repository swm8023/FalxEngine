import React from "react";
import { unique } from "@/core/animationGraph";
import { Bone, NameField, NumberField, Order, Pick, Remove, Section, Vector, type BoneProps } from "./Fields";

export function Layers({ source, edit, bones }: BoneProps) {
  const { masks, slots } = source;
  return <>
    <Section title="骨骼遮罩" add={() => edit(g => {
      g.masks.push({ name: unique(g.masks, "Mask"), branches: [{ bone: bones[0] || "", weight: 1 }] });
    })}>
      <p>分支权重作用于所选骨骼及其子树。重名骨骼可输入完整路径。</p>
      {masks.map((m, i) => <div className="ag-item" key={i}>
        <div className="ag-row">
          <NameField source={source} edit={edit} list="masks" index={i} />
          <Remove label="遮罩" onClick={() => edit(g => {
            for (const slot of g.slots) if (slot.mask === m.name) slot.mask = null;
            g.masks.splice(i, 1);
          })} />
        </div>
        {m.branches.map((branch, j) => <div className="ag-row" key={j}>
          <Bone value={branch.bone} change={v => edit(g => { g.masks[i].branches[j].bone = v; })} />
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
      <p>从第 1 层向上叠加，排在后面的槽最后生效。</p>
      {slots.map((slot, i) => <div className="ag-item" key={i}>
        <div className="ag-row">
          <b>{i + 1}</b>
          <NameField source={source} edit={edit} list="slots" index={i} />
          <Order index={i} length={slots.length} move={to => edit(g => {
            g.slots.splice(to, 0, g.slots.splice(i, 1)[0]);
          })} />
          <Remove label="槽" onClick={() => edit(g => {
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

export function Actions({ source, edit, index, currentClip, select, preview }: BoneProps & {
  index: number; currentClip: string; select: (i: number, clip: string) => void; preview: (i: number) => void;
}) {
  const a = source.actions[index];
  const { slots, actions, clips } = source;
  return <Section title="动作" disabled={!clips.length} add={() => {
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
      <NumberField label="优先级" value={a.priority} step={1}
        change={(v, k) => edit(g => { g.actions[index].priority = Math.trunc(v); }, k)} />
      <div className="ag-row">
        <NumberField label="淡入秒" min={0} value={a.fade_in} change={(v, k) => edit(g => { g.actions[index].fade_in = v; }, k)} />
        <NumberField label="淡出秒" min={0} value={a.fade_out} change={(v, k) => edit(g => { g.actions[index].fade_out = v; }, k)} />
      </div>
      {slots.length > 1 && <div className="ag-row">
        <span>阻塞槽</span>
        {slots.filter(s => s.name !== a.slot).map(s => <label key={s.name} className="ag-check">
          <input type="checkbox" checked={a.blocks.includes(s.name)} onChange={e => edit(g => {
            g.actions[index].blocks = e.target.checked ? [...a.blocks, s.name] : a.blocks.filter(b => b !== s.name);
          })} />{s.name}
        </label>)}
      </div>}
      <p>{a.sections.length} 段 · {a.cancel.length} 个取消窗口。点击下方时间轴的「分段」或「取消窗」添加并拖动编辑。</p>
      {currentClip !== a.clip && <button onClick={() => select(index, a.clip)}>定位到动作片段</button>}
    </>}
  </Section>;
}

export function Sockets({ source, edit, bones }: BoneProps) {
  return <Section title="挂点" add={() => edit(g => {
    g.sockets.push({ name: unique(g.sockets, "Socket"), bone: bones[0] || "", translation: [0, 0, 0], rotation: [0, 0, 0, 1] });
  })}>
    <p>相对骨骼设置局部偏移，在诊断中查看模型空间结果。</p>
    {source.sockets.map((s, i) => <div key={i} className="ag-item">
      <div className="ag-row">
        <NameField source={source} edit={edit} list="sockets" index={i} />
        <Remove label="挂点" onClick={() => edit(g => {
          for (const clip of g.clips) for (const e of clip.events) if (e.socket === s.name) e.socket = null;
          g.sockets.splice(i, 1);
        })} />
      </div>
      <Bone value={s.bone} change={v => edit(g => { g.sockets[i].bone = v; })} />
      <Vector label="位置" value={s.translation}
        change={(axis, v, k) => edit(g => { g.sockets[i].translation[axis] = v; }, k)} />
      <Vector label="旋转 · 四元数" value={s.rotation}
        change={(axis, v, k) => edit(g => { g.sockets[i].rotation[axis] = v; }, k)} />
    </div>)}
  </Section>;
}
