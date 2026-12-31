import React, { useRef, useState } from "react";
import { Icon } from "@/components/Icon";
import { clamp, unique, type BlendPoint, type Vec3 } from "@/core/animationGraph";
import type { AssetRecord } from "@/core/types";
import {
  createDefaultBoneModify,
  createDefaultFabrikChain,
  createDefaultJointLimit,
  createDefaultSpringChain,
  createDefaultSpringCollider,
  createDefaultTwistRule,
  eulerDegToQuat,
  normalizeQuat,
  quatToEulerDeg,
  springColliderShape,
  type BoneModifyDef,
  type BoneModifyMode,
  type BoneSpace,
  type FabrikChainDef,
  type JointLimitDef,
  type JointLimitKind,
  type ParamMap,
  type Quat,
  type SpringChainDef,
  type SpringColliderDef,
  type SpringColliderShape,
  type TwistRuleDef,
  type TwistTargetDef,
  type V2GraphSource,
  type V2PoseNode,
  type V2PoseNodeKind,
} from "@/core/animationGraphV2";
import { TransitionCurveSelect } from "./ConditionExprEditor";
import { NumberField, Order, Pick, TextField, Vector } from "./Fields";

export type BonePickerRenderer = (
  value: string,
  onChange: (bone: string) => void,
  allowEmpty?: boolean,
) => React.ReactNode;

export type V2PoseNodeEditorProps = {
  node: V2PoseNode;
  source: V2GraphSource;
  readOnly?: boolean;
  assets?: readonly AssetRecord[];
  bones?: readonly string[];
  onChange: (next: V2PoseNode, group?: object) => void;
  renderBonePicker: BonePickerRenderer;
  onSelectCollider?: (nodeId: string, colliderIndex: number) => void;
  selectedColliderIndex?: number | null;
  onOpenMachine?: (machineName: string) => void;
  onRenameCachedPose?: (oldName: string, nextName: string) => void;
};

export const V2_EDITOR_NODE_KINDS: readonly V2PoseNodeKind[] = [
  "machine",
  "sub_graph",
  "cached_pose",
  "use_cached_pose",
  "blend_list",
  "aim_offset",
  "fabrik",
  "twist",
  "modify_bone",
  "spring_bone",
] as const;

export function isV2EditorNodeKind(kind: V2PoseNodeKind): boolean {
  return V2_EDITOR_NODE_KINDS.includes(kind);
}

const vec3LengthSq = (v: Vec3) => v[0] * v[0] + v[1] * v[1] + v[2] * v[2];
const quatLengthSq = (q: Quat) => q[0] * q[0] + q[1] * q[1] + q[2] * q[2] + q[3] * q[3];
const radToDegText = (rad: number) => `${((rad * 180) / Math.PI).toFixed(1)}°`;

function BoneField({
  label,
  value,
  onChange,
  renderBonePicker,
  allowEmpty = false,
}: {
  label: string;
  value: string;
  onChange: (bone: string) => void;
  renderBonePicker: BonePickerRenderer;
  allowEmpty?: boolean;
}) {
  return (
    <div
      style={{
        display: "grid",
        gridTemplateColumns: "auto minmax(0, 1fr)",
        gap: "var(--space-2)",
        alignItems: "center",
        minWidth: 0,
      }}
    >
      <span style={{ fontSize: "var(--text-xs)", color: "var(--text-secondary)", whiteSpace: "nowrap" }}>
        {label}
      </span>
      <div style={{ minWidth: 0 }}>{renderBonePicker(value, onChange, allowEmpty)}</div>
    </div>
  );
}

function SliderNumberRow({
  label,
  value,
  min = 0,
  max = 1,
  step = 0.01,
  disabled,
  onChange,
}: {
  label: string;
  value: number;
  min?: number;
  max?: number;
  step?: number;
  disabled?: boolean;
  onChange: (next: number, group: object) => void;
}) {
  const drag = useRef({});
  return (
    <div className="apg-range">
      <input
        type="range"
        aria-label={label}
        min={min}
        max={max}
        step={step}
        disabled={disabled}
        value={clamp(value, min, max)}
        onPointerDown={() => {
          drag.current = {};
        }}
        onKeyDown={(e) => {
          if (!e.repeat) drag.current = {};
        }}
        onChange={(e) => onChange(e.target.valueAsNumber, drag.current)}
      />
      <NumberField label={label} min={min} max={max} step={step} value={value} change={onChange} />
    </div>
  );
}

function EditGroup({
  readOnly,
  children,
}: {
  readOnly: boolean;
  children: React.ReactNode;
}) {
  return (
    <fieldset
      disabled={readOnly}
      style={{
        display: "flex",
        flexDirection: "column",
        gap: "var(--space-3)",
        margin: 0,
        padding: 0,
        border: 0,
        minWidth: 0,
      }}
    >
      {children}
    </fieldset>
  );
}

// ---------------------------------------------------------------------------
// 1. Machine (multi-machine selector)
// ---------------------------------------------------------------------------

function MachineNodeEditor({
  node,
  source,
  readOnly,
  onChange,
  onOpenMachine,
}: {
  node: Extract<V2PoseNode, { kind: "machine" }>;
  source: V2GraphSource;
  readOnly: boolean;
  onChange: (next: V2PoseNode) => void;
  onOpenMachine?: (machineName: string) => void;
}) {
  const machines = source.machines ?? [];
  const selected = node.machine ?? "";
  const matched = selected ? machines.find((m) => m.name === selected) : undefined;
  const missing = !!selected && !matched;

  const entryState = selected ? matched?.initial ?? "" : source.initial;
  const stateCount = selected ? matched?.states.length ?? 0 : source.states.length;
  const transitionCount = selected ? matched?.transitions.length ?? 0 : source.transitions.length;

  return (
    <>
      <EditGroup readOnly={readOnly}>
        <label className="ag-field">
          目标状态机
          <select
            aria-label="目标状态机"
            aria-invalid={missing}
            value={selected}
            disabled={readOnly}
            onChange={(e) => {
              const name = e.target.value;
              const next: Extract<V2PoseNode, { kind: "machine" }> = name
                ? { id: node.id, position: node.position, kind: "machine", machine: name }
                : { id: node.id, position: node.position, kind: "machine" };
              onChange(next);
            }}
          >
            <option value="">主状态机（默认 · {source.states.length} 状态）</option>
            {missing && (
              <option value={selected} disabled>
                缺失 · {selected}
              </option>
            )}
            {machines.map((m) => (
              <option key={m.name} value={m.name}>
                {m.name}（{m.states.length} 状态）
              </option>
            ))}
          </select>
        </label>
      </EditGroup>
      {missing && <p role="alert">状态机「{selected}」不存在，请重新选择或在状态机列表中创建。</p>}
      <dl className="apg-facts">
        <dt>入口状态</dt>
        <dd>{entryState || "—"}</dd>
        <dt>状态数</dt>
        <dd>{stateCount}</dd>
        <dt>转移数</dt>
        <dd>{transitionCount}</dd>
      </dl>
      {onOpenMachine && (
        <div className="apg-actions">
          <button type="button" onClick={() => onOpenMachine(selected)}>
            <Icon name="externalLink" size="sm" />
            打开{selected ? `「${selected}」` : "主状态机"}
          </button>
        </div>
      )}
    </>
  );
}

// ---------------------------------------------------------------------------
// 2. SubGraph (AnimationGraph asset picker + parameter mapping table)
// ---------------------------------------------------------------------------

