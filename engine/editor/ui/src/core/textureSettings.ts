import presets from "../../../../tools/resource-build/texture-defaults.json";
import type { TextureMetaData, TexturePlatform, TextureType } from "./types";

export const textureTypes: Record<TextureType, string> = {
  color: "Color · 颜色", normal: "Normal · 法线", masks: "Masks · 多通道",
  grayscale: "Grayscale · 灰度", height: "Height · 高度", lightmap: "Lightmap · 光照",
  ui: "UI · 界面", custom: "Custom · 自定义",
};
export const texturePlatforms = ["pc", "web", "android"] as const;

// Use the cooker's presets for Default labels, without writing them into the asset.
export function textureSettings(meta: TextureMetaData) {
  const defaults = presets.types[meta.texture_type === "custom" ? "color" : meta.texture_type];
  const defaultSpace = meta.detail_from_height ? "linear" : defaults.color_space;
  const space = meta.color_space ?? defaultSpace;
  const variants = meta.detail_from_height ? presets.packed_detail : defaults;
  const align = (fmt: string) => {
    const base = fmt.replace(/_srgb$/, "");
    if (/^bc[45]_/.test(base)) return base;
    return space === "srgb" ? base + "_srgb" : base;
  };
  const defaultFormat = (platform: TexturePlatform) => {
    const fmt = variants[platform];
    return space === "srgb" && /^bc[45]_/.test(fmt) ? "rgba8_unorm_srgb" : align(fmt);
  };
  const format = (platform: TexturePlatform) => align(meta.platforms?.[platform]?.format ?? defaultFormat(platform));
  return { defaults, defaultSpace, space, defaultFormat, format, align };
}

// Custom freezes the current settings, including any individual overrides.
export function asCustom(meta: TextureMetaData): TextureMetaData {
  const { defaults, space, format } = textureSettings(meta);
  const platforms = { ...meta.platforms };
  for (const p of texturePlatforms) platforms[p] = { ...platforms[p], format: format(p) };
  return { ...meta, texture_type: "custom", color_space: space === "srgb" ? "srgb" : "linear",
    generate_mips: meta.generate_mips ?? defaults.generate_mips,
    max_size: meta.max_size ?? defaults.max_size, platforms };
}
