import type { PostProcessSettings as Settings } from "./types";

type FieldsOf<T> = { [K in keyof Settings]: Settings[K] extends T ? K : never }[keyof Settings];
type EffectKey = Exclude<FieldsOf<boolean>, "ao_full_res"> | "exposure_mode";
export type Parameter = [
  key: FieldsOf<number | number[]>, label: string,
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
    { key: "taa", label: "时域抗锯齿 · TAA", fields: [["history_weight", "历史权重", 0, 0.98]] },
  ] },
  { title: "环境遮蔽", effects: [
    { key: "ao", label: "环境遮蔽 · GTAO", fields: [
      ["ao_strength", "强度", 0, 1], ["ao_radius", "世界半径", 0.01, 10, 0.01, "m", true],
    ] },
  ] },
  { title: "镜头", effects: [
    { key: "exposure_mode", label: "曝光", hint: "在相机原有曝光基础上，每增加 1 EV，亮度翻倍", fields: [
      ["exposure_ev", "曝光补偿", -16, 16, 0.05, "EV"],
      ["low_percent", "低百分位", 0, 100, 0.1, "%"], ["high_percent", "高百分位", 0, 100, 0.1, "%"],
      ["min_ev", "最低曝光", -16, 16, 0.05, "EV"], ["max_ev", "最高曝光", -16, 16, 0.05, "EV"],
      ["speed_up", "提亮速度", 0, 20, 0.1, "EV/s"], ["speed_down", "压暗速度", 0, 20, 0.1, "EV/s"],
    ] },
    { key: "bloom", label: "泛光 · Bloom", hint: "阈值设为 −1 时，全画面参与泛光", fields: [
      ["bloom_intensity", "强度", 0, 10], ["bloom_threshold", "阈值", -1, 20],
      ["bloom_knee", "软过渡", 0, 1], ["bloom_radius", "扩散半径", 0, 5],
    ] },
    { key: "dof", label: "景深", hint: "焦距控制虚化，不改变相机取景", fields: [
      ["focal_length", "焦距", 1, 500, 1, "mm", true], ["focus_distance", "对焦距离", 0.01, 1000, 0.01, "m", true],
      ["aperture", "光圈", 0.1, 64, 0.1, "f", true], ["max_blur", "模糊半径", 0, 64, 0.1, "px"],
    ] },
    { key: "motion_blur", label: "运动模糊", hint: "最大拖尾为画面宽度的百分比", fields: [
      ["shutter", "快门比例", 0, 2], ["max_trail", "最大拖尾", 0, 100, 0.1, "%"],
    ] },
    { key: "flare", label: "镜头光晕", fields: [
      ["flare_threshold", "亮度阈值", 0, 20], ["flare_intensity", "强度", 0, 10],
      ["flare_size", "光斑尺寸", 0.01, 5], ["flare_tint", "光斑颜色", 0, 4],
    ] },
    { key: "vignette", label: "暗角", fields: [["vignette_strength", "强度", 0, 1]] },
    { key: "chromatic", label: "色差", fields: [
      ["chromatic_strength", "强度", 0, 10], ["chromatic_start", "起始半径", 0, 1],
    ] },
  ] },
  { title: "调色", effects: [
    { key: "white_balance", label: "白平衡", fields: [
      ["temperature", "色温", 1500, 15000, 10, "K"], ["tint", "色调", -1, 1],
    ] },
    { key: "grading", label: "全局调色", hint: "RGB 分别乘以总控值，偏移则与总控值相加", fields: [
      ["saturation", "饱和度", 0, 4], ["contrast", "对比度", 0, 4], ["gamma", "Gamma", 0.01, 4],
      ["gain", "增益", 0, 4], ["offset", "偏移", -1, 1],
    ] },
  ] },
  { title: "画面", effects: [
    { key: "grain", label: "胶片颗粒", fields: [
      ["grain_strength", "强度", 0, 1], ["grain_size", "颗粒尺寸", 0.1, 10],
    ] },
    { key: "sharpen", label: "锐化", fields: [
      ["sharpen_strength", "强度", 0, 4], ["sharpen_limit", "边缘限幅", 0, 1],
    ] },
  ] },
];

export function effectEnabled(s: Settings, key: EffectKey): boolean {
  return key === "exposure_mode" ? s[key] !== "camera" : s[key];
}

export function countEffects(s: Settings): number {
  return POST_GROUPS.reduce((total, group) =>
    total + group.effects.filter(({ key }) => effectEnabled(s, key)).length, 0);
}

export function effectDefaults(effect: Effect, defaults: Settings): Partial<Settings> {
  const keys: (keyof Settings)[] = [effect.key, ...effect.fields.map(([key]) => key)];
  if (effect.key === "ao") keys.push("ao_full_res");
  return Object.fromEntries(keys.map((key) => [key, defaults[key]]));
}
