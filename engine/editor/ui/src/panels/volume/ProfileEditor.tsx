import React, { useEffect, useRef, useState } from "react";
import { useEditorStore } from "@/core/editorStore";
import { newVolumeDocument, type VolumeBridge, type VolumeCatalog, type VolumeDocument, type VolumeKind } from "@/core/volume";
import { checkNewPath, definitionsFor, documentUid } from "@/core/volumeAuthoring";
import {
  cancelVolumePreview,
  commitVolumePreview,
  createVolume,
  discardVolume,
  previewVolume,
  stageVolume,
  useVolumeDesk,
  volumeAction,
} from "./workspace";
import { DefinitionEditor, References } from "./DefinitionEditor";
import { ProfileGroups } from "./ProfileGroups";
import { ReadOnly } from "./ValueEditor";

function NewDocument({ catalog, folder, kind }: { catalog: VolumeCatalog; folder: string; kind: VolumeKind }) {
  const [name, setName] = useState("");
  const [error, setError] = useState("");
  function create(event: React.FormEvent) {
    event.preventDefault();
    try {
      const doc = newVolumeDocument(kind, folder, name);
      const drafts = Object.values(useVolumeDesk.getState().drafts);
      checkNewPath(doc.path, [...catalog.assets, ...drafts.map(d => d.edit)], useEditorStore.getState().snapshot.assets);
      stageVolume(doc);
    } catch (e) { setError((e as Error).message); }
  }
  return <form className="vol-box" onSubmit={create}>
    <div className="vol-row">
      <strong>新建 {kind === "VolumeType" ? "Profile Definition" : "Volume Profile"}</strong>
      <small>{folder}/</small>
      <input autoFocus aria-label="Volume 资产名" placeholder="文件名" value={name} onChange={e => setName(e.target.value)} />
      <small>{kind === "VolumeType" ? ".volume-type.toml" : ".volume.toml"}</small>
      <button className="btn primary xs" type="submit" disabled={!name.trim()}>创建草稿</button>
      <button className="btn xs" type="button" onClick={() => useVolumeDesk.setState({ create: undefined })}>取消</button>
    </div>
    {error && <div role="alert">{error}</div>}
  </form>;
}

function OpenDocument({ api, catalog, uid }: { api: VolumeBridge; catalog: VolumeCatalog; uid: string }) {
  const drafts = useVolumeDesk(s => s.drafts);
  const draft = drafts[uid];
  const [loaded, setLoaded] = useState<VolumeDocument>();
  const [error, setError] = useState("");
  useEffect(() => {
    if (draft) return;
    let live = true;
    setLoaded(undefined);
    setError("");
    void api.request({ op: "read", uid }).then(doc => {
      if (live) setLoaded(doc);
    }, e => { if (live) setError(String(e)); });
    return () => { live = false; };
  }, [api, uid, catalog, draft]);
  const pendingRef = useRef<VolumeDocument["source"] | null>(null);
  const rafRef = useRef<number>(0);
  useEffect(() => () => {
    if (rafRef.current) cancelAnimationFrame(rafRef.current);
  }, [uid]);
  const doc = draft?.edit ?? loaded;
  if (!doc) return error ? <div role="alert">{error}</div> : <small>正在读取资产…</small>;
  const { source } = doc;
  const stage = (nextSource: VolumeDocument["source"]) => {
    if (rafRef.current) {
      cancelAnimationFrame(rafRef.current);
      rafRef.current = 0;
    }
    pendingRef.current = null;
    commitVolumePreview({ ...doc, source: nextSource }, loaded);
  };
  const stagePreview = (nextSource: VolumeDocument["source"]) => {
    pendingRef.current = nextSource;
    if (!rafRef.current) {
      rafRef.current = requestAnimationFrame(() => {
        rafRef.current = 0;
        const latest = pendingRef.current;
        pendingRef.current = null;
        if (latest) previewVolume({ ...doc, source: latest }, loaded);
      });
    }
  };
  const cancelPreview = () => {
    if (rafRef.current) {
      cancelAnimationFrame(rafRef.current);
      rafRef.current = 0;
    }
    pendingRef.current = null;
    cancelVolumePreview(uid);
  };
  return <>
    <div className="vol-row">
      <strong>{"definition" in source ? "Profile Definition" : "Volume Profile"}</strong>
      <code>{doc.path}</code><small>{uid}</small>
    </div>
    {"definition" in source
      ? <DefinitionEditor api={api} definition={source.definition} catalog={catalog} created={!!draft?.edit.create}
          change={definition => stage({ definition })} />
      : <ProfileGroups api={api} catalog={catalog} types={definitionsFor(catalog.definitions, Object.values(drafts))}
          profile={source.profile} change={profile => stage({ profile })}
          onPreview={profile => stagePreview({ profile })} onCancel={cancelPreview} />}
  </>;
}

