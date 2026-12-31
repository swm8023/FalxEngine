import React, { useEffect, useLayoutEffect, useRef, useState } from "react";
import { createPortal } from "react-dom";

export interface RichTooltipProps {
  title: string;
  fieldKey?: string;
  typeLabel?: string;
  description?: string;
  rangeText?: string;
  unit?: string;
  shortcutHint?: string;
  disabled?: boolean;
  children: React.ReactElement<React.HTMLAttributes<HTMLElement>>;
}

export const RichTooltip: React.FC<RichTooltipProps> = ({
  title,
  fieldKey,
  typeLabel,
  description,
  rangeText,
  unit,
  shortcutHint,
  disabled,
  children,
}) => {
  const [open, setOpen] = useState(false);
  const [pos, setPos] = useState<{ left: number; top: number } | null>(null);
  const anchorRef = useRef<HTMLElement | null>(null);
  const popRef = useRef<HTMLDivElement | null>(null);
  const timerRef = useRef<number>(0);

  const hasContent = Boolean(description || fieldKey || rangeText || shortcutHint);

  const hideNow = () => {
    window.clearTimeout(timerRef.current);
    timerRef.current = 0;
    setOpen(false);
    setPos(null);
  };

  useEffect(() => () => window.clearTimeout(timerRef.current), []);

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
      if (!el || !el.isConnected) {
        hideNow();
        return;
      }
      const rect = el.getBoundingClientRect();
      if (rect.width === 0 && rect.height === 0) {
        hideNow();
        return;
      }
      const popW = popRef.current?.offsetWidth ?? 280;
      const popH = popRef.current?.offsetHeight ?? 96;
      const vw = win.innerWidth;
      const vh = win.innerHeight;
      let left = rect.left - popW - 10;
      if (left < 8) left = Math.min(vw - popW - 8, rect.left);
      left = Math.max(8, left);
      let top = rect.top - 4;
      if (top + popH > vh - 8) top = Math.max(8, vh - popH - 8);
      setPos({ left: Math.round(left), top: Math.round(top) });
    };

    update();
    const onKey = (ev: KeyboardEvent) => {
      if (ev.key === "Escape") hideNow();
    };
    doc.addEventListener("scroll", update, true);
    win.addEventListener("resize", update);
    win.addEventListener("blur", hideNow);
    win.addEventListener("keydown", onKey, true);
    return () => {
      doc.removeEventListener("scroll", update, true);
      win.removeEventListener("resize", update);
      win.removeEventListener("blur", hideNow);
      win.removeEventListener("keydown", onKey, true);
    };
  }, [open]);

  if (disabled || !hasContent) return children;

  const showSoon = (el: HTMLElement) => {
    anchorRef.current = el;
    window.clearTimeout(timerRef.current);
    timerRef.current = window.setTimeout(() => {
      if (anchorRef.current?.isConnected) setOpen(true);
    }, 220);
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

  const metaParts = [
    typeLabel,
    rangeText ? `范围 ${rangeText}` : undefined,
    unit ? `单位 ${unit}` : undefined,
    shortcutHint,
  ].filter(Boolean);

  const portalBody = anchorRef.current?.ownerDocument?.body;

  return (
    <>
      {child}
      {open &&
        portalBody &&
        createPortal(
          <div
            ref={popRef}
            className="rich-tooltip-pop"
            role="tooltip"
            style={{
              left: pos?.left ?? -9999,
              top: pos?.top ?? -9999,
              visibility: pos ? undefined : "hidden",
            }}
          >
            <div className="rich-tooltip-head">
              <span className="rich-tooltip-title">{title}</span>
              {fieldKey && <span className="rich-tooltip-key">{fieldKey}</span>}
            </div>
            {description && <div className="rich-tooltip-desc">{description}</div>}
            {metaParts.length > 0 && (
              <div className="rich-tooltip-meta">
                {metaParts.map((p, idx) => (
                  <span key={idx}>{p}</span>
                ))}
              </div>
            )}
          </div>,
          portalBody
        )}
    </>
  );
};