function SubGraphNodeEditor({
  node,
  source,
  assets,
  readOnly,
  onChange,
}: {
  node: Extract<V2PoseNode, { kind: "sub_graph" }>;
  source: V2GraphSource;
  assets: readonly AssetRecord[];
  readOnly: boolean;
  onChange: (next: V2PoseNode) => void;
}) {
  const [manualUid, setManualUid] = useState(false);
  const candidates = assets.filter(
    (a) => a.kind === "AnimationGraph" && !a.builtin && a.uid !== source.uid,
  );
  const selfRef = !!node.graph && node.graph === source.uid;
  const missingAsset = !!node.graph && candidates.length > 0 && !candidates.some((a) => a.uid === node.graph);

  const updateParams = (parameters: ParamMap[]) => onChange({ ...node, parameters });

  const addMapping = () => {
    const usedTargets = new Set(node.parameters.map((m) => m.target));
    const fallbackParam =
      source.parameters.find((p) => !usedTargets.has(p.name))?.name ??
      source.parameters[0]?.name ??
      "";
    let target = fallbackParam || "param";
    let suffix = 2;
    while (usedTargets.has(target)) target = `${fallbackParam || "param"}_${suffix++}`;
    updateParams([...node.parameters, { target, source: fallbackParam }]);
  };

  return (
    <>
      <div
        className="ag-row"
        onDragOver={(e) => {
          if (!readOnly && e.dataTransfer.types.includes("application/x-falx-asset")) {
            e.preventDefault();
          }
        }}
        onDrop={(e) => {
          if (readOnly) return;
          e.preventDefault();
          const raw = e.dataTransfer.getData("application/x-falx-asset");
          if (!raw) return;
          try {
            const parsed = JSON.parse(raw) as { uid?: string };
            if (parsed.uid && candidates.some((a) => a.uid === parsed.uid)) {
              onChange({ ...node, graph: parsed.uid });
            }
          } catch {
            // Ignore non-Falx drop payloads.
          }
        }}
      >
        {manualUid || candidates.length === 0 ? (
          <TextField
            label="子图 UID"
            value={node.graph}
            placeholder="拖入动画图资产或输入 UID"
            invalid={(v) => !v || v === source.uid}
            change={(graph) => onChange({ ...node, graph })}
          />
        ) : (
          <label className="ag-field" title={node.graph}>
            子图资产
            <select
              aria-label="子图资产"
              aria-invalid={!node.graph || selfRef || missingAsset}
              value={node.graph}
              disabled={readOnly}
              onChange={(e) => onChange({ ...node, graph: e.target.value })}
            >
              {!node.graph && (
                <option value="" disabled>
                  选择 AnimationGraph…
                </option>
              )}
              {missingAsset && (
                <option value={node.graph} disabled>
                  缺失 · {node.graph}
                </option>
              )}
              {candidates.map((a) => (
                <option key={a.uid} value={a.uid}>
                  {a.packagePath}
                </option>
              ))}
            </select>
          </label>
        )}
        {candidates.length > 0 && (
          <button
            type="button"
            disabled={readOnly}
            onClick={() => setManualUid((v) => !v)}
          >
            {manualUid ? "列表" : "UID"}
          </button>
        )}
      </div>

      {selfRef && <p role="alert">子图不能引用当前动画图自身，避免循环嵌套。</p>}
      {!node.graph && <p role="alert">请选择目标子动画图资产。</p>}

      <p>
        {node.input
          ? `已接入上游姿态（${node.input}），子图内 Rest 节点将接收此姿态。`
          : "未接入上游姿态（可选）；接入后可覆盖子图中的 Rest 节点。"}
      </p>

      <div className="apg-heading">
        <h4>参数映射（子图 ← 父图）· {node.parameters.length}</h4>
        <span className="apg-spacer" />
        <button
          type="button"
          disabled={readOnly || source.parameters.length === 0}
          title={source.parameters.length === 0 ? "父图暂无可映射参数" : "添加参数映射"}
          onClick={addMapping}
        >
          <Icon name="plus" size="sm" />映射
        </button>
      </div>

      {node.parameters.length === 0 ? (
        <p>暂无参数映射。子图将使用其默认参数值。</p>
      ) : (
        node.parameters.map((entry, i) => {
          const dupTarget = node.parameters.some((m, j) => j !== i && m.target === entry.target);
          return (
            <div className="ag-item" key={i}>
              <div className="ag-row">
                <TextField
                  label="子图参数"
                  value={entry.target}
                  placeholder="target"
                  invalid={(v) =>
                    !v || node.parameters.some((m, j) => j !== i && m.target === v)
                  }
                  change={(target) =>
                    updateParams(node.parameters.map((m, j) => (j === i ? { ...m, target } : m)))
                  }
                />
                <span style={{ color: "var(--text-muted)", fontFamily: "var(--font-mono)" }}>←</span>
                <Pick
                  label="父图参数"
                  value={entry.source}
                  options={source.parameters}
                  change={(src) =>
                    updateParams(
                      node.parameters.map((m, j) => (j === i ? { ...m, source: src } : m)),
                    )
                  }
                />
                <button
                  type="button"
                  className="ag-remove"
                  disabled={readOnly}
                  title="删除参数映射"
                  aria-label="删除参数映射"
                  onClick={() => updateParams(node.parameters.filter((_, j) => j !== i))}
                >
                  ×
                </button>
              </div>
              {dupTarget && <small role="alert">子图目标参数名重复。</small>}
            </div>
          );
        })
      )}
    </>
  );
}

// ---------------------------------------------------------------------------
// 3. CachedPose & UseCachedPose
// ---------------------------------------------------------------------------

function CachedPoseNodeEditor({
  node,
  source,
  readOnly,
  onChange,
  onRenameCachedPose,
}: {
  node: Extract<V2PoseNode, { kind: "cached_pose" }>;
  source: V2GraphSource;
  readOnly: boolean;
  onChange: (next: V2PoseNode) => void;
  onRenameCachedPose?: (oldName: string, nextName: string) => void;
}) {
  const allNodes = source.pose_graph?.nodes ?? [];
  const otherCacheNames = new Set(
    allNodes.flatMap((n) => (n.kind === "cached_pose" && n.id !== node.id ? [n.name] : [])),
  );
  const consumers = allNodes.filter(
    (n) => n.kind === "use_cached_pose" && n.name === node.name,
  );

  return (
    <>
      <TextField
        label="缓存标签"
        value={node.name}
        placeholder="例如 LocomotionBase"
        invalid={(v) => !v || otherCacheNames.has(v)}
        change={(nextName) => {
          const oldName = node.name;
          onChange({ ...node, name: nextName });
          if (oldName && oldName !== nextName) onRenameCachedPose?.(oldName, nextName);
        }}
      />
      <dl className="apg-facts">
        <dt>复用引用</dt>
        <dd>{consumers.length} 处</dd>
      </dl>
      <p>
        缓存上游姿态供多个「使用缓存姿态 (UseCachedPose)」节点零重复求值复用。同一张姿态图内缓存标签必须唯一。
      </p>
    </>
  );
}

function UseCachedPoseNodeEditor({
  node,
  source,
  onChange,
}: {
  node: Extract<V2PoseNode, { kind: "use_cached_pose" }>;
  source: V2GraphSource;
  onChange: (next: V2PoseNode) => void;
}) {
  const caches = (source.pose_graph?.nodes ?? []).filter(
    (n): n is Extract<V2PoseNode, { kind: "cached_pose" }> => n.kind === "cached_pose",
  );
  return (
    <>
      <Pick
        label="读取缓存"
        value={node.name}
        options={caches.map((c) => ({ name: c.name }))}
        change={(name) => onChange({ ...node, name })}
      />
      {caches.length === 0 ? (
        <p role="alert">图中尚未创建「缓存姿态 (CachedPose)」节点。</p>
      ) : (
        <p>直接读取同名缓存姿态的输出结果与曲线表，不重复计算上游分支。</p>
      )}
    </>
  );
}

// ---------------------------------------------------------------------------
// 4. BlendList (int/bool index param, ordered inputs, blend_time, TransitionCurve)
// ---------------------------------------------------------------------------

