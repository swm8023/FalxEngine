import React, { useEffect, useRef } from "react";
import { Icon } from "@/components/Icon";
import { Button } from "@/components/ui";
import type { EngineBridge } from "@/core/engineBridge";
import type { ModelInspection } from "@/core/types";
import {
  attachMotion,
  change,
  choose,
  openEmbedded,
  prefetch,
  search,
  step,
  tickMotion,
  togglePlay,
  useMotion,
} from "@/core/motion";

function Clips() {
  const list = useMotion((s) => s.list);
  const query = useMotion((s) => s.query);
  const clip = useMotion((s) => s.clip);
  const active = useRef<HTMLButtonElement>(null);
  useEffect(() => {
    const row = active.current;
    const box = row?.parentElement;
    if (row && box) {
      const y = row.getBoundingClientRect().top - box.getBoundingClientRect().top;
      if (y < 0 || y + row.offsetHeight > box.clientHeight) box.scrollTop += y - box.clientHeight / 2;
    }
  }, [clip, list]);
  return (
    <>
      <input
        type="search"
        aria-label="搜索动作"
        placeholder="搜索动作名称"
        value={query}
        onChange={(e) => search(e.target.value)}
      />
      <div className="model-list" id="model-clips">
        {!list.length && <div className="model-note">没有匹配的动作</div>}
        {list.map((c) => (
          <button
            className="model-clip"
            key={c.uid}
            data-uid={c.uid}
            ref={clip === c.uid ? active : null}
            aria-pressed={clip === c.uid}
            onClick={() => choose(c.uid)}
          >
            <strong>{c.name}</strong>
            <span>{c.duration.toFixed(2)} s</span>
            <small>
              {c.tracks} 条轨道 · {c.keyframes} 个关键帧
            </small>
          </button>
        ))}
      </div>
    </>
  );
}

function LocalPose() {
  const trs = useMotion((s) => s.frame?.trs);
  return (
    <div className="motion-trs">
      {trs?.map((line, i) => (
        <div key={i}>
          <span>{["位置", "旋转", "缩放"][i]}</span>
          {line.map((v, j) => (
            <code key={j} title={"XYZW"[j]}>
              {v.toFixed(3)}
            </code>
          ))}
        </div>
      ))}
    </div>
  );
}

function JointTree({ model }: { model: ModelInspection }) {
  const query = useMotion((s) => s.jointFilter);
  const info = useMotion((s) => s.info);
  const selected = useMotion((s) => s.selected);
  const ref = useRef<HTMLButtonElement>(null);
  useEffect(() => {
    if (ref.current) ref.current.scrollIntoView({ block: "nearest" });
  }, [selected]);
  const depths = new Map<number, number>();
  return (
    <>
      {model.info?.skins.map((skin, i) => (
        <details className="skin-info" key={i}>
          <summary>
            {skin.name} · {skin.joints.length} 个关节
          </summary>
          <div>绑定网格　{skin.meshes.join("、")}</div>
          <div>
            带权重图元　{skin.weighted_primitives}　逆绑定矩阵　{skin.inverse_bind_matrices ? "有" : "无"}
          </div>
        </details>
      ))}
      <input
        type="search"
        aria-label="搜索骨骼"
        placeholder="搜索关节名称"
        value={query}
        onChange={(e) => change({ jointFilter: e.target.value })}
      />
      <div id="joint-tree" className="model-list">
        {info?.joints.map((j) => {
          const depth = j.parent === null ? 0 : (depths.get(j.parent) ?? 0) + 1;
          depths.set(j.id, depth);
          if (!j.name.toLowerCase().includes(query.trim().toLowerCase())) return null;
          return (
            <button
              key={j.id}
              data-joint={j.id}
              ref={selected === j.id ? ref : null}
              aria-pressed={selected === j.id}
              style={{ paddingLeft: query ? 6 : 6 + depth * 10 }}
              onClick={() =>
                change({
                  selected: j.id,
                  display: useMotion.getState().display === "mesh" ? "both" : useMotion.getState().display,
                })
              }
            >
              <Icon name="locate" size="sm" className="joint-icon" /> {j.name}
            </button>
          );
        })}
      </div>
      <div className="model-note">
        {info?.joints.find((j) => j.id === selected)?.name} · 局部 TRS · 四元数 XYZW
      </div>
      <LocalPose />
    </>
  );
}

