import React, { useEffect, useMemo, useRef, useState, useSyncExternalStore } from "react";
import { Icon } from "@/components/Icon";
import { Dropdown } from "@/components/Dropdown";
import { useContextMenuStore } from "@/components/ContextMenu";
import { Banner, Button, Chip, EmptyState, SearchInput } from "@/components/ui";
import { confirmRemoval } from "@/core/entityReferences";
import { useEditorStore } from "@/core/editorStore";
import { useConsoleStore } from "@/core/consoleStore";
import { toast } from "@/core/toastStore";
import { useWorkbenchStore } from "@/core/workbenchStore";
import type { MapClient } from "@/core/mapClient";
import type { TreeNode } from "@/core/worldHierarchy";
import { hasSourcePath, startEntityDrag } from "@/core/volumeScene";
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
  type EntityVisualMeta,
} from "./hierarchyShared";

const ROW_HEIGHT = 25;

export function MapHierarchy({ maps }: { maps: MapClient }) {
  const bridge = useEditorStore((s) => s.bridge)!;
  const entities = useEditorStore((s) => s.snapshot.scene?.entities ?? []);
  const play = useEditorStore((s) => s.playStatus !== "editing");
  const readOnly = useEditorStore((s) => s.isReadOnly) || play;
  const showContextMenu = useContextMenuStore((s) => s.show);
  const scroll = useRef<HTMLDivElement>(null);
  const [search, setSearch] = useState("");
  const [filter, setFilter] = useState<EntityFilterKind>("all");
  const [renamingKey, setRenamingKey] = useState<string | null>(null);
  const [renameDraft, setRenameDraft] = useState("");
  const [dropTarget, setDropTarget] = useState<{ key: string; zone: DropZone } | null>(null);
  const [dropRootActive, setDropRootActive] = useState(false);

  const state = useEditorStore.getState;
  const report = (error: unknown) => {
    const msg = String(error instanceof Error ? error.message : error);
    useConsoleStore.getState().push(msg, "error");
    toast.error(msg);
  };
  const [offset, setOffset] = useState(0);
  const [rows, setRows] = useState(40);
  useSyncExternalStore(maps.listen, maps.snapshot);
  useEffect(() => maps.watch("hierarchy"), [maps]);
  useEffect(() => {
    const div = scroll.current;
    if (!div) return;
    const observer = new ResizeObserver(() => setRows(Math.ceil(div.clientHeight / ROW_HEIGHT) + 8));
    observer.observe(div);
    return () => observer.disconnect();
  }, []);

  const entityById = useMemo(() => {
    const map = new Map<number, SceneEntity>();
    for (const e of entities) map.set(e.id, e);
    return map;
  }, [entities]);

  const { tree } = maps;
  const rawCount = tree.count(search);

  // When a type filter chip is active, filter visible nodes against entity metadata.
  const filteredFlat = useMemo(() => {
    if (filter === "all") return null;
    const all = tree.window(0, Math.max(rawCount, 1), search);
    return all.filter(({ node }) => {
      const id = node.live?.path?.length === 1 ? node.live.path[0] : /^\d+$/.test(node.key) ? Number(node.key) : 0;
      const ent = id ? entityById.get(id) : undefined;
      return ent ? entityKindKey(ent) === filter : false;
    });
  }, [filter, tree, rawCount, search, entityById, maps.snapshot()]);

  const count = filteredFlat ? filteredFlat.length : rawCount;
  const start = Math.max(0, Math.min(offset - 4, Math.max(0, count - rows)));
  const visibleWindow = filteredFlat
    ? filteredFlat.slice(start, start + rows)
    : tree.window(start, rows, search);

  const run = (action: () => void) => {
    try {
      action();
      maps.refresh();
    } catch (error) {
      report(error);
    }
  };

  function select(node: TreeNode) {
    const st = useEditorStore.getState();
    if (!play && st.activeTabId !== "scene") st.activateTab("scene");
    if (!play && /^\d+$/.test(node.key)) st.selectEntity(Number(node.key));
    else {
      if (!play) useEditorStore.setState({ selectedEntityId: null, selectedAssetUid: null });
      maps.select(node.key);
    }
    const wb = useWorkbenchStore.getState();
    if (!wb.focusMode && (!wb.rightOpen || wb.rightPanel !== "inspector")) {
      wb.setRegionOpen("right", true);
      useWorkbenchStore.setState({ rightPanel: "inspector" });
    }
  }

  const current = tree.selected;
  const currentId = current?.live?.path?.length === 1 ? current.live.path[0] : 0;
  const editable = !!currentId && !readOnly;

  const sync = () => {
    maps.refresh();
    state().syncFromBridge();
  };

  const add = async (kind: string, parentId = 0, uid?: string) => {
    if (readOnly) return;
    const map = maps.map;
    try {
      const asset = uid ?? state().snapshot.assets.find((a) => a.packagePath === "/engine/meshes/" + kind)?.uid;
      if (asset) await bridge.readAssetDocument?.(asset);
      if (state().bridge !== bridge || maps.map !== map || state().playStatus !== "editing") return;
      bridge.addEntity(kind, parentId, uid);
      sync();
    } catch (error) {
      report(error);
    }
  };

  const duplicateId = (id: number) => {
    if (readOnly || !id) return;
    run(() => {
      const copy = bridge.duplicateEntity(id);
      state().selectEntity(copy);
      sync();
    });
  };

  const deleteById = async (id: number) => {
    if (readOnly || !id) return;
    try {
      const list = state().snapshot.scene?.entities ?? [];
      if (list.length > 0 && !(await confirmRemoval(list, id))) return;
      bridge.deleteEntity(id);
      if (state().selectedEntityId === id) state().selectEntity(null);
      sync();
    } catch (error) {
      report(error);
    }
  };

  const focusNode = (node: TreeNode) => {
    if (play) return;
    run(() => {
      const canvas = document.getElementById("viewport");
      const aspect = canvas && canvas.clientHeight > 0 ? canvas.clientWidth / canvas.clientHeight : 1;
      if (/^\d+$/.test(node.key)) bridge.focusEntity?.(Number(node.key), aspect);
      else maps.focus(node.key);
    });
  };

  const startRename = (node: TreeNode) => {
    if (readOnly || node.live?.path?.length !== 1) return;
    setRenamingKey(node.key);
    setRenameDraft(node.name);
  };

  const commitRename = (node: TreeNode) => {
    const next = renameDraft.trim();
    setRenamingKey(null);
    const id = node.live?.path?.length === 1 ? node.live.path[0] : 0;
    if (!id || !next || next === node.name) return;
    run(() => {
      bridge.renameEntity(id, next);
      sync();
    });
  };

  const drop = async (event: React.DragEvent, target?: TreeNode) => {
    event.preventDefault();
    event.stopPropagation();
    const zone = target ? computeDropZone(event as React.DragEvent<HTMLElement>) : "inside";
    setDropTarget(null);
    setDropRootActive(false);
    if (readOnly || (target && target.live?.path?.length !== 1)) return;
    const id = target?.live?.path?.[0] ?? 0;
    const dragged = Number(event.dataTransfer.getData("application/x-falx-entity"));
    const raw = event.dataTransfer.getData("application/x-falx-asset");
    try {
      if (dragged && dragged !== id) {
        if (target) {
          if (zone === "before" || zone === "after") {
            const parent = Number(target.parent) || 0;
            bridge.moveEntity(dragged, parent, target.order + (zone === "after" ? 1 : 0));
          } else {
            bridge.reparentEntity(dragged, id);
          }
        } else {
          bridge.reparentEntity(dragged, 0);
        }
        sync();
      } else if (raw) {
        const asset = JSON.parse(raw) as { kind: string; uid: string };
        if (asset.kind === "Mesh") {
          await add("mesh", id, asset.uid);
        } else if (id && asset.kind === "Material") {
          bridge.setEntityMaterial(id, 0, asset.uid);
          sync();
        }
      }
    } catch (error) {
      report(error);
    }
  };

  const cell = current?.cell && maps.cells[current.cell];
  const pinKey = current && (cell ? "cell:" + current.cell : current.key);
  const pinned = !!pinKey && maps.pins.has(pinKey);
  function togglePin(node: TreeNode = current!) {
    if (!node) return;
    const c = node.cell && maps.cells[node.cell];
    const pKey = c ? "cell:" + node.cell : node.key;
    const isPinned = maps.pins.has(pKey);
    if (c) bridge.pinStreamingCell?.(c, !isPinned);
    else bridge.requestStreaming?.(node.key, isPinned ? "unpin_entity" : "pin_entity");
    if (isPinned) maps.pins.delete(pKey);
    else maps.pins.add(pKey);
    maps.notify();
  }

  const visualMetaFor = (node: TreeNode): EntityVisualMeta => {
    const id = node.live?.path?.length === 1 ? node.live.path[0] : /^\d+$/.test(node.key) ? Number(node.key) : 0;
    const ent = id ? entityById.get(id) : undefined;
    if (ent) return entityVisualMeta(ent);
    const cold = !node.live && !!node.cell;
    if (node.live?.level) return { icon: "map", color: "var(--kind-material)", tag: "Level" };
    if (cold) return { icon: "box", color: "var(--text-muted)", tag: "未流入" };
    if (tree.hasChildren(node.key)) return { icon: "layers", color: "var(--text-secondary)", tag: node.live ? "驻留" : "分区" };
    return { icon: "cube", color: "var(--kind-mesh)", tag: node.live ? "驻留" : "分区" };
  };

  const handleTreeKeyDown = (ev: React.KeyboardEvent<HTMLDivElement>) => {
    if (renamingKey !== null) return;
    const target = ev.target as HTMLElement | null;
    if (target?.tagName === "INPUT" || target?.tagName === "TEXTAREA") return;
    if (count === 0) return;

    const allRows = filteredFlat ?? tree.window(0, count, search);
    const curIdx = current ? allRows.findIndex((r) => r.node.key === current.key) : -1;

    const selectAt = (idx: number) => {
      const entry = allRows[idx];
      if (!entry) return;
      select(entry.node);
      const container = scroll.current;
      if (container) {
        const y = idx * ROW_HEIGHT;
        if (y < container.scrollTop) container.scrollTop = y;
        else if (y + ROW_HEIGHT > container.scrollTop + container.clientHeight) {
          container.scrollTop = y + ROW_HEIGHT - container.clientHeight;
        }
      }
    };

    if (ev.key === "ArrowDown") {
      ev.preventDefault();
      selectAt(curIdx < 0 ? 0 : Math.min(allRows.length - 1, curIdx + 1));
    } else if (ev.key === "ArrowUp") {
      ev.preventDefault();
      selectAt(curIdx < 0 ? allRows.length - 1 : Math.max(0, curIdx - 1));
    } else if (ev.key === "ArrowRight" && current) {
      ev.preventDefault();
      if (tree.hasChildren(current.key) && !tree.expanded(current.key)) {
        tree.toggle(current.key);
        maps.notify();
      } else if (tree.hasChildren(current.key) && curIdx + 1 < allRows.length) {
        selectAt(curIdx + 1);
      }
    } else if (ev.key === "ArrowLeft" && current) {
      ev.preventDefault();
      if (tree.hasChildren(current.key) && tree.expanded(current.key)) {
        tree.toggle(current.key);
        maps.notify();
      } else if (current.parent) {
        const pIdx = allRows.findIndex((r) => r.node.key === current.parent);
        if (pIdx >= 0) selectAt(pIdx);
      }
    } else if (ev.key === "F2" && current && !readOnly) {
      ev.preventDefault();
      startRename(current);
    }
  };

  return (
    <div className="hier-panel-root">
      <div className="panel-header">
        <div className="panel-title">{play ? "运行层级 · 只读" : "场景层级"}</div>
        <span className="tree-tag">{count}</span>
        <div className="panel-header-spacer" />
        {editable && (
          <>
            <Button
              variant="ghost"
              size="sm"
              iconOnly
              title="复制实体 (Ctrl+D)"
              aria-label="复制实体"
              onClick={() => duplicateId(currentId)}
            >
              <Icon name="copy" size="sm" />
            </Button>
            <Button
              variant="ghost"
              size="sm"
              iconOnly
              title="删除实体 (Delete)"
              aria-label="删除实体"
              onClick={() => void deleteById(currentId)}
            >
              <Icon name="trash" size="sm" />
            </Button>
          </>
        )}
        <Button
          variant="ghost"
          size="sm"
          iconOnly
          title="收起场景层级"
          onClick={() => useWorkbenchStore.getState().setRegionOpen("left", false)}
        >
          <Icon name="chevronLeft" size="sm" />
        </Button>
      </div>

      {play && <HierarchyPlayLockBanner />}

      <div className="panel-toolbar">
        <SearchInput
          id="hier-search"
          aria-label="搜索实体"
          placeholder="搜索节点…"
          value={search}
          onValueChange={setSearch}
        />
        {!readOnly && (
          <Dropdown
            triggerId="hier-add-btn"
            triggerClassName="btn primary xs"
            triggerTitle={currentId ? "创建子实体" : "新增实体"}
            triggerAriaLabel="新增实体"
            triggerContent={
              <>
                <Icon name="plus" size="sm" />
                <span>{currentId ? "子实体" : "添加"}</span>
              </>
            }
            items={buildAddEntityItems((kind, pid) => void add(kind, pid ?? currentId), currentId)}
          />
        )}
        {!play && current && (cell || current.live?.path) && (
          <Button
            size="sm"
            variant={pinned ? "primary" : "default"}
            title={pinned ? "取消固定" : "固定到内存"}
            onClick={() => run(() => togglePin(current))}
          >
            <Icon name="pin" size="sm" />
            <span>{pinned ? "取消固定" : "固定"}{cell ? " Cell" : ""}</span>
          </Button>
        )}
      </div>

      <div className="filter-chips" id="hier-filters">
        {HIERARCHY_FILTERS.map(([k, lbl]) => (
          <Chip key={k} active={filter === k} onClick={() => setFilter(k)}>
            {lbl}
          </Chip>
        ))}
      </div>

      {maps.error && (
        <div className="hier-banner-wrap">
          <Banner
            tone="warn"
            actions={
              <Button size="sm" onClick={() => maps.retry()}>
                重试
              </Button>
            }
          >
            {maps.error}
          </Banner>
        </div>
      )}

      <div
        id="objects"
        ref={scroll}
        tabIndex={0}
        role="tree"
        aria-label="场景对象"
        className={`tree-scroll${dropRootActive ? " drop-root" : ""}`}
        onKeyDown={handleTreeKeyDown}
        onClick={(e) => {
          if (!(e.target as Element).closest(".tree-row")) state().selectEntity(null);
        }}
        onDragOver={(e) => {
          e.preventDefault();
          if (!dropRootActive) setDropRootActive(true);
        }}
        onDragLeave={() => setDropRootActive(false)}
        onDrop={(e) => void drop(e)}
        onScroll={(e) => setOffset(Math.floor(e.currentTarget.scrollTop / ROW_HEIGHT))}
      >
        {count === 0 ? (
          <EmptyState
            icon="layers"
            title={rawCount === 0 ? "当前世界暂无实体" : "没有匹配的实体"}
            description={
              rawCount === 0
                ? "点击上方「添加」创建场景实体或分区 Cell。"
                : "尝试清除搜索词或切换类型过滤条件。"
            }
            action={
              search || filter !== "all" ? (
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
          <div style={{ height: count * ROW_HEIGHT, position: "relative" }}>
            {visibleWindow.map(({ node, depth }, i) => {
              const { key, live } = node;
              const cold = !live && !!node.cell;
              const nodeId = live?.path?.length === 1 ? live.path[0] : 0;
              const nodeEditable = !!nodeId && !readOnly;
              const meta = visualMetaFor(node);
              const hasKids = tree.hasChildren(key);
              const isExpanded = tree.expanded(key);
              const zoneClass = dropTarget?.key === key ? ` drop-${dropTarget.zone}` : "";

              return (
                <div
                  key={key}
                  data-id={key}
                  data-loaded={!!live}
                  role="treeitem"
                  aria-selected={current === node}
                  aria-expanded={hasKids ? isExpanded : undefined}
                  className={`tree-row${current === node ? " selected" : ""}${
                    cold || live?.visible === false ? " dimmed" : ""
                  }${zoneClass}`}
                  style={{
                    position: "absolute",
                    top: (start + i) * ROW_HEIGHT,
                    left: 0,
                    right: 0,
                    paddingLeft: 4 + depth * 14,
                  }}
                  draggable={!readOnly && renamingKey !== key && hasSourcePath(node)}
                  onDragStart={(e) => startEntityDrag(e.dataTransfer, maps.map, node)}
                  onDragOver={(e) => {
                    e.preventDefault();
                    e.stopPropagation();
                    const zone = computeDropZone(e);
                    setDropTarget((prev) =>
                      prev?.key === key && prev.zone === zone ? prev : { key, zone }
                    );
                  }}
                  onDragLeave={() => {
                    setDropTarget((prev) => (prev?.key === key ? null : prev));
                  }}
                  onDrop={(e) => void drop(e, node)}
                  onClick={() => {
                    select(node);
                    scroll.current?.focus({ preventScroll: true });
                  }}
                  onDoubleClick={() => focusNode(node)}
                  onContextMenu={(ev) => {
                    ev.preventDefault();
                    select(node);
                    const nodeCell = node.cell && maps.cells[node.cell];
                    const nodePinKey = nodeCell ? "cell:" + node.cell : node.key;
                    const nodePinned = maps.pins.has(nodePinKey);
                    const menuItems = [
                      ...(!play
                        ? [
                            {
                              label: "聚焦视口",
                              icon: "locate" as const,
                              shortcut: "F",
                              onClick: () => focusNode(node),
                            },
                          ]
                        : []),
                      ...(!play && (nodeCell || node.live?.path)
                        ? [
                            {
                              label: nodePinned
                                ? `取消固定${nodeCell ? " Cell" : "实体"}`
                                : `固定${nodeCell ? " Cell" : "实体"}`,
                              icon: "pin" as const,
                              onClick: () => run(() => togglePin(node)),
                            },
                          ]
                        : []),
                      ...(nodeEditable
                        ? [
                            { divider: true },
                            { label: "新建子立方体", icon: "cube" as const, onClick: () => void add("cube", nodeId) },
                            { label: "新建空子节点", icon: "layers" as const, onClick: () => void add("empty", nodeId) },
                            { label: "新建子 CellBox", icon: "box" as const, onClick: () => void add("cell_box", nodeId) },
                            { divider: true },
                            { label: "重命名", shortcut: "F2", onClick: () => startRename(node) },
                            {
                              label: "复制节点",
                              icon: "copy" as const,
                              shortcut: "Ctrl+D",
                              onClick: () => duplicateId(nodeId),
                            },
                            {
                              label: live?.visible === false ? "显示节点" : "隐藏节点",
                              icon: (live?.visible === false ? "eye" : "eyeOff") as "eye" | "eyeOff",
                              onClick: () =>
                                run(() => {
                                  bridge.setVisibility(nodeId, live?.visible === false);
                                  useEditorStore.getState().syncFromBridge();
                                }),
                            },
                            { divider: true },
                            {
                              label: "删除节点",
                              icon: "trash" as const,
                              shortcut: "Del",
                              danger: true,
                              onClick: () => void deleteById(nodeId),
                            },
                          ]
                        : []),
                    ];
                    if (menuItems.length > 0) {
                      showContextMenu(ev.clientX, ev.clientY, menuItems, ev.currentTarget.ownerDocument);
                    }
                  }}
                >
                  <button
                    type="button"
                    className={`tree-caret${!hasKids ? " leaf" : ""}${isExpanded ? "" : " collapsed"}`}
                    onClick={(e) => {
                      e.stopPropagation();
                      tree.toggle(key);
                      maps.notify();
                    }}
                  >
                    <Icon name="chevronDown" size="sm" />
                  </button>

                  <Icon name={meta.icon} size="sm" style={{ color: meta.color }} />

                  {renamingKey === key ? (
                    <input
                      className="tree-rename-input"
                      value={renameDraft}
                      autoFocus
                      onClick={(ev) => ev.stopPropagation()}
                      onChange={(ev) => setRenameDraft(ev.target.value)}
                      onBlur={() => commitRename(node)}
                      onKeyDown={(ev) => {
                        if (ev.key === "Enter") commitRename(node);
                        if (ev.key === "Escape") setRenamingKey(null);
                      }}
                    />
                  ) : (
                    <span className="tree-name" title={`${node.name} · ${key}`}>
                      {node.name}
                    </span>
                  )}

                  <span className="tree-tag" title={node.cell ?? key}>
                    {cold ? "未流入" : meta.tag}
                  </span>

                  {live && (
                    <button
                      type="button"
                      className={`tree-vis${live.visible === false ? " is-hidden" : ""}`}
                      disabled={readOnly || live.path?.length !== 1}
                      title={live.visible === false ? "显示" : "隐藏"}
                      onClick={(e) => {
                        e.stopPropagation();
                        run(() => {
                          bridge.setVisibility(Number(key), live.visible === false);
                          useEditorStore.getState().syncFromBridge();
                        });
                      }}
                    >
                      <Icon name={live.visible === false ? "eyeOff" : "eye"} size="sm" />
                    </button>
                  )}
                </div>
              );
            })}
          </div>
        )}
      </div>
    </div>
  );
}
