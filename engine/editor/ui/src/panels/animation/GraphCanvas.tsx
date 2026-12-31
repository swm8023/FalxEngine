import React, { useId, useLayoutEffect, useRef, useState } from "react";
import { createPortal } from "react-dom";
import { clamp, type Pair } from "@/core/animationGraph";
import { commandRegistry } from "@/core/commandRegistry";
import { WindowControls } from "@/shell/WindowControls";
import { Pick } from "./Fields";
import { NodeInspector, useNodeEditor, type NodeEditor, type StateProps } from "./StateEditor";
import "@/styles/animation-nodes.css";

const width = 140, height = 54;
type Point = { x: number; y: number };
type Camera = Point & { scale: number };
type Node = NodeEditor["nodes"][number] & Point;
type Gesture = {
  id: number; start: Point; camera: Camera;
} & ({ kind: "pan" } | { kind: "move" | "connect"; node: Node });

function positions(editor: NodeEditor): Node[] {
  const { layout = {} } = editor.props.source;
  const occupied: Pair[] = Object.values(layout);
  let next = 0;
  // Keep auto-placed nodes clear of positions saved by earlier drags.
  return editor.nodes.map(node => {
    if (Object.hasOwn(layout, node.name)) {
      const [x, y] = layout[node.name];
      return { ...node, x, y };
    }
    let x: number, y: number;
    do {
      x = next % 2 * 194;
      y = Math.floor(next++ / 2) * 102;
    } while (occupied.some(([a, b]) => Math.abs(x - a) < width + 12 && Math.abs(y - b) < height + 12));
    occupied.push([x, y]);
    return { ...node, x, y };
  });
}

function fit(nodes: Node[], w: number, h: number): Camera {
  const xs = nodes.map(n => n.x), ys = nodes.map(n => n.y);
  const x = Math.min(...xs), y = Math.min(...ys);
  const dx = Math.max(...xs) + width - x, dy = Math.max(...ys) + height - y;
  const scale = Math.min(w / (dx + 72), h / (dy + 76), 1.5);
  return { x: (w - dx * scale) / 2 - x * scale, y: (h - dy * scale) / 2 - y * scale, scale };
}

function zoom(c: Camera, amount: number, x: number, y: number) {
  const scale = clamp(c.scale * amount, 0.08, 3);
  return { x: x - (x - c.x) * scale / c.scale, y: y - (y - c.y) * scale / c.scale, scale };
}

// Route returning edges around the cards. Offset parallel edges so that each
// condition set can be selected directly, including opposite directions.
function route(from: Node, to: Point, order = 0) {
  const x = from.x + width, y = from.y + height / 2;
  const a = to.x, b = to.y + height / 2;
  const start = "M" + x + " " + y;
  if (a > x) {
    const mid = (x + a) / 2;
    return start + " C" + [mid, y - order * 22, mid, b - order * 22, a, b].join(" ");
  }
  const bend = 32 + order * 18;
  const via = Math.abs(y - b) > height + 20 ? (y + b) / 2 - order * 13 : Math.min(y, b) - height / 2 - 21 - order * 16;
  return start + " C" + [x + bend, y, x + bend, via, x, via].join(" ") + " H" + a +
    " C" + [a - bend, via, a - bend, b, a, b].join(" ");
}

