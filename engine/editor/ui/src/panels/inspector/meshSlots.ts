import type { MeshRendererData, MeshProjection } from "../../core/types";

export function assignSlot(component: MeshRendererData, slot: string, lod: number | undefined, material: string | null): MeshRendererData {
  const { material_overrides = [], ...base } = component;
  const next = material_overrides.filter(item => item.slot !== slot || item.lod !== lod);
  if (material) next.push(lod === undefined ? {slot, material} : {slot, lod, material});
  return next.length ? { ...base, material_overrides: next } : base;
}

/** A shared slot is shown once even when multiple draw ranges use it. */
export function materialRows(
  model: MeshProjection["model"],
  component: MeshRendererData,
  lod?: number,
) {
  const level = lod === undefined ? undefined : model.levels[lod];
  const ids = level ? new Set(level.ranges) : undefined;
  const overrides = component.material_overrides ?? [];
  return model.slots.filter(s => !ids || ids.has(s.id)).map(slot => {
    const current = overrides.find(item => item.slot === slot.id && item.lod === lod);
    const shared = overrides.find(item => item.slot === slot.id && item.lod === undefined);
    const exception = level?.exceptions?.find(item => item.id === slot.id);
    const source = current ? "实体覆写" : shared ? "继承共享" : exception ? "模型单档" : "模型默认";
    const material = current?.material ?? shared?.material ??
      (exception ? exception.default_material : slot.default_material);
    return { slot, source, material, overridden: !!current };
  });
}

export function usedSlots(tier: MeshProjection["tiers"][number]) {
  const slots = new Map<string, number[]>();
  for (const [index, range] of tier.ranges.entries()) {
    if (!slots.has(range.slot)) slots.set(range.slot, []);
    slots.get(range.slot)!.push(index);
  }
  return Array.from(slots, ([slot, draws]) => ({ slot, draws }));
}

export function bindingState(view: MeshProjection) {
  if (!view.bound_geometry || !view.visible)
    return view.target_lod == null ? "无绘制需求" : "等待绑定";
  if (view.active_lod !== view.target_lod) return "等待切档";
  const tier = view.tiers.find(t => t.lod === view.active_lod);
  const actual = view.bound_materials;
  if (tier?.geometry !== view.bound_geometry || !actual || actual.length !== tier.ranges.length ||
      tier.ranges.some((range,i) => range.material !== actual[i])) return "等待重绑";
  return "已就绪";
}
