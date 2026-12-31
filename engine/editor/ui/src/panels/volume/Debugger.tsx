import React, { useEffect, useState } from "react";
import { useEditorStore } from "@/core/editorStore";
import { VOLUME_ENTITY_MIME, type Vec3, type VolumeBridge, type VolumeCatalog, type VolumeState,
  type VolumeTarget, type VolumeTrace, type VolumeWorld } from "@/core/volume";
import { entityTarget, typeId, watchVolume } from "@/core/volumeAuthoring";
import { Numeric } from "./ValueEditor";
import { TraceResults, WorldStats } from "./TraceResults";

const POST_PROCESS_GROUPS = new Set([
  "fog",
  "exposure",
  "color_grading",
  "bloom",
  "dof",
  "lens",
  "ao",
  "ssr",
]);

function selectedAddress(world: VolumeWorld) {
  const { bridge, selectedEntityId } = useEditorStore.getState();
  const tree = bridge?.maps?.tree;
  if (tree && tree.cursor?.instance === world.instance && tree.world === world.world)
    return tree.selected?.key ?? "";
  return !world.play && selectedEntityId != null ? String(selectedEntityId) : "";
}

export function Debugger({ api, world, state, catalog }: {
  api: VolumeBridge; world: VolumeWorld; state: VolumeState; catalog: VolumeCatalog;
}) {
  const cameras = world.views.flatMap(view => view.cameras.map(c => ({
    id: view.view + "/" + c.entity,
    main: c.entity === view.main,
    label: "视图 " + view.view + " · " + (c.path?.join("/") ?? "@" + c.entity) + (c.entity === view.main ? " · 主相机" : ""),
  })));
  const [mode, setMode] = useState(cameras.length ? "view" : "world");
  const [selectedCamera, setCamera] = useState("");
  const camera = selectedCamera || cameras.find(c => c.main)?.id || cameras[0]?.id || "";
  const [address, setAddress] = useState(() => selectedAddress(world));
  const [position, setPosition] = useState<Vec3>([0, 0, 0]);
  const [mask, setMask] = useState(0xffffffff);
  const [android, setAndroid] = useState(false);
  const [depth, setDepth] = useState(true);
  const [group, setGroup] = useState("fog");
  const [selectedField, setField] = useState("fog_density");
  const [trace, setTrace] = useState<VolumeTrace>();
  const [error, setError] = useState("");
  const [live, setLive] = useState(true);
  const [refresh, setRefresh] = useState(0);
  const key = catalog.groups.find(([name]) => name === group)?.[1];
  const fields = key && catalog.definitions.find(d => typeId(d.key) === typeId(key))?.fields;
  const field = selectedField || fields?.[0]?.key;
  const { world: id, instance } = world;
  const viewLimits = mode === "view" && POST_PROCESS_GROUPS.has(group);

  useEffect(() => {
    function sample() {
      try {
        let target: VolumeTarget;
        if (mode === "view") {
          if (!camera) throw Error("此 World 没有相机");
          const [view, entity] = camera.split("/");
          target = { kind: "view", view: Number(view), camera: entity };
        } else if (mode === "entity") target = entityTarget(address);
        else if (mode === "position") {
          if (!Number.isInteger(mask) || mask < 0 || mask > 0xffffffff) throw Error("层掩码超出 u32 范围");
          target = { kind: "position", position, mask };
        } else target = { kind: "world" };
        if (!group || !field) throw Error("请选择参数组和字段");
        const result = api.trace({ world: id, instance, target, group, field,
          ...(viewLimits ? { android, sampled_depth: depth } : {}) });
        setTrace(result);
        setError("");
      } catch (e) {
        setError((e as Error).message);
        setTrace(undefined);
      }
    }
    if (live) return watchVolume(sample, 250);
    sample();
  }, [api, id, instance, mode, camera, address, position, mask, viewLimits, android, depth, group, field, live, refresh]);

  return <>
    <div className="vol-row">
      <label>采样<select aria-label="采样目标" value={mode} onChange={e => setMode(e.target.value)}>
        <option value="world">World</option><option value="view">相机</option>
        <option value="entity">实体</option><option value="position">指定位置</option>
      </select></label>
      {mode === "view" && <>
        <select aria-label="视图与相机" value={camera} onChange={e => setCamera(e.target.value)}>
          {!cameras.some(c => c.id === camera) && <option value={camera}>相机不可用</option>}
          {cameras.map(c => <option key={c.id} value={c.id}>{c.label}</option>)}
        </select>
        {viewLimits && <>
          <label><input type="checkbox" checked={android} onChange={e => setAndroid(e.target.checked)} />模拟 Android 限制</label>
          <label><input type="checkbox" checked={depth} onChange={e => setDepth(e.target.checked)} />支持深度采样</label>
        </>}
      </>}
      {mode === "entity" && <>
        <input aria-label="实体地址" placeholder="2/9 或 @句柄" value={address} onChange={e => setAddress(e.target.value)}
          onDragOver={e => { if (e.dataTransfer.types.includes(VOLUME_ENTITY_MIME)) e.preventDefault(); }}
          onDrop={e => {
            e.preventDefault();
            try {
              const drop = JSON.parse(e.dataTransfer.getData(VOLUME_ENTITY_MIME));
              if (drop.root !== world.map) throw Error("实体来自其他地图");
              const text = drop.path.join("/");
              entityTarget(text);
              setAddress(text);
            } catch (err) { setError(String(err)); }
          }} />
        <button className="btn xs" onClick={() => setAddress(selectedAddress(world))}>取层级选中实体</button>
      </>}
      {mode === "position" && <>
        {position.map((n, i) => <label key={i}>{"XYZ"[i]}
          <Numeric label={"采样位置 " + "XYZ"[i]} value={n} onChange={x => {
            const next: Vec3 = [...position];
            next[i] = x;
            setPosition(next);
          }} />
        </label>)}
        <label>层掩码<Numeric label="采样层掩码" value={mask} min={0} max={0xffffffff} step={1} onChange={setMask} /></label>
      </>}
    </div>
    <div className="vol-row">
      <label>参数组<select aria-label="追踪参数组" value={group} onChange={e => {
        setGroup(e.target.value); setField(e.target.value === "fog" ? "fog_density" : "");
      }}>
        {catalog.groups.map(([id]) => <option key={id}>{id}</option>)}
      </select></label>
      <label>字段<select aria-label="追踪字段" value={field ?? ""} onChange={e => setField(e.target.value)}>
        {fields?.map(f => <option key={f.key} value={f.key}>{f.key}{f.display_name && " · " + f.display_name}</option>)}
      </select></label>
      <label><input type="checkbox" checked={live} onChange={e => setLive(e.target.checked)} />实时追踪</label>
      <button className="btn xs" onClick={() => setRefresh(n => n + 1)}>刷新快照</button>
    </div>
    {error && <div role="alert">{error}</div>}
    {trace ? <TraceResults trace={trace} /> : <>
      {state.diagnostics.map((message, i) => <div key={i} role="alert">{message}</div>)}
      <WorldStats state={state} />
    </>}
  </>;
}
