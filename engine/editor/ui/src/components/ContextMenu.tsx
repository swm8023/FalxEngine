import React, { useEffect, useRef } from "react";
import { create } from "zustand";
import type { DropdownEntry } from "./Dropdown";

interface ContextMenuState {
  open: boolean;
  x: number;
  y: number;
  items: DropdownEntry[];
  show: (x: number, y: number, items: DropdownEntry[]) => void;
  close: () => void;
}

export const useContextMenuStore = create<ContextMenuState>((set) => ({
  open: false,
  x: 0,
  y: 0,
  items: [],
  show: (x, y, items) => set({ open: true, x, y, items }),
  close: () => set({ open: false, items: [] }),
}));

export const ContextMenuOverlay: React.FC = () => {
  const { open, x, y, items, close } = useContextMenuStore();
  const ref = useRef<HTMLDivElement>(null);

  useEffect(() => {
    if (!open) return;
    const onDown = (e: MouseEvent) => {
      if (ref.current?.contains(e.target as Node)) return;
      close();
    };
    const onKey = (e: KeyboardEvent) => {
      if (e.key === "Escape") close();
    };
    window.addEventListener("mousedown", onDown);
    window.addEventListener("keydown", onKey);
    return () => {
      window.removeEventListener("mousedown", onDown);
      window.removeEventListener("keydown", onKey);
    };
  }, [open, close]);

  if (!open) return null;

  const left = Math.min(window.innerWidth - 205, Math.max(6, x));
  const top = Math.min(window.innerHeight - Math.max(120, items.length * 28), Math.max(6, y));

  return (
    <div ref={ref} className="popup-menu" style={{ left, top }} role="menu">
      {items.map((item, idx) => {
        if (item.divider) return <div key={`d-${idx}`} className="menu-divider" />;
        if (item.section) return <div key={`s-${idx}`} className="menu-section-label">{item.section}</div>;
        return (
          <button
            key={item.id || `${item.label}-${idx}`}
            id={item.id}
            type="button"
            role="menuitem"
            className={`menu-item${item.danger ? " danger" : ""}`}
            disabled={item.disabled}
            onClick={() => {
              close();
              item.onClick?.();
            }}
          >
            <span>{item.label}</span>
            {item.shortcut && <span className="menu-kbd">{item.shortcut}</span>}
          </button>
        );
      })}
    </div>
  );
};
