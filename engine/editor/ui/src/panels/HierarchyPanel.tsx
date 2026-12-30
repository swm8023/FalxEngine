import { confirmRemoval } from "@/core/entityReferences";
import { startEntityDrag } from "@/core/volumeScene";
import React, { useMemo, useState } from "react";
import { Icon } from "@/components/Icon";
import { Dropdown } from "@/components/Dropdown";
import { useContextMenuStore } from "@/components/ContextMenu";
import { useShallow } from "zustand/react/shallow";
import { useEditorStore } from "@/core/editorStore";
import { levelState, useStreamingStore, type MountedEntitySnapshot } from "@/core/streamingStore";
import { useWorkbenchStore } from "@/core/workbenchStore";
import { useConsoleStore } from "@/core/consoleStore";
import type { SceneEntity } from "@/core/types";

type EntityFilterKind = "all" | "mesh" | "light" | "camera" | "env";

function entityKindKey(e: SceneEntity): EntityFilterKind | "node" {
  if (e.light) return "light";
  if (e.camera) return "camera";
  if (e.environment) return "env";
  if (e.mesh_renderer) return "mesh";
  return "node";
}

function entityIconName(e: SceneEntity) {
  const cellBox = e.components?.["falx.cell_box"] as
    | { mode?: string; always_loaded?: boolean }
    | undefined;
  if (cellBox) {
    if (cellBox.mode === "persistent") {
      return { icon: "folder" as const, color: "#38bdf8", tag: "Persistent" };
    }
    if (!cellBox.mode || cellBox.mode === "auto_partition") {
      return { icon: "folder" as const, color: "#a78bfa", tag: "Streaming" };
    }
    return {
      icon: "folder" as const,
      color: cellBox.always_loaded ? "#f59e0b" : "#34d399",
      tag: cellBox.always_loaded ? "Box·Always" : "CellBox",
    };
  }
  if (e.components?.["falx.level"]) {
    return { icon: "folder" as const, color: "#fb923c", tag: "Level" };
  }
  const lod = e.components?.["falx.lod"] as { represents_group?: number | null } | undefined;
  if (e.light) return { icon: "light" as const, color: "var(--kind-light)", tag: e.light.kind.slice(0, 3) };
  if (e.camera) return { icon: "camera" as const, color: "var(--kind-camera)", tag: "Cam" };
  if (e.environment) return { icon: "globe" as const, color: "var(--kind-ibl)", tag: "Env" };
  if (lod?.represents_group != null) return { icon: "cube" as const, color: "#60a5fa", tag: "HLOD" };
  if (e.mesh_renderer) return { icon: "cube" as const, color: "var(--kind-mesh)", tag: "Mesh" };
  if (e.components?.["falx.ui_document"]) return { icon: "folder" as const, color: "#2dd4bf", tag: "UI" };
  if (e.components?.["falx.behaviors"]) return { icon: "folder" as const, color: "#facc15", tag: "Rust" };
  return { icon: "folder" as const, color: "var(--text-secondary)", tag: "Node" };
}

import { MapHierarchy } from "./MapHierarchy";

export const HierarchyPanel: React.FC = () => {
  const maps = useEditorStore(s => s.ready && s.bridge?.maps);
  return maps ? <MapHierarchy maps={maps} /> : <DocumentHierarchy />;
};

