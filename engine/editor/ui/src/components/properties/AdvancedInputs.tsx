import React, { useState } from "react";
import { Icon } from "@/components/Icon";
import { Badge, Button } from "@/components/ui";
import { DragNumberInput } from "./DragNumberInput";
import { StringInput, ToggleSwitch } from "./SelectAndFlags";
import { VectorInput } from "./VectorInput";

const RAD_TO_DEG = 180 / Math.PI;
const DEG_TO_RAD = Math.PI / 180;

/* -------------------------------------------------------------------------- */
/*  1. Option<T> Nullable Field Wrapper                                       */
/* -------------------------------------------------------------------------- */

export interface OptionalFieldWrapperProps {
  id?: string;
  label: string;
  value: unknown;
  defaultValue: unknown;
  disabled?: boolean;
  onCommit: (next: unknown) => void;
  renderInner: (presentValue: unknown) => React.ReactNode;
}

export const OptionalFieldWrapper: React.FC<OptionalFieldWrapperProps> = ({
  id,
  label,
  value,
  defaultValue,
  disabled = false,
  onCommit,
  renderInner,
}) => {
  const isSet = value !== null && value !== undefined;
  return (
    <div className={`opt-field-wrap${isSet ? " is-set" : ""}`} data-optional-set={isSet ? "true" : "false"}>
      <label className="fx-checkbox opt-field-toggle" title={isSet ? "取消勾选以恢复自动 / 未覆写 (None)" : "勾选以启用手动覆写 (Some)"}>
        <input
          id={id ? `${id}-opt` : undefined}
          type="checkbox"
          aria-label={`启用 ${label} 覆写`}
          checked={isSet}
          disabled={disabled}
          onChange={(e) => {
            if (e.target.checked) onCommit(defaultValue);
            else onCommit(undefined);
          }}
        />
      </label>
      {isSet ? (
        <div className="opt-field-inner">{renderInner(value)}</div>
      ) : (
        <button
          type="button"
          className="opt-field-empty"
          disabled={disabled}
          onClick={() => onCommit(defaultValue)}
        >
          <span>自动 / 未覆写 (None)</span>
          <span className="opt-field-set-hint">点击覆写</span>
        </button>
      )}
    </div>
  );
};

/* -------------------------------------------------------------------------- */
/*  2. Vec<String> Tag List & Generic Vec<T> Array Input                      */
/* -------------------------------------------------------------------------- */

export interface TagListInputProps {
  id?: string;
  label?: string;
  value: string[];
  placeholder?: string;
  disabled?: boolean;
  onCommit: (next: string[]) => void;
}

export const TagListInput: React.FC<TagListInputProps> = ({
  id,
  label,
  value,
  placeholder = "输入标签后按 Enter 添加…",
  disabled = false,
  onCommit,
}) => {
  const [draft, setDraft] = useState("");
  const items = Array.isArray(value) ? value.map(String) : [];

  const addTag = (raw: string) => {
    const clean = raw.trim();
    if (!clean) return;
    if (items.includes(clean)) {
      setDraft("");
      return;
    }
    onCommit([...items, clean]);
    setDraft("");
  };

  const removeAt = (idx: number) => {
    onCommit(items.filter((_, i) => i !== idx));
  };

  return (
    <div id={id} className={`tag-list-box${disabled ? " disabled" : ""}`} aria-label={label}>
      {items.map((tag, idx) => (
        <span key={`${tag}-${idx}`} className="tag-chip">
          <span>{tag}</span>
          {!disabled && (
            <button
              type="button"
              className="tag-chip-rm"
              aria-label={`移除 ${tag}`}
              onClick={() => removeAt(idx)}
            >
              <Icon name="close" size="sm" />
            </button>
          )}
        </span>
      ))}
      {!disabled && (
        <input
          type="text"
          className="tag-list-input"
          aria-label={label ? `添加 ${label}` : "添加标签"}
          placeholder={items.length === 0 ? placeholder : "添加…"}
          value={draft}
          onChange={(e) => {
            const v = e.target.value;
            if (v.includes(",")) {
              const parts = v.split(",");
              for (const p of parts.slice(0, -1)) addTag(p);
              setDraft(parts.at(-1) ?? "");
            } else {
              setDraft(v);
            }
          }}
          onBlur={() => {
            if (draft.trim()) addTag(draft);
          }}
          onKeyDown={(e) => {
            if (e.key === "Enter") {
              e.preventDefault();
              addTag(draft);
            } else if (e.key === "Backspace" && !draft && items.length > 0) {
              removeAt(items.length - 1);
            }
          }}
        />
      )}
    </div>
  );
};

