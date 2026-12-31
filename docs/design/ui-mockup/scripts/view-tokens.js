/* ==========================================================================
   View 6: Live Design Tokens Dictionary v1.0 (100% :root Token Coverage)
   Reads real computed CSS custom properties from :root dynamically!
   ========================================================================== */
(function (global) {
  "use strict";
  const NS = (global.FalxMockup = global.FalxMockup || {});

  const COLOR_GROUPS = [
    {
      title: "表面深度与交互叠加面（Surface 5+1 + Overlays）",
      desc: "中性微冷炭灰，确保 3D PBR 视口零偏色与清晰纵深",
      tokens: [
        "--surface-canvas", "--surface-0", "--surface-1", "--surface-2", "--surface-3", "--surface-4",
        "--surface-hover", "--surface-active", "--surface-glass", "--surface-scrim",
      ],
    },
    {
      title: "边框、高光与文本色阶（Borders & Text）",
      desc: "主文本 > 12:1、次级文本 > 6.5:1 对比度",
      tokens: [
        "--border-subtle", "--border-default", "--border-strong", "--border-highlight", "--border-highlight-strong",
        "--text-primary", "--text-secondary", "--text-muted", "--text-disabled", "--text-on-accent",
      ],
    },
    {
      title: "全局唯一主强调色与焦点环（Single Primary Accent）",
      desc: "全站所有主按钮、选中高亮、滑块填充与焦点环唯一指定主色",
      tokens: [
        "--accent", "--accent-hover", "--accent-active", "--accent-soft", "--accent-soft-hover",
        "--accent-fill-end", "--accent-border", "--accent-text",
      ],
    },
    {
      title: "语义状态色全阶（Semantic Full Matrix）",
      desc: "含实色 / 软底 / 悬停 / 按下 / 描边 / 浅字及原生关闭悬停色",
      tokens: [
        "--ok", "--ok-soft", "--ok-soft-hover", "--ok-border", "--ok-text",
        "--warn", "--warn-soft", "--warn-border", "--warn-text",
        "--danger", "--danger-soft", "--danger-soft-hover", "--danger-soft-active", "--danger-border", "--danger-text",
        "--window-close-hover",
        "--info", "--info-soft", "--info-border", "--info-text",
      ],
    },
    {
      title: "坐标轴与色彩通道色（XYZW / RGBA + 手柄底）",
      desc: "用于 3D Gizmo、VectorInput 与 ColorInput 修正后的 R/G/B/A 轴标",
      tokens: [
        "--axis-x", "--axis-x-bg", "--axis-y", "--axis-y-bg",
        "--axis-z", "--axis-z-bg", "--axis-w", "--axis-w-bg",
      ],
    },
    {
      title: "领域与资产类型色（Domain / Asset Kind — 15 项 + 动画轨道软底）",
      desc: "仅用于徽标、图标着色、节点头色条与数据流；青绿限定动画域",
      tokens: [
        "--kind-scene", "--kind-mesh", "--kind-material", "--kind-texture", "--kind-ibl",
        "--kind-anim", "--kind-anim-soft", "--kind-anim-graph", "--kind-anim-graph-soft",
        "--kind-shader", "--kind-ui", "--kind-behavior", "--kind-font",
        "--kind-light", "--kind-camera", "--kind-level", "--kind-cell",
      ],
    },
  ];

  const SHADOW_TOKENS = ["--shadow-sm", "--shadow-hud", "--shadow-pop", "--shadow-modal"];
  const MOTION_TOKENS = ["--dur-fast", "--dur-base", "--ease-out"];
  const FOCUS_TOKENS = ["--focus-ring", "--focus-ring-danger"];
  const FONT_TOKENS = ["--font-ui", "--font-mono"];
  const TEXT_TOKENS = [
    ["--text-lg",  "弹窗与启动页标题 · FalxEngine 0.2"],
    ["--text-md",  "区块小标题与 Hero 名称 · Hero_Vanguard"],
    ["--text-sm",  "基准正文与标准控件文案 · 延迟渲染管线"],
    ["--text-xs",  "高密度标签、表格与等宽读数 · 16.64 ms (60 FPS)"],
    ["--text-2xs", "角标、Kbd 与微元数据 · Ctrl+Shift+P · BC7_SRGB"],
  ];
  const SPACE_TOKENS = ["--space-0", "--space-1", "--space-2", "--space-3", "--space-4", "--space-5", "--space-6", "--space-7"];
  const HEIGHT_TOKENS = ["--h-compact", "--h-control", "--h-bar", "--h-header", "--h-footer", "--rail-w", "--header-h", "--footer-h"];
  const RADIUS_TOKENS = ["--radius-xs", "--radius-sm", "--radius-md", "--radius-lg", "--radius-pill"];
  const Z_TOKENS = ["--z-base", "--z-viewport-hud", "--z-splitter", "--z-sticky", "--z-header", "--z-immersive", "--z-popover", "--z-modal", "--z-tooltip", "--z-toast"];

  function collectAllRootTokens() {
    const found = [];
    const seen = new Set();
    try {
      Array.prototype.forEach.call(document.styleSheets, function (sheet) {
        let rules;
        try { rules = sheet.cssRules; } catch (_e) { return; }
        Array.prototype.forEach.call(rules || [], function (rule) {
          if (rule.selectorText === ":root" && rule.style) {
            for (let i = 0; i < rule.style.length; i++) {
              const prop = rule.style[i];
              if (prop.indexOf("--") === 0 && !seen.has(prop)) {
                seen.add(prop);
                found.push(prop);
              }
            }
          }
        });
      });
    } catch (_e) {}
    return found;
  }

  function renderTokens(root) {
    const cs = getComputedStyle(document.documentElement);
    const val = function (name) { return (cs.getPropertyValue(name) || "").trim() || "(unset)"; };

    const explicitSet = new Set();
    COLOR_GROUPS.forEach(function (g) { g.tokens.forEach(function (t) { explicitSet.add(t); }); });
    SHADOW_TOKENS.concat(MOTION_TOKENS, FOCUS_TOKENS, FONT_TOKENS, SPACE_TOKENS, HEIGHT_TOKENS, RADIUS_TOKENS, Z_TOKENS).forEach(function (t) { explicitSet.add(t); });
    TEXT_TOKENS.forEach(function (r) { explicitSet.add(r[0]); });

    const allRoot = collectAllRootTokens();
    const extraTokens = allRoot.filter(function (t) { return !explicitSet.has(t); });
    const renderedTotal = explicitSet.size + extraTokens.length;
    const rootTotal = allRoot.length || renderedTotal;

    root.innerHTML =
      '<div class="gallery-page">' +
        '<div class="gallery-hero">' +
          '<div>' +
            '<h1>活体 Design Tokens 词典（实时读取 <code>:root</code>）</h1>' +
            '<p>所有色值、字号、间距、控件高度、阴影、动效与 Z-Index 均由 JavaScript 实时调用 <code>getComputedStyle(document.documentElement)</code> 渲染。点击任意 Token 卡片复制变量名；产品端 <code>engine/editor/ui/src/styles/tokens.css</code> 须与本页 100% 镜像对齐。</p>' +
          "</div>" +
          '<span class="fx-pill ok"><span class="fx-pill-dot"></span>覆盖率 100% · ' + renderedTotal + " / " + rootTotal + " Tokens</span>" +
        "</div>" +

        COLOR_GROUPS.map(function (g) {
          return '<section class="gallery-section">' +
            '<div class="gallery-section-head"><h2>' + g.title + '</h2><span class="gallery-section-desc">' + g.desc + "</span></div>" +
            '<div class="token-swatch-grid">' +
              g.tokens.map(function (t) {
                const v = val(t);
                return '<div class="token-swatch-card" data-copy-token="' + t + '">' +
                  '<div class="token-chip-box" style="background:var(' + t + ');"></div>' +
                  '<div class="token-meta"><span class="token-name">' + t + '</span><span class="token-val">' + NS.escHtml(v) + "</span></div>" +
                "</div>";
              }).join("") +
            "</div>" +
          "</section>";
        }).join("") +

        /* Typography & Spacing/Heights */
        '<div class="gallery-grid-2">' +
          '<section class="gallery-section">' +
            '<div class="gallery-section-head"><h2>字体栈与 5 档排版阶梯</h2><span class="gallery-section-desc">--font-ui / --font-mono · --text-2xs ~ --text-lg</span></div>' +
            '<div style="display:flex;flex-direction:column;gap:6px;margin-bottom:4px;">' +
              FONT_TOKENS.map(function (ft) {
                return '<div class="token-swatch-card" data-copy-token="' + ft + '" style="padding:6px 10px;">' +
                  '<div class="token-meta"><span class="token-name">' + ft + '</span><span class="token-val" style="font-family:var(' + ft + ');">' + NS.escHtml(val(ft)) + "</span></div>" +
                "</div>";
              }).join("") +
            "</div>" +
            '<div style="display:flex;flex-direction:column;gap:8px;">' +
              TEXT_TOKENS.map(function (r) {
                return '<div data-copy-token="' + r[0] + '" style="cursor:pointer;display:flex;align-items:baseline;justify-content:space-between;gap:12px;padding:4px 0;border-bottom:1px solid var(--border-subtle);">' +
                  '<span style="font-size:var(' + r[0] + ');color:var(--text-primary);">' + r[1] + "</span>" +
                  '<code class="mono-num" style="font-size:10px;color:var(--accent-text);">' + r[0] + " (" + val(r[0]) + ")</code>" +
                "</div>";
              }).join("") +
            "</div>" +
          "</section>" +

          '<section class="gallery-section">' +
            '<div class="gallery-section-head"><h2>4px 间距栅格 & 控件 / 壳体尺寸阶梯</h2><span class="gallery-section-desc">含 --space-0、--rail-w 与迁移别名 --header-h / --footer-h</span></div>' +
            '<div style="display:flex;flex-direction:column;gap:6px;">' +
              SPACE_TOKENS.map(function (s) {
                const v = val(s);
                return '<div data-copy-token="' + s + '" style="cursor:pointer;display:flex;align-items:center;gap:10px;"><code style="width:86px;font-size:11px;color:var(--text-secondary);">' + s + '</code><div style="height:10px;width:' + (v === "0px" ? "2px;opacity:0.35" : v) + ';background:var(--accent);border-radius:2px;"></div><span class="mono-num" style="font-size:10px;color:var(--text-muted);">' + v + "</span></div>";
              }).join("") +
            "</div>" +
            '<div style="display:flex;gap:8px;flex-wrap:wrap;margin-top:6px;">' +
              HEIGHT_TOKENS.map(function (h) {
                return '<div data-copy-token="' + h + '" style="cursor:pointer;display:flex;align-items:center;padding:0 8px;height:var(' + h + ');background:var(--surface-2);border:1px solid var(--accent-border);border-radius:var(--radius-sm);font-family:var(--font-mono);font-size:10px;">' + h + " · " + val(h) + "</div>";
              }).join("") +
            "</div>" +
          "</section>" +
        "</div>" +

        /* Shadows, Motion & Focus Rings */
        '<div class="gallery-grid-2">' +
          '<section class="gallery-section">' +
            '<div class="gallery-section-head"><h2>4 档阴影与焦点环（Shadows & Focus Rings）</h2><span class="gallery-section-desc">--shadow-* · --focus-ring / --focus-ring-danger</span></div>' +
            '<div class="token-swatch-grid">' +
              SHADOW_TOKENS.map(function (sh) {
                return '<div class="token-swatch-card" data-copy-token="' + sh + '" style="box-shadow:var(' + sh + ');">' +
                  '<div class="token-meta"><span class="token-name">' + sh + '</span><span class="token-val">' + NS.escHtml(val(sh)) + "</span></div>" +
                "</div>";
              }).join("") +
            "</div>" +
            '<div style="display:flex;gap:10px;flex-wrap:wrap;align-items:center;">' +
              FOCUS_TOKENS.map(function (fr) {
                return '<button type="button" class="btn' + (fr.indexOf("danger") >= 0 ? " danger is-focus" : " is-focus") + '" data-copy-token="' + fr + '">' + fr + " (" + NS.escHtml(val(fr)) + ")</button>";
              }).join("") +
            "</div>" +
          "</section>" +

          '<section class="gallery-section">' +
            '<div class="gallery-section-head"><h2>动效曲线、10 档 Z-Index 与圆角阶梯</h2><span class="gallery-section-desc">禁止随意写 z-index: 9999</span></div>' +
            '<div style="display:flex;gap:8px;flex-wrap:wrap;">' +
              MOTION_TOKENS.map(function (m) {
                return '<span class="fx-badge info" style="cursor:pointer;" data-copy-token="' + m + '">' + m + ": " + NS.escHtml(val(m)) + "</span>";
              }).join("") +
            "</div>" +
            '<div style="display:flex;gap:6px;flex-wrap:wrap;align-items:center;">' +
              Z_TOKENS.map(function (z) {
                return '<span class="fx-badge accent" style="cursor:pointer;" data-copy-token="' + z + '">' + z + ": " + val(z) + "</span>";
              }).join("") +
            "</div>" +
            '<div style="display:flex;gap:8px;flex-wrap:wrap;align-items:center;">' +
              RADIUS_TOKENS.map(function (r) {
                return '<div data-copy-token="' + r + '" style="cursor:pointer;padding:5px 10px;background:var(--surface-2);border:1px solid var(--border-strong);border-radius:var(' + r + ');font-family:var(--font-mono);font-size:10px;">' + r + " (" + val(r) + ")</div>";
              }).join("") +
            "</div>" +
          "</section>" +
        "</div>" +

        (extraTokens.length
          ? '<section class="gallery-section"><div class="gallery-section-head"><h2>自动检出的扩展 :root 变量</h2></div><div class="token-swatch-grid">' +
              extraTokens.map(function (t) {
                return '<div class="token-swatch-card" data-copy-token="' + t + '"><div class="token-meta"><span class="token-name">' + t + '</span><span class="token-val">' + NS.escHtml(val(t)) + "</span></div></div>";
              }).join("") +
            "</div></section>"
          : "") +
      "</div>";

    root.querySelectorAll("[data-copy-token]").forEach(function (card) {
      card.addEventListener("click", function () {
        const expr = "var(" + card.dataset.copyToken + ")";
        if (navigator.clipboard && navigator.clipboard.writeText) {
          navigator.clipboard.writeText(expr).catch(function () {});
        }
        NS.notify("Token 变量：" + expr + " = " + val(card.dataset.copyToken), "info");
      });
    });
  }

  NS.renderTokens = renderTokens;
})(window);
