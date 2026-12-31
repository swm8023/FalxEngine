/* ==========================================================================
   View 2: 18 Universal Components Gallery & 6-State Matrix v1.0
   Covers all 18 audited components + interactive searchable SVG Icon Registry
   ========================================================================== */
(function (global) {
  "use strict";
  const NS = (global.FalxMockup = global.FalxMockup || {});

  function renderComponents(root) {
    root.innerHTML =
      '<div class="gallery-page">' +
        '<div class="gallery-hero">' +
          '<div>' +
            '<h1>通用组件库与 6 态规范矩阵（18 类全覆盖）</h1>' +
            '<p>对齐岗位 B 全量审计基线与《UI 制作规范 v1.0》：统一 22 / 24 / 30px 高度阶梯、单一主强调蓝 <code>--accent</code> 与完整 6 态（Default / Hover / Active / Focus-Visible / Disabled / ReadOnly）。</p>' +
          "</div>" +
          '<div style="display:flex;gap:6px;flex-wrap:wrap;">' +
            '<button type="button" class="btn primary" id="cmp-demo-toast-ok">' + NS.icon("check", "sm") + "触发成功 Toast</button>" +
            '<button type="button" class="btn danger" id="cmp-demo-toast-err">' + NS.icon("warning", "sm") + "触发报错 Toast</button>" +
            '<button type="button" class="btn" id="cmp-demo-ctx">' + NS.icon("more", "sm") + "打开暗色菜单</button>" +
          "</div>" +
        "</div>" +

        /* 1. Button 6-State Matrix */
        '<section class="gallery-section">' +
          '<div class="gallery-section-head"><h2><span class="fx-badge accent">01</span> Button 按钮（4 变体 × 2 尺寸 × 6 态）</h2><span class="gallery-section-desc">标准 24px / 紧凑 22px · 禁止局部私造 .xxx-btn</span></div>' +
          '<div class="fx-table-wrap"><table class="state-matrix-table"><thead><tr><th>变体</th><th>Default</th><th>Hover</th><th>Active</th><th>Focus-Visible</th><th>Disabled</th><th>Read-Only</th></tr></thead><tbody>' +
            [
              ["Default (.btn)", ""],
              ["Primary (.btn.primary)", "primary"],
              ["Ghost (.btn.ghost)", "ghost"],
              ["Danger (.btn.danger)", "danger"],
              ["Compact 22px (.btn.sm)", "sm"],
            ].map(function (v) {
              return "<tr><td><strong>" + v[0] + "</strong></td>" +
                '<td><button type="button" class="btn ' + v[1] + '">' + NS.icon("save", "sm") + "保存</button></td>" +
                '<td><button type="button" class="btn ' + v[1] + ' is-hover">' + NS.icon("save", "sm") + "保存</button></td>" +
                '<td><button type="button" class="btn ' + v[1] + ' is-active">' + NS.icon("save", "sm") + "保存</button></td>" +
                '<td><button type="button" class="btn ' + v[1] + ' is-focus">' + NS.icon("save", "sm") + "保存</button></td>" +
                '<td><button type="button" class="btn ' + v[1] + '" disabled>' + NS.icon("save", "sm") + "保存</button></td>" +
                '<td><button type="button" class="btn ' + v[1] + ' is-readonly">' + NS.icon("lock", "sm") + "只读</button></td>" +
              "</tr>";
            }).join("") +
          "</tbody></table></div>" +
        "</section>" +

        /* 2-5. Inputs, DragNumber, Slider, Toggle/Checkbox */
        '<div class="gallery-grid-2">' +
          '<section class="gallery-section">' +
            '<div class="gallery-section-head"><h2><span class="fx-badge accent">02</span> Text / Search / Multiline Input</h2><span class="gallery-section-desc">含校验报错与 6 态</span></div>' +
            '<div style="display:grid;gap:8px;">' +
              '<div class="prop-row"><span class="prop-label-text">默认 / 悬停</span><div style="display:grid;grid-template-columns:1fr 1fr;gap:6px;"><input class="fx-input" value="Hero_Vanguard"><input class="fx-input is-hover" value="悬停描边态"></div></div>' +
              '<div class="prop-row"><span class="prop-label-text">聚焦 / 校验失败</span><div style="display:grid;grid-template-columns:1fr 1fr;gap:6px;"><input class="fx-input is-focus" value="聚焦焦点环"><input class="fx-input is-invalid" value="assets/bad*path.mat"></div></div>' +
              '<div class="prop-row"><span class="prop-label-text">禁用 / 只读</span><div style="display:grid;grid-template-columns:1fr 1fr;gap:6px;"><input class="fx-input" value="禁用字段" disabled><input class="fx-input" value="只读可复制 UID" readonly></div></div>' +
              '<div class="prop-row"><span class="prop-label-text">搜索框</span><div class="search-wrap">' + NS.icon("search", "sm") + '<input type="search" value="Roughness" placeholder="搜索…"><button type="button" class="search-clear-btn" aria-label="清除">' + NS.icon("close", "sm") + "</button></div></div>" +
              '<div class="prop-row"><span class="prop-label-text">多行文本</span><textarea class="fx-textarea">支持自动换行与多行编辑，user-select: text 可正常选中复制。</textarea></div>' +
            "</div>" +
          "</section>" +

          '<section class="gallery-section">' +
            '<div class="gallery-section-head"><h2><span class="fx-badge accent">03 · 04 · 05</span> DragNumber / Slider / Toggle & Checkbox</h2><span class="gallery-section-desc">可真实拖拽调值</span></div>' +
            '<div style="display:grid;gap:8px;">' +
              '<div class="prop-row"><span class="prop-label-text">DragNumber</span><div class="drag-num" data-step="0.1"><span class="drag-num-handle">↔</span><input type="number" value="12.50"><span class="drag-num-unit">m</span></div></div>' +
              '<div class="prop-row"><span class="prop-label-text">Int Stepper</span><div class="drag-num" data-int="true" data-step="1" data-min="0" data-max="128"><span class="drag-num-handle">#</span><input type="number" value="16"><div class="drag-num-steppers"><button type="button" class="drag-num-step-btn" data-dir="down">' + NS.icon("minus", "sm") + '</button><button type="button" class="drag-num-step-btn" data-dir="up">' + NS.icon("plus", "sm") + "</button></div></div></div>" +
              '<div class="prop-row"><span class="prop-label-text">Filled Slider</span><div class="prop-slider" data-min="0" data-max="100"><div class="prop-slider-track-wrap"><div class="prop-slider-fill" style="width:68%;"></div><div class="prop-slider-overlay"><span>0</span><span>100%</span></div></div><div class="drag-num"><input type="number" value="68.00"></div></div></div>' +
              '<div class="prop-row"><span class="prop-label-text">ToggleSwitch</span><div style="display:flex;gap:14px;flex-wrap:wrap;"><label class="prop-toggle"><input type="checkbox" checked><span>开启 (28×16)</span></label><label class="prop-toggle"><input type="checkbox"><span>关闭</span></label><label class="prop-toggle"><input type="checkbox" checked disabled><span>禁用</span></label></div></div>' +
              '<div class="prop-row"><span class="prop-label-text">Checkbox</span><div style="display:flex;gap:14px;flex-wrap:wrap;"><label class="fx-checkbox"><input type="checkbox" checked><span>已勾选</span></label><label class="fx-checkbox"><input type="checkbox"><span>未勾选</span></label><label class="fx-checkbox"><input type="checkbox" disabled><span>禁用</span></label></div></div>' +
            "</div>" +
          "</section>" +
        "</div>" +

        /* 6-9. Custom Select, Tabs/Segmented, TreeItem 3-Zone Drop, Collapsible Card */
        '<div class="gallery-grid-2">' +
          '<section class="gallery-section">' +
            '<div class="gallery-section-head"><h2><span class="fx-badge accent">06 · 07</span> Custom Dark Select & 4 类 Tabs</h2><span class="gallery-section-desc">零白底原生 &lt;select&gt;</span></div>' +
            '<div style="display:grid;gap:10px;">' +
              '<div class="prop-row"><span class="prop-label-text">可搜索暗色下拉</span><button type="button" class="prop-select-trigger" id="cmp-select-demo"><span class="prop-select-trigger-label">延迟渲染 (Deferred PBR)</span>' + NS.icon("chevronDown", "sm") + "</button></div>" +
              '<div class="prop-row"><span class="prop-label-text">Segmented</span><div class="prop-segmented"><button type="button" class="prop-seg-btn active">自动</button><button type="button" class="prop-seg-btn">常驻</button><button type="button" class="prop-seg-btn">按需</button></div></div>' +
              '<div class="prop-row"><span class="prop-label-text">Sub-Tabs</span><div class="sub-tabs"><button type="button" class="sub-tab-btn active">Level / Cell</button><button type="button" class="sub-tab-btn">HLOD 分组</button><button type="button" class="sub-tab-btn">包体分析</button></div></div>' +
              '<div class="editor-tabbar" style="border:1px solid var(--border-default);border-radius:var(--radius-sm);"><div class="editor-tabs"><div class="editor-tab active" role="tab">' + NS.icon("map", "sm", "color:var(--kind-scene)") + '<span class="editor-tab-label">主场景</span></div><div class="editor-tab" role="tab">' + NS.icon("circle", "sm", "color:var(--kind-material)") + '<span class="editor-tab-label">armor_brushed.mat</span><button type="button" class="editor-tab-close" aria-label="关闭">' + NS.icon("close", "sm") + "</button></div></div></div>" +
            "</div>" +
          "</section>" +

          '<section class="gallery-section">' +
            '<div class="gallery-section-head"><h2><span class="fx-badge accent">08 · 09 · 10</span> TreeItem 拖拽三区 / Card / Splitter</h2><span class="gallery-section-desc">上 25% 前插 · 中 50% 设子 · 下 25% 后插</span></div>' +
            '<div style="background:var(--surface-0);border:1px solid var(--border-default);border-radius:var(--radius-sm);padding:6px;display:flex;flex-direction:column;gap:2px;">' +
              '<div class="tree-row drop-before" style="padding-left:6px;"><span class="tree-caret">' + NS.icon("chevronDown", "sm") + "</span>" + NS.icon("cube", "sm", "color:var(--kind-mesh)") + '<span class="tree-name">drop-before · 行首前插蓝色指示线</span><span class="tree-tag">上 25%</span></div>' +
              '<div class="tree-row drop-inside" style="padding-left:20px;"><span class="tree-caret leaf">' + NS.icon("chevronDown", "sm") + "</span>" + NS.icon("box", "sm", "color:var(--kind-cell)") + '<span class="tree-name">drop-inside · 设为子节点蓝框高亮</span><span class="tree-tag">中 50%</span></div>' +
              '<div class="tree-row drop-after" style="padding-left:20px;"><span class="tree-caret leaf">' + NS.icon("chevronDown", "sm") + "</span>" + NS.icon("light", "sm", "color:var(--kind-light)") + '<span class="tree-name">drop-after · 行尾后插蓝色指示线</span><span class="tree-tag">下 25%</span></div>' +
            "</div>" +
            '<div style="display:flex;flex-direction:column;gap:8px;">' +
              '<div class="comp-card"><div class="comp-card-head" data-toggle-card><span class="comp-card-caret">' + NS.icon("chevronDown", "sm") + '</span><span class="comp-card-icon">' + NS.icon("sparkles", "sm", "color:var(--kind-shader)") + '</span><span class="comp-card-title">09 · 可折叠卡片 (ComponentCard)</span><span class="comp-card-spacer"></span><span class="fx-badge">点击折叠</span></div><div class="comp-card-body" style="font-size:11px;color:var(--text-secondary);">统一取代旧版 .prop-card 与 .mesh-block，头部 28px，内部 8px 留白。</div></div>' +
              '<div style="display:flex;align-items:stretch;height:44px;background:var(--surface-0);border:1px solid var(--border-default);border-radius:var(--radius-sm);overflow:hidden;">' +
                '<div style="flex:1;display:grid;place-items:center;font-size:11px;color:var(--text-secondary);">10 · Splitter 左槽</div>' +
                '<div class="splitter vertical" data-tip="4px 视觉 + 8px 扩展热区 · 双击重置"></div>' +
                '<div style="flex:1;display:flex;flex-direction:column;">' +
                  '<div style="flex:1;display:grid;place-items:center;font-size:10px;color:var(--text-muted);">右上</div>' +
                  '<div class="splitter horizontal" data-tip="水平分割条 · 悬停高亮 --accent"></div>' +
                  '<div style="flex:1;display:grid;place-items:center;font-size:10px;color:var(--text-muted);">右下</div>' +
                "</div>" +
              "</div>" +
            "</div>" +
          "</section>" +
        "</div>" +

        /* 11-17. DataTable, Badges/Pills/Chips, Tooltips, Banners, Empty/Loading/Error, Modal */
        '<div class="gallery-grid-2">' +
          '<section class="gallery-section">' +
            '<div class="gallery-section-head"><h2><span class="fx-badge accent">11 · 12 · 13 · 14</span> DataTable / Badge / Pill / Chip / Tooltip</h2><span class="gallery-section-desc">悬停演示防裁剪 Tooltip</span></div>' +
            '<div style="display:flex;gap:6px;flex-wrap:wrap;align-items:center;">' +
              '<span class="fx-badge">Default</span><span class="fx-badge accent">Accent</span><span class="fx-badge ok">OK</span><span class="fx-badge warn">Warn</span><span class="fx-badge danger">Error</span><span class="fx-badge info">Info</span>' +
              '<span class="fx-pill ok"><span class="fx-pill-dot"></span>运行中</span><span class="fx-pill warn"><span class="fx-pill-dot"></span>未保存</span><span class="chip active">网格 <span class="chip-count">12</span></span><span class="chip">光源 <span class="chip-count">4</span></span>' +
            "</div>" +
            '<div style="display:flex;gap:8px;flex-wrap:wrap;">' +
              '<button type="button" class="btn" data-tip="视口防裁剪 Compact Tooltip" data-kbd="Ctrl+Shift+P">悬停查看 Compact Tooltip</button>' +
              '<button type="button" class="btn" data-rich-title="粗糙度 (Roughness)" data-rich-key="roughness: f32" data-rich-desc="控制微表面法线分布的离散程度，0.0 为镜面高光，1.0 为完全漫反射。" data-rich-meta="范围 0.0 ~ 1.0 · Shift 精细 · Esc 回滚">悬停查看 Rich Tooltip</button>' +
            "</div>" +
            '<div class="fx-table-wrap" style="max-height:130px;border:1px solid var(--border-subtle);border-radius:var(--radius-sm);"><table class="fx-table"><thead><tr><th>资源名</th><th>格式</th><th class="num">尺寸</th><th class="num">显存</th></tr></thead><tbody><tr><td>armor_albedo.png</td><td><span class="fx-badge ok">BC7 sRGB</span></td><td class="num">2048²</td><td class="num">1.40 MiB</td></tr><tr class="selected"><td>armor_normal.png</td><td><span class="fx-badge info">BC5 Lin</span></td><td class="num">2048²</td><td class="num">1.33 MiB</td></tr></tbody></table></div>' +
          "</section>" +

          '<section class="gallery-section">' +
            '<div class="gallery-section-head"><h2><span class="fx-badge accent">15 · 16 · 17</span> Banner / Empty / Loading / Error / Modal</h2><span class="gallery-section-desc">零原生 alert/confirm/prompt</span></div>' +
            '<div style="display:grid;gap:6px;">' +
              '<div class="fx-banner info">' + NS.icon("info", "sm") + '<span class="fx-banner-body">异步流送进行中，首帧已可交互。</span></div>' +
              '<div class="fx-banner warn">' + NS.icon("warning", "sm") + '<span class="fx-banner-body">贴图色彩空间与材质槽声明不一致 (sRGB vs Linear)。</span><button type="button" class="btn sm">一键修复</button></div>' +
              '<div class="fx-banner error">' + NS.icon("warning", "sm") + '<span class="fx-banner-body">Shader 编译失败：wet_surface.wesl:42</span><button type="button" class="btn danger sm">重试</button></div>' +
            "</div>" +
            '<div class="gallery-trio-fixed">' +
              '<div class="empty-state" style="padding:12px;background:var(--surface-0);border-radius:var(--radius-sm);border:1px solid var(--border-subtle);">' + NS.icon("folder", "lg") + "<strong>空态 Empty</strong><span>暂无内容</span></div>" +
              '<div class="loading-state" style="padding:12px;background:var(--surface-0);border-radius:var(--radius-sm);border:1px solid var(--border-subtle);"><div class="fx-spinner"></div><strong>加载中</strong><span>同步资源…</span></div>' +
              '<div class="error-state" style="padding:12px;background:var(--surface-0);border-radius:var(--radius-sm);border:1px solid var(--border-subtle);">' + NS.icon("warning", "lg") + '<strong>连接失败</strong><button type="button" class="btn sm">重试</button></div>' +
            "</div>" +
            '<div style="display:flex;gap:6px;flex-wrap:wrap;">' +
              '<button type="button" class="btn" id="cmp-open-confirm">演示 Confirm 弹窗</button>' +
              '<button type="button" class="btn" id="cmp-open-prompt">演示 Prompt 弹窗</button>' +
              '<button type="button" class="btn primary" id="cmp-open-settings">演示项目设置弹窗</button>' +
            "</div>" +
          "</section>" +
        "</div>" +

        /* 18. Unified Searchable SVG Icon Registry */
        '<section class="gallery-section">' +
          '<div class="gallery-section-head">' +
            '<h2><span class="fx-badge accent">18</span> 全量统一线性 SVG 图标字典（<span id="cmp-icon-count"></span> 枚）</h2>' +
            '<div class="search-wrap" style="width:260px;flex:none;">' + NS.icon("search", "sm") + '<input id="cmp-icon-search" type="search" placeholder="搜索图标 (box / map / pin)…"></div>' +
          "</div>" +
          '<div class="icon-grid" id="cmp-icon-grid"></div>' +
        "</section>" +
      "</div>";

    // Bind interactive demos
    root.querySelector("#cmp-demo-toast-ok").addEventListener("click", function () { NS.notify("已保存材质参数并热更新至 3D 视口", "ok"); });
    root.querySelector("#cmp-demo-toast-err").addEventListener("click", function () { NS.notify("导出失败：未找到 Android NDK 路径", "error", { label: "查看日志", onClick: function () { NS.setState({ view: "workbench" }); } }); });
    root.querySelector("#cmp-demo-ctx").addEventListener("click", function (e) {
      NS.openMenu(e.currentTarget, [
        { section: "通用暗色浮层菜单" },
        { label: "新建子节点", icon: "plus", shortcut: "Ctrl+N", onClick: function () { NS.notify("已新建节点", "ok"); } },
        { label: "重命名", icon: "code", shortcut: "F2", onClick: function () { if (NS.openRenameAssetModal) NS.openRenameAssetModal("assets/models/hero.glb"); } },
        { divider: true },
        { label: "删除选中", icon: "trash", shortcut: "Del", danger: true, onClick: function () { if (NS.openDeleteEntityModal) NS.openDeleteEntityModal("Hero_Vanguard"); } },
      ]);
    });
    const selDemo = root.querySelector("#cmp-select-demo");
    selDemo.addEventListener("click", function () {
      NS.openSelectPopover(selDemo, [
        { value: "deferred", label: "延迟渲染 (Deferred PBR)", icon: "layers" },
        { value: "tiled", label: "分块前向 (Tiled Forward)", icon: "grid" },
        { value: "forward", label: "经典前向 (Forward PBR)", icon: "cube" },
      ], "deferred", function (_v, o) { selDemo.querySelector(".prop-select-trigger-label").textContent = o.label; }, true);
    });
    root.querySelector("#cmp-open-confirm").addEventListener("click", function () { if (NS.openDeleteEntityModal) NS.openDeleteEntityModal("Hero_Vanguard"); });
    root.querySelector("#cmp-open-prompt").addEventListener("click", function () { if (NS.openRenameAssetModal) NS.openRenameAssetModal("assets/materials/armor_brushed.material.toml"); });
    root.querySelector("#cmp-open-settings").addEventListener("click", function () { if (NS.openProjectSettingsModal) NS.openProjectSettingsModal(); });
    root.querySelectorAll("[data-toggle-card]").forEach(function (h) {
      h.addEventListener("click", function () { h.closest(".comp-card").classList.toggle("collapsed"); });
    });

    // Icon Grid with Search & Copy
    const names = Object.keys(NS.ICONS);
    const grid = root.querySelector("#cmp-icon-grid");
    const countEl = root.querySelector("#cmp-icon-count");
    function drawIcons(term) {
      const q = (term || "").trim().toLowerCase();
      const filtered = names.filter(function (n) { return !q || n.toLowerCase().indexOf(q) >= 0; });
      countEl.textContent = filtered.length + "/" + names.length;
      grid.innerHTML = filtered.map(function (n) {
        return '<button type="button" class="icon-tile" data-copy-icon="' + n + '">' + NS.icon(n, "lg") + "<code>" + n + "</code></button>";
      }).join("");
      grid.querySelectorAll("[data-copy-icon]").forEach(function (b) {
        b.addEventListener("click", function () { NS.notify('图标键名：Icon name="' + b.dataset.copyIcon + '"', "info"); });
      });
    }
    drawIcons("");
    root.querySelector("#cmp-icon-search").addEventListener("input", function (e) { drawIcons(e.target.value); });
  }

  NS.renderComponents = renderComponents;
})(window);
