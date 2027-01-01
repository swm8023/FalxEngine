import type { PostProcessSettings as Settings } from "./types";

type FieldsOf<T> = { [K in keyof Settings]: Settings[K] extends T ? K : never }[keyof Settings];
type EffectKey = Exclude<FieldsOf<boolean>, "ao_full_res" | "ssr_full_res">;
export type Parameter = [
  key: FieldsOf<number>, label: string,
  min: number, max: number, step?: number, unit?: string, logarithmic?: boolean,
];

export interface Effect {
  key: EffectKey;
  label: string;
  hint?: string;
  fields: Parameter[];
}

export const POST_GROUPS: { title: string; effects: Effect[] }[] = [
  { title: "抗锯齿", effects: [
    { key: "taa", label: "时域抗锯齿 · TAA", hint: "高光拖影抑制可加快反光和灯光消退。设为 0 时关闭额外采样。", fields: [
      ["history_weight", "历史权重", 0, 0.98], ["taa_reactivity", "高光拖影抑制", 0, 1],
    ] },
  ] },
  { title: "环境遮蔽", effects: [
    { key: "ao", label: "环境遮蔽 · GTAO", hint: "强度与世界半径参数在 Volume Profile 的 ao 参数组中编辑。", fields: [] },
  ] },
  { title: "反射", effects: [
    { key: "ssr", label: "屏幕空间反射 · SSR", hint: "追踪光滑表面的反射。强度与追踪距离在 Volume Profile 的 ssr 参数组中编辑。", fields: [] },
  ] },
  { title: "运动模糊", effects: [
    { key: "motion_blur", label: "运动模糊 · Motion Blur", hint: "快门比例与最大拖尾在 Volume Profile 的 lens 参数组中编辑。", fields: [] },
  ] },
];

export function effectEnabled(s: Settings, key: EffectKey): boolean {
  return s[key];
}

export function countEffects(s: Settings): number {
  return POST_GROUPS.reduce((total, group) =>
    total + group.effects.filter(({ key }) => effectEnabled(s, key)).length, 0);
}

export function effectDefaults(effect: Effect, defaults: Settings): Partial<Settings> {
  const keys: (keyof Settings)[] = [effect.key, ...effect.fields.map(([key]) => key)];
  if (effect.key === "ao") keys.push("ao_full_res");
  if (effect.key === "ssr") keys.push("ssr_full_res");
  return Object.fromEntries(keys.map((key) => [key, defaults[key]]));
}
