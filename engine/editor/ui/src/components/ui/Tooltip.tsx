import React, { useEffect, useLayoutEffect, useRef, useState } from "react";
import { createPortal } from "react-dom";

export type TooltipPlacement = "top" | "bottom" | "left" | "right";

export interface TooltipProps {
  content: React.ReactNode;
  shortcut?: string;
  placement?: TooltipPlacement;
  delayMs?: number;
  disabled?: boolean;
  className?: string;
  children: React.ReactElement<React.HTMLAttributes<HTMLElement>>;
}

export const Tooltip: React.FC<TooltipProps> = ({
  content,
  shortcut,
  placement = "top",
  delayMs = 260,
  disabled = false,
  className = "",
  children,
}) => {
  const [open, setOpen] = useState(false);
  const [pos, setPos] = useState<{ left: number; top: number } | null>(null);
  const anchorRef = useRef<HTMLElement | null>(null);
  const popRef = useRef<HTMLDivElement | null>(null);
  const timerRef = useRef<number>(0);

  const hideNow = () => {
    window.clearTimeout(timerRef.current);
    timerRef.current = 0;
    setOpen(false);
    setPos(null);
  };

  useEffect(() => {
    return () => {
      window.clearTimeout(timerRef.current);
    };
  }, []);

  useEffect(() => {
    if (disabled && open) hideNow();
  }, [disabled, open]);

  useLayoutEffect(() => {
    if (!open) return;
    const anchor = anchorRef.current;
    if (!anchor || !anchor.isConnected) {
      hideNow();
      return;
    }
    const doc = anchor.ownerDocument;
    const win = doc.defaultView ?? window;

    const update = () => {
      const el = anchorRef.current;
      const pop = popRef.current;
      if (!el || !el.isConnected) {
        hideNow();
        return;
      }
      const rect = el.getBoundingClientRect();
      // Guard against detached/hidden elements returning a zeroed rect at (0,0) -> (8,8).
      if (rect.width === 0 && rect.height === 0) {
        hideNow();
        return;
      }
      const popW = pop?.offsetWidth ?? 160;
      const popH = pop?.offsetHeight ?? 26;
      const vw = win.innerWidth;
      const vh = win.innerHeight;
      const gap = 6;
      const margin = 8;

      let left = rect.left + rect.width / 2 - popW / 2;
      let top = rect.top - popH - gap;

      if (placement === "top") {
        if (top < margin && rect.bottom + gap + popH <= vh - margin) {
          top = rect.bottom + gap;
        }
      } else if (placement === "bottom") {
        top = rect.bottom + gap;
        if (top + popH > vh - margin && rect.top - gap - popH >= margin) {
          top = rect.top - popH - gap;
        }
      } else if (placement === "left") {
        left = rect.left - popW - gap;
        top = rect.top + rect.height / 2 - popH / 2;
        if (left < margin) left = rect.right + gap;
      } else if (placement === "right") {
        left = rect.right + gap;
        top = rect.top + rect.height / 2 - popH / 2;
        if (left + popW > vw - margin) left = rect.left - popW - gap;
      }

      left = Math.max(margin, Math.min(vw - popW - margin, left));
      top = Math.max(margin, Math.min(vh - popH - margin, top));
      setPos({ left: Math.round(left), top: Math.round(top) });
    };

    update();
    const onKey = (ev: KeyboardEvent) => {
      if (ev.key === "Escape") hideNow();
    };
    doc.addEventListener("scroll", hideNow, true);
    win.addEventListener("resize", update);
    win.addEventListener("blur", hideNow);
    win.addEventListener("keydown", onKey, true);
    return () => {
      doc.removeEventListener("scroll", hideNow, true);
      win.removeEventListener("resize", update);
      win.removeEventListener("blur", hideNow);
      win.removeEventListener("keydown", onKey, true);
    };
  }, [open, placement]);

  if (disabled || content === null || content === undefined || content === "") {
    return children;
  }

  const showSoon = (el: HTMLElement) => {
    anchorRef.current = el;
    window.clearTimeout(timerRef.current);
    timerRef.current = window.setTimeout(() => {
      if (anchorRef.current?.isConnected) setOpen(true);
    }, delayMs);
  };

  const child = React.cloneElement(children, {
    onMouseEnter: (e: React.MouseEvent<HTMLElement>) => {
      children.props.onMouseEnter?.(e);
      showSoon(e.currentTarget);
    },
    onMouseLeave: (e: React.MouseEvent<HTMLElement>) => {
      children.props.onMouseLeave?.(e);
      hideNow();
    },
    onFocus: (e: React.FocusEvent<HTMLElement>) => {
      children.props.onFocus?.(e);
      showSoon(e.currentTarget);
    },
    onBlur: (e: React.FocusEvent<HTMLElement>) => {
      children.props.onBlur?.(e);
      hideNow();
    },
    onPointerDown: (e: React.PointerEvent<HTMLElement>) => {
      children.props.onPointerDown?.(e);
      hideNow();
    },
  });

  const portalBody = anchorRef.current?.ownerDocument?.body;

  return (
    <>
      {child}
      {open &&
        portalBody &&
        createPortal(
          <div
            ref={popRef}
            role="tooltip"
            className={`fx-tooltip${className ? ` ${className}` : ""}`}
            style={{
              left: pos?.left ?? -9999,
              top: pos?.top ?? -9999,
              visibility: pos ? undefined : "hidden",
            }}
          >
            <span>{content}</span>
            {shortcut && <kbd className="fx-tooltip-kbd">{shortcut}</kbd>}
          </div>,
          portalBody
        )}
    </>
  );
};
