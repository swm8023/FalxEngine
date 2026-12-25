/**
 * Two-Level Extensible Inspector Registries:
 *   1. PropertyWidgetRegistry (Unity PropertyDrawer equivalent): register once, works across Component / Behavior / Material.
 *   2. CustomizationRegistry (Unreal IDetailCustomization equivalent): field overrides, extra sections, or custom bodies per (source, targetKey).
 *
 * Zero runtime React imports so unit tests execute directly under `node --test`.
 */
import type { ReactNode } from "react";
import { resolveWidgetKey, type PropertyFieldSpec, type PropertySource } from "./propertySchema.ts";

export interface PropertyWidgetContext {
  field: PropertyFieldSpec;
  value: unknown;
  disabled?: boolean;
  showDescriptions?: boolean;
  onPreview?: (next: unknown) => void;
  onCommit: (next: unknown) => void;
  onCancel?: () => void;
  onDiagnosticAction?: (actionId: string) => void;
  /** Live sibling field values for coupled widgets or read-only lookups. */
  allValues: Record<string, unknown>;
}

export type PropertyWidgetRenderer = (ctx: PropertyWidgetContext) => ReactNode;

export interface PropertyWidgetRegistry {
  registerWidget: (key: string, renderer: PropertyWidgetRenderer) => void;
  hasWidget: (key: string) => boolean;
  resolveWidget: (field: PropertyFieldSpec) => PropertyWidgetRenderer | undefined;
  listWidgets: () => string[];
}

export function createPropertyWidgetRegistry(): PropertyWidgetRegistry {
  const widgets = new Map<string, PropertyWidgetRenderer>();
  return {
    registerWidget(key, renderer) {
      widgets.set(key, renderer);
    },
    hasWidget(key) {
      return widgets.has(key);
    },
    resolveWidget(field) {
      const resolved = resolveWidgetKey(field);
      return (
        widgets.get(resolved) ??
        widgets.get(field.valueKind) ??
        widgets.get("text")
      );
    },
    listWidgets() {
      return Array.from(widgets.keys()).sort();
    },
  };
}

export interface CustomizationContext {
  source: PropertySource;
  targetKey: string;
  entityId?: number;
  data: Record<string, unknown>;
  fields: PropertyFieldSpec[];
  searchQuery: string;
  showDescriptions: boolean;
  disabled?: boolean;
}

export interface InspectorCustomization {
  /** Override rendering of specific fields by field name (replaces default widget or full row). */
  fieldDrawers?: Record<
    string,
    (ctx: PropertyWidgetContext & { customizationCtx: CustomizationContext }) => ReactNode
  >;
  /** Render specific fields as full-width blocks instead of two-column rows. */
  fullWidthFields?: string[];
  /** Hide raw fields that are synthesized into a custom section or drawer. */
  hiddenFields?: string[];
  /** Optional extra buttons placed in the component card header. */
  headerActions?: (ctx: CustomizationContext) => ReactNode;
  /** Optional extra badge text in the component card header. */
  headerBadge?: (ctx: CustomizationContext) => string | undefined;
  /** Optional extra sections rendered below standard reflective groups. */
  extraSections?: (ctx: CustomizationContext) => ReactNode;
  /** Optional complete body replacement when a component needs bespoke layout. */
  customBody?: (ctx: CustomizationContext) => ReactNode;
}

export interface CustomizationRegistry {
  registerCustomization: (
    source: PropertySource,
    targetKey: string,
    customization: InspectorCustomization
  ) => void;
  getCustomization: (
    source: PropertySource,
    targetKey: string
  ) => InspectorCustomization | undefined;
  listCustomizations: () => string[];
}

export function createCustomizationRegistry(): CustomizationRegistry {
  const map = new Map<string, InspectorCustomization>();
  const makeKey = (source: PropertySource, targetKey: string) => `${source}:${targetKey}`;
  return {
    registerCustomization(source, targetKey, customization) {
      map.set(makeKey(source, targetKey), customization);
    },
    getCustomization(source, targetKey) {
      return map.get(makeKey(source, targetKey));
    },
    listCustomizations() {
      return Array.from(map.keys()).sort();
    },
  };
}

/** Shared singleton registries used by the editor workbench. */
export const propertyWidgetRegistry = createPropertyWidgetRegistry();
export const customizationRegistry = createCustomizationRegistry();
