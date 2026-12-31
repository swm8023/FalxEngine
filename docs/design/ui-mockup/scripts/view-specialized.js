/* ==========================================================================
   View 4: Specialized Visualizations & Popout Tool Window Shell v1.0
   - Unified RenderGraph DAG & Animation PoseGraph (Cobalt Accent + Teal Live Flow)
   - Unified Profiler & Animation Timeline
   - High-Density ECS & Streaming Tables
   - Independent Secondary-Screen Popout Tool Window Frame
   ========================================================================== */
(function (global) {
  "use strict";
  const NS = (global.FalxMockup = global.FalxMockup || {});

  const sp = {
    graphMode: "pose", // "pose" | "rg"
    selectedNode: "blend",
  };

  function renderSpecialized(root) {
    const isPose = sp.graphMode === "pose";
    const nodes = isPose
      ? [
          { id: "clip_run",  x: 24,  y: 34,  title: "Clip · RunForward",  tone: "var(--kind-anim-graph)", meta: "0.84s · 权重 0.74", live: 74 },
          { id: "clip_aim",  x: 24,  y: 138, title: "Slot · UpperAim",    tone: "var(--kind-shader)",     meta: "Layered Mask · 1.00", live: 100 },
          { id: "blend",     x: 246, y: 84,  title: "Blend2D · Locomotion",tone: "var(--kind-material)",  meta: "Speed=4.96 · Turn=18°", live: 88 },
          { id: "ik_foot",   x: 468, y: 84,  title: "Foot IK · Ground",   tone: "var(--kind-anim)",       meta: "2-Bone · 误差 0.2mm", live: 96 },
          { id: "output",    x: 684, y: 84,  title: "Final Pose Output",  tone: "var(--kind-anim-graph)", meta: "64 骨骼 → GPU 蒙皮", live: 100 },
        ]
      : [
          { id: "shadow",    x: 24,  y: 34,  title: "ShadowMapPass",      tone: "var(--warn)",            meta: "2048² · 0.82 ms" },
          { id: "gbuffer",   x: 24,  y: 138, title: "GBufferOpaquePass",  tone: "var(--accent)",          meta: "4×32b · 1.74 ms" },
          { id: "deferred",  x: 256, y: 84,  title: "DeferredLighting",   tone: "var(--kind-material)",   meta: "Compute · 1.12 ms" },
          { id: "culled",    x: 256, y: 186, title: "PlanarCapture (裁)", tone: "var(--text-muted)",      meta: "EmptyList Culled", culled: true },
          { id: "post",      x: 492, y: 84,  title: "Post + ToneMap + UI",tone: "var(--ok)",              meta: "Merged · 0.94 ms" },
        ];
    const edges = isPose
      ? [
          { from: "clip_run", to: "blend", cls: "anim-live" },
          { from: "clip_aim", to: "blend", cls: "anim-live" },
          { from: "blend", to: "ik_foot", cls: "selected" },
          { from: "ik_foot", to: "output", cls: "anim-live" },
        ]
      : [
          { from: "shadow", to: "deferred", cls: "raw" },
          { from: "gbuffer", to: "deferred", cls: "raw" },
          { from: "deferred", to: "post", cls: "war" },
        ];
    const nodeById = {};
    nodes.forEach(function (n) { nodeById[n.id] = n; });
    const wiresSvg = edges.map(function (ed) {
      const a = nodeById[ed.from];
      const b = nodeById[ed.to];
      if (!a || !b) return "";
      const x1 = a.x + 168;
      const y1 = a.y + 40;
      const x2 = b.x;
      const y2 = b.y + 40;
      const dx = Math.max(24, Math.abs(x2 - x1) * 0.48);
      return '<path class="ng-wire ' + ed.cls + '" d="M ' + x1 + " " + y1 + " C " + (x1 + dx) + " " + y1 + ", " + (x2 - dx) + " " + y2 + ", " + x2 + " " + y2 + '"/>';
    }).join("");
    const activeNode = nodes.find(function (n) { return n.id === sp.selectedNode; }) || nodes[2];

    root.innerHTML =
      '<div class="gallery-page">' +
        '<div class="gallery-hero">' +
          '<div>' +
            '<h1>专项可视化视图与副屏弹出工具窗</h1>' +
            '<p>所有节点图、时间轴与数据表严格收归统一深炭曜石画布与唯一主蓝 <code>--accent</code> 交互体系；青绿 <code>--kind-anim-graph</code> 仅作动画姿态活跃流标识。</p>' +
          "</div>" +
          '<div class="sub-tabs">' +
            '<button type="button" class="sub-tab-btn' + (isPose ? " active" : "") + '" data-gmode="pose">Animation PoseGraph</button>' +
            '<button type="button" class="sub-tab-btn' + (!isPose ? " active" : "") + '" data-gmode="rg">RenderGraph v2 DAG</button>' +
          "</div>" +
        "</div>" +

        /* 1. Unified Node Graph */
        '<section class="gallery-section">' +
          '<div class="gallery-section-head"><h2>' + NS.icon("activity", "md", "color:" + (isPose ? "var(--kind-anim-graph)" : "var(--accent)")) + (isPose ? "Animation PoseGraph（统一主蓝选中 + 青绿活跃流）" : "RenderGraph v2 DAG（RAW / WAR / Culled 依赖）") + '</h2><span class="gallery-section-desc">点击任意节点检查右侧参数</span></div>' +
          '<div class="ng-shell" style="height:290px;">' +
            '<div class="ng-main">' +
              '<div class="ng-toolbar">' +
                '<button type="button" class="btn primary sm">' + NS.icon("plus", "sm") + (isPose ? "插入节点" : "抓取单帧") + "</button>" +
                '<button type="button" class="btn sm">' + NS.icon("focus", "sm") + "适配画布</button>" +
                '<div class="v-sep"></div>' +
                '<span class="fx-pill ' + (isPose ? "accent" : "ok") + '"><span class="fx-pill-dot"></span>' + (isPose ? "选中态 = --accent 钴蓝 · 活跃流 = --kind-anim-graph 青绿" : "11 Alive · 1 Culled · 0 Redundant Barrier") + "</span>" +
              "</div>" +
              '<div class="ng-canvas">' +
                '<div class="ng-stage">' +
                  '<svg class="ng-wires" width="880" height="256">' + wiresSvg + "</svg>" +
                  nodes.map(function (n) {
                    return '<div class="ng-node' + (n.id === activeNode.id ? " selected" : "") + (n.culled ? " culled" : "") + '" data-ng-node="' + n.id + '" style="left:' + n.x + "px;top:" + n.y + "px;--node-tone:" + n.tone + ';">' +
                      '<span class="ng-port in"></span><span class="ng-port out"></span>' +
                      '<div class="ng-node-head"><span>' + n.title + "</span></div>" +
                      '<div class="ng-node-body"><span class="mono-num">' + n.meta + "</span>" +
                        (n.live ? '<div class="ng-node-live-bar"><div class="ng-node-live-fill" style="width:' + n.live + '%;"></div></div>' : "") +
                      "</div>" +
                    "</div>";
                  }).join("") +
                "</div>" +
              "</div>" +
            "</div>" +
            '<div class="ng-side">' +
              '<div class="panel-header"><div class="panel-title">节点检视 · ' + NS.escHtml(activeNode.title) + "</div></div>" +
              '<div class="inspector-scroll">' +
                '<div class="prop-row"><span class="prop-label-text">节点 ID</span><span class="mono-num">' + activeNode.id + "</span></div>" +
                '<div class="prop-row"><span class="prop-label-text">摘要</span><span class="mono-num">' + activeNode.meta + "</span></div>" +
                '<div class="prop-row"><span class="prop-label-text">混合平滑</span><div class="prop-slider" data-min="0" data-max="1"><div class="prop-slider-track-wrap"><div class="prop-slider-fill" style="width:45%;"></div><div class="prop-slider-overlay"><span>0s</span><span>1s</span></div></div><div class="drag-num"><input type="number" value="0.18"></div></div></div>' +
                '<div class="fx-banner info">' + NS.icon("info", "sm") + '<span class="fx-banner-body">主按钮与聚焦框均已收敛为统一 <code>--accent</code>。</span></div>' +
              "</div>" +
            "</div>" +
          "</div>" +
        "</section>" +

        /* 2. Popout Tool Window Shell + Timeline */
        '<section class="gallery-section">' +
          '<div class="gallery-section-head"><h2>' + NS.icon("externalLink", "md") + '副屏独立弹出工具窗（PanelWindows Tool Window 壳 + Profiler 时间轴）</h2><span class="gallery-section-desc">保留 30px 标题栏、「停靠」按钮与原生 WindowControls，独立 Document 浮层遵守 ownerDocument 红线</span></div>' +
          '<div class="tool-window-frame">' +
            '<div class="tool-window-header">' +
              NS.icon("gauge", "sm", "color:var(--accent-text)") +
              '<strong style="font-size:12px;">Profiler · FalxEngine (副屏独立窗口)</strong>' +
              '<span class="fx-pill ok" style="margin-left:6px;"><span class="fx-pill-dot"></span>Live · 60 FPS</span>' +
              '<div class="panel-header-spacer"></div>' +
              '<button type="button" class="btn ghost sm" id="sp-redock-btn">' + NS.icon("layout", "sm") + "停靠回主窗</button>" +
              '<div class="window-controls">' +
                '<button type="button" aria-label="最小化">' + NS.icon("windowMin", "sm") + "</button>" +
                '<button type="button" aria-label="最大化">' + NS.icon("windowMax", "sm") + "</button>" +
                '<button type="button" data-window="close" aria-label="关闭">' + NS.icon("windowClose", "sm") + "</button>" +
              "</div>" +
            "</div>" +
            '<div class="tool-window-body">' +
              '<div class="tl-shell">' +
                '<div class="ng-toolbar">' +
                  '<button type="button" class="btn ok-tint sm">' + NS.icon("play", "sm") + "实时采集中</button>" +
                  '<button type="button" class="btn danger sm">' + NS.icon("circle", "sm") + "录制 .fprof</button>" +
                  '<div class="v-sep"></div>' +
                  '<span class="fx-badge">本地会话 #4821</span>' +
                  '<span class="fx-badge">CPU 2.18ms</span>' +
                  '<span class="fx-badge">GPU 4.62ms</span>' +
                "</div>" +
                '<div class="tl-ruler"><div class="tl-ruler-label">Timeline (ms)</div><div class="tl-ruler-ticks"><span>0.0</span><span>4.0</span><span>8.0</span><span>12.0</span><span>16.6</span></div></div>' +
                '<div class="tl-tracks">' +
                  '<div class="tl-playhead" style="--playhead-ratio:0.41;"></div>' +
                  '<div class="tl-lane"><div class="tl-lane-name">Main Thread</div><div class="tl-lane-body"><div class="tl-span" style="left:2%;width:16%;--span-tone:var(--accent);">ECS 1.63ms</div><div class="tl-span" style="left:19%;width:20%;--span-tone:var(--info);">Extract 2.18ms</div></div></div>' +
                  '<div class="tl-lane"><div class="tl-lane-name">IoTaskPool</div><div class="tl-lane-body"><div class="tl-span" style="left:8%;width:28%;--span-tone:var(--ok);--span-bg:var(--ok-soft);">Zstd Decode .fcook</div></div></div>' +
                  '<div class="tl-lane"><div class="tl-lane-name">GPU Queue</div><div class="tl-lane-body"><div class="tl-span" style="left:18%;width:11%;--span-tone:var(--warn);--span-bg:var(--warn-soft);">Shadow</div><div class="tl-span" style="left:30%;width:24%;--span-tone:var(--kind-material);">GBuffer + Light</div><div class="tl-span" style="left:55%;width:14%;--span-tone:var(--ok);--span-bg:var(--ok-soft);">Post + UI</div></div></div>' +
                "</div>" +
              "</div>" +
              '<div class="ng-side">' +
                '<div class="panel-header"><div class="panel-title">帧详情侧栏（随主窗联动）</div></div>' +
                '<div class="inspector-scroll">' +
                  '<div class="prop-row"><span class="prop-label-text">帧号</span><span class="mono-num">#4821</span></div>' +
                  '<div class="prop-row"><span class="prop-label-text">Draw Calls</span><span class="mono-num">142</span></div>' +
                  '<div class="prop-row"><span class="prop-label-text">Shadow Pass</span><span class="mono-num">0.82 ms</span></div>' +
                  '<div class="prop-row"><span class="prop-label-text">GBuffer Pass</span><span class="mono-num">1.74 ms</span></div>' +
                  '<div class="prop-row"><span class="prop-label-text">Lighting</span><span class="mono-num">1.12 ms</span></div>' +
                "</div>" +
              "</div>" +
            "</div>" +
          "</div>" +
        "</section>" +
      "</div>";

    root.querySelectorAll("[data-gmode]").forEach(function (b) {
      b.addEventListener("click", function () { sp.graphMode = b.dataset.gmode; sp.selectedNode = sp.graphMode === "pose" ? "blend" : "deferred"; renderSpecialized(root); });
    });
    root.querySelectorAll("[data-ng-node]").forEach(function (n) {
      n.addEventListener("click", function () { sp.selectedNode = n.dataset.ngNode; renderSpecialized(root); });
    });
    root.querySelector("#sp-redock-btn").addEventListener("click", function () { NS.notify("已触发幂等收回逻辑，面板返回主窗底栏", "ok"); });
  }

  NS.renderSpecialized = renderSpecialized;
})(window);
