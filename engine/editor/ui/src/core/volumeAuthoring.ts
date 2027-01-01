import type {
  FieldTrace, PreviewInput, ProfileField, VolumeBridge, VolumeCandidate, VolumeDefinition,
  VolumeDocument, VolumeField, VolumeGroup, VolumeKinds, VolumeSceneEdit, VolumeState,
  VolumeTarget, VolumeTypeKey, VolumeValue, VolumeWorld,
} from "./volume";

export interface VolumeDraft {
  original?: VolumeDocument;
  edit: VolumeDocument & { create?: boolean };
}

export const typeId = (key: VolumeTypeKey) => "native" in key ? key.native : key.dynamic;

export function newGroup(definition: VolumeDefinition, id: string): VolumeGroup {
  return { id, type_key: definition.key, version: definition.version, fields: [] };
}

export const documentUid = ({ source }: VolumeDocument) =>
  "profile" in source ? source.profile.uid : typeId(source.definition.key);

export function checkNewPath(path: string, documents: { path: string }[], assets: { packagePath: string }[]) {
  const packagePath = (p: string) => "/" + p.replace(/\.volume(-type)?\.toml$/i, "").toLowerCase();
  const target = packagePath(path);
  if (documents.some(item => packagePath(item.path) === target)
      || assets.some(item => item.packagePath.toLowerCase() === target))
    throw Error("同名包路径已存在，请更换资产名 · " + path);
}

export const kindOf = (value: VolumeValue) => Object.keys(value)[0] as keyof VolumeKinds;

export function definitionsFor(definitions: VolumeDefinition[], drafts: VolumeDraft[]) {
  const types = new Map(definitions.map(d => [typeId(d.key), d]));
  for (const { edit: { source } } of drafts)
    if ("definition" in source) types.set(typeId(source.definition.key), source.definition);
  return types;
}

// Only materialize a field on first edit. An unchecked row with authored data
// stays in the file. A row that was merely displayed stays absent.
export function editField(group: VolumeGroup, field: VolumeField, patch: Partial<Pick<ProfileField, "enabled" | "source">>) {
  let entry = group.fields.find(f => f.key === field.key);
  if (!entry) {
    entry = { key: field.key, enabled: false, source: { constant: structuredClone(field.default) } };
    group.fields.push(entry);
  }
  Object.assign(entry, patch);
}

function checkKey(key: string, seen: Set<string>, location: string) {
  if (!key || /[\s\p{Cc}]/u.test(key)) throw Error(location + " · 标识不能为空或包含空白和控制字符");
  if (seen.has(key)) throw Error(location + " · 标识重复");
  seen.add(key);
}

function checkValue(value: VolumeValue, field: VolumeField, at: string) {
  if (kindOf(value) !== kindOf(field.default)) throw Error(at + " · 需要 " + kindOf(field.default));
  if ("resource" in value && (!/^[\da-f]{8}(-[\da-f]{4}){3}-[\da-f]{12}$/i.test(value.resource)
    || !/[^0-]/.test(value.resource))) throw Error(at + " · 请选择有效的资源 UID");
  if ("enum" in value && !field.choices?.includes(value.enum)) throw Error(at + " · 无效枚举值");
  if ("int" in value && (!Number.isInteger(value.int) || value.int < -2147483648 || value.int > 2147483647))
    throw Error(at + " · 需要 32 位整数");
  if ("quaternion" in value && !value.quaternion.some(Boolean)) throw Error(at + " · 零四元数无效");
  const raw = Object.values(value)[0];
  for (const n of Array.isArray(raw) ? raw : [raw]) {
    if (typeof n !== "number") continue;
    const stored = "int" in value ? n : Math.fround(n);
    if (!Number.isFinite(stored)) throw Error(at + " · 需要有限数值");
    if ((field.min != null && stored < field.min) || (field.max != null && stored > field.max))
      throw Error(at + " · 超出字段范围");
  }
}

export function dayHour(hour: number) {
  const h = hour % 24;
  return h < 0 ? (h + 24) % 24 : h;
}

