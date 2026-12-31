/* ==========================================================================
   View 5: Unified Dark Modals, Project Settings, Command Palette,
   Unified Windows Native Launcher (start.html) & Edge States Board v1.0
   ========================================================================== */
(function (global) {
  "use strict";
  const NS = (global.FalxMockup = global.FalxMockup || {});

  /* --- Reusable Product Dark Modals (Zero window.confirm / window.prompt) --- */
  function openDeleteEntityModal(name) {
    NS.openModal({
      title: "确认删除并检查引用",
      icon: "warning",
      footerHint: "Esc 取消 · 删除后可通过 Ctrl+Z 撤销",
      body:
        '<div class="fx-banner warn">' + NS.icon("warning", "sm") + '<span class="fx-banner-body">目标对象 <strong>' + NS.escHtml(name) + "</strong> 被以下 3 处场景/行为脚本引用，删除将置空对应引用槽：</span></div>" +
        '<ul class="modal-ref-list">' +
          "<li>Entity #11 (PlayerController) · behavior.target_entity</li>" +
          "<li>Entity #2 (MainCamera) · look_at_anchor</li>" +
          "<li>assets/scenes/after_the_rain.scene.toml · Cell 1</li>" +
        "</ul>",
      actions: [
        { label: "取消", variant: "ghost", isCancel: true },
        { label: "强制删除", variant: "danger", onClick: function () { NS.notify("已删除 " + name + "（可通过 Ctrl+Z 撤销）", "warn"); } },
      ],
    });
  }

  function openRenameAssetModal(currentPath) {
    const normalized = String(currentPath || "").replace(/^\/+/, "");
    const wrap = document.createElement("div");
    wrap.style.cssText = "display:flex;flex-direction:column;gap:10px;";
    wrap.innerHTML =
      '<label class="modal-field"><span class="modal-field-label">工程相对路径（移动/重命名保持 AssetUid 不断链）</span>' +
        '<input class="fx-input mono-num" id="modal-rename-inp" value="' + NS.escHtml(normalized) + '">' +
        '<div class="fx-field-error" id="modal-rename-err" hidden></div>' +
      "</label>" +
      '<div class="fx-banner info">' + NS.icon("info", "sm") + '<span class="fx-banner-body">所有场景与材质均通过 128-bit AssetUid 引用，重命名零断链。</span></div>';
    const inp = wrap.querySelector("#modal-rename-inp");
    const errEl = wrap.querySelector("#modal-rename-err");
    function validate() {
      const v = inp.value.trim();
      if (!v || !/^assets\/[A-Za-z0-9_./-]+$/.test(v) || v.indexOf("..") >= 0) {
        inp.classList.add("is-invalid");
        errEl.hidden = false;
        errEl.textContent = "路径必须以 assets/ 开头且仅包含字母、数字、点、下划线、连字符与斜杠。";
        return false;
      }
      inp.classList.remove("is-invalid");
      errEl.hidden = true;
      return true;
    }
    inp.addEventListener("input", validate);
    NS.openModal({
      title: "移动 / 重命名资产",
      icon: "code",
      footerHint: "实时路径校验 · 取代原生 window.prompt",
      body: wrap,
      actions: [
        { label: "取消", variant: "ghost", isCancel: true },
        {
          label: "确认应用",
          variant: "primary",
          onClick: function () {
            if (!validate()) return false;
            NS.notify("资产已移动至 " + inp.value.trim() + "（UID 保持不变）", "ok");
          },
        },
      ],
    });
  }

  function openExportModal() {
    let platform = "web", cloud = true, prof = true;
    const container = document.createElement("div");
    function draw() {
      container.innerHTML =
        '<div style="display:flex;flex-direction:column;gap:12px;">' +
          '<div class="prop-row"><span class="prop-label-text">目标平台</span><div class="prop-segmented">' +
            [["web", "Web"], ["dx12", "DX12"], ["vulkan", "Vulkan"], ["android", "Android"]].map(function (p) {
              return '<button type="button" class="prop-seg-btn' + (platform === p[0] ? " active" : "") + '" data-ep="' + p[0] + '">' + p[1] + "</button>";
            }).join("") +
          "</div></div>" +
          '<div class="prop-row"><span class="prop-label-text">资源分发方式</span><div class="prop-segmented">' +
            '<button type="button" class="prop-seg-btn' + (!cloud ? " active" : "") + '" data-ec="0">完整包 (fpak)</button>' +
            '<button type="button" class="prop-seg-btn' + (cloud ? " active" : "") + '" data-ec="1">云包 (按需缓存)</button>' +
          "</div></div>" +
          (cloud
            ? '<div class="struct-subbox"><label class="modal-field"><span class="modal-field-label">内网资源服务器地址</span><input class="fx-input mono-num" value="http://192.168.1.100:8810"></label><div class="fx-banner info">' + NS.icon("info", "sm") + '<span class="fx-banner-body">构建产物落盘 .falx/deploy，启动时自动核对签名清单。</span></div></div>'
            : "") +
          '<div class="struct-subbox">' +
            '<div style="display:flex;align-items:center;justify-content:space-between;"><span style="font-weight:500;">启用远程 Profiler 采集</span><label class="prop-toggle"><input type="checkbox" id="exp-prof-chk" ' + (prof ? "checked" : "") + "></label></div>" +
            (prof
              ? '<div class="prop-row"><span class="prop-label-text">控制端口</span><div class="drag-num" data-int="true" data-min="1024" data-max="65535"><span class="drag-num-handle">#</span><input type="number" value="9100"></div></div>' +
                '<div class="fx-banner warn">' + NS.icon("warning", "sm") + '<span class="fx-banner-body">局域网明文监听无需密钥，仅限内网性能调试，切勿公开发布。</span></div>'
              : '<div style="font-size:11px;color:var(--text-muted);">编译期彻底剔除 Profiler 采集代码，零运行时开销。</div>') +
          "</div>" +
        "</div>";
      container.querySelectorAll("[data-ep]").forEach(function (b) { b.addEventListener("click", function () { platform = b.dataset.ep; draw(); }); });
      container.querySelectorAll("[data-ec]").forEach(function (b) { b.addEventListener("click", function () { cloud = b.dataset.ec === "1"; draw(); }); });
      container.querySelector("#exp-prof-chk").addEventListener("change", function (e) { prof = e.target.checked; draw(); });
    }
    draw();
    NS.openModal({
      id: "export-config-dialog",
      title: "目标平台导出与云包配置",
      icon: "download",
      footerHint: "id=#export-config-dialog · E2E 契约保留",
      body: container,
      actions: [
        { label: "取消", variant: "ghost", isCancel: true },
        { label: "开始构建导出", variant: "primary", onClick: function () { NS.notify("已触发 " + platform.toUpperCase() + (cloud ? " 云包" : " 完整包") + " 导出任务", "ok"); } },
      ],
    });
  }

  function openProjectSettingsModal() {
    let tab = "render";
    const container = document.createElement("div");
    function draw() {
      container.innerHTML =
        '<div style="display:grid;grid-template-columns:156px minmax(0,1fr);gap:14px;min-height:320px;">' +
          '<div style="display:flex;flex-direction:column;gap:3px;border-right:1px solid var(--border-subtle);padding-right:10px;">' +
            [["render", "渲染与后处理", "sparkles"], ["texture", "贴图平台压缩", "image"], ["project", "工程与窗口", "globe"]].map(function (t) {
              return '<button type="button" class="menu-item' + (tab === t[0] ? " is-selected" : "") + '" style="' + (tab === t[0] ? "background:var(--accent-soft);" : "") + '" data-pstab="' + t[0] + '">' + NS.icon(t[2], "sm") + "<span>" + t[1] + "</span></button>";
            }).join("") +
          "</div>" +
          '<div style="display:flex;flex-direction:column;gap:10px;">' +
            (tab === "render"
              ? '<div class="comp-card"><div class="comp-card-head"><span class="comp-card-title">光照管线与后处理（统一 Slider + ColorInput）</span><span class="comp-card-spacer"></span><span class="fx-badge accent">render.toml</span></div><div class="comp-card-body">' +
                  '<div class="prop-row"><span class="prop-label-text">渲染路径</span><div class="prop-segmented"><button type="button" class="prop-seg-btn active">Deferred</button><button type="button" class="prop-seg-btn">Tiled</button><button type="button" class="prop-seg-btn">Forward</button></div></div>' +
                  '<div class="prop-row"><span class="prop-label-text">Bloom 强度</span><div class="prop-slider" data-min="0" data-max="2"><div class="prop-slider-track-wrap"><div class="prop-slider-fill" style="width:28%;"></div><div class="prop-slider-overlay"><span>0.0</span><span>2.0</span></div></div><div class="drag-num"><input type="number" value="0.56"></div></div></div>' +
                  '<div class="prop-row"><span class="prop-label-text">全局调色倾向</span><button type="button" class="color-trigger" id="ps-color-grade"><span class="color-swatch-box"><span class="color-swatch-fill" style="background:#93c5fd;"></span></span><span class="color-swatch-text">#93C5FD · 替代旧 R/G/B 滑条</span><span class="fx-badge info">sRGB</span></button></div>' +
                  '<div class="prop-row"><span class="prop-label-text">TAA 抗锯齿</span><label class="prop-toggle"><input type="checkbox" checked><span>启用时间抗锯齿</span></label></div>' +
                "</div></div>"
              : tab === "texture"
                ? '<div class="comp-card"><div class="comp-card-head"><span class="comp-card-title">分平台默认压缩预设</span><span class="comp-card-spacer"></span><div class="sub-tabs"><button type="button" class="sub-tab-btn active">PC</button><button type="button" class="sub-tab-btn">Web</button><button type="button" class="sub-tab-btn">Android</button></div></div><div class="comp-card-body">' +
                    '<div class="fx-table-wrap"><table class="fx-table"><thead><tr><th>贴图类型</th><th>默认格式</th><th class="num">PSNR 门槛</th></tr></thead><tbody><tr><td>Color (sRGB)</td><td><span class="fx-badge ok">BC7</span></td><td class="num">42 dB</td></tr><tr><td>Normal</td><td><span class="fx-badge info">BC5</span></td><td class="num">44 dB</td></tr><tr><td>Masks / ORM</td><td><span class="fx-badge ok">BC7</span></td><td class="num">40 dB</td></tr><tr><td>UI / Lightmap</td><td><span class="fx-badge">RGBA8</span></td><td class="num">48 dB</td></tr></tbody></table></div>' +
                  "</div></div>"
                : '<div class="comp-card"><div class="comp-card-head"><span class="comp-card-title">工程与窗口配置（project.toml / window.toml）</span></div><div class="comp-card-body">' +
                    '<div class="prop-row"><span class="prop-label-text">窗口标题</span><input class="fx-input" value="After The Rain — FalxEngine"></div>' +
                    '<div class="prop-row"><span class="prop-label-text">垂直同步模式</span><div class="prop-segmented"><button type="button" class="prop-seg-btn active">Fifo</button><button type="button" class="prop-seg-btn">Mailbox</button><button type="button" class="prop-seg-btn">Immediate</button></div></div>' +
                    '<div class="prop-row"><span class="prop-label-text">帧率上限</span><div class="drag-num" data-int="true"><span class="drag-num-handle">#</span><input type="number" value="120"><span class="drag-num-unit">FPS</span></div></div>' +
                  "</div></div>") +
          "</div>" +
        "</div>";
      container.querySelectorAll("[data-pstab]").forEach(function (b) { b.addEventListener("click", function () { tab = b.dataset.pstab; draw(); }); });
      const clr = container.querySelector("#ps-color-grade");
      if (clr) clr.addEventListener("click", function () {
        NS.openColorPicker(clr, { label: "全局调色倾向", value: [0.58, 0.77, 0.99], onChange: function (_r, hex) { clr.querySelector(".color-swatch-fill").style.background = hex; clr.querySelector(".color-swatch-text").textContent = hex; } });
      });
    }
    draw();
    NS.openModal({
      title: "项目设置（整合渲染 / 贴图压缩 / 工程概览）",
      icon: "settings",
      wide: true,
      footerHint: "合并后右侧 Tool Rail 精简至 3 槽",
      body: container,
      actions: [
        { label: "取消", variant: "ghost", isCancel: true },
        { label: "保存项目设置", variant: "primary", onClick: function () { NS.notify("已保存 settings/render.toml 与压缩规则", "ok"); } },
      ],
    });
  }

  function openCommandPalette() {
    const cmds = [
      { label: "保存工程", kbd: "Ctrl+S", icon: "save", act: function () { NS.notify("工程已保存", "ok"); } },
      { label: "进入 / 停止 Play Mode (PIE)", kbd: "F5", icon: "play", act: function () { NS.setState({ runtime: NS.state.runtime === "playing" ? "editing" : "playing" }); } },
      { label: "打开统一项目设置", kbd: "Ctrl+,", icon: "settings", act: openProjectSettingsModal },
      { label: "打开导出与云包配置", kbd: "Ctrl+E", icon: "download", act: openExportModal },
      { label: "切换视口 GBuffer / 材质调试", kbd: "Alt+G", icon: "eye", act: function () { NS.setState({ view: "workbench" }); } },
      { label: "前往全量 Type UI 控件矩阵", kbd: "3", icon: "sliders", act: function () { NS.setState({ view: "type-ui" }); } },
      { label: "前往活体 Design Tokens 词典", kbd: "6", icon: "sparkles", act: function () { NS.setState({ view: "tokens" }); } },
    ];
    const box = document.createElement("div");
    box.style.cssText = "display:flex;flex-direction:column;gap:8px;";
    box.innerHTML = '<div class="search-wrap">' + NS.icon("search", "sm") + '<input type="search" id="cmd-pal-inp" placeholder="输入命令、资产名或实体名…"></div><div class="prop-picker-list" id="cmd-pal-list"></div>';
    const inp = box.querySelector("#cmd-pal-inp");
    const list = box.querySelector("#cmd-pal-list");
    function draw(q) {
      const term = (q || "").trim().toLowerCase();
      list.innerHTML = "";
      cmds.filter(function (c) { return !term || c.label.toLowerCase().indexOf(term) >= 0; }).forEach(function (c) {
        const b = document.createElement("button");
        b.type = "button";
        b.className = "menu-item";
        b.innerHTML = NS.icon(c.icon, "sm") + "<span>" + c.label + '</span><span class="menu-kbd">' + c.kbd + "</span>";
        b.addEventListener("click", function () { NS.closeTopModal(); c.act(); });
        list.appendChild(b);
      });
    }
    draw("");
    inp.addEventListener("input", function () { draw(inp.value); });
    NS.openModal({ title: "全局命令面板 (CommandRegistry)", icon: "command", footerHint: "按 Esc 关闭 · 收口全部快捷键", body: box, actions: [] });
  }

  /* --- Render View 5 Gallery --- */
  function renderOverlays(root) {
    root.innerHTML =
      '<div class="gallery-page">' +
        '<div class="gallery-hero">' +
          '<div>' +
            '<h1>弹窗体系、Windows 原生连接页与全边缘状态展板</h1>' +
            '<p>彻底消灭浏览器原生白底 <code>confirm/prompt</code>，并将 <code>engine/launchers/editor-win/start.html</code> 全面对齐 <code>tokens.css</code>，消除启动进入工作台的视觉断层。</p>' +
          "</div>" +
          '<div style="display:flex;gap:6px;flex-wrap:wrap;">' +
            '<button type="button" class="btn danger" id="ov-open-del">确认删除 (带引用清单)</button>' +
            '<button type="button" class="btn" id="ov-open-ren">重命名 Prompt (含校验)</button>' +
            '<button type="button" class="btn" id="ov-open-exp">导出配置弹窗</button>' +
            '<button type="button" class="btn primary" id="ov-open-ps">统一项目设置弹窗</button>' +
            '<button type="button" class="btn" id="ov-open-cmd">命令面板 (Ctrl+K)</button>' +
          "</div>" +
        "</div>" +

        /* Unified Windows Native Launcher Preview (start.html) */
        '<section class="gallery-section">' +
          '<div class="gallery-section-head"><h2>' + NS.icon("brand", "md", "color:var(--accent)") + 'Windows 原生启动连接页（新版对齐 start.html）</h2><span class="gallery-section-desc">36px 无边框顶栏 + app-region: drag + 统一炭灰表面与 --accent 按钮</span></div>' +
          '<div class="launcher-stage">' +
            '<div class="launcher-topbar">' +
              '<div style="display:flex;align-items:center;gap:8px;font-weight:700;font-size:12px;">' +
                '<div class="brand-mark">' + NS.icon("brand", "sm") + "</div>FALX EDITOR" +
                '<span class="fx-badge">Windows x64 · Native</span>' +
              "</div>" +
              '<div class="window-controls">' +
                '<button type="button" aria-label="最小化">' + NS.icon("windowMin", "sm") + "</button>" +
                '<button type="button" aria-label="最大化">' + NS.icon("windowMax", "sm") + "</button>" +
                '<button type="button" data-window="close" aria-label="关闭">' + NS.icon("windowClose", "sm") + "</button>" +
              "</div>" +
            "</div>" +
            '<div class="launcher-canvas">' +
              '<div class="launcher-card">' +
                '<h3 class="launcher-title"><div class="brand-mark" style="width:26px;height:26px;">' + NS.icon("brand", "md") + "</div>连接内部工程服务器</h3>" +
                '<label class="modal-field"><span class="modal-field-label">内部工程服务器地址</span><input class="fx-input mono-num" value="127.0.0.1:8810"></label>' +
                '<div class="modal-field"><span class="modal-field-label">本机图形后端</span><div class="prop-segmented"><button type="button" class="prop-seg-btn active" id="ln-dx12">DirectX 12 (推荐)</button><button type="button" class="prop-seg-btn" id="ln-vk">Vulkan</button></div></div>' +
                '<div class="fx-banner info">' + NS.icon("info", "sm") + '<span class="fx-banner-body">首次连接将按主机与端口记住构建公钥；Play 在本机运行工程原生 Rust 代码。</span></div>' +
                '<div style="display:flex;gap:8px;align-items:center;">' +
                  '<button type="button" class="btn primary" style="flex:1;" id="ln-connect-btn">' + NS.icon("externalLink", "sm") + "连接工程</button>" +
                  '<button type="button" class="btn ghost" id="ln-forget-btn">清除信任记录</button>' +
                "</div>" +
              "</div>" +
            "</div>" +
          "</div>" +
        "</section>" +

        /* Edge States Matrix */
        '<section class="gallery-section">' +
          '<div class="gallery-section-head"><h2>' + NS.icon("warning", "md", "color:var(--warn)") + '核心边缘状态展板（Play 锁 / 只读 / Shader 报错 / 离线 / WebGPU 降级）</h2><span class="gallery-section-desc">一键注入到主界面全貌中验收</span></div>' +
          '<div class="gallery-grid-3">' +
            edgeCard("Play Mode 锁态", "warn", "Hierarchy 与 Inspector 呈现一致的 warn Banner 与降权只读态，Shift+Esc 随时恢复编辑。", "playing") +
            edgeCard("只读工程模式", "warn", "保存按钮禁用、顶栏胶囊标“只读”、状态栏显示只读芯片，允许浏览/抓帧/预览。", "readonly") +
            edgeCard("Shader 编译错误", "error", "顶栏红色 Shader 错误徽章 + 视口右上角回退旧 PSO 提示 + 点击一键直达 ShaderInspector。", "shader-error") +
            edgeCard("工程服务离线告警", "warn", "状态栏高亮“工程服务离线 · 保留本机修改”，不丢弃未保存编辑与 Undo 历史。", "offline") +
            '<div class="comp-card"><div class="comp-card-head"><span class="comp-card-title">WebGPU 初始化降级态</span><span class="comp-card-spacer"></span><span class="fx-badge danger">Fallback</span></div><div class="comp-card-body"><div class="error-state" style="padding:12px;">' + NS.icon("warning", "xl") + '<strong>图形设备初始化失败</strong><span>当前浏览器未启用 WebGPU 或驱动不支持 SM6.0</span><div style="display:flex;gap:6px;"><button type="button" class="btn primary sm">重试初始化</button><button type="button" class="btn sm">切换 Vulkan</button></div></div></div></div>' +
            '<div class="comp-card"><div class="comp-card-head"><span class="comp-card-title">冷启动异步流送态</span><span class="comp-card-spacer"></span><span class="fx-badge info">Streaming</span></div><div class="comp-card-body"><div class="loading-state" style="padding:12px;"><div class="fx-spinner"></div><strong>正在装入首屏资产 (18 / 42)</strong><span>Zstd Worker 池并行解码中，非 3D 面板已可操作</span></div></div></div>' +
          "</div>" +
        "</section>" +
      "</div>";

    root.querySelector("#ov-open-del").addEventListener("click", function () { openDeleteEntityModal("Hero_Vanguard"); });
    root.querySelector("#ov-open-ren").addEventListener("click", function () { openRenameAssetModal("assets/materials/armor_brushed.material.toml"); });
    root.querySelector("#ov-open-exp").addEventListener("click", openExportModal);
    root.querySelector("#ov-open-ps").addEventListener("click", openProjectSettingsModal);
    root.querySelector("#ov-open-cmd").addEventListener("click", openCommandPalette);
    root.querySelector("#ln-connect-btn").addEventListener("click", function () {
      NS.setState({ host: "native", view: "workbench" });
      NS.notify("已连接 127.0.0.1:8810 (DX12)，切换至 Windows 原生无边框工作台", "ok");
    });
    root.querySelector("#ln-forget-btn").addEventListener("click", function () { NS.notify("已清除本机保存的服务器构建公钥记录", "warn"); });
    root.querySelector("#ln-dx12").addEventListener("click", function (e) { e.currentTarget.classList.add("active"); root.querySelector("#ln-vk").classList.remove("active"); });
    root.querySelector("#ln-vk").addEventListener("click", function (e) { e.currentTarget.classList.add("active"); root.querySelector("#ln-dx12").classList.remove("active"); });

    root.querySelectorAll("[data-sim-run]").forEach(function (b) {
      b.addEventListener("click", function () {
        NS.setState({ runtime: b.dataset.simRun, view: "workbench" });
        NS.notify("已切换全局仿真状态至：" + b.dataset.simRun, "info");
      });
    });
  }

  function edgeCard(title, lvl, desc, simRuntime) {
    return '<div class="comp-card"><div class="comp-card-head"><span class="comp-card-title">' + title + '</span><span class="comp-card-spacer"></span><span class="fx-badge ' + (lvl === "error" ? "danger" : lvl) + '">' + simRuntime + '</span></div>' +
      '<div class="comp-card-body"><div class="fx-banner ' + lvl + '">' + NS.icon("warning", "sm") + '<span class="fx-banner-body">' + desc + "</span></div>" +
      '<button type="button" class="btn sm" data-sim-run="' + simRuntime + '" style="align-self:flex-start;"><span>在主界面中模拟此状态</span>' + NS.icon("chevronRight", "sm") + "</button></div></div>";
  }

  NS.openDeleteEntityModal = openDeleteEntityModal;
  NS.openRenameAssetModal = openRenameAssetModal;
  NS.openExportModal = openExportModal;
  NS.openProjectSettingsModal = openProjectSettingsModal;
  NS.openCommandPalette = openCommandPalette;
  NS.renderOverlays = renderOverlays;
})(window);
