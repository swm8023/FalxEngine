import React, { useEffect, useMemo, useRef, useState } from "react";
import { Icon, type IconName } from "@/components/Icon";
import { Popover } from "@/components/ui/Popover";
import { useEditorStore } from "@/core/editorStore";
import { useConsoleStore } from "@/core/consoleStore";
import { toast } from "@/core/toastStore";
import { thumbnailPipeline } from "@/core/thumbnailPipeline";
import { KIND_STYLE, type AssetRecord } from "@/core/types";

export interface AssetRefInputProps {
  id?: string;
  label?: string;
  value: string | null | undefined;
  assetKind?: string;
  /** Optional texture dimension filter (`d2` | `d2_array` | `cube` | `d3`) when `assetKind === "Texture"`. */
  textureDim?: "d2" | "d2_array" | "cube" | "d3";
  nullable?: boolean;
  disabled?: boolean;
  emptyLabel?: string;
  /** Optional custom formatting for embedded/builtin labels (e.g. inside Model Inspector). */
  ownerSourceFile?: string;
  onChange: (uid: string | null) => void;
  extraActions?: React.ReactNode;
}

function iconForKind(kind?: string): IconName {
  switch (kind) {
    case "Mesh": return "cube";
    case "Material": return "circle";
    case "Texture": return "grid";
    case "Ibl": return "globe";
    case "AnimationGraph":
    case "AnimationClip": return "film";
    case "UiLayout": return "layout";
    case "Behavior": return "code";
    case "ShaderLibrary": return "sparkles";
    default: return "link";
  }
}

function shortAssetName(asset: AssetRecord, ownerSourceFile?: string): string {
  if (asset.builtin && asset.packagePath === "/engine/materials/default") return "引擎默认材质";
  if (asset.subName) {
    return ownerSourceFile && asset.sourceFile === ownerSourceFile
      ? `内嵌 · ${asset.subName}`
      : `内嵌 · ${asset.subName}`;
  }
  return asset.packagePath.split("/").at(-1) || asset.packagePath;
}

const MiniThumb: React.FC<{ asset: AssetRecord }> = ({ asset }) => {
  const bridge = useEditorStore((s) => s.bridge);
  const tile = useRef<HTMLSpanElement>(null);
  const [url, setUrl] = useState<string | null>(() => thumbnailPipeline.getCachedSync(asset)?.url ?? null);

  useEffect(() => {
    const cached = thumbnailPipeline.getCachedSync(asset)?.url ?? null;
    setUrl(cached);
    if (cached || !bridge) return;
    const ac = new AbortController();
    const observer = new IntersectionObserver((entries) => {
      if (ac.signal.aborted || !entries.some((e) => e.isIntersecting)) return;
      observer.disconnect();
      void thumbnailPipeline.resolve(asset, bridge, ac.signal).then((res) => {
        if (res && !ac.signal.aborted) setUrl(res.url);
      });
    });
    if (tile.current) observer.observe(tile.current);
    return () => {
      observer.disconnect();
      ac.abort();
    };
  }, [asset.uid, asset.contentHash, bridge]);

  const style = KIND_STYLE[asset.kind] || { color: "var(--text-muted)", label: asset.kind };
  return (
    <span ref={tile} className="asset-ref-thumb">
      {url ? (
        <img src={url} alt="" />
      ) : (
        <Icon name={iconForKind(asset.kind)} size="sm" style={{ color: style.color }} />
      )}
      <span className="asset-ref-thumb-bar" style={{ background: style.color }} />
    </span>
  );
};

