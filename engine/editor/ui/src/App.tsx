import React, { useEffect, useRef, useState } from "react";
import { HeaderBar } from "@/shell/HeaderBar";
import { WorkbenchShell } from "@/shell/WorkbenchShell";
import { ViewportStage } from "@/panels/ViewportStage";
import { ContextMenuOverlay } from "@/components/ContextMenu";
import { ProjectSettingsDialog } from "@/components/ProjectSettingsDialog";
import { CommandPalette, DialogHost, ShortcutsDialog, ToastHost } from "@/components/ui";
import { registerDefaultPanels } from "@/panels/registerDefaultPanels";
import { hasVolumeDrafts, refreshVolume, saveWithVolumeDrafts, useVolumeDesk, useVolumeIntegration } from "@/panels/volume/workspace";
import { confirmRemoval } from "@/core/entityReferences";
import { useEditorStore } from "@/core/editorStore";
import { useWorkbenchStore } from "@/core/workbenchStore";
import { useConsoleStore } from "@/core/consoleStore";
import { toast } from "@/core/toastStore";
import { commandRegistry } from "@/core/commandRegistry";
import {
  canRunSceneShortcut,
  isAnyOverlayOpen,
  isEditableEventTarget,
  layerStack,
} from "@/core/layerStack";
import { MockEngineBridge } from "@/core/mockBridge";
import { isNative } from "@/core/nativeEngine";
import { EditorEngineBridge } from "@/core/wasmBridge";
import { graphHistory, graphTabUid, hasDrafts, useGraphDocuments } from "@/core/animationDocuments";

registerDefaultPanels();

