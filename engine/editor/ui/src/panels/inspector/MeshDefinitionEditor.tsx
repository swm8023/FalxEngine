import React, { useState } from "react";
import { AssetRefInput } from "@/components/properties/AssetRefInput";
import { ComponentCard } from "@/components/properties/ComponentCard";
import { DragNumberInput } from "@/components/properties/DragNumberInput";
import { PropertyRow } from "@/components/properties/PropertySheet";
import { ToggleSwitch } from "@/components/properties/SelectAndFlags";
import { Banner, Button } from "@/components/ui";
import { useEditorStore } from "@/core/editorStore";
import { useConsoleStore } from "@/core/consoleStore";
import type { ModelDocument } from "@/core/types";
import "./meshRenderer.css";

// Reading an instance never opens this authoring file. Keep the original
// file hash with its draft even if a separate catalog query refreshes it.
export function MeshDefinitionEditor({ uid, disabled = false }: { uid: string; disabled?: boolean }) {
  const bridge = useEditorStore((s) => s.bridge);
  const readOnly = useEditorStore((s) => s.isReadOnly || s.playStatus !== "editing");
  const [draft, setDraft] = useState<ModelDocument>();
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");
  if (!bridge?.readModelDefinition || !bridge.writeModelDefinition || readOnly || disabled) return null;

  async function apply(write: boolean) {
    if (busy || !bridge?.readModelDefinition || !bridge.writeModelDefinition) return;
    setBusy(true);
    setError("");
    try {
      if (write && draft) {
        await bridge.writeModelDefinition(draft);
        setDraft(undefined);
        useConsoleStore.getState().push("模型定义已保存并重新挂载地图", "info");
      } else {
        setDraft(await bridge.readModelDefinition(uid));
      }
      if (bridge === useEditorStore.getState().bridge) useEditorStore.getState().syncFromBridge();
    } catch (e) {
      setError((e as Error).message);
      useConsoleStore.getState().push((e as Error).message, "error");
    } finally {
      setBusy(false);
    }
  }

  const update = (edit: (model: ModelDocument["model"]) => void) =>
    setDraft((previous) => {
      if (!previous) return previous;
      const next = structuredClone(previous);
      edit(next.model);
      return next;
    });

  const model = draft?.model;
  const screen = model?.lod.metric === "screen_size";

  if (!model) {
    return (
      <div className="mesh-def-trigger-wrap">
        <Button size="sm" disabled={busy} onClick={() => void apply(false)}>
          {busy ? "正在读取…" : "编辑模型默认值"}
        </Button>
        {error && <Banner tone="warn">{error}</Banner>}
      </div>
    );
  }

  return (
    <ComponentCard
      title="Mesh 资产默认值"
      subtitle="所有引用此模型的实体共用"
      icon="sliders"
      accentColor="var(--kind-mesh)"
    >
      <PropertyRow label="源文件">
        <span className="ins-kv-muted">assets/meshes/{uid}.mesh.toml</span>
      </PropertyRow>

      <PropertyRow label="支持 Cluster 渲染">
        <input
          type="checkbox"
          aria-label="支持 Cluster 渲染"
          disabled={busy}
          checked={model.cluster_rendering ?? true}
          onChange={(e) => {
            const enabled = e.currentTarget.checked;
            update((m) => { m.cluster_rendering = enabled; });
          }}
        />
      </PropertyRow>
      <PropertyRow label="最大距离" rowClass="stack-narrow">
        <div className="mesh-line">
          <label className="fx-checkbox">
            <input
              type="checkbox"
              disabled={busy}
              checked={model.lod.lod_range == null}
              onChange={(e) => {
                const unlimited = e.currentTarget.checked;
                update((m) => {
                  m.lod.lod_range = unlimited ? null : 128;
                });
              }}
            />
            <span>不限</span>
          </label>
          {model.lod.lod_range != null && (
            <div style={{ flex: 1, minWidth: 80 }}>
              <DragNumberInput
                min={1}
                unit="m"
                disabled={busy}
                value={model.lod.lod_range}
                onCommit={(value) => update((m) => { m.lod.lod_range = value; })}
              />
            </div>
          )}
        </div>
      </PropertyRow>

      <PropertyRow label="入口档位">
        <select
          disabled={busy}
          value={model.lod.entry_lod}
          style={{ width: "100%", height: 24 }}
          onChange={(e) => {
            const value = Number(e.target.value);
            update((m) => {
              m.lod.entry_lod = value;
            });
          }}
        >
          {model.levels.map((_, i) => (
            <option key={i} value={i}>
              LOD{i}
            </option>
          ))}
        </select>
      </PropertyRow>

      {(["hysteresis_ratio", "preload_margin_ratio"] as const).map((key, i) => (
        <PropertyRow key={key} label={i ? "预取余量" : "滞回比例"}>
          <DragNumberInput
            disabled={busy}
            value={model.lod[key]}
            min={0}
            max={i ? 2 : 1}
            speed={0.01}
            onCommit={(value) => update((m) => { m.lod[key] = value; })}
          />
        </PropertyRow>
      ))}

      {model.slots.map((slot, i) => (
        <div key={slot.id} className="struct-subbox">
          <div className="subbox-head">
            <span className="subbox-title">共享槽 · {slot.id}</span>
          </div>
          <div className="subbox-body">
            <PropertyRow label="槽名称" compactLabel>
              <input
                aria-label={"槽名称 " + slot.id}
                value={slot.display_name}
                disabled={busy}
                onChange={(e) => {
                  const name = e.target.value;
                  update((m) => {
                    m.slots[i].display_name = name;
                  });
                }}
              />
            </PropertyRow>
            <PropertyRow label="默认材质" rowClass="stack-narrow">
              <AssetRefInput
                label="默认材质"
                assetKind="Material"
                nullable
                disabled={busy}
                value={slot.default_material}
                onChange={(nextUid) => update((m) => { m.slots[i].default_material = nextUid; })}
              />
            </PropertyRow>
          </div>
        </div>
      ))}

      {model.levels.map((level, i) => (
        <div className="struct-subbox" key={i}>
          <div className="subbox-head">
            <span className="subbox-title">LOD{i}</span>
            {model.lod.thresholds[i] != null && (
              <div style={{ width: 96 }}>
                <DragNumberInput
                  min={0}
                  disabled={busy}
                  unit={screen ? undefined : "m"}
                  speed={screen ? 0.005 : 0.1}
                  value={model.lod.thresholds[i]}
                  onCommit={(value) => update((m) => { m.lod.thresholds[i] = value; })}
                />
              </div>
            )}
          </div>
          <div className="subbox-body">
            <span className="ins-kv-muted">{level.geometry}</span>
            {[...new Set(level.ranges)].map((id) => {
              const exception = level.exceptions?.find((s) => s.id === id);
              const base = model.slots.find((s) => s.id === id)!;
              return (
                <div key={id} className="mesh-override-box">
                  <PropertyRow label={`单档覆盖 · ${id}`}>
                    <ToggleSwitch
                      disabled={busy}
                      checked={Boolean(exception)}
                      onChange={() =>
                        update((m) => {
                          const list = m.levels[i].exceptions ?? [];
                          m.levels[i].exceptions = exception
                            ? list.filter((s) => s.id !== id)
                            : [...list, { ...base }];
                        })
                      }
                    />
                  </PropertyRow>
                  {exception && (
                    <AssetRefInput
                      label="单档默认材质"
                      assetKind="Material"
                      nullable
                      disabled={busy}
                      value={exception.default_material}
                      onChange={(nextUid) =>
                        update((m) => {
                          m.levels[i].exceptions!.find((s) => s.id === id)!.default_material = nextUid;
                        })
                      }
                    />
                  )}
                </div>
              );
            })}
          </div>
        </div>
      ))}

      <div className="mesh-line">
        <Button
          size="sm"
          disabled={busy}
          onClick={() => {
            setDraft(undefined);
            setError("");
          }}
        >
          取消
        </Button>
        <Button size="sm" variant="primary" disabled={busy} onClick={() => void apply(true)}>
          保存模型并重载地图
        </Button>
      </div>
      {error && <Banner tone="warn">{error}</Banner>}
    </ComponentCard>
  );
}
