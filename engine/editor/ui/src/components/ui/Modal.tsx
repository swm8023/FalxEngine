import React, { useEffect, useId, useRef } from "react";
import { createPortal } from "react-dom";
import { Icon, type IconName } from "@/components/Icon";
import { layerStack } from "@/core/layerStack";
import { Button } from "./Button";

const FOCUSABLE_SELECTOR = [
  "a[href]",
  "button:not([disabled])",
  "input:not([disabled]):not([type='hidden'])",
  "select:not([disabled])",
  "textarea:not([disabled])",
  "[tabindex]:not([tabindex='-1'])",
].join(",");

function getFocusableElements(container: HTMLElement): HTMLElement[] {
  return Array.from(container.querySelectorAll<HTMLElement>(FOCUSABLE_SELECTOR)).filter(
    (el) => el.offsetParent !== null || el.getClientRects().length > 0
  );
}

export interface ModalProps extends Omit<React.HTMLAttributes<HTMLDivElement>, "title"> {
  open: boolean;
  onClose: () => void;
  title?: React.ReactNode;
  icon?: IconName;
  wide?: boolean;
  dismissible?: boolean;
  showCloseButton?: boolean;
  footer?: React.ReactNode;
  cardClassName?: string;
  bodyClassName?: string;
  ownerDocument?: Document | null;
  initialFocusRef?: React.RefObject<HTMLElement | null>;
  children: React.ReactNode;
}

export const Modal: React.FC<ModalProps> = ({
  open,
  onClose,
  title,
  icon,
  wide = false,
  dismissible = true,
  showCloseButton = true,
  footer,
  className = "",
  cardClassName = "",
  bodyClassName = "",
  ownerDocument,
  initialFocusRef,
  children,
  "aria-label": ariaLabel,
  "aria-labelledby": ariaLabelledBy,
  ...rest
}) => {
  const modalId = useId();
  const titleId = `modal-title-${modalId}`;
  const cardRef = useRef<HTMLDivElement>(null);
  const onCloseRef = useRef(onClose);
  const dismissibleRef = useRef(dismissible);
  onCloseRef.current = onClose;
  dismissibleRef.current = dismissible;

  const doc = ownerDocument ?? (typeof document !== "undefined" ? document : null);
  const win = doc?.defaultView ?? (typeof window !== "undefined" ? window : null);

  // Register with centralized layerStack for strict Esc arbitration.
  useEffect(() => {
    if (!open || !doc || !win) return;
    const unregister = layerStack.push({
      id: `modal:${modalId}`,
      kind: "modal",
      ownerDocument: doc,
      onDismiss: () => {
        if (!dismissibleRef.current) return false;
        onCloseRef.current();
        return true;
      },
    });

    const isPopout = win !== window;
    const onPopoutEsc = (ev: KeyboardEvent) => {
      if (ev.key === "Escape") {
        if (layerStack.dismissTop(doc)) {
          ev.preventDefault();
          ev.stopPropagation();
        }
      }
    };
    if (isPopout) win.addEventListener("keydown", onPopoutEsc, true);

    return () => {
      unregister();
      if (isPopout) win.removeEventListener("keydown", onPopoutEsc, true);
    };
  }, [open, modalId, doc, win]);

  // Focus trap + restore focus when closed.
  useEffect(() => {
    if (!open || !doc || !win) return;
    const previouslyFocused = doc.activeElement as HTMLElement | null;

    const focusTimer = win.requestAnimationFrame(() => {
      const card = cardRef.current;
      if (!card) return;
      if (initialFocusRef?.current) {
        initialFocusRef.current.focus();
      } else {
        const focusables = getFocusableElements(card);
        (focusables[0] ?? card).focus();
      }
    });

    const onKeyDown = (ev: KeyboardEvent) => {
      if (ev.key !== "Tab") return;
      const card = cardRef.current;
      if (!card) return;
      const focusables = getFocusableElements(card);
      if (focusables.length === 0) {
        ev.preventDefault();
        card.focus();
        return;
      }
      const first = focusables[0];
      const last = focusables[focusables.length - 1];
      const active = doc.activeElement as HTMLElement | null;
      if (ev.shiftKey) {
        if (!active || active === first || !card.contains(active)) {
          ev.preventDefault();
          last.focus();
        }
      } else {
        if (!active || active === last || !card.contains(active)) {
          ev.preventDefault();
          first.focus();
        }
      }
    };

    doc.addEventListener("keydown", onKeyDown, true);
    return () => {
      win.cancelAnimationFrame(focusTimer);
      doc.removeEventListener("keydown", onKeyDown, true);
      if (previouslyFocused && previouslyFocused.isConnected) {
        try {
          previouslyFocused.focus({ preventScroll: true });
        } catch {}
      }
    };
  }, [open, doc, win, initialFocusRef]);

  if (!open || !doc?.body) return null;

  return createPortal(
    <div
      className={`modal-backdrop${className ? ` ${className}` : ""}`}
      role="dialog"
      aria-modal="true"
      aria-label={ariaLabel}
      aria-labelledby={ariaLabel ? ariaLabelledBy : title ? (ariaLabelledBy ?? titleId) : ariaLabelledBy}
      onMouseDown={(ev) => {
        if (ev.target === ev.currentTarget && dismissible) onClose();
      }}
      {...rest}
    >
      <div
        ref={cardRef}
        tabIndex={-1}
        className={`modal-card${wide ? " wide" : ""}${cardClassName ? ` ${cardClassName}` : ""}`}
      >
        {(title !== undefined || showCloseButton) && (
          <div className="modal-header">
            <h2 id={titleId} className="modal-title">
              {icon && <Icon name={icon} size="md" />}
              <span>{title}</span>
            </h2>
            {showCloseButton && (
              <Button
                variant="ghost"
                size="sm"
                iconOnly
                aria-label="关闭对话框"
                disabled={!dismissible}
                onClick={() => {
                  if (dismissible) onClose();
                }}
              >
                <Icon name="close" size="sm" />
              </Button>
            )}
          </div>
        )}
        <div className={`modal-body${bodyClassName ? ` ${bodyClassName}` : ""}`}>{children}</div>
        {footer !== undefined && <div className="modal-footer">{footer}</div>}
      </div>
    </div>,
    doc.body
  );
};
