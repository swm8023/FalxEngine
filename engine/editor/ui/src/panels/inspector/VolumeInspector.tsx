import React, { useEffect, useRef, useState } from "react";
import { Icon } from "@/components/Icon";
import { ComponentCard } from "@/components/properties/ComponentCard";
import { DragNumberInput } from "@/components/properties/DragNumberInput";
import { PropertyRow } from "@/components/properties/PropertySheet";
import { ToggleSwitch } from "@/components/properties/SelectAndFlags";
import { VectorInput } from "@/components/properties/VectorInput";
import { useEditorStore } from "@/core/editorStore";
import { useConsoleStore } from "@/core/consoleStore";
import { confirmRemoval } from "@/core/entityReferences";
import type { EditModeOptions, SceneEntity } from "@/core/types";
import { volumeAddress, type Volume, type VolumeBridge, type VolumeCatalog,
  type VolumeComponents, type VolumeSceneEdit, type VolumeShape } from "@/core/volume";
import { inspectVolume, volumeComponent, type VolumeComponentKey } from "@/core/volumeScene";
import { BindingResult, VolumeBindings } from "./VolumeBindings";
import { EntitySlot, LayerMask, Sampling, SampleStatus } from "./VolumeSampling";

type Edit = (components: VolumeSceneEdit["components"], options?: EditModeOptions) => Promise<boolean>;

export function useVolumeEdit(entity: SceneEntity, disabled: boolean) {
  const { bridge, snapshot, isReadOnly, playStatus } = useEditorStore();
  const [error, setError] = useState("");
  const [pending, setPending] = useState(false);
  const busy = useRef(false);
  const locked = disabled || isReadOnly || playStatus !== "editing";
  const edit: Edit = async (components, options) => {
    const current = useEditorStore.getState();
    if (!bridge?.volume || bridge !== current.bridge || snapshot.activeScene !== current.snapshot.activeScene ||
      busy.current || (!options?.cancelPreview && (locked || current.playStatus !== "editing" || current.isReadOnly))) return false;
    const commit = options?.commit !== false && !options?.cancelPreview;
    if (commit) {
      busy.current = true;
      setPending(true);
    }
    setError("");
    try {
      await bridge.volume.scene({ path: [entity.id], components }, options);
      return true;
    } catch (e) {
      setError(String(e));
      useConsoleStore.getState().push(String(e), "error");
      return false;
    } finally {
      if (commit) {
        busy.current = false;
        setPending(false);
      }
    }
  };
  return { edit, error, disabled: locked || pending };
}

interface Controls {
  disabled: boolean;
  edit: Edit;
}

function ShapeFields({ shape, disabled, edit }: Controls & { shape: VolumeShape }) {
  const change = (patch: Partial<VolumeShape>, options?: EditModeOptions) =>
    edit({ "falx.volume_shape": { ...shape, ...patch } }, options);
  const cancel = () => change({}, { cancelPreview: true });
  return <>
    <PropertyRow label="形状">
      <select aria-label="Volume 形状" disabled={disabled} value={shape.kind}
        onChange={e => change({ kind: e.target.value as VolumeShape["kind"] })}>
        <option value="global">Global · 全局</option>
        <option value="box">Box · 有向盒</option>
        <option value="sphere">Sphere · 球体</option>
      </select>
    </PropertyRow>
    {shape.kind === "box" && <PropertyRow label="半长 (m)">
      <VectorInput label="半长" value={shape.half_extents} min={.0001} disabled={disabled}
        onPreview={v => change({ half_extents: v as VolumeShape["half_extents"] }, { commit: false })}
        onCommit={v => change({ half_extents: v as VolumeShape["half_extents"] })} onCancel={cancel}/>
    </PropertyRow>}
    {shape.kind === "sphere" && <PropertyRow label="半径">
      <DragNumberInput label="半径" value={shape.radius} unit="m" min={.0001} speed={.05} disabled={disabled}
        onPreview={radius => change({ radius }, { commit: false })} onCommit={radius => change({ radius })} onCancel={cancel}/>
    </PropertyRow>}
    {shape.kind !== "global" && <span className="vol-note">选择工具 · 拖动方块调整尺寸，菱形调整过渡距离</span>}
  </>;
}

