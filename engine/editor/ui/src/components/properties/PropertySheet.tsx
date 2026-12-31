import React, { useState } from "react";
import { Icon } from "@/components/Icon";
import { OptionalFieldWrapper } from "./AdvancedInputs";
import { RichTooltip } from "./RichTooltip";
import {
  defaultValueForOptionalField,
  evalPropertyVisibleIf,
  filterPropertySections,
  groupPropertyFields,
  type PropertyFieldSpec,
  type PropertySource,
} from "@/core/propertySchema";
import {
  propertyWidgetRegistry,
  type CustomizationContext,
  type InspectorCustomization,
  type PropertyWidgetContext,
} from "@/core/propertyRegistry";

export type PropertyRowLayoutClass = "stack-narrow" | "stack-xs" | "vec3-row";

export interface PropertyRowProps {
  label: string;
  labelExtra?: React.ReactNode;
  /** Extra micro actions placed in the tail slot (lifts to Row 1 right side on narrow stack). */
  tailExtra?: React.ReactNode;
  compactLabel?: boolean;
  /** §3.4 responsive stacking class for narrow panels. */
  rowClass?: PropertyRowLayoutClass;
  /** Show unit suffix beside the label text (e.g. Transform m / °). */
  showLabelUnit?: boolean;
  fieldKey?: string;
  typeLabel?: string;
  description?: string;
  rangeText?: string;
  unit?: string;
  shortcutHint?: string;
  showDescription?: boolean;
  fullWidth?: boolean;
  inactive?: boolean;
  overridden?: boolean;
  canToggleOverride?: boolean;
  onToggleOverride?: (next: boolean) => void;
  onReset?: () => void;
  reserveResetSlot?: boolean;
  resetLabel?: string;
  requiredMissing?: boolean;
  lockedReason?: string;
  metaBadges?: string[];
  diagnostic?: {
    level: "info" | "warn" | "error";
    message: string;
    actionLabel?: string;
    onAction?: () => void;
  };
  children: React.ReactNode;
}

export const PropertyRow: React.FC<PropertyRowProps> = ({
  label,
  labelExtra,
  tailExtra,
  compactLabel = false,
  rowClass,
  showLabelUnit = false,
  fieldKey,
  typeLabel,
  description,
  rangeText,
  unit,
  shortcutHint,
  showDescription = false,
  fullWidth = false,
  inactive = false,
  overridden = false,
  canToggleOverride = false,
  onToggleOverride,
  onReset,
  reserveResetSlot = false,
  resetLabel = "恢复默认值",
  requiredMissing = false,
  lockedReason,
  metaBadges,
  diagnostic,
  children,
}) => {
  const wrapClass = [
    "prop-row-wrap",
    overridden && "overridden",
    inactive && "inactive",
    requiredMissing && "missing",
  ]
    .filter(Boolean)
    .join(" ");

  const hasTail = Boolean(tailExtra || (overridden && onReset) || reserveResetSlot);

  const labelEl = (
    <div className="prop-label-cell">
      {canToggleOverride && onToggleOverride && (
        <input
          type="checkbox"
          className="prop-override-check"
          checked={overridden}
          title={overridden ? "已覆写（取消勾选恢复继承）" : "继承中（勾选以覆写）"}
          onChange={(e) => onToggleOverride(e.target.checked)}
        />
      )}
      <RichTooltip
        title={label}
        fieldKey={fieldKey}
        typeLabel={typeLabel}
        description={description}
        rangeText={rangeText}
        unit={unit}
        shortcutHint={shortcutHint}
      >
        <span
          className={`prop-label-text${description ? " has-tip" : ""}`}
          tabIndex={description ? 0 : undefined}
        >
          {label}
        </span>
      </RichTooltip>
      {showLabelUnit && unit && <span className="prop-label-unit">({unit})</span>}
      {requiredMissing && (
        <span className="prop-req-star" title="必填参数，尚未指定值">
          *
        </span>
      )}
      {lockedReason && (
        <span className="prop-lock-icon" title={lockedReason}>
          <Icon name="lock" size="sm" />
        </span>
      )}
      {labelExtra}
    </div>
  );

  const rowClasses = [
    "prop-row",
    fullWidth && "full-width",
    compactLabel && !fullWidth && "compact-label",
    !fullWidth && rowClass,
  ]
    .filter(Boolean)
    .join(" ");

  return (
    <div className={wrapClass} data-field={fieldKey}>
      <div className={rowClasses}>
        {labelEl}
        <div className="prop-control-main">{children}</div>
        {hasTail && (
          <div className="prop-row-tail">
            {tailExtra}
            {overridden && onReset ? (
              <button
                type="button"
                className="prop-reset-btn"
                aria-label={`重置 ${label}`}
                title={resetLabel}
                onClick={onReset}
              >
                <Icon name="reset" size="sm" />
              </button>
            ) : reserveResetSlot ? (
              <span className="prop-reset-placeholder" aria-hidden="true" />
            ) : null}
          </div>
        )}
      </div>
      {showDescription && description && <div className="prop-inline-desc">{description}</div>}
      {metaBadges && metaBadges.length > 0 && (
        <div className="prop-badges-row">
          {metaBadges.map((b, i) => (
            <span key={i} className="prop-meta-badge">
              {b}
            </span>
          ))}
        </div>
      )}
      {diagnostic && (
        <div className={`prop-diagnostic ${diagnostic.level}`} role="alert">
          <span>{diagnostic.message}</span>
          {diagnostic.actionLabel && diagnostic.onAction && (
            <button type="button" className="btn xs" onClick={diagnostic.onAction}>
              {diagnostic.actionLabel}
            </button>
          )}
        </div>
      )}
    </div>
  );
};