// Report input errors before JSON encoding loses their location. Full layout,
// resource and cross-scene checks always run in the shared Rust transaction.
export function prepareEdits(drafts: VolumeDraft[], definitions: VolumeDefinition[]) {
  const types = definitionsFor(definitions, drafts);
  const groupTypes = new Map<string, string>();
  return drafts.map(({ edit }) => {
    const doc = structuredClone(edit);
    const { path, source } = doc;
    const definition = "definition" in source;
    const version = definition ? source.definition.version : source.profile.version;
    if (!Number.isInteger(version) || version < 1 || version > 0xffffffff)
      throw Error(path + " · 版本应为正整数");
    const seen = new Set<string>();
    if (definition) {
      source.definition.fields.forEach((field, index) => {
        const at = path + " · " + (field.key || "字段 " + (index + 1));
        checkKey(field.key, seen, at);
        const { min, max } = field;
        if ((min != null && !Number.isFinite(min)) || (max != null && !Number.isFinite(max))
          || (min != null && max != null && min > max)) throw Error(at + " · 范围无效");
        const choices = new Set<string>();
        for (const key of field.choices ?? []) checkKey(key, choices, at + " · " + key);
        checkValue(field.default, field, at);
      });
    } else {
      for (const group of source.profile.groups) {
        const at = path + " · " + (group.id || "参数组");
        checkKey(group.id, seen, at);
        const key = typeId(group.type_key);
        const def = types.get(key);
        if (!def) throw Error(at + " · 缺少定义 " + key);
        if (group.version !== def.version) throw Error(at + " · 需要更新到 v" + def.version);
        if (groupTypes.has(group.id) && groupTypes.get(group.id) !== key) throw Error(at + " · 组类型冲突");
        groupTypes.set(group.id, key);
        const fields = new Set<string>();
        for (const entry of group.fields) {
          const location = at + " · " + entry.key;
          checkKey(entry.key, fields, location);
          const meta = def.fields.find(field => field.key === entry.key);
          if (!meta) throw Error(location + " · 定义中已无此字段，请迁移或移除");
          if ("constant" in entry.source) {
            checkValue(entry.source.constant, meta, location);
            continue;
          }
          const { keys } = entry.source.track;
          if (entry.enabled && !keys.length) throw Error(location + " · 启用的轨道不能为空");
          const hours = new Set<number>();
          keys.forEach((k, i) => {
            const label = location + " · 关键帧 " + (i + 1);
            if (!Number.isFinite(k.hour)) throw Error(label + " · 时刻无效");
            k.hour = dayHour(k.hour);
            if (hours.has(k.hour)) throw Error(label + " · 时刻重复");
            hours.add(k.hour);
            checkValue(k.value, meta, label);
          });
          keys.sort((a, b) => a.hour - b.hour);
        }
      }
    }
    return doc;
  });
}

export async function writeDrafts(
  api: VolumeBridge, drafts: VolumeDraft[], definitions: VolumeDefinition[],
  options: { validate_only?: boolean; repair?: boolean } = {},
) {
  const edits = prepareEdits(drafts, definitions);
  for (const { edit, original } of drafts) {
    if (!original) continue;
    // A project undo while a draft is hidden must not be silently overwritten.
    const current = await api.request({ op: "read", uid: documentUid(edit) });
    if (JSON.stringify(current) !== JSON.stringify(original))
      throw Error(edit.path + " · 内容已变更，检查草稿后丢弃并重开");
    // A version bump affects even groups without authored overrides.
    if (!options.repair && "definition" in edit.source && "definition" in original.source &&
        edit.source.definition.version !== original.source.definition.version) {
      const references = await api.request({ op: "impact", key: edit.source.definition.key });
      if (references.length) return { needs_repair: true, references };
    }
  }
  return api.write({ edits, ...options });
}

export function weatherInput(rows: [string, number][], seconds: number) {
  if (!Number.isFinite(seconds) || seconds < 0) throw Error("过渡秒数必须为非负数");
  const keys = new Set<string>();
  for (const [key, weight] of rows) {
    if (!key.trim() || keys.has(key)) throw Error("天气键不能为空或重复");
    if (!Number.isFinite(weight) || weight < 0) throw Error(key + " · 权重必须为非负数");
    keys.add(key);
  }
  return { weights: Object.fromEntries(rows), seconds };
}

export function previewStep(world: VolumeWorld | undefined, instance: number, step: number): PreviewInput | undefined {
  if (world?.world === 1 && world.active && !world.play && world.instance === instance) return { step };
}

