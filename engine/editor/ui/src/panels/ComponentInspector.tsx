import React from "react";
import { Icon, type IconName } from "@/components/Icon";
import { AssetRefInput } from "@/components/properties/AssetRefInput";
import { ComponentCard } from "@/components/properties/ComponentCard";
import { PropertyRow, PropertySheet } from "@/components/properties/PropertySheet";
import { ToggleSwitch } from "@/components/properties/SelectAndFlags";
import { confirmRemoval } from "@/core/entityReferences";
import { useEditorStore } from "@/core/editorStore";
import { useConsoleStore } from "@/core/consoleStore";
import {
  behaviorToPropertyFields,
  componentToPropertyFields,
  filterPropertySections,
  groupPropertyFields,
  type PropertyFieldSpec,
} from "@/core/propertySchema";
import { customizationRegistry } from "@/core/propertyRegistry";
import { AddComponentPopover, type AddableComponentOption } from "./inspector/AddComponentPopover";
import { isVolumeComponent, volumeComponent } from "@/core/volumeScene";
import { BODY, COLLIDER, MOTOR, fitCollider, meshShape, physicsFields } from "@/core/physicsScene";
import { VolumeInspector, useVolumeEdit } from "./inspector/VolumeInspector";
import type { ComponentType, ComponentValue, SceneEntity } from "@/core/types";

type Binding = { key: number; behavior: string; enabled: boolean; overrides?: ComponentValue };
const BEHAVIORS = "falx.behaviors";

const FALLBACK_LABELS: Record<string, string> = {
  "falx.camera": "Camera",
  "falx.light": "Light",
  "falx.environment": "Environment & IBL",
  "falx.mesh_renderer": "MeshRenderer",
  "falx.render_custom_data": "材质自定义数据",
  "falx.post_process_stack": "自定义后处理栈",
  "falx.lightmap": "静态光照图",
  "falx.planar_reflection": "平面反射",
  "falx.animator": "Animator",
  "falx.ui_document": "UiDocument",
  "falx.editor_only": "仅编辑器",
  [BEHAVIORS]: "Rust 行为",
};

const COMPONENT_COLORS: Record<string, string> = {
  "falx.mesh_renderer": "var(--kind-mesh)",
  "falx.render_custom_data": "var(--kind-material)",
  "falx.post_process_stack": "var(--kind-shader)",
  "falx.lightmap": "var(--kind-light)",
  "falx.planar_reflection": "var(--kind-ibl)",
  "falx.light": "var(--kind-light)",
  "falx.camera": "var(--kind-camera)",
  "falx.environment": "var(--kind-ibl)",
  "falx.animator": "var(--kind-anim)",
  "falx.ui_document": "var(--kind-texture)",
  "falx.editor_only": "var(--text-secondary)",
  "falx.cell_box": "var(--info-text)",
  "falx.level": "var(--kind-material)",
  "falx.lod": "var(--accent-text)",
  "falx.load_mode": "var(--info-text)",
  "falx.data_layers": "var(--kind-anim)",
  [COLLIDER]: "var(--ok-text)",
  [BODY]: "var(--accent-text)",
  [MOTOR]: "var(--kind-anim)",
  [BEHAVIORS]: "var(--kind-shader)",
};

function iconForComponent(type: ComponentType): IconName {
  const name = type.meta?.icon as IconName | undefined;
  if (name) return name;
  switch (type.key) {
    case "falx.mesh_renderer": return "cube";
    case "falx.render_custom_data": return "sliders";
    case "falx.post_process_stack": return "sparkles";
    case "falx.light": return "light";
    case "falx.camera": return "camera";
    case "falx.environment": return "globe";
    case "falx.animator": return "film";
    case "falx.ui_document": return "layout";
    case "falx.editor_only": return "eyeOff";
    case "falx.cell_box": return "box";
    case "falx.level": return "map";
    case "falx.lod": return "layers";
    case "falx.load_mode": return "download";
    case "falx.data_layers": return "layers";
    case BEHAVIORS: return "code";
    default: return "sparkles";
  }
}

