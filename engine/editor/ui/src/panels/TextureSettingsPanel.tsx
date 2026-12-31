import React, { useState } from "react";
import { Icon } from "@/components/Icon";
import { ComponentCard } from "@/components/properties/ComponentCard";
import { PropertyRow } from "@/components/properties/PropertySheet";
import { Button } from "@/components/ui";
import { useEditorStore } from "@/core/editorStore";
import { useWorkbenchStore } from "@/core/workbenchStore";
import {
  autoPresets,
  readCompression,
  texturePlatforms,
  textureSettings,
  textureTypes,
  type PlatformCompression,
  type ProjectCompression,
} from "@/core/textureSettings";
import type { TexturePlatform, TextureType } from "@/core/types";
import "@/styles/renderSettings.css";
import { useTextureEditorStore } from "./TextureEditorView";

const kinds = Object.keys(textureTypes) as TextureType[];
const names = { pc: "PC", web: "Web", android: "Android" };
const formats = [
  "bc7_rgba_unorm",
  "bc3_rgba_unorm",
  "bc1_rgba_unorm",
  "bc5_rg_unorm",
  "bc4_r_unorm",
  "astc4x4_unorm",
  "astc6x6_unorm",
  "rgba8_unorm",
];
const shortFormat = (f: string) => f.split("_")[0].toUpperCase();