const DocumentHierarchy: React.FC = () => {
  const {
    bridge,
    snapshot,
    selectedEntityId,
    playStatus,
    selectEntity,
    syncFromBridge,
  } = useEditorStore(
    useShallow((s) => ({
      bridge: s.bridge,
      snapshot: s.snapshot,
      selectedEntityId: s.selectedEntityId,
      playStatus: s.playStatus,
      selectEntity: s.selectEntity,
      syncFromBridge: s.syncFromBridge,
    }))
  );
  const playLocked = playStatus !== "editing";
  const setRegionOpen = useWorkbenchStore((s) => s.setRegionOpen);
  const pushLog = useConsoleStore((s) => s.push);
  const showContextMenu = useContextMenuStore((s) => s.show);

  const [search, setSearch] = useState("");
  const [filter, setFilter] = useState<EntityFilterKind>("all");
  const [collapsed, setCollapsed] = useState<Set<number>>(() => new Set());
  const [renamingId, setRenamingId] = useState<number | null>(null);
  const [renameDraft, setRenameDraft] = useState("");
  const [dragOverId, setDragOverId] = useState<number | null>(null);
  const [dropRootActive, setDropRootActive] = useState(false);

  const scenes = useMemo(
    () => (snapshot.assets || []).filter((a) => a.kind === "Scene" && !a.builtin),
    [snapshot.assets]
  );

  const entities = snapshot.scene?.entities || [];
  React.useEffect(() => {
    if (selectedEntityId === null || document.activeElement?.id !== "viewport") return;
    setCollapsed(previous => {
      if (!previous.size) return previous;
      const next = new Set(previous);
      let id = entities.find(e => e.id === selectedEntityId)?.parent;
      while (id) {
        next.delete(id);
        id = entities.find(e => e.id === id)?.parent;
      }
      return next;
    });
    const frame = requestAnimationFrame(() =>
      document.querySelector(`.tree-row[data-id="${selectedEntityId}"]`)?.scrollIntoView({ block: "nearest" }));
    return () => cancelAnimationFrame(frame);
  }, [selectedEntityId]);
  const childrenByParent = useMemo(() => {
    const map = new Map<number, SceneEntity[]>();
    for (const e of entities) {
      const k = e.parent ?? 0;
      const list = map.get(k);
      if (list) list.push(e);
      else map.set(k, [e]);
    }
    for (const list of map.values()) list.sort((a, b) => (a.order ?? 0) - (b.order ?? 0));
    return map;
  }, [entities]);

  const streaming = useStreamingStore((s) => s.snapshot);
  const request = useStreamingStore((s) => s.request);
  const refreshStreaming = useStreamingStore((s) => s.refresh);
  const [mountedSelection, selectMounted] = useState<string | null>(null);
  const hasLevels = entities.some((e) => !!e.components?.["falx.level"]);
  React.useEffect(() => {
    if (!hasLevels || playLocked) return;
    refreshStreaming();
    const timer = window.setInterval(refreshStreaming, 650);
    return () => window.clearInterval(timer);
  }, [hasLevels, playLocked, refreshStreaming, snapshot.activeScene]);
  React.useEffect(() => selectMounted(null), [snapshot.activeScene]);
  React.useEffect(() => { if (selectedEntityId !== null) selectMounted(null); }, [selectedEntityId]);
  const mountedTree = useMemo(() => {
    const tree = new Map<string, MountedEntitySnapshot[]>();
    if (hasLevels && !playLocked) {
      for (const item of streaming?.mounted_entities ?? []) {
        const siblings = tree.get(item.parent);
        if (siblings) siblings.push(item);
        else tree.set(item.parent, [item]);
      }
    }
    return tree;
  }, [streaming, hasLevels, playLocked]);
  const levels = useMemo(() => new Map((streaming?.levels ?? []).map((level) => [level.path, level])), [streaming]);
  const focus = (id: number) => {
    const canvas = document.getElementById("viewport");
    if (canvas && canvas.clientHeight > 0) bridge?.focusEntity?.(id, canvas.clientWidth / canvas.clientHeight);
  };
  const renderMounted = (path: string, depth: number): React.ReactNode => mountedTree.get(path)?.map((child) => {
    const level = levels.get(child.path);
    return (
      <React.Fragment key={child.path}>
        <div role="treeitem" aria-selected={mountedSelection === child.path}
          className={`tree-row${mountedSelection === child.path ? " selected" : ""}${level && !level.active ? " dimmed" : ""}`}
          style={{ paddingLeft: 22 + 15 * depth }} title={level?.failure || `外部文件 · ${child.path}`}
          draggable={!playLocked}
          onDragStart={ev => startEntityDrag(ev.dataTransfer, snapshot.activeScene, { key: child.path })}
          onClick={() => { selectEntity(null); selectMounted(child.path); }}
          onContextMenu={(event) => {
            event.preventDefault();
            showContextMenu(event.clientX, event.clientY, [{
              label: child.pinned ? "解除固定实体" : "固定实体",
              onClick: () => request(child.path, child.pinned ? "unpin_entity" : "pin_entity"),
            }]);
          }}>
          <Icon name={level ? "folder" : "cube"} size="sm" />
          <span className="tree-name">{child.name}</span>
          <span className="tree-tag">{child.pinned ? "已固定" : level ? levelState(level) : "外部"}</span>
        </div>
        {renderMounted(child.path, depth + 1)}
      </React.Fragment>
    );
  });

  const query = search.trim().toLowerCase();

  const matchesSelf = (e: SceneEntity) => {
    if (filter !== "all" && entityKindKey(e) !== filter) return false;
    if (query && !e.name.toLowerCase().includes(query)) return false;
    return true;
  };

  const hasMatchingBranch = (e: SceneEntity): boolean =>
    matchesSelf(e) || (childrenByParent.get(e.id) || []).some(hasMatchingBranch);

  const addEntity = (kind: string, parentId = selectedEntityId || 0, assetUid = "") => {
    if (!bridge || playLocked) return;
    try {
      bridge.addEntity(kind, parentId, assetUid);
      syncFromBridge();
    } catch (err) {
      pushLog((err as Error).message, "error");
    }
  };

  const duplicateEntity = (id: number) => {
    if (!bridge || playLocked) return;
    try {
      const createdId = bridge.duplicateEntity(id);
      syncFromBridge();
      if (createdId) selectEntity(createdId);
      pushLog(`已复制节点 #${id}`, "info");
    } catch (err) {
      pushLog((err as Error).message, "error");
    }
  };

  const deleteEntity = (id: number) => {
    if (!bridge || playLocked) return;
    try {
      if (!confirmRemoval(entities, id)) return;
      bridge.deleteEntity(id);
      if (selectedEntityId === id) selectEntity(null);
      syncFromBridge();
    } catch (err) {
      pushLog((err as Error).message, "error");
    }
  };

  const startRename = (e: SceneEntity) => {
    setRenamingId(e.id);
    setRenameDraft(e.name);
  };

  const commitRename = (e: SceneEntity) => {
    const next = renameDraft.trim();
    setRenamingId(null);
    if (!bridge || !next || next === e.name) return;
    try {
      bridge.renameEntity(e.id, next);
      syncFromBridge();
    } catch (err) {
      pushLog((err as Error).message, "error");
    }
  };

  const toggleCollapse = (id: number) => {
    setCollapsed((prev) => {
      const next = new Set(prev);
      if (next.has(id)) next.delete(id);
      else next.add(id);
      return next;
    });
  };

  const renderNodes = (parentId: number, depth: number, ancestorHidden: boolean): React.ReactNode[] => {
    const list = childrenByParent.get(parentId) || [];
    const out: React.ReactNode[] = [];
    for (const e of list) {
      if (!hasMatchingBranch(e)) continue;
      const children = childrenByParent.get(e.id) || [];
      const path = String(e.id);
      const level = !playLocked && e.components?.["falx.level"] ? levels.get(path) : undefined;
      const hasChildren = children.length > 0 || mountedTree.has(path);
      const isCollapsed = collapsed.has(e.id) && !query && filter === "all";
      const effHidden = ancestorHidden || !e.visible;
      const meta = entityIconName(e);

      out.push(
        <div
          key={e.id}
          className={`tree-row${e.id === selectedEntityId ? " selected" : ""}${effHidden || (level && !level.active) ? " dimmed" : ""}${
            dragOverId === e.id ? " drag-target" : ""
          }`}
          style={{ paddingLeft: 4 + depth * 15 }}
          data-id={e.id}
          role="treeitem"
          aria-selected={e.id === selectedEntityId}
          draggable={renamingId !== e.id}
          onClick={() => selectEntity(e.id)}
          onDoubleClick={() => e.components?.["falx.level"] ? focus(e.id) : startRename(e)}
          onContextMenu={(ev) => {
            ev.preventDefault();
            selectEntity(e.id);
            showContextMenu(ev.clientX, ev.clientY, [
              ...(level ? [
                { label: level.loads ? "卸载 Level" : "加载 Level", onClick: () => request(path, level.loads ? "unload" : "load") },
                { label: level.pins ? "解除固定 Level" : "固定整个 Level", onClick: () => request(path, level.pins ? "unpin" : "pin") },
                { label: "聚焦", shortcut: "F", onClick: () => focus(e.id) },
              ] : []),
              { label: "新建子立方体", onClick: () => addEntity("cube", e.id) },
              { label: "新建空子节点", onClick: () => addEntity("empty", e.id) },
              { label: "新建子 CellBox", onClick: () => addEntity("cell_box", e.id) },
              { divider: true },
              { label: "重命名", shortcut: "F2", onClick: () => startRename(e) },
              { label: "复制节点", shortcut: "Ctrl+D", onClick: () => duplicateEntity(e.id) },
              {
                label: e.visible ? "隐藏节点" : "显示节点",
                onClick: () => {
                  if (!bridge) return;
                  try {
                    bridge.setVisibility(e.id, !e.visible);
                    syncFromBridge();
                  } catch (err) {
                    pushLog((err as Error).message, "error");
                  }
                },
              },
              { divider: true },
              { label: "删除节点", shortcut: "Del", danger: true, onClick: () => deleteEntity(e.id) },
            ]);
          }}
          onDragStart={(ev) => {
            startEntityDrag(ev.dataTransfer, snapshot.activeScene, e.id);
          }}
          onDragOver={(ev) => {
            ev.preventDefault();
            ev.stopPropagation();
            if (dragOverId !== e.id) setDragOverId(e.id);
          }}
          onDragLeave={() => {
            if (dragOverId === e.id) setDragOverId(null);
          }}
          onDrop={async (ev) => {
            ev.preventDefault();
            ev.stopPropagation();
            setDragOverId(null);
            setDropRootActive(false);
            if (!bridge) return;
            const draggedId = Number(ev.dataTransfer.getData("application/x-falx-entity"));
            if (draggedId && draggedId !== e.id) {
              try {
                const rect = ev.currentTarget.getBoundingClientRect();
                const y = (ev.clientY - rect.top) / rect.height;
                if (y < 0.25 || y > 0.75) {
                  const siblings = list.filter(node => node.id !== draggedId);
                  bridge.moveEntity(draggedId, e.parent ?? 0, siblings.indexOf(e) + (y > 0.75 ? 1 : 0));
                } else {
                  bridge.reparentEntity(draggedId, e.id);
                }
                setCollapsed((prev) => {
                  const n = new Set(prev);
                  n.delete(e.id);
                  return n;
                });
                syncFromBridge();
              } catch (err) {
                pushLog((err as Error).message, "error");
              }
              return;
            }
            const rawAsset = ev.dataTransfer.getData("application/x-falx-asset");
            if (rawAsset) {
              try {
                const asset = JSON.parse(rawAsset) as { uid: string; kind: string };
                if (asset.kind === "Mesh") {
                  await bridge.readAssetDocument?.(asset.uid);
                  bridge.addEntity("mesh", e.id, asset.uid);
                  syncFromBridge();
                } else if (asset.kind === "Material" && e.mesh_renderer) {
                  bridge.setEntityMaterial(e.id, 0, asset.uid);
                  syncFromBridge();
                }
              } catch (err) {
                pushLog((err as Error).message, "error");
              }
            }
          }}
        >
          <button
            type="button"
            className={`tree-caret${!hasChildren ? " leaf" : ""}${isCollapsed ? " collapsed" : ""}`}
            onClick={(ev) => {
              ev.stopPropagation();
              toggleCollapse(e.id);
            }}
          >
            <Icon name="chevronDown" size="sm" />
          </button>

          <Icon name={meta.icon} size="sm" style={{ color: meta.color }} />

          {renamingId === e.id ? (
            <input
              className="tree-rename-input"
              value={renameDraft}
              autoFocus
              onClick={(ev) => ev.stopPropagation()}
              onChange={(ev) => setRenameDraft(ev.target.value)}
              onBlur={() => commitRename(e)}
              onKeyDown={(ev) => {
                if (ev.key === "Enter") commitRename(e);
                if (ev.key === "Escape") setRenamingId(null);
              }}
            />
          ) : (
            <span className="tree-name" title="拖到行首或行尾排序，拖到中间设为子节点">{e.name}{e.components?.["falx.editor_only"] ? " · 仅编辑器" : ""}</span>
          )}

          <span className="tree-tag" title={level?.failure || level?.scene}>{level ? levelState(level) : meta.tag}</span>

          <button
            type="button"
            className={`tree-vis${!e.visible ? " is-hidden" : ""}`}
            title={e.visible ? "隐藏节点" : "显示节点"}
            onClick={(ev) => {
              ev.stopPropagation();
              if (!bridge) return;
              try {
                bridge.setVisibility(e.id, !e.visible);
                syncFromBridge();
              } catch (err) {
                pushLog((err as Error).message, "error");
              }
            }}
          >
            <Icon name={e.visible ? "eye" : "eyeOff"} size="sm" />
          </button>
        </div>
      );

      if (!isCollapsed) {
        out.push(...renderNodes(e.id, depth + 1, effHidden));
        if (mountedTree.has(path)) out.push(renderMounted(path, depth + 1));
      }
    }
    return out;
  };

  return (
    <div style={{ display: "flex", flexDirection: "column", height: "100%", minHeight: 0 }}>
      <div className="panel-header">
        <div className="panel-title">场景层级</div>
        <select
          id="scene-select"
          aria-label="活动场景"
          style={{ height: 21, fontSize: 11, maxWidth: 112 }}
          value={snapshot.activeScene}
          onFocus={() => {
            void bridge?.queryAssets?.("", "", "Scene").then(syncFromBridge)
              .catch(err => pushLog(err.message, "error"));
          }}
          onChange={ev => {
            const target = scenes.find(scene => scene.uid === ev.target.value);
            if (target) useEditorStore.getState().openAssetTab(target);
          }}
        >
          {scenes.map((s) => (
            <option key={s.uid} value={s.uid}>
              {s.packagePath.split("/").at(-1)}
            </option>
          ))}
        </select>
        <div className="panel-header-spacer" />
        <button
          type="button"
          className="btn ghost xs icon-only"
          title="收起左侧面板"
          onClick={() => setRegionOpen("left", false)}
        >
          <Icon name="chevronLeft" size="sm" />
        </button>
      </div>

      {playLocked && (
        <div
          id="hierarchy-play-lock"
          style={{
            margin: "6px 8px 0",
            padding: "6px 8px",
            borderRadius: 6,
            background: "rgba(250, 204, 21, 0.12)",
            border: "1px solid rgba(250, 204, 21, 0.35)",
            color: "#fde68a",
            fontSize: 11.5,
          }}
        >
          Play Mode 运行中（层级只读锁定）
        </div>
      )}

      <div
        className="panel-toolbar"
        style={playLocked ? { pointerEvents: "none", opacity: 0.55 } : undefined}
      >
        <div className="search-wrap">
          <Icon name="search" size="sm" />
          <input
            id="hier-search"
            type="search"
            placeholder="搜索节点…"
            value={search}
            onChange={(ev) => setSearch(ev.target.value)}
          />
        </div>
        <Dropdown
          triggerId="hier-add-btn"
          triggerClassName="btn primary xs"
          triggerTitle="创建场景节点"
          triggerContent={
            <>
              <Icon name="plus" size="sm" />
              添加
            </>
          }
          items={[
            { section: "基础几何体" },
            { id: "add-cube", label: "立方体 (Cube)", onClick: () => addEntity("cube") },
            { id: "add-sphere", label: "球体 (Sphere)", onClick: () => addEntity("sphere") },
            { id: "add-plane", label: "平面 (Plane)", onClick: () => addEntity("plane") },
            { divider: true },
            { section: "光源与容器" },
            { id: "add-dir-light", label: "方向光 (Directional)", onClick: () => addEntity("directional_light") },
            { id: "add-point-light", label: "点光源 (Point)", onClick: () => addEntity("point_light") },
            { id: "add-spot-light", label: "聚光灯 (Spot)", onClick: () => addEntity("spot_light") },
            { id: "add-empty", label: "空节点 (Group)", onClick: () => addEntity("empty") },
            { divider: true },
            { section: "流送与分区域" },
            { id: "add-persistent-cell", label: "Persistent Cell (常驻域)", onClick: () => addEntity("persistent_cell", 0) },
            { id: "add-streaming-cell", label: "Streaming Cell (自动分桶)", onClick: () => addEntity("streaming_cell", 0) },
            { id: "add-cell-box", label: "Manual CellBox (手动流送盒)", onClick: () => addEntity("cell_box") },
          ]}
        />
      </div>

      <div className="filter-chips" id="hier-filters">
        {(
          [
            ["all", "全部"],
            ["mesh", "网格"],
            ["light", "光源"],
            ["camera", "相机"],
            ["env", "环境"],
          ] as const
        ).map(([k, lbl]) => (
          <button
            key={k}
            type="button"
            className={`chip${filter === k ? " active" : ""}`}
            onClick={() => setFilter(k)}
          >
            {lbl}
          </button>
        ))}
      </div>

      <div
        id="objects"
        className={`tree-scroll${dropRootActive ? " drop-root" : ""}`}
        style={playLocked ? { pointerEvents: "none", opacity: 0.65 } : undefined}
        role="tree"
        aria-label="场景对象"
        onDragOver={(ev) => {
          ev.preventDefault();
          if (!dropRootActive) setDropRootActive(true);
        }}
        onDragLeave={() => setDropRootActive(false)}
        onDrop={(ev) => {
          ev.preventDefault();
          setDropRootActive(false);
          setDragOverId(null);
          if (!bridge) return;
          const draggedId = Number(ev.dataTransfer.getData("application/x-falx-entity"));
          if (draggedId) {
            try {
              bridge.reparentEntity(draggedId, 0);
              syncFromBridge();
            } catch (err) {
              pushLog((err as Error).message, "error");
            }
          }
        }}
      >
        {renderNodes(0, 0, false)}
        <div className="tree-root-drop-hint">拖拽节点到此处解绑回根节点 · 右键查看更多操作</div>
      </div>
    </div>
  );
};