const PropertyGroup: React.FC<{
  name: string;
  defaultCollapsed?: boolean;
  forceExpanded?: boolean;
  hideHeader?: boolean;
  children: React.ReactNode;
}> = ({ name, defaultCollapsed = false, forceExpanded = false, hideHeader = false, children }) => {
  const [collapsed, setCollapsed] = useState(defaultCollapsed);
  const isCollapsed = forceExpanded ? false : collapsed;
  if (hideHeader) return <div className="prop-group-body">{children}</div>;
  return (
    <div className="prop-group">
      <button
        type="button"
        className="prop-group-head"
        aria-expanded={!isCollapsed}
        onClick={() => setCollapsed((v) => !v)}
      >
        <Icon name={isCollapsed ? "chevronRight" : "chevronDown"} size="sm" />
        <span>{name}</span>
      </button>
      {!isCollapsed && <div className="prop-group-body">{children}</div>}
    </div>
  );
};

export interface PropertySheetProps {
  source: PropertySource;
  targetKey: string;
  entityId?: number;
  componentLabel?: string;
  fields: PropertyFieldSpec[];
  values: Record<string, unknown>;
  visibleContext?: Record<string, unknown>;
  searchQuery?: string;
  showDescriptions?: boolean;
  disabled?: boolean;
  customization?: InspectorCustomization;
  hideSingleDefaultGroupHeader?: boolean;
  onPreview?: (field: PropertyFieldSpec, next: unknown) => void;
  onCommit: (field: PropertyFieldSpec, next: unknown) => void;
  onCancel?: (field: PropertyFieldSpec) => void;
  onResetField?: (field: PropertyFieldSpec) => void;
  onToggleOverride?: (field: PropertyFieldSpec, next: boolean) => void;
  onDiagnosticAction?: (field: PropertyFieldSpec, actionId: string) => void;
}

function formatRange(field: PropertyFieldSpec): string | undefined {
  if (field.min !== undefined && field.max !== undefined) return `${field.min} ~ ${field.max}`;
  if (field.min !== undefined) return `≥ ${field.min}`;
  if (field.max !== undefined) return `≤ ${field.max}`;
  return undefined;
}

function shortcutForWidget(widget: string): string | undefined {
  if (widget === "slider" || widget === "drag" || widget === "angle" || widget === "vector" || widget === "quat") {
    return "拖动微调 · Shift 0.1× · Alt 10× · Esc 取消";
  }
  if (widget === "int") return "拖动/滚轮/↑↓ 步进 · Shift ±10";
  if (widget === "asset_ref") return "点击搜索 · 支持资源浏览器拖放";
  if (widget === "entity_ref") return "点击搜索 · 支持场景层级拖放";
  return undefined;
}

function rowLayoutForWidget(widget: string): PropertyRowLayoutClass | undefined {
  if (widget === "vector" || widget === "quat") return "vec3-row";
  if (
    widget === "slider" ||
    widget === "angle" ||
    widget === "asset_ref" ||
    widget === "entity_ref" ||
    widget === "segmented" ||
    widget === "array"
  ) {
    return "stack-narrow";
  }
  if (
    widget === "select" ||
    widget === "bitflags" ||
    widget === "color" ||
    widget === "color_hdr" ||
    widget === "text"
  ) {
    return "stack-xs";
  }
  return undefined;
}