export const TextureSettingsPanel: React.FC<{ embedded?: boolean }> = ({ embedded = false }) => {
  const { bridge, ready, isReadOnly, syncFromBridge, projectEpoch } = useEditorStore();
  const close = useWorkbenchStore((s) => s.setRegionOpen);
  const [platform, select] = useState<TexturePlatform>("web");
  const [draft, setDraft] = useState<ProjectCompression | null>(null);
  const [saving, setSaving] = useState(false);
  const [message, setMessage] = useState("");
  React.useEffect(() => {
    setDraft(null);
    setMessage("");
  }, [projectEpoch]);
  const current = React.useMemo(() => readCompression(bridge), [bridge, projectEpoch, saving]);
  const settings = draft ?? current;
  const options = settings[platform] ?? {};
  const defaults = autoPresets[platform];
  const disabled = !ready || !bridge || isReadOnly || saving;
  const invalid = Object.values(settings).some((p) =>
    Object.values(p.psnr_db ?? {}).some((v) => !Number.isInteger(v) || v < 1 || v > 100)
  );

  function change(next: PlatformCompression) {
    const update = { ...settings };
    if (!Object.keys(next.psnr_db ?? {}).length) delete next.psnr_db;
    if (!Object.keys(next.formats ?? {}).length) delete next.formats;
    if (next.max_size == null) delete next.max_size;
    if (Object.keys(next).length) update[platform] = next;
    else delete update[platform];
    setDraft(update);
    setMessage("");
  }

  async function save() {
    if (disabled || !bridge || !draft || invalid) return;
    setSaving(true);
    try {
      await bridge.saveTextureSettings(JSON.stringify(draft, null, 2) + "\n");
      syncFromBridge();
      useTextureEditorStore.getState().bumpRevision();
      setDraft(null);
      setMessage("已保存，受影响的贴图将按需重新生成。");
    } catch (e) {
      setMessage(String(e));
    } finally {
      setSaving(false);
    }
  }

  return (
    <section className="pp-panel" id="texture-settings-panel" aria-label="项目设置 · 贴图压缩">
      {!embedded && (
        <div className="panel-header">
          <span className="panel-title">贴图压缩</span>
          <span className="panel-header-spacer" />
          <Button variant="ghost" size="sm" id="tc-reset" disabled={disabled} onClick={() => change({})}>
            重置本平台
          </Button>
          <Button
            variant="ghost"
            size="sm"
            iconOnly
            title="收起右侧面板"
            onClick={() => close("right", false)}
          >
            <Icon name="chevronRight" size="sm" />
          </Button>
        </div>
      )}
      {embedded && (
        <div className="ps-subhead">
          <div>
            <div className="ps-subhead-title">多平台贴图压缩策略</div>
            <div className="ps-subhead-desc">按目标平台与贴图用途设置最长边、压缩格式与 PSNR 质量门槛。</div>
          </div>
          <Button variant="ghost" size="sm" id="tc-reset" disabled={disabled} onClick={() => change({})}>
            <Icon name="reset" size="sm" />
            <span>重置本平台</span>
          </Button>
        </div>
      )}

      <div className="tc-platform-bar">
        <div className="sub-tabs" role="tablist" aria-label="目标平台">
          {texturePlatforms.map((p) => (
            <button
              key={p}
              type="button"
              id={"tc-" + p}
              role="tab"
              aria-selected={platform === p}
              aria-pressed={platform === p}
              className={`sub-tab-btn${p === platform ? " active" : ""}`}
              onClick={() => select(p)}
            >
              {names[p]}
            </button>
          ))}
        </div>
      </div>

      <div className="pp-list">
        <ComponentCard
          title={`${names[platform]} 平台上限`}
          icon="grid"
          accentColor="var(--kind-texture)"
        >
          <PropertyRow
            label="Auto 最长边"
            fieldKey="max_size"
            description="Auto 从上限逐档缩小，保留满足最低 PSNR 的尺寸。单张贴图可手动覆盖。"
          >
            <select
              id="tc-max"
              disabled={disabled}
              value={options.max_size ?? ""}
              style={{ width: "100%", height: 24 }}
              onChange={(e) => change({ ...options, max_size: Number(e.target.value) || undefined })}
            >
              <option value="">默认 ({defaults.max_size} px)</option>
              {[64, 128, 256, 512, 1024, 2048, 4096, 8192]
                .filter((n) => n !== defaults.max_size)
                .map((n) => (
                  <option value={n} key={n}>
                    {n} px
                  </option>
                ))}
            </select>
          </PropertyRow>
          <div className="pp-pipeline-hint">
            Auto 从上限逐档缩小，保留满足最低 PSNR 的尺寸。数值越高，越倾向保留细节。单张贴图可手动覆盖。
          </div>
        </ComponentCard>

        <ComponentCard
          title="按类型压缩策略"
          icon="layers"
          accentColor="var(--kind-texture)"
          badge={`${kinds.length} 类`}
        >
          <div className="tc-table-wrap">
            <table className="fx-table tc-table">
              <thead>
                <tr>
                  <th>类型</th>
                  <th>压缩格式</th>
                  <th className="num">PSNR (dB)</th>
                </tr>
              </thead>
              <tbody>
                {kinds.map((kind) => {
                  const label = textureTypes[kind].split(" · ")[1];
                  const base = textureSettings({ texture_type: kind });
                  const db = defaults.psnr_db[kind];
                  return (
                    <tr key={kind}>
                      <td>
                        <label htmlFor={"tc-db-" + kind} title={textureTypes[kind]}>
                          {label}
                        </label>
                      </td>
                      <td>
                        {kind === "custom" ? (
                          <span className="ins-kv-muted">逐图指定</span>
                        ) : (
                          <select
                            id={"tc-format-" + kind}
                            disabled={disabled}
                            aria-label={label + "格式"}
                            value={options.formats?.[kind] ?? ""}
                            onChange={(e) => {
                              const overrides = { ...options.formats };
                              if (e.target.value) overrides[kind] = e.target.value;
                              else delete overrides[kind];
                              change({ ...options, formats: overrides });
                            }}
                          >
                            <option value="">默认 {shortFormat(base.defaultFormat(platform))}</option>
                            {formats
                              .filter((f) => base.space !== "srgb" || !/^bc[45]_/.test(f))
                              .map((f) => (
                                <option key={f} value={f}>
                                  {shortFormat(f)}
                                </option>
                              ))}
                          </select>
                        )}
                      </td>
                      <td className="num" style={{ width: 72 }}>
                        <input
                          id={"tc-db-" + kind}
                          type="number"
                          min="1"
                          max="100"
                          step="1"
                          disabled={disabled}
                          value={options.psnr_db?.[kind] ?? ""}
                          placeholder={String(db)}
                          onChange={(e) => {
                            const levels = { ...options.psnr_db };
                            if (e.target.value !== "" && Number(e.target.value) !== db) {
                              levels[kind] = Number(e.target.value);
                            } else {
                              delete levels[kind];
                            }
                            change({ ...options, psnr_db: levels });
                          }}
                        />
                      </td>
                    </tr>
                  );
                })}
              </tbody>
            </table>
          </div>
          <div className="pp-pipeline-hint">
            清空 PSNR 恢复预设。高度转细节按高度图门槛评估，使用专用 RGB 格式。
          </div>
        </ComponentCard>
      </div>

      <div className="tc-footer">
        <div role="status" className="pp-pipeline-hint">
          {isReadOnly ? "只读工程" : invalid ? "PSNR 需为 1 到 100 的整数。" : message}
        </div>
        <Button
          id="tc-save"
          variant={embedded ? "default" : "primary"}
          disabled={disabled || invalid || !draft}
          onClick={() => void save()}
        >
          {saving ? "保存中…" : embedded ? "保存贴图压缩策略" : "保存项目设置"}
        </Button>
      </div>
    </section>
  );
};