function BlendListNodeEditor({
  node,
  source,
  readOnly,
  onChange,
}: {
  node: Extract<V2PoseNode, { kind: "blend_list" }>;
  source: V2GraphSource;
  readOnly: boolean;
  onChange: (next: V2PoseNode, group?: object) => void;
}) {
  const indexParams = source.parameters.filter(
    (p) => "int" in p.default || "bool" in p.default,
  );
  const selectedParam = indexParams.find((p) => p.name === node.index);
  const isBoolIndex = !!selectedParam && "bool" in selectedParam.default;
  const candidateNodes = (source.pose_graph?.nodes ?? []).filter(
    (n) => n.id !== node.id && n.kind !== "output",
  );

  const updateInputs = (inputs: string[]) => onChange({ ...node, inputs });

  return (
    <>
      <Pick
        label="索引参数"
        value={node.index}
        options={indexParams}
        change={(index) => onChange({ ...node, index })}
      />
      {indexParams.length === 0 && (
        <p role="alert">请先在「参数」中添加整数 (Int) 或布尔 (Bool) 参数。</p>
      )}

      <div className="ag-row">
        <NumberField
          label="切换混合秒"
          min={0}
          step={0.01}
          value={node.blend_time ?? 0}
          change={(blend_time, group) => onChange({ ...node, blend_time }, group)}
        />
      </div>

      <TransitionCurveSelect
        label="切换曲线"
        value={node.curve}
        disabled={readOnly}
        onChange={(curve) => onChange({ ...node, curve })}
      />

      <div className="apg-heading">
        <h4>分支输入 · {node.inputs.length}</h4>
        <span className="apg-spacer" />
        <button
          type="button"
          disabled={readOnly}
          onClick={() => updateInputs([...node.inputs, ""])}
        >
          <Icon name="plus" size="sm" />分支
        </button>
      </div>

      {node.inputs.map((from, i) => {
        const badge = isBoolIndex && i < 2 ? (i === 0 ? "0 / false" : "1 / true") : `#${i}`;
        const missing = !!from && !candidateNodes.some((n) => n.id === from);
        return (
          <div className="ag-row" key={i} style={{ gap: "var(--space-2)" }}>
            <span
              style={{
                minWidth: "46px",
                fontFamily: "var(--font-mono)",
                fontSize: "var(--text-xs)",
                color: "var(--text-secondary)",
              }}
            >
              {badge}
            </span>
            <select
              aria-label={`分支 ${i} 输入`}
              aria-invalid={missing || !from}
              value={from}
              disabled={readOnly}
              onChange={(e) =>
                updateInputs(node.inputs.map((v, j) => (j === i ? e.target.value : v)))
              }
              style={{ flex: 1 }}
            >
              <option value="">未接线</option>
              {missing && (
                <option value={from} disabled>
                  无效 · {from}
                </option>
              )}
              {candidateNodes.map((n) => (
                <option key={n.id} value={n.id}>
                  {n.id} ({n.kind})
                </option>
              ))}
            </select>
            <Order
              index={i}
              length={node.inputs.length}
              move={(to) => {
                const next = [...node.inputs];
                const [moved] = next.splice(i, 1);
                next.splice(to, 0, moved);
                updateInputs(next);
              }}
            />
            <button
              type="button"
              className="ag-remove"
              disabled={readOnly || node.inputs.length <= 1}
              title={node.inputs.length <= 1 ? "至少保留一个分支" : "删除分支"}
              aria-label={`删除分支 ${i}`}
              onClick={() => updateInputs(node.inputs.filter((_, j) => j !== i))}
            >
              ×
            </button>
          </div>
        );
      })}
      <p>运行时按参数值选择对应索引（超界钳制至首尾），未激活分支自动剪枝。</p>
    </>
  );
}

// ---------------------------------------------------------------------------
// 5. AimOffset (2D/1D samples + X/Y float params + alpha/alpha_parameter + mask)
// ---------------------------------------------------------------------------

function samplesAreCollinear(samples: readonly BlendPoint[]): boolean {
  if (samples.length < 3) return true;
  const a = samples[0];
  for (let i = 1; i < samples.length; i++) {
    const b = samples[i];
    for (let j = i + 1; j < samples.length; j++) {
      const c = samples[j];
      const area = (b.x - a.x) * (c.y - a.y) - (b.y - a.y) * (c.x - a.x);
      if (Math.abs(area) > 1e-6) return false;
    }
  }
  return true;
}

function AimOffsetNodeEditor({
  node,
  source,
  readOnly,
  onChange,
}: {
  node: Extract<V2PoseNode, { kind: "aim_offset" }>;
  source: V2GraphSource;
  readOnly: boolean;
  onChange: (next: V2PoseNode, group?: object) => void;
}) {
  const floats = source.parameters.filter((p) => "float" in p.default);
  const sameAxis = !!node.x && node.x === node.y;
  const collinear = samplesAreCollinear(node.samples);

  const xs = node.samples.map((s) => s.x);
  const ys = node.samples.map((s) => s.y);
  const minX = xs.length ? Math.min(...xs) : -1;
  const maxX = xs.length ? Math.max(...xs) : 1;
  const minY = ys.length ? Math.min(...ys) : -1;
  const maxY = ys.length ? Math.max(...ys) : 1;
  const spanX = maxX - minX || 1;
  const spanY = maxY - minY || 1;

  const setSample = (index: number, patch: Partial<BlendPoint>, group?: object) => {
    const samples = node.samples.map((s, i) => (i === index ? { ...s, ...patch } : s));
    onChange({ ...node, samples }, group);
  };

  const addSample = () => {
    const clip = source.clips[0]?.name ?? "";
    const count = node.samples.length;
    const nextPoint: BlendPoint =
      count === 0
        ? { x: -1, y: 0, clip }
        : count === 1
          ? { x: 1, y: 0, clip }
          : count === 2
            ? { x: 0, y: 1, clip }
            : { x: +(maxX + 0.5).toFixed(2), y: 0, clip };
    onChange({ ...node, samples: [...node.samples, nextPoint] });
  };

  const fillGrid = (mode: "3pt" | "9pt") => {
    const clip = source.clips[0]?.name ?? "";
    const samples: BlendPoint[] =
      mode === "3pt"
        ? [
            { x: -1, y: 0, clip },
            { x: 1, y: 0, clip },
            { x: 0, y: 1, clip },
          ]
        : [-1, 0, 1].flatMap((y) => [-1, 0, 1].map((x) => ({ x, y, clip })));
    onChange({ ...node, samples });
  };

  return (
    <>
      <div className="ag-row">
        <Pick
          label="X 轴 (Yaw)"
          value={node.x}
          options={floats}
          change={(x) => onChange({ ...node, x })}
        />
        <Pick
          label="Y 轴 (Pitch)"
          value={node.y}
          options={floats}
          change={(y) => onChange({ ...node, y })}
        />
      </div>
      {sameAxis && <p role="alert">X 轴与 Y 轴必须绑定两个不同的浮点参数。</p>}

      <Pick
        label="权重来源"
        value={node.alpha_parameter ?? ""}
        empty="常量"
        options={floats}
        change={(v) => onChange({ ...node, alpha_parameter: v || null })}
      />
      {!node.alpha_parameter && (
        <SliderNumberRow
          label="叠加权重"
          value={node.alpha ?? 1}
          disabled={readOnly}
          onChange={(alpha, group) => onChange({ ...node, alpha }, group)}
        />
      )}

      <Pick
        label="骨骼遮罩"
        value={node.mask ?? ""}
        empty="全身"
        options={source.masks}
        change={(v) => onChange({ ...node, mask: v || null })}
      />

      {node.samples.length > 0 && (
        <div
          aria-label="瞄准偏移采样分布预览"
          style={{
            position: "relative",
            height: "88px",
            borderRadius: "var(--radius-sm)",
            background: "var(--surface-0)",
            border: "1px solid var(--border-default)",
            overflow: "hidden",
          }}
        >
          {node.samples.map((s, i) => (
            <span
              key={i}
              title={`#${i + 1} ${s.clip} (${s.x}, ${s.y})`}
              style={{
                position: "absolute",
                left: `${10 + clamp((s.x - minX) / spanX, 0, 1) * 80}%`,
                bottom: `${14 + clamp((s.y - minY) / spanY, 0, 1) * 72}%`,
                transform: "translate(-50%, 50%)",
                width: "18px",
                height: "18px",
                borderRadius: "var(--radius-pill)",
                display: "grid",
                placeItems: "center",
                fontSize: "var(--text-2xs)",
                fontFamily: "var(--font-mono)",
                background: "var(--accent-soft)",
                border: "1px solid var(--accent-border)",
                color: "var(--text-primary)",
              }}
            >
              {i + 1}
            </span>
          ))}
        </div>
      )}

      <div className="apg-heading">
        <h4>瞄准采样点 · {node.samples.length}</h4>
        <span className="apg-spacer" />
        <button type="button" disabled={readOnly} onClick={() => fillGrid("3pt")}>
          3 点模板
        </button>
        <button type="button" disabled={readOnly} onClick={() => fillGrid("9pt")}>
          3×3 网格
        </button>
        <button type="button" disabled={readOnly} onClick={addSample}>
          <Icon name="plus" size="sm" />采样
        </button>
      </div>

      {collinear && (
        <p role="alert">
          AimOffset 需要至少 3 个不共线的采样点（以构建二维三角网，1D 水平扫描可放置一个 Y≠0 辅助点）。
        </p>
      )}

      {node.samples.map((sample, i) => (
        <div className="ag-item" key={i}>
          <div className="ag-row">
            <strong>#{i + 1}</strong>
            <Pick
              label="片段"
              value={sample.clip}
              options={source.clips}
              change={(clip) => setSample(i, { clip })}
            />
            <button
              type="button"
              className="ag-remove"
              disabled={readOnly}
              title="删除采样点"
              aria-label={`删除采样点 ${i + 1}`}
              onClick={() =>
                onChange({ ...node, samples: node.samples.filter((_, j) => j !== i) })
              }
            >
              ×
            </button>
          </div>
          <div className="ag-row">
            <NumberField
              label="X"
              value={sample.x}
              change={(x, group) => setSample(i, { x }, group)}
            />
            <NumberField
              label="Y"
              value={sample.y}
              change={(y, group) => setSample(i, { y }, group)}
            />
          </div>
        </div>
      ))}
    </>
  );
}

