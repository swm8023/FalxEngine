import React, { useEffect, useRef, useState } from "react";
import { Icon, type IconName } from "@/components/Icon";

const COLLAPSE_STORAGE_PREFIX = "falx.inspector.collapse:";

function readPersistedCollapse(key: string | undefined, fallback: boolean): boolean {
  if (!key || typeof window === "undefined") return fallback;
  try {
    const raw = window.localStorage.getItem(COLLAPSE_STORAGE_PREFIX + key);
    if (raw === "1") return true;
    if (raw === "0") return false;
  } catch {
    // ignore storage access errors
  }
  return fallback;
}

function writePersistedCollapse(key: string | undefined, collapsed: boolean): void {
  if (!key || typeof window === "undefined") return;
  try {
    window.localStorage.setItem(COLLAPSE_STORAGE_PREFIX + key, collapsed ? "1" : "0");
  } catch {
    // ignore storage quota errors
  }
}

export interface ComponentCardProps {
  title: string;
  /** Optional secondary subtitle (auto-hidden when inspector width <= 340px per §3.4). */
  subtitle?: string;
  icon?: IconName;
  accentColor?: string;
  badge?: string;
  description?: string;
  showDescription?: boolean;
  defaultCollapsed?: boolean;
  forceExpanded?: boolean;
  /** Expand once whenever this flag transitions from false -> true, without locking manual collapse. */
  expandWhen?: boolean;
  /** Persistence key in localStorage; defaults to dataComponentKey when provided. */
  persistKey?: string;
  headerPrefix?: React.ReactNode;
  headerActions?: React.ReactNode;
  dataComponentKey?: string;
  children: React.ReactNode;
}

export const ComponentCard: React.FC<ComponentCardProps> = ({
  title,
  subtitle,
  icon = "cube",
  accentColor = "var(--accent-hover)",
  badge,
  description,
  showDescription = false,
  defaultCollapsed = false,
  forceExpanded = false,
  expandWhen,
  persistKey,
  headerPrefix,
  headerActions,
  dataComponentKey,
  children,
}) => {
  const storageKey = persistKey ?? dataComponentKey;
  const [collapsed, setCollapsed] = useState(() =>
    readPersistedCollapse(storageKey, defaultCollapsed)
  );
  const prevExpandWhen = useRef(Boolean(expandWhen));
  useEffect(() => {
    const next = Boolean(expandWhen);
    if (next && !prevExpandWhen.current) {
      setCollapsed(false);
      writePersistedCollapse(storageKey, false);
    }
    prevExpandWhen.current = next;
  }, [expandWhen, storageKey]);
  const isCollapsed = forceExpanded ? false : collapsed;

  const toggle = () => {
    setCollapsed((prev) => {
      const next = !prev;
      writePersistedCollapse(storageKey, next);
      return next;
    });
  };

  return (
    <section
      className={`comp-card${isCollapsed ? " collapsed" : ""}`}
      data-component-key={dataComponentKey}
    >
      <div className="comp-card-head" onClick={toggle} title={description || title}>
        <span className="comp-card-caret">
          <Icon name={isCollapsed ? "chevronRight" : "chevronDown"} size="sm" />
        </span>
        {headerPrefix && (
          <span
            onClick={(e) => e.stopPropagation()}
            style={{ display: "inline-flex", alignItems: "center" }}
          >
            {headerPrefix}
          </span>
        )}
        <span className="comp-card-icon" style={{ color: accentColor }}>
          <Icon name={icon} size="sm" />
        </span>
        <span className="comp-card-title">{title}</span>
        {subtitle && <span className="comp-card-sub">{subtitle}</span>}
        {badge && <span className="comp-card-badge">{badge}</span>}
        <span className="comp-card-spacer" />
        {headerActions && (
          <div className="comp-card-actions" onClick={(e) => e.stopPropagation()}>
            {headerActions}
          </div>
        )}
      </div>
      {!isCollapsed && (
        <div className="comp-card-body">
          {showDescription && description && <div className="comp-card-desc">{description}</div>}
          {children}
        </div>
      )}
    </section>
  );
};
