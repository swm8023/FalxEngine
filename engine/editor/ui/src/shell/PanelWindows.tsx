import React, { useLayoutEffect, useRef, useState } from "react";
import { createPortal } from "react-dom";
import { Icon, type IconName } from "@/components/Icon";
import { WindowControls } from "./WindowControls";
import { useWorkbenchStore } from "@/core/workbenchStore";
import { useConsoleStore } from "@/core/consoleStore";
import { ProfilerPanel } from "@/panels/profiler/ProfilerPanel";
import { ProfilerSidebarPanel } from "@/panels/profiler/ProfilerSidebarPanel";
import { RenderGraphPanel } from "@/panels/renderGraph/RenderGraphPanel";
import { EcsMonitorPanel } from "@/panels/EcsMonitorPanel";

type Tool = "profiler" | "render-graph" | "ecs-monitor";
export function isTool(id?: string): id is Tool {
  return id === "profiler" || id === "render-graph" || id === "ecs-monitor";
}

const TOOL_ICONS: Record<Tool, IconName> = {
  profiler: "gauge",
  "render-graph": "activity",
  "ecs-monitor": "cube",
};

function windowFeatures(key: string) {
  let saved: number[] = [];
  try {
    const value = JSON.parse(localStorage.getItem(key) || "[]");
    if (Array.isArray(value) && value.every(Number.isFinite)) saved = value;
  } catch {}
  const [x, y, w = 1260, h = 780] = saved;
  const width = Math.min(screen.availWidth, Math.max(640, w));
  const height = Math.min(screen.availHeight, Math.max(360, h));
  const left = (screen as Screen & { availLeft?: number }).availLeft ?? 0;
  const top = (screen as Screen & { availTop?: number }).availTop ?? 0;
  const visible =
    x >= left &&
    y >= top &&
    x + 120 <= left + screen.availWidth &&
    y + 80 <= top + screen.availHeight;
  return (
    "popup=yes,resizable=yes,width=" +
    width +
    ",height=" +
    height +
    (visible || ((screen as Screen & { isExtended?: boolean }).isExtended && saved.length === 4)
      ? ",left=" + x + ",top=" + y
      : "")
  );
}

/**
 * Incrementally mirrors opener stylesheets & inline <style> tags into a detached tool window
 * without wiping existing <link>/<style> elements, eliminating popout white flashes on head mutations.
 */
function createStyleMirror(targetDoc: Document) {
  const mirrored = new Map<Element, Element>();
  let scheduled = false;

  const applySync = () => {
    scheduled = false;
    try {
      const nextHtmlClass = document.documentElement.className;
      if (targetDoc.documentElement.className !== nextHtmlClass) {
        targetDoc.documentElement.className = nextHtmlClass;
      }
      const nextHtmlCss = document.documentElement.style.cssText;
      if (targetDoc.documentElement.style.cssText !== nextHtmlCss) {
        targetDoc.documentElement.style.cssText = nextHtmlCss;
      }
      const nextBodyClass = (document.body.className + " tool-window").trim();
      if (targetDoc.body.className !== nextBodyClass) {
        targetDoc.body.className = nextBodyClass;
      }

      const sourceNodes = Array.from(
        document.head.querySelectorAll('link[rel="stylesheet"], style')
      );
      const liveSet = new Set<Element>(sourceNodes);

      // Remove detached source stylesheets
      for (const [src, clone] of mirrored.entries()) {
        if (!liveSet.has(src)) {
          clone.remove();
          mirrored.delete(src);
        }
      }

      // Incrementally insert or update only changed stylesheets/styles
      for (const src of sourceNodes) {
        const existing = mirrored.get(src);
        if (!existing) {
          const clone = targetDoc.importNode(src, true);
          targetDoc.head.append(clone);
          mirrored.set(src, clone);
        } else if (src.tagName === "STYLE") {
          const txt = src.textContent ?? "";
          if (existing.textContent !== txt) {
            existing.textContent = txt;
          }
        } else if (src.tagName === "LINK") {
          const href = src.getAttribute("href") ?? "";
          if (existing.getAttribute("href") !== href) {
            existing.setAttribute("href", href);
          }
        }
      }
    } catch {
      // ignore if window was closed concurrently
    }
  };

  return {
    syncNow: applySync,
    schedule: () => {
      if (scheduled) return;
      scheduled = true;
      queueMicrotask(applySync);
    },
  };
}