// ---------------------------------------------------------------------------
// 6. FABRIK (chains: name, root..tip bones[], target, weight, max_iterations, tolerance, limits[])
// ---------------------------------------------------------------------------

function FabrikNodeEditor({
  node,
  bones,
  readOnly,
  onChange,
  renderBonePicker,
}: {
  node: Extract<V2PoseNode, { kind: "fabrik" }>;
  bones: readonly string[];
  readOnly: boolean;
  onChange: (next: V2PoseNode, group?: object) => void;
  renderBonePicker: BonePickerRenderer;
}) {
  const updateChains = (chains: FabrikChainDef[], group?: object) =>
    onChange({ ...node, chains }, group);

  const patchChain = (index: number, patch: Partial<FabrikChainDef>, group?: object) =>
    updateChains(
      node.chains.map((c, i) => (i === index ? { ...c, ...patch } : c)),
      group,
    );

  const addChain = () => {
    const name = unique(node.chains, "Chain");
    updateChains([...node.chains, createDefaultFabrikChain(name, bones)]);
  };

  return (
    <>
      <div className="apg-heading">
        <h4>FABRIK 骨链 · {node.chains.length}</h4>
        <span className="apg-spacer" />
        <button type="button" disabled={readOnly} onClick={addChain}>
          <Icon name="plus" size="sm" />骨链
        </button>
      </div>

      {node.chains.length === 0 && <p role="alert">FABRIK 节点至少需要一条骨链。</p>}

      {node.chains.map((chain, ci) => {
        const limitedBones = new Set(chain.limits.map((l) => l.bone));
        const availableLimitBones = chain.bones.filter((b) => b && !limitedBones.has(b));

        const updateLimit = (li: number, nextLimit: JointLimitDef, group?: object) =>
          patchChain(
            ci,
            { limits: chain.limits.map((l, j) => (j === li ? nextLimit : l)) },
            group,
          );

        return (
          <details className="apg-leg" key={ci} open={ci === 0}>
            <summary>
              {chain.name || `链 ${ci + 1}`} · {chain.bones.length} 骨
            </summary>
            <div>
              <TextField
                label="链名"
                value={chain.name}
                invalid={(v) => !v || node.chains.some((c, j) => j !== ci && c.name === v)}
                change={(name) => patchChain(ci, { name })}
              />

              <SliderNumberRow
                label="权重"
                value={chain.weight}
                disabled={readOnly}
                onChange={(weight, group) => patchChain(ci, { weight }, group)}
              />

              <div className="ag-row">
                <NumberField
                  label="最大迭代"
                  min={1}
                  max={128}
                  step={1}
                  value={chain.max_iterations}
                  change={(v, group) =>
                    patchChain(ci, { max_iterations: Math.max(1, Math.trunc(v)) }, group)
                  }
                />
                <NumberField
                  label="容差"
                  min={0.00001}
                  step={0.0005}
                  value={chain.tolerance}
                  change={(tolerance, group) => patchChain(ci, { tolerance }, group)}
                />
              </div>

              <Vector
                label="目标位置（模型空间）"
                value={chain.target}
                change={(axis, val, group) => {
                  const target: Vec3 = [...chain.target];
                  target[axis] = val;
                  patchChain(ci, { target }, group);
                }}
              />

              <div className="apg-heading">
                <h4>骨骼顺序（根 → 末端）· {chain.bones.length}</h4>
                <span className="apg-spacer" />
                <button
                  type="button"
                  disabled={readOnly}
                  onClick={() => patchChain(ci, { bones: [...chain.bones, ""] })}
                >
                  <Icon name="plus" size="sm" />骨骼
                </button>
              </div>

              {chain.bones.map((bone, bi) => {
                const role =
                  bi === 0 ? "根骨" : bi === chain.bones.length - 1 ? "末端" : `节 ${bi}`;
                return (
                  <div className="ag-row" key={bi} style={{ gap: "var(--space-1)" }}>
                    <div style={{ flex: 1, minWidth: 0 }}>
                      <BoneField
                        label={role}
                        value={bone}
                        renderBonePicker={renderBonePicker}
                        onChange={(nextBone) => {
                          const nextBones = chain.bones.map((b, j) => (j === bi ? nextBone : b));
                          const nextLimits =
                            bone && nextBone && !nextBones.includes(bone) && !limitedBones.has(nextBone)
                              ? chain.limits.map((l) => (l.bone === bone ? { ...l, bone: nextBone } : l))
                              : chain.limits;
                          patchChain(ci, { bones: nextBones, limits: nextLimits });
                        }}
                      />
                    </div>
                    <Order
                      index={bi}
                      length={chain.bones.length}
                      move={(to) => {
                        const nextBones = [...chain.bones];
                        const [moved] = nextBones.splice(bi, 1);
                        nextBones.splice(to, 0, moved);
                        patchChain(ci, { bones: nextBones });
                      }}
                    />
                    <button
                      type="button"
                      className="ag-remove"
                      disabled={readOnly || chain.bones.length <= 2}
                      title={chain.bones.length <= 2 ? "FABRIK 至少需要 2 根骨骼" : "移除骨骼"}
                      aria-label={`移除骨骼 ${role}`}
                      onClick={() =>
                        patchChain(ci, {
                          bones: chain.bones.filter((_, j) => j !== bi),
                          limits: chain.limits.filter((l) => l.bone !== bone),
                        })
                      }
                    >
                      ×
                    </button>
                  </div>
                );
              })}

              <div className="apg-heading">
                <h4>关节限位 · {chain.limits.length}</h4>
                <span className="apg-spacer" />
                <button
                  type="button"
                  disabled={readOnly || availableLimitBones.length === 0}
                  title={
                    availableLimitBones.length === 0
                      ? "请先为链条选择未添加限位的骨骼"
                      : "添加关节限位"
                  }
                  onClick={() =>
                    patchChain(ci, {
                      limits: [
                        ...chain.limits,
                        createDefaultJointLimit(availableLimitBones[0], "cone"),
                      ],
                    })
                  }
                >
                  <Icon name="plus" size="sm" />限位
                </button>
              </div>

              {chain.limits.map((limit, li) => (
                <div className="ag-item" key={li}>
                  <div className="ag-row">
                    <label className="ag-field">
                      骨骼
                      <select
                        aria-label="限位骨骼"
                        value={limit.bone}
                        disabled={readOnly}
                        onChange={(e) => updateLimit(li, { ...limit, bone: e.target.value })}
                      >
                        {!chain.bones.includes(limit.bone) && (
                          <option value={limit.bone} disabled>
                            不在链中 · {limit.bone}
                          </option>
                        )}
                        {chain.bones
                          .filter(Boolean)
                          .map((b) => (
                            <option
                              key={b}
                              value={b}
                              disabled={b !== limit.bone && limitedBones.has(b)}
                            >
                              {b}
                            </option>
                          ))}
                      </select>
                    </label>
                    <select
                      aria-label="限位类型"
                      value={limit.kind}
                      disabled={readOnly}
                      onChange={(e) => {
                        const kind = e.target.value as JointLimitKind["kind"];
                        updateLimit(li, createDefaultJointLimit(limit.bone, kind));
                      }}
                    >
                      <option value="cone">锥形 (Cone)</option>
                      <option value="hinge">铰链 (Hinge)</option>
                    </select>
                    <button
                      type="button"
                      className="ag-remove"
                      disabled={readOnly}
                      title="删除限位"
                      aria-label="删除关节限位"
                      onClick={() =>
                        patchChain(ci, {
                          limits: chain.limits.filter((_, j) => j !== li),
                        })
                      }
                    >
                      ×
                    </button>
                  </div>

                  <Vector
                    label="限位轴（父空间）"
                    value={limit.axis}
                    change={(axis, val, group) => {
                      const nextAxis: Vec3 = [...limit.axis];
                      nextAxis[axis] = val;
                      updateLimit(li, { ...limit, axis: nextAxis }, group);
                    }}
                  />
                  {vec3LengthSq(limit.axis) <= 1e-10 && (
                    <p role="alert">限位轴不能为零向量。</p>
                  )}

                  {limit.kind === "cone" ? (
                    <div className="ag-row">
                      <NumberField
                        label="最大锥角 rad"
                        min={0}
                        max={Math.PI}
                        step={0.05}
                        value={limit.max_angle}
                        change={(max_angle, group) =>
                          updateLimit(li, { ...limit, max_angle }, group)
                        }
                      />
                      <small>{radToDegText(limit.max_angle)}</small>
                    </div>
                  ) : (
                    <div className="ag-row">
                      <NumberField
                        label="最小角 rad"
                        min={-Math.PI}
                        max={limit.max_angle}
                        step={0.05}
                        value={limit.min_angle}
                        change={(min_angle, group) =>
                          updateLimit(li, { ...limit, min_angle }, group)
                        }
                      />
                      <NumberField
                        label="最大角 rad"
                        min={limit.min_angle}
                        max={Math.PI}
                        step={0.05}
                        value={limit.max_angle}
                        change={(max_angle, group) =>
                          updateLimit(li, { ...limit, max_angle }, group)
                        }
                      />
                      <small>
                        {radToDegText(limit.min_angle)} ~ {radToDegText(limit.max_angle)}
                      </small>
                    </div>
                  )}
                </div>
              ))}

              <div className="apg-actions">
                <button
                  type="button"
                  disabled={readOnly || node.chains.length <= 1}
                  onClick={() => updateChains(node.chains.filter((_, j) => j !== ci))}
                >
                  <Icon name="trash" size="sm" />删除骨链
                </button>
              </div>
            </div>
          </details>
        );
      })}
    </>
  );
}

