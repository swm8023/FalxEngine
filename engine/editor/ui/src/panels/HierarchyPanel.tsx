import { confirmRemoval } from "@/core/entityReferences";
import { startEntityDrag } from "@/core/volumeScene";
import React, { useMemo, useRef, useState } from "react";
import { Icon } from "@/components/Icon";
import { Dropdown } from "@/components/Dropdown";
import { useContextMenuStore } from "@/components/ContextMenu";
import { Button, Chip, EmptyState, SearchInput } from "@/components/ui";
import { useShallow } from "zustand/react/shallow";
import { useEditorStore } from "@/core/editorStore";
import { levelState, useStreamingStore, type MountedEntitySnapshot } from "@/core/streamingStore";
import { useWorkbenchStore } from "@/core/workbenchStore";
import { useConsoleStore } from "@/core/consoleStore";
import { toast } from "@/core/toastStore";
import type { SceneEntity } from "@/core/types";
import {
  HIERARCHY_FILTERS,
  HierarchyPlayLockBanner,
  buildAddEntityItems,
  computeDropZone,
  entityKindKey,
  entityVisualMeta,
  type DropZone,
  type EntityFilterKind,
} from "./hierarchyShared";
import { MapHierarchy } from "./MapHierarchy";

export const HierarchyPanel: React.FC = () => {
  const maps = useEditorStore((s) => s.ready && s.bridge?.maps);
  return maps ? <MapHierarchy maps={maps} /> : <DocumentHierarchy />;
};