export const App: React.FC = () => {
  const canvasRef = useRef<HTMLCanvasElement | null>(null);
  const [paletteOpen, setPaletteOpen] = useState(false);
  const [shortcutsOpen, setShortcutsOpen] = useState(false);
  const focusMode = useWorkbenchStore((s) => s.focusMode);
  useVolumeIntegration();

  // Register Focus Mode as the lowest-tier Esc layer so overlays always close first.
  useEffect(() => {
    if (!focusMode) return;
    return layerStack.push({
      id: "workbench:focus-mode",
      kind: "focus-mode",
      ownerDocument: document,
      onDismiss: () => {
        useWorkbenchStore.getState().setFocusMode(false);
      },
    });
  }, [focusMode]);

  useEffect(() => {
    const canvas = canvasRef.current;
    if (!canvas) return;
    let cancelled = false;
    const isMock = !isNative && new URLSearchParams(window.location.search).get("mock") === "1";
    const bridge = isMock ? new MockEngineBridge() : new EditorEngineBridge();
    useEditorStore.getState().setBridge(bridge);

    (async () => {
      // StrictMode replays effects on mount. Let its synchronous cleanup
      // cancel the first run before starting the shared Wasm/WebGPU engine.
      await Promise.resolve();
      if (cancelled) return;
      try {
        await bridge.init(canvas, () => {
          if (!cancelled) useEditorStore.getState().syncFromBridge();
        });
        if (cancelled) {
          bridge.dispose();
          return;
        }
        useEditorStore.getState().markReady(true, null);
        useEditorStore.getState().syncFromBridge();
      } catch (err) {
        const msg = (err as Error).message || String(err);
        if (!cancelled) {
          useEditorStore.getState().markReady(false, msg);
          useConsoleStore.getState().push(`初始化失败: ${msg}`, "error");
        }
      }
    })();

    return () => {
      cancelled = true;
      bridge.dispose();
    };
  }, []);

  // Register global commands & centralized keyboard/Esc arbitration
  useEffect(() => {
    const cleanups: Array<() => void> = [];

    cleanups.push(
      commandRegistry.register({
        id: "editor.undo",
        label: "撤销",
        category: "编辑",
        keywords: ["undo", "撤回"],
        icon: "undo",
        shortcut: "Ctrl+Z",
        run: () => {
          const st = useEditorStore.getState();
          const uid = graphTabUid(st.activeTabId);
          if (uid) return graphHistory(uid, "undo");
          if (!st.bridge || !st.snapshot.undo) return;
          st.bridge.undo();
          st.syncFromBridge();
          refreshVolume();
        },
      }),
      commandRegistry.register({
        id: "editor.redo",
        label: "重做",
        category: "编辑",
        keywords: ["redo", "恢复"],
        icon: "redo",
        shortcut: "Ctrl+Y",
        run: () => {
          const st = useEditorStore.getState();
          const uid = graphTabUid(st.activeTabId);
          if (uid) return graphHistory(uid, "redo");
          if (!st.bridge || !st.snapshot.redo) return;
          st.bridge.redo();
          st.syncFromBridge();
          refreshVolume();
        },
      }),
      commandRegistry.register({
        id: "entity.duplicate",
        label: "复制选中节点",
        category: "编辑",
        keywords: ["duplicate", "clone", "copy", "entity"],
        icon: "copy",
        shortcut: "Ctrl+D",
        disabled: () => {
          const st = useEditorStore.getState();
          return !st.bridge || st.selectedEntityId === null || st.activeTabId !== "scene" || st.playStatus !== "editing" || st.isReadOnly;
        },
        run: () => {
          const st = useEditorStore.getState();
          if (!st.bridge || st.selectedEntityId === null || st.activeTabId !== "scene" || st.playStatus !== "editing" || st.isReadOnly) return;
          const created = st.bridge.duplicateEntity(st.selectedEntityId);
          st.syncFromBridge();
          if (created) st.selectEntity(created);
        },
      }),
      commandRegistry.register({
        id: "entity.delete",
        label: "删除选中节点",
        category: "编辑",
        keywords: ["delete", "remove", "entity"],
        icon: "trash",
        shortcut: "Delete",
        disabled: () => {
          const st = useEditorStore.getState();
          return !st.bridge || st.selectedEntityId === null || st.activeTabId !== "scene" || st.playStatus !== "editing" || st.isReadOnly;
        },
        run: async () => {
          const st = useEditorStore.getState();
          if (!st.bridge || st.selectedEntityId === null || st.activeTabId !== "scene" || st.playStatus !== "editing" || st.isReadOnly) return;
          const targetId = st.selectedEntityId;
          if (!(await confirmRemoval(st.snapshot.scene?.entities ?? [], targetId))) return;
          const fresh = useEditorStore.getState();
          if (!fresh.bridge) return;
          fresh.bridge.deleteEntity(targetId);
          if (fresh.selectedEntityId === targetId) fresh.selectEntity(null);
          fresh.syncFromBridge();
        },
      }),
      commandRegistry.register({
        id: "project.save",
        label: "保存工程",
        category: "工程",
        keywords: ["save", "disk", "工程"],
        icon: "save",
        shortcut: "Ctrl+S",
        disabled: () => useEditorStore.getState().isReadOnly,
        run: async () => {
          const st = useEditorStore.getState();
          if (!st.bridge) return;
          if (st.isReadOnly) {
            useConsoleStore.getState().push("当前工程处于只读模式，无法保存", "warn");
            toast.warn("当前工程处于只读模式，无法保存");
            return;
          }
          try {
            await saveWithVolumeDrafts(st.bridge);
            st.syncFromBridge();
            useConsoleStore.getState().push("工程已保存", "info");
            toast.ok("工程已保存");
          } catch (err) {
            if ((err as Error).name !== "AbortError") {
              const msg = (err as Error).message;
              useConsoleStore.getState().push(msg, "error");
              toast.error(`保存失败 · ${msg}`);
            }
          }
        },
      }),
      commandRegistry.register({
        id: "view.toggleFocusMode",
        label: "切换视口专注模式",
        category: "视图",
        keywords: ["focus", "zen", "viewport", "专注"],
        icon: "focus",
        run: () => {
          const wb = useWorkbenchStore.getState();
          wb.setFocusMode(!wb.focusMode);
        },
      }),
      commandRegistry.register({
        id: "view.resetLayout",
        label: "重置默认工作区布局",
        category: "视图",
        keywords: ["reset", "layout", "dock", "布局"],
        icon: "layout",
        run: () => {
          useWorkbenchStore.getState().resetLayout();
          toast.info("已重置默认工作区布局");
        },
      }),
      commandRegistry.register({
        id: "panel.hierarchy",
        label: "切换场景层级 (Hierarchy)",
        category: "面板",
        keywords: ["hierarchy", "scene", "tree", "层级"],
        icon: "hierarchy",
        run: () => useWorkbenchStore.getState().toggleRailPanel("left", "hierarchy"),
      }),
      commandRegistry.register({
        id: "panel.inspector",
        label: "切换属性检查器 (Inspector)",
        category: "面板",
        keywords: ["inspector", "properties", "属性"],
        icon: "sliders",
        run: () => useWorkbenchStore.getState().toggleRailPanel("right", "inspector"),
      }),
      commandRegistry.register({
        id: "panel.browser",
        label: "切换资产浏览器 (Content Browser)",
        category: "面板",
        keywords: ["assets", "browser", "content", "资源"],
        icon: "folder",
        run: () => useWorkbenchStore.getState().setBottomPanel("browser"),
      }),
      commandRegistry.register({
        id: "panel.console",
        label: "切换控制台 (Console)",
        category: "面板",
        keywords: ["console", "logs", "日志"],
        icon: "terminal",
        run: () => {
          useWorkbenchStore.getState().setBottomPanel("console");
          useConsoleStore.getState().clearUnreadErrors();
        },
      }),
      commandRegistry.register({
        id: "panel.profiler",
        label: "切换性能分析器 (Profiler)",
        category: "面板",
        keywords: ["profiler", "perf", "性能"],
        icon: "activity",
        run: () => useWorkbenchStore.getState().setBottomPanel("profiler"),
      }),
      commandRegistry.register({
        id: "panel.renderGraph",
        label: "切换渲染图 (RenderGraph)",
        category: "面板",
        keywords: ["rendergraph", "dag", "pass", "渲染图"],
        icon: "layers",
        run: () => useWorkbenchStore.getState().setBottomPanel("render-graph"),
      }),
      commandRegistry.register({
        id: "panel.streaming",
        label: "切换流送与缓存诊断 (Streaming)",
        category: "面板",
        keywords: ["streaming", "cache", "流送"],
        icon: "globe",
        run: () => useWorkbenchStore.getState().setBottomPanel("streaming"),
      }),
      commandRegistry.register({
        id: "project.settings",
        label: "打开项目设置中心…",
        category: "设置",
        keywords: ["project", "settings", "render", "texture", "world", "项目设置"],
        icon: "settings",
        run: () => useWorkbenchStore.getState().openProjectSettings("render"),
      }),
      commandRegistry.register({
        id: "panel.renderSettings",
        label: "打开渲染设置（停靠面板）",
        category: "设置",
        keywords: ["render", "settings", "postprocess", "渲染"],
        icon: "sliders",
        run: () =>
          useWorkbenchStore.setState({
            focusMode: false,
            rightOpen: true,
            rightPanel: "render-settings",
            bottomMaximized: false,
          }),
      }),
      commandRegistry.register({
        id: "panel.textureSettings",
        label: "打开贴图压缩设置（停靠面板）",
        category: "设置",
        keywords: ["texture", "compression", "bc7", "astc", "贴图"],
        icon: "layers",
        run: () =>
          useWorkbenchStore.setState({
            focusMode: false,
            rightOpen: true,
            rightPanel: "texture-settings",
            bottomMaximized: false,
          }),
      }),
      commandRegistry.register({
        id: "workbench.commandPalette",
        label: "打开命令面板",
        category: "工作台",
        keywords: ["command", "palette", "search", "命令"],
        icon: "command",
        shortcut: "Ctrl+K",
        run: () => setPaletteOpen((v) => !v),
      }),
      commandRegistry.register({
        id: "workbench.shortcuts",
        label: "快捷键速查",
        category: "帮助",
        keywords: ["shortcuts", "keys", "help", "快捷键"],
        icon: "info",
        run: () => setShortcutsOpen(true),
      })
    );

    const onKeyDown = (ev: KeyboardEvent) => {
      if (ev.isComposing) return;
      const target = ev.target as HTMLElement | null;
      const k = ev.key.toLowerCase();

      // 1. Ctrl+K: always toggle Command Palette (never let browser search bar steal it).
      if ((ev.ctrlKey || ev.metaKey) && !ev.altKey && k === "k") {
        ev.preventDefault();
        setPaletteOpen((v) => !v);
        return;
      }

      // 2. Ctrl+S: always prevent browser Save Webpage; blur active input to commit before saving.
      if ((ev.ctrlKey || ev.metaKey) && !ev.altKey && k === "s") {
        ev.preventDefault();
        if (target && isEditableEventTarget(target)) {
          target.blur();
          void Promise.resolve().then(() => {
            commandRegistry.execute("project.save");
          });
        } else {
          commandRegistry.execute("project.save");
        }
        return;
      }

      // 3. Escape: strict top-most layer arbitration (overlays first, never exit FocusMode while an overlay is open).
      if (ev.key === "Escape") {
        if (ev.defaultPrevented) return;
        if (layerStack.hasOpenOverlay(document)) {
          ev.preventDefault();
          layerStack.dismissTop(document);
          return;
        }
        // Let legacy DOM popovers / HTML :popover-open handle their own Escape without exiting FocusMode.
        if (isAnyOverlayOpen(document)) {
          return;
        }
        if (layerStack.dismissTop(document)) {
          ev.preventDefault();
        }
        return;
      }

      // 4. Editable fields: block scene single-key shortcuts & preserve native text editing.
      const editable = isEditableEventTarget(target);
      if (editable) {
        if (!target?.closest("#render-settings-panel, .ag-stage") || !(ev.ctrlKey || ev.metaKey)) return;
        if (target instanceof HTMLInputElement && target.type === "number") return;
        if (!["z", "y"].includes(k)) return;
      }

      const overlayOpen = isAnyOverlayOpen(document);
      const st = useEditorStore.getState();

      // 5. Delete: strictly guarded against open overlays, non-scene tabs, read-only, and Play Mode.
      if (ev.key === "Delete") {
        if (
          st.selectedEntityId !== null &&
          canRunSceneShortcut("delete", {
            activeTabId: st.activeTabId,
            isReadOnly: st.isReadOnly,
            playStatus: st.playStatus,
            overlayOpen,
            editableTarget: editable,
          })
        ) {
          ev.preventDefault();
          commandRegistry.execute("entity.delete");
        }
        return;
      }

      // 6. Ctrl+Z / Ctrl+Y / Ctrl+D
      if (ev.ctrlKey || ev.metaKey) {
        if (overlayOpen) return;
        if (k === "z") {
          ev.preventDefault();
          commandRegistry.execute(ev.shiftKey ? "editor.redo" : "editor.undo");
        } else if (k === "y") {
          ev.preventDefault();
          commandRegistry.execute("editor.redo");
        } else if (k === "d") {
          if (st.activeTabId === "scene" && st.playStatus === "editing" && !st.isReadOnly) {
            ev.preventDefault();
            commandRegistry.execute("entity.duplicate");
          }
        }
      }
    };

    const protectDraft = (e: BeforeUnloadEvent) => {
      if (hasDrafts(useGraphDocuments.getState()) || hasVolumeDrafts(useVolumeDesk.getState())) e.preventDefault();
    };
    window.addEventListener("keydown", onKeyDown);
    window.addEventListener("beforeunload", protectDraft);
    return () => {
      window.removeEventListener("keydown", onKeyDown);
      window.removeEventListener("beforeunload", protectDraft);
      for (const off of cleanups) off();
    };
  }, []);

  return (
    <>
      <WorkbenchShell
        header={<HeaderBar />}
        centerStage={<ViewportStage canvasRef={canvasRef} />}
      />
      <ContextMenuOverlay />
      <DialogHost />
      <ProjectSettingsDialog />
      <CommandPalette open={paletteOpen} onClose={() => setPaletteOpen(false)} />
      <ShortcutsDialog open={shortcutsOpen} onClose={() => setShortcutsOpen(false)} />
      <ToastHost />
    </>
  );
};