// ---------------------------------------------------------------------------
// 7. Twist (`schema.rs`: TwistRuleDef { source, targets: [{ bone, weight }], axis })
// ---------------------------------------------------------------------------

function TwistNodeEditor({
  node,
  bones,
  readOnly,
  onChange,
  renderBonePicker,
}: {
  node: Extract<V2PoseNode, { kind: "twist" }>;
  bones: readonly string[];
  readOnly: boolean;
  onChange: (next: V2PoseNode, group?: object) => void;
  renderBonePicker: BonePickerRenderer;
}) {
  const updateRules = (rules: TwistRuleDef[], group?: object) =>
    onChange({ ...node, rules }, group);

  const patchRule = (index: number, patch: Partial<TwistRuleDef>, group?: object) =>
    updateRules(
      node.rules.map((r, i) => (i === index ? { ...r, ...patch } : r)),
      group,
    );

  return (
    <>
      <div className="apg-heading">
        <h4>扭转规则 · {node.rules.length}</h4>
        <span className="apg-spacer" />
        <button
          type="button"
          disabled={readOnly}
          onClick={() => updateRules([...node.rules, createDefaultTwistRule(bones)])}
        >
          <Icon name="plus" size="sm" />规则
        </button>
      </div>

      {node.rules.length === 0 && <p role="alert">扭转节点至少需要一条规则。</p>}

      {node.rules.map((rule, ri) => {
        const updateTarget = (ti: number, patch: Partial<TwistTargetDef>, group?: object) =>
          patchRule(
            ri,
            {
              targets: rule.targets.map((t, j) => (j === ti ? { ...t, ...patch } : t)),
            },
            group,
          );

        return (
          <details className="apg-leg" key={ri} open={ri === 0}>
            <summary>
              规则 {ri + 1} · {rule.source || "未选源骨"} → {rule.targets.length} 目标
            </summary>
            <div>
              <BoneField
                label="源骨骼"
                value={rule.source}
                renderBonePicker={renderBonePicker}
                onChange={(source) => patchRule(ri, { source })}
              />

              <Vector
                label="扭转轴（局部）"
                value={rule.axis}
                change={(axis, val, group) => {
                  const nextAxis: Vec3 = [...rule.axis];
                  nextAxis[axis] = val;
                  patchRule(ri, { axis: nextAxis }, group);
                }}
              />
              <div className="apg-actions">
                {(
                  [
                    ["+X", [1, 0, 0]],
                    ["+Y", [0, 1, 0]],
                    ["+Z", [0, 0, 1]],
                  ] as const
                ).map(([label, vec]) => (
                  <button
                    key={label}
                    type="button"
                    disabled={readOnly}
                    onClick={() => patchRule(ri, { axis: [vec[0], vec[1], vec[2]] })}
                  >
                    {label}
                  </button>
                ))}
              </div>
              {vec3LengthSq(rule.axis) <= 1e-10 && <p role="alert">扭转轴不能为零向量。</p>}

              <div className="apg-heading">
                <h4>目标辅助骨 · {rule.targets.length}</h4>
                <span className="apg-spacer" />
                <button
                  type="button"
                  disabled={readOnly}
                  onClick={() =>
                    patchRule(ri, {
                      targets: [...rule.targets, { bone: "", weight: 0.5 }],
                    })
                  }
                >
                  <Icon name="plus" size="sm" />目标
                </button>
              </div>

              {rule.targets.map((target, ti) => (
                <div className="ag-item" key={ti}>
                  <div className="ag-row">
                    <div style={{ flex: 1, minWidth: 0 }}>
                      <BoneField
                        label={`目标 ${ti + 1}`}
                        value={target.bone}
                        renderBonePicker={renderBonePicker}
                        onChange={(bone) => updateTarget(ti, { bone })}
                      />
                    </div>
                    <button
                      type="button"
                      className="ag-remove"
                      disabled={readOnly || rule.targets.length <= 1}
                      title={rule.targets.length <= 1 ? "至少保留一个目标骨" : "删除目标"}
                      aria-label={`删除扭转目标 ${ti + 1}`}
                      onClick={() =>
                        patchRule(ri, {
                          targets: rule.targets.filter((_, j) => j !== ti),
                        })
                      }
                    >
                      ×
                    </button>
                  </div>
                  <SliderNumberRow
                    label="分配权重"
                    min={-1}
                    max={1}
                    step={0.05}
                    value={target.weight}
                    disabled={readOnly}
                    onChange={(weight, group) => updateTarget(ti, { weight }, group)}
                  />
                  {target.bone && target.bone === rule.source && (
                    <p role="alert">目标骨骼不能与源骨骼相同。</p>
                  )}
                </div>
              ))}

              <div className="apg-actions">
                <button
                  type="button"
                  disabled={readOnly || node.rules.length <= 1}
                  onClick={() => updateRules(node.rules.filter((_, j) => j !== ri))}
                >
                  <Icon name="trash" size="sm" />删除规则
                </button>
              </div>
            </div>
          </details>
        );
      })}
    </>
  );
}