export const PropertySheet: React.FC<PropertySheetProps> = ({
  source,
  targetKey,
  entityId,
  componentLabel = "",
  fields,
  values,
  visibleContext,
  searchQuery = "",
  showDescriptions = false,
  disabled = false,
  customization,
  hideSingleDefaultGroupHeader = true,
  onPreview,
  onCommit,
  onCancel,
  onResetField,
  onToggleOverride,
  onDiagnosticAction,
}) => {
  const ctxValues = visibleContext ?? values;
  const hiddenSet = new Set(customization?.hiddenFields ?? []);
  const fullWidthSet = new Set(customization?.fullWidthFields ?? []);

  const visibleFields = fields.filter((f) => {
    if (f.hidden || hiddenSet.has(f.name)) return false;
    if (f.source !== "material" && f.visibleIf && !evalPropertyVisibleIf(f.visibleIf, ctxValues)) {
      return false;
    }
    return true;
  });

  const sectionsAll = groupPropertyFields(visibleFields);
  const { sections } = filterPropertySections(sectionsAll, searchQuery, componentLabel, targetKey);
  const searching = searchQuery.trim().length > 0;

  const customCtx: CustomizationContext = {
    source,
    targetKey,
    entityId,
    data: values,
    fields: visibleFields,
    searchQuery,
    showDescriptions,
    disabled,
  };

  if (customization?.customBody) {
    return <>{customization.customBody(customCtx)}</>;
  }

  const singleDefaultGroup =
    hideSingleDefaultGroupHeader && sections.length === 1 && sections[0].name === "属性";

  return (
    <>
      {sections.map((sec) => {
        const groupHasReset =
          Boolean(onResetField) && sec.fields.some((f) => f.overrideState?.overridden);
        return (
          <PropertyGroup
            key={sec.name}
            name={sec.name}
            forceExpanded={searching}
            hideHeader={singleDefaultGroup}
          >
            {sec.fields.map((field) => {
              const val = field.value !== undefined ? field.value : values[field.name];
              const fieldDisabled = Boolean(disabled || field.readOnly || field.lockedReason);

              const makeWidgetCtx = (effectiveValue: unknown): PropertyWidgetContext => ({
                field,
                value: effectiveValue,
                disabled: fieldDisabled,
                showDescriptions,
                allValues: values,
                onPreview: onPreview ? (next) => onPreview(field, next) : undefined,
                onCommit: (next) => onCommit(field, next),
                onCancel: onCancel ? () => onCancel(field) : undefined,
                onDiagnosticAction: onDiagnosticAction
                  ? (actionId) => onDiagnosticAction(field, actionId)
                  : undefined,
              });

              const customDrawer = customization?.fieldDrawers?.[field.name];
              const renderBaseWidget = (effectiveValue: unknown) => {
                const wCtx = makeWidgetCtx(effectiveValue);
                return (
                  propertyWidgetRegistry.resolveWidget(field)?.(wCtx) ?? (
                    <span className="ins-kv-muted">{String(effectiveValue ?? "")}</span>
                  )
                );
              };

              const renderedControl = customDrawer ? (
                customDrawer({ ...makeWidgetCtx(val), customizationCtx: customCtx })
              ) : field.optional ? (
                <OptionalFieldWrapper
                  id={field.domId}
                  label={field.label}
                  value={val}
                  defaultValue={defaultValueForOptionalField(field)}
                  disabled={fieldDisabled}
                  onCommit={(next) => onCommit(field, next)}
                  renderInner={(presentVal) => renderBaseWidget(presentVal)}
                />
              ) : (
                renderBaseWidget(val)
              );

              const isFullWidth =
                fullWidthSet.has(field.name) ||
                field.widget === "mix_vec" ||
                field.widget === "multiline" ||
                field.widget === "bounds_aabb" ||
                field.widget === "bounds_sphere" ||
                field.widget === "struct" ||
                field.widget === "mat4";

              return (
                <PropertyRow
                  key={field.id}
                  label={field.label}
                  fieldKey={field.name}
                  typeLabel={field.rawKind || field.valueKind}
                  description={field.tooltip}
                  rangeText={formatRange(field)}
                  unit={field.unit}
                  shortcutHint={shortcutForWidget(field.widget)}
                  showDescription={showDescriptions}
                  fullWidth={isFullWidth}
                  rowClass={rowLayoutForWidget(field.widget)}
                  inactive={field.active === false}
                  overridden={field.overrideState?.overridden}
                  canToggleOverride={field.overrideState?.canToggle}
                  onToggleOverride={
                    onToggleOverride ? (next) => onToggleOverride(field, next) : undefined
                  }
                  onReset={onResetField ? () => onResetField(field) : undefined}
                  reserveResetSlot={groupHasReset && !isFullWidth}
                  resetLabel={field.overrideState?.resetLabel}
                  requiredMissing={field.overrideState?.isRequiredMissing}
                  lockedReason={field.lockedReason}
                  metaBadges={field.metaBadges}
                  diagnostic={
                    field.diagnostic
                      ? {
                          level: field.diagnostic.level,
                          message: field.diagnostic.message,
                          actionLabel: field.diagnostic.actionLabel,
                          onAction:
                            field.diagnostic.actionId && onDiagnosticAction
                              ? () => onDiagnosticAction(field, field.diagnostic!.actionId!)
                              : undefined,
                        }
                      : undefined
                  }
                >
                  {renderedControl}
                </PropertyRow>
              );
            })}
          </PropertyGroup>
        );
      })}
      {customization?.extraSections?.(customCtx)}
    </>
  );
};
