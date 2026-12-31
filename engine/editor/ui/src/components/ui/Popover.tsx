import React, { useEffect, useId, useLayoutEffect, useRef, useState } from "react";
import { createPortal } from "react-dom";
import { layerStack, type LayerKind } from "@/core/layerStack";
import {
  computePopoverPosition,
  type PopoverPlacement,
  type PopoverPosition,
} from "@/core/popoverPosition";

export { computePopoverPosition, type PopoverPlacement, type PopoverPosition };

export type PopoverCloseReason = "escape" | "outside" | "scroll" | "detached";

export interface PopoverProps extends React.HTMLAttributes<HTMLDivElement> {
  open: boolean;
  onClose: (reason?: PopoverCloseReason) => void;
  /** Anchor element whose ownerDocument / defaultView hosts the Portal and bounds. */
  anchorEl?: HTMLElement | null;
  /** Virtual point anchor (e.g. context menu cursor coordinates). */
  anchorPoint?: { x: number; y: number } | null;
  /** Explicit ownerDocument override for virtual anchors inside popout tool windows. */
  ownerDocument?: Document | null;
  placement?: PopoverPlacement;
  offset?: number;
  margin?: number;
  matchAnchorWidth?: boolean;
  /** What to do when an ancestor container scrolls: reposition (default) or close. */
  scrollBehavior?: "reposition" | "close";
  layerKind?: Exclude<LayerKind, "focus-mode">;
  closeOnOutsideClick?: boolean;
  children: React.ReactNode;
}

export const Popover = React.forwardRef<HTMLDivElement, PopoverProps>(
  (
    {
      open,
      onClose,
      anchorEl = null,
      anchorPoint = null,
      ownerDocument,
      placement = "bottom-start",
      offset = 4,
      margin = 6,
      matchAnchorWidth = false,
      scrollBehavior = "reposition",
      layerKind = "popover",
      closeOnOutsideClick = true,
      className = "",
      style,
      children,
      ...rest
    },
    forwardedRef
  ) => {
    const layerId = useId();
    const internalRef = useRef<HTMLDivElement | null>(null);
    const onCloseRef = useRef(onClose);
    onCloseRef.current = onClose;

    const [pos, setPos] = useState<PopoverPosition>({ left: -9999, top: -9999 });
    const [measured, setMeasured] = useState(false);

    const doc = ownerDocument ?? anchorEl?.ownerDocument ?? (typeof document !== "undefined" ? document : null);
    const win = doc?.defaultView ?? (typeof window !== "undefined" ? window : null);

    const setRefs = (node: HTMLDivElement | null) => {
      internalRef.current = node;
      if (typeof forwardedRef === "function") forwardedRef(node);
      else if (forwardedRef) forwardedRef.current = node;
    };

    // Register with centralized layerStack for Esc arbitration (and popout window Esc handling).
    useEffect(() => {
      if (!open || !doc || !win) return;
      const unregister = layerStack.push({
        id: `popover:${layerId}`,
        kind: layerKind,
        ownerDocument: doc,
        onDismiss: () => onCloseRef.current("escape"),
      });

      // Popout tool windows have their own Window not covered by main App's window listener.
      const onPopoutKeyDown = (ev: KeyboardEvent) => {
        if (ev.key === "Escape") {
          if (layerStack.dismissTop(doc)) {
            ev.preventDefault();
            ev.stopPropagation();
          }
        }
      };
      const isPopout = win !== window;
      if (isPopout) win.addEventListener("keydown", onPopoutKeyDown, true);

      return () => {
        unregister();
        if (isPopout) win.removeEventListener("keydown", onPopoutKeyDown, true);
      };
    }, [open, layerId, layerKind, doc, win]);

    // Close on outside click inside the active document.
    useEffect(() => {
      if (!open || !closeOnOutsideClick || !doc) return;
      const onPointerDown = (ev: MouseEvent) => {
        const target = ev.target as Node | null;
        if (!target) return;
        if (internalRef.current?.contains(target)) return;
        if (anchorEl?.contains(target)) return;
        onCloseRef.current("outside");
      };
      doc.addEventListener("mousedown", onPointerDown, true);
      return () => {
        doc.removeEventListener("mousedown", onPointerDown, true);
      };
    }, [open, closeOnOutsideClick, doc, anchorEl]);

    // Real DOM measurement, boundary flipping/clamping, resize & scroll following.
    useLayoutEffect(() => {
      if (!open || !doc || !win) {
        setMeasured(false);
        return;
      }
      const pop = internalRef.current;
      if (!pop) return;

      const place = () => {
        const el = internalRef.current;
        if (!el) return;
        let anchorRect: {
          left: number;
          top: number;
          right: number;
          bottom: number;
          width: number;
          height: number;
        };
        if (anchorEl) {
          if (!anchorEl.isConnected) {
            onCloseRef.current("detached");
            return;
          }
          const r = anchorEl.getBoundingClientRect();
          anchorRect = {
            left: r.left,
            top: r.top,
            right: r.right,
            bottom: r.bottom,
            width: r.width,
            height: r.height,
          };
        } else if (anchorPoint) {
          anchorRect = {
            left: anchorPoint.x,
            top: anchorPoint.y,
            right: anchorPoint.x,
            bottom: anchorPoint.y,
            width: 0,
            height: 0,
          };
        } else {
          return;
        }

        const next = computePopoverPosition({
          anchorRect,
          popWidth: el.offsetWidth,
          popHeight: el.offsetHeight,
          viewportWidth: win.innerWidth,
          viewportHeight: win.innerHeight,
          placement,
          offset,
          margin,
          matchAnchorWidth,
        });
        setPos((prev) =>
          prev.left === next.left && prev.top === next.top && prev.minWidth === next.minWidth
            ? prev
            : next
        );
        setMeasured(true);
      };

      place();

      const observer = typeof ResizeObserver !== "undefined" ? new ResizeObserver(place) : null;
      observer?.observe(pop);
      if (anchorEl) observer?.observe(anchorEl);

      const onScroll = (ev: Event) => {
        const target = ev.target as Node | null;
        if (target && internalRef.current?.contains(target)) return;
        if (scrollBehavior === "close") {
          onCloseRef.current("scroll");
        } else {
          place();
        }
      };

      win.addEventListener("resize", place);
      doc.addEventListener("scroll", onScroll, true);
      return () => {
        observer?.disconnect();
        win.removeEventListener("resize", place);
        doc.removeEventListener("scroll", onScroll, true);
      };
    }, [open, doc, win, anchorEl, anchorPoint?.x, anchorPoint?.y, placement, offset, margin, matchAnchorWidth, scrollBehavior]);

    if (!open || !doc?.body) return null;

    const mergedStyle: React.CSSProperties = {
      ...style,
      left: pos.left,
      top: pos.top,
      ...(pos.minWidth !== undefined ? { minWidth: pos.minWidth } : {}),
      visibility: measured ? undefined : "hidden",
    };

    return createPortal(
      <div
        ref={setRefs}
        className={className || "fx-popover"}
        style={mergedStyle}
        {...rest}
      >
        {children}
      </div>,
      doc.body
    );
  }
);

Popover.displayName = "Popover";
