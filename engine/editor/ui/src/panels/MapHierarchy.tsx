import React, { useEffect, useRef, useState, useSyncExternalStore } from "react";
import { Icon } from "@/components/Icon";
import { useEditorStore } from "@/core/editorStore";
import { useConsoleStore } from "@/core/consoleStore";
import { useWorkbenchStore } from "@/core/workbenchStore";
import type { MapClient } from "@/core/mapClient";
import type { TreeNode } from "@/core/worldHierarchy";

const height = 25;

export function MapHierarchy({ maps }: { maps: MapClient }) {
  const bridge = useEditorStore(s => s.bridge)!;
  const play = useEditorStore(s => s.playStatus !== "editing");
  const readOnly = useEditorStore(s => s.isReadOnly) || play;
  const scroll = useRef<HTMLDivElement>(null);
  const [search, setSearch] = useState("");
  const [offset, setOffset] = useState(0);
  const [rows, setRows] = useState(40);
  useSyncExternalStore(maps.listen, maps.snapshot);
  useEffect(() => maps.watch("hierarchy"), [maps]);
  useEffect(() => {
    const div = scroll.current!;
    const observer = new ResizeObserver(() => setRows(Math.ceil(div.clientHeight / height) + 8));
    observer.observe(div);
    return () => observer.disconnect();
  }, []);
  const { tree } = maps;
  const count = tree.count(search);
  const start = Math.max(0, Math.min(offset - 4, count - rows));
  const run = (action: () => void) => {
    try { action(); maps.refresh(); }
    catch (error) { useConsoleStore.getState().push(String(error), "error"); }
  };
  function select(node: TreeNode) {
    const state = useEditorStore.getState();
    if (!play && state.activeTabId !== "scene") state.activateTab("scene");
    if (!play && /^\d+$/.test(node.key)) state.selectEntity(Number(node.key));
    else {
      if (!play) useEditorStore.setState({ selectedEntityId:null, selectedAssetUid:null });
      maps.select(node.key);
    }
    const wb = useWorkbenchStore.getState();
    if (!wb.focusMode && (!wb.rightOpen || wb.rightPanel !== "inspector")) {
      wb.setRegionOpen("right", true);
      useWorkbenchStore.setState({rightPanel:"inspector"});
    }
  }
  const current = tree.selected;
  const cell = current?.cell && maps.cells[current.cell];
  const pinKey = current && (cell ? "cell:" + current.cell : current.key);
  const pinned = !!pinKey && maps.pins.has(pinKey);
  function pin() {
    if (!current || !pinKey) return;
    if (cell) bridge.pinStreamingCell?.(cell, !pinned);
    else bridge.requestStreaming?.(current.key, pinned ? "unpin_entity" : "pin_entity");
    if (pinned) maps.pins.delete(pinKey);
    else maps.pins.add(pinKey);
    maps.notify();
  }
  return <>
    <div className="panel-header">
      <div className="panel-title">{play ? "运行层级 · 只读" : "场景层级"}</div>
      <span className="tree-tag">{count}</span>
      <div className="panel-header-spacer" />
      <button className="btn ghost xs" title="收起场景层级" onClick={() => useWorkbenchStore.getState().setRegionOpen("left",false)}>‹</button>
    </div>
    <div className="panel-toolbar">
      <div className="search-wrap"><Icon name="search" size="sm"/>
        <input type="search" placeholder="搜索实体" value={search} onChange={e => setSearch(e.target.value)} />
      </div>
      {!play && current && (cell || current.live?.path) &&
        <button className="btn xs" onClick={() => run(pin)}>{pinned ? "取消固定" : "固定"}{cell ? " Cell" : "实体"}</button>}
    </div>
    {maps.error && <div className="prop-diagnostic warn" role="alert">{maps.error}
      <button className="btn xs" onClick={() => maps.retry()}>重试</button></div>}
    <div className="tree-scroll" ref={scroll} onScroll={e => setOffset(Math.floor(e.currentTarget.scrollTop / height))}>
      <div style={{height: count * height, position:"relative"}}>
        {tree.window(start,rows,search).map(({node, depth}, i) => {
          const { key, live } = node;
          const cold = !live && !!node.cell;
          return <div key={key} data-id={key} data-loaded={!!live}
            className={"tree-row" + (current === node ? " selected" : "") + (cold ? " dimmed" : "")}
            style={{position:"absolute", top:(start+i)*height, left:0, right:0, paddingLeft:depth*14}}
            onClick={() => select(node)}
            onDoubleClick={() => !play && run(() => {
              if (/^\d+$/.test(key)) bridge.focusEntity?.(Number(key),1);
              else maps.focus(key);
            })}>
            <button className={"tree-caret" + (!tree.hasChildren(key) ? " leaf" : "") + (tree.expanded(key) ? "" : " collapsed")}
              onClick={e => { e.stopPropagation(); tree.toggle(key); maps.notify(); }}>
              <Icon name="chevronDown" size="sm"/>
            </button>
            <Icon name={tree.hasChildren(key) ? "folder" : "cube"} size="sm"/>
            <span className="tree-name" title={node.name + " · " + key}>{node.name}</span>
            <span className="tree-tag" title={node.cell ?? key}>{cold ? "未流入" : live?.level ? "Level" : live ? "驻留" : "分区"}</span>
            {live && <button className={"tree-vis" + (live.visible === false ? " is-hidden" : "")}
              disabled={readOnly || live.path?.length !== 1}
              title={live.visible === false ? "显示" : "隐藏"}
              onClick={e => { e.stopPropagation(); run(() => {
                bridge.setVisibility(Number(key),live.visible === false);
                useEditorStore.getState().syncFromBridge();
              }); }}><Icon name={live.visible === false ? "eyeOff" : "eye"} size="sm"/></button>}
          </div>;
        })}
      </div>
    </div>
  </>;
}
