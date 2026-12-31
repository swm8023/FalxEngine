import React, { useEffect, useSyncExternalStore } from "react";
import { Icon } from "@/components/Icon";
import { ComponentCard } from "@/components/properties/ComponentCard";
import { PropertyRow } from "@/components/properties/PropertySheet";
import { VectorInput } from "@/components/properties/VectorInput";
import { Badge, Button, EmptyState } from "@/components/ui";
import { useEditorStore } from "@/core/editorStore";
import { useConsoleStore } from "@/core/consoleStore";
import type { MapClient } from "@/core/mapClient";
import type { SceneEntity } from "@/core/types";
import { MeshRendererInspector } from "./MeshRendererInspector";
import { ComponentInspector } from "../ComponentInspector";

const deg = (r: number) => Number(((r * 180) / Math.PI).toFixed(2));
const rad = (d: number) => (d * Math.PI) / 180;

const MAP_TRANSFORM_ROWS = [
  ["translation", "位置", "m", 0.05, 0.1],
  ["rotation", "旋转", "°", 0.5, 2.0],
  ["scale", "缩放", "", 0.05, 0.05],
] as const;

export function MapInspector({
  maps,
  searchQuery,
  showDescriptions,
  TransformSection,
}: {
  maps: MapClient;
  searchQuery: string;
  showDescriptions: boolean;
  TransformSection: React.ComponentType<{
    entity: SceneEntity;
    searchQuery: string;
    showDescriptions: boolean;
    disabled: boolean;
  }>;
}) {
  useSyncExternalStore(maps.listen, maps.snapshot);
  useEffect(() => maps.watch("inspector"), [maps]);
  const editing = useEditorStore((s) => s.playStatus === "editing");
  const readOnly = useEditorStore((s) => s.isReadOnly) || !editing;
  const node = maps.tree.selected;
  if (!node) {
    return (
      <EmptyState
        id="empty-selection"
        icon="sliders"
        title="未选择实体"
        description="选择左侧场景层级中的实体以检查与编辑组件。"
      />
    );
  }

  const current = maps.selected;
  if (!current || current.row.entity !== node.live?.entity) {
    return (
      <ComponentCard
        title={node.name}
        icon={node.cell ? "box" : "layers"}
        accentColor="var(--info-text)"
        badge={node.live ? "读取中" : node.cell ? "未流入" : "分区"}
      >
        <div className="model-note">
          {node.live
            ? "正在读取实体组件…"
            : node.cell
            ? "尚未流入 · 双击或按 F 聚焦以加载该分区"
            : "分区标记节点"}
        </div>
        {node.cell && (
          <PropertyRow label="所属 Cell">
            <span className="ins-kv-mono">{node.cell}</span>
          </PropertyRow>
        )}
      </ComponentCard>
    );
  }

  const { row, transform, mesh_renderer } = current;
  const disabled = readOnly || row.path?.length !== 1;
  const entity = maps.selectedEntity;

  async function openOwner() {
    if (!editing || !current?.source_map || !row.path) return;
    const state = useEditorStore.getState();
    try {
      await state.bridge?.switchScene(current.source_map);
      state.syncFromBridge();
      state.selectEntity(row.path[row.path.length - 1]);
      maps.refresh();
      maps.focusAfterOpen(String(row.path[row.path.length - 1]));
    } catch (error) {
      useConsoleStore.getState().push(String(error), "error");
    }
  }

  function apply(action: () => void) {
    if (disabled) return;
    try {
      action();
      maps.refresh();
      useEditorStore.getState().syncFromBridge();
    } catch (error) {
      useConsoleStore.getState().push(String(error), "error");
    }
  }

  return (
    <div className="inspector-stack">
      <div className="ins-hero">
        <div className="ins-hero-icon" style={{ color: "var(--kind-mesh)" }}>
          <Icon name={node.live?.level ? "map" : mesh_renderer ? "cube" : "layers"} />
        </div>
        <div className="ins-hero-main">
          <input
            id="ins-name"
            aria-label="实体名称"
            key={row.entity + row.name}
            defaultValue={row.name}
            disabled={disabled}
            style={{ fontWeight: 600, height: 22 }}
            onKeyDown={(e) => {
              if (e.key === "Enter") e.currentTarget.blur();
            }}
            onBlur={(e) => {
              const value = e.target.value.trim();
              if (value && value !== row.name) apply(() => maps.edit("falx.name", { value }));
            }}
          />
          <span className="ins-hero-sub">
            {node.key} · {row.visible ? "显示" : "隐藏"}
            {node.cell ? ` · Cell ${node.cell}` : ""}
          </span>
        </div>
        <div className="ins-hero-actions">
          {disabled && <Badge tone="warn">只读</Badge>}
          {editing && current.source_map && row.path && row.path.length > 1 && (
            <Button size="sm" onClick={() => void openOwner()}>
              打开所属关卡
            </Button>
          )}
        </div>
      </div>

      {!entity && transform && (
        <ComponentCard
          dataComponentKey="falx.transform"
          title="Transform"
          subtitle="局部姿态"
          icon="move"
          accentColor="var(--accent-hover)"
        >
          {MAP_TRANSFORM_ROWS.map(([field, label, unit, step, speed]) => {
            const raw = transform[field];
            const displayVal = field === "rotation" ? raw.map(deg) : raw;
            return (
              <PropertyRow
                key={field}
                label={label}
                compactLabel
                rowClass="vec3-row"
                showLabelUnit
                unit={unit || undefined}
                fieldKey={field}
                typeLabel="vec3"
              >
                <VectorInput
                  disabled={disabled}
                  value={displayVal}
                  step={step}
                  speed={speed}
                  idPrefix={`map-${field}`}
                  onCommit={(next) => {
                    const stored = field === "rotation" ? next.map(rad) : next;
                    apply(() =>
                      maps.command("transform", {
                        path: row.path,
                        value: { ...transform, [field]: stored },
                        commit: true,
                      })
                    );
                  }}
                />
              </PropertyRow>
            );
          })}
        </ComponentCard>
      )}

      {entity ? (
        <React.Fragment key={node.key}>
          <TransformSection
            entity={entity}
            searchQuery={searchQuery}
            showDescriptions={showDescriptions}
            disabled={disabled}
          />
          <ComponentInspector
            entity={entity}
            searchQuery={searchQuery}
            showDescriptions={showDescriptions}
            disabled={disabled}
          />
        </React.Fragment>
      ) : (
        mesh_renderer && (
          <MeshRendererInspector
            key={node.key + mesh_renderer.model.uid}
            maps={maps}
            view={mesh_renderer}
            disabled={disabled}
          />
        )
      )}
    </div>
  );
}
