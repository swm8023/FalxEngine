import { confirmDialog } from "./dialogStore";
import type { SceneEntity } from "./types";

// Only references from components that survive the removal need repair.
// Entity references in the serialized component data have the same shape
// in both hosts, including behavior overrides inside binding arrays.
export async function confirmRemoval(
  entities: SceneEntity[],
  id: number,
  component?: string
): Promise<boolean> {
  const removed = new Set([id]);
  if (!component) {
    // The editor snapshot is in hierarchy order (parents precede children).
    for (const row of entities) {
      if (row.parent != null && removed.has(row.parent)) removed.add(row.id);
    }
  }
  const affected: string[] = [];
  function visit(value: unknown, path: string) {
    if (!value || typeof value !== "object") return;
    if (Array.isArray(value)) {
      value.forEach((item, index) => visit(item, path + "[" + index + "]"));
      return;
    }
    const ref = value as Record<string, unknown>;
    if (typeof ref.entity === "number" && removed.has(ref.entity) && (!component || ref.component === component)) {
      affected.push(path + " → #" + ref.entity + (ref.component ? " · " + ref.component : ""));
    }
    for (const [name, nested] of Object.entries(ref)) visit(nested, path + "." + name);
  }
  for (const row of entities) {
    if (!component && removed.has(row.id)) continue;
    for (const [key, data] of Object.entries(row.components ?? {})) {
      if (row.id === id && component === key) continue;
      visit(data, row.name + " (#" + row.id + ") " + key);
    }
  }
  if (!affected.length) return true;
  return confirmDialog({
    title: component ? "移除组件引用警告" : "删除节点引用警告",
    message: "删除后以下引用将失效，修复后才能试玩或发布。继续删除？",
    details: affected,
    confirmLabel: "继续删除",
    cancelLabel: "取消",
    danger: true,
  });
}