export function MotionInspector({ model }: { model: ModelInspection }) {
  const clips = useMotion((s) => s.list.length);
  const info = useMotion((s) => s.info);
  const solo = useMotion((s) => s.solo);
  const hidden = useMotion((s) => s.hidden);
  const hasClips = !!model.animations.length;
  const hasBones = !!model.info?.skins.length;
  const tab = useMotion((s) => s.tab) ?? (hasClips ? "clips" : hasBones ? "joints" : "parts");
  const setTab = (tab: "clips" | "joints" | "parts") => change({ tab });
  return (
    <section className="comp-card motion-inspector">
      <div className="motion-tabs">
        {hasClips && (
          <button aria-pressed={tab === "clips"} onClick={() => setTab("clips")}>
            动作 {clips}
          </button>
        )}
        {hasBones && (
          <button aria-pressed={tab === "joints"} onClick={() => setTab("joints")}>
            骨骼 {info?.joints.length}
          </button>
        )}
        <button aria-pressed={tab === "parts"} onClick={() => setTab("parts")}>
          部件 {info?.parts.length}
        </button>
      </div>
      <div className="comp-card-body">
        {tab === "clips" ? (
          <Clips />
        ) : tab === "joints" ? (
          <JointTree model={model} />
        ) : (
          <>
            <button className="btn" onClick={() => openEmbedded("", "")}>
              显示完整模型
            </button>
            {info?.parts.map((p) => (
              <label key={p.id}>
                <input
                  type="checkbox"
                  checked={
                    !hidden.includes(p.id) &&
                    (!solo || model.sub_assets.some((s) => s.uid === solo && s.source_index === p.mesh))
                  }
                  onChange={(e) =>
                    change({
                      solo: "",
                      hidden: e.target.checked ? hidden.filter((id) => id !== p.id) : [...hidden, p.id],
                    })
                  }
                />{" "}
                {p.name}
              </label>
            ))}
          </>
        )}
      </div>
    </section>
  );
}

function Overlay() {
  const { frame, info, display, selected, names } = useMotion();
  if (!frame || !info) return null;
  const val = (n: number) => n * 100 + "%";
  const line = (a: number[] | null, b: number[] | null, k: number) =>
    a && b && <line key={k} x1={val(a[0])} y1={val(a[1])} x2={val(b[0])} y2={val(b[1])} />;
  return (
    <svg className="motion-overlay">
      <g stroke="var(--text-muted)" opacity=".4">
        {frame.grid.map(([a, b], i) => line(a, b, i))}
      </g>
      <g stroke="var(--warn)" strokeWidth={3}>
        {frame.trail.slice(1).map((b, i) => line(frame.trail[i], b, i))}
      </g>
      {display !== "mesh" && (
        <>
          <g stroke="var(--info)" strokeWidth={2}>
            {info.joints.map(
              (j) => j.parent !== null && line(frame.joints[j.parent], frame.joints[j.id], j.id)
            )}
          </g>
          {info.joints.map((j) => {
            const pt = frame.joints[j.id];
            if (!pt) return null;
            const active = j.id === selected;
            return (
              <g key={j.id}>
                <circle
                  data-joint={j.id}
                  cx={val(pt[0])}
                  cy={val(pt[1])}
                  r={active ? 6 : 3.7}
                  stroke="var(--surface-0)"
                  strokeWidth={1.4}
                  fill={active ? "var(--warn)" : "var(--info)"}
                  onClick={() => change({ selected: j.id, tab: "joints", jointFilter: "" })}
                >
                  <title>{j.name}</title>
                </circle>
                {(names || active) && (
                  <text x={val(pt[0])} y={val(pt[1])} dx="9" dy="4">
                    {j.name}
                  </text>
                )}
              </g>
            );
          })}
        </>
      )}
    </svg>
  );
}

