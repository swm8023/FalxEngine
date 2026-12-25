import React, { useEffect, useLayoutEffect, useMemo, useRef, useState } from "react";
import { createPortal } from "react-dom";
import { Icon, type IconName } from "@/components/Icon";
import type { ComponentType } from "@/core/types";

export interface AddableComponentOption {
  type: ComponentType;
  label: string;
  category: string;
  icon: IconName;
  description: string;
  disabledReason?: string;
}

export const AddComponentPopover: React.FC<{
  options: AddableComponentOption[];
  disabled?: boolean;
  onSelect: (type: ComponentType) => void;
}> = ({ options, disabled = false, onSelect }) => {
  const [open, setOpen] = useState(false);
  const [query, setQuery] = useState("");
  const [pos, setPos] = useState({ left: 0, top: 0, width: 280 });
  const triggerRef = useRef<HTMLButtonElement | null>(null);
  const popRef = useRef<HTMLDivElement | null>(null);
  const searchRef = useRef<HTMLInputElement | null>(null);

  const grouped = useMemo(() => {
    const q = query.trim().toLowerCase();
    const list = q
      ? options.filter((o) =>
          `${o.label} ${o.type.key} ${o.category} ${o.description}`.toLowerCase().includes(q)
        )
      : options;
    const map = new Map<string, AddableComponentOption[]>();
    for (const item of list) {
      const cat = item.category || "其他";
      const bucket = map.get(cat) ?? [];
      bucket.push(item);
      map.set(cat, bucket);
    }
    return Array.from(map.entries());
  }, [options, query]);

  useLayoutEffect(() => {
    if (!open || !triggerRef.current) return;
    const rect = triggerRef.current.getBoundingClientRect();
    const width = Math.max(rect.width, 260);
    const estH = 310;
    const left = Math.max(8, Math.min(window.innerWidth - width - 8, rect.left));
    const top =
      rect.bottom + estH + 8 < window.innerHeight
        ? rect.bottom + 5
        : Math.max(8, rect.top - estH - 5);
    setPos({ left, top, width });
  }, [open, grouped.length]);

  useEffect(() => {
    if (!open) {
      setQuery("");
      return;
    }
    searchRef.current?.focus();
    const onDown = (e: MouseEvent) => {
      const t = e.target as Node;
      if (popRef.current?.contains(t) || triggerRef.current?.contains(t)) return;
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

  return (
    <>
      <button
        ref={triggerRef}
        id="ins-add-component"
        type="button"
        className="add-comp-trigger"
        disabled={disabled || options.length === 0}
        aria-label="添加组件"
        aria-haspopup="listbox"
        aria-expanded={open}
        onClick={() => !disabled && setOpen((v) => !v)}
      >
        <Icon name="plus" size="sm" />
        <span>添加组件</span>
      </button>

      {open &&
        createPortal(
          <div
            ref={popRef}
            className="prop-popover add-comp-popover"
            role="listbox"
            aria-label="可添加组件列表"
            style={{ left: pos.left, top: pos.top, width: pos.width }}
          >
            <div className="search-wrap">
              <Icon name="search" size="sm" />
              <input
                ref={searchRef}
                type="search"
                placeholder="搜索组件名称或类型…"
                value={query}
                onChange={(e) => setQuery(e.target.value)}
              />
            </div>
            <div className="prop-picker-list">
              {grouped.length === 0 ? (
                <div style={{ padding: "12px 6px", color: "var(--text-muted)", fontSize: 11, textAlign: "center" }}>
                  没有匹配的组件
                </div>
              ) : (
                grouped.map(([category, items]) => (
                  <React.Fragment key={category}>
                    <div className="add-comp-cat">{category}</div>
                    {items.map((opt) => (
                      <button
                        key={opt.type.key}
                        type="button"
                        role="option"
                        data-component-add={opt.type.key}
                        disabled={Boolean(opt.disabledReason)}
                        className="prop-picker-item"
                        title={opt.disabledReason || opt.description || opt.type.key}
                        onClick={() => {
                          setOpen(false);
                          onSelect(opt.type);
                        }}
                      >
                        <span className="comp-card-icon" style={{ color: "var(--accent-hover)" }}>
                          <Icon name={opt.icon} size="sm" />
                        </span>
                        <span className="add-comp-item-main">
                          <span style={{ fontSize: 11.5, fontWeight: 500 }}>{opt.label}</span>
                          <span className="add-comp-item-desc">
                            {opt.disabledReason || opt.description || opt.type.key}
                          </span>
                        </span>
                      </button>
                    ))}
                  </React.Fragment>
                ))
              )}
            </div>
          </div>,
          document.body
        )}
    </>
  );
};
