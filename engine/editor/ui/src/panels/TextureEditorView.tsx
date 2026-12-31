import React, { useEffect, useLayoutEffect, useRef, useState } from "react";
import { create } from "zustand";
import { Icon } from "@/components/Icon";
import { Button } from "@/components/ui";
import { useEditorStore } from "@/core/editorStore";
import { useConsoleStore } from "@/core/consoleStore";
import type { TextureInspection, TexturePlatform } from "@/core/types";

type Channel = "rgba" | "rgb" | "r" | "g" | "b" | "a";

interface TextureEditorState {
  platform: TexturePlatform;
  inspection: TextureInspection | null;
  error: string;
  revision: number;
  setPlatform: (platform: TexturePlatform) => void;
  bumpRevision: () => void;
}

const emptyPreview = { inspection: null, error: "" };
export const useTextureEditorStore = create<TextureEditorState>((set) => ({
  ...emptyPreview,
  platform: "web",
  revision: 0,
  setPlatform: (platform) => set((s) => (s.platform === platform ? s : { platform, ...emptyPreview })),
  bumpRevision: () => set((s) => ({ revision: s.revision + 1, ...emptyPreview })),
}));

function formatSize(bytes: number): string {
  return bytes >= 1024 * 1024 ? `${(bytes / (1024 * 1024)).toFixed(2)} MiB` : `${(bytes / 1024).toFixed(1)} KiB`;
}

function drawMip(canvas: HTMLCanvasElement, inspection: TextureInspection, channel: Channel) {
  const ctx = canvas.getContext("2d");
  if (!ctx) return;
  const src = inspection.preview_rgba;
  if (channel === "rgba" && src.buffer instanceof ArrayBuffer) {
    const view = new Uint8ClampedArray(src.buffer, src.byteOffset, src.byteLength);
    ctx.putImageData(new ImageData(view, canvas.width, canvas.height), 0, 0);
    return;
  }
  const img = ctx.createImageData(canvas.width, canvas.height);
  const dst = img.data;
  if (channel === "rgba" || channel === "rgb") {
    dst.set(src);
    if (channel === "rgb") {
      for (let i = 3; i < dst.length; i += 4) dst[i] = 255;
    }
  } else {
    const component = "rgba".indexOf(channel);
    for (let i = 0; i < dst.length; i += 4) {
      dst[i] = dst[i + 1] = dst[i + 2] = src[i + component];
      dst[i + 3] = 255;
    }
  }
  ctx.putImageData(img, 0, 0);
}

const PRESET_ZOOMS = [1, 2, 4, 8];

