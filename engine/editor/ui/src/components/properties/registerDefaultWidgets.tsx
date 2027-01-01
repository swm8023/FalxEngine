import React from "react";
import { propertyWidgetRegistry } from "@/core/propertyRegistry";
import { DragNumberInput } from "./DragNumberInput";
import { SliderInput } from "./SliderInput";
import { VectorInput } from "./VectorInput";
import { ColorInput } from "./ColorInput";
import {
  BitflagsInput,
  SegmentedControl,
  SelectInput,
  StringInput,
  ToggleSwitch,
} from "./SelectAndFlags";
import { AssetRefInput } from "./AssetRefInput";
import { EntityRefInput, type EntityRefValue } from "./EntityRefInput";
import {
  ArrayFieldInput,
  BoundsAabbInput,
  BoundsSphereInput,
  Matrix4Input,
  QuaternionInput,
  StructGroupInput,
} from "./AdvancedInputs";

const RAD_TO_DEG = 180 / Math.PI;
const DEG_TO_RAD = Math.PI / 180;

let registered = false;

export function registerDefaultPropertyWidgets(): void {
  if (registered) return;
  registered = true;

  propertyWidgetRegistry.registerWidget("drag", ({ field, value, disabled, onPreview, onCommit, onCancel }) => (
    <DragNumberInput
      id={field.domId}
      label={field.label}
      value={Number(value ?? 0)}
      min={field.min}
      max={field.max}
      step={field.step}
      speed={field.speed}
      unit={field.unit}
      disabled={disabled}
      onPreview={onPreview}
      onCommit={onCommit}
      onCancel={onCancel}
    />
  ));

  propertyWidgetRegistry.registerWidget("int", ({ field, value, disabled, onPreview, onCommit, onCancel }) => {
    const n = Math.round(Number(value ?? 0));
    if (field.min !== undefined && field.max !== undefined) {
      return (
        <SliderInput
          id={field.domId}
          label={field.label}
          value={n}
          integer
          min={field.min}
          max={field.max}
          step={field.step ?? 1}
          unit={field.unit}
          disabled={disabled}
          onPreview={onPreview}
          onCommit={onCommit}
          onCancel={onCancel}
        />
      );
    }
    return (
      <DragNumberInput
        id={field.domId}
        label={field.label}
        value={n}
        integer
        min={field.min}
        max={field.max}
        step={field.step ?? 1}
        speed={field.speed ?? 0.3}
        unit={field.unit}
        disabled={disabled}
        onPreview={onPreview}
        onCommit={onCommit}
        onCancel={onCancel}
      />
    );
  });

  propertyWidgetRegistry.registerWidget("slider", ({ field, value, disabled, onPreview, onCommit, onCancel }) => {
    const isInt = field.valueKind === "int";
    const min = field.min ?? 0;
    const max = field.max ?? 1;
    return (
      <SliderInput
        id={field.domId}
        label={field.label}
        value={Number(value ?? min)}
        integer={isInt}
        min={min}
        max={max}
        step={field.step}
        logarithmic={field.logarithmic}
        unit={field.unit}
        disabled={disabled}
        onPreview={onPreview}
        onCommit={onCommit}
        onCancel={onCancel}
      />
    );
  });

  propertyWidgetRegistry.registerWidget("angle", ({ field, value, disabled, onPreview, onCommit, onCancel }) => {
    const degVal = Number(((Number(value ?? 0) * RAD_TO_DEG)).toFixed(3));
    const minDeg = field.min !== undefined ? Number((field.min * RAD_TO_DEG).toFixed(3)) : undefined;
    const maxDeg = field.max !== undefined ? Number((field.max * RAD_TO_DEG).toFixed(3)) : undefined;
    if (minDeg !== undefined && maxDeg !== undefined) {
      return (
        <SliderInput
          id={field.domId}
          label={field.label}
          value={degVal}
          min={minDeg}
          max={maxDeg}
          step={field.step ?? 0.1}
          unit={field.unit || "°"}
          disabled={disabled}
          onPreview={onPreview ? (d) => onPreview(d * DEG_TO_RAD) : undefined}
          onCommit={(d) => onCommit(d * DEG_TO_RAD)}
          onCancel={onCancel}
        />
      );
    }
    return (
      <DragNumberInput
        id={field.domId}
        label={field.label}
        value={degVal}
        step={field.step ?? 0.5}
        speed={field.speed ?? 1}
        unit={field.unit || "°"}
        disabled={disabled}
        onPreview={onPreview ? (d) => onPreview(d * DEG_TO_RAD) : undefined}
        onCommit={(d) => onCommit(d * DEG_TO_RAD)}
        onCancel={onCancel}
      />
    );
  });

  propertyWidgetRegistry.registerWidget("vector", ({ field, value, disabled, onPreview, onCommit, onCancel }) => {
    const dim = field.valueKind === "vec2" ? 2 : field.valueKind === "vec4" ? 4 : 3;
    const arr = Array.isArray(value) ? value.map(Number) : Array.from({ length: dim }, () => 0);
    return (
      <VectorInput
        idPrefix={field.domId}
        label={field.label}
        value={arr}
        step={field.step}
        speed={field.speed ?? 0.05}
        min={field.min}
        max={field.max}
        unit={field.unit}
        disabled={disabled}
        onPreview={onPreview}
        onCommit={onCommit}
        onCancel={onCancel}
      />
    );
  });

  const renderColor = (hdrDefault: boolean) =>
    ({ field, value, disabled, onPreview, onCommit, onCancel }: Parameters<NonNullable<ReturnType<typeof propertyWidgetRegistry.resolveWidget>>>[0]) => {
      const arr = Array.isArray(value) ? value.map(Number) : [1, 1, 1];
      return (
        <ColorInput
          id={field.domId}
          label={field.label}
          value={arr}
          hasAlpha={arr.length >= 4 || field.rawKind?.includes("4")}
          hdr={Boolean(field.hdr || hdrDefault)}
          disabled={disabled}
          onPreview={onPreview}
          onCommit={onCommit}
          onCancel={onCancel}
        />
      );
    };
  propertyWidgetRegistry.registerWidget("color", renderColor(false));
  propertyWidgetRegistry.registerWidget("color_hdr", renderColor(true));

  propertyWidgetRegistry.registerWidget("toggle", ({ field, value, disabled, onCommit }) => (
    <ToggleSwitch
      id={field.domId}
      label={field.label}
      checked={Boolean(value)}
      disabled={disabled}
      onChange={onCommit}
    />
  ));

  propertyWidgetRegistry.registerWidget("segmented", ({ field, value, disabled, onCommit }) => (
    <SegmentedControl
      id={field.domId}
      label={field.label}
      value={value as string | number}
      choices={field.choices ?? []}
      disabled={disabled}
      onChange={onCommit}
    />
  ));

  propertyWidgetRegistry.registerWidget("select", ({ field, value, disabled, onCommit }) => (
    <SelectInput
      id={field.domId}
      label={field.label}
      value={value as string | number}
      choices={field.choices ?? []}
      disabled={disabled}
      onChange={onCommit}
    />
  ));

  propertyWidgetRegistry.registerWidget("bitflags", ({ field, value, disabled, onCommit }) => (
    <BitflagsInput
      id={field.domId}
      label={field.label}
      value={Number(value ?? 0)}
      flags={field.flags ?? []}
      disabled={disabled}
      onChange={onCommit}
    />
  ));

  propertyWidgetRegistry.registerWidget("channel_mask", ({ field, value, disabled, onCommit }) => (
    <BitflagsInput
      id={field.domId}
      label={field.label}
      value={Number(value ?? 0)}
      flags={field.flags?.length ? field.flags : ["R", "G", "B", "A"]}
      compactPills
      disabled={disabled}
      onChange={onCommit}
    />
  ));

  propertyWidgetRegistry.registerWidget("mix_vec", ({ field, value, disabled, onPreview, onCommit, onCancel }) => {
    const channels = field.mixChannels ?? [];
    const arr = Array.isArray(value) ? value.map(Number) : channels.map(() => 0);
    const axes = ["x", "y", "z", "w"] as const;
    return (
      <div className="struct-subbox mix-vec-stack">
        <div className="subbox-body">
          {channels.map((ch, idx) => {
            const val = arr[idx] ?? 0;
            const updateAt = (n: number) => arr.map((prev, i) => (i === idx ? n : prev));
            const hasBounds = ch.min != null && ch.max != null;
            return (
              <div key={idx} className={`prop-row${hasBounds ? " stack-narrow" : ""}`}>
                <div className="prop-label-cell">
                  <span className="prop-label-text">{ch.label}</span>
                </div>
                <div className="prop-control-main">
                  {hasBounds ? (
                    <SliderInput
                      id={field.domId ? `${field.domId}-${idx}` : undefined}
                      label={ch.label}
                      value={val}
                      min={ch.min!}
                      max={ch.max!}
                      disabled={disabled}
                      onPreview={onPreview ? (n) => onPreview(updateAt(n)) : undefined}
                      onCommit={(n) => onCommit(updateAt(n))}
                      onCancel={onCancel}
                    />
                  ) : (
                    <DragNumberInput
                      id={field.domId ? `${field.domId}-${idx}` : undefined}
                      axis={axes[idx] ?? String(idx)}
                      label={ch.label}
                      value={val}
                      step={0.01}
                      speed={0.02}
                      disabled={disabled}
                      onPreview={onPreview ? (n) => onPreview(updateAt(n)) : undefined}
                      onCommit={(n) => onCommit(updateAt(n))}
                      onCancel={onCancel}
                    />
                  )}
                </div>
              </div>
            );
          })}
        </div>
      </div>
    );
  });

  propertyWidgetRegistry.registerWidget("asset_ref", ({ field, value, disabled, onCommit }) => {
    const isWrapped = field.source === "behavior";
    const currentUid = isWrapped
      ? ((value as { asset?: string } | null | undefined)?.asset ?? null)
      : ((value as string | null | undefined) ?? null);
    const fallbackText =
      typeof field.sourceMeta?.fallbackLabel === "string"
        ? `默认回退 (${field.sourceMeta.fallbackLabel})`
        : field.nullable
        ? "无 / 使用默认"
        : "未选择资产";
    const textureDim =
      typeof field.sourceMeta?.textureDim === "string"
        ? (field.sourceMeta.textureDim as "d2" | "d2_array" | "cube" | "d3")
        : undefined;
    return (
      <AssetRefInput
        id={field.domId}
        label={field.label}
        value={currentUid}
        assetKind={field.assetKind ?? ""}
        textureDim={textureDim}
        nullable={Boolean(field.nullable || isWrapped)}
        disabled={disabled}
        emptyLabel={fallbackText}
        onChange={(uid) => {
          if (isWrapped) onCommit(uid ? { asset: uid } : undefined);
          else onCommit(uid);
        }}
      />
    );
  });

  propertyWidgetRegistry.registerWidget("entity_ref", ({ field, value, disabled, onCommit }) => {
    const kind = field.valueKind;
    const reqKey =
      kind.startsWith("component(") && kind.endsWith(")")
        ? "falx." +
          kind
            .slice(10, -1)
            .replace(/[A-Z]/g, (c, i) => (i ? "_" : "") + c.toLowerCase())
        : "";
    const reqLabel =
      kind.startsWith("component(") && kind.endsWith(")") ? kind.slice(10, -1) : undefined;
    return (
      <EntityRefInput
        id={field.domId}
        label={field.label}
        value={value as EntityRefValue | undefined}
        requiredComponentKey={reqKey}
        requiredComponentLabel={reqLabel}
        disabled={disabled}
        onChange={onCommit}
      />
    );
  });

  propertyWidgetRegistry.registerWidget("array", ({ field, value, disabled, onCommit }) => (
    <ArrayFieldInput
      id={field.domId}
      label={field.label}
      value={Array.isArray(value) ? value : []}
      elementKind={field.elementKind}
      disabled={disabled}
      onCommit={onCommit}
    />
  ));

  propertyWidgetRegistry.registerWidget("bounds_aabb", ({ field, value, disabled, onPreview, onCommit, onCancel }) => (
    <BoundsAabbInput
      id={field.domId}
      label={field.label}
      value={value}
      disabled={disabled}
      onPreview={onPreview}
      onCommit={onCommit}
      onCancel={onCancel}
    />
  ));

  propertyWidgetRegistry.registerWidget("bounds_sphere", ({ field, value, disabled, onPreview, onCommit, onCancel }) => (
    <BoundsSphereInput
      id={field.domId}
      label={field.label}
      value={value}
      disabled={disabled}
      onPreview={onPreview}
      onCommit={onCommit}
      onCancel={onCancel}
    />
  ));

  propertyWidgetRegistry.registerWidget("struct", ({ field, value, disabled, onCommit }) => (
    <StructGroupInput
      id={field.domId}
      label={field.label}
      value={value}
      disabled={disabled}
      onCommit={onCommit}
    />
  ));

  propertyWidgetRegistry.registerWidget("quat", ({ field, value, disabled, onPreview, onCommit, onCancel }) => (
    <QuaternionInput
      id={field.domId}
      label={field.label}
      value={value}
      disabled={disabled}
      onPreview={onPreview}
      onCommit={onCommit}
      onCancel={onCancel}
    />
  ));

  propertyWidgetRegistry.registerWidget("mat4", ({ field, value, disabled, onCommit }) => (
    <Matrix4Input
      id={field.domId}
      label={field.label}
      value={value}
      disabled={disabled}
      onCommit={onCommit}
    />
  ));

  propertyWidgetRegistry.registerWidget("text", ({ field, value, disabled, onCommit }) => (
    <StringInput
      id={field.domId}
      label={field.label}
      value={String(value ?? "")}
      disabled={disabled}
      onCommit={onCommit}
    />
  ));

  propertyWidgetRegistry.registerWidget("multiline", ({ field, value, disabled, onCommit }) => (
    <StringInput
      id={field.domId}
      label={field.label}
      value={String(value ?? "")}
      multiline
      disabled={disabled}
      onCommit={onCommit}
    />
  ));
}
