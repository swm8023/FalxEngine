import React, { useEffect, useMemo, useRef, useState } from "react";
import { Icon, type IconName } from "@/components/Icon";
import { Popover, type PopoverPlacement } from "@/components/ui/Popover";

export interface DropdownEntry {
  id?: string;
  label?: string;
  icon?: IconName;
  checked?: boolean;
  shortcut?: string;
  section?: string;
  divider?: boolean;
  danger?: boolean;
  disabled?: boolean;
  custom?: React.ReactNode;
  onClick?: () => unknown;
}

interface DropdownProps {
  triggerId?: string;
  triggerClassName?: string;
  triggerTitle?: string;
  triggerAriaLabel?: string;
  menuClassName?: string;
  placement?: PopoverPlacement;
  triggerContent: React.ReactNode;
  items: DropdownEntry[];
}

export const Dropdown: React.FC<DropdownProps> = ({
  triggerId,
  triggerClassName = "btn ghost",
  triggerTitle,
  triggerAriaLabel,
  menuClassName,
  placement = "bottom-start",
  triggerContent,
  items,
}) => {
  const [open, setOpen] = useState(false);
  const [activeIdx, setActiveIdx] = useState<number>(-1);
  const btnRef = useRef<HTMLButtonElement>(null);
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
    const win = btnRef.current?.ownerDocument?.defaultView ?? window;
    const raf = win.requestAnimationFrame(() => {
      menuRef.current?.focus({ preventScroll: true });
    });
    return () => win.cancelAnimationFrame(raf);
  }, [open]);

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

  const closeMenu = (restoreFocus = false) => {
    setOpen(false);
    if (restoreFocus) btnRef.current?.focus({ preventScroll: true });
  };

  const handleMenuKeyDown = (ev: React.KeyboardEvent<HTMLDivElement>) => {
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
        closeMenu(true);
        item.onClick?.();
      }
    } else if (ev.key === "Tab") {
      closeMenu(false);
    }
  };

  return (
    <>
      <button
        ref={btnRef}
        id={triggerId}
        type="button"
        className={triggerClassName}
        title={triggerTitle}
        aria-label={triggerAriaLabel}
        aria-haspopup="menu"
        aria-expanded={open}
        onClick={() => setOpen((v) => !v)}
        onKeyDown={(ev) => {
          if (!open && (ev.key === "ArrowDown" || ev.key === "ArrowUp")) {
            ev.preventDefault();
            setOpen(true);
            if (actionableIndices.length) {
              setActiveIdx(ev.key === "ArrowDown" ? actionableIndices[0] : actionableIndices[actionableIndices.length - 1]);
            }
          }
        }}
      >
        {triggerContent}
      </button>

      <Popover
        ref={menuRef}
        open={open}
        onClose={() => closeMenu(false)}
        anchorEl={btnRef.current}
        placement={placement}
        className={`popup-menu${menuClassName ? ` ${menuClassName}` : ""}`}
        role="menu"
        tabIndex={-1}
        onKeyDown={handleMenuKeyDown}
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
                closeMenu(false);
                void item.onClick?.();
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
    </>
  );
};