function VolumeFields({ value, disabled, edit }: Controls & { value: Volume }) {
  const change = (patch: Partial<Volume>, options?: EditModeOptions) => edit({ "falx.volume": { ...value, ...patch } }, options);
  const cancel = () => change({}, { cancelPreview: true });
  return <>
    <PropertyRow label="启用">
      <ToggleSwitch label="启用 Volume" checked={value.enabled} disabled={disabled} onChange={enabled => change({ enabled })}/>
    </PropertyRow>
    <LayerMask mask={value.layer_mask} change={layer_mask => change({ layer_mask })} disabled={disabled}/>
    <PropertyRow label="优先级">
      <DragNumberInput label="优先级" value={value.priority} integer min={-2147483648} max={2147483647}
        disabled={disabled} onCommit={priority => change({ priority })}/>
    </PropertyRow>
    <PropertyRow label="权重">
      <DragNumberInput label="权重" value={value.weight} min={0} max={1} disabled={disabled}
        onPreview={weight => change({ weight }, { commit: false })} onCommit={weight => change({ weight })} onCancel={cancel}/>
    </PropertyRow>
    <PropertyRow label="过渡距离">
      <DragNumberInput label="过渡距离" value={value.blend_distance} min={0} unit="m" speed={.05} disabled={disabled}
        onPreview={blend_distance => change({ blend_distance }, { commit: false })}
        onCommit={blend_distance => change({ blend_distance })} onCancel={cancel}/>
    </PropertyRow>
    <PropertyRow label="衰减曲线">
      <select aria-label="衰减曲线" value={value.falloff} disabled={disabled}
        onChange={e => change({ falloff: e.target.value as Volume["falloff"] })}>
        <option value="smoothstep">Smoothstep · 平滑</option>
        <option value="linear">Linear · 线性</option>
        <option value="quadratic">Quadratic · 平方距离</option>
      </select>
    </PropertyRow>
  </>;
}