export interface ArrayFieldInputProps {
  id?: string;
  label?: string;
  value: unknown[];
  elementKind?: string;
  disabled?: boolean;
  onCommit: (next: unknown[]) => void;
}

export const ArrayFieldInput: React.FC<ArrayFieldInputProps> = ({
  id,
  label,
  value,
  elementKind = "string",
  disabled = false,
  onCommit,
}) => {
  if (elementKind === "string") {
    return (
      <TagListInput
        id={id}
        label={label}
        value={Array.isArray(value) ? value.map(String) : []}
        disabled={disabled}
        onCommit={onCommit}
      />
    );
  }

  const items = Array.isArray(value) ? value : [];
  const createDefault = (): unknown => {
    if (elementKind === "int" || elementKind === "float") return 0;
    if (elementKind === "bool") return false;
    if (elementKind === "vec3") return [0, 0, 0];
    return "";
  };

  const updateAt = (idx: number, nextVal: unknown) => {
    onCommit(items.map((it, i) => (i === idx ? nextVal : it)));
  };

  return (
    <div id={id} className="struct-subbox array-subbox">
      <div className="subbox-head">
        <span className="subbox-title">{label || "数组"}</span>
        <Badge>{items.length} 项</Badge>
        {!disabled && (
          <Button
            size="micro"
            variant="ghost"
            title="添加元素"
            aria-label="添加元素"
            onClick={() => onCommit([...items, createDefault()])}
          >
            <Icon name="plus" size="sm" />
          </Button>
        )}
      </div>
      <div className="subbox-body">
        {items.length === 0 ? (
          <div className="array-empty">空列表（点击右上角 + 添加）</div>
        ) : (
          items.map((item, idx) => (
            <div key={idx} className="array-item-row">
              <span className="array-item-idx">#{idx}</span>
              <div className="array-item-ctrl">
                {elementKind === "int" || elementKind === "float" ? (
                  <DragNumberInput
                    value={Number(item ?? 0)}
                    integer={elementKind === "int"}
                    disabled={disabled}
                    onCommit={(n) => updateAt(idx, n)}
                  />
                ) : elementKind === "bool" ? (
                  <ToggleSwitch
                    checked={Boolean(item)}
                    disabled={disabled}
                    onChange={(b) => updateAt(idx, b)}
                  />
                ) : elementKind === "vec3" ? (
                  <VectorInput
                    value={Array.isArray(item) ? item.map(Number) : [0, 0, 0]}
                    disabled={disabled}
                    onCommit={(v) => updateAt(idx, v)}
                  />
                ) : (
                  <StringInput
                    value={typeof item === "string" ? item : JSON.stringify(item ?? "")}
                    disabled={disabled}
                    onCommit={(s) => updateAt(idx, s)}
                  />
                )}
              </div>
              {!disabled && (
                <Button
                  size="micro"
                  variant="ghost"
                  title="删除元素"
                  aria-label={`删除第 ${idx} 项`}
                  onClick={() => onCommit(items.filter((_, i) => i !== idx))}
                >
                  <Icon name="close" size="sm" />
                </Button>
              )}
            </div>
          ))
        )}
      </div>
    </div>
  );
};

/* -------------------------------------------------------------------------- */
/*  3. Bounds (AABB & Sphere) & Generic Struct/Tuple Group                    */
/* -------------------------------------------------------------------------- */

