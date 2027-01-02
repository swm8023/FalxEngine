import React, { useEffect, useRef } from "react";
import type { EngineBridge } from "@/core/engineBridge";
import { bindSceneTools } from "@/core/sceneTools";
import type { MapClient } from "@/core/mapClient";
import { useViewportTools } from "@/core/viewportTools";
import { useEditorStore } from "@/core/editorStore";
import { useConsoleStore } from "@/core/consoleStore";
import { drawPhysicsDebug, wireReader, type PhysicsSnapshot } from "@/core/sceneTools/physicsDebug";

export function ViewportOverlay({
  canvasRef,
  bridge,
}: {
  canvasRef: React.RefObject<HTMLCanvasElement | null>;
  bridge: EngineBridge;
}) {
  const layer = useRef<HTMLCanvasElement>(null);
  useEffect(() => {
    if (canvasRef.current && layer.current) return bindSceneTools(canvasRef.current, layer.current, bridge);
  }, [bridge, canvasRef]);
  return <canvas className="scene-overlay" aria-hidden="true" ref={layer} />;
}

// Play owns all viewport input. Mount a passive layer separately from the
// editing tools so enabling diagnostics cannot capture a game click or key.
export function PhysicsDebugOverlay({ maps }: { maps: MapClient }) {
  const enabled = useViewportTools(s => s.physics && !s.clean);
  const status = useEditorStore(s => s.playStatus);
  const layer = useRef<HTMLCanvasElement>(null);
  useEffect(() => {
    const canvas = layer.current;
    const ctx = canvas?.getContext("2d");
    if (!enabled || !canvas || !ctx) return;
    let frame = 0, due = 0;
    const render = (now: number) => {
      frame = requestAnimationFrame(render);
      const w = canvas.clientWidth, h = canvas.clientHeight;
      if (!w || !h || now < due || status === "starting") return;
      // Sample all bodies at once. Mesh edges are fetched once per version.
      due = now + 1000 / 30;
      const dpr = devicePixelRatio;
      if (canvas.width !== Math.round(w * dpr) || canvas.height !== Math.round(h * dpr)) {
        canvas.width = Math.round(w * dpr);
        canvas.height = Math.round(h * dpr);
        ctx.setTransform(dpr, 0, 0, dpr, 0, 0);
      }
      ctx.clearRect(0, 0, w, h);
      try {
        const data = maps.command<PhysicsSnapshot | null>("physics_debug", { aspect: w / h });
        if (!data) return;
        const entity = maps.selectedEntity;
        const selected = status === "editing" && entity?.visible && entity.id === useEditorStore.getState().selectedEntityId
          ? maps.selected?.row.entity : undefined;
        drawPhysicsDebug(ctx, w, h, data, selected, wireReader(maps));
        canvas.dataset.world = String(data.world);
        canvas.dataset.shapes = String(data.rows.length);
      } catch (error) {
        cancelAnimationFrame(frame);
        useConsoleStore.getState().push("物理调试 · " + String(error), "error");
      }
    };
    frame = requestAnimationFrame(render);
    return () => cancelAnimationFrame(frame);
  }, [enabled, maps, status]);
  return enabled ? <canvas key={status} className="physics-overlay" aria-hidden="true" ref={layer} /> : null;
}
