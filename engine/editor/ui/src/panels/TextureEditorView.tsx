import React, { useEffect, useRef } from "react";
import { create } from "zustand";
import { useEditorStore } from "@/core/editorStore";
import { useConsoleStore } from "@/core/consoleStore";
import type { TextureInspection } from "@/core/types";

interface TextureEditorState {
  platform: "web" | "pc" | "android";
  channel: "rgba" | "r" | "g" | "b" | "a";
  mipLevel: number;
  inspection: TextureInspection | null;
  revision: number;
  setPlatform: (p: "web" | "pc" | "android") => void;
  setChannel: (c: "rgba" | "r" | "g" | "b" | "a") => void;
  setMipLevel: (m: number) => void;
  setInspection: (insp: TextureInspection | null) => void;
  bumpRevision: () => void;
}

export const useTextureEditorStore = create<TextureEditorState>((set) => ({
  platform: "web",
  channel: "rgba",
  mipLevel: 0,
  inspection: null,
  revision: 0,
  setPlatform: (platform) => set({ platform, mipLevel: 0 }),
  setChannel: (channel) => set({ channel }),
  setMipLevel: (mipLevel) => set({ mipLevel }),
  setInspection: (inspection) => set({ inspection }),
  bumpRevision: () => set((s) => ({ revision: s.revision + 1 })),
}));

export const TextureEditorView: React.FC<{ uid: string }> = ({ uid }) => {
  const bridge = useEditorStore((s) => s.bridge);
  const pushLog = useConsoleStore((s) => s.push);
  const { platform, channel, mipLevel, inspection, revision, setPlatform, setChannel, setMipLevel, setInspection } =
    useTextureEditorStore();
  const canvasRef = useRef<HTMLCanvasElement>(null);

  useEffect(() => {
    if (!bridge || !uid) return;
    let active = true;
    void bridge
      .inspectTexture(uid, platform, mipLevel)
      .then((insp) => {
        if (active) setInspection(insp);
      })
      .catch((err) => {
        if (active) pushLog(`加载贴图预览失败: ${(err as Error).message}`, "error");
      });
    return () => {
      active = false;
    };
  }, [bridge, uid, platform, mipLevel, revision, setInspection, pushLog]);

  useEffect(() => {
    const canvas = canvasRef.current;
    if (!canvas || !inspection) return;
    const w = inspection.preview_width;
    const h = inspection.preview_height;
    canvas.width = w;
    canvas.height = h;
    const ctx = canvas.getContext("2d");
    if (!ctx) return;
    const img = ctx.createImageData(w, h);
    const src = inspection.preview_rgba;
    for (let i = 0; i < w * h; i++) {
      const r = src[i * 4];
      const g = src[i * 4 + 1];
      const b = src[i * 4 + 2];
      const a = src[i * 4 + 3];
      if (channel === "r") {
        img.data[i * 4] = r; img.data[i * 4 + 1] = r; img.data[i * 4 + 2] = r; img.data[i * 4 + 3] = 255;
      } else if (channel === "g") {
        img.data[i * 4] = g; img.data[i * 4 + 1] = g; img.data[i * 4 + 2] = g; img.data[i * 4 + 3] = 255;
      } else if (channel === "b") {
        img.data[i * 4] = b; img.data[i * 4 + 1] = b; img.data[i * 4 + 2] = b; img.data[i * 4 + 3] = 255;
      } else if (channel === "a") {
        img.data[i * 4] = a; img.data[i * 4 + 1] = a; img.data[i * 4 + 2] = a; img.data[i * 4 + 3] = 255;
      } else {
        img.data[i * 4] = r; img.data[i * 4 + 1] = g; img.data[i * 4 + 2] = b; img.data[i * 4 + 3] = a;
      }
    }
    ctx.putImageData(img, 0, 0);
  }, [inspection, channel]);

  return (
    <div id="texture-editor-view" className="texture-stage">
      <div className="tex-toolbar">
        <strong id="tex-title" style={{ fontSize: 12 }}>
          {inspection?.package_path || "贴图预览"}
        </strong>
        <div className="v-sep" />
        <label>
          平台
          <select
            id="tex-platform"
            value={platform}
            onChange={(ev) => setPlatform(ev.target.value as "web" | "pc" | "android")}
          >
            <option value="web">Web</option>
            <option value="pc">PC (BC)</option>
            <option value="android">Android (ASTC)</option>
          </select>
        </label>
        <label>
          通道
          <select
            id="tex-channel"
            value={channel}
            onChange={(ev) => setChannel(ev.target.value as "rgba" | "r" | "g" | "b" | "a")}
          >
            <option value="rgba">RGBA</option>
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
            value={mipLevel}
            onChange={(ev) => setMipLevel(Number(ev.target.value))}
          >
            {Array.from({ length: inspection?.mip_count || 1 }, (_, m) => (
              <option key={m} value={m}>
                Mip {m} ({Math.max(1, (inspection?.width || 1) >> m)}×
                {Math.max(1, (inspection?.height || 1) >> m)})
              </option>
            ))}
          </select>
        </label>
        <span
          id="tex-stats"
          style={{ marginLeft: "auto", fontFamily: "var(--font-mono)", fontSize: 11, color: "var(--text-muted)" }}
        >
          {inspection
            ? `${inspection.width}×${inspection.height} · ${inspection.effective_format || inspection.cooked_format} (${
                inspection.is_override ? "显式覆写" : "平台默认"
              }) · ${inspection.mip_count} mips · ${(inspection.compressed_bytes / 1024).toFixed(1)} KiB`
            : ""}
        </span>
      </div>
      <div className="tex-workspace">
        <canvas id="tex-canvas" ref={canvasRef} width={256} height={256} />
      </div>
    </div>
  );
};