export function componentLabel(type: ComponentType): string {
  return type.meta?.label?.trim() || FALLBACK_LABELS[type.key] || type.key;
}

export interface ComponentInspectorProps {
  entity: SceneEntity;
  searchQuery?: string;
  showDescriptions?: boolean;
  disabled?: boolean;
}

export const ComponentInspector: React.FC<ComponentInspectorProps> = ({
  entity,
  searchQuery = "",
  showDescriptions = false,
  disabled = false,
}) => {
  const { snapshot, bridge, syncFromBridge } = useEditorStore();
  const volume = useVolumeEdit(entity, disabled);
  const pushLog = useConsoleStore((s) => s.push);
  const allTypes = (snapshot.componentTypes ?? [])
    .filter((t) => t.addable)
    .sort((a, b) => (a.meta?.order ?? 100) - (b.meta?.order ?? 100) || a.key.localeCompare(b.key));
  const attached = entity.components ?? {};
  const model = bridge?.maps?.selected?.mesh_renderer?.model ??
    (entity.mesh_renderer && snapshot.scene?.models?.[entity.mesh_renderer.mesh]) ?? undefined;
  const bindings = (attached[BEHAVIORS]?.bindings ?? []) as Binding[];

  const change = async (key: string, value: ComponentValue | null) => {
    if (!bridge) return;
    try {
      if (value == null && !(await confirmRemoval(snapshot.scene?.entities ?? [], entity.id, key))) return;
      bridge.changeComponent(entity.id, key, value);
      syncFromBridge();
    } catch (err) {
      pushLog(String(err), "error");
    }
  };

  const editField = (
    key: string,
    path: string[],
    value: unknown,
    binding?: number,
    options?: { commit?: boolean; cancelPreview?: boolean }
  ) => {
    if (!bridge) return;
    try {
      bridge.editComponentField(entity.id, key, path, value, binding, options);
      if (options?.commit !== false || options?.cancelPreview) syncFromBridge();
    } catch (err) {
      pushLog(String(err), "error");
    }
  };

  const saveBindings = (items: Binding[]) => change(BEHAVIORS, items.length ? { bindings: items } : null);

  function computeDefaults(type: ComponentType, assets = snapshot.assets): { value?: ComponentValue; missingKind?: string; missingReason?: string } {
    if (isVolumeComponent(type.key)) return { value: { ...volumeComponent(type.key) } };
    const [x, y, z] = entity.position;
    const first = (kind: string) => assets.find(a => !kind || a.kind === kind)?.uid;
    switch (type.key) {
      // Let serde fill the physical defaults (mass, gravity, collision masks,
      // etc.). Generic zero initialization would disable collision detection.
      case COLLIDER:
        return { value: fitCollider({}, model) ?? {} };
      case BODY:
      case MOTOR:
      case "falx.physics_material":
      case "falx.physics_material_ref":
      case "falx.collision_source":
        return { value: {} };
      case "falx.camera":
        return {
          value: {
            eye: [x, y, z],
            look_at: [x, y, z - 1],
            is_main: !bridge?.maps && !snapshot.scene?.entities.some((e) => e.camera?.is_main),
          },
        };
      case "falx.light":
        return { value: { kind: "point" } };
      case "falx.lod":
      case "falx.load_mode":
      case "falx.cell_box":
      case "falx.data_layers":
      case "falx.baked_light_occluder":
      case "falx.environment":
        return { value: {} };
      case "falx.mesh_renderer": {
        const uid = first("Mesh");
        return uid ? { value: { mesh: uid } } : { missingKind: "Mesh", missingReason: "工程中暂无网格资产" };
      }
      case "falx.lightmap": {
        const texture = first("Texture");
        return texture
          ? { value: { texture, uv_transform: [1, 1, 0, 0], scale: 1, dual_state: false } }
          : { missingKind: "Texture", missingReason: "工程中暂无纹理资产，请先导入光照图纹理" };
      }
      case "falx.planar_reflection":
        return { value: { plane: [0, 1, 0, 0] } };
      case "falx.render_custom_data":
        return { value: { slot0: [0, 0, 0, 0], slot1: [0, 0, 0, 0] } };
      case "falx.post_process_stack":
        return { value: { entries: [] } };
      case "falx.animator": {
        const uid = first("AnimationClip");
        return uid ? { value: { clip: uid } } : { missingKind: "AnimationClip", missingReason: "工程中暂无动画片段资产" };
      }
      case "falx.character_animator": {
        const uid = first("AnimationGraph");
        return uid ? { value: { graph: uid } } : { missingKind: "AnimationGraph", missingReason: "请先在资源浏览器中新建并保存动画图" };
      }
      case "falx.ui_document": {
        const uid = first("UiLayout");
        return uid ? { value: { asset: uid } } : { missingKind: "UiLayout", missingReason: "工程中暂无 UI 布局资产" };
      }
      case BEHAVIORS: {
        const uid = first("Behavior");
        if (!uid) return { missingKind: "Behavior", missingReason: "工程中暂无 Rust 行为脚本" };
        return {
          value: {
            bindings: [
              ...bindings,
              {
                key: Math.max(0, ...bindings.map((b) => b.key)) + 1,
                behavior: uid,
                enabled: true,
                overrides: {},
              },
            ],
          },
        };
      }
    }
    const fields: ComponentValue = {};
    for (const [name, kind] of type.fields) {
      const compact = kind.replace(/\s+/g, "");
      if (compact.startsWith("Option<")) continue;
      const hint = type.hints?.find((h) => h.field === name);
      if (hint?.choices.length) fields[name] = hint.choices[0];
      else if (hint?.color) fields[name] = compact.endsWith("4]") ? [1, 1, 1, 1] : [1, 1, 1];
      else if (compact.startsWith("asset:") || compact === "AssetUid" || compact.startsWith("hard_asset:") || compact.startsWith("soft_asset:")) {
        const assetKind =
          compact === "AssetUid"
            ? ""
            : compact.startsWith("asset:")
            ? compact.slice(6)
            : compact.slice(11);
        const uid = first(assetKind);
        if (!uid) return { missingKind: assetKind, missingReason: `缺少 ${assetKind || "必需"} 资产` };
        fields[name] = uid;
      } else if (compact === "entity" || compact.startsWith("component(")) {
        // Optional reference; omit until user binds an entity.
        continue;
      } else if (compact.startsWith("Vec<") || compact.endsWith("[]")) {
        fields[name] = [];
      } else if (compact === "vec2" || compact === "[f32;2]" || compact === "[f64;2]") {
        fields[name] = [0, 0];
      } else if (compact === "vec3" || compact === "[f32;3]" || compact === "[f64;3]") {
        fields[name] = [0, 0, 0];
      } else if (compact === "vec4" || compact === "[f32;4]" || compact === "[f64;4]") {
        fields[name] = [0, 0, 0, 0];
      } else if (compact === "quat" || compact === "Quat") {
        fields[name] = [0, 0, 0, 1];
      } else if (compact === "mat4" || compact === "Mat4" || compact === "[f32;16]" || compact === "[f64;16]") {
        fields[name] = [1, 0, 0, 0, 0, 1, 0, 0, 0, 0, 1, 0, 0, 0, 0, 1];
      } else if (compact === "bool") {
        fields[name] = false;
      } else if (compact === "String" || compact === "string") {
        fields[name] = "";
      } else {
        const lo = hint?.min ?? (/^u(?:8|16|32|64|size)$/.test(compact) ? 0 : -Infinity);
        const hi = hint?.max ?? Infinity;
        fields[name] = Math.max(lo, Math.min(hi, 0));
      }
    }
    return { value: fields };
  }

  const addableOptions: AddableComponentOption[] = allTypes
    .filter((t) => t.key === BEHAVIORS || !attached[t.key])
    .map((t) => {
      const def = computeDefaults(t);
      return {
        type: t,
        label: componentLabel(t),
        category: t.meta?.category || "通用",
        icon: iconForComponent(t),
        description: t.meta?.description || "",
        disabledReason: bridge?.queryAssets && def.missingKind ? undefined : def.missingReason,
      };
    });

  // A closed folder has no local index. Resolve only the kind needed by the
  // selected component, and only after the user actually asks to attach it.
  const addComponent = async (type: ComponentType) => {
    if (!bridge || disabled) return;
    if (bridge.volume && isVolumeComponent(type.key)) {
      const initial = type.key === "falx.volume_listener" && entity.light?.kind === "directional"
        ? { mode: "world" } : volumeComponent(type.key);
      await volume.edit({ [type.key]: initial });
      return;
    }
    try {
      let def = computeDefaults(type);
      const queried = new Set<string>();
      while (def.missingKind && bridge.queryAssets && !queried.has(def.missingKind)) {
        queried.add(def.missingKind);
        await bridge.queryAssets("", "", def.missingKind);
        if (bridge !== useEditorStore.getState().bridge) return;
        syncFromBridge();
        def = computeDefaults(type, useEditorStore.getState().snapshot.assets);
      }
      if (!def.value) {
        if (def.missingReason) pushLog(def.missingReason, "warn");
        return;
      }
      if (type.key === "falx.mesh_renderer" && bridge.readAssetDocument) {
        await bridge.readAssetDocument(String(def.value.mesh));
        if (bridge !== useEditorStore.getState().bridge) return;
        syncFromBridge();
      }
      if (type.key === BEHAVIORS && bridge.readAssetDocument) {
        const binding = (def.value.bindings as Binding[]).at(-1)!;
        await bridge.readAssetDocument(binding.behavior);
        if (bridge !== useEditorStore.getState().bridge) return;
        syncFromBridge();
      }
      const current = useEditorStore.getState();
      if (current.playStatus !== "editing" || current.selectedEntityId !== entity.id || current.snapshot.activeScene !== snapshot.activeScene) return;
      const selected = bridge.maps?.selectedEntity ?? current.snapshot.scene?.entities.find(e => e.id === entity.id);
      if (!selected || JSON.stringify(selected.components?.[type.key]) !== JSON.stringify(attached[type.key])) return;
      change(type.key, { version: type.version, ...def.value });
    } catch (err) {
      pushLog(String(err), "error");
    }
  };

  const attachedTypes = allTypes.filter((t) => t.key !== BEHAVIORS && Boolean(attached[t.key]) &&
    !(bridge?.volume && isVolumeComponent(t.key)));
  const query = searchQuery.trim();

  return (
    <>
      {snapshot.scene?.diagnostic && (
        <div role="alert" className="prop-diagnostic warn">
          <span>{snapshot.scene.diagnostic}</span>
        </div>
      )}

      {attachedTypes.map((type) => {
        const item = attached[type.key] ?? {};
        const title = componentLabel(type);
        const customization = customizationRegistry.getCustomization("component", type.key);
        const motor = !!attached[MOTOR];
        const fields = physicsFields(type.key, item, componentToPropertyFields(type, item), motor);
        const fit = type.key === COLLIDER && fitCollider(item, model);
        if (type.key === "falx.baked_light_occluder") {
          // Reflected ranges validate scalars. These bounds apply to each axis
          // separately, down to the smallest positive value shown by the input.
          for (const field of fields) {
            if (field.name === "half_extents") field.min = 0.0001;
            if (field.name === "feather_min" || field.name === "feather_max") field.min = 0;
          }
        }
        const sectionsAll = groupPropertyFields(fields);
        const { matchedComponent, sections } = filterPropertySections(
          sectionsAll,
          query,
          title,
          type.key
        );
        if (query && !matchedComponent && sections.length === 0) return null;

        const customCtx = {
          source: "component" as const,
          targetKey: type.key,
          entityId: entity.id,
          data: item,
          fields,
          searchQuery: query,
          showDescriptions,
          disabled,
        };

        return (
          <ComponentCard
            key={type.key}
            dataComponentKey={type.key}
            title={title}
            icon={iconForComponent(type)}
            accentColor={COMPONENT_COLORS[type.key] ?? "var(--accent-hover)"}
            badge={customization?.headerBadge?.(customCtx)}
            description={type.meta?.description}
            showDescription={showDescriptions}
            forceExpanded={Boolean(query)}
            headerActions={
              <>
                {customization?.headerActions?.(customCtx)}
                {type.key === COLLIDER && !motor && !meshShape(item.shape) && (
                  <button
                    type="button"
                    className="btn ghost xs"
                    disabled={disabled || !fit}
                    title={fit ? "按模型局部包围盒设置尺寸和中心偏移" : "需要有有效包围盒的模型"}
                    onClick={() => fit && change(COLLIDER, fit)}
                  >
                    适配模型
                  </button>
                )}
                <button
                  type="button"
                  className="btn ghost xs icon-only"
                  disabled={disabled}
                  title={`移除 ${title}`}
                  aria-label={`移除 ${title}`}
                  onClick={() => change(type.key, null)}
                >
                  <Icon name="trash" size="sm" />
                </button>
              </>
            }
          >
            {type.key === COLLIDER && !disabled && (
              <div className="comp-card-desc">
                {motor
                  ? "角色控制器提供实体胶囊。这里仅设置碰撞层和接触材质。"
                  : meshShape(item.shape)
                  ? "点线框表示模型包围盒。选择工具 (Q) 下拖动菱形可调整碰撞网格的中心偏移。"
                  : "选择工具 (Q) 下拖动方块调整尺寸，拖动菱形移动中心。Shift 微调，Esc 取消。"}
              </div>
            )}
            {fields.length === 0 ? (
              <div className="comp-card-desc">
                {type.meta?.description || "标记型组件，无附加可编辑字段。"}
              </div>
            ) : (
              <PropertySheet
                source="component"
                targetKey={type.key}
                entityId={entity.id}
                componentLabel={title}
                fields={fields}
                values={item}
                searchQuery={query}
                showDescriptions={showDescriptions}
                disabled={disabled}
                customization={customization}
                onPreview={(field: PropertyFieldSpec, next: unknown) =>
                  editField(type.key, field.path, next, undefined, { commit: false })
                }
                onCommit={(field: PropertyFieldSpec, next: unknown) =>
                  editField(type.key, field.path, next, undefined, { commit: true })
                }
                onCancel={(field: PropertyFieldSpec) =>
                  editField(type.key, field.path, undefined, undefined, { cancelPreview: true })
                }
                onResetField={(field: PropertyFieldSpec) => {
                  if (field.defaultValue !== undefined) {
                    editField(type.key, field.path, field.defaultValue);
                  }
                }}
              />
            )}
          </ComponentCard>
        );
      })}

      {volume.error && <div role="alert" className="prop-diagnostic error">{volume.error}</div>}
      {bridge?.volume && (entity.camera || entity.light || entity.environment || Object.keys(attached).some(isVolumeComponent)) &&
        <VolumeInspector key={snapshot.activeScene + "/" + entity.id} api={bridge.volume} entity={entity}
          searchQuery={query} disabled={volume.disabled} edit={volume.edit}/>}

      {bindings.map((binding, i) => {
        const schema = snapshot.behaviors?.[binding.behavior];
        const overrides = binding.overrides ?? {};
        const behaviorAsset = snapshot.assets.find((a) => a.uid === binding.behavior);
        const bhvShortName =
          behaviorAsset?.packagePath.split("/").at(-1) || `行为 #${binding.key}`;
        const fields = behaviorToPropertyFields(binding.key, schema?.properties ?? [], overrides);
        const sectionsAll = groupPropertyFields(fields);
        const { matchedComponent, sections } = filterPropertySections(
          sectionsAll,
          query,
          `${bhvShortName} Rust 行为`,
          BEHAVIORS
        );
        if (query && !matchedComponent && sections.length === 0) return null;

        const setProperty = (
          name: string,
          value: unknown,
          options?: { commit?: boolean; cancelPreview?: boolean }
        ) => editField(BEHAVIORS, ["overrides", name], value, binding.key, options);

        const move = (step: number) => {
          const next = [...bindings];
          next.splice(i, 1);
          next.splice(i + step, 0, binding);
          saveBindings(next);
        };

        const errorMsg = schema?.error ?? entity.bindingErrors?.[binding.key] ?? (!schema ? "未加载行为声明" : "");
        const undeclaredKeys = schema?.properties
          ? Object.keys(overrides).filter((k) => !schema.properties?.some((p) => p.name === k))
          : [];

        return (
          <div key={binding.key} data-binding={binding.key}>
            <ComponentCard
              dataComponentKey={`${BEHAVIORS}:${binding.key}`}
              title={bhvShortName}
              icon="code"
              accentColor={COMPONENT_COLORS[BEHAVIORS]}
              badge={`#${binding.key}`}
              showDescription={showDescriptions}
              forceExpanded={Boolean(query)}
              headerPrefix={
                <ToggleSwitch
                  label={`启用行为 #${binding.key}`}
                  checked={binding.enabled}
                  disabled={disabled}
                  onChange={(on) => editField(BEHAVIORS, ["enabled"], on, binding.key)}
                />
              }
              headerActions={
                <>
                  <button
                    type="button"
                    className="btn ghost xs icon-only"
                    disabled={disabled || i === 0}
                    title="上移行为"
                    aria-label="上移"
                    onClick={() => move(-1)}
                  >
                    <Icon name="chevronUp" size="sm" />
                  </button>
                  <button
                    type="button"
                    className="btn ghost xs icon-only"
                    disabled={disabled || i === bindings.length - 1}
                    title="下移行为"
                    aria-label="下移"
                    onClick={() => move(1)}
                  >
                    <Icon name="chevronDown" size="sm" />
                  </button>
                  <button
                    type="button"
                    className="btn ghost xs icon-only"
                    disabled={disabled}
                    title="移除行为"
                    aria-label={`移除行为 #${binding.key}`}
                    onClick={() => saveBindings(bindings.filter((b) => b.key !== binding.key))}
                  >
                    <Icon name="trash" size="sm" />
                  </button>
                </>
              }
            >
              <PropertyRow
                label="脚本资产"
                fieldKey="behavior"
                typeLabel="asset:Behavior"
                description="指向 gameplay/**/*.rs 行为脚本，属性通过 // @property 与 // @ui {...} 声明。"
                showDescription={showDescriptions}
              >
                <AssetRefInput
                  label="行为资产"
                  value={binding.behavior}
                  assetKind="Behavior"
                  disabled={disabled}
                  onChange={(uid) => uid && editField(BEHAVIORS, ["behavior"], uid, binding.key)}
                />
              </PropertyRow>

              {fields.length > 0 && (
                <PropertySheet
                  source="behavior"
                  targetKey={binding.behavior}
                  entityId={entity.id}
                  componentLabel={bhvShortName}
                  fields={fields}
                  values={Object.fromEntries(fields.map((f) => [f.name, f.value]))}
                  searchQuery={query}
                  showDescriptions={showDescriptions}
                  disabled={disabled}
                  onPreview={(field, next) => setProperty(field.name, next, { commit: false })}
                  onCommit={(field, next) => setProperty(field.name, next, { commit: true })}
                  onCancel={(field) => setProperty(field.name, undefined, { cancelPreview: true })}
                  onResetField={(field) => setProperty(field.name, undefined)}
                />
              )}

              {errorMsg && (
                <div role="alert" className="prop-diagnostic error">
                  <span>{errorMsg}</span>
                </div>
              )}

              {undeclaredKeys.map((k) => (
                <div key={k} className="prop-diagnostic warn">
                  <span>脚本已移除参数：{k}</span>
                  <button
                    type="button"
                    className="btn xs"
                    onClick={() => setProperty(k, undefined)}
                  >
                    清除未声明的参数 {k}
                  </button>
                </div>
              ))}
            </ComponentCard>
          </div>
        );
      })}

      <AddComponentPopover
        options={addableOptions}
        disabled={volume.disabled}
        onSelect={addComponent}
      />
    </>
  );
};