function Viewport({ editor, children }: { editor: NodeEditor; children: React.ReactNode }) {
  const { source, edit } = editor.props;
  const arrow = useId();
  const svg = useRef<SVGSVGElement>(null);
  const gesture = useRef<Gesture | null>(null);
  const [size, setSize] = useState({ w: 320, h: 245 });
  const [view, setView] = useState<Camera>();
  const [moving, setMoving] = useState<Node>();
  const [wire, setWire] = useState<{ from: Node; end: Point }>();
  const [collapsed, setCollapsed] = useState<Set<string>>(() => new Set());
  const [focusGroup, setFocusGroup] = useState<string | null>(null);
  const layout = React.useMemo(() => positions(editor), [source.states, source.groups, source.layout]);
  const allNodes = moving ? layout.map(n => n.name === moving.name ? moving : n) : layout;
  const groups = source.groups ?? [];
  const hiddenMembers = new Set<string>();
  const collapseOwner = new Map<string, string>();
  const collectDescendants = (groupName: string, owner: string) => {
    const grp = groups.find(g => g.name === groupName);
    if (!grp) return;
    for (const m of grp.members) {
      if (!hiddenMembers.has(m)) {
        hiddenMembers.add(m);
        collapseOwner.set(m, owner);
        collectDescendants(m, owner);
      }
    }
  };
  for (const name of collapsed) collectDescendants(name, name);
  const focusedSet = React.useMemo(() => {
    if (!focusGroup) return null;
    const grp = groups.find(g => g.name === focusGroup);
    if (!grp) return null;
    const set = new Set<string>([grp.name]);
    const walk = (name: string) => {
      const g = groups.find(item => item.name === name);
      if (!g) return;
      for (const m of g.members) {
        if (!set.has(m)) {
          set.add(m);
          walk(m);
        }
      }
    };
    walk(grp.name);
    return set;
  }, [focusGroup, groups]);
  const nodes = allNodes.filter(n => !hiddenMembers.has(n.name) && (!focusedSet || focusedSet.has(n.name)));
  const lookup = new Map(nodes.map(n => [n.name, n]));
  const resolveVisual = (name: string) => lookup.get(name) ?? lookup.get(collapseOwner.get(name) ?? "");
  const toggleCollapse = (groupName: string) => {
    setCollapsed(prev => {
      const next = new Set(prev);
      if (next.has(groupName)) next.delete(groupName);
      else next.add(groupName);
      return next;
    });
  };
  const camera = view ?? fit(nodes.length ? nodes : layout, size.w, size.h);
  const { x, y, scale } = camera;
  const selected = editor.edge == null ? undefined : source.transitions[editor.edge];
  const activeTransition = editor.props.frame?.graph.transition ?? null;
  const parallel = new Map<string, number>();
  const hit = (p: Point) => nodes.find(n => n.name !== "*" && p.x >= n.x - 9 && p.x <= n.x + width + 9
    && p.y >= n.y && p.y <= n.y + height);

  useLayoutEffect(() => {
    const el = svg.current!;
    const resize = new ResizeObserver(() => {
      if (el.clientWidth && el.clientHeight) setSize({ w: el.clientWidth, h: el.clientHeight });
    });
    resize.observe(el);
    return () => resize.disconnect();
  }, []);
  useLayoutEffect(() => {
    const el = svg.current!;
    const wheel = (e: WheelEvent) => {
      if (gesture.current) return;
      e.preventDefault();
      const r = el.getBoundingClientRect();
      setView(c => zoom(c ?? fit(layout, size.w, size.h), e.deltaY < 0 ? 1.12 : 1 / 1.12, e.clientX - r.left, e.clientY - r.top));
    };
    el.addEventListener("wheel", wheel, { passive: false });
    return () => el.removeEventListener("wheel", wheel);
  }, [layout, size]);

  const cancel = () => {
    gesture.current = null;
    setWire(undefined);
    setMoving(undefined);
  };
  const down = (e: React.PointerEvent<SVGSVGElement>) => {
    if (e.button !== 0 || gesture.current) return;
    const target = e.target as Element;
    const edge = target.closest<SVGGElement>("[data-edge]")?.dataset.edge;
    const node = lookup.get(target.closest<SVGGElement>("[data-node]")?.dataset.node ?? "");
    e.currentTarget.focus({ preventScroll: true });
    if (edge !== undefined) {
      editor.go(source.transitions[+edge].from, +edge);
      return;
    }
    const port = target.hasAttribute("data-port");
    if (node && !port && editor.link) {
      editor.choose(node.name);
      return;
    }
    e.currentTarget.setPointerCapture(e.pointerId);
    const start = { x: e.clientX, y: e.clientY };
    const base = { id: e.pointerId, start, camera };
    if (node) {
      editor.go(node.name);
      gesture.current = { ...base, kind: port ? "connect" : "move", node };
    } else {
      editor.setLink(false);
      gesture.current = { ...base, kind: "pan" };
    }
  };
  const pointer = (e: React.PointerEvent<SVGSVGElement>, finish: boolean) => {
    const drag = gesture.current;
    if (!drag || drag.id !== e.pointerId) return;
    const dx = e.clientX - drag.start.x, dy = e.clientY - drag.start.y;
    const c = drag.camera;
    if (Math.hypot(dx, dy) < 3) {
      if (finish && drag.kind === "connect") editor.go(drag.node.name, undefined, true);
      if (!finish) { setWire(undefined); setMoving(undefined); }
    } else if (drag.kind === "pan") {
      setView({ x: c.x + dx, y: c.y + dy, scale: c.scale });
    } else if (drag.kind === "move") {
      const { node } = drag;
      const x = Math.round(node.x + dx / c.scale), y = Math.round(node.y + dy / c.scale);
      setView(c);
      if (!finish) setMoving({ ...node, x, y });
      else edit(g => {
        // Freeze the untouched auto positions, including the global source,
        // so dropping one card never shuffles another.
        const initial = Object.fromEntries(layout.map(n => [n.name, [n.x, n.y] as Pair]));
        g.layout = { ...initial, ...g.layout, [node.name]: [x, y] };
      });
    } else {
      const r = e.currentTarget.getBoundingClientRect();
      const end = { x: (e.clientX - r.left - c.x) / c.scale, y: (e.clientY - r.top - c.y) / c.scale };
      const to = hit(end);
      if (!finish) setWire({ from: drag.node, end });
      else if (to) editor.connect(drag.node.name, to.name);
    }
    if (finish) cancel();
  };
  const key = (e: React.KeyboardEvent<SVGSVGElement>) => {
    if (e.key === "Escape") {
      cancel();
      editor.setLink(false);
    } else if (e.key === "Delete" || e.key === "Backspace") {
      if (!e.repeat && !gesture.current && editor.edge != null) editor.removeEdge(editor.edge);
    } else if (e.key === "Enter" || e.key === " ") {
      const target = e.target as SVGGElement;
      if (target.dataset.node) editor.choose(target.dataset.node);
      if (target.dataset.edge) editor.go(source.transitions[+target.dataset.edge].from, +target.dataset.edge);
    } else return;
    e.preventDefault();
    e.stopPropagation();
  };
  const target = wire && hit(wire.end);
  const changeZoom = (amount: number) => setView(zoom(camera, amount, size.w / 2, size.h / 2));
  return <div className="agn-viewport">
    <div className="ag-tools">
      <button aria-label="缩小画布" onClick={() => changeZoom(0.8)}>−</button>
      <output>{Math.round(scale * 100)}%</output>
      <button aria-label="放大节点" onClick={() => changeZoom(1.25)}>＋</button>
      <button onClick={() => setView(undefined)} title="显示全部节点">适应</button>
      {focusGroup && (
        <button type="button" onClick={() => { setFocusGroup(null); setView(undefined); }}>
          ← 返回全部 ({focusGroup})
        </button>
      )}
      <div className="ag-fill" />
      {children}
    </div>
    <svg ref={svg} className="agn-canvas" tabIndex={0} aria-label="动画状态图"
      style={{ backgroundSize: 20 * scale + "px " + 20 * scale + "px", backgroundPosition: x + "px " + y + "px" }}
      onKeyDown={key} onPointerDown={down} onPointerMove={e => pointer(e, false)}
      onPointerUp={e => pointer(e, true)} onPointerCancel={cancel} onLostPointerCapture={cancel}>
      <defs>
        <marker id={arrow} markerWidth="9" markerHeight="9" refX="8" refY="4.5" orient="auto" markerUnits="userSpaceOnUse">
          <path d="M0 0 L9 4.5 L0 9 Z" fill="context-stroke" />
        </marker>
      </defs>
      <g transform={"translate(" + x + " " + y + ") scale(" + scale + ")"}>
        {groups.map(g => {
          if (collapsed.has(g.name)) return null;
          const memberNodes = [lookup.get(g.name), ...g.members.map(m => lookup.get(m))].filter((n): n is Node => !!n);
          if (memberNodes.length < 2) return null;
          const padX = 18, padTop = 28, padBottom = 16;
          const minX = Math.min(...memberNodes.map(n => n.x)) - padX;
          const minY = Math.min(...memberNodes.map(n => n.y)) - padTop;
          const maxX = Math.max(...memberNodes.map(n => n.x + width)) + padX;
          const maxY = Math.max(...memberNodes.map(n => n.y + height)) + padBottom;
          const isLiveGroup = editor.live.has(g.name) || g.members.some(m => editor.live.has(m));
          return (
            <g key={"box:" + g.name} className="agn-group-box" data-live={isLiveGroup}
              onDoubleClick={(ev) => { ev.stopPropagation(); setFocusGroup(focusGroup === g.name ? null : g.name); setView(undefined); }}>
              <rect x={minX} y={minY} width={maxX - minX} height={maxY - minY} rx="10"
                fill="color-mix(in srgb, var(--surface-elevated) 40%, transparent)"
                stroke={isLiveGroup ? "var(--accent)" : "var(--border-strong)"}
                strokeDasharray="6 4" strokeWidth={1.5} />
              <text x={minX + 10} y={minY + 17} fill="var(--text-secondary)" fontSize="11" fontWeight="600">
                分组 · {g.name} ({g.members.length}) · 双击下钻
              </text>
            </g>
          );
        })}
        {source.groups?.map(g => {
          const parent = lookup.get(g.name);
          return parent && !collapsed.has(g.name) && g.members.map(member => {
            const child = lookup.get(member);
            return child && <line key={g.name + "/" + member} className="agn-membership" data-entry={g.initial === member}
              x1={parent.x + width / 2} y1={parent.y + height / 2}
              x2={child.x + width / 2} y2={child.y + height / 2} />;
          });
        })}
        {source.transitions.map((t, i) => {
          const start = resolveVisual(t.from), end = resolveVisual(t.to);
          if (!start || !end || start.name === end.name) return null;
          const pair = JSON.stringify([start.name, end.name]);
          const order = parallel.get(pair) ?? 0;
          parallel.set(pair, order + 1);
          const d = route(start, end, order);
          const isLiveEdge = !!activeTransition && activeTransition.from === t.from && activeTransition.to === t.to;
          const pct = isLiveEdge ? Math.round(activeTransition.progress * 100) : null;
          const label = t.from + " → " + t.to + " · " + t.duration + "s" + (t.interrupt ? " · 可打断" : "") + (pct != null ? ` · ${pct}%` : "");
          return <g className="agn-edge" key={i} data-edge={i} tabIndex={0} role="button" aria-label={label}
            aria-pressed={i === editor.edge} data-interrupt={!!t.interrupt} data-live={isLiveEdge}>
            <title>{label}</title>
            <path d={d} className="agn-hit" />
            <path d={d} className="agn-line" markerEnd={"url(#" + arrow + ")"}
              style={isLiveEdge ? { stroke: "var(--accent)", strokeWidth: 3 } : undefined} />
          </g>;
        })}
        {wire && <path className="agn-wire" d={route(wire.from, { x: wire.end.x, y: wire.end.y - height / 2 })}
          markerEnd={"url(#" + arrow + ")"} />}
        {nodes.map(n => {
          const entry = n.name === source.initial;
          const global = n.kind === "global";
          const isGroup = n.kind === "group";
          const isCollapsed = isGroup && collapsed.has(n.name);
          const title = global ? "任意状态" : n.name;
          const text = (entry ? "▶ " : "") + (isCollapsed ? "▸ " : isGroup ? "▾ " : "") + title;
          const limit = /[^\x00-\x7F]/.test(title) ? 8 : 14;
          return <g key={n.name} className="agn-node" data-node={n.name} data-kind={n.kind} role="button" tabIndex={0}
            aria-label={title} aria-pressed={editor.from === n.name} data-live={editor.live.has(n.name)}
            data-target={target === n && n.name !== wire?.from.name} transform={"translate(" + n.x + " " + n.y + ")"}
            onDoubleClick={(ev) => {
              if (!isGroup) return;
              ev.stopPropagation();
              toggleCollapse(n.name);
            }}>
            <title>{title} · {n.detail}{isGroup ? " · 双击折叠/展开" : ""}</title>
            <rect width={width} height={height} rx="7" />
            <text x="13" y="22">{text.length > limit ? text.slice(0, limit) + "…" : text}</text>
            <text x="13" y="41" className="agn-subtitle">{isCollapsed ? n.detail + " · 已折叠" : n.detail}</text>
            {!global && <circle cx="0" cy={height / 2} r="4" className="agn-in" />}
            <circle data-port="out" cx={width} cy={height / 2} r="7">
              <title>拖到目标节点创建转移</title>
            </circle>
          </g>;
        })}
      </g>
    </svg>
    <div className="ag-row agn-hint">
      {selected ? <>
        <strong>{selected.from} → {selected.to}</strong>
        <button onClick={() => editor.removeEdge(editor.edge!)}>删除连线</button>
      </> : <small>{wire || editor.link ? "连接到目标节点 · Esc 取消" : "拖动节点或空白处平移 · 从右端圆点拖出连线"}</small>}
    </div>
  </div>;
}

