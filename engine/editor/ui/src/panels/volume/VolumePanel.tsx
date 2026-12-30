import React, { useEffect, useState } from "react";
import { useEditorStore } from "@/core/editorStore";
import { useWorkbenchStore } from "@/core/workbenchStore";
import type { VolumeBridge, VolumeCatalog, VolumeState, VolumeWorld } from "@/core/volume";
import { watchVolume } from "@/core/volumeAuthoring";
import { Debugger } from "./Debugger";
import { ProfileEditor } from "./ProfileEditor";
import { Timeline } from "./Timeline";
import { pages, refreshVolume, useCatalog, useVolumeDesk, volumeAction } from "./workspace";
import "@/styles/volume.css";

function RuntimePanels({ api, catalog, debug }: {
  api: VolumeBridge; catalog?: VolumeCatalog; debug: boolean;
}) {
  const [worlds, setWorlds] = useState<VolumeWorld[]>([]);
  const [selection, setSelection] = useState("");
  const [state, setState] = useState<VolumeState>();
  const [error, setError] = useState("");
  const status = useEditorStore(s => s.playStatus);
  useEffect(() => watchVolume(() => {
    try {
      const available = api.worlds();
      setWorlds(available);
      const selected = available.find(w => String(w.instance) === selection);
      if (selection && !selected) setSelection("");
      const world = selected ?? available.find(w => w.active) ?? available[0];
      if (!world) throw Error("等待 World 就绪");
      setState(api.state({ world: world.world, instance: world.instance }));
      setError("");
    } catch (e) {
      setError((e as Error).message);
      setState(undefined);
    }
  }, 120), [api, status, selection]);
  const world = worlds.find(w => w.instance === state?.instance);
  return <>
    <div className="vol-row">
      <label>World<select aria-label="选择 World" value={selection} onChange={e => setSelection(e.target.value)}>
        <option value="">跟随活动 World</option>
        {worlds.map(w => <option key={w.instance} value={w.instance}>
          {w.play ? "Play" : "编辑"} · {w.world} / {w.instance}{w.active && " · 活动"}
        </option>)}
      </select></label>
      {world && <small>{world.play ? "Play" : "编辑"} · {world.world} / {world.instance} · {world.map}</small>}
    </div>
    {error && <div role="alert">{error}</div>}
    {state && world && <>
      <Timeline api={api} world={world} state={state} key={world.instance} expanded={!debug} />
      {debug && catalog && <Debugger api={api} catalog={catalog} world={world} state={state} key={"debug-" + world.instance} />}
    </>}
  </>;
}

function Content({ api }: { api: VolumeBridge }) {
  const { catalog, error } = useCatalog(api);
  const page = useVolumeDesk(s => s.page);
  return <div className="vol-body">
    {error && <div role="alert">{error}</div>}
    {!catalog && !error && page !== "timeline" && <small>正在读取 Volume 目录…</small>}
    {page === "profile" ? catalog && <ProfileEditor api={api} catalog={catalog} />
      : <RuntimePanels api={api} catalog={catalog} debug={page === "debug"} />}
  </div>;
}

export function VolumePanel() {
  const api = useEditorStore(s => s.ready && s.bridge?.volume);
  const status = useEditorStore(s => s.playStatus);
  const stop = useEditorStore(s => s.stopPlay);
  const page = useVolumeDesk(s => s.page);
  const busy = useVolumeDesk(s => s.busy);
  const close = useWorkbenchStore(s => s.setRegionOpen);
  return <section id="volume-panel" aria-label="Volume 工作台" onKeyDown={e => {
    if (e.key === "Delete") e.stopPropagation();
  }}>
    <div className="vol-nav">
      {(Object.keys(pages) as (keyof typeof pages)[]).map(p =>
        <button key={p} className="btn ghost xs" aria-pressed={p === page}
          onClick={() => useVolumeDesk.setState({ page: p })}>{pages[p]}</button>)}
      <span className="panel-header-spacer" />
      {status === "editing"
        ? <button className="btn xs" disabled={busy || !api} title="应用 Volume 草稿，使用未保存的编辑现场启动 Play"
            onClick={() => volumeAction("play")}>未保存 Play</button>
        : <button className="btn xs" onClick={stop}>停止 Play</button>}
      <button className="btn ghost xs" onClick={refreshVolume}>刷新目录</button>
      <button className="btn ghost xs" aria-label="关闭 Volume 工作台" onClick={() => close("bottom", false)}>关闭</button>
    </div>
    {api ? <Content api={api} /> : <p>等待编辑器接入 Volume 服务。</p>}
  </section>;
}
