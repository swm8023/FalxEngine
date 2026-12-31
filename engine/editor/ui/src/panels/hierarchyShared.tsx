import React from "react";
import type { DropdownEntry } from "@/components/Dropdown";
import type { IconName } from "@/components/Icon";
import { Banner } from "@/components/ui";
import type { SceneEntity } from "@/core/types";

export type EntityFilterKind = "all" | "mesh" | "light" | "camera" | "env";

export const HIERARCHY_FILTERS: ReadonlyArray<readonly [EntityFilterKind, string]> = [
  ["all", "全部"],
  ["mesh", "网格"],
  ["light", "光源"],
  ["camera", "相机"],
  ["env", "环境"],
];

export type DropZone = "before" | "inside" | "after";

export function computeDropZone(ev: React.DragEvent<HTMLElement>): DropZone {
  const rect = ev.currentTarget.getBoundingClientRect();
  if (rect.height <= 0) return "inside";
  const y = (ev.clientY - rect.top) / rect.height;
  if (y < 0.25) return "before";
  if (y > 0.75) return "after";
  return "inside";
}

export function entityKindKey(e: SceneEntity): EntityFilterKind | "node" {
  if (e.light) return "light";
  if (e.camera) return "camera";
  if (e.environment) return "env";
  if (e.mesh_renderer) return "mesh";
  return "node";
}

export interface EntityVisualMeta {
  icon: IconName;
  color: string;
  tag: string;
}

export function entityVisualMeta(e: SceneEntity): EntityVisualMeta {
  const cellBox = e.components?.["falx.cell_box"] as
    | { mode?: string; always_loaded?: boolean }
    | undefined;
  if (cellBox) {
    if (cellBox.mode === "persistent") {
      return { icon: "box", color: "var(--info-text)", tag: "Persistent" };
    }
    if (!cellBox.mode || cellBox.mode === "auto_partition") {
      return { icon: "box", color: "var(--kind-anim)", tag: "Streaming" };
    }
    return {
      icon: "box",
      color: cellBox.always_loaded ? "var(--warn-text)" : "var(--ok-text)",
      tag: cellBox.always_loaded ? "Box·Always" : "CellBox",
    };
  }
  if (e.components?.["falx.level"]) {
    return { icon: "map", color: "var(--kind-material)", tag: "Level" };
  }
  const lod = e.components?.["falx.lod"] as { represents_group?: number | null } | undefined;
  if (e.light) {
    return { icon: "light", color: "var(--kind-light)", tag: e.light.kind.slice(0, 3) };
  }
  if (e.camera) return { icon: "camera", color: "var(--kind-camera)", tag: "Cam" };
  if (e.environment) return { icon: "globe", color: "var(--kind-ibl)", tag: "Env" };
  if (lod?.represents_group != null) {
    return { icon: "layers", color: "var(--accent-text)", tag: "HLOD" };
  }
  if (e.mesh_renderer) return { icon: "cube", color: "var(--kind-mesh)", tag: "Mesh" };
  if (e.components?.["falx.ui_document"]) {
    return { icon: "layout", color: "var(--kind-texture)", tag: "UI" };
  }
  if (e.components?.["falx.behaviors"]) {
    return { icon: "code", color: "var(--kind-shader)", tag: "Rust" };
  }
  if (e.components?.["falx.load_mode"]) {
    return { icon: "download", color: "var(--info-text)", tag: "Load" };
  }
  return { icon: "layers", color: "var(--text-secondary)", tag: "Node" };
}

export function buildAddEntityItems(
  addEntity: (kind: string, parentId?: number) => unknown,
  parentId?: number
): DropdownEntry[] {
  return [
    { section: "基础几何体" },
    { id: "add-cube", label: "立方体 (Cube)", icon: "cube", onClick: () => addEntity("cube", parentId) },
    { id: "add-sphere", label: "球体 (Sphere)", icon: "cube", onClick: () => addEntity("sphere", parentId) },
    { id: "add-plane", label: "平面 (Plane)", icon: "cube", onClick: () => addEntity("plane", parentId) },
    { divider: true },
    { section: "光源、相机与容器" },
    { id: "add-camera", label: "相机 (Camera)", icon: "camera", onClick: () => addEntity("camera", parentId) },
    { id: "add-dir-light", label: "方向光 (Directional)", icon: "light", onClick: () => addEntity("directional_light", parentId) },
    { id: "add-point-light", label: "点光源 (Point)", icon: "light", onClick: () => addEntity("point_light", parentId) },
    { id: "add-spot-light", label: "聚光灯 (Spot)", icon: "light", onClick: () => addEntity("spot_light", parentId) },
    { id: "add-empty", label: "空节点 (Group)", icon: "layers", onClick: () => addEntity("empty", parentId) },
    { divider: true },
    { section: "流送与分区域" },
    { id: "add-persistent-cell", label: "Persistent Cell (常驻域)", icon: "box", onClick: () => addEntity("persistent_cell", 0) },
    { id: "add-streaming-cell", label: "Streaming Cell (自动分桶)", icon: "box", onClick: () => addEntity("streaming_cell", 0) },
    { id: "add-cell-box", label: "Manual CellBox (手动流送盒)", icon: "box", onClick: () => addEntity("cell_box", parentId) },
  ];
}

export const HierarchyPlayLockBanner: React.FC = () => (
  <div className="hier-banner-wrap">
    <Banner id="hierarchy-play-lock" tone="warn">
      Play Mode 运行中（层级只读锁定）
    </Banner>
  </div>
);
