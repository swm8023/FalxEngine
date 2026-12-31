import React, { useState } from "react";
import { unique, type GraphSource, type LegChain, type Snapshot, type Vec3 } from "@/core/animationGraph";
import type { Edit } from "@/core/animationDocuments";
import { courierBones, emptyLeg, type MotionBones, type MotionNode } from "@/core/poseGraph";
import { NumberField, Pick, Remove, TextField, Vector } from "./Fields";
import { BoneTreePicker, type BoneNode } from "./BoneTreePicker";

type Props = {
  node: MotionNode; source: GraphSource; edit: Edit; rig: MotionBones;
  frame?: Snapshot; readOnly: boolean;
  boneNodes?: BoneNode[]; onHoverBone?: (bone: string | null) => void;
};
type Change = (patch: Partial<MotionNode>, group?: object) => void;
type Legs = Extract<MotionNode, { legs: LegChain[] }>;

function BonePicker({ label, rig, value, boneNodes, onHoverBone, change }: {
  label: string; rig: MotionBones; value: string; boneNodes?: BoneNode[];
  onHoverBone?: (bone: string | null) => void; change: (name: string) => void;
}) {
  const [path, setPath] = useState(false);
  return <div className="apg-bone">
    {path || !rig.names.length
      ? <TextField label={label} value={value} change={change} placeholder="骨名或完整路径" />
      : boneNodes?.length
        ? <label className="ag-field">{label}
            <BoneTreePicker bones={boneNodes} value={value} compact onHoverBone={onHoverBone} onChange={change} />
          </label>
        : <label className="ag-field">{label}
            <select aria-label={label} value={value} title={value} onChange={e => change(e.target.value)}>
              {!rig.names.includes(value) && <option disabled value={value}>{value || "请选择"}</option>}
              {rig.names.map(name => <option key={name} value={name}>{name}</option>)}
            </select>
          </label>}
    {!!rig.names.length && <button aria-label={label + (path ? "选择骨骼" : "输入路径")}
      onClick={() => setPath(!path)}>{path ? "列表" : "路径"}</button>}
  </div>;
}

function LegFields({ node, rig, boneNodes, onHoverBone, change }: {
  node: Legs; rig: MotionBones; boneNodes?: BoneNode[]; onHoverBone?: (bone: string | null) => void; change: Change;
}) {
  const preset = courierBones(rig.names);
  const canFill = preset.pelvis && preset.legs.length && (node.kind === "ground" || preset.spine);
  const updateLeg = (index: number, patch: Partial<LegChain>, group?: object) => {
    change({ legs: node.legs.map((leg, i) => i === index ? { ...leg, ...patch } : leg) }, group);
  };
  return <>
    <div className="apg-heading">
      <h4>骨骼绑定</h4><span className="apg-spacer" />
      <button data-action="fill-courier" disabled={!canFill}
        title={canFill ? "采用信使骨名、模型空间极点和脚底高度" : "需要 Hips、腿链和相应的脊柱骨骼"}
        onClick={() => change(node.kind === "gait" ? preset : { pelvis: preset.pelvis, legs: preset.legs })}>
        信使填充
      </button>
    </div>
    <BonePicker label="骨盆" value={node.pelvis} rig={rig} boneNodes={boneNodes} onHoverBone={onHoverBone} change={pelvis => change({ pelvis })} />
    {node.kind === "gait" && <>
      <BonePicker label="主脊柱" value={node.spine} rig={rig} boneNodes={boneNodes} onHoverBone={onHoverBone} change={spine => change({ spine })} />
      <details className="apg-leg">
        <summary>多节脊柱分摊 ({node.spines?.length ?? 0})</summary>
        <div>
          {(node.spines ?? []).map((sp, idx) => (
            <div className="ag-row" key={idx}>
              <BonePicker label={"脊柱 " + (idx + 1)} value={sp.bone} rig={rig} boneNodes={boneNodes} onHoverBone={onHoverBone}
                change={bone => {
                  const next = (node.spines ?? []).map((item, j) => j === idx ? { ...item, bone } : item);
                  change({ spines: next });
                }} />
              <NumberField label="权重" value={sp.weight} min={0} max={1} step={0.05}
                change={(weight, group) => {
                  const next = (node.spines ?? []).map((item, j) => j === idx ? { ...item, weight } : item);
                  change({ spines: next }, group);
                }} />
              <Remove label="脊柱节" onClick={() => change({ spines: (node.spines ?? []).filter((_, j) => j !== idx) })} />
            </div>
          ))}
          <button type="button" onClick={() => change({ spines: [...(node.spines ?? []), { bone: node.spine || "", weight: 0.5 }] })}>
            ＋ 添加脊柱节
          </button>
        </div>
      </details>
    </>}
    {node.legs.map((leg, i) => {
      const derived = rig.fromFoot(leg.ankle);
      return <details className="apg-leg" data-leg={i} key={i}>
        <summary>腿链 {i + 1}　{leg.ankle || "待选取"}</summary>
        <div>
          <BonePicker label="大腿" value={leg.thigh} rig={rig} boneNodes={boneNodes} onHoverBone={onHoverBone} change={thigh => updateLeg(i, { thigh })} />
          <BonePicker label="小腿" value={leg.shin} rig={rig} boneNodes={boneNodes} onHoverBone={onHoverBone} change={shin => updateLeg(i, { shin })} />
          <BonePicker label="脚踝" value={leg.ankle} rig={rig} boneNodes={boneNodes} onHoverBone={onHoverBone} change={ankle => updateLeg(i, { ankle })} />
          <div className="apg-actions">
            <button disabled={!derived} title="使用预览骨架中脚踝的两级父骨骼" data-action="from-ankle"
              onClick={() => derived && updateLeg(i, derived)}>从脚踝取链</button>
            <button disabled={node.legs.length <= 1} onClick={() => change({ legs: node.legs.filter((_, j) => i !== j) })}>
              删除腿链
            </button>
          </div>
          <Vector label="极点（模型空间）" value={leg.pole} change={(axis, value, group) => {
            const pole: Vec3 = [...leg.pole];
            pole[axis] = value;
            updateLeg(i, { pole }, group);
          }} />
          <NumberField label="脚底高度" value={leg.sole_height} min={0} step={0.005}
            change={(sole_height, group) => updateLeg(i, { sole_height }, group)} />
        </div>
      </details>;
    })}
    {node.legs.length < 8 && <button data-action="add-leg" onClick={() => {
      const next = preset.legs.find(leg => !node.legs.some(l => l.ankle === leg.ankle));
      change({ legs: [...node.legs, next ?? emptyLeg()] });
    }}>＋ 添加腿链 ({node.legs.length}/8)</button>}
  </>;
}

