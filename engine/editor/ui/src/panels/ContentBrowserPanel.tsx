import React, { useEffect, useLayoutEffect, useMemo, useRef, useState } from "react";
import { Icon } from "@/components/Icon";
import { Splitter } from "@/components/Splitter";
import { Dropdown } from "@/components/Dropdown";
import { useContextMenuStore } from "@/components/ContextMenu";
import { EmptyState } from "@/components/ui";
import { useShallow } from "zustand/react/shallow";
import { useEditorStore } from "@/core/editorStore";
import { DEFAULT_WORKBENCH_LAYOUT, useWorkbenchStore } from "@/core/workbenchStore";
import { useConsoleStore } from "@/core/consoleStore";
import { confirmDialog, promptDialog } from "@/core/dialogStore";
import { toast } from "@/core/toastStore";
import { thumbnailPipeline, type ThumbnailResult } from "@/core/thumbnailPipeline";
import { KIND_STYLE, type AssetRecord } from "@/core/types";
import { createVolume } from "./volume/workspace";

type AssetRow = { asset: AssetRecord; clipGroup?: number };

// Keep the scroll extent when rows leave the DOM. Expanded models start a
// full-width row, with a second grid inside the bordered section.
function useAssetWindow(
  ref: React.RefObject<HTMLDivElement | null>, groups: AssetRow[][], grid: boolean, size: number
) {
  const [view, setView] = useState({ width: 0, height: 0, top: 0 });
  useLayoutEffect(() => {
    const el = ref.current!;
    let frame = 0;
    const measure = () => {
      frame = 0;
      const padding = parseFloat(getComputedStyle(el).paddingLeft);
      const width = el.clientWidth - padding * 2, height = el.clientHeight, top = el.scrollTop;
      setView(old => old.width === width && old.height === height && old.top === top
        ? old : { width, height, top });
    };
    const scroll = () => { if (!frame) frame = requestAnimationFrame(measure); };
    const resize = new ResizeObserver(measure);
    resize.observe(el);
    el.addEventListener("scroll", scroll);
    measure();
    return () => {
      cancelAnimationFrame(frame);
      resize.disconnect();
      el.removeEventListener("scroll", scroll);
    };
  }, [ref]);

  const rows = useMemo(() => {
    const entries = grid ? groups : groups.flat().map(row => [row]);
    const offsets = [0];
    const gap = 9;
    const columns = (width: number) => Math.max(1, Math.floor((width + gap) / (size + gap)));
    const count = grid ? columns(view.width) : 1;
    // The square thumbnail scales with the column. The text below has a
    // fixed height in CSS. An expanded model has a 26px heading and 9px inset.
    const stride = (width: number, n: number, caption: number) =>
      Math.max(size, (width + gap) / n - gap) + caption + gap;
    const normal = grid ? stride(view.width, count, 42) : 34;
    const inner = columns(view.width - 18);
    const nested = stride(view.width - 18, inner, 28);
    const lines = [0];
    for (let i = 0; i < entries.length;) {
      const group = entries[i];
      const start = i++;
      let height = normal;
      if (group.length > 1) {
        height = 44 + Math.ceil(group.length / inner) * nested;
      } else {
        while (i - start < count && entries[i]?.length === 1) i++;
      }
      lines.push(i);
      offsets.push(offsets.at(-1)! + height);
    }
    return { entries, lines, offsets, inner, nested };
  }, [groups, grid, view.width, size]);

  const { entries, lines, offsets, inner, nested } = rows;
  const extent = offsets.at(-1)!;
  const top = Math.min(view.top, Math.max(0, extent - view.height));
  const lo = top - 220, hi = top + view.height + 220;
  let start = 0, end = lines.length - 1;
  if (entries.length > 48) {
    while (start + 1 < end && offsets[start + 1] < lo) start++;
    while (end > start + 1 && offsets[end - 1] > hi) end--;
  }
  const groupsInView = entries.slice(lines[start], lines[end]);
  const nestedWindow = (group: AssetRow[]) => {
    const y = offsets[lines.indexOf(entries.indexOf(group))] + 35;
    const total = Math.ceil(group.length / inner);
    const first = group.length <= 48 ? 0 : Math.min(total - 1, Math.max(0, Math.floor((lo - y) / nested)));
    const last = group.length <= 48 ? total : Math.max(first + 1, Math.min(total, Math.ceil((hi - y) / nested)));
    return {
      style: { paddingTop: 8 + first * nested, paddingBottom: 8 + (total - last) * nested },
      items: group.slice(first * inner, last * inner),
    };
  };
  return { groupsInView, before: offsets[start], after: extent - offsets[end], nestedWindow };
}

const embeddedTypes: Record<string, string> = {
  Mesh: "网格", Material: "材质", Texture: "贴图", AnimationClip: "动作",
};

