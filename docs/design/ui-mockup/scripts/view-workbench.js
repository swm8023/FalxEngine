/* ==========================================================================
   View 1: Full Interactive Workbench Mockup (Reorganized IA v1.0)
   - 36px HeaderBar (centered Project Pill + Global PIE)
   - 30px Editor Tabbar (legal HTML, Scheme A Animation Studio)
   - 30px SceneToolbar (migrated GBuffer Debug View + QWER/Snap/Proj/Display)
   - 4-Corner Anti-Overlap HUD + Interactive Canvas + Gizmo Readout
   - Unified Hierarchy (3-zone drag feedback, filter chips, rename, context menu)
   - Right Rail (3 slots) + Context-Aware Pin-able Inspector
   - 6-Panel Bottom Dock (Unified Streaming + Selectable Console + CB + RG/Prof/ECS)
   ========================================================================== */
(function (global) {
  "use strict";
  const NS = (global.FalxMockup = global.FalxMockup || {});

  const wb = {
    leftOpen: true,
    leftPanel: "hierarchy",
    leftWidth: 264,
    rightOpen: true,
    rightPanel: "inspector",
    rightWidth: 320,
    bottomOpen: true,
    bottomPanel: "browser",
    bottomHeight: 256,
    bottomMaximized: false,
    focusMode: false,
    animShowDocks: false,
    animSubTab: "graph", // "graph" | "fsm" | "ik"
    wasNarrow: null,
    dirty: false,
    activeScene: "after_the_rain.scene.toml",

    tabs: [
      { id: "scene", kind: "scene", label: "主场景" },
      { id: "material:mat-01", kind: "material", label: "armor_brushed.mat", uid: "mat-01" },
      { id: "model:msh-01", kind: "model", label: "hero_vanguard.glb", uid: "msh-01" },
      { id: "texture:tex-01", kind: "texture", label: "armor_albedo.png", uid: "tex-01" },
      { id: "animation:anm-01", kind: "animation", label: "vanguard_locomotion.anim", uid: "anm-01" },
    ],
    activeTab: "scene",

    selectedEntityId: 6,
    selectedAssetUid: null,
    inspectorPinned: false,
    inspectorShowDesc: false,
    inspectorSearch: "",
    matInlineExpanded: true,

    hierSearch: "",
    hierFilter: "all",
    hierCollapsed: {},
    renamingId: null,
    dragEntityId: null,
    entities: null,

    activeTool: 1, // 0=Q,1=W,2=E,3=R
    localSpace: false,
    snapEnabled: true,
    debugView: "lit",
    projection: "透视",
    quality: "自动",
    perfExpanded: false,
    gizmoReadout: null,

    cbFolder: "/assets",
    cbFoldersWidth: 184,
    cbSearch: "",
    cbKind: "all",
    cbView: "grid",
    cbThumbSize: 108,

    logs: null,
    logLevel: "all",
    logSearch: "",
    logAutoScroll: true,
  };

  function ensureData() {
    if (!wb.entities) wb.entities = NS.DATA.ENTITIES.map(function (e) { return Object.assign({}, e, { pos: e.pos.slice(), rot: e.rot.slice(), scale: e.scale.slice() }); });
    if (!wb.logs) wb.logs = NS.DATA.LOGS.slice();
  }

  function currentEntity() {
    return wb.entities.find(function (e) { return e.id === wb.selectedEntityId; }) || wb.entities[5];
  }

  function isAnimStudio() {
    return wb.activeTab.indexOf("animation:") === 0;
  }

  function getEffectiveLogs(hasShaderErr) {
    ensureData();
    if (!hasShaderErr) return wb.logs;
    if (wb.logs.some(function (l) { return l.level === "error"; })) return wb.logs;
    return wb.logs.concat([{
      id: 99,
      time: "17:41:08",
      level: "error",
      msg: "assets/shaders/wet_surface.wesl:42:14 — 未声明的绑定变量 `u_rain_ripple_strength`，已回退至上一有效 PSO",
    }]);
  }

  function isNarrowViewport() {
    if (NS.state.width !== "auto") return Number(NS.state.width) <= 920;
    const frame = document.getElementById("mockup-viewport-frame");
    const w = frame && frame.clientWidth ? frame.clientWidth : window.innerWidth;
    return w <= 920;
  }

  function renderWorkbench(root) {
    ensureData();
    if (NS.hideTooltip) NS.hideTooltip();
    const gState = NS.state;
    const isNative = gState.host === "native";
    const isPlaying = gState.runtime === "playing" || gState.runtime === "paused";
    const isPaused = gState.runtime === "paused";
    const isReadOnly = gState.runtime === "readonly";
    const isOffline = gState.runtime === "offline";
    const hasShaderErr = gState.runtime === "shader-error";
    const narrow = isNarrowViewport();

    if (narrow && wb.wasNarrow !== true) {
      if (wb.leftOpen && wb.rightOpen) {
        wb.rightOpen = false;
        wb._narrowAutoClosedRight = true;
      }
    } else if (!narrow && wb.wasNarrow === true && wb._narrowAutoClosedRight) {
      wb.rightOpen = true;
      wb._narrowAutoClosedRight = false;
    }
    wb.wasNarrow = narrow;

    const animMode = isAnimStudio();
    const showLeft = !wb.focusMode && wb.leftOpen && (!animMode || wb.animShowDocks);
    const showRight = !wb.focusMode && wb.rightOpen && (!animMode || wb.animShowDocks);
    const showBottom = !wb.focusMode && wb.bottomOpen && (!animMode || wb.animShowDocks);

    const effLogs = getEffectiveLogs(hasShaderErr);
    const errCount = effLogs.filter(function (l) { return l.level === "error"; }).length;
    const lastLog = effLogs.length ? effLogs[effLogs.length - 1] : null;
    const debugObj = NS.DATA.DEBUG_VIEWS.find(function (d) { return d.value === wb.debugView; }) || NS.DATA.DEBUG_VIEWS[0];
    const toolNames = ["选择", "移动", "旋转", "缩放"];
    const toolIcons = ["select", "move", "rotate", "scale"];
    const isPreview3DTab = wb.activeTab.indexOf("material:") === 0 || wb.activeTab.indexOf("model:") === 0;

    root.innerHTML =
      '<div class="app-shell' + (narrow ? " is-narrow" : "") + '">' +
        /* ====== 1. HEADER BAR (36px) ====== */
        '<header class="header-bar' + (isNative ? " native-frameless" : "") + '">' +
          '<div class="brand">' +
            '<div class="brand-mark">' + NS.icon("brand", "sm") + "</div>" +
            'FALX <span class="brand-sub">EDITOR</span>' +
          "</div>" +
          '<button type="button" class="btn ghost sm header-menu-narrow" id="wb-narrow-menu" data-tip="工程 / 导出 / 项目设置 / 视图布局">' + NS.icon("more", "sm") + "<span>菜单</span></button>" +
          '<div class="menu-group">' +
            '<button type="button" class="btn ghost" data-wb-menu="project">工程 ' + NS.icon("chevronDown", "sm") + "</button>" +
            '<button type="button" class="btn ghost" data-wb-menu="export">导出 ' + NS.icon("chevronDown", "sm") + "</button>" +
            '<button type="button" class="btn ghost" id="wb-open-settings">项目设置</button>' +
            '<button type="button" class="btn ghost" data-wb-menu="view">视图与布局 ' + NS.icon("chevronDown", "sm") + "</button>" +
          "</div>" +
          '<div class="header-spacer"></div>' +

          /* Centered Project Pill + Global PIE Anchor */
          '<div class="header-center">' +
            '<div class="project-pill" data-tip="单工程托管状态">' +
              '<span class="save-dot' + (wb.dirty ? " dirty" : "") + '"></span>' +
              '<strong id="project-name">AfterTheRain</strong>' +
              '<span class="pill-meta" id="saved-state">' + (isReadOnly ? "只读" : wb.dirty ? "未保存" : "已保存") + "</span>" +
              '<span class="pill-sep"></span>' +
              '<span class="pill-meta pill-meta-extra">' + (isNative ? "DX12 · 127.0.0.1:8810" : "WebGPU · 本地工程") + "</span>" +
            "</div>" +
            '<div class="pie-group' + (gState.runtime === "playing" ? " is-playing" : isPaused ? " is-paused" : "") + '" role="group" aria-label="运行控制 (PIE)">' +
              (!isPlaying
                ? '<button id="vt-play" type="button" class="btn ok-tint sm" data-tip="原地运行当前场景 (PIE)" data-kbd="F5">' + NS.icon("play", "sm") + "<span>运行</span></button>"
                : '<button id="vt-pause" type="button" class="btn ghost sm' + (isPaused ? " active" : "") + '" data-tip="' + (isPaused ? "继续运行" : "暂停运行") + '">' + NS.icon(isPaused ? "play" : "pause", "sm") + "<span>" + (isPaused ? "继续" : "暂停") + "</span></button>" +
                  '<button id="vt-stop" type="button" class="btn danger sm" data-tip="停止运行并恢复编辑态" data-kbd="Shift+Esc">' + NS.icon("stop", "sm") + "<span>停止</span></button>" +
                  '<span class="fx-pill ' + (isPaused ? "warn" : "ok") + '"><span class="fx-pill-dot"></span>' + (isPaused ? "已暂停" : "运行中") + "</span>") +
            "</div>" +
          "</div>" +

          '<div class="header-spacer primary-drag"></div>' +
          '<div class="header-actions">' +
            (hasShaderErr
              ? '<button id="shader-error-badge" type="button" class="btn danger sm" data-tip="跳转到 Shader 编译错误诊断">' + NS.icon("code", "sm") + "<span>Shader 错误 (" + Math.max(1, errCount) + ")</span></button>"
              : "") +
            '<button id="save-project" type="button" class="btn" ' + (isReadOnly ? "disabled " : "") + 'data-tip="保存工程" data-kbd="Ctrl+S">' + NS.icon("save", "sm") + '<span class="btn-label-hide-narrow">保存</span></button>' +
            '<div class="v-sep v-sep-hide-narrow"></div>' +
            '<button id="undo" type="button" class="btn ghost icon-only" data-tip="撤销" data-kbd="Ctrl+Z">' + NS.icon("undo", "md") + "</button>" +
            '<button id="redo" type="button" class="btn ghost icon-only" data-tip="重做" data-kbd="Ctrl+Y">' + NS.icon("redo", "md") + "</button>" +
            '<button id="wb-cmd-palette" type="button" class="btn ghost icon-only" data-tip="命令面板" data-kbd="Ctrl+K">' + NS.icon("command", "md") + "</button>" +
            '<div class="v-sep v-sep-hide-narrow"></div>' +
            '<button id="btn-focus-mode" type="button" class="btn ghost' + (wb.focusMode ? " active" : "") + '" data-tip="视口专注模式 (隐藏四周面板)" data-kbd="Esc 退出">' + NS.icon("focus", "sm") + '<span class="btn-label-hide-narrow">专注视口</span></button>' +
          "</div>" +
          (isNative
            ? '<div class="window-controls" role="group" aria-label="窗口控制">' +
                '<button type="button" data-window="minimize" aria-label="最小化">' + NS.icon("windowMin", "sm") + "</button>" +
                '<button type="button" data-window="maximize" aria-label="最大化">' + NS.icon("windowMax", "sm") + "</button>" +
                '<button type="button" data-window="close" aria-label="关闭">' + NS.icon("windowClose", "sm") + "</button>" +
              "</div>"
            : "") +
        "</header>" +

        /* ====== 2. WORKBENCH 3-COLUMN BODY ====== */
        '<div class="workbench" id="workbench">' +
          /* Left Rail */
          '<nav class="rail rail-left" aria-label="左侧工具栏">' +
            '<button type="button" class="rail-btn' + (showLeft && wb.leftPanel === "hierarchy" ? " active" : "") + '" data-rail="left:hierarchy" data-tip="场景层级 (点击切换/收起)">' + NS.icon("hierarchy", "lg") + "</button>" +
            '<button type="button" class="rail-btn' + (showLeft && wb.leftPanel === "world-settings" ? " active" : "") + '" data-rail="left:world-settings" data-tip="世界与工程概览">' + NS.icon("globe", "lg") + "</button>" +
            '<div class="rail-spacer"></div>' +
            '<button type="button" class="rail-btn" id="wb-reset-layout" data-tip="重置工作区布局并回收弹窗">' + NS.icon("layout", "md") + "</button>" +
          "</nav>" +

          /* Left Dock */
          '<aside id="left-dock" class="dock-panel' + (showLeft ? "" : " collapsed") + '" style="width:' + wb.leftWidth + 'px;">' +
            (wb.leftPanel === "hierarchy" ? renderHierarchyHtml(isPlaying || isReadOnly) : renderWorldOverviewHtml()) +
          "</aside>" +
          (showLeft ? '<div class="splitter vertical" data-split="left" data-tip="拖拽调宽 · 双击重置"></div>' : "") +

          /* Center Column */
          '<main class="center-column">' +
            '<section class="editor-stage-wrap' + (showBottom && wb.bottomMaximized ? " hidden" : "") + '">' +
              /* 30px Editor Tabbar (Valid HTML + overflow fade hint) */
              '<div class="editor-tabbar">' +
                '<div class="editor-tabs-wrap" id="wb-tabs-wrap">' +
                  '<div class="editor-tabs" role="tablist">' +
                    wb.tabs.map(function (t) {
                      const active = t.id === wb.activeTab;
                      const tIcon = t.kind === "scene" ? "map" : t.kind === "material" ? "circle" : t.kind === "model" ? "cube" : t.kind === "texture" ? "image" : "activity";
                      const tColor = t.kind === "material" ? "var(--kind-material)" : t.kind === "model" ? "var(--kind-mesh)" : t.kind === "texture" ? "var(--kind-texture)" : t.kind === "animation" ? "var(--kind-anim-graph)" : "var(--kind-scene)";
                      return '<div class="editor-tab' + (active ? " active" : "") + '" role="tab" tabindex="0" aria-selected="' + active + '" data-tab="' + t.id + '">' +
                        NS.icon(tIcon, "sm", "color:" + tColor) +
                        '<span class="editor-tab-label">' + NS.escHtml(t.label) + "</span>" +
                        (t.id !== "scene" ? '<button type="button" class="editor-tab-close" data-close-tab="' + t.id + '" aria-label="关闭 ' + NS.escHtml(t.label) + '">' + NS.icon("close", "sm") + "</button>" : "") +
                      "</div>";
                    }).join("") +
                  "</div>" +
                "</div>" +
                '<div class="tabbar-meta">' +
                  (animMode
                    ? '<button type="button" class="btn ghost sm' + (wb.animShowDocks ? " active" : "") + '" id="wb-anim-toggle-docks" data-tip="方案 A：允许在动画工作台中随时展开/收起四周常规面板">' + NS.icon("layout", "sm") + "<span>" + (wb.animShowDocks ? "收起四周面板" : "展开常规面板") + "</span></button>"
                    : "") +
                  '<span class="fx-pill ok tabbar-fps-pill"><span class="fx-pill-dot"></span>' + (isNative ? "DX12 · 60 FPS" : "WebGPU · 60 FPS") + "</span>" +
                "</div>" +
              "</div>" +

              /* 30px SceneToolbar (Main Scene) OR Preview Toolbar (Material/Model keeps #viewport-scale in same slot) */
              (wb.activeTab === "scene"
                ? '<div class="scene-toolbar" role="toolbar" aria-label="场景工具栏">' +
                    '<div class="scene-tool-group">' +
                      toolIcons.map(function (ic, idx) {
                        const keys = ["Q", "W", "E", "R"];
                        return '<button type="button" class="btn ghost sm icon-only' + (wb.activeTool === idx ? " active" : "") + '" data-tool="' + idx + '" aria-pressed="' + (wb.activeTool === idx) + '" ' + (isPlaying ? "disabled " : "") + 'data-tip="' + toolNames[idx] + '" data-kbd="' + keys[idx] + '">' + NS.icon(ic, "md") + "</button>";
                      }).join("") +
                    "</div>" +
                    '<button id="vt-compact" type="button" class="btn ghost sm scene-tool-compact" ' + (isPlaying ? "disabled " : "") + 'data-tip="变换工具 (Q/W/E/R)">' + NS.icon(toolIcons[wb.activeTool], "sm") + "<span>" + toolNames[wb.activeTool] + "</span>" + NS.icon("chevronDown", "sm") + "</button>" +
                    '<button type="button" class="btn ghost sm' + (wb.localSpace ? " active" : "") + '" id="wb-toggle-space" data-tip="切换坐标空间 (世界 / 局部)">' + NS.icon("globe", "sm") + '<span class="st-label-hide-xs">' + (wb.localSpace ? "局部" : "世界") + "</span></button>" +
                    '<button type="button" class="btn ghost sm' + (wb.snapEnabled ? " active" : "") + '" id="wb-toggle-snap" data-tip="网格吸附步长">' + NS.icon("snap", "sm") + '<span class="st-label-hide-xs">' + (wb.snapEnabled ? "0.25 m" : "吸附关") + "</span></button>" +
                    '<div class="v-sep"></div>' +
                    '<button type="button" class="btn ghost sm icon-only" id="wb-focus-ent" data-tip="聚焦选中实体" data-kbd="F">' + NS.icon("focus", "md") + "</button>" +
                    '<button type="button" class="btn ghost sm" id="wb-fly-btn" data-tip="锁定相机漫游 (按住右键亦可)" data-kbd="WASD">' + NS.icon("fly", "sm") + '<span class="st-label-hide-compact">漫游</span></button>' +
                    '<div class="scene-toolbar-gap"></div>' +
                    /* Migrated GBuffer Debug View — Custom Dark Select */
                    '<button id="viewport-debug-view" type="button" class="prop-select-trigger" style="width:148px;height:22px;font-size:11px;" data-tip="GBuffer / 材质调试视图 (已由顶栏迁回场景工具栏)">' +
                      '<span class="prop-select-trigger-label">' + NS.escHtml(debugObj.label) + "</span>" +
                      NS.icon("chevronDown", "sm") +
                    "</button>" +
                    '<button type="button" class="btn ghost sm" id="wb-proj-btn" data-tip="投影与标准视图">' + NS.icon("planes", "sm") + "<span>" + wb.projection + "</span></button>" +
                    '<button type="button" class="btn ghost sm" id="wb-display-btn" data-tip="视口辅助显示项">' + NS.icon("eye", "sm") + '<span class="st-label-hide-compact">显示</span></button>' +
                    '<button id="viewport-scale" type="button" class="btn ghost sm" data-tip="视口渲染画质比例 (预览 Tab 同位复用)">' + NS.icon("sliders", "sm") + "<span>画质 · " + wb.quality + "</span></button>" +
                    (isNative ? '<button type="button" class="btn sm" id="wb-renderdoc-btn" data-tip="RenderDoc 原生抓帧">' + NS.icon("renderdoc", "sm") + '<span class="st-label-hide-compact">抓帧</span></button>' : "") +
                  "</div>"
                : isPreview3DTab
                  ? '<div class="scene-toolbar" role="toolbar" aria-label="资产预览工具栏">' +
                      '<span class="fx-badge accent">' + (wb.activeTab.indexOf("material:") === 0 ? "Material 2.0 预览" : "Model 独立预览") + "</span>" +
                      '<button type="button" class="btn ghost sm" id="wb-focus-ent" data-tip="重置预览相机">' + NS.icon("focus", "sm") + "<span>重置视角</span></button>" +
                      '<div class="scene-toolbar-gap"></div>' +
                      '<button id="viewport-scale" type="button" class="btn ghost sm" data-tip="视口渲染画质比例 (与主场景同位对齐)">' + NS.icon("sliders", "sm") + "<span>画质 · " + wb.quality + "</span></button>" +
                      (isNative ? '<button type="button" class="btn sm" id="wb-renderdoc-btn" data-tip="RenderDoc 原生抓帧">' + NS.icon("renderdoc", "sm") + "<span>抓帧</span></button>" : "") +
                    "</div>"
                  : "") +

              /* Viewport / Asset Stage */
              renderCenterStageHtml(isNative, isPlaying, isPaused, hasShaderErr) +
            "</section>" +

            (showBottom && !wb.bottomMaximized ? '<div class="splitter horizontal" data-split="bottom" data-tip="拖拽调高 · 双击重置"></div>' : "") +

            /* Bottom Dock (6 panels) */
            (!wb.focusMode && (!animMode || wb.animShowDocks)
              ? '<section id="bottom-dock" class="bottom-dock' + (!wb.bottomOpen ? " collapsed" : "") + (showBottom && wb.bottomMaximized ? " maximized" : "") + '" style="' + (showBottom && !wb.bottomMaximized ? "height:" + wb.bottomHeight + "px;" : "") + '">' +
                  '<div class="dock-tabbar">' +
                    [
                      { id: "browser",      label: "资源浏览器", icon: "folder" },
                      { id: "console",      label: "控制台日志", icon: "terminal", badge: errCount },
                      { id: "render-graph", label: "RenderGraph", icon: "activity", pop: true },
                      { id: "profiler",     label: "Profiler",    icon: "gauge",    pop: true },
                      { id: "ecs-monitor",  label: "ECS Monitor", icon: "cube",     pop: true },
                      { id: "streaming",    label: "流送与资源",  icon: "map" },
                    ].map(function (t) {
                      return '<button type="button" class="dock-tab' + (wb.bottomPanel === t.id ? " active" : "") + '" data-dock="' + t.id + '" data-tip="' + t.label + '">' +
                        NS.icon(t.icon, "sm") +
                        '<span class="dock-tab-label">' + t.label + "</span>" +
                        (t.badge ? '<span class="err-pill">' + t.badge + "</span>" : "") +
                      "</button>";
                    }).join("") +
                    '<div class="panel-header-spacer"></div>' +
                    (showBottom && (wb.bottomPanel === "render-graph" || wb.bottomPanel === "profiler" || wb.bottomPanel === "ecs-monitor")
                      ? '<button type="button" class="btn ghost sm" id="wb-popout-panel" data-tip="弹出到副屏独立窗口">' + NS.icon("externalLink", "sm") + "<span>弹出</span></button>"
                      : "") +
                    '<button type="button" class="btn ghost sm icon-only" id="wb-bottom-max" data-tip="' + (wb.bottomMaximized ? "还原底部面板" : "最大化底部面板") + '">' + NS.icon(wb.bottomMaximized ? "minimize" : "maximize", "sm") + "</button>" +
                    '<button type="button" class="btn ghost sm icon-only" id="wb-bottom-collapse" data-tip="' + (wb.bottomOpen ? "收起底部面板" : "展开底部面板") + '">' + NS.icon(wb.bottomOpen ? "chevronDown" : "chevronUp", "sm") + "</button>" +
                  "</div>" +
                  (showBottom ? '<div class="dock-body">' + renderBottomPanelHtml(effLogs) + "</div>" : "") +
                "</section>"
              : "") +
          "</main>" +

          (showRight ? '<div class="splitter vertical" data-split="right" data-tip="拖拽调宽 · 双击重置"></div>' : "") +

          /* Right Dock (Streamlined 3-slot Rail) */
          '<aside id="right-dock" class="dock-panel' + (showRight ? "" : " collapsed") + '" style="width:' + wb.rightWidth + 'px;">' +
            (wb.rightPanel === "inspector" ? renderInspectorHtml(isPlaying || isReadOnly) :
             wb.rightPanel === "render-diag" ? renderDiagnosticsHtml() :
             renderProfilerSidebarHtml()) +
          "</aside>" +

          /* Right Rail (Strictly 3 high-cohesion slots; Project Settings moved to unified entry) */
          '<nav class="rail rail-right" aria-label="右侧工具栏">' +
            '<button type="button" class="rail-btn' + (showRight && wb.rightPanel === "inspector" ? " active" : "") + '" data-rail="right:inspector" data-tip="属性检查器">' + NS.icon("sliders", "lg") + "</button>" +
            '<button type="button" class="rail-btn' + (showRight && wb.rightPanel === "render-diag" ? " active" : "") + '" data-rail="right:render-diag" data-tip="渲染与缓存诊断">' + NS.icon("chart", "lg") + "</button>" +
            '<button type="button" class="rail-btn' + (showRight && wb.rightPanel === "profiler-details" ? " active" : "") + '" data-rail="right:profiler-details" data-tip="Profiler 详情">' + NS.icon("gauge", "lg") + "</button>" +
            '<div class="rail-spacer"></div>' +
            '<button type="button" class="rail-btn" id="wb-rail-settings" data-tip="打开统一项目设置 (渲染 / 贴图压缩 / 工程)">' + NS.icon("settings", "md") + "</button>" +
          "</nav>" +
        "</div>" +

        /* ====== 3. GLOBAL STATUS BAR (24px · Unified Chinese) ====== */
        '<footer class="status-bar">' +
          '<button type="button" class="status-msg-btn" id="wb-status-jump" data-tip="点击打开控制台日志">' +
            NS.icon(lastLog && lastLog.level === "error" ? "warning" : "info", "sm", lastLog && lastLog.level === "error" ? "color:var(--danger)" : "") +
            "<span>" + NS.escHtml(lastLog ? lastLog.msg : "就绪") + "</span>" +
          "</button>" +
          '<span class="status-spacer"></span>' +
          (isOffline ? '<span class="status-chip warn">' + NS.icon("warning", "sm") + "工程服务离线 · 保留本机修改</span><span class=\"pill-sep\"></span>" : "") +
          '<span class="status-chip ok">资产就绪 (42/42)</span>' +
          (isReadOnly ? '<span class="pill-sep"></span><span class="status-chip warn">只读模式</span>' : "") +
          '<span class="pill-sep"></span>' +
          '<span class="status-chip">缩略图缓存: .falx (16 命中)</span>' +
          '<span class="pill-sep"></span>' +
          '<span class="status-chip">FalxEngine 0.2 · UI v1.0</span>' +
        "</footer>" +
      "</div>";

    bindWorkbenchEvents(root);
    drawViewportCanvas(root);
  }

  /* --- Hierarchy Sub-Renderer --- */
  function renderHierarchyHtml(locked) {
    const q = wb.hierSearch.trim().toLowerCase();
    const byParent = {};
    wb.entities.forEach(function (e) {
      byParent[e.parent] = byParent[e.parent] || [];
      byParent[e.parent].push(e);
    });
    function matches(e) {
      if (wb.hierFilter !== "all" && e.kind !== wb.hierFilter) return false;
      if (q && e.name.toLowerCase().indexOf(q) < 0) return false;
      return true;
    }
    function branchMatch(e) {
      return matches(e) || (byParent[e.id] || []).some(branchMatch);
    }
    function renderTree(pid, depth, ancHidden) {
      return (byParent[pid] || []).map(function (e) {
        if (!branchMatch(e)) return "";
        const kids = byParent[e.id] || [];
        const collapsed = !!wb.hierCollapsed[e.id] && !q && wb.hierFilter === "all";
        const hidden = ancHidden || !e.visible;
        const selected = e.id === wb.selectedEntityId;
        return '<div class="tree-row' + (selected ? " selected" : "") + (hidden ? " dimmed" : "") + '" role="treeitem" tabindex="0" draggable="true" data-entity="' + e.id + '" style="--tree-depth:' + depth + ';">' +
          '<button type="button" class="tree-caret' + (kids.length ? "" : " leaf") + (collapsed ? " collapsed" : "") + '" data-caret="' + e.id + '" aria-label="展开或折叠">' + NS.icon("chevronDown", "sm") + "</button>" +
          NS.icon(e.icon, "sm", "color:" + e.color) +
          (wb.renamingId === e.id
            ? '<input class="tree-rename-input" id="wb-rename-inp" value="' + NS.escHtml(e.name) + '">'
            : '<span class="tree-name">' + NS.escHtml(e.name) + "</span>") +
          '<span class="tree-tag">' + NS.escHtml(e.tag) + "</span>" +
          '<button type="button" class="tree-vis' + (!e.visible ? " is-hidden" : "") + '" data-vis="' + e.id + '" aria-label="切换显隐">' + NS.icon(e.visible ? "eye" : "eyeOff", "sm") + "</button>" +
        "</div>" + (collapsed ? "" : renderTree(e.id, depth + 1, hidden));
      }).join("");
    }
    const rowsHtml = renderTree(0, 0, false);
    return '<div class="panel-header">' +
        '<div class="panel-title">' + NS.icon("hierarchy", "sm") + "场景层级</div>" +
        '<span class="fx-badge">' + wb.entities.length + "</span>" +
        '<div class="panel-header-spacer"></div>' +
        '<button type="button" class="btn ghost sm icon-only" data-collapse="left" data-tip="收起左侧面板">' + NS.icon("chevronLeft", "sm") + "</button>" +
      "</div>" +
      '<div class="scene-switch-bar">' +
        '<button type="button" class="prop-select-trigger" id="wb-scene-switch" style="height:22px;font-size:11px;flex:1;" data-tip="统一场景/地图切换头（合并 MapHierarchy）">' +
          NS.icon("map", "sm", "color:var(--kind-scene)") +
          '<span class="prop-select-trigger-label">' + NS.escHtml(wb.activeScene) + "</span>" +
          NS.icon("chevronDown", "sm") +
        "</button>" +
        '<span class="fx-badge accent scene-switch-badge">v8 · 5 Cells</span>' +
      "</div>" +
      (locked ? '<div style="padding:6px 8px 0;"><div class="fx-banner warn">' + NS.icon("lock", "sm") + '<span class="fx-banner-body">当前处于只读/运行锁态</span></div></div>' : "") +
      '<div class="panel-toolbar">' +
        '<div class="search-wrap">' + NS.icon("search", "sm") + '<input id="wb-hier-search" type="search" placeholder="搜索实体…" value="' + NS.escHtml(wb.hierSearch) + '"></div>' +
        '<button type="button" class="btn primary sm" id="wb-add-entity" ' + (locked ? "disabled " : "") + 'data-tip="创建场景节点">' + NS.icon("plus", "sm") + '<span class="left-label-hide-narrow">添加</span></button>' +
      "</div>" +
      '<div class="filter-chips">' +
        [["all", "全部"], ["mesh", "网格"], ["light", "光源"], ["camera", "相机"], ["env", "环境"]].map(function (f) {
          return '<button type="button" class="chip' + (wb.hierFilter === f[0] ? " active" : "") + '" data-hfilter="' + f[0] + '">' + f[1] + "</button>";
        }).join("") +
      "</div>" +
      '<div class="tree-scroll" id="objects" role="tree">' +
        (rowsHtml || '<div class="empty-state">' + NS.icon("search", "xl") + "<strong>无匹配实体</strong><span>尝试清除搜索词或切换筛选条件</span></div>") +
        '<div class="tree-root-drop-hint">拖拽行首/行尾排序 · 拖到中间设子级 · 右键更多操作</div>' +
      "</div>";
  }

  function renderWorldOverviewHtml() {
    return '<div class="panel-header"><div class="panel-title">' + NS.icon("globe", "sm") + '世界与工程概览</div><div class="panel-header-spacer"></div><button type="button" class="btn ghost sm icon-only" data-collapse="left">' + NS.icon("chevronLeft", "sm") + "</button></div>" +
      '<div class="inspector-scroll">' +
        '<div class="comp-card"><div class="comp-card-head"><span class="comp-card-title">工程摘要</span><span class="comp-card-spacer"></span><span class="fx-badge accent">v8 Cell</span></div>' +
          '<div class="comp-card-body">' +
            '<div class="prop-row"><span class="prop-label-text">工程名称</span><span class="mono-num">AfterTheRain</span></div>' +
            '<div class="prop-row"><span class="prop-label-text">渲染路径</span><span class="fx-badge ok">Deferred PBR</span></div>' +
            '<div class="prop-row"><span class="prop-label-text">已索引资产</span><span class="mono-num">16 项</span></div>' +
            '<div class="prop-row"><span class="prop-label-text">分区 Cell 数</span><span class="mono-num">5 个距离桶</span></div>' +
          "</div></div>" +
        '<button type="button" class="btn primary" id="wb-world-open-settings">' + NS.icon("settings", "sm") + "打开统一项目设置…</button>" +
      "</div>";
  }

  /* --- Center Stage HTML (Scene / Material / Model / Texture / Animation Scheme A) --- */
  function renderCenterStageHtml(isNative, isPlaying, isPaused, hasShaderErr) {
    if (wb.activeTab.indexOf("texture:") === 0) {
      return '<div class="viewport-stage"><div class="texture-stage">' +
        '<div class="tex-toolbar">' +
          '<strong style="font-size:12px;">/assets/textures/armor_albedo.png</strong>' +
          '<div class="v-sep"></div>' +
          '<span class="fx-badge ok">PC · BC7 sRGB</span>' +
          '<span class="fx-badge">RGBA</span>' +
          '<span class="fx-badge">Mip 0 (2048×2048)</span>' +
          '<span class="panel-header-spacer"></span>' +
          '<span class="mono-num" style="font-size:11px;color:var(--text-muted);">1.40 MiB · 11 mips · 缩放 100%</span>' +
        "</div>" +
        '<div class="tex-workspace">' +
          '<div style="width:260px;height:260px;border-radius:var(--radius-sm);border:1px solid var(--border-strong);box-shadow:var(--shadow-pop);background:linear-gradient(135deg,#2e3b52 0%,#4b648a 38%,#1d2534 62%,#647ca3 100%);display:grid;place-items:center;"><span class="fx-badge">2048×2048 Albedo Preview</span></div>' +
        "</div>" +
      "</div></div>";
    }
    if (isAnimStudio()) {
      const sub = wb.animSubTab;
      const subTitle = sub === "fsm" ? "状态机迁移与条件" : sub === "ik" ? "2-Bone Foot IK 求解器" : "混合参数与姿态节点";
      const subHud = sub === "fsm" ? "State: Run_Loop → Sprint (0.18s)" : sub === "ik" ? "Foot IK · 双脚地面贴合误差 0.2mm" : "Run_Forward · 64 骨骼";
      return '<div class="viewport-stage">' +
        '<div class="anim-studio">' +
          '<div class="anim-studio-bar">' +
            NS.icon("activity", "md", "color:var(--kind-anim-graph)") +
            '<strong style="font-size:12px;">vanguard_locomotion.anim.json</strong>' +
            '<span class="fx-badge anim-bar-badge" style="color:var(--kind-anim-graph);border-color:var(--kind-anim-graph);">动画工作台 · 方案 A</span>' +
            '<div class="sub-tabs" style="margin-left:8px;">' +
              '<button type="button" class="sub-tab-btn' + (sub === "graph" ? " active" : "") + '" data-anim-subtab="graph">姿态节点图</button>' +
              '<button type="button" class="sub-tab-btn' + (sub === "fsm" ? " active" : "") + '" data-anim-subtab="fsm">状态机</button>' +
              '<button type="button" class="sub-tab-btn' + (sub === "ik" ? " active" : "") + '" data-anim-subtab="ik">IK 求解</button>' +
            "</div>" +
            '<div class="panel-header-spacer"></div>' +
            '<button type="button" class="btn primary sm" id="wb-anim-save">' + NS.icon("save", "sm") + "保存动画图</button>" +
          "</div>" +
          '<div class="anim-studio-left">' +
            '<div class="panel-header"><div class="panel-title">' + subTitle + "</div></div>" +
            '<div class="inspector-scroll">' +
              (sub === "fsm"
                ? '<div class="comp-card"><div class="comp-card-head"><span class="comp-card-title">状态机迁移表 (4 状态)</span><span class="comp-card-spacer"></span><span class="fx-badge accent">FSM</span></div>' +
                    '<div class="comp-card-body">' +
                      '<div class="prop-row"><span class="prop-label-text">当前状态</span><span class="fx-pill ok"><span class="fx-pill-dot"></span>Run_Loop</span></div>' +
                      '<div class="prop-row"><span class="prop-label-text">过渡时长</span><div class="drag-num" data-step="0.02"><span class="drag-num-handle">↔</span><input type="number" value="0.18"><span class="drag-num-unit">s</span></div></div>' +
                      '<div class="prop-row"><span class="prop-label-text">触发条件</span><span class="mono-num">speed &gt; 4.2</span></div>' +
                    "</div></div>"
                : sub === "ik"
                  ? '<div class="comp-card"><div class="comp-card-head"><span class="comp-card-title">Foot IK 地面约束</span><span class="comp-card-spacer"></span><span class="fx-badge ok">Active</span></div>' +
                      '<div class="comp-card-body">' +
                        '<div class="prop-row stack-narrow"><span class="prop-label-text">权重混合</span><div class="prop-slider" data-min="0" data-max="1"><div class="prop-slider-track-wrap"><div class="prop-slider-fill" style="width:96%;"></div><div class="prop-slider-overlay"><span>0</span><span>1</span></div></div><div class="drag-num"><input type="number" value="0.96"></div></div></div>' +
                        '<div class="prop-row"><span class="prop-label-text">骨盆偏移</span><div class="drag-num" data-step="0.01"><span class="drag-num-handle">↔</span><input type="number" value="-0.04"><span class="drag-num-unit">m</span></div></div>' +
                        '<div class="prop-row"><span class="prop-label-text">射线检测</span><label class="prop-toggle"><input type="checkbox" checked><span>已启用</span></label></div>' +
                      "</div></div>"
                  : '<div class="comp-card"><div class="comp-card-head"><span class="comp-card-title">Locomotion 输入</span><span class="comp-card-spacer"></span><span class="fx-badge accent">Live</span></div>' +
                      '<div class="comp-card-body">' +
                        '<div class="prop-row stack-narrow"><span class="prop-label-text">速度 (m/s)</span><div class="prop-slider" data-min="0" data-max="8"><div class="prop-slider-track-wrap"><div class="prop-slider-fill" style="width:62%;"></div><div class="prop-slider-overlay"><span>0</span><span>8</span></div></div><div class="drag-num"><input type="number" value="4.96"></div></div></div>' +
                        '<div class="prop-row stack-narrow"><span class="prop-label-text">转向 (°)</span><div class="prop-slider" data-min="-180" data-max="180"><div class="prop-slider-track-wrap"><div class="prop-slider-fill" style="width:55%;"></div><div class="prop-slider-overlay"><span>-180</span><span>180</span></div></div><div class="drag-num"><input type="number" value="18.0"></div></div></div>' +
                        '<div class="prop-row"><span class="prop-label-text">脚步 IK</span><label class="prop-toggle"><input type="checkbox" checked><span>已启用</span></label></div>' +
                      "</div></div>") +
              '<div class="fx-banner info">' + NS.icon("info", "sm") + '<span class="fx-banner-body">主按钮与选中框统一使用 <code>--accent</code> 钴蓝；青绿仅标识活跃动画流。</span></div>' +
            "</div>" +
          "</div>" +
          '<div class="anim-studio-viewport">' +
            '<canvas id="viewport" class="viewport-canvas"></canvas>' +
            '<div class="vp-hud-tl"><div class="vp-pill"><strong style="color:var(--kind-anim-graph);">实时姿态预览</strong><span class="pill-sep"></span><span class="mono-num">' + subHud + "</span></div></div>" +
          "</div>" +
          '<div class="anim-studio-monitor">' +
            '<div style="font-size:11px;font-weight:600;color:var(--text-secondary);">实时混合权重</div>' +
            '<div class="budget-item"><div class="budget-head"><span>Run_Forward</span><span class="mono-num" style="color:var(--kind-anim-graph);">0.74</span></div><div class="budget-track"><div class="budget-fill" style="width:74%;background:var(--kind-anim-graph);"></div></div></div>' +
            '<div class="budget-item"><div class="budget-head"><span>Sprint_Lean</span><span class="mono-num">0.26</span></div><div class="budget-track"><div class="budget-fill" style="width:26%;background:var(--accent);"></div></div></div>' +
            '<div class="budget-item"><div class="budget-head"><span>UpperBody_Aim</span><span class="mono-num">1.00</span></div><div class="budget-track"><div class="budget-fill" style="width:100%;background:var(--kind-material);"></div></div></div>' +
          "</div>" +
          '<div class="anim-studio-timeline">' +
            '<div class="tl-shell">' +
              '<div class="tl-ruler"><div class="tl-ruler-label">0.42s / 0.84s</div><div class="tl-ruler-ticks"><span>0.00s</span><span>0.21s</span><span>0.42s</span><span>0.63s</span><span>0.84s</span></div></div>' +
              '<div class="tl-tracks">' +
                '<div class="tl-playhead" style="--playhead-ratio:0.50;"></div>' +
                '<div class="tl-lane"><div class="tl-lane-name">Clip 片段</div><div class="tl-lane-body"><div class="tl-span" style="left:0%;width:100%;--span-tone:var(--kind-anim-graph);--span-bg:var(--kind-anim-graph-soft);">run_forward_cycle (0.84s)</div></div></div>' +
                '<div class="tl-lane"><div class="tl-lane-name">事件通知</div><div class="tl-lane-body"><div class="tl-span" style="left:22%;width:16%;--span-tone:var(--kind-anim);--span-bg:var(--kind-anim-soft);">Footstep_L</div><div class="tl-span" style="left:64%;width:16%;--span-tone:var(--kind-anim);--span-bg:var(--kind-anim-soft);">Footstep_R</div></div></div>' +
                '<div class="tl-lane"><div class="tl-lane-name">Foot IK 锁定</div><div class="tl-lane-body"><div class="tl-span" style="left:18%;width:24%;--span-tone:var(--accent);--span-bg:var(--accent-soft);">L_Ankle Lock</div></div></div>' +
              "</div>" +
            "</div>" +
          "</div>" +
        "</div>" +
      "</div>";
    }

    const isMat = wb.activeTab.indexOf("material:") === 0;
    const isModel = wb.activeTab.indexOf("model:") === 0;
    return '<div class="viewport-stage">' +
      '<div class="viewport-wrap">' +
        '<canvas id="viewport" class="viewport-canvas"></canvas>' +
        (isNative ? '<div class="native-viewport-grid"></div>' : "") +

        /* Top-Left HUD: Asset Preview Bar OR Gizmo Live Numeric Readout (Never collided with TR!) */
        '<div class="vp-hud-tl">' +
          (isMat
            ? '<div class="vp-hud-row"><div class="vp-pill"><strong style="color:var(--kind-material);">材质预览</strong><span class="pill-sep"></span><span>/assets/materials/armor_brushed.material.toml</span></div><button type="button" class="btn vp-pill">几何：球体</button></div>'
            : isModel
              ? '<div class="vp-hud-row"><div class="vp-pill"><strong style="color:var(--kind-mesh);">模型预览</strong><span class="pill-sep"></span><span>hero_vanguard.glb</span></div><div class="vp-pill mono-num">18,420 三角面 · 3 材质槽 · 64 骨骼</div></div>'
              : "") +
          (wb.gizmoReadout
            ? '<div id="wb-gizmo-readout" class="vp-pill accent mono-num">' + NS.escHtml(wb.gizmoReadout) + "</div>"
            : "") +
          (isNative
            ? '<div class="vp-pill" style="border-style:dashed;">' + NS.icon("layers", "sm", "color:var(--accent-text)") + "<span>WebView2 透明穿透视口 · Native DX12 HWND</span></div>"
            : "") +
        "</div>" +

        /* Top-Right HUD: Vertical right-aligned stack — ZERO OVERLAP with TL! */
        '<div class="vp-hud-tr">' +
          (isPlaying
            ? '<div id="play-mode-banner" class="vp-pill ' + (isPaused ? "warn" : "ok") + '"><strong>Play Mode · ' + (isPaused ? "已暂停" : "运行中") + '</strong><span class="pill-sep"></span><span>Shift+Esc 随时退出</span></div>'
            : "") +
          (hasShaderErr
            ? '<div class="vp-pill warn">' + NS.icon("warning", "sm") + '<span>wet_surface.wesl 编译失败，已回退旧 PSO</span><button type="button" class="btn sm" id="wb-retry-shader">重试</button></div>'
            : "") +
          (wb.focusMode
            ? '<button id="btn-exit-focus" type="button" class="btn vp-pill accent">' + NS.icon("minimize", "sm") + "退出专注模式 (Esc)</button>"
            : "") +
        "</div>" +

        /* Bottom-Left Hint */
        (!isPlaying
          ? '<div class="vp-hud-bl"><span>按住右键漫游 (WASD) · F 聚焦 · G 辅助 · 点击画布拖动模拟 Gizmo</span></div>'
          : "") +

        /* Bottom-Right Perf HUD */
        '<div class="vp-hud-br">' +
          '<div class="vp-perf-card">' +
            '<div class="vp-perf-compact">' +
              '<span><span class="vp-perf-k">CPU </span><span class="vp-perf-v">2.18 ms</span></span>' +
              '<span class="pill-sep"></span>' +
              '<span><span class="vp-perf-k">GPU </span><span class="vp-perf-v">4.62 ms</span></span>' +
              '<button type="button" class="btn ghost micro" id="wb-perf-toggle" aria-label="展开详细性能读数">' + NS.icon(wb.perfExpanded ? "chevronDown" : "chevronRight", "sm") + "</button>" +
            "</div>" +
            (wb.perfExpanded
              ? '<div class="vp-perf-details">' +
                  '<div class="vp-perf-row"><span class="vp-perf-k">Frame</span><span class="vp-perf-v">16.6 ms (60 FPS)</span></div>' +
                  '<div class="vp-perf-row"><span class="vp-perf-k">Draw Calls</span><span class="vp-perf-v">142</span></div>' +
                  '<div class="vp-perf-row"><span class="vp-perf-k">Triangles</span><span class="vp-perf-v">384,920</span></div>' +
                  '<div class="vp-perf-row"><span class="vp-perf-k">VRAM</span><span class="vp-perf-v">236.3 MiB</span></div>' +
                "</div>"
              : "") +
          "</div>" +
        "</div>" +
      "</div>" +
    "</div>";
  }

  /* --- Inspector Panel (Context Breadcrumb + Pin + Context-Aware Body + Unified ComponentCard) --- */
  function renderInspectorHtml(locked) {
    const ent = currentEntity();
    const selAsset = wb.selectedAssetUid ? NS.DATA.ASSETS.find(function (a) { return a.uid === wb.selectedAssetUid; }) : null;
    const isShaderMode = !wb.inspectorPinned && selAsset && selAsset.kind === "ShaderLibrary";
    const isMatMode = !wb.inspectorPinned && (wb.activeTab.indexOf("material:") === 0 || (selAsset && selAsset.kind === "Material"));
    const isModelMode = !wb.inspectorPinned && !selAsset && wb.activeTab.indexOf("model:") === 0;
    const isTexMode = !wb.inspectorPinned && !selAsset && wb.activeTab.indexOf("texture:") === 0;

    const ctxText = wb.inspectorPinned
      ? "已锁定 › 实体 · " + ent.name
      : isShaderMode
        ? "Shader 诊断 › " + selAsset.name
        : isMatMode
          ? "材质标签 › " + (selAsset ? selAsset.name : "armor_brushed.mat")
          : isModelMode
            ? "模型标签 › hero_vanguard.glb"
            : isTexMode
              ? "贴图标签 › armor_albedo.png"
              : selAsset
                ? "资产浏览 › " + selAsset.name
                : "主场景 › 实体 · " + ent.name;

    let bodyContent = "";
    if (isShaderMode) {
      bodyContent =
        '<div class="ins-hero">' +
          '<div class="ins-hero-icon" style="color:var(--kind-shader);">' + NS.icon("sparkles", "lg") + "</div>" +
          '<div class="ins-hero-main"><strong class="ins-hero-title">wet_surface.wesl</strong><span class="ins-hero-sub">assets/shaders/wet_surface.wesl · FLXSHD02</span></div>' +
          '<span class="fx-badge danger">1 错误</span>' +
        "</div>" +
        '<div class="fx-banner error">' + NS.icon("warning", "sm") + '<span class="fx-banner-body"><strong>Line 42:14</strong> — 未声明的绑定变量 <code>u_rain_ripple_strength</code>，已安全回退至上一有效 PSO。</span><button type="button" class="btn danger sm" id="wb-ins-retry-shader">重试编译</button></div>' +
        '<div class="comp-card"><div class="comp-card-head" data-toggle-card><span class="comp-card-caret">' + NS.icon("chevronDown", "sm") + '</span><span class="comp-card-icon">' + NS.icon("code", "sm", "color:var(--danger-text)") + '</span><span class="comp-card-title">WESL 编译诊断上下文</span></div>' +
          '<div class="comp-card-body">' +
            '<div class="modal-ref-list" style="max-height:140px;">' +
              "<li>40 | let wet = saturate(mat.wetness);</li>" +
              "<li>41 | let mask = sample_puddle_mask(uv);</li>" +
              '<li style="color:var(--danger-text);font-weight:600;">42 | let ripple = u_rain_ripple_strength * mask;  // &lt;-- 未定义</li>' +
            "</div>" +
            '<div class="prop-row"><span class="prop-label-text">着色器变体</span><span class="mono-num">16 变体 (1 失败 · 15 命中缓存)</span></div>' +
            '<div class="prop-row"><span class="prop-label-text">管线回退</span><span class="fx-badge warn">Fallback PSO #14</span></div>' +
          "</div></div>";
    } else if (isMatMode) {
      bodyContent =
        '<div class="ins-hero">' +
          '<div class="ins-hero-icon" style="color:var(--kind-material);">' + NS.icon("circle", "lg") + "</div>" +
          '<div class="ins-hero-main"><strong class="ins-hero-title">armor_brushed.material.toml</strong><span class="ins-hero-sub">Material 2.0 · Lit PBR · UID 4e9b…10a</span></div>' +
        "</div>" +
        '<div class="comp-card"><div class="comp-card-head" data-toggle-card><span class="comp-card-caret">' + NS.icon("chevronDown", "sm") + '</span><span class="comp-card-icon">' + NS.icon("sparkles", "sm", "color:var(--kind-material)") + '</span><span class="comp-card-title">表面参数<span class="comp-card-sub"> (Material 2.0)</span></span><span class="comp-card-spacer"></span><span class="fx-badge accent">实时预览</span></div>' +
          '<div class="comp-card-body">' +
            '<div class="prop-row stack-narrow"><span class="prop-label-text">基础色</span><button type="button" class="color-trigger wb-color-demo"><span class="color-swatch-box"><span class="color-swatch-fill" style="background:#527ab5;"></span></span><span class="color-swatch-text">#527AB5</span><span class="fx-badge info">sRGB</span></button></div>' +
            '<div class="prop-row stack-narrow"><span class="prop-label-text">金属度</span><div class="prop-slider" data-min="0" data-max="1"><div class="prop-slider-track-wrap"><div class="prop-slider-fill" style="width:85%;"></div><div class="prop-slider-overlay"><span>0</span><span>1</span></div></div><div class="drag-num"><input id="mat2-param-metallic" type="number" value="0.85"></div></div></div>' +
            '<div class="prop-row stack-narrow"><span class="prop-label-text">粗糙度</span><div class="prop-slider" data-min="0" data-max="1"><div class="prop-slider-track-wrap"><div class="prop-slider-fill" style="width:28%;"></div><div class="prop-slider-overlay"><span>0</span><span>1</span></div></div><div class="drag-num"><input id="mat2-param-roughness" type="number" value="0.28"></div></div></div>' +
            '<div class="prop-row"><span class="prop-label-text">清漆关键字</span><label class="prop-toggle"><input id="mat2-kw-clearcoat" type="checkbox" checked><span>CLEAR_COAT</span></label></div>' +
          "</div></div>";
    } else if (isModelMode) {
      bodyContent =
        '<div class="ins-hero">' +
          '<div class="ins-hero-icon" style="color:var(--kind-mesh);">' + NS.icon("cube", "lg") + "</div>" +
          '<div class="ins-hero-main"><strong class="ins-hero-title">hero_vanguard.glb</strong><span class="ins-hero-sub">glTF 2.0 · 18,420 三角面 · 64 骨骼</span></div>' +
        "</div>" +
        '<div class="comp-card"><div class="comp-card-head" data-toggle-card><span class="comp-card-caret">' + NS.icon("chevronDown", "sm") + '</span><span class="comp-card-title">模型导入与 LOD 统计</span></div>' +
          '<div class="comp-card-body">' +
            '<div class="prop-row"><span class="prop-label-text">材质槽数</span><span class="mono-num">3 槽 (Armor / Visor / Trim)</span></div>' +
            '<div class="prop-row"><span class="prop-label-text">LOD 级别</span><span class="mono-num">LOD0 (18.4k) / LOD1 (7.2k)</span></div>' +
            '<div class="prop-row"><span class="prop-label-text">骨架蒙皮</span><span class="fx-badge ok">64 骨骼 · 4 权重</span></div>' +
          "</div></div>";
    } else if (isTexMode) {
      bodyContent =
        '<div class="ins-hero">' +
          '<div class="ins-hero-icon" style="color:var(--kind-texture);">' + NS.icon("image", "lg") + "</div>" +
          '<div class="ins-hero-main"><strong class="ins-hero-title">armor_albedo.png</strong><span class="ins-hero-sub">2048 × 2048 · 11 Mips · 1.40 MiB</span></div>' +
        "</div>" +
        '<div class="comp-card"><div class="comp-card-head" data-toggle-card><span class="comp-card-caret">' + NS.icon("chevronDown", "sm") + '</span><span class="comp-card-title">贴图压缩与色彩空间 (.meta)</span></div>' +
          '<div class="comp-card-body">' +
            '<div class="prop-row"><span class="prop-label-text">PC 格式</span><span class="fx-badge ok">BC7 · sRGB</span></div>' +
            '<div class="prop-row"><span class="prop-label-text">Android 格式</span><span class="fx-badge info">ASTC 6×6 · sRGB</span></div>' +
            '<div class="prop-row"><span class="prop-label-text">生成 Mipmap</span><label class="prop-toggle"><input type="checkbox" checked><span>已启用 (11 级)</span></label></div>' +
          "</div></div>";
    } else {
      bodyContent =
        '<div class="ins-hero">' +
          '<div class="ins-hero-icon" style="color:' + ent.color + ';">' + NS.icon(ent.icon, "lg") + "</div>" +
          '<div class="ins-hero-main">' +
            '<input class="fx-input" id="ins-name" value="' + NS.escHtml(ent.name) + '" ' + (locked ? "disabled " : "") + 'style="font-weight:600;">' +
            '<span class="ins-hero-sub">Entity #' + ent.id + " · " + (ent.parent ? "Parent #" + ent.parent : "Root") + "</span>" +
          "</div>" +
          '<div class="ins-hero-actions">' +
            '<button type="button" class="btn ghost sm icon-only" data-vis="' + ent.id + '" data-tip="切换显隐">' + NS.icon(ent.visible ? "eye" : "eyeOff", "sm") + "</button>" +
            '<button type="button" class="btn danger sm icon-only" id="delete-object" ' + (locked ? "disabled " : "") + 'data-tip="删除实体 (带引用保护)">' + NS.icon("trash", "sm") + "</button>" +
          "</div>" +
        "</div>" +

        /* Transform Card */
        '<div class="comp-card">' +
          '<div class="comp-card-head" data-toggle-card>' +
            '<span class="comp-card-caret">' + NS.icon("chevronDown", "sm") + "</span>" +
            '<span class="comp-card-icon">' + NS.icon("move", "sm", "color:var(--accent-text)") + "</span>" +
            '<span class="comp-card-title">Transform</span>' +
            '<span class="comp-card-spacer"></span>' +
            '<span class="fx-badge">falx.transform</span>' +
          "</div>" +
          '<div class="comp-card-body">' +
            renderVecRow("位置", "translation", ent.pos, "m", "实体相对父节点的局部空间坐标", false, locked) +
            renderVecRow("旋转", "rotation", ent.rot, "°", "统一以角度 (°) 展示与编辑，底层自动换算弧度", true, locked) +
            renderVecRow("缩放", "scale", ent.scale, "", "三轴缩放倍率，支持等比缩放锁", false, locked, true) +
          "</div>" +
        "</div>" +

        /* MeshRenderer Card */
        '<div class="comp-card">' +
          '<div class="comp-card-head" data-toggle-card>' +
            '<span class="comp-card-caret">' + NS.icon("chevronDown", "sm") + "</span>" +
            '<span class="comp-card-icon">' + NS.icon("cube", "sm", "color:var(--kind-mesh)") + "</span>" +
            '<span class="comp-card-title">网格渲染器<span class="comp-card-sub"> (MeshRenderer)</span></span>' +
            '<span class="comp-card-spacer"></span>' +
            '<span class="fx-badge">3 槽</span>' +
          "</div>" +
          '<div class="comp-card-body">' +
            '<div class="prop-row-wrap">' +
              '<div class="prop-row stack-narrow has-tail">' +
                '<div class="prop-label-cell"><span class="prop-label-text has-tip" data-rich-title="网格资产" data-rich-key="mesh" data-rich-desc="支持从底部资源浏览器拖放 Mesh 资产替换，或点击放大镜搜索。">网格资产</span></div>' +
                '<div class="prop-control-main"><div class="asset-ref-slot"><div class="asset-ref-thumb">' + NS.icon("cube", "sm", "color:var(--kind-mesh)") + '<span class="asset-ref-thumb-bar" style="background:var(--kind-mesh);"></span></div><div class="asset-ref-info"><span class="asset-ref-name">hero_vanguard.glb</span><span class="asset-ref-sub">/assets/models/hero_vanguard</span></div><div class="asset-ref-actions"><button type="button" class="btn ghost sm icon-only" data-tip="定位资产">' + NS.icon("locate", "sm") + '</button><button type="button" class="btn ghost sm icon-only" data-tip="打开独立标签">' + NS.icon("externalLink", "sm") + "</button></div></div></div>" +
                '<div class="prop-row-tail"></div>' +
              "</div>" +
            "</div>" +
            '<div class="prop-row-wrap overridden">' +
              '<div class="prop-row stack-narrow has-tail">' +
                '<div class="prop-label-cell"><span class="prop-label-text has-tip" data-rich-title="槽位 0 · 盔甲主体" data-rich-key="materials[0]" data-rich-desc="已实体级覆写材质，支持就地展开 Material 2.0 参数实时微调。">槽位 0 · 盔甲</span></div>' +
                '<div class="prop-control-main"><div class="asset-ref-slot"><div class="asset-ref-thumb" style="background:radial-gradient(circle at 35% 32%,#9db9e8,#3b557a 55%,#141a24);"><span class="asset-ref-thumb-bar" style="background:var(--kind-material);"></span></div><div class="asset-ref-info"><span class="asset-ref-name">armor_brushed.mat</span><span class="asset-ref-sub">实体覆写 · 可内联展开</span></div><div class="asset-ref-actions"><button type="button" class="btn ghost sm icon-only" id="wb-toggle-inline-mat" data-tip="展开/收起内联材质编辑">' + NS.icon(wb.matInlineExpanded ? "chevronDown" : "chevronRight", "sm") + "</button></div></div></div>" +
                '<div class="prop-row-tail"><button type="button" class="prop-reset-btn" data-tip="恢复模型默认材质">' + NS.icon("reset", "sm") + "</button></div>" +
              "</div>" +
              (wb.matInlineExpanded
                ? '<div class="struct-subbox" style="margin-top:4px;">' +
                    '<div class="subbox-head"><span class="fx-badge" style="color:var(--kind-material);">Material 2.0<span class="subbox-sub"> 内联编辑</span></span><button type="button" class="btn ghost sm" data-open-mat-tab data-tip="打开独立材质球预览标签">' + NS.icon("externalLink", "sm") + '<span><span class="subbox-sub">打开材质球</span>预览</span></button></div>' +
                    '<div class="prop-row stack-narrow"><span class="prop-label-text">金属度</span><div class="prop-slider" data-min="0" data-max="1"><div class="prop-slider-track-wrap"><div class="prop-slider-fill" style="width:85%;"></div><div class="prop-slider-overlay"><span>0</span><span>1</span></div></div><div class="drag-num"><input type="number" value="0.85"></div></div></div>' +
                    '<div class="prop-row stack-narrow"><span class="prop-label-text">粗糙度</span><div class="prop-slider" data-min="0" data-max="1"><div class="prop-slider-track-wrap"><div class="prop-slider-fill" style="width:28%;"></div><div class="prop-slider-overlay"><span>0</span><span>1</span></div></div><div class="drag-num"><input type="number" value="0.28"></div></div></div>' +
                    '<div class="prop-row stack-narrow"><span class="prop-label-text">基础色</span><button type="button" class="color-trigger wb-color-demo"><span class="color-swatch-box"><span class="color-swatch-fill" style="background:#527ab5;"></span></span><span class="color-swatch-text">#527AB5</span><span class="fx-badge info">sRGB</span></button></div>' +
                  "</div>"
                : "") +
            "</div>" +
            '<div class="prop-row-wrap"><div class="prop-row"><span class="prop-label-text">投射阴影</span><label class="prop-toggle"><input type="checkbox" checked ' + (locked ? "disabled" : "") + "><span>启用</span></label></div></div>" +
          "</div>" +
        "</div>" +

        '<button type="button" class="add-comp-trigger" id="wb-add-comp" ' + (locked ? "disabled " : "") + ">" + NS.icon("plus", "sm") + "添加组件</button>";
    }

    return '<div class="inspector-root">' +
      '<div class="panel-header">' +
        '<div class="panel-title">' + NS.icon("sliders", "sm") + "属性检查器</div>" +
        '<div class="panel-header-spacer"></div>' +
        '<button type="button" class="btn ghost sm icon-only' + (wb.inspectorPinned ? " active" : "") + '" id="wb-ins-pin" data-tip="' + (wb.inspectorPinned ? "取消锁定当前检查对象" : "锁定当前检查对象 (切换资产/Tab 不抢焦点)") + '">' + NS.icon("pin", "sm") + "</button>" +
        '<button type="button" class="btn ghost sm' + (wb.inspectorShowDesc ? " active" : "") + '" id="wb-ins-desc" data-tip="展开或收起全部属性内联说明">' + NS.icon("info", "sm") + "<span>说明</span></button>" +
        '<button type="button" class="btn ghost sm icon-only" data-collapse="right" data-tip="收起右侧面板">' + NS.icon("chevronRight", "sm") + "</button>" +
      "</div>" +
      '<div class="inspector-context-bar">' +
        '<span class="inspector-context-path">' + NS.icon(wb.inspectorPinned ? "lock" : "locate", "sm", wb.inspectorPinned ? "color:var(--accent-text)" : "") + "<strong>" + NS.escHtml(ctxText) + "</strong></span>" +
        (wb.inspectorPinned ? '<span class="fx-badge accent">Pinned</span>' : "") +
      "</div>" +
      '<div class="inspector-toolbar">' +
        '<div class="search-wrap">' + NS.icon("search", "sm") + '<input id="wb-ins-search" type="search" placeholder="搜索组件或属性…" value="' + NS.escHtml(wb.inspectorSearch) + '"></div>' +
      "</div>" +
      '<div id="inspector-body" class="inspector-scroll">' +
        (locked ? '<div class="fx-banner warn">' + NS.icon("lock", "sm") + '<span class="fx-banner-body">当前处于运行/只读锁态，属性不可编辑</span></div>' : "") +
        bodyContent +
      "</div>" +
    "</div>";
  }

  function renderVecRow(label, key, arr, unit, desc, overridden, locked, hasLock) {
    const labelText = unit ? label + " (" + unit + ")" : label;
    const tailHtml =
      (hasLock ? '<button type="button" class="btn ghost micro active" data-tip="等比缩放锁">' + NS.icon("link", "sm") + "</button>" : "") +
      (overridden ? '<button type="button" class="prop-reset-btn" data-tip="重置为默认值">' + NS.icon("reset", "sm") + "</button>" : "");
    return '<div class="prop-row-wrap' + (overridden ? " overridden" : "") + '">' +
      '<div class="prop-row vec3-row has-tail">' +
        '<div class="prop-label-cell"><span class="prop-label-text has-tip" data-rich-title="' + labelText + '" data-rich-key="' + key + '" data-rich-desc="' + desc + '">' + labelText + "</span></div>" +
        '<div class="prop-control-main"><div class="prop-vec-grid cols-3">' +
          ["x", "y", "z"].map(function (ax, i) {
            return '<div class="drag-num' + (locked ? " disabled" : "") + '" data-step="' + (unit === "°" ? "1" : "0.1") + '">' +
              '<span class="drag-num-handle axis-' + ax + '">' + ax.toUpperCase() + "</span>" +
              '<input type="number" data-tr-field="' + key + '" data-tr-idx="' + i + '" value="' + Number(arr[i]).toFixed(2) + '">' +
            "</div>";
          }).join("") +
        "</div></div>" +
        '<div class="prop-row-tail">' + tailHtml + "</div>" +
      "</div>" +
      (wb.inspectorShowDesc ? '<div class="prop-inline-desc">' + desc + "</div>" : "") +
    "</div>";
  }

  function renderDiagnosticsHtml() {
    return '<div class="panel-header"><div class="panel-title">' + NS.icon("chart", "sm") + '渲染与缓存诊断</div><div class="panel-header-spacer"></div><button type="button" class="btn ghost sm icon-only" data-collapse="right">' + NS.icon("chevronRight", "sm") + "</button></div>" +
      '<div class="inspector-scroll">' +
        '<div class="comp-card"><div class="comp-card-head"><span class="comp-card-title">RHI 与流送状态</span></div><div class="comp-card-body">' +
          '<div class="prop-row"><span class="prop-label-text">图形后端</span><span class="fx-pill ok"><span class="fx-pill-dot"></span>DX12 SM6</span></div>' +
          '<div class="prop-row"><span class="prop-label-text">待写入文件</span><span class="mono-num">0 项</span></div>' +
          '<div class="prop-row"><span class="prop-label-text">PSO 缓存命中</span><span class="mono-num">100% (38/38)</span></div>' +
        "</div></div>" +
      "</div>";
  }

  function renderProfilerSidebarHtml() {
    return '<div class="panel-header"><div class="panel-title">' + NS.icon("gauge", "sm") + 'Profiler 帧详情</div><div class="panel-header-spacer"></div><button type="button" class="btn ghost sm icon-only" data-collapse="right">' + NS.icon("chevronRight", "sm") + "</button></div>" +
      '<div class="inspector-scroll">' +
        '<div class="comp-card"><div class="comp-card-head"><span class="comp-card-title">选中帧 #4821</span><span class="comp-card-spacer"></span><span class="fx-badge ok">16.4 ms</span></div><div class="comp-card-body">' +
          '<div class="prop-row"><span class="prop-label-text">Game / ECS</span><span class="mono-num">1.63 ms</span></div>' +
          '<div class="prop-row"><span class="prop-label-text">Render Graph</span><span class="mono-num">2.18 ms</span></div>' +
          '<div class="prop-row"><span class="prop-label-text">GPU Total</span><span class="mono-num">4.62 ms</span></div>' +
        "</div></div>" +
      "</div>";
  }

  /* --- Bottom Dock 6 Panels --- */
  function renderBottomPanelHtml(effLogs) {
    if (wb.bottomPanel === "browser") return renderContentBrowserHtml();
    if (wb.bottomPanel === "console") return renderConsoleHtml(effLogs);
    if (wb.bottomPanel === "streaming") return renderStreamingHtml();
    if (wb.bottomPanel === "ecs-monitor") return renderEcsMiniHtml();
    if (wb.bottomPanel === "render-graph") return '<div style="padding:8px;height:100%;display:flex;flex-direction:column;gap:6px;"><div class="fx-banner info">' + NS.icon("activity", "sm") + '<span class="fx-banner-body">RenderGraph v2 实时快照（11 存活 Pass · 3 合并组）— 点击「弹出」或切至视图 4 查看完整 DAG 与资源生命周期。</span><button type="button" class="btn sm" data-goto-view="specialized">前往专项视图</button></div><div class="fx-table-wrap"><table class="fx-table"><thead><tr><th>Pass 顺序</th><th>Pass 名称</th><th>类型</th><th class="num">GPU 耗时</th><th>状态</th></tr></thead><tbody><tr><td class="num">#0</td><td>ShadowMapPass</td><td>Graphics</td><td class="num">0.82 ms</td><td><span class="fx-badge ok">Alive</span></td></tr><tr><td class="num">#1</td><td>GBufferOpaquePass</td><td>Graphics</td><td class="num">1.74 ms</td><td><span class="fx-badge accent">Merged</span></td></tr><tr><td class="num">#2</td><td>DeferredLightingPass</td><td>Compute</td><td class="num">1.12 ms</td><td><span class="fx-badge ok">Alive</span></td></tr><tr><td class="num">#3</td><td>TAA_Bloom_ToneMap</td><td>Graphics</td><td class="num">0.94 ms</td><td><span class="fx-badge ok">Alive</span></td></tr></tbody></table></div></div>';
    return '<div class="tl-shell"><div class="tl-ruler"><div class="tl-ruler-label">帧 #4821 · 16.4ms</div><div class="tl-ruler-ticks"><span>0 ms</span><span>4 ms</span><span>8 ms</span><span>12 ms</span><span>16 ms</span></div></div><div class="tl-tracks"><div class="tl-playhead" style="--playhead-ratio:0.41;"></div><div class="tl-lane"><div class="tl-lane-name">Main Thread</div><div class="tl-lane-body"><div class="tl-span" style="left:2%;width:14%;--span-tone:var(--accent);">ECS Update 1.6ms</div><div class="tl-span" style="left:17%;width:22%;--span-tone:var(--kind-mesh);">RenderExtract 2.2ms</div></div></div><div class="tl-lane"><div class="tl-lane-name">GPU Queue</div><div class="tl-lane-body"><div class="tl-span" style="left:18%;width:10%;--span-tone:var(--warn);">Shadow</div><div class="tl-span" style="left:29%;width:22%;--span-tone:var(--kind-material);">GBuffer + Light</div><div class="tl-span" style="left:52%;width:12%;--span-tone:var(--ok);">Post + UI</div></div></div></div></div>';
  }

  function renderContentBrowserHtml() {
    const q = wb.cbSearch.trim().toLowerCase();
    const list = NS.DATA.ASSETS.filter(function (a) {
      if (wb.cbFolder !== "/assets" && a.folder !== wb.cbFolder) return false;
      if (wb.cbKind !== "all" && a.kind !== wb.cbKind) return false;
      if (q && a.name.toLowerCase().indexOf(q) < 0) return false;
      return true;
    });
    const kindOpt = wb.cbKind === "all" ? "全部类型 (11)" : (NS.DATA.KIND_META[wb.cbKind] || {}).label || wb.cbKind;

    return '<div class="cb-topbar">' +
        '<div class="breadcrumbs">' +
          '<button type="button" class="crumb" data-folder="/assets">assets</button>' +
          (wb.cbFolder !== "/assets" ? '<span style="color:var(--text-muted);">›</span><span class="crumb current">' + NS.escHtml(wb.cbFolder.split("/").pop()) + "</span>" : "") +
        "</div>" +
        '<div class="panel-header-spacer"></div>' +
        '<div class="search-wrap cb-search">' + NS.icon("search", "sm") + '<input id="wb-cb-search" type="search" placeholder="搜索资产…" value="' + NS.escHtml(wb.cbSearch) + '"></div>' +
        '<button type="button" class="prop-select-trigger" id="wb-cb-kind-btn" style="width:118px;height:22px;font-size:11px;"><span class="prop-select-trigger-label">' + NS.escHtml(kindOpt) + "</span>" + NS.icon("chevronDown", "sm") + "</button>" +
        '<div class="sub-tabs">' +
          '<button type="button" class="sub-tab-btn' + (wb.cbView === "grid" ? " active" : "") + '" data-cbview="grid" aria-label="网格视图">' + NS.icon("grid", "sm") + "</button>" +
          '<button type="button" class="sub-tab-btn' + (wb.cbView === "list" ? " active" : "") + '" data-cbview="list" aria-label="列表视图">' + NS.icon("list", "sm") + "</button>" +
        "</div>" +
        '<button type="button" class="btn sm" id="wb-cb-import" data-tip="导入外部资产">' + NS.icon("upload", "sm") + '<span class="dock-btn-label">导入</span></button>' +
        '<button type="button" class="btn primary sm" id="wb-cb-new" data-tip="新建资产或目录">' + NS.icon("plus", "sm") + '<span class="dock-btn-label">新建</span></button>' +
      "</div>" +
      '<div class="cb-split">' +
        '<div class="cb-folders" id="cb-folders" style="width:' + wb.cbFoldersWidth + 'px;">' +
          NS.DATA.FOLDERS.map(function (f) {
            return '<div class="tree-row' + (wb.cbFolder === f.path ? " selected" : "") + '" data-folder="' + f.path + '" style="--tree-depth:' + f.depth + ';">' +
              NS.icon("folder", "sm", "color:var(--text-secondary)") +
              '<span class="tree-name">' + f.name + "</span>" +
              '<span class="tree-tag">' + f.count + "</span>" +
            "</div>";
          }).join("") +
        "</div>" +
        '<div class="splitter vertical" data-split="cb-folders" data-tip="拖拽调宽目录树 · 双击重置"></div>' +
        '<div class="cb-content">' +
          (list.length === 0
            ? '<div class="empty-state">' + NS.icon("folder", "xl") + "<strong>该目录暂无匹配资产</strong><span>拖入 .glb / .png / .hdr 导入，或清除筛选</span></div>"
            : wb.cbView === "grid"
              ? '<div class="cb-grid" style="--thumb-size:' + wb.cbThumbSize + 'px;">' +
                  list.map(function (a) {
                    const km = NS.DATA.KIND_META[a.kind] || { color: "var(--text-secondary)", short: a.kind, icon: "cube" };
                    return '<div class="asset-card' + (wb.selectedAssetUid === a.uid ? " selected" : "") + '" data-asset="' + a.uid + '">' +
                      '<div class="asset-thumb-box" style="--kind-color:' + km.color + ';' + (a.swatch ? "background:" + a.swatch + ";" : "") + '">' +
                        (!a.swatch ? NS.icon(km.icon, "xl", "color:" + km.color) : "") +
                        '<span class="thumb-badge">' + km.short + "</span>" +
                        (a.hasError ? '<span class="fx-badge danger" style="position:absolute;top:5px;right:5px;">ERR</span>' : "") +
                      "</div>" +
                      '<div class="asset-card-info"><span class="asset-card-name">' + NS.escHtml(a.name) + '</span><span class="asset-card-sub">' + NS.escHtml(a.meta) + "</span></div>" +
                    "</div>";
                  }).join("") +
                "</div>"
              : '<div class="fx-table-wrap"><table class="fx-table"><thead><tr><th>名称</th><th>类型</th><th>路径</th><th>元数据</th><th class="num">体积</th></tr></thead><tbody>' +
                  list.map(function (a) {
                    const km = NS.DATA.KIND_META[a.kind] || { label: a.kind, color: "var(--text-secondary)", icon: "cube" };
                    return '<tr data-asset="' + a.uid + '" class="' + (wb.selectedAssetUid === a.uid ? "selected" : "") + '"><td>' + NS.icon(km.icon, "sm", "color:" + km.color + ";vertical-align:-2px;margin-right:6px;") + NS.escHtml(a.name) + '</td><td><span class="fx-badge" style="color:' + km.color + ';">' + km.label + '</span></td><td class="mono-num" style="color:var(--text-muted);">' + NS.escHtml(a.folder) + '</td><td>' + NS.escHtml(a.meta) + '</td><td class="num">' + a.size + "</td></tr>";
                  }).join("") +
                "</tbody></table></div>") +
        "</div>" +
      "</div>";
  }

  function renderConsoleHtml(effLogs) {
    const list = effLogs || wb.logs;
    const q = wb.logSearch.trim().toLowerCase();
    const counts = { all: list.length, info: 0, warn: 0, error: 0 };
    list.forEach(function (l) { counts[l.level] = (counts[l.level] || 0) + 1; });
    const filtered = list.filter(function (l) {
      if (wb.logLevel !== "all" && l.level !== wb.logLevel) return false;
      if (q && l.msg.toLowerCase().indexOf(q) < 0) return false;
      return true;
    });
    return '<div class="console-bar">' +
        [["all", "全部"], ["info", "Info"], ["warn", "Warn"], ["error", "Error"]].map(function (item) {
          return '<button type="button" class="chip' + (wb.logLevel === item[0] ? " active" : "") + '" data-loglvl="' + item[0] + '">' + item[1] + ' <span class="chip-count">' + counts[item[0]] + "</span></button>";
        }).join("") +
        '<div class="search-wrap" style="flex:1 1 130px;max-width:220px;min-width:110px;">' + NS.icon("search", "sm") + '<input id="wb-log-search" type="search" placeholder="筛选日志 (文本可选中复制)…" value="' + NS.escHtml(wb.logSearch) + '"></div>' +
        '<div class="panel-header-spacer"></div>' +
        '<button type="button" class="btn ghost sm' + (wb.logAutoScroll ? " active" : "") + '" id="wb-log-autoscroll" data-tip="锁定自动滚动至最新日志">' + NS.icon(wb.logAutoScroll ? "lock" : "unlock", "sm") + '<span class="dock-btn-label">自动滚底</span></button>' +
        '<button type="button" class="btn sm" id="wb-log-clear" data-tip="清空日志">' + NS.icon("trash", "sm") + '<span class="dock-btn-label">清空</span></button>' +
      "</div>" +
      '<div id="logs" class="console-list" role="log">' +
        (filtered.length
          ? filtered.map(function (l) {
              return '<div class="log-row ' + l.level + '"><span class="log-time">' + l.time + '</span><span class="log-lvl">' + l.level + '</span><span class="log-msg">' + NS.escHtml(l.msg) + "</span></div>";
            }).join("")
          : '<div class="empty-state">' + NS.icon("terminal", "xl") + "<strong>暂无符合条件的日志</strong><span>切换筛选级别或触发编辑器操作后日志将在此显示</span></div>") +
      "</div>";
  }

  function renderStreamingHtml() {
    return '<div class="stream-panel">' +
      '<div class="panel-toolbar">' +
        '<label class="fx-checkbox"><input type="checkbox" checked><span>视口相机流送</span></label>' +
        '<label class="fx-checkbox"><input type="checkbox"><span>加载全部 Cell</span></label>' +
        '<div class="v-sep"></div>' +
        '<button type="button" class="btn sm" id="wb-evict-btn">' + NS.icon("reset", "sm") + "回收零引用资源</button>" +
        '<button type="button" class="btn primary sm" id="wb-analyze-btn">' + NS.icon("chart", "sm") + "依赖与包体分析</button>" +
        '<div class="panel-header-spacer"></div>' +
        '<span class="fx-pill ok stream-status-pill"><span class="fx-pill-dot"></span>已全面接入统一 Design Tokens</span>' +
      "</div>" +
      '<div class="stream-budget-strip">' +
        '<div class="budget-item"><div class="budget-head"><span>CPU 资产缓存</span><span class="mono-num">148.2 / 512 MiB</span></div><div class="budget-track"><div class="budget-fill ok" style="width:29%;"></div></div></div>' +
        '<div class="budget-item"><div class="budget-head"><span>GPU 估算显存 (VRAM)</span><span class="mono-num">236.3 / 384 MiB</span></div><div class="budget-track"><div class="budget-fill warn" style="width:62%;"></div></div></div>' +
      "</div>" +
      '<div class="fx-table-wrap"><table class="fx-table"><thead><tr><th>Cell 名称</th><th>距离桶</th><th>状态</th><th class="num">当前距 / 加载距</th><th class="num">实体</th><th class="num">VRAM</th><th>操作</th></tr></thead><tbody>' +
        NS.DATA.STREAMING_CELLS.map(function (c) {
          const badgeCls = c.status === "pinned" ? "accent" : c.status === "active" ? "ok" : c.status === "loading_cell" ? "warn" : c.status === "mounted" ? "info" : "";
          return '<tr><td><strong>' + c.label + "</strong>" + (c.always ? ' <span class="fx-badge warn">Always</span>' : "") + '</td><td class="mono-num">' + c.bucket + '</td><td><span class="fx-badge ' + badgeCls + '">' + c.status + '</span></td><td class="num">' + c.dist + " / " + c.range + '</td><td class="num">' + c.entities + '</td><td class="num">' + c.vram + '</td><td><button type="button" class="btn sm">' + (c.status === "pinned" ? "Unpin" : "Pin") + '</button> <button type="button" class="btn danger sm" ' + (c.always ? "disabled" : "") + ">卸载</button></td></tr>";
        }).join("") +
      "</tbody></table></div>" +
    "</div>";
  }

  function renderEcsMiniHtml() {
    return '<div class="fx-table-wrap"><table class="fx-table"><thead><tr><th>Schedule</th><th>System 名称</th><th class="num">匹配实体</th><th class="num">Avg</th><th class="num">P99</th></tr></thead><tbody>' +
      NS.DATA.ECS_SYSTEMS.map(function (s) {
        return '<tr><td><span class="fx-badge">' + s.schedule + '</span></td><td class="mono-num">' + s.name + '</td><td class="num">' + s.entities + '</td><td class="num">' + s.avg + '</td><td class="num">' + s.p99 + "</td></tr>";
      }).join("") +
    "</tbody></table></div>";
  }

  /* --- Interactive Simulated 3D PBR + Gizmo Viewport Canvas --- */
  function syncTabbarOverflow(root) {
    const wrap = root && root.querySelector("#wb-tabs-wrap");
    const tabs = wrap && wrap.querySelector(".editor-tabs");
    if (wrap && tabs) {
      wrap.classList.toggle("has-overflow", tabs.scrollWidth > tabs.clientWidth + 1);
    }
  }

  function drawViewportCanvas(root) {
    syncTabbarOverflow(root);
    const canvas = root.querySelector("#viewport");
    if (!canvas) return;
    const rect = canvas.parentElement.getBoundingClientRect();
    const dpr = Math.min(window.devicePixelRatio || 1, 2);
    const w = Math.max(64, Math.round(rect.width || 320));
    const h = Math.max(64, Math.round(rect.height || 200));
    canvas.width = w * dpr;
    canvas.height = h * dpr;
    const ctx = canvas.getContext("2d");
    ctx.scale(dpr, dpr);

    // Background by GBuffer debug view
    const bgGrad = ctx.createLinearGradient(0, 0, 0, h);
    if (wb.debugView === "normal") {
      bgGrad.addColorStop(0, "#1c2440"); bgGrad.addColorStop(1, "#0f1526");
    } else if (wb.debugView === "wireframe") {
      bgGrad.addColorStop(0, "#0b0d11"); bgGrad.addColorStop(1, "#0e1117");
    } else {
      bgGrad.addColorStop(0, "#121722"); bgGrad.addColorStop(0.55, "#0d1017"); bgGrad.addColorStop(1, "#090b0f");
    }
    ctx.fillStyle = bgGrad;
    ctx.fillRect(0, 0, w, h);

    // Perspective Grid
    const horizon = h * 0.52;
    const cx = w * 0.5;
    ctx.strokeStyle = "rgba(162, 173, 191, 0.11)";
    ctx.lineWidth = 1;
    for (let i = -10; i <= 10; i++) {
      ctx.beginPath();
      ctx.moveTo(cx + i * 24, horizon);
      ctx.lineTo(cx + i * 110, h);
      ctx.stroke();
    }
    for (let r = 1; r <= 7; r++) {
      const y = horizon + Math.pow(r / 7, 1.8) * (h - horizon);
      ctx.beginPath();
      ctx.moveTo(0, y);
      ctx.lineTo(w, y);
      ctx.stroke();
    }

    // Center Hero PBR Sphere / Proxy
    const ent = currentEntity();
    const ox = cx + (ent.pos[0] || 0) * 24;
    const oy = horizon - 18 - (ent.pos[1] || 0) * 20;
    const rad = Math.min(w, h) * 0.14;

    // Ground Reflection / Shadow
    ctx.fillStyle = "rgba(0,0,0,0.45)";
    ctx.beginPath();
    ctx.ellipse(ox, horizon + 26, rad * 1.15, rad * 0.28, 0, 0, Math.PI * 2);
    ctx.fill();

    // Mesh body shaded by debug view
    const sphereGrad = ctx.createRadialGradient(ox - rad * 0.35, oy - rad * 0.35, rad * 0.1, ox, oy, rad);
    if (wb.debugView === "normal") {
      sphereGrad.addColorStop(0, "#93c5fd"); sphereGrad.addColorStop(0.5, "#a78bfa"); sphereGrad.addColorStop(1, "#3b82f6");
    } else if (wb.debugView === "roughness") {
      sphereGrad.addColorStop(0, "#cbd5e1"); sphereGrad.addColorStop(1, "#475569");
    } else if (wb.debugView === "lod") {
      sphereGrad.addColorStop(0, "#86efac"); sphereGrad.addColorStop(1, "#166534");
    } else {
      sphereGrad.addColorStop(0, "#a8c7f8"); sphereGrad.addColorStop(0.42, "#3b598a"); sphereGrad.addColorStop(1, "#121722");
    }
    ctx.fillStyle = sphereGrad;
    ctx.beginPath();
    ctx.arc(ox, oy, rad, 0, Math.PI * 2);
    ctx.fill();

    // Selection Outline
    ctx.strokeStyle = wb.debugView === "wireframe" ? "#38bdf8" : "#3b82f6";
    ctx.lineWidth = wb.debugView === "wireframe" ? 1.2 : 2;
    ctx.stroke();

    // 3D Transform Gizmo (X Red, Y Green, Z Blue)
    if (wb.activeTab === "scene" && NS.state.runtime === "editing") {
      const gLen = 68;
      // Y Axis
      ctx.strokeStyle = "#22c55e"; ctx.lineWidth = 2.4;
      ctx.beginPath(); ctx.moveTo(ox, oy); ctx.lineTo(ox, oy - gLen); ctx.stroke();
      ctx.fillStyle = "#22c55e"; ctx.beginPath(); ctx.moveTo(ox, oy - gLen - 9); ctx.lineTo(ox - 5, oy - gLen); ctx.lineTo(ox + 5, oy - gLen); ctx.fill();
      // X Axis
      ctx.strokeStyle = "#ef4444";
      ctx.beginPath(); ctx.moveTo(ox, oy); ctx.lineTo(ox + gLen, oy + 10); ctx.stroke();
      ctx.fillStyle = "#ef4444"; ctx.beginPath(); ctx.moveTo(ox + gLen + 9, oy + 11); ctx.lineTo(ox + gLen - 1, oy + 5); ctx.lineTo(ox + gLen - 2, oy + 15); ctx.fill();
      // Z Axis
      ctx.strokeStyle = "#3b82f6";
      ctx.beginPath(); ctx.moveTo(ox, oy); ctx.lineTo(ox - gLen * 0.65, oy + 32); ctx.stroke();
      ctx.fillStyle = "#3b82f6"; ctx.beginPath(); ctx.arc(ox - gLen * 0.65, oy + 32, 4.5, 0, Math.PI * 2); ctx.fill();
      // Origin
      ctx.fillStyle = "#e6eaf2"; ctx.beginPath(); ctx.arc(ox, oy, 4.5, 0, Math.PI * 2); ctx.fill();
    }
  }

  /* --- Bind Workbench Interactions --- */
  function bindWorkbenchEvents(root) {
    const rerender = function (refocusId) {
      const activeEl = document.activeElement;
      const keepId = refocusId || (activeEl && activeEl.tagName === "INPUT" && activeEl.id ? activeEl.id : null);
      const pos = keepId && activeEl && activeEl.selectionStart != null ? activeEl.selectionStart : null;
      renderWorkbench(root);
      if (keepId) {
        const next = root.querySelector("#" + keepId);
        if (next) {
          next.focus();
          if (pos != null && next.setSelectionRange) {
            try { next.setSelectionRange(pos, pos); } catch (_e) {}
          }
        }
      }
    };

    // Narrow compact header menu (<= 920px)
    const narrowMenuBtn = root.querySelector("#wb-narrow-menu");
    if (narrowMenuBtn) narrowMenuBtn.addEventListener("click", function () {
      NS.openMenu(narrowMenuBtn, [
        { section: "工程与配置" },
        { label: "保存工程", icon: "save", shortcut: "Ctrl+S", disabled: NS.state.runtime === "readonly", onClick: function () { wb.dirty = false; NS.notify("工程已保存", "ok"); rerender(); } },
        { label: "导出与云包配置…", icon: "download", onClick: function () { if (NS.openExportModal) NS.openExportModal(); } },
        { label: "统一项目设置…", icon: "settings", onClick: function () { if (NS.openProjectSettingsModal) NS.openProjectSettingsModal(); } },
        { divider: true },
        { section: "编辑与布局" },
        { label: "撤销", icon: "undo", shortcut: "Ctrl+Z", onClick: function () { NS.notify("已撤销上一步编辑事务", "info"); } },
        { label: "重做", icon: "redo", shortcut: "Ctrl+Y", onClick: function () { NS.notify("已重做编辑事务", "info"); } },
        { label: "重置默认布局", icon: "layout", onClick: function () { wb.leftWidth = 264; wb.rightWidth = 320; wb.bottomHeight = 256; wb.focusMode = false; wb.leftOpen = true; wb.rightOpen = !isNarrowViewport(); wb.bottomOpen = true; wb.bottomMaximized = false; NS.notify("已重置工作台布局", "ok"); rerender(); } },
      ]);
    });

    // Top Header Dropdown Menus
    root.querySelectorAll("[data-wb-menu]").forEach(function (btn) {
      btn.addEventListener("click", function () {
        const key = btn.dataset.wbMenu;
        if (key === "project") {
          NS.openMenu(btn, [
            { label: "保存工程", icon: "save", shortcut: "Ctrl+S", disabled: NS.state.runtime === "readonly", onClick: function () { wb.dirty = false; NS.notify("工程已保存", "ok"); rerender(); } },
            { label: "重新扫描工程", icon: "reset", onClick: function () { NS.notify("已重新扫描资产目录，命中 42 项缓存", "info"); } },
            { divider: true },
            { label: "下载工程 ZIP 归档", icon: "download", onClick: function () { NS.notify("已开始打包 AfterTheRain.zip", "info"); } },
          ]);
        } else if (key === "export") {
          NS.openMenu(btn, [
            { label: "云包与高级导出配置…", icon: "settings", onClick: function () { if (NS.openExportModal) NS.openExportModal(); } },
            { divider: true },
            { section: "快速导出完整包" },
            { label: "导出 Web (独立服务端 + fpak)", icon: "globe", onClick: function () { NS.notify("开始构建 Web 发布包…", "info"); } },
            { label: "导出 Windows DX12", icon: "cube", onClick: function () { NS.notify("开始构建 Windows DX12 包…", "info"); } },
            { label: "导出 Android APK (Vulkan)", icon: "download", onClick: function () { NS.notify("开始构建 Android ARM64 APK…", "info"); } },
          ]);
        } else if (key === "view") {
          NS.openMenu(btn, [
            { section: "工作区布局预设" },
            { label: "默认四区工作台", checked: !wb.focusMode && wb.leftOpen && wb.rightOpen, onClick: function () { wb.focusMode = false; wb.leftOpen = true; wb.rightOpen = !isNarrowViewport(); wb.bottomOpen = true; wb.bottomMaximized = false; rerender(); } },
            { label: "视口专注模式", checked: wb.focusMode, shortcut: "Esc 退出", onClick: function () { wb.focusMode = true; rerender(); } },
            { label: "宽屏资产浏览模式", checked: !wb.leftOpen && wb.bottomHeight > 360, onClick: function () { wb.focusMode = false; wb.leftOpen = false; wb.bottomOpen = true; wb.bottomPanel = "browser"; wb.bottomHeight = 380; rerender(); } },
            { divider: true },
            { label: "左侧停靠区", checked: wb.leftOpen, onClick: function () { wb.leftOpen = !wb.leftOpen; if (wb.leftOpen && isNarrowViewport()) wb.rightOpen = false; rerender(); } },
            { label: "右侧停靠区", checked: wb.rightOpen, onClick: function () { wb.rightOpen = !wb.rightOpen; if (wb.rightOpen && isNarrowViewport()) wb.leftOpen = false; rerender(); } },
            { label: "底部停靠区", checked: wb.bottomOpen, onClick: function () { wb.bottomOpen = !wb.bottomOpen; rerender(); } },
            { divider: true },
            { label: "重置默认布局并回收全部弹窗", icon: "layout", onClick: function () { wb.leftWidth = 264; wb.rightWidth = 320; wb.bottomHeight = 256; wb.focusMode = false; wb.leftOpen = true; wb.rightOpen = !isNarrowViewport(); wb.bottomOpen = true; wb.bottomMaximized = false; NS.notify("已重置工作台布局并回收副屏弹窗", "ok"); rerender(); } },
          ]);
        }
      });
    });

    // Project Settings unified modal trigger
    ["#wb-open-settings", "#wb-rail-settings", "#wb-world-open-settings"].forEach(function (sel) {
      const el = root.querySelector(sel);
      if (el) el.addEventListener("click", function () { if (NS.openProjectSettingsModal) NS.openProjectSettingsModal(); });
    });

    // Global PIE controls in Header
    const playBtn = root.querySelector("#vt-play");
    if (playBtn) playBtn.addEventListener("click", function () { NS.setState({ runtime: "playing" }); NS.notify("已进入 Play Mode (PIE)", "ok"); });
    const pauseBtn = root.querySelector("#vt-pause");
    if (pauseBtn) pauseBtn.addEventListener("click", function () { NS.setState({ runtime: NS.state.runtime === "paused" ? "playing" : "paused" }); });
    const stopBtn = root.querySelector("#vt-stop");
    if (stopBtn) stopBtn.addEventListener("click", function () { NS.setState({ runtime: "editing" }); NS.notify("已停止运行，恢复编辑场景", "info"); });

    // Header actions
    const saveBtn = root.querySelector("#save-project");
    if (saveBtn) saveBtn.addEventListener("click", function () { wb.dirty = false; NS.notify("工程已保存", "ok"); rerender(); });
    const undoBtn = root.querySelector("#undo");
    if (undoBtn) undoBtn.addEventListener("click", function () { NS.notify("已撤销上一步编辑事务", "info"); });
    const redoBtn = root.querySelector("#redo");
    if (redoBtn) redoBtn.addEventListener("click", function () { NS.notify("已重做编辑事务", "info"); });
    const cmdBtn = root.querySelector("#wb-cmd-palette");
    if (cmdBtn) cmdBtn.addEventListener("click", function () { if (NS.openCommandPalette) NS.openCommandPalette(); });
    const focusBtn = root.querySelector("#btn-focus-mode");
    if (focusBtn) focusBtn.addEventListener("click", function () { wb.focusMode = !wb.focusMode; rerender(); });
    const exitFocus = root.querySelector("#btn-exit-focus");
    if (exitFocus) exitFocus.addEventListener("click", function () { wb.focusMode = false; rerender(); });
    const retryShader = root.querySelector("#wb-retry-shader");
    if (retryShader) retryShader.addEventListener("click", function () { wb.selectedAssetUid = null; NS.setState({ runtime: "editing" }); NS.notify("已重新编译 wet_surface.wesl，管线就绪", "ok"); });
    const insRetryShader = root.querySelector("#wb-ins-retry-shader");
    if (insRetryShader) insRetryShader.addEventListener("click", function () { wb.selectedAssetUid = null; NS.setState({ runtime: "editing" }); NS.notify("已重新编译 wet_surface.wesl，管线就绪", "ok"); });
    const shaderBadge = root.querySelector("#shader-error-badge");
    if (shaderBadge) shaderBadge.addEventListener("click", function () {
      wb.focusMode = false; wb.rightOpen = true; if (isNarrowViewport()) wb.leftOpen = false; wb.rightPanel = "inspector"; wb.inspectorPinned = false; wb.activeTab = "scene"; wb.selectedAssetUid = "shd-01";
      NS.notify("已切换右侧检查器并定位 Shader 编译诊断", "warn");
      rerender();
    });

    // Rails & Collapses (Mutually exclusive Left/Right drawers in <= 920px narrow mode)
    root.querySelectorAll("[data-rail]").forEach(function (btn) {
      btn.addEventListener("click", function () {
        const parts = btn.dataset.rail.split(":");
        const narrowNow = isNarrowViewport();
        if (parts[0] === "left") {
          if (wb.leftOpen && wb.leftPanel === parts[1]) wb.leftOpen = false;
          else { wb.leftOpen = true; wb.leftPanel = parts[1]; wb.focusMode = false; if (narrowNow) wb.rightOpen = false; }
        } else {
          if (wb.rightOpen && wb.rightPanel === parts[1]) wb.rightOpen = false;
          else { wb.rightOpen = true; wb.rightPanel = parts[1]; wb.focusMode = false; if (narrowNow) wb.leftOpen = false; }
        }
        rerender();
      });
    });
    root.querySelectorAll("[data-collapse]").forEach(function (btn) {
      btn.addEventListener("click", function () {
        if (btn.dataset.collapse === "left") wb.leftOpen = false;
        if (btn.dataset.collapse === "right") wb.rightOpen = false;
        rerender();
      });
    });
    const resetRail = root.querySelector("#wb-reset-layout");
    if (resetRail) resetRail.addEventListener("click", function () {
      wb.leftWidth = 264; wb.rightWidth = 320; wb.bottomHeight = 256; wb.cbFoldersWidth = 184; wb.focusMode = false; wb.leftOpen = true; wb.rightOpen = !isNarrowViewport(); wb.bottomOpen = true; wb.bottomMaximized = false;
      NS.notify("已重置工作区布局并回收弹窗", "ok");
      rerender();
    });

    // Splitters real drag + double-click reset (supports left, right, bottom, cb-folders)
    root.querySelectorAll(".splitter[data-split]").forEach(function (sp) {
      sp.addEventListener("dblclick", function () {
        if (sp.dataset.split === "left") wb.leftWidth = 264;
        if (sp.dataset.split === "right") wb.rightWidth = 320;
        if (sp.dataset.split === "bottom") wb.bottomHeight = 256;
        if (sp.dataset.split === "cb-folders") wb.cbFoldersWidth = 184;
        rerender();
      });
      sp.addEventListener("pointerdown", function (e) {
        e.preventDefault();
        sp.classList.add("dragging");
        sp.setPointerCapture(e.pointerId);
        const startX = e.clientX, startY = e.clientY;
        const kind = sp.dataset.split;
        const orig = kind === "left" ? wb.leftWidth : kind === "right" ? wb.rightWidth : kind === "cb-folders" ? wb.cbFoldersWidth : wb.bottomHeight;
        const onMove = function (ev) {
          if (kind === "left") wb.leftWidth = Math.max(188, Math.min(460, orig + (ev.clientX - startX)));
          else if (kind === "right") wb.rightWidth = Math.max(252, Math.min(520, orig - (ev.clientX - startX)));
          else if (kind === "cb-folders") wb.cbFoldersWidth = Math.max(120, Math.min(340, orig + (ev.clientX - startX)));
          else wb.bottomHeight = Math.max(144, Math.min(480, orig - (ev.clientY - startY)));
          const sel = kind === "left" ? "#left-dock" : kind === "right" ? "#right-dock" : kind === "cb-folders" ? "#cb-folders" : "#bottom-dock";
          const target = root.querySelector(sel);
          const nextVal = kind === "left" ? wb.leftWidth : kind === "right" ? wb.rightWidth : kind === "cb-folders" ? wb.cbFoldersWidth : wb.bottomHeight;
          if (target) target.style[kind === "bottom" ? "height" : "width"] = nextVal + "px";
          drawViewportCanvas(root);
        };
        const onUp = function () {
          sp.classList.remove("dragging");
          sp.removeEventListener("pointermove", onMove);
          sp.removeEventListener("pointerup", onUp);
        };
        sp.addEventListener("pointermove", onMove);
        sp.addEventListener("pointerup", onUp);
      });
    });

    // Document Tabs (click, middle-click close, right-click menu, close button)
    root.querySelectorAll(".editor-tab[data-tab]").forEach(function (tab) {
      tab.addEventListener("click", function (e) {
        if (e.target.closest(".editor-tab-close")) return;
        wb.activeTab = tab.dataset.tab;
        wb.selectedAssetUid = null;
        rerender();
      });
      tab.addEventListener("auxclick", function (e) {
        if (e.button === 1 && tab.dataset.tab !== "scene") {
          wb.tabs = wb.tabs.filter(function (t) { return t.id !== tab.dataset.tab; });
          if (wb.activeTab === tab.dataset.tab) { wb.activeTab = "scene"; wb.selectedAssetUid = null; }
          rerender();
        }
      });
      tab.addEventListener("contextmenu", function (e) {
        e.preventDefault();
        NS.openMenu({ x: e.clientX, y: e.clientY }, [
          { label: "关闭当前标签", disabled: tab.dataset.tab === "scene", onClick: function () { wb.tabs = wb.tabs.filter(function (t) { return t.id !== tab.dataset.tab; }); if (wb.activeTab === tab.dataset.tab) { wb.activeTab = "scene"; wb.selectedAssetUid = null; } rerender(); } },
          { label: "关闭其他资产标签", onClick: function () { wb.tabs = wb.tabs.filter(function (t) { return t.id === "scene" || t.id === tab.dataset.tab; }); rerender(); } },
          { label: "关闭全部非主场景标签", onClick: function () { wb.tabs = wb.tabs.slice(0, 1); wb.activeTab = "scene"; wb.selectedAssetUid = null; rerender(); } },
        ]);
      });
    });
    root.querySelectorAll("[data-close-tab]").forEach(function (btn) {
      btn.addEventListener("click", function (e) {
        e.stopPropagation();
        const id = btn.dataset.closeTab;
        wb.tabs = wb.tabs.filter(function (t) { return t.id !== id; });
        if (wb.activeTab === id) wb.activeTab = "scene";
        rerender();
      });
    });
    const animToggleDocks = root.querySelector("#wb-anim-toggle-docks");
    if (animToggleDocks) animToggleDocks.addEventListener("click", function () { wb.animShowDocks = !wb.animShowDocks; rerender(); });
    root.querySelectorAll("[data-anim-subtab]").forEach(function (b) {
      b.addEventListener("click", function () { wb.animSubTab = b.dataset.animSubtab; rerender(); });
    });

    // SceneToolbar & Preview Toolbar controls
    root.querySelectorAll("[data-tool]").forEach(function (btn) {
      btn.addEventListener("click", function () { wb.activeTool = Number(btn.dataset.tool); rerender(); });
    });
    const vtCompact = root.querySelector("#vt-compact");
    if (vtCompact) vtCompact.addEventListener("click", function () {
      NS.openMenu(vtCompact, [
        { label: "选择 (Q)", icon: "select", checked: wb.activeTool === 0, onClick: function () { wb.activeTool = 0; rerender(); } },
        { label: "移动 (W)", icon: "move", checked: wb.activeTool === 1, onClick: function () { wb.activeTool = 1; rerender(); } },
        { label: "旋转 (E)", icon: "rotate", checked: wb.activeTool === 2, onClick: function () { wb.activeTool = 2; rerender(); } },
        { label: "缩放 (R)", icon: "scale", checked: wb.activeTool === 3, onClick: function () { wb.activeTool = 3; rerender(); } },
      ]);
    });
    const spBtn = root.querySelector("#wb-toggle-space");
    if (spBtn) spBtn.addEventListener("click", function () { wb.localSpace = !wb.localSpace; rerender(); });
    const snapBtn = root.querySelector("#wb-toggle-snap");
    if (snapBtn) snapBtn.addEventListener("click", function () { wb.snapEnabled = !wb.snapEnabled; rerender(); });
    const focusEntBtn = root.querySelector("#wb-focus-ent");
    if (focusEntBtn) focusEntBtn.addEventListener("click", function () { NS.notify("相机已聚焦至 " + currentEntity().name, "info"); });
    const flyBtn = root.querySelector("#wb-fly-btn");
    if (flyBtn) flyBtn.addEventListener("click", function () { NS.notify("已切换相机漫游模式（WASD 移动 · Q/E 升降 · Esc 退出）", "info"); });
    const rdocBtn = root.querySelector("#wb-renderdoc-btn");
    if (rdocBtn) rdocBtn.addEventListener("click", function () { NS.notify("RenderDoc 已抓取当前 DX12 帧至 %LOCALAPPDATA%\\FalxEngine\\Captures", "ok"); });
    const animSaveBtn = root.querySelector("#wb-anim-save");
    if (animSaveBtn) animSaveBtn.addEventListener("click", function () { NS.notify("已保存动画图 vanguard_locomotion.anim.json", "ok"); });
    const dbgBtn = root.querySelector("#viewport-debug-view");
    if (dbgBtn) dbgBtn.addEventListener("click", function () {
      NS.openSelectPopover(dbgBtn, NS.DATA.DEBUG_VIEWS, wb.debugView, function (val, opt) {
        wb.debugView = val;
        NS.notify("视口调试视图已切换为：" + opt.label, "info");
        rerender();
      }, false);
    });
    const projBtn = root.querySelector("#wb-proj-btn");
    if (projBtn) projBtn.addEventListener("click", function () {
      NS.openSelectPopover(projBtn, ["透视", "顶视 (正交)", "前视 (正交)", "右视 (正交)"].map(function (v) { return { value: v, label: v }; }), wb.projection, function (v) { wb.projection = v; rerender(); }, false);
    });
    const dispBtn = root.querySelector("#wb-display-btn");
    if (dispBtn) dispBtn.addEventListener("click", function () {
      NS.openMenu(dispBtn, [
        { section: "视口辅助显示" },
        { label: "选中轮廓", checked: true },
        { label: "参考网格", checked: true },
        { label: "灯光与相机辅助", checked: true },
      ], { alignRight: true });
    });
    const scaleBtn = root.querySelector("#viewport-scale");
    if (scaleBtn) scaleBtn.addEventListener("click", function () {
      NS.openMenu(scaleBtn, [
        { section: "视口渲染画质比例 (#viewport-scale)" },
        { label: "自动 (推荐)", checked: wb.quality === "自动", onClick: function () { wb.quality = "自动"; rerender(); } },
        { label: "原生 100%", checked: wb.quality === "100%", onClick: function () { wb.quality = "100%"; rerender(); } },
        { label: "超采样 150%", checked: wb.quality === "150%", onClick: function () { wb.quality = "150%"; rerender(); } },
      ], { alignRight: true });
    });

    // Viewport simulated Gizmo drag readout (live DOM update in .vp-hud-tl without disrupting pointer capture)
    const vpCanvas = root.querySelector("#viewport");
    if (vpCanvas && wb.activeTab === "scene") {
      vpCanvas.addEventListener("pointerdown", function (e) {
        if (e.button !== 0 || NS.state.runtime !== "editing") return;
        const startX = e.clientX;
        const ent = currentEntity();
        const origX = ent.pos[0];
        const hudTL = root.querySelector(".vp-hud-tl");
        vpCanvas.setPointerCapture(e.pointerId);
        const onMove = function (ev) {
          const dx = Number(((ev.clientX - startX) * 0.03).toFixed(2));
          ent.pos[0] = Number((origX + dx).toFixed(2));
          wb.gizmoReadout = "移动 ΔX " + (dx >= 0 ? "+" : "") + dx.toFixed(2) + " m" + (wb.snapEnabled ? " (吸附)" : "");
          wb.dirty = true;
          if (hudTL) {
            let pill = hudTL.querySelector("#wb-gizmo-readout");
            if (!pill) {
              pill = document.createElement("div");
              pill.id = "wb-gizmo-readout";
              pill.className = "vp-pill accent mono-num";
              hudTL.appendChild(pill);
            }
            pill.textContent = wb.gizmoReadout;
          }
          drawViewportCanvas(root);
        };
        const onUp = function () {
          vpCanvas.removeEventListener("pointermove", onMove);
          vpCanvas.removeEventListener("pointerup", onUp);
          wb.gizmoReadout = null;
          rerender();
        };
        vpCanvas.addEventListener("pointermove", onMove);
        vpCanvas.addEventListener("pointerup", onUp);
      });
    }

    const perfToggle = root.querySelector("#wb-perf-toggle");
    if (perfToggle) perfToggle.addEventListener("click", function () { wb.perfExpanded = !wb.perfExpanded; rerender(); });

    // Hierarchy Scene Switcher + Events
    const sceneSw = root.querySelector("#wb-scene-switch");
    if (sceneSw) sceneSw.addEventListener("click", function () {
      NS.openSelectPopover(sceneSw, [
        { value: "after_the_rain.scene.toml", label: "after_the_rain.scene.toml (主场景)", icon: "map", color: "var(--kind-scene)" },
        { value: "alley_sublevel.scene.toml", label: "alley_sublevel.scene.toml (子关卡)", icon: "map", color: "var(--kind-level)" },
      ], wb.activeScene, function (v) { wb.activeScene = v; NS.notify("已切换场景层级：" + v, "info"); rerender(); }, false);
    });

    // Hierarchy events (3-zone drag, filter, rename, context menu, confirm delete)
    const hSearch = root.querySelector("#wb-hier-search");
    if (hSearch) hSearch.addEventListener("input", function () { wb.hierSearch = hSearch.value; rerender(); });
    root.querySelectorAll("[data-hfilter]").forEach(function (c) {
      c.addEventListener("click", function () { wb.hierFilter = c.dataset.hfilter; rerender(); });
    });
    const addEntBtn = root.querySelector("#wb-add-entity");
    if (addEntBtn) addEntBtn.addEventListener("click", function () {
      NS.openMenu(addEntBtn, [
        { section: "基础几何体" },
        { label: "立方体 (Cube)", icon: "cube", onClick: function () { const id = wb.entities.length + 1; wb.entities.push({ id: id, parent: 5, name: "Cube_" + id, kind: "mesh", icon: "cube", color: "var(--kind-mesh)", tag: "Mesh", visible: true, pos: [1, 0, 0], rot: [0, 0, 0], scale: [1, 1, 1] }); wb.selectedEntityId = id; wb.dirty = true; NS.notify("已创建实体 Cube_" + id, "ok"); rerender(); } },
        { label: "点光源 (Point Light)", icon: "light", onClick: function () { NS.notify("已创建点光源节点", "ok"); } },
        { divider: true },
        { section: "世界流送分区" },
        { label: "Manual CellBox", icon: "box", onClick: function () { NS.notify("已创建手动流送盒", "ok"); } },
      ]);
    });

    root.querySelectorAll(".tree-row[data-entity]").forEach(function (row) {
      const id = Number(row.dataset.entity);
      row.addEventListener("click", function (e) {
        if (e.target.closest("button, input")) return;
        wb.selectedEntityId = id;
        wb.selectedAssetUid = null;
        rerender();
      });
      row.addEventListener("dblclick", function () {
        wb.renamingId = id;
        rerender();
        const inp = root.querySelector("#wb-rename-inp");
        if (inp) { inp.focus(); inp.select(); }
      });
      row.addEventListener("contextmenu", function (e) {
        e.preventDefault();
        wb.selectedEntityId = id;
        const ent = wb.entities.find(function (x) { return x.id === id; });
        NS.openMenu({ x: e.clientX, y: e.clientY }, [
          { label: "聚焦视口", icon: "focus", shortcut: "F", onClick: function () { NS.notify("已聚焦实体 " + ent.name, "info"); } },
          { label: "重命名", icon: "code", shortcut: "F2", onClick: function () { wb.renamingId = id; rerender(); } },
          { label: "复制节点", icon: "copy", shortcut: "Ctrl+D", onClick: function () { NS.notify("已复制子树 " + ent.name, "ok"); } },
          { divider: true },
          { label: "删除节点", icon: "trash", shortcut: "Del", danger: true, onClick: function () { if (NS.openDeleteEntityModal) NS.openDeleteEntityModal(ent.name); } },
        ]);
      });
      // 3-Zone Drag Feedback (.drop-before / .drop-inside / .drop-after)
      row.addEventListener("dragstart", function () { wb.dragEntityId = id; });
      row.addEventListener("dragover", function (e) {
        if (!wb.dragEntityId || wb.dragEntityId === id) return;
        e.preventDefault();
        const r = row.getBoundingClientRect();
        const ratio = (e.clientY - r.top) / r.height;
        row.classList.remove("drop-before", "drop-inside", "drop-after");
        if (ratio < 0.25) row.classList.add("drop-before");
        else if (ratio > 0.75) row.classList.add("drop-after");
        else row.classList.add("drop-inside");
      });
      row.addEventListener("dragleave", function () { row.classList.remove("drop-before", "drop-inside", "drop-after"); });
      row.addEventListener("drop", function (e) {
        e.preventDefault();
        const zone = row.classList.contains("drop-before") ? "前插排序" : row.classList.contains("drop-after") ? "后插排序" : "设为子节点";
        row.classList.remove("drop-before", "drop-inside", "drop-after");
        wb.dragEntityId = null;
        wb.dirty = true;
        NS.notify("层级拖拽完成：" + zone, "ok");
        rerender();
      });
    });

    const renameInp = root.querySelector("#wb-rename-inp");
    if (renameInp) {
      let done = false;
      const finish = function (save) {
        if (done) return;
        done = true;
        if (save) {
          const ent = wb.entities.find(function (x) { return x.id === wb.renamingId; });
          if (ent && renameInp.value.trim()) ent.name = renameInp.value.trim();
        }
        wb.renamingId = null;
        rerender();
      };
      renameInp.focus();
      renameInp.select();
      renameInp.addEventListener("blur", function () { finish(true); });
      renameInp.addEventListener("keydown", function (e) {
        if (e.key === "Enter") {
          e.preventDefault();
          e.stopPropagation();
          finish(true);
        } else if (e.key === "Escape") {
          e.preventDefault();
          e.stopPropagation();
          finish(false);
        }
      });
    }
    root.querySelectorAll("[data-caret]").forEach(function (b) {
      b.addEventListener("click", function (e) { e.stopPropagation(); const id = b.dataset.caret; wb.hierCollapsed[id] = !wb.hierCollapsed[id]; rerender(); });
    });
    root.querySelectorAll("[data-vis]").forEach(function (b) {
      b.addEventListener("click", function (e) { e.stopPropagation(); const ent = wb.entities.find(function (x) { return x.id === Number(b.dataset.vis); }); if (ent) { ent.visible = !ent.visible; rerender(); } });
    });

    // Inspector events
    const pinBtn = root.querySelector("#wb-ins-pin");
    if (pinBtn) pinBtn.addEventListener("click", function () { wb.inspectorPinned = !wb.inspectorPinned; rerender(); });
    const descBtn = root.querySelector("#wb-ins-desc");
    if (descBtn) descBtn.addEventListener("click", function () { wb.inspectorShowDesc = !wb.inspectorShowDesc; rerender(); });
    const insSearch = root.querySelector("#wb-ins-search");
    if (insSearch) insSearch.addEventListener("input", function () {
      wb.inspectorSearch = insSearch.value;
      const term = wb.inspectorSearch.trim().toLowerCase();
      root.querySelectorAll("#inspector-body .comp-card").forEach(function (card) {
        card.hidden = !!term && card.textContent.toLowerCase().indexOf(term) < 0;
      });
    });
    const addCompBtn = root.querySelector("#wb-add-comp");
    if (addCompBtn) addCompBtn.addEventListener("click", function () {
      NS.openMenu(addCompBtn, [
        { section: "渲染与光照" },
        { label: "光源 (Light)", icon: "light", onClick: function () { NS.notify("已添加组件 falx.light", "ok"); } },
        { label: "相机 (Camera)", icon: "camera", onClick: function () { NS.notify("已添加组件 falx.camera", "ok"); } },
        { divider: true },
        { section: "流送与脚本" },
        { label: "流送盒 (CellBox)", icon: "box", onClick: function () { NS.notify("已添加组件 falx.cell_box", "ok"); } },
        { label: "加载模式 (LoadMode)", icon: "download", onClick: function () { NS.notify("已添加组件 falx.load_mode", "ok"); } },
        { label: "Rust 行为绑定", icon: "code", onClick: function () { NS.notify("已添加行为槽位", "ok"); } },
      ]);
    });
    const inlineMatBtn = root.querySelector("#wb-toggle-inline-mat");
    if (inlineMatBtn) inlineMatBtn.addEventListener("click", function () { wb.matInlineExpanded = !wb.matInlineExpanded; rerender(); });
    const openMatTab = root.querySelector("[data-open-mat-tab]");
    if (openMatTab) openMatTab.addEventListener("click", function () { wb.activeTab = "material:mat-01"; rerender(); });
    const delEntBtn = root.querySelector("#delete-object");
    if (delEntBtn) delEntBtn.addEventListener("click", function () { if (NS.openDeleteEntityModal) NS.openDeleteEntityModal(currentEntity().name); });
    const wbColor = root.querySelector(".wb-color-demo");
    if (wbColor) wbColor.addEventListener("click", function () {
      NS.openColorPicker(wbColor, {
        label: "基础色 (BaseColor)",
        value: [0.32, 0.48, 0.71],
        onChange: function (_rgb, hex) {
          wbColor.querySelector(".color-swatch-fill").style.background = hex;
          wbColor.querySelector(".color-swatch-text").textContent = hex;
        },
      });
    });
    root.querySelectorAll("[data-toggle-card]").forEach(function (h) {
      h.addEventListener("click", function () { h.closest(".comp-card").classList.toggle("collapsed"); });
    });
    root.querySelectorAll("input[data-tr-field]").forEach(function (inp) {
      inp.addEventListener("input", function () {
        const ent = currentEntity();
        const k = inp.dataset.trField === "translation" ? "pos" : inp.dataset.trField === "rotation" ? "rot" : "scale";
        ent[k][Number(inp.dataset.trIdx)] = parseFloat(inp.value) || 0;
        drawViewportCanvas(root);
      });
    });

    // Bottom dock tabs & controls
    root.querySelectorAll(".dock-tab[data-dock]").forEach(function (t) {
      t.addEventListener("click", function () { wb.bottomOpen = true; wb.bottomPanel = t.dataset.dock; rerender(); });
    });
    const bMax = root.querySelector("#wb-bottom-max");
    if (bMax) bMax.addEventListener("click", function () { wb.bottomOpen = true; wb.bottomMaximized = !wb.bottomMaximized; rerender(); });
    const bCol = root.querySelector("#wb-bottom-collapse");
    if (bCol) bCol.addEventListener("click", function () { wb.bottomOpen = !wb.bottomOpen; if (!wb.bottomOpen) wb.bottomMaximized = false; rerender(); });
    const popBtn = root.querySelector("#wb-popout-panel");
    if (popBtn) popBtn.addEventListener("click", function () { NS.notify("已模拟弹出独立副屏工具窗，可切至「视图 4 · 专项视图与副屏」查看完整窗壳", "info"); });

    // Content Browser events
    root.querySelectorAll("[data-folder]").forEach(function (el) {
      el.addEventListener("click", function () { wb.cbFolder = el.dataset.folder; rerender(); });
    });
    const cbSearch = root.querySelector("#wb-cb-search");
    if (cbSearch) cbSearch.addEventListener("input", function () { wb.cbSearch = cbSearch.value; rerender("wb-cb-search"); });
    const cbImport = root.querySelector("#wb-cb-import");
    if (cbImport) cbImport.addEventListener("click", function () { NS.notify("请选择 .glb / .png / .jpg / .hdr 文件导入当前目录", "info"); });
    const cbNew = root.querySelector("#wb-cb-new");
    if (cbNew) cbNew.addEventListener("click", function () {
      NS.openMenu(cbNew, [
        { section: "新建资产到 " + wb.cbFolder },
        { label: "新建 PBR 材质 (.material.toml)", icon: "circle", onClick: function () { NS.notify("已创建新材质资产", "ok"); } },
        { label: "新建角色动画图 (.anim.json)", icon: "activity", onClick: function () { NS.notify("已创建动画图资产", "ok"); } },
        { label: "新建场景 (.scene.toml)", icon: "map", onClick: function () { NS.notify("已创建场景资产", "ok"); } },
        { divider: true },
        { label: "新建文件夹", icon: "folder", onClick: function () { if (NS.openRenameAssetModal) NS.openRenameAssetModal((wb.cbFolder + "/new_folder").replace(/^\/+/, "")); } },
      ], { alignRight: true });
    });
    const evictBtn = root.querySelector("#wb-evict-btn");
    if (evictBtn) evictBtn.addEventListener("click", function () { NS.notify("已回收 6 项零引用资产，释放 42.8 MiB VRAM", "ok"); });
    const analyzeBtn = root.querySelector("#wb-analyze-btn");
    if (analyzeBtn) analyzeBtn.addEventListener("click", function () { NS.notify("依赖分析完成：总包体 318 MiB · 首屏必载 28.4 MiB (91% 延迟流送)", "info"); });
    const cbKindBtn = root.querySelector("#wb-cb-kind-btn");
    if (cbKindBtn) cbKindBtn.addEventListener("click", function () {
      const opts = [{ value: "all", label: "全部类型 (11)" }].concat(Object.keys(NS.DATA.KIND_META).map(function (k) {
        const m = NS.DATA.KIND_META[k];
        return { value: k, label: m.label + " (" + k + ")", icon: m.icon, color: m.color };
      }));
      NS.openSelectPopover(cbKindBtn, opts, wb.cbKind, function (v) { wb.cbKind = v; rerender(); }, true);
    });
    root.querySelectorAll("[data-cbview]").forEach(function (b) {
      b.addEventListener("click", function () { wb.cbView = b.dataset.cbview; rerender(); });
    });
    root.querySelectorAll("[data-asset]").forEach(function (card) {
      card.addEventListener("click", function () { wb.selectedAssetUid = card.dataset.asset; rerender(); });
      card.addEventListener("contextmenu", function (e) {
        e.preventDefault();
        const a = NS.DATA.ASSETS.find(function (x) { return x.uid === card.dataset.asset; });
        NS.openMenu({ x: e.clientX, y: e.clientY }, [
          { label: "打开编辑器标签", icon: "externalLink", onClick: function () { NS.notify("已打开 " + a.name, "info"); } },
          { label: "移动 / 重命名…", icon: "code", onClick: function () { if (NS.openRenameAssetModal) NS.openRenameAssetModal((a.folder + "/" + a.name).replace(/^\/+/, "")); } },
          { divider: true },
          { label: "删除资产", icon: "trash", danger: true, onClick: function () { if (NS.openDeleteEntityModal) NS.openDeleteEntityModal(a.name); } },
        ]);
      });
    });

    // Console events
    root.querySelectorAll("[data-loglvl]").forEach(function (c) {
      c.addEventListener("click", function () { wb.logLevel = c.dataset.loglvl; rerender(); });
    });
    const logSearch = root.querySelector("#wb-log-search");
    if (logSearch) logSearch.addEventListener("input", function () { wb.logSearch = logSearch.value; rerender(); });
    const logLock = root.querySelector("#wb-log-autoscroll");
    if (logLock) logLock.addEventListener("click", function () { wb.logAutoScroll = !wb.logAutoScroll; rerender(); });
    const logClear = root.querySelector("#wb-log-clear");
    if (logClear) logClear.addEventListener("click", function () { wb.logs = []; rerender(); });

    // Status bar jump to console
    const statusJump = root.querySelector("#wb-status-jump");
    if (statusJump) statusJump.addEventListener("click", function () { wb.bottomOpen = true; wb.bottomPanel = "console"; wb.focusMode = false; rerender(); });

    root.querySelectorAll("[data-goto-view]").forEach(function (b) {
      b.addEventListener("click", function () { NS.setState({ view: b.dataset.gotoView }); });
    });

    // Global F2 Hierarchy inline rename shortcut (bound once)
    if (!wb._f2Bound) {
      wb._f2Bound = true;
      document.addEventListener("keydown", function (e) {
        const inField = e.target && (e.target.tagName === "INPUT" || e.target.tagName === "TEXTAREA");
        if (e.key === "F2" && !inField && NS.state.view === "workbench" && NS.state.runtime === "editing" && wb.leftOpen && wb.leftPanel === "hierarchy") {
          e.preventDefault();
          wb.renamingId = wb.selectedEntityId;
          const pane = document.getElementById("view-workbench");
          if (pane) renderWorkbench(pane);
        }
      });
    }
  }

  NS.workbenchEscHandler = function () {
    if (wb.focusMode) {
      wb.focusMode = false;
      const pane = document.getElementById("view-workbench");
      if (pane) renderWorkbench(pane);
      return true;
    }
    return false;
  };
  NS.redrawWorkbenchViewport = drawViewportCanvas;
  NS.renderWorkbench = renderWorkbench;
})(window);
