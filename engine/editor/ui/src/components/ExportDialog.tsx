import React, { useState } from "react";
import type { ExportPlatform } from "@/core/types";
import type { ExportBuildOptions } from "@/core/engineBridge";

interface ExportDialogProps {
  open: boolean;
  profilerEnabled: boolean;
  profilerPort: number;
  onChangeProfilerEnabled: (enabled: boolean) => void;
  onChangeProfilerPort: (port: number) => void;
  onClose: () => void;
  onExport: (platform: ExportPlatform, options: ExportBuildOptions) => Promise<void>;
}

const PLATFORMS: Array<{ id: ExportPlatform; title: string; hint: string }> = [
  {
    id: "web",
    title: "Web (独立服务端 + fpak ZIP)",
    hint: "启用 Profiler 时同时打包 profiler-client.js 与 falx-web-server WebSocket 中转。",
  },
  {
    id: "dx12",
    title: "Windows DX12",
    hint: "运行时覆盖优先级：启动参数 > 同目录 profiler.toml > 打包默认端口。",
  },
  {
    id: "vulkan",
    title: "PC Vulkan",
    hint: "保留 vulkan-backend Feature；启用 Profiler 时附加控制端口监听。",
  },
  {
    id: "android",
    title: "Android APK (Vulkan)",
    hint: "仅在启用 Profiler 时声明 INTERNET 权限并内置 assets/profiler.toml；支持 adb forward 与 external_data_path()/profiler.toml 覆盖。",
  },
];

export const ExportDialog: React.FC<ExportDialogProps> = ({
  open,
  profilerEnabled,
  profilerPort,
  onChangeProfilerEnabled,
  onChangeProfilerPort,
  onClose,
  onExport,
}) => {
  const [platform, setPlatform] = useState<ExportPlatform>("web");
  const [busy, setBusy] = useState(false);

  if (!open) return null;

  const selected = PLATFORMS.find((p) => p.id === platform) || PLATFORMS[0];
  const clampedPort = Math.max(1024, Math.min(65535, Math.floor(profilerPort || 9100)));

  const handleConfirm = async () => {
    setBusy(true);
    try {
      await onExport(platform, {
        profiler: profilerEnabled,
        profilerPort: clampedPort,
      });
      onClose();
    } finally {
      setBusy(false);
    }
  };

  return (
    <div
      id="export-config-dialog"
      className="modal-backdrop"
      role="dialog"
      aria-modal="true"
      aria-label="导出构建配置"
      onClick={(ev) => {
        if (ev.target === ev.currentTarget && !busy) onClose();
      }}
    >
      <div className="modal-card" style={{ width: 440 }}>
        <h2>目标平台导出配置</h2>

        <label className="modal-field">
          <span>目标平台</span>
          <select
            id="export-dialog-platform"
            value={platform}
            disabled={busy}
            onChange={(ev) => setPlatform(ev.target.value as ExportPlatform)}
          >
            {PLATFORMS.map((p) => (
              <option key={p.id} value={p.id}>
                {p.title}
              </option>
            ))}
          </select>
        </label>

        <div className="export-platform-hint">{selected.hint}</div>

        <div className="export-profiler-box">
          <label className="modal-check">
            <input
              id="export-dialog-profiler"
              type="checkbox"
              checked={profilerEnabled}
              disabled={busy}
              onChange={(ev) => onChangeProfilerEnabled(ev.target.checked)}
            />
            <strong>启用 Profiler（默认关闭）</strong>
          </label>

          {profilerEnabled ? (
            <>
              <label className="modal-field" style={{ marginTop: 8 }}>
                <span>默认监听控制端口</span>
                <input
                  id="export-dialog-port"
                  type="number"
                  min={1024}
                  max={65535}
                  value={profilerPort}
                  disabled={busy}
                  onChange={(ev) => {
                    const n = Number(ev.target.value);
                    if (Number.isFinite(n)) onChangeProfilerPort(n);
                  }}
                />
              </label>
              <div id="export-dialog-warning" className="export-risk-warning">
                <strong>局域网明文连接风险提示：</strong>
                启用 Profiler 后，目标包会在局域网明文监听控制端口（无需配对或密钥），任何能访问该端口的局域网主机均可发起调试并读取实时性能数据。仅限内网调试使用，请勿对外公开发布。
              </div>
            </>
          ) : (
            <div className="export-strip-note">
              默认关闭：通过 Cargo Feature 编译期彻底剔除采集代码、查询资源、WebSocket 中转与控制端口监听，零运行时开销。
            </div>
          )}
        </div>

        <div className="modal-actions">
          <button type="button" className="btn ghost" disabled={busy} onClick={onClose}>
            取消
          </button>
          <button
            id="export-dialog-confirm"
            type="button"
            className="btn primary"
            disabled={busy}
            onClick={() => void handleConfirm()}
          >
            {busy ? "正在导出…" : "开始导出"}
          </button>
        </div>
      </div>
    </div>
  );
};
