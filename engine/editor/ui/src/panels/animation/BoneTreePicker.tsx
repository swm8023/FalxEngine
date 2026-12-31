import React, { useCallback, useEffect, useId, useMemo, useRef, useState } from "react";
import { Icon } from "@/components/Icon";
import { Popover } from "@/components/ui/Popover";
import { maskWeightColorToken } from "@/core/gizmoMath";
import "@/styles/animation-3d.css";

export type BoneNode = { id: number; name: string; parent: number | null };

export type BoneTreePickerProps = {
  bones: BoneNode[];
  value: string;
  onChange: (bone: string) => void;
  onHoverBone?: (bone: string | null) => void;
  allowEmpty?: boolean;
  emptyLabel?: string;
  placeholder?: string;
  disabled?: boolean;
  maskWeights?: Record<string, number>;
  compact?: boolean;
};

type TreeEntry = {
  node: BoneNode;
  depth: number;
  fullPath: string;
  valueKey: string;
  children: TreeEntry[];
  parentId: number | null;
};

type FlatRow = {
  entry: TreeEntry;
  hasChildren: boolean;
  matched: boolean;
  ancestorOnly: boolean;
};

function buildBoneTree(bones: BoneNode[]): {
  roots: TreeEntry[];
  byValue: Map<string, TreeEntry>;
  byName: Map<string, TreeEntry>;
  branchIds: number[];
} {
  const byId = new Map<number, BoneNode>();
  const nameCounts = new Map<string, number>();
  for (const b of bones) {
    byId.set(b.id, b);
    nameCounts.set(b.name, (nameCounts.get(b.name) ?? 0) + 1);
  }

  const childrenMap = new Map<number | null, BoneNode[]>();
  const validParent = (b: BoneNode): number | null => {
    if (b.parent === null || b.parent === b.id || !byId.has(b.parent)) return null;
    const seen = new Set<number>([b.id]);
    let cur: number | null = b.parent;
    while (cur !== null && byId.has(cur)) {
      if (seen.has(cur)) return null;
      seen.add(cur);
      cur = byId.get(cur)!.parent;
    }
    return b.parent;
  };

  for (const b of bones) {
    const p = validParent(b);
    const list = childrenMap.get(p);
    if (list) list.push(b);
    else childrenMap.set(p, [b]);
  }

  const byValue = new Map<string, TreeEntry>();
  const byName = new Map<string, TreeEntry>();
  const branchIds: number[] = [];

  const build = (node: BoneNode, depth: number, prefix: string, parentId: number | null): TreeEntry => {
    const fullPath = prefix ? `${prefix}/${node.name}` : node.name;
    const valueKey = (nameCounts.get(node.name) ?? 0) === 1 ? node.name : fullPath;
    const childNodes = childrenMap.get(node.id) ?? [];
    const entry: TreeEntry = {
      node,
      depth,
      fullPath,
      valueKey,
      children: [],
      parentId,
    };
    entry.children = childNodes.map((child) => build(child, depth + 1, fullPath, node.id));
    if (entry.children.length > 0) branchIds.push(node.id);
    byValue.set(valueKey, entry);
    if (!byName.has(node.name)) byName.set(node.name, entry);
    byValue.set(fullPath, entry);
    return entry;
  };

  const rootNodes = childrenMap.get(null) ?? [];
  const roots = rootNodes.map((r) => build(r, 0, "", null));
  return { roots, byValue, byName, branchIds };
}

function lookupWeight(
  maskWeights: Record<string, number> | undefined,
  entry: TreeEntry | undefined,
  rawValue?: string
): number | undefined {
  if (!maskWeights) return undefined;
  if (entry) {
    if (Object.hasOwn(maskWeights, entry.valueKey)) return maskWeights[entry.valueKey];
    if (Object.hasOwn(maskWeights, entry.node.name)) return maskWeights[entry.node.name];
    if (Object.hasOwn(maskWeights, entry.fullPath)) return maskWeights[entry.fullPath];
  }
  if (rawValue && Object.hasOwn(maskWeights, rawValue)) return maskWeights[rawValue];
  return undefined;
}