export function MotionViewport({ model, bridge }: { model: ModelInspection; bridge: EngineBridge }) {
  const s = useMotion();
  useEffect(() => {
    void attachMotion(bridge, model);
    let last = performance.now(),
      id = 0,
      dirty = true;
    const invalidate = () => {
      dirty = true;
    };
    const unsubscribe = useMotion.subscribe(invalidate);
    function update(now: number) {
      const state = useMotion.getState();
      if (dirty || state.playing) {
        tickMotion(Math.max(0, Math.min((now - last) / 1000, 0.15)));
        dirty = false;
      }
      last = now;
      id = requestAnimationFrame(update);
    }
    id = requestAnimationFrame(update);
    const resize = new ResizeObserver(invalidate);
    const canvas = document.querySelector("#viewport");
    if (canvas) resize.observe(canvas);
    window.addEventListener("wheel", invalidate);
    const drag = (e: PointerEvent) => {
      if (e.buttons) invalidate();
    };
    window.addEventListener("pointermove", drag);
    return () => {
      cancelAnimationFrame(id);
      resize.disconnect();
      unsubscribe();
      window.removeEventListener("wheel", invalidate);
      window.removeEventListener("pointermove", drag);
    };
  }, [bridge, model]);
  const current = s.list.find((c) => c.uid === s.clip);
  const disabled = !s.ready || !s.list.length;
  const duration = current?.duration ?? 0;
  return (
    <>
      <Overlay />
      <div
        id="motion-controls"
        data-ready={s.ready}
        data-playing={s.playing}
        data-offset={s.frame?.offset.join(",")}
      >
        {s.error && <div role="alert">{s.error}</div>}
        <div className="motion-row">
          <strong id="current-motion">{s.pending ? "加载中…" : current?.name ?? "绑定姿态"}</strong>
          {s.solo && (
            <Button size="sm" onClick={() => openEmbedded("", "")}>
              完整模型
            </Button>
          )}
          {!!s.info?.joints.length && (
            <>
              <select
                aria-label="骨骼显示"
                value={s.display}
                onChange={(e) => change({ display: e.target.value as typeof s.display })}
              >
                <option value="mesh">仅网格</option>
                <option value="both">叠加骨骼</option>
                <option value="bones">仅骨骼</option>
              </select>
              <label>
                <input
                  type="checkbox"
                  checked={s.names}
                  disabled={s.display === "mesh"}
                  onChange={(e) => change({ names: e.target.checked })}
                />
                名称
              </label>
            </>
          )}
          {!!s.clips.length && (
            <>
              <label title={s.info?.root == null ? "无法确定运动根节点，保留源姿态" : "关闭后保持原地运动"}>
                <input
                  type="checkbox"
                  disabled={s.info?.root == null}
                  checked={s.motion}
                  onChange={(e) => change({ motion: e.target.checked })}
                />
                Root Motion
              </label>
              <label>
                <input
                  type="checkbox"
                  disabled={!s.motion}
                  checked={s.motion && s.follow}
                  onChange={(e) => change({ follow: e.target.checked })}
                />
                跟随
              </label>
            </>
          )}
        </div>
        {!!s.clips.length && (
          <>
            <div className="motion-row">
              <input
                type="range"
                aria-label="时间轴"
                min={0}
                max={duration}
                step="any"
                value={s.time}
                disabled={!duration || s.pending}
                onPointerDown={() => change({ playing: false })}
                onChange={(e) => change({ playing: false, time: +e.target.value })}
              />
              <output>
                {s.time.toFixed(2)} / {duration.toFixed(2)} s
              </output>
            </div>
            <div className="motion-row">
              <Button
                size="sm"
                iconOnly
                aria-label="上一步"
                title="上一帧"
                disabled={!current || s.pending}
                onClick={() => step(false)}
              >
                <Icon name="chevronLeft" size="sm" />
              </Button>
              <Button
                id="motion-play"
                size="sm"
                variant="primary"
                iconOnly
                aria-label={s.playing ? "暂停" : "播放"}
                title={s.playing ? "暂停" : "播放"}
                disabled={disabled}
                onClick={togglePlay}
              >
                <Icon name={s.playing ? "pause" : "play"} size="sm" />
              </Button>
              <Button
                size="sm"
                iconOnly
                aria-label="下一步"
                title="下一帧"
                disabled={!current || s.pending}
                onClick={() => step(true)}
              >
                <Icon name="chevronRight" size="sm" />
              </Button>
              <Button
                size="sm"
                iconOnly
                aria-label="停止"
                title="停止"
                disabled={!current}
                onClick={() => change({ playing: false, time: 0 })}
              >
                <Icon name="stop" size="sm" />
              </Button>
              <select
                aria-label="播放模式"
                value={s.mode}
                onChange={(e) => {
                  change({ mode: e.target.value as typeof s.mode });
                  prefetch();
                }}
              >
                <option value="once">单次</option>
                <option value="repeat">单段循环</option>
                <option value="order">顺序播放</option>
                <option value="all">全部循环</option>
              </select>
              <select aria-label="速度" value={s.speed} onChange={(e) => change({ speed: +e.target.value })}>
                {[0.25, 0.5, 1, 1.5, 2].map((v) => (
                  <option value={v} key={v}>
                    {v}×
                  </option>
                ))}
              </select>
              <Button
                size="sm"
                variant="ghost"
                className="motion-reset-btn"
                disabled={!s.ready}
                onClick={() => choose("")}
              >
                <Icon name="reset" size="sm" />
                <span>恢复绑定姿态</span>
              </Button>
            </div>
          </>
        )}
      </div>
    </>
  );
}