interface FlatRow {
  entity: SceneEntity;
  depth: number;
  effHidden: boolean;
  hasChildren: boolean;
  isCollapsed: boolean;
  siblings: SceneEntity[];
}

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

  const treeRef = useRef<HTMLDivElement>(null);
  const [search, setSearch] = useState("");
  const [filter, setFilter] = useState<EntityFilterKind>("all");
  const [collapsed, setCollapsed] = useState<Set<number>>(() => new Set());
  const [renamingId, setRenamingId] = useState<number | null>(null);
  const [renameDraft, setRenameDraft] = useState("");
  const [dropTarget, setDropTarget] = useState<{ id: number; zone: DropZone } | null>(null);
  const [dropRootActive, setDropRootActive] = useState(false);

  const scenes = useMemo(
    () => (snapshot.assets || []).filter((a) => a.kind === "Scene" && !a.builtin),
    [snapshot.assets]
  );

  const entities = snapshot.scene?.entities || [];
  React.useEffect(() => {
    if (selectedEntityId === null || document.activeElement?.id !== "viewport") return;
    setCollapsed((previous) => {
      if (!previous.size) return previous;
      const next = new Set(previous);
      let id = entities.find((e) => e.id === selectedEntityId)?.parent;
      while (id) {
        next.delete(id);
        id = entities.find((e) => e.id === id)?.parent;
      }
      return next;
    });
    const frame = requestAnimationFrame(() =>
      document.querySelector(`.tree-row[data-id="${selectedEntityId}"]`)?.scrollIntoView({ block: "nearest" })
    );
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
  React.useEffect(() => {
    if (selectedEntityId !== null) selectMounted(null);
  }, [selectedEntityId]);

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

  const levels = useMemo(
    () => new Map((streaming?.levels ?? []).map((level) => [level.path, level])),
    [streaming]
  );

  const focus = (id: number) => {
    const canvas = document.getElementById("viewport");
    if (canvas && canvas.clientHeight > 0) {
      bridge?.focusEntity?.(id, canvas.clientWidth / canvas.clientHeight);
    }
  };

  const query = search.trim().toLowerCase();

  const flatRows = useMemo<FlatRow[]>(() => {
    const matchesSelf = (e: SceneEntity) => {
      if (filter !== "all" && entityKindKey(e) !== filter) return false;
      if (query && !e.name.toLowerCase().includes(query)) return false;
      return true;
    };
    const matchMemo = new Map<number, boolean>();
    const hasMatchingBranch = (e: SceneEntity): boolean => {
      const cached = matchMemo.get(e.id);
      if (cached !== undefined) return cached;
      const ok = matchesSelf(e) || (childrenByParent.get(e.id) || []).some(hasMatchingBranch);
      matchMemo.set(e.id, ok);
      return ok;
    };

    const out: FlatRow[] = [];
    const walk = (parentId: number, depth: number, ancestorHidden: boolean) => {
      const list = childrenByParent.get(parentId) || [];
      for (const e of list) {
        if (!hasMatchingBranch(e)) continue;
        const children = childrenByParent.get(e.id) || [];
        const path = String(e.id);
        const hasChildren = children.length > 0 || mountedTree.has(path);
        const isCollapsed = collapsed.has(e.id) && !query && filter === "all";
        const effHidden = ancestorHidden || !e.visible;
        out.push({ entity: e, depth, effHidden, hasChildren, isCollapsed, siblings: list });
        if (!isCollapsed) walk(e.id, depth + 1, effHidden);
      }
    };
    walk(0, 0, false);
    return out;
  }, [childrenByParent, mountedTree, collapsed, query, filter]);

  const addEntity = (kind: string, parentId = selectedEntityId || 0, assetUid = "") => {
    if (!bridge || playLocked) return;
    try {
      bridge.addEntity(kind, parentId, assetUid);
      syncFromBridge();
    } catch (err) {
      pushLog((err as Error).message, "error");
      toast.error((err as Error).message);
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

  const deleteEntity = async (id: number) => {
    if (!bridge || playLocked) return;
    try {
      if (!(await confirmRemoval(entities, id))) return;
      bridge.deleteEntity(id);
      if (selectedEntityId === id) selectEntity(null);
      syncFromBridge();
    } catch (err) {
      const msg = (err as Error).message;
      pushLog(msg, "error");
      toast.error(msg);
    }
  };

  const startRename = (e: SceneEntity) => {
    if (playLocked) return;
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

  const handleTreeKeyDown = (ev: React.KeyboardEvent<HTMLDivElement>) => {
    if (renamingId !== null || playLocked) return;
    const target = ev.target as HTMLElement | null;
    if (target?.tagName === "INPUT" || target?.tagName === "TEXTAREA") return;
    if (!flatRows.length) return;

    const currentIdx = flatRows.findIndex((r) => r.entity.id === selectedEntityId);
    const selectRowAt = (idx: number) => {
      const row = flatRows[idx];
      if (!row) return;
      selectEntity(row.entity.id);
      treeRef.current
        ?.querySelector(`.tree-row[data-id="${row.entity.id}"]`)
        ?.scrollIntoView({ block: "nearest" });
    };

    if (ev.key === "ArrowDown") {
      ev.preventDefault();
      selectRowAt(currentIdx < 0 ? 0 : Math.min(flatRows.length - 1, currentIdx + 1));
    } else if (ev.key === "ArrowUp") {
      ev.preventDefault();
      selectRowAt(currentIdx < 0 ? flatRows.length - 1 : Math.max(0, currentIdx - 1));
    } else if (ev.key === "ArrowRight" && currentIdx >= 0) {
      ev.preventDefault();
      const row = flatRows[currentIdx];
      if (row.hasChildren && row.isCollapsed) {
        toggleCollapse(row.entity.id);
      } else if (row.hasChildren && currentIdx + 1 < flatRows.length) {
        selectRowAt(currentIdx + 1);
      }
    } else if (ev.key === "ArrowLeft" && currentIdx >= 0) {
      ev.preventDefault();
      const row = flatRows[currentIdx];
      if (row.hasChildren && !row.isCollapsed) {
        toggleCollapse(row.entity.id);
      } else if (row.entity.parent) {
        const parentIdx = flatRows.findIndex((r) => r.entity.id === row.entity.parent);
        if (parentIdx >= 0) selectRowAt(parentIdx);
      }
    } else if (ev.key === "F2" && currentIdx >= 0) {
      ev.preventDefault();
      startRename(flatRows[currentIdx].entity);
    }
  };

  const renderMounted = (path: string, depth: number): React.ReactNode =>
    mountedTree.get(path)?.map((child) => {
      const level = levels.get(child.path);
      return (
        <React.Fragment key={child.path}>
          <div
            role="treeitem"
            aria-selected={mountedSelection === child.path}
            className={`tree-row${mountedSelection === child.path ? " selected" : ""}${
              level && !level.active ? " dimmed" : ""
            }`}
            style={{ paddingLeft: 22 + 15 * depth }}
            title={level?.failure || `外部文件 · ${child.path}`}
            draggable={!playLocked}
            onDragStart={(ev) => startEntityDrag(ev.dataTransfer, snapshot.activeScene, { key: child.path })}
            onClick={() => {
              selectEntity(null);
              selectMounted(child.path);
            }}
            onContextMenu={(event) => {
              event.preventDefault();
              showContextMenu(
                event.clientX,
                event.clientY,
                [
                  {
                    label: child.pinned ? "解除固定实体" : "固定实体",
                    icon: "pin",
                    onClick: () => request(child.path, child.pinned ? "unpin_entity" : "pin_entity"),
                  },
                ],
                event.currentTarget.ownerDocument
              );
            }}
          >
            <Icon
              name={level ? "map" : "cube"}
              size="sm"
              style={{ color: level ? "var(--kind-material)" : "var(--kind-mesh)" }}
            />
            <span className="tree-name">{child.name}</span>
            <span className="tree-tag">
              {child.pinned ? "已固定" : level ? levelState(level) : "外部"}
            </span>
          </div>
          {renderMounted(child.path, depth + 1)}
        </React.Fragment>
      );
    });

  return (
    <div className="hier-panel-root">
      <div className="panel-header">
        <div className="panel-title">场景层级</div>
        <select
          id="scene-select"
          className="scene-switch-badge"
          aria-label="活动场景"
          value={snapshot.activeScene}
          onFocus={() => {
            void bridge
              ?.queryAssets?.("", "", "Scene")
              .then(syncFromBridge)
              .catch((err) => pushLog(err.message, "error"));
          }}
          onChange={(ev) => {
            const target = scenes.find((scene) => scene.uid === ev.target.value);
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
        <Button
          variant="ghost"
          size="sm"
          iconOnly
          title="收起左侧面板"
          onClick={() => setRegionOpen("left", false)}
        >
          <Icon name="chevronLeft" size="sm" />
        </Button>
      </div>

      {playLocked && <HierarchyPlayLockBanner />}

      <div
        className="panel-toolbar"
        style={playLocked ? { pointerEvents: "none", opacity: 0.55 } : undefined}
      >
        <SearchInput
          id="hier-search"
          aria-label="搜索场景节点"
          placeholder="搜索节点…"
          value={search}
          onValueChange={setSearch}
        />
        <Dropdown
          triggerId="hier-add-btn"
          triggerClassName="btn primary xs"
          triggerTitle="创建场景节点"
          triggerContent={
            <>
              <Icon name="plus" size="sm" />
              <span>添加</span>
            </>
          }
          items={buildAddEntityItems(addEntity, selectedEntityId || 0)}
        />
      </div>

      <div className="filter-chips" id="hier-filters">
        {HIERARCHY_FILTERS.map(([k, lbl]) => (
          <Chip key={k} active={filter === k} onClick={() => setFilter(k)}>
            {lbl}
          </Chip>
        ))}
      </div>

      <div
        ref={treeRef}
        id="objects"
        tabIndex={0}
        className={`tree-scroll${dropRootActive ? " drop-root" : ""}`}
        style={playLocked ? { pointerEvents: "none", opacity: 0.65 } : undefined}
        role="tree"
        aria-label="场景对象"
        onKeyDown={handleTreeKeyDown}
        onDragOver={(ev) => {
          ev.preventDefault();
          if (!dropRootActive) setDropRootActive(true);
        }}
        onDragLeave={() => setDropRootActive(false)}
        onDrop={(ev) => {
          ev.preventDefault();
          setDropRootActive(false);
          setDropTarget(null);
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
        {flatRows.length === 0 ? (
          <EmptyState
            icon="layers"
            title={entities.length === 0 ? "当前场景暂无节点" : "没有匹配的场景节点"}
            description={
              entities.length === 0
                ? "点击上方「添加」按钮创建基础几何体、光源或相机。"
                : "尝试清除搜索词或切换类型过滤条件。"
            }
            action={
              (query || filter !== "all") ? (
                <Button
                  size="sm"
                  onClick={() => {
                    setSearch("");
                    setFilter("all");
                  }}
                >
                  重置筛选
                </Button>
              ) : undefined
            }
          />
        ) : (
          flatRows.map(({ entity: e, depth, effHidden, hasChildren, isCollapsed, siblings }) => {
            const path = String(e.id);
            const level = !playLocked && e.components?.["falx.level"] ? levels.get(path) : undefined;
            const meta = entityVisualMeta(e);
            const zoneClass =
              dropTarget?.id === e.id ? ` drop-${dropTarget.zone}` : "";

            return (
              <React.Fragment key={e.id}>
                <div
                  className={`tree-row${e.id === selectedEntityId ? " selected" : ""}${
                    effHidden || (level && !level.active) ? " dimmed" : ""
                  }${zoneClass}`}
                  style={{ paddingLeft: 4 + depth * 15 }}
                  data-id={e.id}
                  role="treeitem"
                  aria-selected={e.id === selectedEntityId}
                  aria-expanded={hasChildren ? !isCollapsed : undefined}
                  draggable={renamingId !== e.id && !playLocked}
                  onClick={() => {
                    selectEntity(e.id);
                    treeRef.current?.focus({ preventScroll: true });
                  }}
                  onDoubleClick={() => focus(e.id)}
                  onContextMenu={(ev) => {
                    ev.preventDefault();
                    selectEntity(e.id);
                    showContextMenu(
                      ev.clientX,
                      ev.clientY,
                      [
                        ...(level
                          ? [
                              {
                                label: level.loads ? "卸载 Level" : "加载 Level",
                                onClick: () => request(path, level.loads ? "unload" : "load"),
                              },
                              {
                                label: level.pins ? "解除固定 Level" : "固定整个 Level",
                                icon: "pin" as const,
                                onClick: () => request(path, level.pins ? "unpin" : "pin"),
                              },
                            ]
                          : []),
                        { label: "聚焦视口", icon: "locate", shortcut: "F", onClick: () => focus(e.id) },
                        { divider: true },
                        { label: "新建子立方体", icon: "cube", onClick: () => addEntity("cube", e.id) },
                        { label: "新建空子节点", icon: "layers", onClick: () => addEntity("empty", e.id) },
                        { label: "新建子 CellBox", icon: "box", onClick: () => addEntity("cell_box", e.id) },
                        { divider: true },
                        { label: "重命名", shortcut: "F2", onClick: () => startRename(e) },
                        { label: "复制节点", icon: "copy", shortcut: "Ctrl+D", onClick: () => duplicateEntity(e.id) },
                        {
                          label: e.visible ? "隐藏节点" : "显示节点",
                          icon: e.visible ? "eyeOff" : "eye",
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
                        {
                          label: "删除节点",
                          icon: "trash",
                          shortcut: "Del",
                          danger: true,
                          onClick: () => deleteEntity(e.id),
                        },
                      ],
                      ev.currentTarget.ownerDocument
                    );
                  }}
                  onDragStart={(ev) => {
                    startEntityDrag(ev.dataTransfer, snapshot.activeScene, e.id);
                  }}
                  onDragOver={(ev) => {
                    ev.preventDefault();
                    ev.stopPropagation();
                    const zone = computeDropZone(ev);
                    setDropTarget((prev) =>
                      prev?.id === e.id && prev.zone === zone ? prev : { id: e.id, zone }
                    );
                  }}
                  onDragLeave={() => {
                    setDropTarget((prev) => (prev?.id === e.id ? null : prev));
                  }}
                  onDrop={async (ev) => {
                    ev.preventDefault();
                    ev.stopPropagation();
                    const zone = computeDropZone(ev);
                    setDropTarget(null);
                    setDropRootActive(false);
                    if (!bridge) return;
                    const draggedId = Number(ev.dataTransfer.getData("application/x-falx-entity"));
                    if (draggedId && draggedId !== e.id) {
                      try {
                        if (zone === "before" || zone === "after") {
                          const list = siblings.filter((node) => node.id !== draggedId);
                          bridge.moveEntity(draggedId, e.parent ?? 0, list.indexOf(e) + (zone === "after" ? 1 : 0));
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
                    <span className="tree-name" title="双击聚焦 · F2 重命名 · 拖到行首/行尾排序，拖到中间设为子节点">
                      {e.name}
                      {e.components?.["falx.editor_only"] ? " · 仅编辑器" : ""}
                    </span>
                  )}

                  <span className="tree-tag" title={level?.failure || level?.scene}>
                    {level ? levelState(level) : meta.tag}
                  </span>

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
                {!isCollapsed && mountedTree.has(path) && renderMounted(path, depth + 1)}
              </React.Fragment>
            );
          })
        )}
        <div className="tree-root-drop-hint">拖拽节点到此处解绑回根节点 · 双击聚焦 · F2 重命名</div>
      </div>
    </div>
  );
};
