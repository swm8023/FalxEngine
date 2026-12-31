import React, { useState } from "react";
import type { ExportPlatform } from "@/core/types";
import type { ExportBuildOptions } from "@/core/engineBridge";
import { Banner, Button, Input, Modal } from "@/components/ui";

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
    title: "Web（含独立服务端）",
    hint: "启用 Profiler 时同时打包 profiler-client.js 与 falx-web-server WebSocket 中转。",
  },
  {
    id: "dx12",
    title: "Windows DX12",
    hint: "Windows x64 可执行程序，使用 DirectX 12。",
  },
  {
    id: "vulkan",
    title: "PC Vulkan",
    hint: "Windows x64 可执行程序，需要支持 Vulkan 的显卡。",
  },
  {
    id: "android",
    title: "Android APK (Vulkan)",
    hint: "Android ARM64 安装包。使用云资源或启用 Profiler 时会声明网络权限。",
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
  const [cloud, setCloud] = useState(false);
  const [built, setBuilt] = useState("");
  const [building, setBuilding] = useState(false);

  const buildResources = async () => {
    setBuilding(true);
    setBusy(true);
    setError("");
    setBuilt("");
    try {
      const response = await fetch(`/api/build-cloud/${platform}`, {
        method: "POST",
        credentials: "same-origin",
      });
      const path = await response.text();
      if (!response.ok) throw new Error(path || `构建失败 HTTP ${response.status}`);
      setBuilt(`${platform.toUpperCase()} 云资源已更新到 ${path}`);
    } catch (err) {
      setError((err as Error).message);
    } finally {
      setBusy(false);
      setBuilding(false);
    }
  };

  const [server, setServer] = useState(() => {
    const { protocol, hostname, origin } = window.location;
    return protocol === "http:" && /^(localhost|\d+\.\d+\.\d+\.\d+)$/.test(hostname) && hostname !== "0.0.0.0"
      ? origin
      : "";
  });
  const [error, setError] = useState("");
  const loopback = /^(?:http:\/\/)?(?:localhost|127\.\d+\.\d+\.\d+)(?::|$)/.test(server.trim());

  const selected = PLATFORMS.find((p) => p.id === platform) || PLATFORMS[0];
  const clampedPort = Math.max(1024, Math.min(65535, Math.floor(profilerPort || 9100)));

  const handleConfirm = async () => {
    setError("");
    setBusy(true);
    try {
      await onExport(platform, {
        profiler: profilerEnabled,
        profilerPort: clampedPort,
        cloudServer: cloud ? server.trim() : undefined,
      });
      onClose();
    } catch (err) {
      setError((err as Error).message);
    } finally {
      setBusy(false);
    }
  };

  return (
    <Modal
      open={open}
      id="export-config-dialog"
      title="目标平台导出配置"
      icon="download"
      aria-label="导出构建配置"
      dismissible={!busy}
      onClose={onClose}
      footer={
        <>
          <span className="modal-footer-hint">Esc 关闭</span>
          <Button variant="ghost" disabled={busy} onClick={onClose}>
            取消
          </Button>
          <Button
            id="export-dialog-confirm"
            variant="primary"
            disabled={busy || (cloud && !server.trim())}
            onClick={() => void handleConfirm()}
          >
            {busy && !building ? "正在导出…" : "开始导出"}
          </Button>
        </>
      }
    >
      <label className="modal-field">
        <span className="modal-field-label">目标平台</span>
        <select
          id="export-dialog-platform"
          value={platform}
          disabled={busy}
          onChange={(ev) => {
            setBuilt("");
            setError("");
            setPlatform(ev.target.value as ExportPlatform);
          }}
        >
          {PLATFORMS.map((p) => (
            <option key={p.id} value={p.id}>
              {p.title}
            </option>
          ))}
        </select>
      </label>

      <div className="export-platform-hint">{selected.hint}</div>

      <label className="modal-field">
        <span className="modal-field-label">资源方式</span>
        <select
          id="export-dialog-mode"
          value={cloud ? "cloud" : "full"}
          disabled={busy}
          onChange={(ev) => {
            setCloud(ev.target.value === "cloud");
            setError("");
          }}
        >
          <option value="full">完整包 · 包含全部资源</option>
          <option value="cloud">云包 · 按需下载并缓存</option>
        </select>
      </label>

      {cloud && (
        <div className="export-profiler-box">
          <label className="modal-field">
            <span className="modal-field-label">资源服务器</span>
            <Input
              id="export-dialog-server"
              type="text"
              spellCheck={false}
              autoComplete="off"
              value={server}
              placeholder="http://192.168.1.100:8810"
              disabled={busy}
              onChange={(ev) => {
                setServer(ev.target.value);
                setError("");
              }}
            />
          </label>
          <div className="export-platform-hint">
            可填编辑器或只读部署服务的内网地址，出包后固定。启动时检查版本，资源按需下载。
          </div>
          <div className="export-platform-hint">
            导出会生成启动器和工程内的 .falx/deploy 目录。后续可单独构建云资源，部署到其他机器时需自行复制目录。
          </div>
          {platform === "android" && (
            <div className="export-risk-warning">云包会加载签名的原生玩法模块，仅用于内部分发。</div>
          )}
          <div>
            <Button
              variant="ghost"
              id="export-dialog-build-cloud"
              disabled={busy}
              onClick={() => void buildResources()}
            >
              {building ? "正在构建云资源…" : "构建云资源"}
            </Button>
            {built && (
              <Banner tone="ok" role="status">
                {built}
              </Banner>
            )}
          </div>
          {loopback && (
            <div className="export-risk-warning" role="status">
              回环地址指向
              {platform === "web" ? "运行随包服务的电脑" : platform === "android" ? "手机或平板自身" : "玩家电脑"}
              。跨设备请填写服务器的局域网 IP。
            </div>
          )}
        </div>
      )}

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
              <span className="modal-field-label">默认监听控制端口</span>
              <Input
                id="export-dialog-port"
                type="number"
                mono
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

      {error && (
        <Banner tone="error" role="alert">
          {error}
        </Banner>
      )}
    </Modal>
  );
};