export interface BoundsAabbInputProps {
  id?: string;
  label?: string;
  value: unknown;
  disabled?: boolean;
  onPreview?: (next: [[number, number, number], [number, number, number]]) => void;
  onCommit: (next: [[number, number, number], [number, number, number]]) => void;
  onCancel?: () => void;
}

function parseAabb(val: unknown): [[number, number, number], [number, number, number]] {
  if (Array.isArray(val) && val.length >= 2 && Array.isArray(val[0]) && Array.isArray(val[1])) {
    const lo = [Number(val[0][0] ?? -10), Number(val[0][1] ?? -10), Number(val[0][2] ?? -10)] as [number, number, number];
    const hi = [Number(val[1][0] ?? 10), Number(val[1][1] ?? 10), Number(val[1][2] ?? 10)] as [number, number, number];
    return [lo, hi];
  }
  return [[-10, -10, -10], [10, 10, 10]];
}

export const BoundsAabbInput: React.FC<BoundsAabbInputProps> = ({
  id,
  label,
  value,
  disabled = false,
  onPreview,
  onCommit,
  onCancel,
}) => {
  const [minV, maxV] = parseAabb(value);
  const packMin = (v: number[]): [[number, number, number], [number, number, number]] => {
    const nextMin: [number, number, number] = [v[0] ?? 0, v[1] ?? 0, v[2] ?? 0];
    const nextMax: [number, number, number] = [
      Math.max(maxV[0], nextMin[0]),
      Math.max(maxV[1], nextMin[1]),
      Math.max(maxV[2], nextMin[2]),
    ];
    return [nextMin, nextMax];
  };
  const packMax = (v: number[]): [[number, number, number], [number, number, number]] => {
    const nextMax: [number, number, number] = [v[0] ?? 0, v[1] ?? 0, v[2] ?? 0];
    const nextMin: [number, number, number] = [
      Math.min(minV[0], nextMax[0]),
      Math.min(minV[1], nextMax[1]),
      Math.min(minV[2], nextMax[2]),
    ];
    return [nextMin, nextMax];
  };

  return (
    <div id={id} className="struct-subbox">
      <div className="subbox-head">
        <span className="subbox-title">{label || "AABB 包围盒"}</span>
        <span className="subbox-sub">Min / Max (m)</span>
      </div>
      <div className="subbox-body">
        <div className="prop-row vec3-row">
          <div className="prop-label-cell"><span className="prop-label-text">Min</span></div>
          <div className="prop-control-main">
            <VectorInput
              value={minV}
              step={0.1}
              speed={0.1}
              disabled={disabled}
              onPreview={onPreview ? (v) => onPreview(packMin(v)) : undefined}
              onCommit={(v) => onCommit(packMin(v))}
              onCancel={onCancel}
            />
          </div>
        </div>
        <div className="prop-row vec3-row">
          <div className="prop-label-cell"><span className="prop-label-text">Max</span></div>
          <div className="prop-control-main">
            <VectorInput
              value={maxV}
              step={0.1}
              speed={0.1}
              disabled={disabled}
              onPreview={onPreview ? (v) => onPreview(packMax(v)) : undefined}
              onCommit={(v) => onCommit(packMax(v))}
              onCancel={onCancel}
            />
          </div>
        </div>
      </div>
    </div>
  );
};

export interface BoundsSphereInputProps {
  id?: string;
  label?: string;
  value: unknown;
  disabled?: boolean;
  onPreview?: (next: [[number, number, number], number]) => void;
  onCommit: (next: [[number, number, number], number]) => void;
  onCancel?: () => void;
}

function parseSphere(val: unknown): [[number, number, number], number] {
  if (Array.isArray(val) && val.length >= 2 && Array.isArray(val[0])) {
    const center = [Number(val[0][0] ?? 0), Number(val[0][1] ?? 0), Number(val[0][2] ?? 0)] as [number, number, number];
    const radius = Math.max(0, Number(val[1] ?? 10));
    return [center, radius];
  }
  return [[0, 0, 0], 10];
}

