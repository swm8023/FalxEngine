import React, { useEffect, useLayoutEffect, useRef, useState } from "react";
import { create } from "zustand";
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
  setPlatform: (platform) => set(s => s.platform === platform ? s : { platform, ...emptyPreview }),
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

export const TextureEditorView: React.FC<{ uid: string }> = ({ uid }) => {
  const bridge = useEditorStore((s) => s.bridge);
  const pushLog = useConsoleStore((s) => s.push);
  const { platform, inspection, error, revision, setPlatform, bumpRevision } = useTextureEditorStore();
  const [channel, setChannel] = useState<Channel>("rgba");
  const [mipLevel, setMipLevel] = useState(0);
  const [zoom, setZoom] = useState(0);
  const canvasRef = useRef<HTMLCanvasElement>(null);
  const current = inspection?.uid === uid ? inspection : null;

  // Drop the decoded pixel buffer on tab close. The compressed chain stays resident.
  useLayoutEffect(() => () => useTextureEditorStore.setState(emptyPreview), []);

  useEffect(() => {
    if (!bridge || !uid) return;
    let active = true;
    async function load() {
      // A superseded effect (including the StrictMode probe) need not decode a large mip.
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
    return () => { active = false; };
  }, [bridge, uid, platform, mipLevel, revision, pushLog]);

  useLayoutEffect(() => {
    if (canvasRef.current && current) drawMip(canvasRef.current, current, channel);
  }, [current, channel]);

  return (
    <div id="texture-editor-view" className="texture-stage">
      <div className="tex-toolbar">
        <strong id="tex-title" title={current?.package_path}>{current?.package_path.split("/").at(-1) || "贴图预览"}</strong>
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
          <select id="tex-mip" disabled={!current} value={current?.preview_mip ?? 0}
            onChange={(ev) => setMipLevel(Number(ev.target.value))}>
            {Array.from({ length: current?.mip_count ?? 1 }, (_, m) => (
              <option key={m} value={m}>
                {current ? `${m} (${Math.max(1, current.width >> m)}×${Math.max(1, current.height >> m)})` : "—"}
              </option>
            ))}
          </select>
        </label>
        <label>
          缩放
          <select id="tex-zoom" value={zoom} onChange={(ev) => setZoom(Number(ev.target.value))}>
            <option value={0}>适应窗口</option>
            {[1, 2, 4, 8].map((scale) => <option key={scale} value={scale}>{scale * 100}%</option>)}
          </select>
        </label>
      </div>
      <div className="tex-workspace">
        {current ? (
          <canvas id="tex-canvas" ref={canvasRef} width={current.preview_width} height={current.preview_height}
            style={{
              width: zoom ? current.preview_width * zoom : `min(100cqw, ${100 * current.preview_width / current.preview_height}cqh)`,
              imageRendering: zoom > 1 ? "pixelated" : "auto",
            }} />
        ) : error ? (
          <div className="tex-message" role="alert">
            贴图预览失败 · {error}
            <button type="button" className="btn" onClick={bumpRevision}>重试</button>
          </div>
        ) : <div className="tex-message" role="status">加载贴图…</div>}
      </div>
      <div id="tex-stats">
        {current && `${current.width}×${current.height} · ${current.cooked_format} (${current.is_override ? "显式覆写" : "平台默认"}) · ${current.mip_count} 级 Mip · ${formatSize(current.compressed_bytes)}`}
      </div>
    </div>
  );
};