// ---------------------------------------------------------------------------
// 8. ModifyBone (`schema.rs`: BoneModifyDef { bone, space, mode, translation, rotation: Quat, scale, weight })
// ---------------------------------------------------------------------------

function ModifyBoneNodeEditor({
  node,
  bones,
  readOnly,
  onChange,
  renderBonePicker,
}: {
  node: Extract<V2PoseNode, { kind: "modify_bone" }>;
  bones: readonly string[];
  readOnly: boolean;
  onChange: (next: V2PoseNode, group?: object) => void;
  renderBonePicker: BonePickerRenderer;
}) {
  const [quatMode, setQuatMode] = useState(false);

  const updateOps = (ops: BoneModifyDef[], group?: object) =>
    onChange({ ...node, ops }, group);

  const patchOp = (index: number, patch: Partial<BoneModifyDef>, group?: object) =>
    updateOps(
      node.ops.map((op, i) => (i === index ? { ...op, ...patch } : op)),
      group,
    );

  return (
    <>
      <div className="apg-heading">
        <h4>骨骼变换覆盖 · {node.ops.length}</h4>
        <span className="apg-spacer" />
        <button
          type="button"
          title="切换旋转输入格式（欧拉角 ° / 四元数 XYZW）"
          onClick={() => setQuatMode((v) => !v)}
        >
          {quatMode ? "切欧拉角" : "切四元数"}
        </button>
        <button
          type="button"
          disabled={readOnly}
          onClick={() => updateOps([...node.ops, createDefaultBoneModify(bones[0] ?? "")])}
        >
          <Icon name="plus" size="sm" />覆盖
        </button>
      </div>

      <EditGroup readOnly={readOnly}>
      {node.ops.length === 0 && <p role="alert">骨骼覆盖节点至少需要一项操作。</p>}

      {node.ops.map((op, oi) => {
        const euler = op.rotation ? quatToEulerDeg(op.rotation) : null;
        const badQuat = op.rotation != null && quatLengthSq(op.rotation) <= 1e-10;
        return (
          <details className="apg-leg" key={oi} open={oi === 0}>
            <summary>
              覆盖 {oi + 1} · {op.bone || "未选骨骼"} ({op.space}/{op.mode})
            </summary>
            <div>
              <BoneField
                label="目标骨骼"
                value={op.bone}
                renderBonePicker={renderBonePicker}
                onChange={(bone) => patchOp(oi, { bone })}
              />

              <div className="ag-row">
                <label className="ag-field">
                  坐标系
                  <select
                    aria-label="修改空间"
                    value={op.space}
                    disabled={readOnly}
                    onChange={(e) => patchOp(oi, { space: e.target.value as BoneSpace })}
                  >
                    <option value="local">局部空间 (Local)</option>
                    <option value="model">模型空间 (Model)</option>
                  </select>
                </label>
                <label className="ag-field">
                  模式
                  <select
                    aria-label="修改模式"
                    value={op.mode}
                    disabled={readOnly}
                    onChange={(e) => patchOp(oi, { mode: e.target.value as BoneModifyMode })}
                  >
                    <option value="replace">替换 (Replace)</option>
                    <option value="add">叠加 (Add)</option>
                  </select>
                </label>
              </div>

              <SliderNumberRow
                label="混合权重"
                value={op.weight}
                disabled={readOnly}
                onChange={(weight, group) => patchOp(oi, { weight }, group)}
              />

              <label className="ag-check">
                <input
                  type="checkbox"
                  checked={op.translation != null}
                  onChange={(e) =>
                    patchOp(oi, { translation: e.target.checked ? [0, 0, 0] : null })
                  }
                />
                覆盖位移 (Translation)
              </label>
              {op.translation && (
                <Vector
                  label="位移"
                  value={op.translation}
                  change={(axis, val, group) => {
                    const next: Vec3 = [...op.translation!];
                    next[axis] = val;
                    patchOp(oi, { translation: next }, group);
                  }}
                />
              )}

              <label className="ag-check">
                <input
                  type="checkbox"
                  checked={op.rotation != null}
                  onChange={(e) =>
                    patchOp(oi, { rotation: e.target.checked ? [0, 0, 0, 1] : null })
                  }
                />
                覆盖旋转 (Rotation)
              </label>
              {op.rotation &&
                (quatMode ? (
                  <>
                    <Vector
                      label="旋转 · 四元数 (XYZW)"
                      value={op.rotation}
                      change={(axis, val, group) => {
                        const next: Quat = [...op.rotation!];
                        next[axis] = val;
                        patchOp(oi, { rotation: next }, group);
                      }}
                    />
                    <div className="apg-actions">
                      <button
                        type="button"
                        disabled={readOnly}
                        onClick={() => patchOp(oi, { rotation: normalizeQuat(op.rotation!) })}
                      >
                        归一化四元数
                      </button>
                    </div>
                    {badQuat && <p role="alert">四元数长度不能为零。</p>}
                  </>
                ) : (
                  <Vector
                    label="旋转 · 欧拉角 (°)"
                    value={euler!}
                    change={(axis, val, group) => {
                      const nextDeg: Vec3 = [...euler!];
                      nextDeg[axis] = val;
                      patchOp(oi, { rotation: eulerDegToQuat(nextDeg) }, group);
                    }}
                  />
                ))}

              <label className="ag-check">
                <input
                  type="checkbox"
                  checked={op.scale != null}
                  onChange={(e) =>
                    patchOp(oi, {
                      scale: e.target.checked ? (op.mode === "add" ? [0, 0, 0] : [1, 1, 1]) : null,
                    })
                  }
                />
                覆盖缩放 (Scale)
              </label>
              {op.scale && (
                <Vector
                  label="缩放"
                  value={op.scale}
                  change={(axis, val, group) => {
                    const next: Vec3 = [...op.scale!];
                    next[axis] = val;
                    patchOp(oi, { scale: next }, group);
                  }}
                />
              )}

              <div className="apg-actions">
                <button
                  type="button"
                  disabled={readOnly || node.ops.length <= 1}
                  onClick={() => updateOps(node.ops.filter((_, j) => j !== oi))}
                >
                  <Icon name="trash" size="sm" />删除覆盖
                </button>
              </div>
            </div>
          </details>
        );
      })}
      </EditGroup>
    </>
  );
}

// ---------------------------------------------------------------------------
// 9. SpringBone (chains[] + colliders[] with 3D viewport selection hook)
// ---------------------------------------------------------------------------

