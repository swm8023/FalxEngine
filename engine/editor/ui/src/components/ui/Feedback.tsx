import React from "react";
import { Icon, type IconName } from "@/components/Icon";

export type FeedbackTone = "default" | "accent" | "ok" | "warn" | "danger" | "info";

export interface BadgeProps extends React.HTMLAttributes<HTMLSpanElement> {
  tone?: FeedbackTone;
}

export const Badge: React.FC<BadgeProps> = ({ tone = "default", className = "", ...rest }) => {
  const cls = ["fx-badge", tone !== "default" ? tone : "", className].filter(Boolean).join(" ");
  return <span className={cls} {...rest} />;
};

export interface PillProps extends React.HTMLAttributes<HTMLSpanElement> {
  tone?: FeedbackTone;
  dot?: boolean;
}

export const Pill: React.FC<PillProps> = ({
  tone = "default",
  dot = false,
  className = "",
  children,
  ...rest
}) => {
  const cls = ["fx-pill", tone !== "default" ? tone : "", className].filter(Boolean).join(" ");
  return (
    <span className={cls} {...rest}>
      {dot && <span className="fx-pill-dot" aria-hidden="true" />}
      {children}
    </span>
  );
};

export interface ChipProps extends React.ButtonHTMLAttributes<HTMLButtonElement> {
  active?: boolean;
  count?: number;
}

export const Chip = React.forwardRef<HTMLButtonElement, ChipProps>(
  ({ active = false, count, type = "button", className = "", children, ...rest }, ref) => {
    const cls = ["chip", active ? "active" : "", className].filter(Boolean).join(" ");
    return (
      <button ref={ref} type={type} className={cls} aria-pressed={active} {...rest}>
        {children}
        {count !== undefined && <span className="chip-count">{count}</span>}
      </button>
    );
  }
);
Chip.displayName = "Chip";

export type BannerTone = "info" | "ok" | "warn" | "error";

export interface BannerProps extends React.HTMLAttributes<HTMLDivElement> {
  tone?: BannerTone;
  icon?: IconName;
  actions?: React.ReactNode;
}

const DEFAULT_BANNER_ICON: Record<BannerTone, IconName> = {
  info: "info",
  ok: "check",
  warn: "warning",
  error: "warning",
};

export const Banner: React.FC<BannerProps> = ({
  tone = "info",
  icon,
  actions,
  className = "",
  role,
  children,
  ...rest
}) => {
  const cls = ["fx-banner", tone, className].filter(Boolean).join(" ");
  const resolvedRole = role ?? (tone === "error" || tone === "warn" ? "alert" : "status");
  return (
    <div className={cls} role={resolvedRole} {...rest}>
      <Icon name={icon ?? DEFAULT_BANNER_ICON[tone]} size="sm" />
      <div className="fx-banner-body">{children}</div>
      {actions && <div className="fx-banner-actions">{actions}</div>}
    </div>
  );
};

export interface EmptyStateProps extends Omit<React.HTMLAttributes<HTMLDivElement>, "title"> {
  icon?: IconName;
  title?: React.ReactNode;
  description?: React.ReactNode;
  action?: React.ReactNode;
}

export const EmptyState: React.FC<EmptyStateProps> = ({
  icon,
  title,
  description,
  action,
  className = "",
  children,
  ...rest
}) => {
  return (
    <div className={`empty-state${className ? ` ${className}` : ""}`} {...rest}>
      {icon && <Icon name={icon} size="xl" />}
      {title && <strong>{title}</strong>}
      {description && <span>{description}</span>}
      {children}
      {action}
    </div>
  );
};

export interface LoadingStateProps extends React.HTMLAttributes<HTMLDivElement> {
  label?: React.ReactNode;
  description?: React.ReactNode;
}

export const LoadingState: React.FC<LoadingStateProps> = ({
  label = "正在加载…",
  description,
  className = "",
  children,
  ...rest
}) => {
  return (
    <div className={`loading-state${className ? ` ${className}` : ""}`} role="status" {...rest}>
      <span className="fx-spinner" aria-hidden="true" />
      {label && <strong>{label}</strong>}
      {description && <span>{description}</span>}
      {children}
    </div>
  );
};