export const AssetRefInput: React.FC<AssetRefInputProps> = ({
  id,
  label,
  value,
  assetKind = "",
  textureDim,
  nullable = false,
  disabled = false,
  emptyLabel = "未指定资产",
  ownerSourceFile,
  onChange,
  extraActions,
}) => {
  const { snapshot, openAssetTab, revealAssetInBrowser, bridge, syncFromBridge } = useEditorStore();
  const pushLog = useConsoleStore((s) => s.push);
  const [open, setOpen] = useState(false);
  const [query, setQuery] = useState("");
  const [activeIdx, setActiveIdx] = useState(0);
  const [dragState, setDragState] = useState<"none" | "valid" | "invalid">("none");
  const slotRef = useRef<HTMLDivElement | null>(null);
  const triggerInfoRef = useRef<HTMLDivElement | null>(null);
  const searchRef = useRef<HTMLInputElement | null>(null);
  const itemRefs = useRef<Array<HTMLButtonElement | null>>([]);

  const remoteSearch = assetKind ? "" : query.trim();
  useEffect(() => {
    if (!open || !bridge?.queryAssets || (!assetKind && !remoteSearch)) return;
    let live = true;
    const timer = window.setTimeout(() => {
      void bridge
        .queryAssets!("", remoteSearch, assetKind || "all")
        .then(() => {
          if (live) syncFromBridge();
        })
        .catch((err) => {
          if (live) pushLog(err.message, "error");
        });
    }, remoteSearch ? 180 : 0);
    return () => {
      live = false;
      window.clearTimeout(timer);
    };
  }, [open, assetKind, remoteSearch, bridge, syncFromBridge, pushLog]);

  const select = async (nextUid: string) => {
    try {
      if (assetKind === "Behavior" || assetKind === "Mesh") {
        await bridge?.readAssetDocument?.(nextUid);
        syncFromBridge();
      }
      onChange(nextUid);
    } catch (err) {
      pushLog((err as Error).message, "error");
    }
  };

  const uid = value || "";
  const currentAsset = useMemo(
    () => (uid ? snapshot.assets.find((a) => a.uid === uid) ?? null : null),
    [snapshot.assets, uid]
  );
  const broken = Boolean(uid) && !currentAsset;

  const candidates = useMemo(() => {
    const list = snapshot.assets.filter((a) => {
      if (assetKind && a.kind !== assetKind) return false;
      if (assetKind === "Texture" && textureDim) {
        const actualDim = a.textureDim ?? "d2";
        if (actualDim !== textureDim) return false;
      }
      return true;
    });
    const q = query.trim().toLowerCase();
    if (!q) return list;
    return list.filter(
      (a) =>
        a.packagePath.toLowerCase().includes(q) ||
        a.uid.toLowerCase().includes(q) ||
        (a.subName ?? "").toLowerCase().includes(q) ||
        a.sourceFile.toLowerCase().includes(q)
    );
  }, [snapshot.assets, assetKind, textureDim, query]);

  const totalItems = (nullable ? 1 : 0) + candidates.length;

  useEffect(() => {
    if (!open) {
      setQuery("");
      return;
    }
    const selIdx = candidates.findIndex((a) => a.uid === uid);
    setActiveIdx(selIdx >= 0 ? selIdx + (nullable ? 1 : 0) : 0);
    const win = slotRef.current?.ownerDocument?.defaultView ?? window;
    const raf = win.requestAnimationFrame(() => searchRef.current?.focus({ preventScroll: true }));
    return () => win.cancelAnimationFrame(raf);
  }, [open]);

  useEffect(() => {
    if (!open) return;
    if (activeIdx >= totalItems) setActiveIdx(Math.max(0, totalItems - 1));
  }, [open, totalItems, activeIdx]);

  useEffect(() => {
    if (!open || activeIdx < 0) return;
    itemRefs.current[activeIdx]?.scrollIntoView?.({ block: "nearest" });
  }, [open, activeIdx]);

  const checkDragKind = (dt: DataTransfer): "valid" | "invalid" | "none" => {
    if (!dt.types.includes("application/x-falx-asset")) return "none";
    return "valid";
  };

  const canOpenEditor =
    Boolean(currentAsset) &&
    ["Material", "Mesh", "Texture", "UiLayout", "Scene", "ShaderLibrary", "AnimationGraph"].includes(
      currentAsset!.kind
    );
  const kindStyle = KIND_STYLE[currentAsset?.kind || assetKind] || {
    color: "var(--text-muted)",
    label: assetKind || "Asset",
  };

  const commitIndex = (idx: number) => {
    if (nullable && idx === 0) {
      setOpen(false);
      onChange(null);
      return;
    }
    const item = candidates[nullable ? idx - 1 : idx];
    if (!item) return;
    setOpen(false);
    void select(item.uid);
  };

  const handlePopKeyDown = (ev: React.KeyboardEvent) => {
    if (!totalItems) return;
    if (ev.key === "ArrowDown") {
      ev.preventDefault();
      setActiveIdx((i) => (i + 1) % totalItems);
    } else if (ev.key === "ArrowUp") {
      ev.preventDefault();
      setActiveIdx((i) => (i - 1 + totalItems) % totalItems);
    } else if (ev.key === "Enter") {
      ev.preventDefault();
      commitIndex(activeIdx);
    }
  };

  return (
    <>
      <div
        ref={slotRef}
        id={id}
        data-asset-uid={uid}
        data-asset-kind={assetKind}
        className={`asset-ref-slot${
          dragState === "valid"
            ? " drag-valid"
            : dragState === "invalid"
            ? " drag-invalid"
            : broken
            ? " broken"
            : ""
        }`}
        onDragOver={(ev) => {
          if (disabled) return;
          const st = checkDragKind(ev.dataTransfer);
          if (st !== "none") {
            ev.preventDefault();
            ev.dataTransfer.dropEffect = "link";
            setDragState(st);
          }
        }}
        onDragLeave={() => setDragState("none")}
        onDrop={(ev) => {
          setDragState("none");
          if (disabled) return;
          const raw = ev.dataTransfer.getData("application/x-falx-asset");
          if (!raw) return;
          ev.preventDefault();
          try {
            const payload = JSON.parse(raw) as { uid?: string; kind?: string; packagePath?: string };
            if (!payload.uid) return;
            if (assetKind && payload.kind && payload.kind !== assetKind) {
              const msg = `资产类型不匹配：需要 ${assetKind}，拖入的是 ${payload.kind}`;
              pushLog(msg, "warn");
              toast.warn(msg);
              return;
            }
            if (assetKind === "Texture" && textureDim) {
              const dragged = snapshot.assets.find((a) => a.uid === payload.uid);
              const actualDim = dragged?.textureDim ?? "d2";
              if (dragged && actualDim !== textureDim) {
                const msg = `贴图维度不匹配：槽位需要 ${textureDim.toUpperCase()}，拖入的是 ${actualDim.toUpperCase()}`;
                pushLog(msg, "warn");
                toast.warn(msg);
                return;
              }
            }
            void select(payload.uid);
          } catch {
            // ignore malformed drag payload
          }
        }}
      >
        {currentAsset ? (
          <MiniThumb asset={currentAsset} />
        ) : (
          <span className="asset-ref-thumb">
            <Icon
              name={broken ? "warning" : iconForKind(assetKind)}
              size="sm"
              style={{ color: broken ? "var(--warn)" : kindStyle.color, opacity: broken ? 1 : 0.7 }}
            />
            <span
              className="asset-ref-thumb-bar"
              style={{ background: broken ? "var(--warn)" : kindStyle.color }}
            />
          </span>
        )}

        <div
          ref={triggerInfoRef}
          className="asset-ref-info"
          role="button"
          tabIndex={disabled ? -1 : 0}
          aria-label={label ? `选择 ${label}` : "选择资产"}
          title={
            currentAsset
              ? `${currentAsset.packagePath}\n拖拽资源浏览器资产到此处可快速替换`
              : broken
              ? `资产引用失效：${uid}`
              : `点击选择${kindStyle.label}，或从资源浏览器拖入`
          }
          onClick={() => !disabled && setOpen((v) => !v)}
          onDoubleClick={() => currentAsset && canOpenEditor && openAssetTab(currentAsset)}
          onKeyDown={(e) => {
            if (!disabled && (e.key === "Enter" || e.key === " ")) {
              e.preventDefault();
              setOpen((v) => !v);
            }
          }}
        >
          <span className={`asset-ref-name${!currentAsset && !broken ? " empty" : ""}`}>
            {currentAsset
              ? shortAssetName(currentAsset, ownerSourceFile)
              : broken
              ? `引用缺失 · ${uid.slice(0, 8)}…`
              : emptyLabel}
          </span>
          <span className="asset-ref-sub">
            {currentAsset
              ? currentAsset.packagePath
              : broken
              ? uid
              : assetKind
              ? `${kindStyle.label} · 可拖放`
              : "拖放或点击选择"}
          </span>
        </div>

        <div className="asset-ref-actions">
          {extraActions}
          <button
            type="button"
            className="asset-ref-icon-btn"
            disabled={disabled}
            title="选择资产"
            aria-label={label ? `搜索选择 ${label}` : "搜索选择资产"}
            onClick={() => setOpen((v) => !v)}
          >
            <Icon name="search" size="sm" />
          </button>
          {currentAsset && !currentAsset.builtin && (
            <button
              type="button"
              className="asset-ref-icon-btn"
              title="在资源浏览器中定位"
              aria-label="在资源浏览器中定位"
              onClick={() => revealAssetInBrowser(currentAsset.uid)}
            >
              <Icon name="locate" size="sm" />
            </button>
          )}
          {currentAsset && canOpenEditor && (
            <button
              type="button"
              className="asset-ref-icon-btn"
              title={`打开${kindStyle.label}编辑器`}
              aria-label={`打开${kindStyle.label}编辑器`}
              onClick={() => openAssetTab(currentAsset)}
            >
              <Icon name="externalLink" size="sm" />
            </button>
          )}
          {nullable && uid && !disabled && (
            <button
              type="button"
              className="asset-ref-icon-btn"
              title="清除 / 恢复默认"
              aria-label="清除引用"
              onClick={() => onChange(null)}
            >
              <Icon name="close" size="sm" />
            </button>
          )}
        </div>
      </div>

      <Popover
        open={open}
        onClose={(reason) => {
          setOpen(false);
          if (reason === "escape") {
            triggerInfoRef.current?.focus({ preventScroll: true });
          }
        }}
        anchorEl={slotRef.current}
        placement="bottom-end"
        matchAnchorWidth
        className="prop-popover asset-ref-popover"
        role="dialog"
        aria-label={label ? `选择 ${label}` : "选择资产"}
        onKeyDown={handlePopKeyDown}
      >
        <div className="search-wrap">
          <Icon name="search" size="sm" />
          <input
            ref={searchRef}
            type="search"
            placeholder={`搜索 ${kindStyle.label} 路径或名称…`}
            value={query}
            onChange={(e) => {
              setQuery(e.target.value);
              setActiveIdx(0);
            }}
          />
        </div>
        <div className="prop-picker-list">
          {nullable && (
            <button
              ref={(el) => {
                itemRefs.current[0] = el;
              }}
              type="button"
              className={`prop-picker-item${!uid ? " active" : ""}${activeIdx === 0 ? " is-highlighted" : ""}`}
              onMouseEnter={() => setActiveIdx(0)}
              onClick={() => commitIndex(0)}
            >
              <Icon name="close" size="sm" style={{ color: "var(--text-muted)" }} />
              <span className="prop-picker-label" style={{ color: "var(--text-secondary)" }}>
                {emptyLabel}
              </span>
              {!uid && <Icon name="check" size="sm" />}
            </button>
          )}
          {candidates.length === 0 ? (
            <div className="fx-select-empty">
              {assetKind === "Texture" && textureDim === "d2_array"
                ? "没有匹配的 D2_ARRAY 贴图（可在贴图 .meta 中设置 array_layers ≥ 2）"
                : `没有匹配的 ${kindStyle.label}${textureDim ? ` (${textureDim.toUpperCase()})` : ""} 资产`}
            </div>
          ) : (
            candidates.map((a, i) => {
              const listIdx = nullable ? i + 1 : i;
              const active = a.uid === uid;
              return (
                <button
                  key={a.uid}
                  ref={(el) => {
                    itemRefs.current[listIdx] = el;
                  }}
                  type="button"
                  data-asset-option={a.uid}
                  className={`prop-picker-item${active ? " active" : ""}${
                    listIdx === activeIdx ? " is-highlighted" : ""
                  }`}
                  onMouseEnter={() => setActiveIdx(listIdx)}
                  onClick={() => commitIndex(listIdx)}
                >
                  <MiniThumb asset={a} />
                  <span className="add-comp-item-main">
                    <span className="prop-picker-title">
                      {shortAssetName(a, ownerSourceFile)}
                      {a.textureDim === "d2_array" ? " [2D Array]" : a.textureDim === "cube" ? " [Cube]" : ""}
                    </span>
                    <span className="add-comp-item-desc">{a.packagePath}</span>
                  </span>
                  {active && <Icon name="check" size="sm" />}
                </button>
              );
            })
          )}
        </div>
      </Popover>
    </>
  );
};