function SpringBoneNodeEditor({
  node,
  bones,
  readOnly,
  onChange,
  renderBonePicker,
  onSelectCollider,
  selectedColliderIndex,
}: {
  node: Extract<V2PoseNode, { kind: "spring_bone" }>;
  bones: readonly string[];
  readOnly: boolean;
  onChange: (next: V2PoseNode, group?: object) => void;
  renderBonePicker: BonePickerRenderer;
  onSelectCollider?: (nodeId: string, colliderIndex: number) => void;
  selectedColliderIndex?: number | null;
}) {
  const colliders = node.colliders ?? [];

  const updateChains = (chains: SpringChainDef[], group?: object) =>
    onChange({ ...node, chains }, group);

  const patchChain = (index: number, patch: Partial<SpringChainDef>, group?: object) =>
    updateChains(
      node.chains.map((c, i) => (i === index ? { ...c, ...patch } : c)),
      group,
    );

  const updateColliders = (next: SpringColliderDef[], group?: object) =>
    onChange({ ...node, colliders: next }, group);

  const patchCollider = (index: number, patch: Partial<SpringColliderDef>, group?: object) =>
    updateColliders(
      colliders.map((c, i) => (i === index ? { ...c, ...patch } : c)),
      group,
    );

  return (
    <>
      <EditGroup readOnly={readOnly}>
      <div className="apg-heading">
        <h4>弹簧骨链 · {node.chains.length}</h4>
        <span className="apg-spacer" />
        <button
          type="button"
          disabled={readOnly}
          onClick={() =>
            updateChains([
              ...node.chains,
              createDefaultSpringChain(unique(node.chains, "Spring"), bones),
            ])
          }
        >
          <Icon name="plus" size="sm" />弹簧链
        </button>
      </div>

      {node.chains.length === 0 && <p role="alert">SpringBone 至少需要一条弹簧骨链。</p>}

      {node.chains.map((chain, ci) => (
        <details className="apg-leg" key={ci} open={ci === 0}>
          <summary>
            {chain.name || `弹簧链 ${ci + 1}`} · {chain.bones.length} 骨
          </summary>
          <div>
            <TextField
              label="链名"
              value={chain.name}
              invalid={(v) => !v || node.chains.some((c, j) => j !== ci && c.name === v)}
              change={(name) => patchChain(ci, { name })}
            />

            <SliderNumberRow
              label="刚度"
              value={chain.stiffness}
              disabled={readOnly}
              onChange={(stiffness, group) => patchChain(ci, { stiffness }, group)}
            />
            <SliderNumberRow
              label="阻尼 / 阻力"
              value={chain.damping}
              disabled={readOnly}
              onChange={(damping, group) => patchChain(ci, { damping }, group)}
            />
            <SliderNumberRow
              label="权重"
              value={chain.weight}
              disabled={readOnly}
              onChange={(weight, group) => patchChain(ci, { weight }, group)}
            />

            <div className="ag-row">
              <NumberField
                label="最大摆角 rad"
                min={0.01}
                max={Math.PI}
                step={0.05}
                value={chain.max_angle}
                change={(max_angle, group) => patchChain(ci, { max_angle }, group)}
              />
              <small>{radToDegText(chain.max_angle)}</small>
            </div>

            <NumberField
              label="骨节碰撞半径"
              min={0}
              step={0.005}
              value={chain.radius}
              change={(radius, group) => patchChain(ci, { radius }, group)}
            />

            <Vector
              label="重力（世界空间）"
              value={chain.gravity}
              change={(axis, val, group) => {
                const gravity: Vec3 = [...chain.gravity];
                gravity[axis] = val;
                patchChain(ci, { gravity }, group);
              }}
            />

            <Vector
              label="风力（世界空间）"
              value={chain.wind}
              change={(axis, val, group) => {
                const wind: Vec3 = [...chain.wind];
                wind[axis] = val;
                patchChain(ci, { wind }, group);
              }}
            />

            <div className="apg-heading">
              <h4>链骨骼（根 → 末端）· {chain.bones.length}</h4>
              <span className="apg-spacer" />
              <button
                type="button"
                disabled={readOnly}
                onClick={() => patchChain(ci, { bones: [...chain.bones, ""] })}
              >
                <Icon name="plus" size="sm" />骨骼
              </button>
            </div>

            {chain.bones.map((bone, bi) => {
              const role =
                bi === 0 ? "根骨" : bi === chain.bones.length - 1 ? "末端" : `节 ${bi}`;
              return (
                <div className="ag-row" key={bi} style={{ gap: "var(--space-1)" }}>
                  <div style={{ flex: 1, minWidth: 0 }}>
                    <BoneField
                      label={role}
                      value={bone}
                      renderBonePicker={renderBonePicker}
                      onChange={(nextBone) =>
                        patchChain(ci, {
                          bones: chain.bones.map((b, j) => (j === bi ? nextBone : b)),
                        })
                      }
                    />
                  </div>
                  <Order
                    index={bi}
                    length={chain.bones.length}
                    move={(to) => {
                      const nextBones = [...chain.bones];
                      const [moved] = nextBones.splice(bi, 1);
                      nextBones.splice(to, 0, moved);
                      patchChain(ci, { bones: nextBones });
                    }}
                  />
                  <button
                    type="button"
                    className="ag-remove"
                    disabled={readOnly || chain.bones.length <= 2}
                    title={chain.bones.length <= 2 ? "弹簧链至少需要 2 根骨骼" : "移除骨骼"}
                    aria-label={`移除弹簧骨骼 ${role}`}
                    onClick={() =>
                      patchChain(ci, { bones: chain.bones.filter((_, j) => j !== bi) })
                    }
                  >
                    ×
                  </button>
                </div>
              );
            })}

            <div className="apg-actions">
              <button
                type="button"
                disabled={readOnly || node.chains.length <= 1}
                onClick={() => updateChains(node.chains.filter((_, j) => j !== ci))}
              >
                <Icon name="trash" size="sm" />删除弹簧链
              </button>
            </div>
          </div>
        </details>
      ))}
      </EditGroup>

      <div className="apg-heading">
        <h4>碰撞体 · {colliders.length}</h4>
        <span className="apg-spacer" />
        <button
          type="button"
          disabled={readOnly}
          onClick={() =>
            updateColliders([
              ...colliders,
              createDefaultSpringCollider(bones[0] ?? "", "sphere"),
            ])
          }
        >
          <Icon name="plus" size="sm" />球体
        </button>
        <button
          type="button"
          disabled={readOnly}
          onClick={() =>
            updateColliders([
              ...colliders,
              createDefaultSpringCollider(bones[0] ?? "", "capsule"),
            ])
          }
        >
          <Icon name="plus" size="sm" />胶囊
        </button>
      </div>

      {colliders.length === 0 ? (
        <p>可添加挂在骨骼上的球体或胶囊碰撞体，防止头发、披风穿模。</p>
      ) : (
        colliders.map((collider, idx) => {
          const shape = springColliderShape(collider);
          const selected = selectedColliderIndex === idx;
          return (
            <div className="ag-item" key={idx} data-current={selected}>
              <div className="ag-row">
                <strong>
                  #{idx + 1} {shape === "capsule" ? "胶囊" : "球体"}
                </strong>
                <span style={{ flex: 1 }} />
                <button
                  type="button"
                  disabled={!onSelectCollider}
                  aria-pressed={selected}
                  title="在 3D 视口中选中并拖拽此碰撞体 Gizmo"
                  onClick={() => onSelectCollider?.(node.id, idx)}
                >
                  <Icon name="locate" size="sm" />在 3D 视口选中
                </button>
                <button
                  type="button"
                  className="ag-remove"
                  disabled={readOnly}
                  title="删除碰撞体"
                  aria-label={`删除碰撞体 ${idx + 1}`}
                  onClick={() => updateColliders(colliders.filter((_, j) => j !== idx))}
                >
                  ×
                </button>
              </div>

              <EditGroup readOnly={readOnly}>
                <BoneField
                  label="依附骨骼"
                  value={collider.bone}
                  renderBonePicker={renderBonePicker}
                  onChange={(bone) => patchCollider(idx, { bone })}
                />

                <div className="ag-row">
                  <label className="ag-field">
                    形状
                    <select
                      aria-label="碰撞体形状"
                      value={shape}
                      disabled={readOnly}
                      onChange={(e) => {
                        const nextShape = e.target.value as SpringColliderShape;
                        patchCollider(idx, {
                          end_offset:
                            nextShape === "capsule"
                              ? collider.end_offset ?? [
                                  collider.offset[0],
                                  collider.offset[1] + 0.2,
                                  collider.offset[2],
                                ]
                              : null,
                        });
                      }}
                    >
                      <option value="sphere">球体 (Sphere)</option>
                      <option value="capsule">胶囊 (Capsule)</option>
                    </select>
                  </label>
                  <NumberField
                    label="半径"
                    min={0.001}
                    step={0.005}
                    value={collider.radius}
                    change={(radius, group) => patchCollider(idx, { radius }, group)}
                  />
                </div>

                <Vector
                  label={shape === "capsule" ? "起点偏移（骨局部）" : "中心偏移（骨局部）"}
                  value={collider.offset}
                  change={(axis, val, group) => {
                    const offset: Vec3 = [...collider.offset];
                    offset[axis] = val;
                    patchCollider(idx, { offset }, group);
                  }}
                />

                {collider.end_offset != null && (
                  <Vector
                    label="终点偏移（骨局部）"
                    value={collider.end_offset}
                    change={(axis, val, group) => {
                      const end_offset: Vec3 = [...collider.end_offset!];
                      end_offset[axis] = val;
                      patchCollider(idx, { end_offset }, group);
                    }}
                  />
                )}
              </EditGroup>
            </div>
          );
        })
      )}
    </>
  );
}

