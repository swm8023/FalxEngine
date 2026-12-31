import React, { useEffect, useMemo, useRef, useState } from "react";
import { create } from "zustand";
import { Icon } from "@/components/Icon";
import { Popover } from "@/components/ui/Popover";
import type { DropdownEntry } from "./Dropdown";

interface ContextMenuState {
  open: boolean;
  x: number;
  y: number;
  items: DropdownEntry[];
  ownerDocument: Document | null;
  show: (x: number, y: number, items: DropdownEntry[], ownerDocument?: Document | null) => void;
  close: () => void;
}

export const useContextMenuStore = create<ContextMenuState>((set) => ({
  open: false,
  x: 0,
  y: 0,
  items: [],
  ownerDocument: null,
  show: (x, y, items, ownerDocument = null) =>
    set({ open: true, x, y, items, ownerDocument }),
  close: () => set({ open: false, items: [], ownerDocument: null }),
}));

export const ContextMenuOverlay: React.FC = () => {
  const { open, x, y, items, ownerDocument, close } = useContextMenuStore();
  const [activeIdx, setActiveIdx] = useState<number>(-1);
  const menuRef = useRef<HTMLDivElement>(null);

  const actionableIndices = useMemo(() => {
    const out: number[] = [];
    items.forEach((item, idx) => {
      if (!item.divider && !item.section && item.custom === undefined && !item.disabled) {
        out.push(idx);
      }
    });
    return out;
  }, [items]);

  useEffect(() => {
    if (!open) {
      setActiveIdx(-1);
      return;
    }
    setActiveIdx(actionableIndices[0] ?? -1);
    const win = ownerDocument?.defaultView ?? window;
    const raf = win.requestAnimationFrame(() => {
      menuRef.current?.focus({ preventScroll: true });
    });
    return () => win.cancelAnimationFrame(raf);
  }, [open, x, y, actionableIndices, ownerDocument]);

  const moveHighlight = (delta: 1 | -1) => {
    if (!actionableIndices.length) return;
    const pos = actionableIndices.indexOf(activeIdx);
    const nextPos =
      pos === -1
        ? delta === 1
          ? 0
          : actionableIndices.length - 1
        : (pos + delta + actionableIndices.length) % actionableIndices.length;
    setActiveIdx(actionableIndices[nextPos]);
  };

  const handleKeyDown = (ev: React.KeyboardEvent<HTMLDivElement>) => {
    const target = ev.target as HTMLElement | null;
    if (target?.closest(".menu-custom")) return;

    if (ev.key === "ArrowDown") {
      ev.preventDefault();
      moveHighlight(1);
    } else if (ev.key === "ArrowUp") {
      ev.preventDefault();
      moveHighlight(-1);
    } else if (ev.key === "Home") {
      ev.preventDefault();
      if (actionableIndices.length) setActiveIdx(actionableIndices[0]);
    } else if (ev.key === "End") {
      ev.preventDefault();
      if (actionableIndices.length) setActiveIdx(actionableIndices[actionableIndices.length - 1]);
    } else if (ev.key === "Enter" || ev.key === " ") {
      if (activeIdx >= 0 && actionableIndices.includes(activeIdx)) {
        ev.preventDefault();
        const item = items[activeIdx];
        close();
        item.onClick?.();
      }
    } else if (ev.key === "Tab") {
      close();
    }
  };

  return (
    <Popover
      ref={menuRef}
      open={open}
      onClose={close}
      anchorPoint={{ x, y }}
      ownerDocument={ownerDocument}
      placement="bottom-start"
      offset={0}
      scrollBehavior="close"
      layerKind="context-menu"
      className="popup-menu"
      role="menu"
      tabIndex={-1}
      onKeyDown={handleKeyDown}
    >
      {items.map((item, idx) => {
        if (item.divider) return <div key={`d-${idx}`} className="menu-divider" role="separator" />;
        if (item.section) {
          return (
            <div key={`s-${idx}`} className="menu-section-label">
              {item.section}
            </div>
          );
        }
        if (item.custom !== undefined) {
          return (
            <div key={item.id || `c-${idx}`} className="menu-custom">
              {item.custom}
            </div>
          );
        }
        const highlighted = idx === activeIdx;
        return (
          <button
            key={item.id || `${item.label}-${idx}`}
            id={item.id}
            type="button"
            role="menuitem"
            className={`menu-item${item.danger ? " danger" : ""}${highlighted ? " is-highlighted" : ""}${
              item.checked ? " is-selected" : ""
            }`}
            disabled={item.disabled}
            onMouseEnter={() => {
              if (!item.disabled) setActiveIdx(idx);
            }}
            onClick={() => {
              close();
              item.onClick?.();
            }}
          >
            {item.checked !== undefined && (
              <span className="menu-check">{item.checked ? <Icon name="check" size="sm" /> : null}</span>
            )}
            {item.icon && <Icon name={item.icon} size="sm" />}
            <span>{item.label}</span>
            {item.shortcut && <span className="menu-kbd">{item.shortcut}</span>}
          </button>
        );
      })}
    </Popover>
  );
};