export function ProfileEditor({ api, catalog }: { api: VolumeBridge; catalog: VolumeCatalog }) {
  const { uid, drafts, busy, create, error, notice, repair } = useVolumeDesk();
  const open = useEditorStore(s => s.openVolumeAsset);
  const currentFolder = useEditorStore(s => s.currentFolder);
  const folder = /^\/assets(\/|$)/.test(currentFolder) ? currentFolder : "/assets";
  const disabled = useEditorStore(s => s.isReadOnly || s.playStatus !== "editing") || busy;
  const alert = React.useRef<HTMLDivElement>(null);
  useEffect(() => {
    if (error) alert.current?.scrollIntoView({ block: "nearest" });
  }, [error]);
  const pending = Object.values(drafts);
  const assets = [...catalog.assets.filter(a => !drafts[a.uid]),
    ...pending.map(({ edit }) => ({ uid: documentUid(edit), path: edit.path }))];
  return <>
    <div className="vol-row vol-tools">
      <select aria-label="打开 Volume 资产" value={uid} onChange={e => open(e.target.value)}>
        <option value="">选择资产…</option>
        {assets.map(a => <option value={a.uid} key={a.uid}>{drafts[a.uid] ? "* " : ""}{a.path}</option>)}
      </select>
      <button className="btn xs" disabled={disabled} onClick={() => createVolume("VolumeType", folder)}>新建 Profile Definition</button>
      <button className="btn xs" disabled={disabled} onClick={() => createVolume("VolumeProfile", folder)}>新建 Volume Profile</button>
      <span className="panel-header-spacer" />
      {drafts[uid] && <button className="btn ghost xs" disabled={disabled} onClick={() => discardVolume(uid)}>丢弃当前草稿</button>}
      <button className="btn xs" disabled={disabled || !pending.length} onClick={() => volumeAction("validate")}>校验</button>
      <button className="btn primary xs" aria-label="应用修改" disabled={disabled || !pending.length}
        onClick={() => volumeAction("apply")}>应用修改{pending.length ? " (" + pending.length + ")" : ""}</button>
      <button className="btn xs" disabled={disabled} onClick={() => volumeAction("save")}>保存到工程</button>
    </div>
    {pending.length > 0 && <div className="vol-row">
      <small>以下草稿将一起应用</small>
      {pending.map(({ edit }) => <button key={edit.path} className="btn xs ghost"
        aria-pressed={documentUid(edit) === uid} onClick={() => open(documentUid(edit))}>{edit.path.split("/").at(-1)}</button>)}
    </div>}
    {error && <div role="alert" ref={alert}>{error}</div>}
    {notice && <div role="status">{notice}</div>}
    {repair.length > 0 && <div className="vol-box vol-warning">
      <strong>受影响的引用</strong> · 打开受影响的 Profile 修复字段或版本，再一起提交。
      <button className="btn xs" disabled={disabled} onClick={() => volumeAction("repair")}>应用修复</button>
      <References items={repair} />
    </div>}
    <ReadOnly.Provider value={disabled}>
      <fieldset disabled={disabled}>
        {create ? <NewDocument key={create.kind} catalog={catalog} {...create} />
          : uid ? <OpenDocument key={uid} api={api} uid={uid} catalog={catalog} />
          : <div className="vol-box">
            <strong>选择或新建资产</strong>
            <p>用 Profile Definition 定义字段，在 Volume Profile 中按组配置常量、TOD 轨道和 HDR 渐变。</p>
            <small>应用修改后可撤销，也可在保存工程前进入 Play。</small>
          </div>}
      </fieldset>
    </ReadOnly.Provider>
  </>;
}