// ---------------------------------------------------------------------------
// Additional V2 extensions on upgraded V1 nodes (ik, clip, blend)
// ---------------------------------------------------------------------------

export function IkConstraintsSubsetEditor({
  node,
  source,
  readOnly = false,
  onChange,
}: {
  node: Extract<V2PoseNode, { kind: "ik" }>;
  source: V2GraphSource;
  readOnly?: boolean;
  onChange: (next: Extract<V2PoseNode, { kind: "ik" }>) => void;
}) {
  const allIk = source.ik ?? [];
  const selected = node.constraints ?? [];
  const allMode = selected.length === 0;

  return (
    <EditGroup readOnly={readOnly}>
      <div className="apg-heading">
        <h4>IK 约束子集</h4>
        <span className="apg-spacer" />
        <button
          type="button"
          disabled={readOnly || allMode}
          onClick={() => onChange({ ...node, constraints: [] })}
        >
          全部约束
        </button>
      </div>
      <p>
        {allMode
          ? `当前求解全部 ${allIk.length} 个已配置及动态 IK 约束。勾选任意项将切换为子集求解。`
          : `当前仅求解选中的 ${selected.length} 个命名约束（支持多 IK 节点分段求解）。`}
      </p>
      {allIk.map((item) => {
        const checked = selected.includes(item.name);
        return (
          <label className="ag-check" key={item.name}>
            <input
              type="checkbox"
              checked={checked}
              onChange={(e) => {
                const next = e.target.checked
                  ? [...selected, item.name]
                  : selected.filter((n) => n !== item.name);
                onChange({ ...node, constraints: next });
              }}
            />
            {item.name}（{item.kind === "aim" ? "瞄准" : "两骨"}）
          </label>
        );
      })}
    </EditGroup>
  );
}

export function ClipV2PlaybackEditor({
  node,
  readOnly = false,
  onChange,
}: {
  node: Extract<V2PoseNode, { kind: "clip" }>;
  readOnly?: boolean;
  onChange: (next: Extract<V2PoseNode, { kind: "clip" }>) => void;
}) {
  const syncToMachine = node.sync_to_machine ?? true;
  const loopingMode = node.looping == null ? "inherit" : node.looping ? "loop" : "once";
  return (
    <EditGroup readOnly={readOnly}>
      <label className="ag-check">
        <input
          type="checkbox"
          checked={syncToMachine}
          onChange={(e) => onChange({ ...node, sync_to_machine: e.target.checked })}
        />
        跟随主状态机相位 (sync_to_machine)
      </label>
      {!syncToMachine && (
        <label className="ag-field">
          独立时钟循环
          <select
            aria-label="独立时钟循环"
            value={loopingMode}
            onChange={(e) => {
              const v = e.target.value;
              onChange({
                ...node,
                looping: v === "inherit" ? null : v === "loop",
              });
            }}
          >
            <option value="inherit">沿用片段设置</option>
            <option value="loop">强制循环</option>
            <option value="once">单次播放</option>
          </select>
        </label>
      )}
    </EditGroup>
  );
}

export function BlendMeshSpaceField({
  node,
  readOnly = false,
  onChange,
}: {
  node: Extract<V2PoseNode, { kind: "blend" }>;
  readOnly?: boolean;
  onChange: (next: Extract<V2PoseNode, { kind: "blend" }>) => void;
}) {
  if (!node.additive) return null;
  return (
    <label className="ag-check" title="在模型空间叠加旋转增量，适合瞄准与上半身叠加">
      <input
        type="checkbox"
        disabled={readOnly}
        checked={!!node.mesh_space}
        onChange={(e) => onChange({ ...node, mesh_space: e.target.checked })}
      />
      模型空间叠加 (mesh_space)
    </label>
  );
}

// ---------------------------------------------------------------------------
// Unified Inspector Entrypoint: V2PoseNodeEditor
// ---------------------------------------------------------------------------

export function V2PoseNodeEditor({
  node,
  source,
  readOnly = false,
  assets = [],
  bones = [],
  onChange,
  renderBonePicker,
  onSelectCollider,
  selectedColliderIndex = null,
  onOpenMachine,
  onRenameCachedPose,
}: V2PoseNodeEditorProps) {
  const commit = (next: V2PoseNode, group?: object) => {
    if (!readOnly) onChange(next, group);
  };

  let content: React.ReactNode = null;
  switch (node.kind) {
    case "machine":
      content = (
        <MachineNodeEditor
          node={node}
          source={source}
          readOnly={readOnly}
          onChange={commit}
          onOpenMachine={onOpenMachine}
        />
      );
      break;
    case "sub_graph":
      content = (
        <EditGroup readOnly={readOnly}>
          <SubGraphNodeEditor
            node={node}
            source={source}
            assets={assets}
            readOnly={readOnly}
            onChange={commit}
          />
        </EditGroup>
      );
      break;
    case "cached_pose":
      content = (
        <EditGroup readOnly={readOnly}>
          <CachedPoseNodeEditor
            node={node}
            source={source}
            readOnly={readOnly}
            onChange={commit}
            onRenameCachedPose={onRenameCachedPose}
          />
        </EditGroup>
      );
      break;
    case "use_cached_pose":
      content = (
        <EditGroup readOnly={readOnly}>
          <UseCachedPoseNodeEditor node={node} source={source} onChange={commit} />
        </EditGroup>
      );
      break;
    case "blend_list":
      content = (
        <EditGroup readOnly={readOnly}>
          <BlendListNodeEditor
            node={node}
            source={source}
            readOnly={readOnly}
            onChange={commit}
          />
        </EditGroup>
      );
      break;
    case "aim_offset":
      content = (
        <EditGroup readOnly={readOnly}>
          <AimOffsetNodeEditor
            node={node}
            source={source}
            readOnly={readOnly}
            onChange={commit}
          />
        </EditGroup>
      );
      break;
    case "fabrik":
      content = (
        <EditGroup readOnly={readOnly}>
          <FabrikNodeEditor
            node={node}
            bones={bones}
            readOnly={readOnly}
            onChange={commit}
            renderBonePicker={renderBonePicker}
          />
        </EditGroup>
      );
      break;
    case "twist":
      content = (
        <EditGroup readOnly={readOnly}>
          <TwistNodeEditor
            node={node}
            bones={bones}
            readOnly={readOnly}
            onChange={commit}
            renderBonePicker={renderBonePicker}
          />
        </EditGroup>
      );
      break;
    case "modify_bone":
      content = (
        <ModifyBoneNodeEditor
          node={node}
          bones={bones}
          readOnly={readOnly}
          onChange={commit}
          renderBonePicker={renderBonePicker}
        />
      );
      break;
    case "spring_bone":
      content = (
        <SpringBoneNodeEditor
          node={node}
          bones={bones}
          readOnly={readOnly}
          onChange={commit}
          renderBonePicker={renderBonePicker}
          onSelectCollider={onSelectCollider}
          selectedColliderIndex={selectedColliderIndex}
        />
      );
      break;
    case "ik":
      content = (
        <IkConstraintsSubsetEditor
          node={node}
          source={source}
          readOnly={readOnly}
          onChange={commit}
        />
      );
      break;
    case "clip":
      content = (
        <ClipV2PlaybackEditor node={node} readOnly={readOnly} onChange={commit} />
      );
      break;
    case "blend":
      content = (
        <BlendMeshSpaceField node={node} readOnly={readOnly} onChange={commit} />
      );
      break;
    default:
      return null;
  }

  return (
    <div
      className="apg-motion"
      data-v2-node-editor={node.kind}
      data-readonly={readOnly}
      style={{
        display: "flex",
        flexDirection: "column",
        gap: "var(--space-4)",
        minWidth: 0,
      }}
    >
      {content}
    </div>
  );
}
