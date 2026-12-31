import React from "react";
import { createPortal } from "react-dom";
import { Icon, type IconName } from "@/components/Icon";
import { useToastStore, type ToastLevel } from "@/core/toastStore";
import { Button } from "./Button";

const LEVEL_ICON: Record<ToastLevel, IconName> = {
  info: "info",
  ok: "check",
  warn: "warning",
  error: "warning",
};

export const ToastHost: React.FC = () => {
  const items = useToastStore((s) => s.items);
  const dismiss = useToastStore((s) => s.dismiss);
  const pause = useToastStore((s) => s.pause);
  const resume = useToastStore((s) => s.resume);

  if (items.length === 0 || typeof document === "undefined") return null;

  return createPortal(
    <div id="falx-toast-stack" className="toast-stack" aria-live="polite" aria-atomic="false">
      {items.map((item) => (
        <div
          key={item.id}
          className={`toast ${item.level}`}
          role={item.level === "error" || item.level === "warn" ? "alert" : "status"}
          onMouseEnter={() => pause(item.id)}
          onMouseLeave={() => resume(item.id)}
        >
          <span className="toast-icon" aria-hidden="true">
            <Icon name={LEVEL_ICON[item.level]} size="sm" />
          </span>
          <span className="toast-msg">{item.message}</span>
          {item.action && (
            <Button
              size="sm"
              variant="ghost"
              onClick={() => {
                item.action?.onClick();
                dismiss(item.id);
              }}
            >
              {item.action.label}
            </Button>
          )}
          <Button
            size="micro"
            variant="ghost"
            aria-label="关闭通知"
            onClick={() => dismiss(item.id)}
          >
            <Icon name="close" size="sm" />
          </Button>
        </div>
      ))}
    </div>,
    document.body
  );
};