const sourceName = (asset: AssetRecord) => asset.sourceFile.split("/").at(-1);

const thumbVisibilityCallbacks = new WeakMap<Element, (visible: boolean) => void>();
let sharedThumbObserver: IntersectionObserver | null = null;

function getSharedThumbObserver(): IntersectionObserver {
  if (!sharedThumbObserver) {
    sharedThumbObserver = new IntersectionObserver((entries) => {
      for (const entry of entries) {
        thumbVisibilityCallbacks.get(entry.target)?.(entry.isIntersecting);
      }
    });
  }
  return sharedThumbObserver;
}

const AssetThumbnail: React.FC<{ asset: AssetRecord; mini?: boolean; model?: boolean }> = ({ asset, mini = false, model }) => {
  const bridge = useEditorStore((s) => s.bridge);
  const projectEpoch = useEditorStore((s) => s.projectEpoch);
  const box = useRef<HTMLSpanElement>(null);
  const [thumb, setThumb] = useState<ThumbnailResult | undefined>(() =>
    thumbnailPipeline.getCachedSync(asset)
  );

  useEffect(() => {
    const el = box.current;
    if (!bridge || !el) return;
    // Browser image lazy loading cannot defer the fetch that creates our blob URL.
    let request: AbortController | undefined;
    let timer: ReturnType<typeof setTimeout>;
    const cancel = () => {
      clearTimeout(timer);
      request?.abort();
    };
    const observer = getSharedThumbObserver();
    thumbVisibilityCallbacks.set(el, (isIntersecting) => {
      cancel();
      if (!isIntersecting) return;
      const cached = thumbnailPipeline.getCachedSync(asset);
      setThumb(cached);
      if (!cached) {
        // A cancelled HTTP read may still produce a cold PNG on the server.
        // Let fast scrolling pass a tile before admitting that work.
        timer = setTimeout(() => {
          request = new AbortController();
          const { signal } = request;
          void thumbnailPipeline.resolve(asset, bridge, signal).then((res) => {
            if (res && !signal.aborted) setThumb(res);
          });
        }, 80);
      }
    });
    observer.observe(el);
    return () => {
      cancel();
      thumbVisibilityCallbacks.delete(el);
      observer.unobserve(el);
    };
  }, [asset.uid, asset.contentHash, bridge, projectEpoch, mini]);

  if (mini) {
    return (
      <span ref={box} className="list-mini-thumb">
        {thumb && <img src={thumb.url} alt="" loading="lazy" />}
      </span>
    );
  }

  const style = KIND_STYLE[asset.kind] || { color: "#94a3b8", label: asset.kind };
  return (
    <span ref={box} className="asset-thumb-box" style={{ "--kind-color": style.color } as React.CSSProperties}>
      {thumb && <img src={thumb.url} alt={asset.packagePath} loading="lazy" />}
      <span className="thumb-badge">
        {model ? "主模型" : asset.subName ? "内嵌" + (embeddedTypes[asset.kind] ?? style.label) : style.label}
      </span>
      {thumb?.source === "cache" && (
        <span className="thumb-cache-dot" data-cache-hit="true" title={`命中 ${thumb.cachePath}`}>
          .falx
        </span>
      )}
    </span>
  );
};