function GaitFields({ node, source, edit, change }: {
  node: Extract<MotionNode, { kind: "gait" }>; source: GraphSource; edit: Edit; change: Change;
}) {
  const floats = source.parameters.filter(p => "float" in p.default);
  return <>
    {(["stride", "yaw"] as const).map(key => {
      const stride = key === "stride";
      const binding = stride ? "stride_parameter" : "yaw_parameter";
      const label = stride ? "步幅" : "朝向";
      return <div className="apg-channel" key={key} data-channel={key}>
        <div className="apg-bone">
          <Pick label={label + "参数"} options={floats} value={node[binding] ?? ""} empty="常量"
            change={v => change({ [binding]: v || null })} />
          <button aria-label={"添加" + label + "参数"} title="新建浮点参数并绑定" onClick={() => edit(g => {
            const current = g.pose_graph?.nodes.find(n => n.id === node.id);
            if (current?.kind !== "gait") return;
            const name = unique(g.parameters, key);
            g.parameters.push({ name, default: { float: current[key] } });
            current[binding] = name;
          })}>＋</button>
        </div>
        {!node[binding] && <NumberField label={stride ? "步幅倍率" : "朝向（弧度）"}
          min={stride ? 0.25 : -Math.PI} max={stride ? 2 : Math.PI} value={node[key]}
          change={(v, group) => change({ [key]: v }, group)} />}
      </div>;
    })}
    <p>步幅 0.25 至 2 倍，朝向 −π 至 π 弧度。绑定后在「预览输入」调整。</p>
  </>;
}

function Feedback({ node, frame }: Pick<Props, "node" | "frame">) {
  const quality = frame?.quality;
  const active = frame?.pose_graph?.nodes.find(n => n.id === node.id)?.active;
  if (!quality || active === false) return <p>{active === false ? "当前分支未激活" : "预览可用后显示运动测量"}</p>;
  const metrics = node.kind === "inertial" ? [
    ["残留强度", (quality.inertia * 100).toFixed(1) + "%"],
    ["关节角变化", quality.joint_delta_deg.toFixed(2) + "°"],
  ] : node.kind === "gait" ? [
    ["实际步幅", quality.stride.toFixed(3) + "×"],
    ["实际朝向", quality.yaw.toFixed(3) + " rad"],
  ] : [
    ["锁定脚数", quality.locked + " / " + node.legs.length],
    ["支撑脚滑移", quality.slip.toFixed(4)],
    ["骨盆修正", quality.pelvis.toFixed(4)],
  ];
  return <dl className="apg-facts" aria-label="运动预览" data-quality={node.kind}>
    {metrics.map(([label, value]) => <React.Fragment key={label}><dt>{label}</dt><dd>{value}</dd></React.Fragment>)}
  </dl>;
}

export function LocomotionFields({ node, rig, source, frame, readOnly, edit, boneNodes, onHoverBone }: Props) {
  const change: Change = (patch, group) => {
    if (readOnly) return;
    edit(g => {
      const current = g.pose_graph?.nodes.find(n => n.id === node.id);
      if (current?.kind === node.kind) Object.assign(current, patch);
    }, group);
  };
  return <>
    <Feedback node={node} frame={frame} />
    <fieldset className="apg-motion" disabled={readOnly} data-motion={node.kind}>
      {node.kind === "inertial" && <>
        <NumberField label="惯性时长（秒）" min={0.01} max={1} value={node.duration}
          change={(duration, group) => change({ duration }, group)} />
        <p>切换状态或动作时，在 0.01 至 1 秒内衰减上一个姿态的偏差。</p>
      </>}
      {node.kind === "gait" && <GaitFields node={node} source={source} edit={edit} change={change} />}
      {node.kind === "ground" && <>
        <NumberField label="接触高度" min={0} step={0.005} value={node.plant}
          change={(plant, group) => change({ plant }, group)} />
        <NumberField label="释放高度" min={0} step={0.005} value={node.release}
          change={(release, group) => change({ release }, group)} />
        <NumberField label="最大距离" min={0} value={node.max_distance}
          change={(max_distance, group) => change({ max_distance }, group)} />
        <NumberField label="骨盆修正上限" min={0} max={node.max_distance} value={node.max_pelvis}
          change={(max_pelvis, group) => change({ max_pelvis }, group)} />
        <p>脚底低于接触高度时锁定，抬至释放高度时解锁。长度采用模型单位。</p>
      </>}
      {node.kind !== "inertial" && <LegFields node={node} rig={rig} boneNodes={boneNodes} onHoverBone={onHoverBone} change={change} />}
    </fieldset>
  </>;
}