function ProfileFields({ catalog, value, disabled, edit }: Controls & {
  catalog: VolumeCatalog; value: VolumeComponents["falx.volume_profile_binding"];
}) {
  const [weatherKey, setWeatherKey] = useState("");
  const [uid, choose] = useState("");
  const open = useEditorStore(s => s.openVolumeAsset);
  const profiles = catalog.assets.filter(a => a.kind === "VolumeProfile");
  const change = (patch: Partial<typeof value>) => edit({ "falx.volume_profile_binding": { ...value, ...patch } });
  const key = weatherKey.trim();
  const exists = Object.hasOwn(value.weather, key);
  const picker = (label: string, current: string | undefined | null, set: (v: string) => void) => {
    const missing = current && !profiles.some(a => a.uid === current);
    return <div className="vol-line" onDragOver={e => {
      if (!disabled && e.dataTransfer.types.includes("application/x-falx-asset")) e.preventDefault();
    }} onDrop={e => {
      if (disabled || !e.dataTransfer.types.includes("application/x-falx-asset")) return;
      e.preventDefault();
      e.stopPropagation();
      try {
        const asset = JSON.parse(e.dataTransfer.getData("application/x-falx-asset"));
        if (!profiles.some(p => p.uid === asset.uid)) throw Error("请拖入当前工程的 Volume Profile");
        set(asset.uid);
      } catch (err) { useConsoleStore.getState().push(String(err), "warn"); }
    }}>
      <select aria-label={label} disabled={disabled} value={current ?? ""} onChange={e => set(e.target.value)}>
        <option value="">未指定</option>
        {missing && <option value={current!}>缺失 · {current}</option>}
        {profiles.map(p => <option key={p.uid} value={p.uid}>{p.path.replace(/^assets\//, "")}</option>)}
      </select>
      {current && !missing && <button className="btn xs" aria-label={"打开 " + label} onClick={() => open(current)}>打开</button>}
    </div>;
  };
  return <>
    <PropertyRow label="默认 Profile">
      {picker("默认 Profile", value.default_profile, id => change({ default_profile: id || null }))}
    </PropertyRow>
    {Object.entries(value.weather).map(([name, id]) => <PropertyRow key={name} label={name}>
      {picker("天气变体 " + name, id, next => {
        const weather = { ...value.weather };
        if (next) weather[name] = next;
        else delete weather[name];
        void change({ weather });
      })}
    </PropertyRow>)}
    {profiles.length ? <>
      <div className="vol-line">
        <input aria-label="天气键" placeholder="天气键" value={weatherKey} disabled={disabled} onChange={e => setWeatherKey(e.target.value)}/>
        {picker("新天气 Profile", uid, choose)}
      </div>
      <button className="btn xs" disabled={disabled || !key || exists || !profiles.some(p => p.uid === uid)}
        onClick={async () => {
          if (await change({ weather: { ...value.weather, [key]: uid } })) { setWeatherKey(""); choose(""); }
        }}>{exists ? "天气键已存在" : "添加天气变体"}</button>
      <span className="vol-note">将变体设为“未指定”可移除该天气。</span>
    </> : <span className="vol-note">请先在内容浏览器创建 Volume Profile。</span>}
  </>;
}

function useCatalog(api: VolumeBridge, needed: boolean) {
  const version = useEditorStore(s => s.stateVersion);
  const [catalog, setCatalog] = useState<VolumeCatalog>();
  const [error, setError] = useState("");
  useEffect(() => {
    if (!needed) return;
    let active = true;
    // Scrubbing a shape also refreshes the editor snapshot. Coalesce those
    // updates instead of reading the project catalog for every pointer move.
    const timer = window.setTimeout(() => {
      void api.request({ op: "catalog" }).then(result => {
        if (!active) return;
        setError("");
        setCatalog(old => JSON.stringify(old) === JSON.stringify(result) ? old : result);
      }).catch(e => { if (active) setError(String(e)); });
    }, 180);
    return () => { active = false; window.clearTimeout(timer); };
  }, [api, needed, version]);
  return { catalog, error };
}

export function VolumeInspector({ entity, api, edit, disabled, searchQuery }: Controls & {
  entity: SceneEntity; api: VolumeBridge; searchQuery: string;
}) {
  const snapshot = useEditorStore(s => s.snapshot);
  const owner = volumeAddress(snapshot.activeScene, entity.id);
  const data = entity.components ?? {};
  const volume = data["falx.volume"];
  const shape = data["falx.volume_shape"];
  const profile = data["falx.volume_profile_binding"];
  const listener = data["falx.volume_listener"];
  const binding = data["falx.volume_binding"];
  const { catalog, error } = useCatalog(api, !!(profile || binding));
  const [inspection, setInspection] = useState<ReturnType<typeof inspectVolume>>();
  const query = searchQuery.toLowerCase();
  const hasTarget = !!(entity.light || entity.environment);
  const traceBindings = !!binding || hasTarget;
  useEffect(() => {
    if (!traceBindings && !volume && !listener && !entity.camera) return;
    // Binding results and Anchor availability can change without changing the
    // selected component record. Read the published frame only while inspected.
    const sample = () => {
      const next = inspectVolume(api, [entity.id], traceBindings);
      setInspection(old => JSON.stringify(old) === JSON.stringify(next) ? old : next);
    };
    sample();
    const timer = window.setInterval(sample, 300);
    return () => window.clearInterval(timer);
  }, [api, entity.id, traceBindings, !!volume, !!listener, !!entity.camera]);
  const controls = { disabled, edit };
  const card = (key: VolumeComponentKey, title: string, keywords: string, body: React.ReactNode) => {
    if (query && ![title, key, keywords].join(" ").toLowerCase().includes(query)) return null;
    return <ComponentCard title={title} dataComponentKey={key} icon="layers" forceExpanded={!!query}
      headerActions={data[key] && <button type="button" className="btn ghost xs icon-only" disabled={disabled}
        title={"移除 " + title} aria-label={"移除 " + title} onClick={() => {
          void (async () => {
            if (await confirmRemoval(snapshot.scene?.entities ?? [], entity.id, key)) void edit({ [key]: null });
          })();
        }}><Icon name="trash" size="sm"/></button>}>
      <div className="vol-fields">{body}</div>
    </ComponentCard>;
  };
  const pending = error ? <div className="prop-diagnostic error" role="alert">{error}</div> : <div className="vol-note">读取参数目录…</div>;
  const trace = inspection?.trace;
  const received = trace?.bindings.filter(b => b.path?.join("/") === owner.path.join("/") &&
    b.owners.every(o => o.path?.join("/") !== owner.path.join("/")));
  return <>
    {inspection?.error && <div role="alert" className="prop-diagnostic warn">位置或追踪不可用 · {inspection.error}</div>}
    {volume && card("falx.volume", "Volume", "启用 作用层 层掩码 优先级 权重 过渡距离 衰减曲线 形状 Profile 绑定", <>
      <VolumeFields {...controls} value={volumeComponent("falx.volume", volume)}/>
      {!shape && <ShapeFields {...controls} shape={volumeComponent("falx.volume_shape")}/>}
      {!profile && <button className="btn xs" disabled={disabled}
        onClick={() => edit({ "falx.volume_profile_binding": { weather: {} } })}>添加 Profile</button>}
      {!binding && <EntitySlot owner={owner} label="添加绑定目标" placeholder="从层级拖入目标，添加集中绑定" disabled={disabled}
        onDrop={target => edit({ "falx.volume_binding": { declarations: [{ group: "Light", target }] } })}/>}
    </>)}
    {shape && card("falx.volume_shape", "Volume 形状", "Box Sphere Global 半径 半长 尺寸",
      <ShapeFields {...controls} shape={volumeComponent("falx.volume_shape", shape)}/>)}
    {profile && card("falx.volume_profile_binding", "Volume Profile", "默认 天气 变体",
      catalog && !error ? <ProfileFields catalog={catalog} {...controls}
        value={volumeComponent("falx.volume_profile_binding", profile)}/> : pending)}
    {(listener || entity.camera) && card("falx.volume_listener", "Volume Listener", "采样 Anchor 锚点 掩码 World Self", <>
      {!listener && <span className="vol-note">默认使用相机眼位，修改后添加 Listener。</span>}
      <Sampling owner={owner} value={volumeComponent("falx.volume_listener", listener)} disabled={disabled}
        change={next => edit({ "falx.volume_listener": next })}/>
      <SampleStatus point={inspection?.geometry?.point}/>
    </>)}
    {binding && card("falx.volume_binding", "Volume Binding", "绑定 目标 采样 Anchor 参数组 Light 旋转 映射",
      catalog && !error ? <VolumeBindings key={JSON.stringify(binding)} api={api} catalog={catalog} owner={owner}
        saved={volumeComponent("falx.volume_binding", binding).declarations} trace={trace} disabled={disabled} central={!!volume}
        save={declarations => edit({ "falx.volume_binding": { ...binding, declarations } })}/> : pending)}
    {!!received?.length && (!query || "volume binding 集中绑定".includes(query)) &&
      <ComponentCard title="Volume · 集中绑定" icon="layers">
        {received.map(b => <BindingResult key={b.component + "." + b.field} binding={b}/>)}
      </ComponentCard>}
  </>;
}
