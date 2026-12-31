import React, { useEffect, useMemo, useRef, useState } from "react";
import { Icon, type IconName } from "@/components/Icon";
import { Popover } from "@/components/ui/Popover";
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
  const [activeIdx, setActiveIdx] = useState(-1);
  const triggerRef = useRef<HTMLButtonElement | null>(null);
  const searchRef = useRef<HTMLInputElement | null>(null);
  const itemRefs = useRef<Map<string, HTMLButtonElement | null>>(new Map());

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

  const flatEnabled = useMemo(
    () => grouped.flatMap(([, items]) => items).filter((o) => !o.disabledReason),
    [grouped]
  );

  useEffect(() => {
    if (!open) {
      setQuery("");
      setActiveIdx(-1);
      return;
    }
    setActiveIdx(flatEnabled.length > 0 ? 0 : -1);
    const win = triggerRef.current?.ownerDocument?.defaultView ?? window;
    const raf = win.requestAnimationFrame(() => searchRef.current?.focus({ preventScroll: true }));
    return () => win.cancelAnimationFrame(raf);
  }, [open]);

  useEffect(() => {
    if (!open) return;
    if (activeIdx < 0 || activeIdx >= flatEnabled.length) {
      setActiveIdx(flatEnabled.length > 0 ? 0 : -1);
    }
  }, [open, flatEnabled.length, activeIdx]);

  useEffect(() => {
    if (!open || activeIdx < 0) return;
    const key = flatEnabled[activeIdx]?.type.key;
    if (key) itemRefs.current.get(key)?.scrollIntoView?.({ block: "nearest" });
  }, [open, activeIdx, flatEnabled]);

  const handleKeyDown = (ev: React.KeyboardEvent) => {
    if (!flatEnabled.length) return;
    if (ev.key === "ArrowDown") {
      ev.preventDefault();
      setActiveIdx((i) => (i + 1) % flatEnabled.length);
    } else if (ev.key === "ArrowUp") {
      ev.preventDefault();
      setActiveIdx((i) => (i - 1 + flatEnabled.length) % flatEnabled.length);
    } else if (ev.key === "Enter" && activeIdx >= 0) {
      ev.preventDefault();
      const chosen = flatEnabled[activeIdx];
      if (chosen) {
        setOpen(false);
        onSelect(chosen.type);
      }
    }
  };

  const activeKey = activeIdx >= 0 ? flatEnabled[activeIdx]?.type.key : null;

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

      <Popover
        open={open}
        onClose={(reason) => {
          setOpen(false);
          if (reason === "escape") {
            triggerRef.current?.focus({ preventScroll: true });
          }
        }}
        anchorEl={triggerRef.current}
        placement="bottom-start"
        matchAnchorWidth
        className="prop-popover add-comp-popover"
        role="listbox"
        aria-label="可添加组件列表"
        onKeyDown={handleKeyDown}
      >
        <div className="search-wrap">
          <Icon name="search" size="sm" />
          <input
            ref={searchRef}
            type="search"
            placeholder="搜索组件名称或类型…"
            value={query}
            onChange={(e) => {
              setQuery(e.target.value);
              setActiveIdx(0);
            }}
          />
        </div>
        <div className="prop-picker-list">
          {grouped.length === 0 ? (
            <div className="fx-select-empty">没有匹配的组件</div>
          ) : (
            grouped.map(([category, items]) => (
              <React.Fragment key={category}>
                <div className="add-comp-cat">{category}</div>
                {items.map((opt) => {
                  const isHighlighted = opt.type.key === activeKey;
                  return (
                    <button
                      key={opt.type.key}
                      ref={(el) => {
                        itemRefs.current.set(opt.type.key, el);
                      }}
                      type="button"
                      role="option"
                      data-component-add={opt.type.key}
                      disabled={Boolean(opt.disabledReason)}
                      className={`prop-picker-item${isHighlighted ? " is-highlighted" : ""}`}
                      title={opt.disabledReason || opt.description || opt.type.key}
                      onMouseEnter={() => {
                        if (!opt.disabledReason) {
                          const idx = flatEnabled.findIndex((f) => f.type.key === opt.type.key);
                          if (idx >= 0) setActiveIdx(idx);
                        }
                      }}
                      onClick={() => {
                        setOpen(false);
                        onSelect(opt.type);
                      }}
                    >
                      <span className="comp-card-icon" style={{ color: "var(--accent-hover)" }}>
                        <Icon name={opt.icon} size="sm" />
                      </span>
                      <span className="add-comp-item-main">
                        <span className="prop-picker-title">{opt.label}</span>
                        <span className="add-comp-item-desc">
                          {opt.disabledReason || opt.description || opt.type.key}
                        </span>
                      </span>
                    </button>
                  );
                })}
              </React.Fragment>
            ))
          )}
        </div>
      </Popover>
    </>
  );
};