export const BoneTreePicker: React.FC<BoneTreePickerProps> = ({
  bones,
  value,
  onChange,
  onHoverBone,
  allowEmpty = false,
  emptyLabel = "（无）",
  placeholder = "选择骨骼…",
  disabled = false,
  maskWeights,
  compact = false,
}) => {
  const [open, setOpen] = useState(false);
  const [query, setQuery] = useState("");
  const [collapsed, setCollapsed] = useState<Set<number>>(() => new Set());
  const [activeIndex, setActiveIndex] = useState(0);
  const triggerRef = useRef<HTMLButtonElement>(null);
  const searchRef = useRef<HTMLInputElement>(null);
  const activeRowRef = useRef<HTMLDivElement>(null);
  const onHoverBoneRef = useRef(onHoverBone);
  onHoverBoneRef.current = onHoverBone;
  const treeId = useId();

  const { roots, byValue, byName, branchIds } = useMemo(() => buildBoneTree(bones), [bones]);

  const selectedEntry = useMemo(() => {
    if (!value) return undefined;
    return byValue.get(value) ?? byName.get(value);
  }, [byValue, byName, value]);

  const selectedWeight = lookupWeight(maskWeights, selectedEntry, value);

  const normalizedQuery = query.trim().toLowerCase();

  const rows = useMemo<FlatRow[]>(() => {
    const out: FlatRow[] = [];
    if (!normalizedQuery) {
      const walk = (entry: TreeEntry) => {
        const hasChildren = entry.children.length > 0;
        out.push({ entry, hasChildren, matched: false, ancestorOnly: false });
        if (hasChildren && !collapsed.has(entry.node.id)) {
          for (const child of entry.children) walk(child);
        }
      };
      for (const root of roots) walk(root);
      return out;
    }

    const filterWalk = (entry: TreeEntry): FlatRow[] => {
      const selfMatch =
        entry.node.name.toLowerCase().includes(normalizedQuery) ||
        entry.fullPath.toLowerCase().includes(normalizedQuery);
      const childRows: FlatRow[] = [];
      for (const child of entry.children) {
        childRows.push(...filterWalk(child));
      }
      if (!selfMatch && childRows.length === 0) return [];
      return [
        {
          entry,
          hasChildren: entry.children.length > 0,
          matched: selfMatch,
          ancestorOnly: !selfMatch,
        },
        ...childRows,
      ];
    };

    for (const root of roots) out.push(...filterWalk(root));
    return out;
  }, [roots, collapsed, normalizedQuery]);

  const closePopover = useCallback((refocus = false) => {
    setOpen(false);
    onHoverBoneRef.current?.(null);
    if (refocus) {
      queueMicrotask(() => triggerRef.current?.focus({ preventScroll: true }));
    }
  }, []);

  useEffect(() => {
    if (!open) {
      setQuery("");
      return;
    }
    if (selectedEntry) {
      // Ensure ancestors of the currently selected bone are expanded on open.
      const ancestorIds = new Set<number>();
      let cur = selectedEntry.parentId;
      while (cur !== null && !ancestorIds.has(cur)) {
        ancestorIds.add(cur);
        const parentNode = bones.find((b) => b.id === cur);
        cur = parentNode?.parent ?? null;
      }
      if (ancestorIds.size > 0) {
        setCollapsed((prev) => {
          let changed = false;
          for (const id of ancestorIds) {
            if (prev.has(id)) {
              changed = true;
              break;
            }
          }
          if (!changed) return prev;
          const next = new Set(prev);
          for (const id of ancestorIds) next.delete(id);
          return next;
        });
      }
    }
    const selIdx = rows.findIndex(
      (r) =>
        r.entry.valueKey === value ||
        r.entry.fullPath === value ||
        (selectedEntry !== undefined && r.entry.node.id === selectedEntry.node.id)
    );
    setActiveIndex(selIdx >= 0 ? selIdx : 0);
    queueMicrotask(() => searchRef.current?.focus({ preventScroll: true }));
  }, [open]);

  useEffect(() => {
    if (open) {
      activeRowRef.current?.scrollIntoView({ block: "nearest" });
    }
  }, [open, activeIndex]);

  useEffect(() => {
    if (activeIndex >= rows.length) {
      setActiveIndex(Math.max(0, rows.length - 1));
    }
  }, [rows.length, activeIndex]);

  useEffect(() => {
    return () => {
      onHoverBoneRef.current?.(null);
    };
  }, []);

  const toggleCollapse = useCallback((id: number, ev?: React.MouseEvent) => {
    ev?.stopPropagation();
    setCollapsed((prev) => {
      const next = new Set(prev);
      if (next.has(id)) next.delete(id);
      else next.add(id);
      return next;
    });
  }, []);

  const commitBone = useCallback(
    (boneValue: string) => {
      onChange(boneValue);
      closePopover(true);
    },
    [onChange, closePopover]
  );

  const handleKeyDown = (ev: React.KeyboardEvent) => {
    if (ev.key === "Escape") {
      ev.preventDefault();
      ev.stopPropagation();
      closePopover(true);
      return;
    }
    if (!open) {
      if (ev.key === "ArrowDown" || ev.key === "ArrowUp" || ev.key === "Enter" || ev.key === " ") {
        ev.preventDefault();
        if (!disabled) setOpen(true);
      }
      return;
    }
    if (ev.key === "ArrowDown") {
      ev.preventDefault();
      if (rows.length) setActiveIndex((i) => (i + 1) % rows.length);
    } else if (ev.key === "ArrowUp") {
      ev.preventDefault();
      if (rows.length) setActiveIndex((i) => (i - 1 + rows.length) % rows.length);
    } else if (ev.key === "ArrowRight") {
      const current = rows[activeIndex];
      if (current?.hasChildren && collapsed.has(current.entry.node.id)) {
        ev.preventDefault();
        toggleCollapse(current.entry.node.id);
      }
    } else if (ev.key === "ArrowLeft") {
      const current = rows[activeIndex];
      if (current?.hasChildren && !collapsed.has(current.entry.node.id) && !normalizedQuery) {
        ev.preventDefault();
        toggleCollapse(current.entry.node.id);
      }
    } else if (ev.key === "Enter") {
      const current = rows[activeIndex];
      if (current) {
        ev.preventDefault();
        commitBone(current.entry.valueKey);
      }
    }
  };

  const isMissing = Boolean(value) && bones.length > 0 && !selectedEntry;
  const displayLabel = value
    ? selectedEntry?.node.name ?? value
    : allowEmpty
    ? emptyLabel
    : placeholder;

  const matchCount = normalizedQuery ? rows.filter((r) => r.matched).length : bones.length;

  return (
    <div className={`ag-bone-picker${compact ? " is-compact" : ""}`}>
      <button
        ref={triggerRef}
        type="button"
        role="combobox"
        aria-haspopup="tree"
        aria-expanded={open}
        aria-controls={open ? treeId : undefined}
        aria-invalid={isMissing || undefined}
        disabled={disabled}
        title={isMissing ? `当前骨架中未找到：${value}` : selectedEntry?.fullPath ?? (value || placeholder)}
        className={`ag-bone-trigger${compact ? " is-compact" : ""}${!value ? " is-placeholder" : ""}${
          isMissing ? " is-missing" : ""
        }`}
        onClick={() => setOpen((v) => !v)}
        onKeyDown={handleKeyDown}
      >
        {selectedWeight !== undefined ? (
          <span
            className="ag-bone-dot"
            style={{ backgroundColor: maskWeightColorToken(selectedWeight) }}
            aria-hidden="true"
          />
        ) : (
          <Icon name="locate" size="sm" className="ag-bone-trigger-icon" />
        )}
        <span className="ag-bone-name">{displayLabel}</span>
        {selectedWeight !== undefined && (
          <span className="ag-bone-weight-badge">{Math.round(selectedWeight * 100)}%</span>
        )}
        <Icon name="chevronDown" size="sm" className="ag-bone-caret" />
      </button>

      <Popover
        open={open}
        onClose={(reason) => closePopover(reason === "escape")}
        anchorEl={triggerRef.current}
        matchAnchorWidth
        className="fx-popover ag-bone-popover"
        onKeyDown={handleKeyDown}
      >
        <div className="ag-bone-search">
          <Icon name="search" size="sm" className="ag-bone-search-icon" />
          <input
            ref={searchRef}
            type="search"
            value={query}
            aria-label="搜索骨骼"
            placeholder="搜索骨骼名称或路径…"
            onChange={(e) => setQuery(e.target.value)}
            onKeyDown={handleKeyDown}
          />
          {query && (
            <button
              type="button"
              className="ag-bone-clear"
              aria-label="清空骨骼搜索"
              onClick={() => {
                setQuery("");
                searchRef.current?.focus({ preventScroll: true });
              }}
            >
              <Icon name="close" size="sm" />
            </button>
          )}
        </div>

        <div
          id={treeId}
          role="tree"
          aria-label="骨骼层级树"
          className="ag-bone-tree"
          onMouseLeave={() => onHoverBone?.(null)}
        >
          {allowEmpty && !normalizedQuery && (
            <button
              type="button"
              role="treeitem"
              aria-selected={!value}
              className={`ag-bone-row ag-bone-row-empty${!value ? " is-selected" : ""}`}
              onMouseEnter={() => onHoverBone?.(null)}
              onClick={() => commitBone("")}
            >
              <span className="ag-bone-toggle-spacer" aria-hidden="true" />
              <span className="ag-bone-row-label">{emptyLabel}</span>
              {!value && <Icon name="check" size="sm" className="ag-bone-check" />}
            </button>
          )}

          {rows.length === 0 ? (
            <div className="ag-bone-empty">
              {bones.length === 0 ? "当前骨架无可用关节" : "没有匹配的骨骼"}
            </div>
          ) : (
            rows.map((row, idx) => {
              const { entry, hasChildren, ancestorOnly } = row;
              const isCollapsed = !normalizedQuery && collapsed.has(entry.node.id);
              const isSelected =
                Boolean(value) &&
                (entry.valueKey === value ||
                  entry.fullPath === value ||
                  (selectedEntry !== undefined && entry.node.id === selectedEntry.node.id));
              const isActive = idx === activeIndex;
              const weight = lookupWeight(maskWeights, entry);

              return (
                <div
                  key={entry.node.id}
                  ref={isActive ? activeRowRef : null}
                  role="treeitem"
                  aria-selected={isSelected}
                  aria-expanded={hasChildren ? !isCollapsed : undefined}
                  aria-level={entry.depth + 1}
                  data-bone={entry.valueKey}
                  data-ancestor={ancestorOnly ? "true" : undefined}
                  className={`ag-bone-row${isSelected ? " is-selected" : ""}${
                    isActive ? " is-active" : ""
                  }${ancestorOnly ? " is-ancestor" : ""}`}
                  style={{ paddingLeft: 6 + entry.depth * 14 }}
                  title={entry.fullPath}
                  onMouseEnter={() => {
                    setActiveIndex(idx);
                    onHoverBone?.(entry.valueKey);
                  }}
                  onClick={() => commitBone(entry.valueKey)}
                >
                  {hasChildren ? (
                    <button
                      type="button"
                      tabIndex={-1}
                      className="ag-bone-toggle"
                      aria-label={isCollapsed ? `展开 ${entry.node.name}` : `折叠 ${entry.node.name}`}
                      onClick={(ev) => toggleCollapse(entry.node.id, ev)}
                    >
                      <Icon name={isCollapsed ? "chevronRight" : "chevronDown"} size="sm" />
                    </button>
                  ) : (
                    <span className="ag-bone-toggle-spacer" aria-hidden="true" />
                  )}

                  {weight !== undefined && (
                    <span
                      className="ag-bone-dot"
                      style={{ backgroundColor: maskWeightColorToken(weight) }}
                      title={`遮罩权重 ${Math.round(weight * 100)}%`}
                      aria-hidden="true"
                    />
                  )}

                  <span className="ag-bone-row-label">{entry.node.name}</span>

                  {weight !== undefined && (
                    <span className="ag-bone-weight">{Math.round(weight * 100)}%</span>
                  )}

                  {isSelected && <Icon name="check" size="sm" className="ag-bone-check" />}
                </div>
              );
            })
          )}
        </div>

        <div className="ag-bone-footer">
          <span className="ag-bone-count">
            {normalizedQuery ? `匹配 ${matchCount} / ${bones.length}` : `共 ${bones.length} 根骨骼`}
          </span>
          {!normalizedQuery && branchIds.length > 0 && (
            <div className="ag-bone-footer-actions">
              <button
                type="button"
                className="ag-bone-mini-btn"
                onClick={() => setCollapsed(new Set())}
              >
                展开
              </button>
              <button
                type="button"
                className="ag-bone-mini-btn"
                onClick={() => setCollapsed(new Set(branchIds))}
              >
                折叠
              </button>
            </div>
          )}
        </div>
      </Popover>
    </div>
  );
};