export const BoundsSphereInput: React.FC<BoundsSphereInputProps> = ({
  id,
  label,
  value,
  disabled = false,
  onPreview,
  onCommit,
  onCancel,
}) => {
  const [center, radius] = parseSphere(value);
  return (
    <div id={id} className="struct-subbox">
      <div className="subbox-head">
        <span className="subbox-title">{label || "包围球"}</span>
        <span className="subbox-sub">Center / Radius (m)</span>
      </div>
      <div className="subbox-body">
        <div className="prop-row vec3-row">
          <div className="prop-label-cell"><span className="prop-label-text">球心</span></div>
          <div className="prop-control-main">
            <VectorInput
              value={center}
              step={0.1}
              speed={0.1}
              disabled={disabled}
              onPreview={onPreview ? (v) => onPreview([[v[0] ?? 0, v[1] ?? 0, v[2] ?? 0], radius]) : undefined}
              onCommit={(v) => onCommit([[v[0] ?? 0, v[1] ?? 0, v[2] ?? 0], radius])}
              onCancel={onCancel}
            />
          </div>
        </div>
        <div className="prop-row">
          <div className="prop-label-cell"><span className="prop-label-text">半径</span></div>
          <div className="prop-control-main">
            <DragNumberInput
              value={radius}
              min={0}
              step={0.1}
              speed={0.1}
              unit="m"
              disabled={disabled}
              onPreview={onPreview ? (r) => onPreview([center, Math.max(0, r)]) : undefined}
              onCommit={(r) => onCommit([center, Math.max(0, r)])}
              onCancel={onCancel}
            />
          </div>
        </div>
      </div>
    </div>
  );
};

export const StructGroupInput: React.FC<{
  id?: string;
  label?: string;
  value: unknown;
  disabled?: boolean;
  onCommit: (next: unknown) => void;
}> = ({ id, label, value, disabled = false, onCommit }) => {
  if (!value || typeof value !== "object") {
    return (
      <StringInput
        id={id}
        label={label}
        value={String(value ?? "")}
        disabled={disabled}
        onCommit={onCommit}
      />
    );
  }
  const obj = value as Record<string, unknown>;
  const entries = Object.entries(obj);
  return (
    <div id={id} className="struct-subbox">
      <div className="subbox-head">
        <span className="subbox-title">{label || "结构"}</span>
        <span className="subbox-sub">{entries.length} 字段</span>
      </div>
      <div className="subbox-body">
        {entries.map(([k, v]) => {
          const updateKey = (nextVal: unknown) => onCommit({ ...obj, [k]: nextVal });
          return (
            <div key={k} className="prop-row">
              <div className="prop-label-cell">
                <span className="prop-label-text">{k}</span>
              </div>
              <div className="prop-control-main">
                {typeof v === "boolean" ? (
                  <ToggleSwitch checked={v} disabled={disabled} onChange={updateKey} />
                ) : typeof v === "number" ? (
                  <DragNumberInput value={v} disabled={disabled} onCommit={updateKey} />
                ) : Array.isArray(v) && v.length >= 2 && v.length <= 4 && v.every((x) => typeof x === "number") ? (
                  <VectorInput value={v as number[]} disabled={disabled} onCommit={updateKey} />
                ) : (
                  <StringInput
                    value={typeof v === "string" ? v : JSON.stringify(v ?? "")}
                    disabled={disabled}
                    onCommit={(s) => updateKey(s)}
                  />
                )}
              </div>
            </div>
          );
        })}
      </div>
    </div>
  );
};

/* -------------------------------------------------------------------------- */
/*  4. Quaternion (Euler° ↔ XYZW + Normalize)                                 */
/* -------------------------------------------------------------------------- */

