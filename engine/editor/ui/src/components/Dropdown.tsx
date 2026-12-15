import React, { useEffect, useRef, useState } from "react";

export interface DropdownEntry {
  id?: string;
  label?: string;
  shortcut?: string;
  section?: string;
  divider?: boolean;
  danger?: boolean;
  disabled?: boolean;
  custom?: React.ReactNode;
  onClick?: () => void;
}

interface DropdownProps {
  triggerId?: string;
  triggerClassName?: string;
  triggerTitle?: string;
  menuClassName?: string;
  triggerContent: React.ReactNode;
  items: DropdownEntry[];
}

export const Dropdown: React.FC<DropdownProps> = ({
  triggerId,
  triggerClassName = "btn ghost",
  triggerTitle,
  menuClassName,
  triggerContent,
  items,
}) => {
  const [open, setOpen] = useState(false);
  const [pos, setPos] = useState<{ left: number; top: number }>({ left: 0, top: 0 });
  const btnRef = useRef<HTMLButtonElement>(null);
  const menuRef = useRef<HTMLDivElement>(null);

  useEffect(() => {
    if (!open) return;
    const onDown = (e: MouseEvent) => {
      const target = e.target as Node;
      if (btnRef.current?.contains(target) || menuRef.current?.contains(target)) return;
      setOpen(false);
    };
    const onKey = (e: KeyboardEvent) => {
      if (e.key === "Escape") setOpen(false);
    };
    window.addEventListener("mousedown", onDown);
    window.addEventListener("keydown", onKey);
    return () => {
      window.removeEventListener("mousedown", onDown);
      window.removeEventListener("keydown", onKey);
    };
  }, [open]);

  const toggle = () => {
    if (!open && btnRef.current) {
      const r = btnRef.current.getBoundingClientRect();
      setPos({
        left: Math.min(window.innerWidth - 210, Math.max(6, r.left)),
        top: r.bottom + 4,
      });
    }
    setOpen((v) => !v);
  };

  return (
    <>
      <button
        ref={btnRef}
        id={triggerId}
        type="button"
        className={triggerClassName}
        title={triggerTitle}
        aria-expanded={open}
        onClick={toggle}
      >
        {triggerContent}
      </button>
      {open && (
        <div
          ref={menuRef}
          className={`popup-menu${menuClassName ? ` ${menuClassName}` : ""}`}
          style={{ left: pos.left, top: pos.top }}
          role="menu"
        >
          {items.map((item, idx) => {
            if (item.divider) return <div key={`d-${idx}`} className="menu-divider" />;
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
            return (
              <button
                key={item.id || `${item.label}-${idx}`}
                id={item.id}
                type="button"
                role="menuitem"
                className={`menu-item${item.danger ? " danger" : ""}`}
                disabled={item.disabled}
                onClick={() => {
                  setOpen(false);
                  item.onClick?.();
                }}
              >
                <span>{item.label}</span>
                {item.shortcut && <span className="menu-kbd">{item.shortcut}</span>}
              </button>
            );
          })}
        </div>
      )}
    </>
  );
};