function Inspector({ editor }: { editor: NodeEditor }) {
  return <NodeInspector editor={editor}>
    <Pick label="节点" options={editor.nodes} value={editor.from ?? ""} change={editor.choose} />
  </NodeInspector>;
}

// A popup owns its DOM and camera, while React keeps the same editor and
// history as the docked viewport. Native hosts also need their own caption.
function popupHost() {
  const child = window.open("", "_blank", "popup=yes,resizable=yes,width=1180,height=760");
  if (!child) return null;
  try {
    const doc = child.document;
    doc.title = "动画状态图 · FalxEngine";
    doc.documentElement.className = document.documentElement.className;
    doc.documentElement.style.cssText = document.documentElement.style.cssText;
    doc.body.className = document.body.className + " tool-window";
    for (const node of document.head.querySelectorAll('link[rel="stylesheet"],style')) {
      doc.head.append(doc.importNode(node, true));
    }
    return doc.body;
  } catch {
    child.close();
    return null;
  }
}

export function GraphCanvas(props: StateProps) {
  const editor = useNodeEditor(props);
  const dialog = useRef<HTMLDialogElement>(null);
  const [popup, setPopup] = useState<HTMLElement | null>(null);
  const [expanded, setExpanded] = useState(false);
  const child = popup?.ownerDocument.defaultView;
  const enlarge = () => {
    setExpanded(true);
    dialog.current?.showModal();
  };
  const pop = () => {
    if (child && !child.closed) return child.focus();
    const host = popupHost();
    if (host) setPopup(host);
    else enlarge();
  };
  useLayoutEffect(() => {
    if (!child) return;
    const close = () => setPopup(null);
    const shortcut = (e: KeyboardEvent) => {
      if (!e.ctrlKey && !e.metaKey) return;
      const key = e.key.toLowerCase();
      if (key !== "z" && key !== "y" && key !== "s") return;
      const element = e.target as HTMLInputElement;
      if (key === "s") element.blur?.();
      else if (element.type === "number") return;
      e.preventDefault();
      commandRegistry.execute(key === "s" ? "project.save" : key === "y" || e.shiftKey ? "editor.redo" : "editor.undo");
    };
    const dispose = () => {
      child.removeEventListener("pagehide", close);
      child.removeEventListener("keydown", shortcut);
      child.close();
    };
    child.addEventListener("pagehide", close);
    child.addEventListener("keydown", shortcut);
    window.addEventListener("pagehide", dispose);
    return () => {
      window.removeEventListener("pagehide", dispose);
      dispose();
    };
  }, [child]);
  const large = (close: () => void) => <div className="ag-stage agn-large">
    <Viewport editor={editor}>
      <button onClick={() => commandRegistry.execute("editor.undo")}>撤销</button>
      <button onClick={() => commandRegistry.execute("editor.redo")}>重做</button>
      <button onClick={close}>收起画布</button>
    </Viewport>
    <div className="ag-scroll"><Inspector editor={editor} /></div>
  </div>;
  return <>
    <Viewport editor={editor}>
      <button onClick={enlarge}>放大画布</button>
      <button onClick={pop}>{child ? "定位窗口" : "弹出画布"}</button>
    </Viewport>
    <Inspector editor={editor} />
    <dialog ref={dialog} aria-label="放大动画状态图" className="agn-dialog" onClose={() => setExpanded(false)}>
      {expanded && large(() => dialog.current?.close())}
    </dialog>
    {popup && child && createPortal(<>
      <header className="panel-header">
        <strong>动画状态图</strong><span className="panel-header-spacer" />
        <WindowControls target={child} />
      </header>
      {large(() => setPopup(null))}
    </>, popup)}
  </>;
}