function normalizeQuat(q: [number, number, number, number]): [number, number, number, number] {
  const len = Math.hypot(q[0], q[1], q[2], q[3]);
  if (len < 1e-6) return [0, 0, 0, 1];
  return [
    Number((q[0] / len).toFixed(5)),
    Number((q[1] / len).toFixed(5)),
    Number((q[2] / len).toFixed(5)),
    Number((q[3] / len).toFixed(5)),
  ];
}

function quatToEulerDeg(q: [number, number, number, number]): [number, number, number] {
  const [x, y, z, w] = normalizeQuat(q);
  const sinrCosp = 2 * (w * x + y * z);
  const cosrCosp = 1 - 2 * (x * x + y * y);
  const roll = Math.atan2(sinrCosp, cosrCosp);

  const sinp = 2 * (w * y - z * x);
  const pitch = Math.abs(sinp) >= 1 ? Math.sign(sinp) * (Math.PI / 2) : Math.asin(sinp);

  const sinyCosp = 2 * (w * z + x * y);
  const cosyCosp = 1 - 2 * (y * y + z * z);
  const yaw = Math.atan2(sinyCosp, cosyCosp);

  return [
    Number((roll * RAD_TO_DEG).toFixed(2)),
    Number((pitch * RAD_TO_DEG).toFixed(2)),
    Number((yaw * RAD_TO_DEG).toFixed(2)),
  ];
}

function eulerDegToQuat(e: [number, number, number]): [number, number, number, number] {
  const hx = (e[0] * DEG_TO_RAD) / 2;
  const hy = (e[1] * DEG_TO_RAD) / 2;
  const hz = (e[2] * DEG_TO_RAD) / 2;
  const cx = Math.cos(hx), sx = Math.sin(hx);
  const cy = Math.cos(hy), sy = Math.sin(hy);
  const cz = Math.cos(hz), sz = Math.sin(hz);
  return normalizeQuat([
    sx * cy * cz - cx * sy * sz,
    cx * sy * cz + sx * cy * sz,
    cx * cy * sz - sx * sy * cz,
    cx * cy * cz + sx * sy * sz,
  ]);
}

export const QuaternionInput: React.FC<{
  id?: string;
  label?: string;
  value: unknown;
  disabled?: boolean;
  onPreview?: (next: [number, number, number, number]) => void;
  onCommit: (next: [number, number, number, number]) => void;
  onCancel?: () => void;
}> = ({ id, label, value, disabled = false, onPreview, onCommit, onCancel }) => {
  const [mode, setMode] = useState<"euler" | "xyzw">("euler");
  const q: [number, number, number, number] =
    Array.isArray(value) && value.length >= 4
      ? [Number(value[0] ?? 0), Number(value[1] ?? 0), Number(value[2] ?? 0), Number(value[3] ?? 1)]
      : [0, 0, 0, 1];
  const len = Math.hypot(q[0], q[1], q[2], q[3]);
  const needsNormalize = Math.abs(len - 1) > 0.01;

  return (
    <div id={id} className="quat-input-wrap">
      <div className="quat-head">
        <div className="color-mode-switch" role="group" aria-label="四元数编辑模式">
          <button
            type="button"
            className={`color-mode-btn${mode === "euler" ? " active" : ""}`}
            onClick={() => setMode("euler")}
          >
            欧拉角 °
          </button>
          <button
            type="button"
            className={`color-mode-btn${mode === "xyzw" ? " active" : ""}`}
            onClick={() => setMode("xyzw")}
          >
            XYZW
          </button>
        </div>
        {needsNormalize && (
          <Button
            size="sm"
            variant="ghost"
            disabled={disabled}
            title={`当前模长 ${len.toFixed(3)}，点击单位化`}
            onClick={() => onCommit(normalizeQuat(q))}
          >
            <Badge tone="warn">|q|={len.toFixed(2)}</Badge>
            <span>单位化</span>
          </Button>
        )}
      </div>
      {mode === "euler" ? (
        <VectorInput
          idPrefix={id}
          label={label}
          value={quatToEulerDeg(q)}
          step={0.5}
          speed={1}
          disabled={disabled}
          onPreview={onPreview ? (v) => onPreview(eulerDegToQuat([v[0] ?? 0, v[1] ?? 0, v[2] ?? 0])) : undefined}
          onCommit={(v) => onCommit(eulerDegToQuat([v[0] ?? 0, v[1] ?? 0, v[2] ?? 0]))}
          onCancel={onCancel}
        />
      ) : (
        <VectorInput
          idPrefix={id}
          label={label}
          value={q}
          step={0.01}
          speed={0.01}
          disabled={disabled}
          onPreview={onPreview ? (v) => onPreview([v[0] ?? 0, v[1] ?? 0, v[2] ?? 0, v[3] ?? 1]) : undefined}
          onCommit={(v) => onCommit(normalizeQuat([v[0] ?? 0, v[1] ?? 0, v[2] ?? 0, v[3] ?? 1]))}
          onCancel={onCancel}
        />
      )}
    </div>
  );
};

