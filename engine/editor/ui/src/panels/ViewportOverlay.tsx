import React, { useEffect, useRef } from "react";
import type { EngineBridge } from "@/core/engineBridge";
import { bindSceneTools } from "@/core/sceneTools";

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