export const ContentBrowserPanel: React.FC = () => {
  const {
    bridge,
    snapshot,
    selectedAssetUid,
    currentFolder,
    emptyFolders,
    selectAsset,
    openAssetTab,
    setCurrentFolder,
    addEmptyFolder,
    syncFromBridge,
  } = useEditorStore(
    useShallow((s) => ({
      bridge: s.bridge,
      snapshot: s.snapshot,
      selectedAssetUid: s.selectedAssetUid,
      currentFolder: s.currentFolder,
      emptyFolders: s.emptyFolders,
      selectAsset: s.selectAsset,
      openAssetTab: s.openAssetTab,
      setCurrentFolder: s.setCurrentFolder,
      addEmptyFolder: s.addEmptyFolder,
      syncFromBridge: s.syncFromBridge,
    }))
  );

  const {
    cbFoldersWidth,
    cbViewMode,
    cbThumbSize,
    setSize,
    setCbViewMode,
    setCbThumbSize,
  } = useWorkbenchStore();

  const pushLog = useConsoleStore((s) => s.push);
  const showContextMenu = useContextMenuStore((s) => s.show);
  const importInputRef = useRef<HTMLInputElement>(null);

  const projectEpoch = useEditorStore((s) => s.projectEpoch);
  const revealAssetRequest = useEditorStore((s) => s.revealAssetRequest);
  const [expanded, setExpanded] = useState<Set<string>>(new Set());
  useEffect(() => setExpanded(new Set()), [projectEpoch]);
  const [search, setSearch] = useState("");
  const [kindFilter, setKindFilter] = useState("all");
  const [folderCounts, setFolderCounts] = useState<Record<string, number>>({});
  const ready = useEditorStore(s => s.ready);
  const newAnimationGraph = useEditorStore(s => s.newAnimationGraph);
  const canCreateGraph = useEditorStore(s => !!s.bridge?.animationGraph && !s.isReadOnly && s.playStatus === "editing");
  const canCreateVolume = useEditorStore(s => !!s.bridge?.volume && !s.isReadOnly && s.playStatus === "editing")
    && (currentFolder === "/assets" || currentFolder.startsWith("/assets/"));
  useEffect(() => {
    if (!ready || !bridge?.queryAssets) return;
    let live = true;
    const timer = window.setTimeout(() => {
      void bridge.queryAssets!(currentFolder, search, kindFilter).then(folders => {
        if (!live) return;
        setFolderCounts(folders);
        syncFromBridge();
      }).catch(err => {
        if (live) pushLog(`读取资产目录失败 · ${err.message}`, "error");
      });
    }, search ? 180 : 0);
    return () => { live = false; window.clearTimeout(timer); };
  }, [bridge, ready, currentFolder, search, kindFilter, projectEpoch, pushLog, syncFromBridge]);
  const [collapsedFolders, setCollapsedFolders] = useState<Set<string>>(() => new Set());
  const [dragFolder, setDragFolder] = useState<string | null>(null);
  const [fileDragOver, setFileDragOver] = useState(false);

  useEffect(() => {
    if (!revealAssetRequest) return;
    const asset = snapshot.assets.find((a) => a.uid === revealAssetRequest.uid);
    if (!asset) return;
    setSearch("");
    setKindFilter("all");
    if (asset.subName) {
      const owner = snapshot.assets.find((a) => !a.subName && a.sourceFile === asset.sourceFile);
      if (owner) {
        setExpanded((prev) => {
          const next = new Set(prev);
          next.add(owner.uid);
          if (asset.kind === "AnimationClip") next.add(owner.uid + ":clips");
          return next;
        });
      }
    }
    let timer = 0;
    const frame = requestAnimationFrame(() => {
      const el = contentRef.current?.querySelector(`[data-uid="${CSS.escape(asset.uid)}"]`) as HTMLElement | null;
      if (!el) return;
      el.scrollIntoView({ block: "center", behavior: "smooth" });
      el.classList.remove("cb-reveal-flash");
      void el.offsetWidth;
      el.classList.add("cb-reveal-flash");
      timer = window.setTimeout(() => el.classList.remove("cb-reveal-flash"), 1500);
    });
    return () => {
      cancelAnimationFrame(frame);
      window.clearTimeout(timer);
    };
  }, [revealAssetRequest, snapshot.assets]);

  const allAssets = useMemo(
    () => (snapshot.assets || []).filter((a) => !a.builtin),
    [snapshot.assets]
  );

  const folders = useMemo(() => {
    const set = new Set<string>(["/assets", ...emptyFolders, ...Object.keys(folderCounts)]);
    for (const a of allAssets) {
      if (a.subName) continue;
      const parts = a.packagePath.split("/").slice(1, -1);
      let acc = "";
      for (const p of parts) {
        acc += "/" + p;
        set.add(acc);
      }
    }
    return Array.from(set).sort();
  }, [allAssets, emptyFolders, folderCounts]);

  const effectiveFolder = folders.includes(currentFolder) ? currentFolder : "/assets";

  const childrenByFolder = useMemo(() => {
    const map = new Map<string, string[]>();
    for (const f of folders) {
      const parent = f === "/assets" || f === "/gameplay" ? "" : f.slice(0, f.lastIndexOf("/")) || "/assets";
      const list = map.get(parent);
      if (list) list.push(f);
      else map.set(parent, [f]);
    }
    return map;
  }, [folders]);

  const children = useMemo(() => {
    const groups = new Map<string, AssetRecord[]>();
    for (const a of allAssets) {
      if (!a.subName) continue;
      const group = groups.get(a.sourceFile) ?? [];
      group.push(a);
      groups.set(a.sourceFile, group);
    }
    const kinds = ["Mesh", "Material", "Texture", "AnimationClip"];
    for (const group of groups.values()) {
      group.sort((a, b) => kinds.indexOf(a.kind) - kinds.indexOf(b.kind)
        || a.packagePath.localeCompare(b.packagePath, undefined, { numeric: true }));
    }
    return groups;
  }, [allAssets]);

  const filtering = !!search.trim() || kindFilter !== "all";
  const visibleGroups = useMemo(() => {
    const q = search.trim().toLowerCase();
    const groups: AssetRow[][] = [];
    for (const a of allAssets) {
      if (kindFilter !== "all" && a.kind !== kindFilter) continue;
      if (q ? !a.packagePath.toLowerCase().includes(q) && !a.uid.toLowerCase().includes(q)
            : !a.packagePath.startsWith(effectiveFolder + "/")) continue;
      if (!filtering && (a.subName || a.packagePath.slice(0, a.packagePath.lastIndexOf("/")) !== effectiveFolder)) continue;
      const rows: AssetRow[] = [{ asset: a }];
      groups.push(rows);
      if (filtering || !expanded.has(a.uid)) continue;
      const group = children.get(a.sourceFile) ?? [];
      const clips = group.filter((sub) => sub.kind === "AnimationClip");
      for (const asset of group) {
        if (asset.kind !== "AnimationClip") rows.push({ asset });
      }
      if (clips.length > 8) rows.push({ asset: a, clipGroup: clips.length });
      if (clips.length <= 8 || expanded.has(a.uid + ":clips")) {
        for (const asset of clips) rows.push({ asset });
      }
    }
    return groups;
  }, [allAssets, effectiveFolder, search, kindFilter, expanded, children, filtering]);

  // An expanded group occupies a new row. Keep its heading (or the collapsed card) in view.
  const contentRef = useRef<HTMLDivElement>(null);
  const { groupsInView, before, after, nestedWindow } = useAssetWindow(
    contentRef, visibleGroups, cbViewMode === "grid", cbThumbSize
  );
  useLayoutEffect(() => {
    if (contentRef.current) contentRef.current.scrollTop = 0;
  }, [effectiveFolder, search, kindFilter, cbViewMode]);
  const toggledModel = useRef<string | null>(null);
  useLayoutEffect(() => {
    const uid = toggledModel.current;
    toggledModel.current = null;
    if (!uid) return;
    const card = contentRef.current?.querySelector('[data-uid="' + CSS.escape(uid) + '"]');
    const heading = card?.closest(".cb-model-group")?.querySelector(".cb-model-heading");
    (heading ?? card)?.scrollIntoView({ block: heading ? "start" : "nearest" });
  }, [expanded]);

  const toggleGroup = (uid: string, clips = false) => {
    if (!clips) toggledModel.current = uid;
    const key = clips ? uid + ":clips" : uid;
    setExpanded((prev) => {
      const next = new Set(prev);
      if (next.has(key)) next.delete(key);
      else next.add(key);
      return next;
    });
  };

  const disclosure = (asset: AssetRecord, clipGroup?: number) => {
    if (filtering || asset.subName) return null;
    const count = clipGroup ?? children.get(asset.sourceFile)?.length;
    if (!count) return null;
    const key = asset.uid + (clipGroup ? ":clips" : "");
    const open = expanded.has(key);
    const label = (open ? "收起" : "展开") + (clipGroup ? "动作" : "内嵌资源") + " (" + count + ")";
    return (
      <button type="button" className={clipGroup ? "cb-clip-group" : "cb-disclosure"}
        aria-expanded={open} title={label} aria-label={label}
        onDoubleClick={(e) => e.stopPropagation()}
        onClick={(e) => {
          e.stopPropagation();
          toggleGroup(asset.uid, !!clipGroup);
        }}>
        <Icon name={open ? "chevronDown" : "chevronRight"} size="sm" />
        {clipGroup ? "动作 " + count : null}
      </button>
    );
  };

  const importFiles = async (files: FileList | File[]) => {
    if (!bridge) return;
    const relFolder = effectiveFolder.replace(/^\//, "");
    let okCount = 0;
    for (const file of Array.from(files)) {
      try {
        const buf = new Uint8Array(await file.arrayBuffer());
        const uid = await bridge.importAsset(relFolder, file.name, buf);
        pushLog(`已导入资产 ${file.name} (${uid.slice(0, 8)}…)`, "info");
        okCount += 1;
      } catch (err) {
        const msg = `导入失败 ${file.name}: ${(err as Error).message}`;
        pushLog(msg, "error");
        toast.error(msg);
      }
    }
    if (okCount > 0) {
      toast.ok(okCount === 1 ? "已导入 1 个资产" : `已导入 ${okCount} 个资产`);
    }
    syncFromBridge();
  };

  const createMaterial = async () => {
    if (!bridge) return;
    const name = await promptDialog({
      title: "新建材质",
      label: "材质名称",
      defaultValue: "new_material",
      placeholder: "输入材质名称",
      validate: (v) => (v.trim() ? null : "名称不能为空"),
    });
    if (!name) return;
    try {
      const uid = bridge.createMaterial(effectiveFolder.replace(/^\//, ""), name.trim());
      pushLog(`已创建材质 ${name.trim()} (${uid.slice(0, 8)}…)`, "info");
      toast.ok(`已创建材质 ${name.trim()}`);
      syncFromBridge();
    } catch (err) {
      const msg = (err as Error).message;
      pushLog(msg, "error");
      toast.error(msg);
    }
  };

  const createScene = async () => {
    if (!bridge) return;
    const name = await promptDialog({
      title: "新建场景",
      label: "场景名称",
      defaultValue: "level_02",
      placeholder: "输入场景名称",
      validate: (v) => (v.trim() ? null : "名称不能为空"),
    });
    if (!name) return;
    try {
      bridge.createScene(effectiveFolder.replace(/^\//, ""), name.trim());
      pushLog(`已创建场景 ${name.trim()}`, "info");
      toast.ok(`已创建场景 ${name.trim()}`);
      syncFromBridge();
    } catch (err) {
      const msg = (err as Error).message;
      pushLog(msg, "error");
      toast.error(msg);
    }
  };

  const createFolder = async () => {
    const name = await promptDialog({
      title: "新建文件夹",
      label: "文件夹名称",
      defaultValue: "props",
      placeholder: "输入文件夹名称",
      validate: (v) => (v.trim() ? null : "文件夹名称不能为空"),
    });
    if (!name) return;
    const safe = name.trim().replace(/[\\/\s]+/g, "_");
    if (!safe) return;
    const next = `${effectiveFolder}/${safe}`;
    addEmptyFolder(next);
    pushLog(`已新建文件夹 ${next}`, "info");
    toast.ok(`已新建文件夹 ${safe}`);
  };

  const moveAssetToFolder = (uid: string, targetFolder: string) => {
    if (!bridge) return;
    const asset = allAssets.find((a) => a.uid === uid);
    if (!asset || asset.subName) return;
    const fileName = asset.sourceFile.split("/").at(-1);
    if (!fileName) return;
    const targetRel = `${targetFolder.replace(/^\//, "")}/${fileName}`;
    if (targetRel === asset.sourceFile) return;
    void (async () => {
      try {
        const newPkg = await bridge.moveAsset(uid, targetRel);
        pushLog(`已移动资产至 ${newPkg}（UID 引用保持不断链）`, "info");
        toast.ok(`已移动资产至 ${newPkg}`);
        syncFromBridge();
      } catch (err) {
        const msg = (err as Error).message;
        pushLog(msg, "error");
        toast.error(msg);
      }
    })();
  };

  const openAssetContextMenu = (ev: React.MouseEvent, asset: AssetRecord) => {
    ev.preventDefault();
    selectAsset(asset.uid);
    const items = [
      { label: "打开编辑器", onClick: () => openAssetTab(asset) },
      ...(canCreateGraph && (asset.kind === "Mesh" || asset.kind === "AnimationClip")
        ? [{ label: "基于此资产新建动画图", onClick: () => newAnimationGraph(asset) }] : []),
      ...(asset.kind === "Mesh"
        ? [
            {
              label: "放入主场景",
              onClick: async () => {
                if (!bridge) return;
                try {
                  await bridge.readAssetDocument?.(asset.uid);
                  bridge.addEntity("mesh", 0, asset.uid);
                  syncFromBridge();
                } catch (err) {
                  pushLog((err as Error).message, "error");
                }
              },
            },
          ]
        : []),
    ];
    if (!asset.builtin && !asset.subName) {
      items.push(
        { divider: true } as never,
        {
          label: "移动 / 重命名…",
          onClick: () => {
            if (!bridge) return;
            void (async () => {
              const next = await promptDialog({
                title: "移动 / 重命名资产",
                label: "输入新的工程相对路径 (assets/...)",
                defaultValue: asset.sourceFile,
                validate: (v) => (v.trim() ? null : "路径不能为空"),
              });
              if (!next || next === asset.sourceFile) return;
              try {
                const newPkg = await bridge.moveAsset(asset.uid, next.trim());
                pushLog(`已移动资产至 ${newPkg}（UID 引用保持不断链）`, "info");
                toast.ok(`已移动资产至 ${newPkg}`);
                syncFromBridge();
              } catch (err) {
                const msg = (err as Error).message;
                pushLog(msg, "error");
                toast.error(msg);
              }
            })();
          },
        },
        {
          label: "删除资产",
          danger: true,
          onClick: () => {
            if (!bridge) return;
            void (async () => {
              try {
                const refs = await bridge.deleteAsset(asset.uid, false);
                if (refs.length > 0) {
                  const ok = await confirmDialog({
                    title: "强制删除被引用资产",
                    message: "该资产仍被以下对象引用，确认强制删除？",
                    details: refs,
                    confirmLabel: "强制删除",
                    cancelLabel: "取消",
                    danger: true,
                  });
                  if (!ok) return;
                  await bridge.deleteAsset(asset.uid, true);
                }
                selectAsset(null);
                pushLog(`已删除资产 ${asset.packagePath}`, "info");
                toast.ok(`已删除资产 ${asset.packagePath}`);
                syncFromBridge();
              } catch (err) {
                const msg = (err as Error).message;
                pushLog(msg, "error");
                toast.error(msg);
              }
            })();
          },
        } as never
      );
    }
    showContextMenu(ev.clientX, ev.clientY, items, ev.currentTarget.ownerDocument);
  };

  const renderFolderTree = (path: string, depth: number): React.ReactNode[] => {
    const subs = childrenByFolder.get(path) || [];
    const isCollapsed = collapsedFolders.has(path);
    const count = folderCounts[path] ?? allAssets.filter((a) => !a.subName && a.packagePath.startsWith(path + "/")).length;

    const rows: React.ReactNode[] = [
      <div
        key={path}
        className={`folder-row${path === effectiveFolder ? " active" : ""}${
          dragFolder === path ? " drag-over" : ""
        }`}
        style={{ paddingLeft: 4 + depth * 14 }}
        data-folder={path}
        onClick={() => setCurrentFolder(path)}
        onDragOver={(ev) => {
          if (ev.dataTransfer.types.includes("application/x-falx-asset")) {
            ev.preventDefault();
            if (dragFolder !== path) setDragFolder(path);
          }
        }}
        onDragLeave={() => {
          if (dragFolder === path) setDragFolder(null);
        }}
        onDrop={(ev) => {
          ev.preventDefault();
          setDragFolder(null);
          const raw = ev.dataTransfer.getData("application/x-falx-asset");
          if (!raw) return;
          try {
            const parsed = JSON.parse(raw) as { uid: string };
            moveAssetToFolder(parsed.uid, path);
          } catch {}
        }}
      >
        <button
          type="button"
          className={`tree-caret${subs.length === 0 ? " leaf" : ""}${isCollapsed ? " collapsed" : ""}`}
          onClick={(ev) => {
            ev.stopPropagation();
            setCollapsedFolders((prev) => {
              const next = new Set(prev);
              if (next.has(path)) next.delete(path);
              else next.add(path);
              return next;
            });
          }}
        >
          <Icon name="chevronDown" size="sm" />
        </button>
        <Icon
          name="folder"
          size="sm"
          style={{ color: path === effectiveFolder ? "var(--accent-hover)" : "var(--text-muted)" }}
        />
        <span className="folder-name">{path === "/assets" ? "assets" : path.split("/").at(-1)}</span>
        <span className="folder-count">{count}</span>
      </div>,
    ];

    if (!isCollapsed) {
      for (const s of subs) rows.push(...renderFolderTree(s, depth + 1));
    }
    return rows;
  };

  const renderCard = ({ asset: a, clipGroup }: AssetRow) => {
    if (clipGroup) return <React.Fragment key={a.uid + ":clips"}>{disclosure(a, clipGroup)}</React.Fragment>;
    const shortName = a.subName || a.packagePath.split("/").at(-1) || a.uid;
    const count = !a.subName && children.get(a.sourceFile)?.length;
    return (
      <div
        key={a.uid}
        className={`asset-card${a.subName ? " cb-child" : ""}${a.uid === selectedAssetUid ? " selected" : ""}`}
        draggable
        title={a.subName ? a.sourceFile + " · " + a.subName : a.packagePath}
        data-uid={a.uid}
        data-kind={a.kind}
        data-package-path={a.packagePath}
        onClick={() => a.kind === "UiLayout" ? openAssetTab(a) : selectAsset(a.uid)}
        onDoubleClick={() => { if (a.kind !== "UiLayout") openAssetTab(a); }}
        onContextMenu={(ev) => openAssetContextMenu(ev, a)}
        onDragStart={(ev) => {
          ev.dataTransfer.setData(
            "application/x-falx-asset",
            JSON.stringify({ uid: a.uid, kind: a.kind, packagePath: a.packagePath })
          );
        }}
      >
        <AssetThumbnail asset={a} model={!!count} />
        {disclosure(a)}
        <div className="asset-card-info">
          <div className="asset-card-name" title={a.packagePath}>
            {shortName}
          </div>
          <div className="asset-card-sub">
            {a.subName ? sourceName(a) : count ? "内嵌 " + count + " 项" : a.packagePath}
          </div>
        </div>
      </div>
    );
  };

  const segments = effectiveFolder.split("/").filter(Boolean);

  return (
    <div id="content-browser" style={{ display: "flex", flexDirection: "column", height: "100%", minHeight: 0 }}>
      <div className="cb-topbar">
        <div className="breadcrumbs" id="cb-breadcrumbs">
          {segments.map((seg, i) => {
            const target = "/" + segments.slice(0, i + 1).join("/");
            const isLast = i === segments.length - 1;
            return (
              <React.Fragment key={target}>
                {i > 0 && <span className="crumb-sep">›</span>}
                <button
                  type="button"
                  className={`crumb${isLast ? " current" : ""}`}
                  onClick={() => setCurrentFolder(target)}
                >
                  {seg}
                </button>
              </React.Fragment>
            );
          })}
        </div>

        <div className="panel-header-spacer" />

        <div className="search-wrap cb-search-wrap">
          <Icon name="search" size="sm" />
          <input
            id="cb-search"
            type="search"
            placeholder="搜索 Package Path…"
            value={search}
            onChange={(ev) => setSearch(ev.target.value)}
          />
        </div>

        <select
          id="cb-filter"
          className="cb-filter-select"
          aria-label="按资产类型筛选"
          value={kindFilter}
          onChange={(ev) => setKindFilter(ev.target.value)}
        >
          <option value="all">全部类型</option>
          <option value="Scene">场景</option>
          <option value="Mesh">模型/网格</option>
          <option value="Material">材质</option>
          <option value="Texture">贴图</option>
          <option value="Ibl">IBL/HDRI</option>
          <option value="ShaderLibrary">Shader</option>
          <option value="AnimationClip">动画</option>
          <option value="AnimationGraph">动画图</option>
          <option value="UiLayout">UI 布局</option>
          <option value="Behavior">Rust 行为</option>
          <option value="Font">字体</option>
          <option value="VolumeType">Profile Definition</option>
          <option value="VolumeProfile">Volume Profile</option>
        </select>

        <div className="cb-view-toggle">
          <button
            id="cb-view-grid"
            type="button"
            className={`btn ghost xs icon-only${cbViewMode === "grid" ? " active" : ""}`}
            style={{ borderRadius: 0 }}
            title="网格视图"
            onClick={() => setCbViewMode("grid")}
          >
            <Icon name="grid" size="sm" />
          </button>
          <button
            id="cb-view-list"
            type="button"
            className={`btn ghost xs icon-only${cbViewMode === "list" ? " active" : ""}`}
            style={{ borderRadius: 0 }}
            title="列表视图"
            onClick={() => setCbViewMode("list")}
          >
            <Icon name="list" size="sm" />
          </button>
        </div>

        {cbViewMode === "grid" && (
          <input
            id="cb-thumb-size"
            className="cb-thumb-slider"
            type="range"
            min={84}
            max={180}
            value={cbThumbSize}
            title="调整缩略图尺寸"
            onChange={(ev) => setCbThumbSize(Number(ev.target.value))}
          />
        )}

        <div className="cb-actions">
          <button
            id="cb-import"
            type="button"
            className="btn xs"
            onClick={() => importInputRef.current?.click()}
          >
            <Icon name="upload" size="sm" />
            <span>导入</span>
          </button>

          <Dropdown
            triggerId="cb-new-btn"
            triggerClassName="btn primary xs"
            triggerContent={
              <>
                <Icon name="plus" size="sm" />
                <span>新建</span>
                <Icon name="chevronDown" size="sm" />
              </>
            }
            items={[
              { id: "cb-new-material", label: "新建材质 (.material.toml)", onClick: createMaterial },
              { id: "cb-new-scene", label: "新建场景 (.scene.toml)", onClick: createScene },
              { id: "cb-new-animation", label: "新建动画图 (.animgraph.json)", disabled: !canCreateGraph, onClick: () => newAnimationGraph() },
              { id: "cb-new-volume-type", label: "新建 Profile Definition", disabled: !canCreateVolume,
                onClick: () => createVolume("VolumeType", effectiveFolder) },
              { id: "cb-new-volume-profile", label: "新建 Volume Profile", disabled: !canCreateVolume,
                onClick: () => createVolume("VolumeProfile", effectiveFolder) },
              { divider: true },
              { id: "cb-new-folder", label: "新建文件夹", onClick: createFolder },
            ]}
          />
        </div>
      </div>

      <div className="cb-split">
        <div
          id="cb-folders"
          className="cb-folders"
          style={{ width: cbFoldersWidth }}
          role="tree"
          aria-label="资产目录"
        >
          {renderFolderTree("/assets", 0)}
          {folders.includes("/gameplay") && renderFolderTree("/gameplay", 0)}
        </div>

        <Splitter
          id="split-cb"
          orientation="vertical"
          value={cbFoldersWidth}
          min={120}
          max={320}
          defaultValue={DEFAULT_WORKBENCH_LAYOUT.cbFoldersWidth}
          onChange={(v) => setSize("cbFoldersWidth", v)}
        />

        <div
          ref={contentRef}
          id="cb-assets"
          className={`cb-content${fileDragOver ? " file-drag-over" : ""}`}
          style={{ "--thumb-size": `${cbThumbSize}px` } as React.CSSProperties}
          role="listbox"
          aria-label="资产列表"
          onDragOver={(ev) => {
            if (ev.dataTransfer.types.includes("Files")) {
              ev.preventDefault();
              setFileDragOver(true);
            }
          }}
          onDragLeave={() => setFileDragOver(false)}
          onDrop={(ev) => {
            setFileDragOver(false);
            if (ev.dataTransfer.files?.length) {
              ev.preventDefault();
              void importFiles(ev.dataTransfer.files);
            }
          }}
        >
          {visibleGroups.length === 0 ? (
            <EmptyState
              icon="folder"
              title="当前目录暂无匹配资产"
              description="可拖入 .glb / .png / .jpg / .hdr 文件，或点击右上角「新建」创建资源。"
            />
          ) : cbViewMode === "grid" ? (
            <div className="cb-grid" style={{ paddingTop: before, paddingBottom: after }}>
              {groupsInView.map((group) => {
                const model = group[0].asset;
                if (group.length === 1) return renderCard(group[0]);
                const nested = nestedWindow(group);
                return (
                  <section className="cb-model-group" key={model.uid} aria-label={model.sourceFile}>
                    <button type="button" className="cb-model-heading" title={model.sourceFile}
                      onClick={() => toggleGroup(model.uid)}>
                      <Icon name="cube" size="sm" />
                      <strong>{sourceName(model)}</strong>
                      <span>内嵌资源 · {children.get(model.sourceFile)?.length}</span>
                      <span className="cb-model-collapse">收起 <Icon name="chevronUp" size="sm" /></span>
                    </button>
                    <div className="cb-grid" style={nested.style}>{nested.items.map(renderCard)}</div>
                  </section>
                );
              })}
            </div>
          ) : (
            <table className="cb-table">
              <thead>
                <tr>
                  <th style={{ width: 38 }} />
                  <th>名称</th>
                  <th style={{ width: 96 }}>类型</th>
                  <th>Package Path</th>
                  <th>来源 / 元数据</th>
                </tr>
              </thead>
              <tbody>
                {before > 0 && <tr aria-hidden="true" style={{ height: before }} />}
                {groupsInView.flat().map(({ asset: a, clipGroup }) => {
                  if (clipGroup) return <tr className="cb-clips-row" key={a.uid + ":clips"}><td colSpan={5}>{disclosure(a, clipGroup)}</td></tr>;
                  const st = KIND_STYLE[a.kind] || { color: "#94a3b8", label: a.kind };
                  return (
                    <tr
                      key={a.uid}
                      data-package-path={a.packagePath}
                      className={[a.subName && "cb-child", a.uid === selectedAssetUid && "selected"].filter(Boolean).join(" ")}
                      draggable
                      data-uid={a.uid}
                      data-kind={a.kind}
                      onClick={() => a.kind === "UiLayout" ? openAssetTab(a) : selectAsset(a.uid)}
                      onDoubleClick={() => { if (a.kind !== "UiLayout") openAssetTab(a); }}
                      onContextMenu={(ev) => openAssetContextMenu(ev, a)}
                      onDragStart={(ev) => {
                        ev.dataTransfer.setData(
                          "application/x-falx-asset",
                          JSON.stringify({ uid: a.uid, kind: a.kind, packagePath: a.packagePath })
                        );
                      }}
                    >
                      <td>
                        <AssetThumbnail asset={a} mini />
                      </td>
                      <td style={{ fontWeight: 500 }}>
                        {disclosure(a)}
                        {a.subName && <span className="cb-embedded-label">内嵌</span>}
                        {a.subName || a.packagePath.split("/").at(-1)}
                      </td>
                      <td>
                        <span className="kind-pill">
                          <span className="kind-dot" style={{ background: st.color }} />
                          {st.label}
                        </span>
                      </td>
                      <td style={{ fontFamily: "var(--font-mono)", color: "var(--text-muted)" }}>
                        {a.packagePath}
                      </td>
                      <td className="cb-source" title={a.sourceFile}>
                        {a.subName ? sourceName(a) : a.kind === "AnimationGraph" ? "JSON" : a.hasMeta ? ".meta" : "TOML"}
                      </td>
                    </tr>
                  );
                })}
                {after > 0 && <tr aria-hidden="true" style={{ height: after }} />}
              </tbody>
            </table>
          )}
        </div>
      </div>

      <input
        ref={importInputRef}
        id="asset-import-input"
        type="file"
        accept=".glb,.gltf,.png,.jpg,.jpeg,.hdr"
        multiple
        hidden
        onChange={(ev) => {
          if (ev.target.files?.length) void importFiles(ev.target.files);
          ev.target.value = "";
        }}
      />
    </div>
  );
};