/* -------------------------------------------------------------------------- */
/*  5. Matrix 4x4 (Collapsible Summary + 4x4 Grid + Identity/Transpose)       */
/* -------------------------------------------------------------------------- */

const IDENTITY_MAT4 = [1, 0, 0, 0, 0, 1, 0, 0, 0, 0, 1, 0, 0, 0, 0, 1];

function parseMat4(value: unknown): number[] {
  if (Array.isArray(value) && value.length === 16) {
    return value.map((v) => (Number.isFinite(Number(v)) ? Number(v) : 0));
  }
  return [...IDENTITY_MAT4];
}

function isIdentityMat4(m: number[]): boolean {
  return m.every((v, i) => Math.abs(v - IDENTITY_MAT4[i]) < 1e-4);
}

export const Matrix4Input: React.FC<{
  id?: string;
  label?: string;
  value: unknown;
  disabled?: boolean;
  onCommit: (next: number[]) => void;
}> = ({ id, label, value, disabled = false, onCommit }) => {
  const [expanded, setExpanded] = useState(false);
  const m = parseMat4(value);
  const identity = isIdentityMat4(m);
  const summary = identity
    ? "Identity (4×4)"
    : `T(${m[12].toFixed(2)}, ${m[13].toFixed(2)}, ${m[14].toFixed(2)}) · 4×4`;

  const transpose = () => {
    const out = new Array<number>(16);
    for (let r = 0; r < 4; r++) {
      for (let c = 0; c < 4; c++) {
        out[r * 4 + c] = m[c * 4 + r];
      }
    }
    onCommit(out);
  };

  return (
    <div id={id} className="struct-subbox mat4-subbox">
      <div className="subbox-head">
        <button
          type="button"
          className="mat4-toggle-btn"
          aria-expanded={expanded}
          onClick={() => setExpanded((v) => !v)}
        >
          <Icon name={expanded ? "chevronDown" : "chevronRight"} size="sm" />
          <span className="subbox-title">{label || "Mat4"}</span>
          <span className="subbox-sub mono-num">{summary}</span>
        </button>
        {!disabled && (
          <div className="mat4-actions">
            <Button size="sm" variant="ghost" title="重置为单位矩阵" onClick={() => onCommit([...IDENTITY_MAT4])}>
              单位
            </Button>
            <Button size="sm" variant="ghost" title="转置矩阵" onClick={transpose}>
              转置
            </Button>
          </div>
        )}
      </div>
      {expanded && (
        <div className="mat4-grid">
          {m.map((cell, idx) => (
            <DragNumberInput
              key={idx}
              value={cell}
              step={0.01}
              speed={0.02}
              precision={3}
              disabled={disabled}
              label={`M[${Math.floor(idx / 4)},${idx % 4}]`}
              onCommit={(n) => {
                const next = [...m];
                next[idx] = n;
                onCommit(next);
              }}
            />
          ))}
        </div>
      )}
    </div>
  );
};
