import { confirmRemoval } from "@/core/entityReferences";
import React, { useMemo, useState } from "react";
import { Icon } from "@/components/Icon";
import { Dropdown } from "@/components/Dropdown";
import { useContextMenuStore } from "@/components/ContextMenu";
import { useShallow } from "zustand/react/shallow";
import { useEditorStore } from "@/core/editorStore";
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
  const sectionBox = e.components?.["falx.section_box"] as
    | { mode?: string; always_loaded?: boolean }
    | undefined;
  if (sectionBox) {
    if (sectionBox.mode === "persistent") {
      return { icon: "folder" as const, color: "#38bdf8", tag: "Persistent" };
    }
    if (!sectionBox.mode || sectionBox.mode === "auto_partition") {
      return { icon: "folder" as const, color: "#a78bfa", tag: "Streaming" };
    }
    return {
      icon: "folder" as const,
      color: sectionBox.always_loaded ? "#f59e0b" : "#34d399",
      tag: sectionBox.always_loaded ? "Box·Always" : "SectionBox",
    };
  }
  if (e.components?.["falx.level_ref"]) {
    return { icon: "folder" as const, color: "#fb923c", tag: "LevelRef" };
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

export const HierarchyPanel: React.FC = () => {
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
      const hasChildren = children.length > 0;
      const isCollapsed = collapsed.has(e.id) && !query && filter === "all";
      const effHidden = ancestorHidden || !e.visible;
      const meta = entityIconName(e);

      out.push(
        <div
          key={e.id}
          className={`tree-row${e.id === selectedEntityId ? " selected" : ""}${effHidden ? " dimmed" : ""}${
            dragOverId === e.id ? " drag-target" : ""
          }`}
          style={{ paddingLeft: 4 + depth * 15 }}
          data-id={e.id}
          role="treeitem"
          aria-selected={e.id === selectedEntityId}
          draggable={renamingId !== e.id}
          onClick={() => selectEntity(e.id)}
          onDoubleClick={() => startRename(e)}
          onContextMenu={(ev) => {
            ev.preventDefault();
            selectEntity(e.id);
            showContextMenu(ev.clientX, ev.clientY, [
              { label: "新建子立方体", onClick: () => addEntity("cube", e.id) },
              { label: "新建空子节点", onClick: () => addEntity("empty", e.id) },
              { label: "新建子 Section Box", onClick: () => addEntity("section_box", e.id) },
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
            ev.dataTransfer.setData("application/x-falx-entity", String(e.id));
          }}
          onDragOver={(ev) => {
            ev.preventDefault();
            ev.stopPropagation();
            if (dragOverId !== e.id) setDragOverId(e.id);
          }}
          onDragLeave={() => {
            if (dragOverId === e.id) setDragOverId(null);
          }}
          onDrop={(ev) => {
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

          <span className="tree-tag">{meta.tag}</span>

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
          onChange={(ev) => {
            if (!bridge) return;
            try {
              bridge.switchScene(ev.target.value);
              selectEntity(null);
              syncFromBridge();
            } catch (err) {
              pushLog((err as Error).message, "error");
            }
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
            { id: "add-persistent-section", label: "Persistent Section (常驻域)", onClick: () => addEntity("persistent_section", 0) },
            { id: "add-streaming-section", label: "Streaming 域 (自动分桶)", onClick: () => addEntity("streaming_section", 0) },
            { id: "add-section-box", label: "Manual Section Box (手动流送盒)", onClick: () => addEntity("section_box") },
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
