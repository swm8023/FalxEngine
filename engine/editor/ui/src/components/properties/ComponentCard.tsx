import React, { useState } from "react";
import { Icon, type IconName } from "@/components/Icon";

export interface ComponentCardProps {
  title: string;
  icon?: IconName;
  accentColor?: string;
  badge?: string;
  description?: string;
  showDescription?: boolean;
  defaultCollapsed?: boolean;
  forceExpanded?: boolean;
  headerPrefix?: React.ReactNode;
  headerActions?: React.ReactNode;
  dataComponentKey?: string;
  children: React.ReactNode;
}

export const ComponentCard: React.FC<ComponentCardProps> = ({
  title,
  icon = "cube",
  accentColor = "var(--accent-hover)",
  badge,
  description,
  showDescription = false,
  defaultCollapsed = false,
  forceExpanded = false,
  headerPrefix,
  headerActions,
  dataComponentKey,
  children,
}) => {
  const [collapsed, setCollapsed] = useState(defaultCollapsed);
  const isCollapsed = forceExpanded ? false : collapsed;

  return (
    <section
      className={`comp-card${isCollapsed ? " collapsed" : ""}`}
      data-component-key={dataComponentKey}
    >
      <div
        className="comp-card-head"
        onClick={() => setCollapsed((v) => !v)}
        title={description || title}
      >
        <span className="comp-card-caret">
          <Icon name={isCollapsed ? "chevronRight" : "chevronDown"} size="sm" />
        </span>
        {headerPrefix && (
          <span onClick={(e) => e.stopPropagation()} style={{ display: "inline-flex", alignItems: "center" }}>
            {headerPrefix}
          </span>
        )}
        <span className="comp-card-icon" style={{ color: accentColor }}>
          <Icon name={icon} size="sm" />
        </span>
        <span className="comp-card-title">{title}</span>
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