function openTool(id: Tool, title: string, lost: () => void) {
  const key = "falx.window." + id;
  const child = window.open("", "_blank", windowFeatures(key));
  if (!child) throw new Error("blocked");
  const cleanup: (() => void)[] = [];
  const dispose = () => {
    cleanup.splice(0).forEach((fn) => fn());
    child.close();
  };
  try {
    const doc = child.document;
    doc.title = title + " · FalxEngine";
    const base = doc.createElement("base");
    base.href = document.baseURI;
    doc.head.append(base);

    const mirror = createStyleMirror(doc);
    mirror.syncNow();

    const observer = new MutationObserver(() => mirror.schedule());
    observer.observe(document.head, {
      childList: true,
      subtree: true,
      characterData: true,
      attributes: true,
      attributeFilter: ["href", "media", "disabled"],
    });
    observer.observe(document.documentElement, {
      attributes: true,
      attributeFilter: ["class", "style"],
    });
    observer.observe(document.body, {
      attributes: true,
      attributeFilter: ["class"],
    });
    cleanup.push(() => observer.disconnect());

    doc.body.classList.add("tool-window");
    const header = doc.createElement("header");
    header.className = "panel-header tool-window-header";
    const body = doc.createElement("div");
    body.className = "tool-content";
    const main = doc.createElement("div");
    main.className = "dock-body";
    const sidebar = doc.createElement("aside");
    sidebar.className = "dock-panel";
    body.append(main);
    if (id === "profiler") body.append(sidebar);
    doc.body.append(header, body);

    let last = "";
    const check = () => {
      try {
        if (child.closed || child.document !== doc) return lost();
        if (child.outerWidth < 320 || child.outerHeight < 180 || child.screenX <= -30000) return;
        const bounds = JSON.stringify([child.screenX, child.screenY, child.innerWidth, child.innerHeight]);
        if (bounds !== last) {
          last = bounds;
          try {
            localStorage.setItem(key, bounds);
          } catch {}
        }
      } catch {
        lost();
      }
    };
    const timer = window.setInterval(check, 450);
    child.addEventListener("pagehide", lost);
    child.addEventListener("resize", check);
    cleanup.push(() => {
      window.clearInterval(timer);
      try {
        child.removeEventListener("pagehide", lost);
        child.removeEventListener("resize", check);
      } catch {}
    });
    return { child, title, header, main, sidebar, dispose };
  } catch (e) {
    dispose();
    throw e;
  }
}
type ToolWindow = ReturnType<typeof openTool>;

// Each session gets one stable React portal. Moving the host element, including its
// event delegation root, preserves component state, workers and in-flight recordings.
function Session({
  target,
  children,
  retain = false,
}: {
  target: HTMLElement | null;
  children: React.ReactNode;
  retain?: boolean;
}) {
  const [host] = useState(() => document.createElement("div"));
  const [started, setStarted] = useState(false);
  useLayoutEffect(() => {
    if (!target) return;
    host.className = "dock-body";
    target.append(host);
    if (retain) setStarted(true);
    return () => {
      host.remove();
      if (host.ownerDocument !== document) document.adoptNode(host);
    };
  }, [target, host, retain]);
  return target || started ? createPortal(children, host) : null;
}

export function usePanelWindows() {
  const windows = useRef(new Map<Tool, ToolWindow>()).current;
  const [, refresh] = React.useReducer((n) => n + 1, 0);
  const history = useRef<string[]>([]);
  const [bottom, bottomRef] = useState<HTMLDivElement | null>(null);
  const [right, rightRef] = useState<HTMLDivElement | null>(null);
  const active = useWorkbenchStore((s) => s.bottomPanel);
  const dockVisible = useWorkbenchStore((s) => s.bottomOpen && !s.focusMode);
  useLayoutEffect(() => {
    history.current = [active, ...history.current.filter((p) => p !== active)];
  }, [active]);
  const get = (id: string) => (isTool(id) ? windows.get(id) : undefined);
  const focus = (id: string) => {
    const entry = get(id);
    if (!entry) return false;
    entry.child.focus();
    return true;
  };
  const dock = (id: Tool, entry: ToolWindow) => {
    if (get(id) !== entry) return;
    windows.delete(id);
    entry.dispose();
    useWorkbenchStore.getState().setBottomPanel(id);
    refresh();
  };
  const closeAll = React.useCallback(() => {
    const pending = [...windows.values()];
    windows.clear();
    pending.forEach((entry) => entry.dispose());
  }, [windows]);
  useLayoutEffect(() => {
    window.addEventListener("pagehide", closeAll);
    return () => {
      window.removeEventListener("pagehide", closeAll);
      closeAll();
    };
  }, [closeAll]);
  const pop = (id: string, title: string) => {
    if (!isTool(id) || focus(id)) return;
    try {
      const entry = openTool(id, title, () => dock(id, entry));
      windows.set(id, entry);
      const wb = useWorkbenchStore.getState();
      if (wb.bottomMaximized) wb.toggleBottomMaximized();
      wb.setBottomPanel(history.current.find((p) => !get(p)) ?? "browser");
      refresh();
      entry.child.focus();
    } catch {
      useConsoleStore.getState().push("无法打开工具窗口，请允许本网站弹窗后重试。", "warn");
    }
  };
  const target = (id: Tool) => get(id)?.main ?? (id === active ? bottom : null);
  const views = (
    <>
      <Session target={target("profiler")} retain>
        <ProfilerPanel />
      </Session>
      <Session target={get("profiler")?.sidebar ?? right}>
        <ProfilerSidebarPanel />
      </Session>
      <Session target={target("render-graph")}>
        <RenderGraphPanel />
      </Session>
      {/* During redocking the new bottom ref can take one layout pass to attach. */}
      {(get("ecs-monitor") || (active === "ecs-monitor" && dockVisible)) && (
        <Session target={target("ecs-monitor")} retain>
          <EcsMonitorPanel />
        </Session>
      )}
      {[...windows].map(([id, entry]) =>
        createPortal(
          <>
            <span className="panel-title">
              <Icon name={TOOL_ICONS[id]} size="sm" />
              <strong>{entry.title}</strong>
            </span>
            <span className="panel-header-spacer" />
            <button
              type="button"
              className="btn ghost xs"
              data-redock
              autoFocus
              onClick={() => dock(id, entry)}
            >
              <Icon name="layout" size="sm" />
              <span>停靠</span>
            </button>
            <WindowControls target={entry.child} />
          </>,
          entry.header,
          id
        )
      )}
    </>
  );
  return {
    bottomRef,
    rightRef,
    get,
    focus,
    pop,
    views,
    reset: () => {
      closeAll();
      refresh();
    },
  };
}
