import React, { useEffect, useRef, useState } from "react";
import { HeaderBar } from "@/shell/HeaderBar";
import { WorkbenchShell } from "@/shell/WorkbenchShell";
import { ViewportStage } from "@/panels/ViewportStage";
import { ProjectDialogs } from "@/dialogs/ProjectDialogs";
import { ContextMenuOverlay } from "@/components/ContextMenu";
import { registerDefaultPanels } from "@/panels/registerDefaultPanels";
import { useEditorStore } from "@/core/editorStore";
import { useWorkbenchStore } from "@/core/workbenchStore";
import { useConsoleStore } from "@/core/consoleStore";
import { commandRegistry } from "@/core/commandRegistry";
import { thumbnailPipeline } from "@/core/thumbnailPipeline";
import { MockEngineBridge } from "@/core/mockBridge";
import { WasmEngineBridge } from "@/core/wasmBridge";

registerDefaultPanels();

export const App: React.FC = () => {
  const canvasRef = useRef<HTMLCanvasElement | null>(null);
  const zipInputRef = useRef<HTMLInputElement | null>(null);
  const [thumbStat, setThumbStat] = useState("Thumbnails: .falx/thumbnails");

  useEffect(() => {
    const updateStats = () => {
      const st = thumbnailPipeline.getStats();
      setThumbStat(`Thumbnails: .falx (${st.hits} hit / ${st.generated} gen)`);
    };
    updateStats();
    return thumbnailPipeline.subscribe(updateStats);
  }, []);

  useEffect(() => {
    const canvas = canvasRef.current;
    if (!canvas) return;
    let cancelled = false;
    const isMock = new URLSearchParams(window.location.search).get("mock") === "1";
    const bridge = isMock ? new MockEngineBridge() : new WasmEngineBridge();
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

  // Register global commands & keyboard shortcuts
  useEffect(() => {
    commandRegistry.register({
      id: "editor.undo",
      label: "撤销",
      shortcut: "Ctrl+Z",
      run: () => {
        const st = useEditorStore.getState();
        if (!st.bridge || !st.snapshot.undo) return;
        st.bridge.undo();
        st.syncFromBridge();
      },
    });
    commandRegistry.register({
      id: "editor.redo",
      label: "重做",
      shortcut: "Ctrl+Y",
      run: () => {
        const st = useEditorStore.getState();
        if (!st.bridge || !st.snapshot.redo) return;
        st.bridge.redo();
        st.syncFromBridge();
      },
    });
    commandRegistry.register({
      id: "entity.duplicate",
      label: "复制节点",
      shortcut: "Ctrl+D",
      run: () => {
        const st = useEditorStore.getState();
        if (!st.bridge || st.selectedEntityId === null) return;
        const created = st.bridge.duplicateEntity(st.selectedEntityId);
        st.syncFromBridge();
        if (created) st.selectEntity(created);
      },
    });
    commandRegistry.register({
      id: "entity.delete",
      label: "删除节点",
      shortcut: "Delete",
      run: () => {
        const st = useEditorStore.getState();
        if (!st.bridge || st.selectedEntityId === null) return;
        st.bridge.deleteEntity(st.selectedEntityId);
        st.selectEntity(null);
        st.syncFromBridge();
      },
    });
    commandRegistry.register({
      id: "project.save",
      label: "保存工程",
      shortcut: "Ctrl+S",
      run: async () => {
        const st = useEditorStore.getState();
        if (!st.bridge) return;
        try {
          await st.bridge.saveProject();
          void thumbnailPipeline.flushPendingToDisk(st.bridge);
          st.syncFromBridge();
          useConsoleStore.getState().push("工程已保存", "info");
        } catch (err) {
          if ((err as Error).name !== "AbortError") {
            useConsoleStore.getState().push((err as Error).message, "error");
          }
        }
      },
    });

    const onKeyDown = (ev: KeyboardEvent) => {
      const target = ev.target as HTMLElement | null;
      if (target && (target.tagName === "INPUT" || target.tagName === "TEXTAREA" || target.tagName === "SELECT")) {
        if (!target.closest("#render-settings-panel") || !(ev.ctrlKey || ev.metaKey)) return;
        if (ev.key.toLowerCase() === "s") target.blur();
        else if (target instanceof HTMLInputElement && target.type === "number") return;
        else if (!["z", "y"].includes(ev.key.toLowerCase())) return;
      }
      if (ev.key === "Escape" && useWorkbenchStore.getState().focusMode) {
        useWorkbenchStore.getState().setFocusMode(false);
        return;
      }
      if (ev.key === "Delete" && useEditorStore.getState().selectedEntityId !== null) {
        commandRegistry.execute("entity.delete");
        return;
      }
      if (ev.ctrlKey || ev.metaKey) {
        const k = ev.key.toLowerCase();
        if (k === "z") {
          ev.preventDefault();
          commandRegistry.execute(ev.shiftKey ? "editor.redo" : "editor.undo");
        } else if (k === "y") {
          ev.preventDefault();
          commandRegistry.execute("editor.redo");
        } else if (k === "d") {
          ev.preventDefault();
          commandRegistry.execute("entity.duplicate");
        } else if (k === "s") {
          ev.preventDefault();
          commandRegistry.execute("project.save");
        }
      }
    };
    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
  }, []);

  return (
    <>
      <WorkbenchShell
        header={<HeaderBar onOpenZipTrigger={() => zipInputRef.current?.click()} />}
        centerStage={<ViewportStage canvasRef={canvasRef} />}
        thumbnailStatsLabel={thumbStat}
      />

      <ProjectDialogs />
      <ContextMenuOverlay />

      <input
        ref={zipInputRef}
        id="project-zip-input"
        type="file"
        accept=".zip"
        hidden
        onChange={async (ev) => {
          const file = ev.target.files?.[0];
          ev.target.value = "";
          if (!file) return;
          const st = useEditorStore.getState();
          if (!st.bridge) return;
          try {
            await st.bridge.openZip(await file.arrayBuffer(), file.name);
            thumbnailPipeline.resetForProject();
            st.resetForNewProject();
            useConsoleStore.getState().push(`已导入工程归档 ${file.name}`, "info");
          } catch (err) {
            useConsoleStore.getState().push((err as Error).message, "error");
          }
        }}
      />
    </>
  );
};