export function initialEnvironment(
  path: number[], state: VolumeState, default_weather: string, paused: boolean,
): VolumeSceneEdit {
  if (path.length !== 1 || !path[0] || state.world !== 1) throw Error("请在编辑地图选中本层实体");
  if (!default_weather.trim() || !state.weights) throw Error("请检查默认天气及当前权重");
  return { path, components: { "falx.environment_settings": {
    hour: state.hour, speed: state.speed, default_weather, paused, weights: { ...state.weights },
  } } };
}

export function entityTarget(text: string): VolumeTarget {
  if (/^@\d+$/.test(text)) return { kind: "live", entity: text.slice(1) };
  const path = text.split("/").map(Number);
  if (!/^\d+(\/\d+)*$/.test(text) || path.some(id => id <= 0 || id > 0xffffffff))
    throw Error("输入源实体路径（如 2/9）或 @运行时句柄");
  return { kind: "entity", path };
}

export function weatherBranches(trace: FieldTrace, candidates: VolumeCandidate[]) {
  const sources = new Map(candidates.map(c => [c.source, c]));
  return Object.entries(trace.branches).map(([weather, branch]) => ({
    weather, ...branch, steps: branch.steps.map(step => ({ ...step, candidate: sources.get(step.source) })),
  }));
}

export function valueText(value: VolumeValue) {
  const raw = Object.values(value)[0];
  return Array.isArray(raw) ? raw.join(", ") : String(raw);
}

export function watchVolume(sample: () => void, interval: number) {
  sample();
  const timer = setInterval(sample, interval);
  return () => clearInterval(timer);
}

/** Infers `AssetRefInput` assetKind filter from a Volume `resource` field's semantic/key. */
export function inferVolumeResourceKind(field: VolumeField): string | undefined {
  const sem = (field.semantic ?? "").toLowerCase();
  const key = field.key.toLowerCase();
  if (sem.includes("material") || key.endsWith("material")) return "Material";
  if (sem.includes("texture") || key.endsWith("_map") || key.endsWith("_tex")) return "Texture";
  if (sem.includes("ibl") || key.includes("ibl")) return "Ibl";
  return undefined;
}

function constantBoolOverride(group: VolumeGroup, key: string): boolean | undefined {
  const entry = group.fields.find((f) => f.key === key);
  if (!entry?.enabled || !("constant" in entry.source)) return undefined;
  return "bool" in entry.source.constant ? entry.source.constant.bool : undefined;
}

/**
 * Conditional visibility for Volume Profile fields:
 * - Always visible while search query is active or when the field itself is explicitly enabled.
 * - For `engine.post_custom`: `<prefix>tint` / `<prefix>intensity` require `<prefix>tint_override` /
 *   `<prefix>intensity_override` to be enabled and true.
 * - For native post groups: `<toggle>_*` sub-fields hide when their master boolean toggle `<toggle>`
 *   is explicitly overridden to `false`.
 */
export function isVolumeFieldVisible(
  field: VolumeField,
  definition: VolumeDefinition,
  group: VolumeGroup,
  searchQuery = ""
): boolean {
  if (searchQuery.trim().length > 0) return true;
  const selfEntry = group.fields.find((f) => f.key === field.key);
  if (selfEntry?.enabled) return true;

  const defId = typeId(definition.key);
  if (defId === "engine.post_custom") {
    const tintMatch = field.key.match(/^(slot\d+_)?tint$/);
    if (tintMatch) {
      const toggleKey = `${tintMatch[1] ?? ""}tint_override`;
      return constantBoolOverride(group, toggleKey) === true;
    }
    const intMatch = field.key.match(/^(slot\d+_)?intensity$/);
    if (intMatch) {
      const toggleKey = `${intMatch[1] ?? ""}intensity_override`;
      return constantBoolOverride(group, toggleKey) === true;
    }
    return true;
  }

  const boolKeys = definition.fields
    .filter((f) => f.key !== field.key && "bool" in f.default)
    .map((f) => f.key);
  for (const toggleKey of boolKeys) {
    if (field.key.startsWith(`${toggleKey}_`)) {
      const overrideVal = constantBoolOverride(group, toggleKey);
      if (overrideVal === false) return false;
    }
  }
  return true;
}
