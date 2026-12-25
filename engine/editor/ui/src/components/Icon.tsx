import React from "react";

export type IconName =
  | "brand"
  | "chevronDown"
  | "chevronRight"
  | "chevronLeft"
  | "chevronUp"
  | "save"
  | "undo"
  | "redo"
  | "focus"
  | "hierarchy"
  | "globe"
  | "layout"
  | "sliders"
  | "activity"
  | "folder"
  | "terminal"
  | "search"
  | "plus"
  | "grid"
  | "list"
  | "upload"
  | "eye"
  | "eyeOff"
  | "cube"
  | "light"
  | "camera"
  | "trash"
  | "circle"
  | "chart"
  | "gauge"
  | "resetCam"
  | "code"
  | "info"
  | "locate"
  | "externalLink"
  | "close"
  | "lock"
  | "unlock"
  | "move"
  | "film"
  | "sparkles"
  | "layers"
  | "more"
  | "link"
  | "check"
  | "minus"
  | "warning";

interface IconProps {
  name: IconName;
  size?: "sm" | "md" | "lg";
  style?: React.CSSProperties;
  className?: string;
}

export const Icon: React.FC<IconProps> = ({ name, size = "md", style, className = "" }) => {
  const cls = `svg-icon ${size === "sm" ? "sm" : size === "lg" ? "lg" : ""} ${className}`.trim();
  const body = (() => {
    switch (name) {
      case "brand":
        return (
          <>
            <polygon points="12 2 22 8.5 12 15 2 8.5 12 2" />
            <polyline points="2 15.5 12 22 22 15.5" />
          </>
        );
      case "chevronDown":
        return <polyline points="6 9 12 15 18 9" />;
      case "chevronRight":
        return <polyline points="9 18 15 12 9 6" />;
      case "chevronLeft":
        return <polyline points="15 18 9 12 15 6" />;
      case "chevronUp":
        return <polyline points="18 15 12 9 6 15" />;
      case "save":
        return (
          <>
            <path d="M19 21H5a2 2 0 0 1-2-2V5a2 2 0 0 1 2-2h11l5 5v11a2 2 0 0 1-2 2z" />
            <polyline points="17 21 17 13 7 13 7 21" />
            <polyline points="7 3 7 8 15 8" />
          </>
        );
      case "undo":
        return (
          <>
            <polyline points="9 14 4 9 9 4" />
            <path d="M20 20v-7a4 4 0 0 0-4-4H4" />
          </>
        );
      case "redo":
        return (
          <>
            <polyline points="15 14 20 9 15 4" />
            <path d="M4 20v-7a4 4 0 0 1 4-4h12" />
          </>
        );
      case "focus":
        return (
          <>
            <polyline points="15 3 21 3 21 9" />
            <polyline points="9 21 3 21 3 15" />
            <line x1="21" y1="3" x2="14" y2="10" />
            <line x1="3" y1="21" x2="10" y2="14" />
          </>
        );
      case "hierarchy":
        return (
          <>
            <path d="M12 7v4" />
            <path d="M6 15v-2a2 2 0 0 1 2-2h8a2 2 0 0 1 2 2v2" />
            <rect x="9" y="3" width="6" height="4" rx="1" />
            <rect x="3" y="15" width="6" height="5" rx="1" />
            <rect x="15" y="15" width="6" height="5" rx="1" />
          </>
        );
      case "globe":
        return (
          <>
            <circle cx="12" cy="12" r="9" />
            <path d="M2 12h20" />
            <path d="M12 2a15.3 15.3 0 0 1 4 10 15.3 15.3 0 0 1-4 10 15.3 15.3 0 0 1-4-10 15.3 15.3 0 0 1 4-10z" />
          </>
        );
      case "layout":
        return (
          <>
            <rect x="3" y="3" width="18" height="18" rx="2" />
            <line x1="9" y1="3" x2="9" y2="21" />
            <line x1="9" y1="15" x2="21" y2="15" />
          </>
        );
      case "sliders":
        return (
          <>
            <line x1="4" y1="21" x2="4" y2="14" />
            <line x1="4" y1="10" x2="4" y2="3" />
            <line x1="12" y1="21" x2="12" y2="12" />
            <line x1="12" y1="8" x2="12" y2="3" />
            <line x1="20" y1="21" x2="20" y2="16" />
            <line x1="20" y1="12" x2="20" y2="3" />
            <line x1="1" y1="14" x2="7" y2="14" />
            <line x1="9" y1="8" x2="15" y2="8" />
            <line x1="17" y1="16" x2="23" y2="16" />
          </>
        );
      case "activity":
        return <polyline points="22 12 18 12 15 21 9 3 6 12 2 12" />;
      case "folder":
        return <path d="M22 19a2 2 0 0 1-2 2H4a2 2 0 0 1-2-2V5a2 2 0 0 1 2-2h5l2 3h9a2 2 0 0 1 2 2z" />;
      case "terminal":
        return (
          <>
            <polyline points="4 17 10 11 4 5" />
            <line x1="12" y1="19" x2="20" y2="19" />
          </>
        );
      case "search":
        return (
          <>
            <circle cx="11" cy="11" r="7" />
            <line x1="21" y1="21" x2="16.65" y2="16.65" />
          </>
        );
      case "plus":
        return (
          <>
            <line x1="12" y1="5" x2="12" y2="19" />
            <line x1="5" y1="12" x2="19" y2="12" />
          </>
        );
      case "grid":
        return (
          <>
            <rect x="3" y="3" width="7" height="7" />
            <rect x="14" y="3" width="7" height="7" />
            <rect x="3" y="14" width="7" height="7" />
            <rect x="14" y="14" width="7" height="7" />
          </>
        );
      case "list":
        return (
          <>
            <line x1="8" y1="6" x2="21" y2="6" />
            <line x1="8" y1="12" x2="21" y2="12" />
            <line x1="8" y1="18" x2="21" y2="18" />
            <line x1="3" y1="6" x2="3.01" y2="6" />
            <line x1="3" y1="12" x2="3.01" y2="12" />
            <line x1="3" y1="18" x2="3.01" y2="18" />
          </>
        );
      case "upload":
        return (
          <>
            <path d="M21 15v4a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2v-4" />
            <polyline points="7 10 12 15 17 10" />
            <line x1="12" y1="15" x2="12" y2="3" />
          </>
        );
      case "eye":
        return (
          <>
            <path d="M1 12s4-8 11-8 11 8 11 8-4 8-11 8-11-8-11-8z" />
            <circle cx="12" cy="12" r="3" />
          </>
        );
      case "eyeOff":
        return (
          <>
            <path d="M17.94 17.94A10.07 10.07 0 0 1 12 20c-7 0-11-8-11-8a18.45 18.45 0 0 1 5.06-5.94" />
            <line x1="1" y1="1" x2="23" y2="23" />
          </>
        );
      case "cube":
        return <path d="M21 16V8a2 2 0 0 0-1-1.73l-7-4a2 2 0 0 0-2 0l-7 4A2 2 0 0 0 3 8v8a2 2 0 0 0 1 1.73l7 4a2 2 0 0 0 2 0l7-4A2 2 0 0 0 21 16z" />;
      case "light":
        return (
          <>
            <circle cx="12" cy="12" r="4" />
            <line x1="12" y1="2" x2="12" y2="5" />
            <line x1="12" y1="19" x2="12" y2="22" />
            <line x1="4.93" y1="4.93" x2="7.05" y2="7.05" />
            <line x1="16.95" y1="16.95" x2="19.07" y2="19.07" />
            <line x1="2" y1="12" x2="5" y2="12" />
            <line x1="19" y1="12" x2="22" y2="12" />
          </>
        );
      case "camera":
        return (
          <>
            <path d="M23 7l-7 5 7 5V7z" />
            <rect x="1" y="5" width="15" height="14" rx="2" />
          </>
        );
      case "trash":
        return (
          <>
            <polyline points="3 6 5 6 21 6" />
            <path d="M19 6l-1 14H6L5 6" />
          </>
        );
      case "circle":
        return <circle cx="12" cy="12" r="9" />;
      case "chart":
        return (
          <>
            <rect x="3" y="3" width="18" height="18" rx="2" />
            <path d="M7 15l3-3 3 2 4-5" />
          </>
        );
      case "gauge":
        return (
          <>
            <path d="M12 14l4-4" />
            <path d="M3.34 19a10 10 0 1 1 17.32 0" />
            <circle cx="12" cy="14" r="1.5" />
          </>
        );
      case "resetCam":
        return (
          <>
            <path d="M23 19a2 2 0 0 1-2 2H3a2 2 0 0 1-2-2V8a2 2 0 0 1 2-2h4l2-3h6l2 3h4a2 2 0 0 1 2 2z" />
            <circle cx="12" cy="13" r="4" />
          </>
        );
      case "code":
        return (
          <>
            <polyline points="16 18 22 12 16 6" />
            <polyline points="8 6 2 12 8 18" />
          </>
        );
      case "info":
        return (
          <>
            <circle cx="12" cy="12" r="9" />
            <line x1="12" y1="16" x2="12" y2="12" />
            <line x1="12" y1="8" x2="12.01" y2="8" />
          </>
        );
      case "locate":
        return (
          <>
            <circle cx="12" cy="12" r="6" />
            <line x1="12" y1="2" x2="12" y2="6" />
            <line x1="12" y1="18" x2="12" y2="22" />
            <line x1="2" y1="12" x2="6" y2="12" />
            <line x1="18" y1="12" x2="22" y2="12" />
          </>
        );
      case "externalLink":
        return (
          <>
            <path d="M18 13v6a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2V8a2 2 0 0 1 2-2h6" />
            <polyline points="15 3 21 3 21 9" />
            <line x1="10" y1="14" x2="21" y2="3" />
          </>
        );
      case "close":
        return (
          <>
            <line x1="18" y1="6" x2="6" y2="18" />
            <line x1="6" y1="6" x2="18" y2="18" />
          </>
        );
      case "lock":
        return (
          <>
            <rect x="4" y="11" width="16" height="10" rx="2" />
            <path d="M8 11V7a4 4 0 0 1 8 0v4" />
          </>
        );
      case "unlock":
        return (
          <>
            <rect x="4" y="11" width="16" height="10" rx="2" />
            <path d="M8 11V7a4 4 0 0 1 7.4-2" />
          </>
        );
      case "move":
        return (
          <>
            <polyline points="5 9 2 12 5 15" />
            <polyline points="9 5 12 2 15 5" />
            <polyline points="15 19 12 22 9 19" />
            <polyline points="19 9 22 12 19 15" />
            <line x1="2" y1="12" x2="22" y2="12" />
            <line x1="12" y1="2" x2="12" y2="22" />
          </>
        );
      case "film":
        return (
          <>
            <rect x="2" y="4" width="20" height="16" rx="2" />
            <line x1="7" y1="4" x2="7" y2="20" />
            <line x1="17" y1="4" x2="17" y2="20" />
            <line x1="2" y1="9" x2="7" y2="9" />
            <line x1="2" y1="15" x2="7" y2="15" />
            <line x1="17" y1="9" x2="22" y2="9" />
            <line x1="17" y1="15" x2="22" y2="15" />
          </>
        );
      case "sparkles":
        return (
          <>
            <path d="M12 3l1.8 5.2L19 10l-5.2 1.8L12 17l-1.8-5.2L5 10l5.2-1.8L12 3z" />
            <path d="M19 16l.8 2.2L22 19l-2.2.8L19 22l-.8-2.2L16 19l2.2-.8L19 16z" />
          </>
        );
      case "layers":
        return (
          <>
            <polygon points="12 2 2 7 12 12 22 7 12 2" />
            <polyline points="2 12 12 17 22 12" />
            <polyline points="2 17 12 22 22 17" />
          </>
        );
      case "more":
        return (
          <>
            <circle cx="12" cy="5" r="1.3" />
            <circle cx="12" cy="12" r="1.3" />
            <circle cx="12" cy="19" r="1.3" />
          </>
        );
      case "link":
        return (
          <>
            <path d="M10 13a5 5 0 0 0 7.54.54l3-3a5 5 0 0 0-7.07-7.07l-1.72 1.71" />
            <path d="M14 11a5 5 0 0 0-7.54-.54l-3 3a5 5 0 0 0 7.07 7.07l1.71-1.71" />
          </>
        );
      case "check":
        return <polyline points="20 6 9 17 4 12" />;
      case "minus":
        return <line x1="5" y1="12" x2="19" y2="12" />;
      case "warning":
        return (
          <>
            <path d="M10.29 3.86L1.82 18a2 2 0 0 0 1.71 3h16.94a2 2 0 0 0 1.71-3L13.71 3.86a2 2 0 0 0-3.42 0z" />
            <line x1="12" y1="9" x2="12" y2="13" />
            <line x1="12" y1="17" x2="12.01" y2="17" />
          </>
        );
    }
  })();

  return (
    <svg className={cls} viewBox="0 0 24 24" style={style} aria-hidden="true">
      {body}
    </svg>
  );
};
