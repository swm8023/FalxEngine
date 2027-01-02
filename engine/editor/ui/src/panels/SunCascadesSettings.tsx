import React, { useState } from "react";
import { PropertyRow } from "@/components/properties/PropertySheet";
import { Input } from "@/components/ui/Input";
import "@/styles/renderSettings.css";

const counts = [1, 2, 4] as const;
export type SunCascadeCount = (typeof counts)[number];
export interface SunCascades {
  count: SunCascadeCount;
  distance: number;
  overlap: number;
}
export const DEFAULT_SUN_CASCADES: Readonly<SunCascades> = { count: 1, distance: 100, overlap: 0.1 };

export interface SunCascadesSettingsProps {
  value: Readonly<SunCascades>;
  /** Last successful draw of the main scene camera. Null until a result is available. */
  activeCount: 0 | SunCascadeCount | null;
  /** Change on project switch or external reset, even if the saved numbers match. */
  resetKey: string | number;
  disabled: boolean;
  onCommit: (next: SunCascades) => void;
}

type NumberProps = Pick<SunCascadesSettingsProps, "value" | "disabled" | "onCommit"> & {
  field: "distance" | "overlap";
};

function CascadeNumber({ field, value, disabled, onCommit }: NumberProps) {
  const [draft, setDraft] = useState<string | null>(null);
  const distance = field === "distance";
  const label = distance ? "覆盖距离" : "过渡比例";
  const n = draft === null ? value[field] : draft === "" ? NaN : Number(draft);
  // Check the renderer's distance precision while keeping the original number for the editor.
  const checked = distance ? Math.fround(n) : n;
  const invalid = !Number.isFinite(checked) || (distance ? checked <= 0 : checked < 0 || checked > 0.5);
  const hint = distance ? "沿相机朝向的覆盖距离，单位为米。" : "每级末端用于过渡的比例，最后一级淡出阴影。";
  const error = distance ? "请输入大于 0 且在单精度范围内的距离。" : "过渡比例须在 0 到 0.5 之间，含两端。";

  return (
    <PropertyRow label={label} fieldKey={`sun_cascades.${field}`} description={hint}
      unit={distance ? "m" : undefined} showLabelUnit inactive={disabled}
      diagnostic={invalid ? { level: "error", message: error } : undefined}>
      <Input type="number" mono aria-label={distance ? "覆盖距离（米）" : label} title={hint}
        style={{ width: "100%" }} step="any" min={0} max={distance ? undefined : 0.5}
        disabled={disabled} invalid={invalid} value={draft ?? value[field]}
        onChange={e => setDraft(e.currentTarget.value)}
        onKeyDown={e => {
          if (e.nativeEvent.isComposing || (e.key !== "Enter" && e.key !== "Escape")) return;
          e.preventDefault();
          e.stopPropagation();
          if (e.key === "Escape") setDraft(null);
          else e.currentTarget.blur();
        }}
        onBlur={() => {
          setDraft(null);
          if (!disabled && !invalid && n !== value[field]) onCommit({ ...value, [field]: n });
        }}
      />
    </PropertyRow>
  );
}

export function SunCascadesSettings({ value, activeCount, resetKey, disabled, onCommit }: SunCascadesSettingsProps) {
  const status = activeCount == null ? "暂无绘制结果"
    : activeCount === 0 ? "无方向光阴影"
    : activeCount < value.count ? `实际 ${activeCount} 级（请求 ${value.count} 级，已回退）`
    : `实际 ${activeCount} 级`;

  return (
    <section className="pp-pipeline" aria-label="方向光级联阴影">
      <PropertyRow label="方向光阴影" fieldKey="sun_cascades.count" description="多级阴影可设置覆盖距离和过渡比例。">
        <select aria-label="方向光阴影级数" style={{ width: "100%" }} disabled={disabled}
          value={value.count} onChange={e => {
            const count = counts.find(c => c === Number(e.currentTarget.value));
            if (!disabled && count && count !== value.count) onCommit({ ...value, count });
          }}>
          {counts.map(count => <option key={count} value={count}>{count} 级</option>)}
        </select>
      </PropertyRow>
      {(["distance", "overlap"] as const).map(field => (
        <CascadeNumber key={`${resetKey}:${disabled}:${value.count}:${field}:${value[field]}`}
          field={field} value={value} disabled={disabled || value.count === 1} onCommit={onCommit} />
      ))}
      <div className="pp-pipeline-hint" role="status">主场景相机上次绘制 · {status}</div>
    </section>
  );
}
