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
  const [pos, setPos] = useState<{ left: number; top: number }>({ left: 0, top: 0 });
  const anchorRef = useRef<HTMLElement | null>(null);
  const popRef = useRef<HTMLDivElement | null>(null);
  const timerRef = useRef<number>(0);

  const hasContent = Boolean(description || fieldKey || rangeText || shortcutHint);

  useEffect(() => () => window.clearTimeout(timerRef.current), []);

  useLayoutEffect(() => {
    if (!open || !anchorRef.current) return;
    const update = () => {
      const anchor = anchorRef.current;
      if (!anchor) return;
      const rect = anchor.getBoundingClientRect();
      const popW = popRef.current?.offsetWidth ?? 280;
      const popH = popRef.current?.offsetHeight ?? 96;
      const vw = window.innerWidth;
      const vh = window.innerHeight;
      let left = rect.left - popW - 10;
      if (left < 8) left = Math.min(vw - popW - 8, rect.left);
      left = Math.max(8, left);
      let top = rect.top - 4;
      if (top + popH > vh - 8) top = Math.max(8, vh - popH - 8);
      setPos({ left, top });
    };
    update();
    window.addEventListener("scroll", update, true);
    window.addEventListener("resize", update);
    return () => {
      window.removeEventListener("scroll", update, true);
      window.removeEventListener("resize", update);
    };
  }, [open]);

  if (disabled || !hasContent) return children;

  const showSoon = (el: HTMLElement) => {
    anchorRef.current = el;
    window.clearTimeout(timerRef.current);
    timerRef.current = window.setTimeout(() => setOpen(true), 220);
  };
  const hideNow = () => {
    window.clearTimeout(timerRef.current);
    setOpen(false);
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

  return (
    <>
      {child}
      {open &&
        createPortal(
          <div
            ref={popRef}
            className="rich-tooltip-pop"
            role="tooltip"
            style={{ left: pos.left, top: pos.top }}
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
          document.body
        )}
    </>
  );
};