export const TextureEditorView: React.FC<{ uid: string }> = ({ uid }) => {
  const bridge = useEditorStore((s) => s.bridge);
  const pushLog = useConsoleStore((s) => s.push);
  const { platform, inspection, error, revision, setPlatform, bumpRevision } = useTextureEditorStore();
  const [channel, setChannel] = useState<Channel>("rgba");
  const [mipLevel, setMipLevel] = useState(0);
  // 0 = fit to viewport; >0 = explicit zoom factor (supports presets + smooth wheel zoom)
  const [zoom, setZoom] = useState(0);
  const [pan, setPan] = useState({ x: 0, y: 0 });
  const [panning, setPanning] = useState(false);
  const dragRef = useRef<{ id: number; startX: number; startY: number; origX: number; origY: number } | null>(null);
  const workspaceRef = useRef<HTMLDivElement>(null);
  const canvasRef = useRef<HTMLCanvasElement>(null);
  const current = inspection?.uid === uid ? inspection : null;

  // Drop the decoded pixel buffer on tab close. The compressed chain stays resident.
  useLayoutEffect(() => () => useTextureEditorStore.setState(emptyPreview), []);

  useEffect(() => {
    setPan({ x: 0, y: 0 });
  }, [uid, mipLevel]);

  useEffect(() => {
    if (!bridge || !uid) return;
    let active = true;
    async function load() {
      await Promise.resolve();
      if (!active || !bridge) return;
      try {
        const result = await bridge.inspectTexture(uid, platform, mipLevel);
        if (active) useTextureEditorStore.setState({ inspection: result, error: "" });
      } catch (err) {
        if (!active) return;
        const message = (err as Error).message;
        useTextureEditorStore.setState({ inspection: null, error: message });
        pushLog(`加载贴图预览失败: ${message}`, "error");
      }
    }
    void load();
    return () => {
      active = false;
    };
  }, [bridge, uid, platform, mipLevel, revision, pushLog]);

  useLayoutEffect(() => {
    if (canvasRef.current && current) drawMip(canvasRef.current, current, channel);
  }, [current, channel]);

  const currentRef = useRef<TextureInspection | null>(current);
  currentRef.current = current;
  const zoomRef = useRef(zoom);
  zoomRef.current = zoom;

  useEffect(() => {
    const el = workspaceRef.current;
    if (!el) return;
    const onWheel = (ev: WheelEvent) => {
      const cur = currentRef.current;
      const canvas = canvasRef.current;
      if (!cur || !canvas) return;
      ev.preventDefault();
      const currentZoom = zoomRef.current;
      const baseZoom =
        currentZoom > 0
          ? currentZoom
          : Math.max(0.1, canvas.getBoundingClientRect().width / Math.max(1, cur.preview_width));
      const factor = ev.deltaY < 0 ? 1.18 : 1 / 1.18;
      const next = Math.max(0.125, Math.min(16, Number((baseZoom * factor).toFixed(3))));
      setZoom(next);
    };
    el.addEventListener("wheel", onWheel, { passive: false });
    return () => el.removeEventListener("wheel", onWheel);
  }, []);

  const resetView = () => {
    setZoom(0);
    setPan({ x: 0, y: 0 });
  };

  const handlePointerDown = (ev: React.PointerEvent<HTMLDivElement>) => {
    if (!current) return;
    if (ev.button !== 0 && ev.button !== 1) return;
    ev.preventDefault();
    dragRef.current = {
      id: ev.pointerId,
      startX: ev.clientX,
      startY: ev.clientY,
      origX: pan.x,
      origY: pan.y,
    };
    setPanning(true);
    try {
      ev.currentTarget.setPointerCapture(ev.pointerId);
    } catch {}
  };

  const handlePointerMove = (ev: React.PointerEvent<HTMLDivElement>) => {
    const drag = dragRef.current;
    if (!drag || drag.id !== ev.pointerId) return;
    setPan({
      x: Math.round(drag.origX + (ev.clientX - drag.startX)),
      y: Math.round(drag.origY + (ev.clientY - drag.startY)),
    });
  };

  const endPan = (ev: React.PointerEvent<HTMLDivElement>) => {
    if (!dragRef.current || dragRef.current.id !== ev.pointerId) return;
    dragRef.current = null;
    setPanning(false);
    try {
      if (ev.currentTarget.hasPointerCapture(ev.pointerId)) {
        ev.currentTarget.releasePointerCapture(ev.pointerId);
      }
    } catch {}
  };

  const isCustomZoom = zoom > 0 && !PRESET_ZOOMS.includes(zoom);

  return (
    <div id="texture-editor-view" className="texture-stage">
      <div className="tex-toolbar">
        <strong id="tex-title" title={current?.package_path}>
          {current?.package_path.split("/").at(-1) || "贴图预览"}
        </strong>
        <label>
          平台
          <select id="tex-platform" value={platform} onChange={(ev) => setPlatform(ev.target.value as TexturePlatform)}>
            <option value="web">Web</option>
            <option value="pc">PC</option>
            <option value="android">Android</option>
          </select>
        </label>
        <label>
          通道
          <select id="tex-channel" value={channel} onChange={(ev) => setChannel(ev.target.value as Channel)}>
            <option value="rgba">RGBA</option>
            <option value="rgb">RGB</option>
            <option value="r">R</option>
            <option value="g">G</option>
            <option value="b">B</option>
            <option value="a">A</option>
          </select>
        </label>
        <label>
          Mip
          <select
            id="tex-mip"
            disabled={!current}
            value={current?.preview_mip ?? 0}
            onChange={(ev) => setMipLevel(Number(ev.target.value))}
          >
            {Array.from({ length: current?.mip_count ?? 1 }, (_, m) => (
              <option key={m} value={m}>
                {current ? `${m} (${Math.max(1, current.width >> m)}×${Math.max(1, current.height >> m)})` : "—"}
              </option>
            ))}
          </select>
        </label>
        <label>
          缩放
          <select
            id="tex-zoom"
            value={zoom}
            onChange={(ev) => {
              const next = Number(ev.target.value);
              setZoom(next);
              if (next === 0) setPan({ x: 0, y: 0 });
            }}
          >
            <option value={0}>适应窗口</option>
            {PRESET_ZOOMS.map((scale) => (
              <option key={scale} value={scale}>
                {scale * 100}%
              </option>
            ))}
            {isCustomZoom && <option value={zoom}>{Math.round(zoom * 100)}%</option>}
          </select>
        </label>
        {(zoom !== 0 || pan.x !== 0 || pan.y !== 0) && (
          <Button size="sm" variant="ghost" title="重置缩放与平移" onClick={resetView}>
            <Icon name="reset" size="sm" />
            <span>复位</span>
          </Button>
        )}
      </div>
      <div
        ref={workspaceRef}
        className={`tex-workspace${panning ? " is-panning" : ""}`}
        title="滚轮缩放 · 拖动平移 · 双击复位"
        onPointerDown={handlePointerDown}
        onPointerMove={handlePointerMove}
        onPointerUp={endPan}
        onPointerCancel={endPan}
        onLostPointerCapture={endPan}
        onDoubleClick={resetView}
      >
        {current ? (
          <canvas
            id="tex-canvas"
            ref={canvasRef}
            width={current.preview_width}
            height={current.preview_height}
            style={{
              width: zoom
                ? current.preview_width * zoom
                : `min(100cqw, ${(100 * current.preview_width) / current.preview_height}cqh)`,
              imageRendering: zoom > 1 ? "pixelated" : "auto",
              transform: pan.x || pan.y ? `translate(${pan.x}px, ${pan.y}px)` : undefined,
            }}
          />
        ) : error ? (
          <div className="tex-message" role="alert">
            贴图预览失败 · {error}
            <Button size="sm" onClick={bumpRevision}>
              重试
            </Button>
          </div>
        ) : (
          <div className="tex-message" role="status">
            加载贴图…
          </div>
        )}
      </div>
      <div id="tex-stats">
        {current &&
          `${current.width}×${current.height} · ${current.cooked_format} (${
            current.is_override ? "显式覆写" : "平台默认"
          }) · ${current.mip_count} 级 Mip · ${formatSize(current.compressed_bytes)}`}
      </div>
    </div>
  );
};
