import React, { useEffect, useMemo, useRef, useState } from "react";
import { Icon } from "@/components/Icon";
import { Popover } from "@/components/ui/Popover";
import { useEditorStore } from "@/core/editorStore";
import { useConsoleStore } from "@/core/consoleStore";
import { toast } from "@/core/toastStore";

export interface EntityRefValue {
  entity: number;
  component?: string;
}

export interface EntityRefInputProps {
  id?: string;
  label?: string;
  value: EntityRefValue | undefined;
  /** e.g. "" for any entity, or "falx.camera" for entities carrying that component */
  requiredComponentKey?: string;
  requiredComponentLabel?: string;
  disabled?: boolean;
  onChange: (next: EntityRefValue | undefined) => void;
}

interface CandidateEntity {
  id: number;
  name: string;
  components?: Record<string, unknown>;
}

export const EntityRefInput: React.FC<EntityRefInputProps> = ({
  id,
  label,
  value,
  requiredComponentKey = "",
  requiredComponentLabel,
  disabled = false,
  onChange,
}) => {
  const { snapshot, bridge, selectEntity } = useEditorStore();
  const pushLog = useConsoleStore((s) => s.push);
  const [open, setOpen] = useState(false);
  const [query, setQuery] = useState("");
  const [activeIdx, setActiveIdx] = useState(0);
  const [dragState, setDragState] = useState<"none" | "valid">("none");
  const slotRef = useRef<HTMLDivElement | null>(null);
  const infoRef = useRef<HTMLDivElement | null>(null);
  const searchRef = useRef<HTMLInputElement | null>(null);
  const itemRefs = useRef<Array<HTMLButtonElement | null>>([]);

  // Merge snapshot scene entities with live bridge.maps tree nodes when available.
  const allEntities = useMemo<CandidateEntity[]>(() => {
    const byId = new Map<number, CandidateEntity>();
    for (const e of snapshot.scene?.entities ?? []) {
      byId.set(e.id, { id: e.id, name: e.name, components: e.components });
    }
    const maps = bridge?.maps;
    if (maps) {
      const total = maps.tree.count("");
      if (total > 0) {
        const rows = maps.tree.window(0, Math.min(total, 500), "");
        for (const { node } of rows) {
          const numericId =
            node.live?.path?.length === 1
              ? node.live.path[0]
              : /^\d+$/.test(node.key)
              ? Number(node.key)
              : 0;
          if (numericId && !byId.has(numericId)) {
            byId.set(numericId, { id: numericId, name: node.name });
          }
        }
      }
    }
    return Array.from(byId.values());
  }, [snapshot.scene?.entities, bridge?.maps, open]);

  const matchingEntities = useMemo(
    () =>
      allEntities.filter(
        (e) => !requiredComponentKey || Boolean(e.components?.[requiredComponentKey])
      ),
    [allEntities, requiredComponentKey]
  );

  const targetEntity = value?.entity
    ? matchingEntities.find((e) => e.id === value.entity) ?? null
    : null;
  const broken = Boolean(value?.entity) && !targetEntity;

  const filtered = useMemo(() => {
    const q = query.trim().toLowerCase();
    if (!q) return matchingEntities;
    return matchingEntities.filter(
      (e) => e.name.toLowerCase().includes(q) || `#${e.id}`.includes(q)
    );
  }, [matchingEntities, query]);

  // Index 0 is "清空引用", 1..N are filtered entities.
  const totalItems = 1 + filtered.length;

  useEffect(() => {
    if (!open) {
      setQuery("");
      return;
    }
    const selIdx = filtered.findIndex((e) => e.id === value?.entity);
    setActiveIdx(selIdx >= 0 ? selIdx + 1 : 0);
    const win = slotRef.current?.ownerDocument?.defaultView ?? window;
    const raf = win.requestAnimationFrame(() => searchRef.current?.focus({ preventScroll: true }));
    return () => win.cancelAnimationFrame(raf);
  }, [open]);

  useEffect(() => {
    if (!open) return;
    if (activeIdx >= totalItems) setActiveIdx(Math.max(0, totalItems - 1));
  }, [open, totalItems, activeIdx]);

  useEffect(() => {
    if (!open || activeIdx < 0) return;
    itemRefs.current[activeIdx]?.scrollIntoView?.({ block: "nearest" });
  }, [open, activeIdx]);

  const roleText = requiredComponentLabel || requiredComponentKey || "实体";

  const commitIndex = (idx: number) => {
    if (idx === 0) {
      setOpen(false);
      onChange(undefined);
      return;
    }
    const target = filtered[idx - 1];
    if (!target) return;
    setOpen(false);
    onChange({
      entity: target.id,
      ...(requiredComponentKey ? { component: requiredComponentKey } : {}),
    });
  };

  const handlePopKeyDown = (ev: React.KeyboardEvent) => {
    if (ev.key === "ArrowDown") {
      ev.preventDefault();
      setActiveIdx((i) => (i + 1) % totalItems);
    } else if (ev.key === "ArrowUp") {
      ev.preventDefault();
      setActiveIdx((i) => (i - 1 + totalItems) % totalItems);
    } else if (ev.key === "Enter") {
      ev.preventDefault();
      commitIndex(activeIdx);
    }
  };

  return (
    <>
      <div
        ref={slotRef}
        id={id}
        data-entity-id={value?.entity ?? ""}
        className={`asset-ref-slot${dragState === "valid" ? " drag-valid" : broken ? " broken" : ""}`}
        onDragOver={(ev) => {
          if (disabled) return;
          if (ev.dataTransfer.types.includes("application/x-falx-entity")) {
            ev.preventDefault();
            ev.dataTransfer.dropEffect = "link";
            setDragState("valid");
          }
        }}
        onDragLeave={() => setDragState("none")}
        onDrop={(ev) => {
          setDragState("none");
          if (disabled) return;
          const rawId = ev.dataTransfer.getData("application/x-falx-entity");
          if (!rawId) return;
          ev.preventDefault();
          const droppedId = Number(rawId);
          if (!Number.isFinite(droppedId) || droppedId <= 0) return;
          const ent = allEntities.find((e) => e.id === droppedId);
          if (requiredComponentKey && (!ent || !ent.components?.[requiredComponentKey])) {
            const msg = `实体 #${droppedId} 未挂载所需组件 ${roleText}`;
            pushLog(msg, "warn");
            toast.warn(msg);
            return;
          }
          onChange({
            entity: droppedId,
            ...(requiredComponentKey ? { component: requiredComponentKey } : {}),
          });
        }}
      >
        <span className="asset-ref-thumb">
          <Icon
            name={broken ? "warning" : "hierarchy"}
            size="sm"
            style={{ color: broken ? "var(--warn)" : "var(--kind-scene)" }}
          />
          <span
            className="asset-ref-thumb-bar"
            style={{ background: broken ? "var(--warn)" : "var(--kind-scene)" }}
          />
        </span>
        <div
          ref={infoRef}
          className="asset-ref-info"
          role="button"
          tabIndex={disabled ? -1 : 0}
          aria-label={label}
          data-entity-id={value?.entity ?? ""}
          title={
            targetEntity
              ? `${targetEntity.name} (Entity #${targetEntity.id})\n可从场景层级拖入节点替换`
              : `点击选择或从场景层级拖入${roleText}`
          }
          onClick={() => !disabled && setOpen((v) => !v)}
          onKeyDown={(e) => {
            if (!disabled && (e.key === "Enter" || e.key === " ")) {
              e.preventDefault();
              setOpen((v) => !v);
            }
          }}
        >
          <span className={`asset-ref-name${!targetEntity && !broken ? " empty" : ""}`}>
            {targetEntity
              ? targetEntity.name
              : broken
              ? `引用失效 #${value?.entity}`
              : `选择 ${roleText}`}
          </span>
          <span className="asset-ref-sub">
            {targetEntity
              ? `Entity #${targetEntity.id}${requiredComponentKey ? ` · ${roleText}` : ""}`
              : broken
              ? `目标实体缺失或未挂载 ${roleText}`
              : `场景${roleText} · 可拖放`}
          </span>
        </div>
        <div className="asset-ref-actions">
          <button
            type="button"
            className="asset-ref-icon-btn"
            disabled={disabled}
            title={`选择 ${roleText}`}
            onClick={() => setOpen((v) => !v)}
          >
            <Icon name="search" size="sm" />
          </button>
          {targetEntity && (
            <button
              type="button"
              className="asset-ref-icon-btn"
              title="选中该实体"
              onClick={() => selectEntity(targetEntity.id)}
            >
              <Icon name="locate" size="sm" />
            </button>
          )}
          {value?.entity && !disabled && (
            <button
              type="button"
              className="asset-ref-icon-btn"
              title="清除引用"
              onClick={() => onChange(undefined)}
            >
              <Icon name="close" size="sm" />
            </button>
          )}
        </div>
      </div>

      <Popover
        open={open}
        onClose={(reason) => {
          setOpen(false);
          if (reason === "escape") {
            infoRef.current?.focus({ preventScroll: true });
          }
        }}
        anchorEl={slotRef.current}
        placement="bottom-end"
        matchAnchorWidth
        className="prop-popover entity-ref-popover"
        role="dialog"
        aria-label={label ? `选择 ${label}` : `选择 ${roleText}`}
        onKeyDown={handlePopKeyDown}
      >
        <div className="search-wrap">
          <Icon name="search" size="sm" />
          <input
            ref={searchRef}
            type="search"
            placeholder={`搜索 ${roleText} 名称或 ID…`}
            value={query}
            onChange={(e) => {
              setQuery(e.target.value);
              setActiveIdx(0);
            }}
          />
        </div>
        <div className="prop-picker-list">
          <button
            ref={(el) => {
              itemRefs.current[0] = el;
            }}
            type="button"
            className={`prop-picker-item${!value?.entity ? " active" : ""}${
              activeIdx === 0 ? " is-highlighted" : ""
            }`}
            onMouseEnter={() => setActiveIdx(0)}
            onClick={() => commitIndex(0)}
          >
            <Icon name="close" size="sm" style={{ color: "var(--text-muted)" }} />
            <span className="prop-picker-label" style={{ color: "var(--text-secondary)" }}>
              清空引用
            </span>
            {!value?.entity && <Icon name="check" size="sm" />}
          </button>
          {filtered.length === 0 ? (
            <div className="fx-select-empty">当前场景无匹配{roleText}</div>
          ) : (
            filtered.map((e, i) => {
              const listIdx = i + 1;
              const active = value?.entity === e.id;
              return (
                <button
                  key={e.id}
                  ref={(el) => {
                    itemRefs.current[listIdx] = el;
                  }}
                  type="button"
                  data-entity-option={e.id}
                  className={`prop-picker-item${active ? " active" : ""}${
                    listIdx === activeIdx ? " is-highlighted" : ""
                  }`}
                  onMouseEnter={() => setActiveIdx(listIdx)}
                  onClick={() => commitIndex(listIdx)}
                >
                  <Icon name="hierarchy" size="sm" style={{ color: "var(--kind-scene)" }} />
                  <span className="add-comp-item-main">
                    <span className="prop-picker-title">{e.name}</span>
                    <span className="add-comp-item-desc">Entity #{e.id}</span>
                  </span>
                  {active && <Icon name="check" size="sm" />}
                </button>
              );
            })
          )}
        </div>
      </Popover>
    </>
  );
};
