import React, { useEffect, useLayoutEffect, useMemo, useRef, useState } from "react";
import { createPortal } from "react-dom";
import { Icon } from "@/components/Icon";
import { useEditorStore } from "@/core/editorStore";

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

export const EntityRefInput: React.FC<EntityRefInputProps> = ({
  id,
  label,
  value,
  requiredComponentKey = "",
  requiredComponentLabel,
  disabled = false,
  onChange,
}) => {
  const { snapshot, selectEntity } = useEditorStore();
  const [open, setOpen] = useState(false);
  const [query, setQuery] = useState("");
  const [pos, setPos] = useState({ left: 0, top: 0, width: 256 });
  const slotRef = useRef<HTMLDivElement | null>(null);
  const popRef = useRef<HTMLDivElement | null>(null);
  const searchRef = useRef<HTMLInputElement | null>(null);

  const entities = snapshot.scene?.entities ?? [];
  const matchingEntities = useMemo(
    () => entities.filter((e) => !requiredComponentKey || Boolean(e.components?.[requiredComponentKey])),
    [entities, requiredComponentKey]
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

  useLayoutEffect(() => {
    if (!open || !slotRef.current) return;
    const rect = slotRef.current.getBoundingClientRect();
    const width = Math.max(rect.width, 240);
    const estH = 260;
    const left = Math.max(8, Math.min(window.innerWidth - width - 8, rect.right - width));
    const top =
      rect.bottom + estH + 8 < window.innerHeight
        ? rect.bottom + 4
        : Math.max(8, rect.top - estH - 4);
    setPos({ left, top, width });
  }, [open]);

  useEffect(() => {
    if (!open) {
      setQuery("");
      return;
    }
    searchRef.current?.focus();
    const onDown = (e: MouseEvent) => {
      const t = e.target as Node;
      if (popRef.current?.contains(t) || slotRef.current?.contains(t)) return;
      setOpen(false);
    };
    const onKey = (e: KeyboardEvent) => {
      if (e.key === "Escape") setOpen(false);
    };
    document.addEventListener("mousedown", onDown);
    window.addEventListener("keydown", onKey);
    return () => {
      document.removeEventListener("mousedown", onDown);
      window.removeEventListener("keydown", onKey);
    };
  }, [open]);

  const roleText = requiredComponentLabel || requiredComponentKey || "实体";

  return (
    <>
      <div
        ref={slotRef}
        id={id}
        data-entity-id={value?.entity ?? ""}
        className={`asset-ref-slot${broken ? " broken" : ""}`}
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
          className="asset-ref-info"
          role="button"
          tabIndex={disabled ? -1 : 0}
          aria-label={label}
          data-entity-id={value?.entity ?? ""}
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
              : `场景${roleText}引用`}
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

      {open &&
        createPortal(
          <div
            ref={popRef}
            className="prop-popover"
            style={{ left: pos.left, top: pos.top, width: pos.width }}
          >
            <div className="search-wrap">
              <Icon name="search" size="sm" />
              <input
                ref={searchRef}
                type="search"
                placeholder={`搜索 ${roleText} 名称或 ID…`}
                value={query}
                onChange={(e) => setQuery(e.target.value)}
              />
            </div>
            <div className="prop-picker-list">
              <button
                type="button"
                className={`prop-picker-item${!value?.entity ? " active" : ""}`}
                onClick={() => {
                  setOpen(false);
                  onChange(undefined);
                }}
              >
                <Icon name="close" size="sm" style={{ color: "var(--text-muted)" }} />
                <span style={{ flex: 1, color: "var(--text-secondary)" }}>清空引用</span>
                {!value?.entity && <Icon name="check" size="sm" />}
              </button>
              {filtered.length === 0 ? (
                <div style={{ padding: "8px 6px", color: "var(--text-muted)", fontSize: 11, textAlign: "center" }}>
                  当前场景无匹配{roleText}
                </div>
              ) : (
                filtered.map((e) => {
                  const active = value?.entity === e.id;
                  return (
                    <button
                      key={e.id}
                      type="button"
                      data-entity-option={e.id}
                      className={`prop-picker-item${active ? " active" : ""}`}
                      onClick={() => {
                        setOpen(false);
                        onChange({
                          entity: e.id,
                          ...(requiredComponentKey ? { component: requiredComponentKey } : {}),
                        });
                      }}
                    >
                      <Icon name="hierarchy" size="sm" style={{ color: "var(--kind-scene)" }} />
                      <span className="add-comp-item-main">
                        <span style={{ fontSize: 11.5, fontWeight: 500 }}>{e.name}</span>
                        <span className="add-comp-item-desc">Entity #{e.id}</span>
                      </span>
                      {active && <Icon name="check" size="sm" />}
                    </button>
                  );
                })
              )}
            </div>
          </div>,
          document.body
        )}
    </>
  );
};
