/* ==========================================================================
   FalxEngine Mockup Shared Controller v1.0
   Handles View Routing, Host/State/Width Simulation, Esc Arbitration,
   Viewport-Clamped Popovers/Menus/Tooltips, Dark Modals, Toast, and
   Interactive DragNumber / Slider / ColorPicker (corrected R/G/B/A axes)
   ========================================================================== */
(function (global) {
  "use strict";
  const NS = (global.FalxMockup = global.FalxMockup || {});

  const state = {
    view: "workbench",
    host: "web",        // "web" | "native"
    runtime: "editing", // "editing" | "playing" | "paused" | "readonly" | "offline" | "shader-error"
    width: "auto",      // "auto" | "1440" | "1280" | "860"
    immersive: false,
    modalStack: [],
    activePopup: null,
    activePopupCleanup: null,
    activeDragCancel: null,
    subscribers: [],
  };

  function emit() {
    state.subscribers.forEach(function (fn) { fn(state); });
  }
  function subscribe(fn) {
    state.subscribers.push(fn);
  }
  function setState(patch) {
    hideTooltip();
    Object.assign(state, patch);
    applyGlobalChrome();
    emit();
  }

  function escHtml(s) {
    return String(s == null ? "" : s)
      .replace(/&/g, "&amp;")
      .replace(/</g, "&lt;")
      .replace(/>/g, "&gt;")
      .replace(/"/g, "&quot;");
  }

  /* --- Global Toast Stack --- */
  function notify(msg, level, action) {
    level = level || "info";
    const stack = document.getElementById("toast-stack");
    if (!stack) return;
    const iconName = level === "ok" ? "check" : level === "warn" ? "warning" : level === "error" ? "warning" : "info";
    const el = document.createElement("div");
    el.className = "toast " + level;
    el.setAttribute("role", "status");
    el.innerHTML =
      NS.icon(iconName, "md") +
      '<span class="toast-msg">' + escHtml(msg) + "</span>" +
      (action ? '<button type="button" class="btn ghost sm toast-act">' + escHtml(action.label) + "</button>" : "") +
      '<button type="button" class="btn ghost sm icon-only toast-close" aria-label="关闭通知">' + NS.icon("close", "sm") + "</button>";
    if (action) {
      el.querySelector(".toast-act").addEventListener("click", function () {
        action.onClick();
        el.remove();
      });
    }
    el.querySelector(".toast-close").addEventListener("click", function () { el.remove(); });
    stack.appendChild(el);
    setTimeout(function () { if (el.parentNode) el.remove(); }, level === "error" ? 5500 : 3500);
  }

  /* --- Viewport-Clamped Floating Popup / Menu --- */
  function closePopup() {
    if (state.activePopupCleanup) {
      state.activePopupCleanup();
      state.activePopupCleanup = null;
    }
    if (state.activePopup) {
      state.activePopup.remove();
      state.activePopup = null;
    }
  }

  function positionFloating(el, anchorRect, preferRight) {
    document.body.appendChild(el);
    const w = el.offsetWidth || 220;
    const h = el.offsetHeight || 160;
    let left = preferRight ? anchorRect.right - w : anchorRect.left;
    let top = anchorRect.bottom + 4;
    if (left + w > window.innerWidth - 8) left = window.innerWidth - w - 8;
    if (left < 8) left = 8;
    if (top + h > window.innerHeight - 8) top = Math.max(8, anchorRect.top - h - 4);
    el.style.left = Math.round(left) + "px";
    el.style.top = Math.round(top) + "px";
  }

  function openMenu(anchor, items, opts) {
    closePopup();
    opts = opts || {};
    const rect = anchor instanceof Element
      ? anchor.getBoundingClientRect()
      : { left: anchor.x, right: anchor.x, top: anchor.y, bottom: anchor.y };
    const menu = document.createElement("div");
    menu.className = "popup-menu";
    menu.setAttribute("role", "menu");
    items.forEach(function (item) {
      if (item.divider) {
        const d = document.createElement("div");
        d.className = "menu-divider";
        menu.appendChild(d);
        return;
      }
      if (item.section) {
        const s = document.createElement("div");
        s.className = "menu-section-label";
        s.textContent = item.section;
        menu.appendChild(s);
        return;
      }
      const btn = document.createElement("button");
      btn.type = "button";
      btn.className = "menu-item" + (item.danger ? " danger" : "") + (item.selected ? " is-selected" : "");
      btn.setAttribute("role", "menuitem");
      if (item.disabled) btn.disabled = true;
      btn.innerHTML =
        (item.checked !== undefined
          ? '<span class="menu-check">' + (item.checked ? NS.icon("check", "sm") : "") + "</span>"
          : item.icon ? NS.icon(item.icon, "sm") : "") +
        "<span>" + escHtml(item.label) + "</span>" +
        (item.shortcut ? '<span class="menu-kbd">' + escHtml(item.shortcut) + "</span>" : "");
      btn.addEventListener("click", function () {
        closePopup();
        if (item.onClick) item.onClick();
      });
      menu.appendChild(btn);
    });
    positionFloating(menu, rect, opts.alignRight);
    state.activePopup = menu;
    return menu;
  }

  /* Custom Dark Searchable Select Popover (replaces native <select>; supports ↑/↓/Enter) */
  function openSelectPopover(triggerEl, options, currentVal, onSelect, searchable) {
    closePopup();
    const pop = document.createElement("div");
    pop.className = "prop-popover";
    pop.style.width = Math.max(triggerEl.getBoundingClientRect().width, 200) + "px";
    const needSearch = searchable !== undefined ? searchable : options.length > 8;
    pop.innerHTML =
      (needSearch
        ? '<div class="search-wrap">' + NS.icon("search", "sm") + '<input type="search" placeholder="搜索选项…"></div>'
        : "") +
      '<div class="prop-picker-list" role="listbox"></div>';
    const listEl = pop.querySelector(".prop-picker-list");
    let kbIdx = -1;

    function syncKbFocus() {
      const items = listEl.querySelectorAll(".prop-picker-item");
      items.forEach(function (el, i) { el.classList.toggle("is-kb-focus", i === kbIdx); });
      if (items[kbIdx]) items[kbIdx].scrollIntoView({ block: "nearest" });
    }

    function renderList(q) {
      const term = (q || "").trim().toLowerCase();
      listEl.innerHTML = "";
      const filtered = options.filter(function (o) {
        return !term || o.label.toLowerCase().indexOf(term) >= 0 || String(o.value).toLowerCase().indexOf(term) >= 0;
      });
      if (!filtered.length) {
        listEl.innerHTML = '<div style="padding:12px;text-align:center;color:var(--text-muted);font-size:11px;">无匹配项</div>';
        kbIdx = -1;
        return;
      }
      kbIdx = Math.max(0, filtered.findIndex(function (o) { return o.value === currentVal; }));
      filtered.forEach(function (opt, i) {
        const btn = document.createElement("button");
        btn.type = "button";
        btn.setAttribute("role", "option");
        btn.className = "prop-picker-item" + (opt.value === currentVal ? " active" : "") + (i === kbIdx ? " is-kb-focus" : "");
        btn.innerHTML =
          (opt.icon ? NS.icon(opt.icon, "sm", opt.color ? "color:" + opt.color : "") : "") +
          '<span style="flex:1;overflow:hidden;text-overflow:ellipsis;white-space:nowrap;">' + escHtml(opt.label) + "</span>" +
          (opt.value === currentVal ? NS.icon("check", "sm") : "");
        btn.addEventListener("pointerenter", function () { kbIdx = i; syncKbFocus(); });
        btn.addEventListener("click", function () {
          closePopup();
          onSelect(opt.value, opt);
        });
        listEl.appendChild(btn);
      });
    }
    renderList("");

    const onKeyDown = function (e) {
      const items = listEl.querySelectorAll(".prop-picker-item");
      if (!items.length) return;
      if (e.key === "ArrowDown") {
        e.preventDefault();
        kbIdx = (kbIdx + 1) % items.length;
        syncKbFocus();
      } else if (e.key === "ArrowUp") {
        e.preventDefault();
        kbIdx = (kbIdx - 1 + items.length) % items.length;
        syncKbFocus();
      } else if (e.key === "Enter" && kbIdx >= 0 && items[kbIdx]) {
        e.preventDefault();
        items[kbIdx].click();
      }
    };
    document.addEventListener("keydown", onKeyDown);

    if (needSearch) {
      const inp = pop.querySelector("input");
      inp.addEventListener("input", function () { renderList(inp.value); });
      setTimeout(function () { inp.focus(); }, 10);
    }
    positionFloating(pop, triggerEl.getBoundingClientRect());
    state.activePopup = pop;
    state.activePopupCleanup = function () { document.removeEventListener("keydown", onKeyDown); };
  }

  /* Persistent Multi-Select Bitflags Popover (Select All / Clear, stays open while toggling) */
  function openBitflagsPopover(triggerEl, cfg) {
    closePopup();
    let mask = cfg.mask || 0;
    const layers = cfg.layers || [];
    const pop = document.createElement("div");
    pop.className = "prop-popover";
    pop.style.width = Math.max(triggerEl.getBoundingClientRect().width, 232) + "px";
    pop.innerHTML =
      '<div style="display:flex;align-items:center;justify-content:space-between;gap:6px;">' +
        '<strong style="font-size:11px;">' + escHtml(cfg.title || "位掩码多选") + "</strong>" +
        '<span class="fx-badge mono-num" id="bf-pop-hex"></span>' +
      "</div>" +
      '<div class="prop-picker-list"></div>' +
      '<div class="prop-popover-actions">' +
        '<button type="button" class="btn sm" id="bf-select-all">全选</button>' +
        '<button type="button" class="btn ghost sm" id="bf-clear-all">清空</button>' +
        '<button type="button" class="btn primary sm" id="bf-done">完成</button>' +
      "</div>";

    const listEl = pop.querySelector(".prop-picker-list");
    const hexEl = pop.querySelector("#bf-pop-hex");

    function draw() {
      hexEl.textContent = "0x" + mask.toString(16).toUpperCase().padStart(2, "0");
      listEl.innerHTML = "";
      layers.forEach(function (ly) {
        const checked = !!(mask & ly.bit);
        const row = document.createElement("label");
        row.className = "prop-picker-item" + (checked ? " active" : "");
        row.innerHTML =
          '<span class="fx-checkbox" style="pointer-events:none;"><input type="checkbox" ' + (checked ? "checked" : "") + "></span>" +
          '<span style="flex:1;overflow:hidden;text-overflow:ellipsis;white-space:nowrap;">' + escHtml(ly.label) + "</span>" +
          '<span class="menu-kbd">bit ' + Math.round(Math.log2(ly.bit)) + "</span>";
        row.addEventListener("click", function (e) {
          e.preventDefault();
          mask ^= ly.bit;
          draw();
          if (cfg.onChange) cfg.onChange(mask);
        });
        listEl.appendChild(row);
      });
    }
    draw();

    pop.querySelector("#bf-select-all").addEventListener("click", function () {
      mask = layers.reduce(function (acc, ly) { return acc | ly.bit; }, 0);
      draw();
      if (cfg.onChange) cfg.onChange(mask);
    });
    pop.querySelector("#bf-clear-all").addEventListener("click", function () {
      mask = 0;
      draw();
      if (cfg.onChange) cfg.onChange(mask);
    });
    pop.querySelector("#bf-done").addEventListener("click", closePopup);

    positionFloating(pop, triggerEl.getBoundingClientRect());
    state.activePopup = pop;
  }

  /* Custom Dark HSV + Alpha + HDR Color Picker (Corrected R/G/B/A Axis Labels!) */
  function rgbToHsv(r, g, b) {
    const max = Math.max(r, g, b), min = Math.min(r, g, b), d = max - min;
    let h = 0;
    if (d !== 0) {
      if (max === r) h = ((g - b) / d + (g < b ? 6 : 0)) / 6;
      else if (max === g) h = ((b - r) / d + 2) / 6;
      else h = ((r - g) / d + 4) / 6;
    }
    return [h, max === 0 ? 0 : d / max, max];
  }
  function hsvToRgb(h, s, v) {
    const i = Math.floor(h * 6), f = h * 6 - i;
    const p = v * (1 - s), q = v * (1 - f * s), t = v * (1 - (1 - f) * s);
    switch (i % 6) {
      case 0: return [v, t, p];
      case 1: return [q, v, p];
      case 2: return [p, v, t];
      case 3: return [p, q, v];
      case 4: return [t, p, v];
      default: return [v, p, q];
    }
  }
  function toHex(r, g, b) {
    const c = function (x) { return Math.max(0, Math.min(255, Math.round(x * 255))).toString(16).padStart(2, "0"); };
    return "#" + c(r) + c(g) + c(b);
  }

  function parseHex(str) {
    const clean = String(str || "").trim().replace(/^#/, "");
    if (/^[0-9a-fA-F]{3}$/.test(clean)) {
      return [
        parseInt(clean[0] + clean[0], 16) / 255,
        parseInt(clean[1] + clean[1], 16) / 255,
        parseInt(clean[2] + clean[2], 16) / 255,
      ];
    }
    if (/^[0-9a-fA-F]{6}$/.test(clean)) {
      return [
        parseInt(clean.slice(0, 2), 16) / 255,
        parseInt(clean.slice(2, 4), 16) / 255,
        parseInt(clean.slice(4, 6), 16) / 255,
      ];
    }
    return null;
  }

  function openColorPicker(triggerEl, cfg) {
    closePopup();
    const val = (cfg.value || [0.23, 0.51, 0.96, 1]).slice();
    const hasAlpha = !!cfg.hasAlpha;
    const isHdr = !!cfg.hdr;
    let intensity = cfg.intensity != null ? cfg.intensity : (isHdr ? 2.4 : 1.0);
    let hsv = rgbToHsv(Math.min(1, val[0]), Math.min(1, val[1]), Math.min(1, val[2]));
    let alpha = val.length >= 4 ? val[3] : 1;
    let unitMode = "float"; // "float" (0-1) | "byte" (0-255)

    const pop = document.createElement("div");
    pop.className = "prop-popover color-popover";
    pop.innerHTML =
      '<div style="display:flex;align-items:center;justify-content:space-between;gap:6px;">' +
        '<strong style="font-size:11px;">' + escHtml(cfg.label || "颜色拾取器") + "</strong>" +
        '<span class="fx-badge ' + (isHdr ? "warn" : "info") + '">' + (isHdr ? "HDR · Linear" : "LDR · sRGB") + "</span>" +
      "</div>" +
      '<div class="color-sv-pad"><div class="color-sv-thumb"></div></div>' +
      '<div class="color-hue-bar"><div class="color-bar-thumb"></div></div>' +
      (hasAlpha ? '<div class="color-alpha-bar"><div class="color-alpha-grad" style="position:absolute;inset:0;"></div><div class="color-bar-thumb"></div></div>' : "") +
      '<div style="display:flex;align-items:center;justify-content:space-between;gap:6px;">' +
        '<span style="font-size:10px;color:var(--text-muted);font-family:var(--font-mono);">通道模式</span>' +
        '<div class="sub-tabs">' +
          '<button type="button" class="sub-tab-btn active" data-cmode="float">0–1</button>' +
          '<button type="button" class="sub-tab-btn" data-cmode="byte">0–255</button>' +
        "</div>" +
      "</div>" +
      '<div class="color-rgb-grid' + (hasAlpha ? " cols-4" : "") + '">' +
        '<div class="drag-num" data-min="0" data-max="1" data-step="0.01"><span class="drag-num-handle axis-r">R</span><input data-ch="0" type="number" step="0.01" min="0" max="1"></div>' +
        '<div class="drag-num" data-min="0" data-max="1" data-step="0.01"><span class="drag-num-handle axis-g">G</span><input data-ch="1" type="number" step="0.01" min="0" max="1"></div>' +
        '<div class="drag-num" data-min="0" data-max="1" data-step="0.01"><span class="drag-num-handle axis-b">B</span><input data-ch="2" type="number" step="0.01" min="0" max="1"></div>' +
        (hasAlpha ? '<div class="drag-num" data-min="0" data-max="1" data-step="0.01"><span class="drag-num-handle axis-a">A</span><input data-ch="3" type="number" step="0.01" min="0" max="1"></div>' : "") +
      "</div>" +
      '<div style="display:flex;align-items:center;gap:6px;">' +
        '<span style="font-size:10px;color:var(--text-muted);font-family:var(--font-mono);">HEX</span>' +
        '<input class="fx-input mono-num color-hex-inp" style="flex:1;height:22px;font-size:11px;" aria-label="十六进制颜色">' +
      "</div>" +
      (isHdr
        ? '<div style="display:flex;flex-direction:column;gap:4px;">' +
            '<span style="font-size:10px;color:var(--warn-text);font-family:var(--font-mono);">曝光倍率 (HDR EV)</span>' +
            '<div class="prop-slider hdr-ev-slider" data-min="0.1" data-max="8">' +
              '<div class="prop-slider-track-wrap"><div class="prop-slider-fill" style="width:' + Math.max(0, Math.min(100, ((intensity - 0.1) / 7.9) * 100)) + '%;"></div><div class="prop-slider-overlay"><span>0.1x</span><span>8.0x</span></div></div>' +
              '<div class="drag-num" data-min="0.1" data-max="8" data-step="0.1"><input class="hdr-ev-inp" type="number" step="0.1" value="' + intensity.toFixed(1) + '"><span class="drag-num-unit">x</span></div>' +
            "</div>" +
          "</div>"
        : "");

    const svPad = pop.querySelector(".color-sv-pad");
    const svThumb = pop.querySelector(".color-sv-thumb");
    const hueBar = pop.querySelector(".color-hue-bar");
    const hueThumb = hueBar.querySelector(".color-bar-thumb");
    const alphaBar = pop.querySelector(".color-alpha-bar");
    const alphaGrad = pop.querySelector(".color-alpha-grad");
    const alphaThumb = alphaBar ? alphaBar.querySelector(".color-bar-thumb") : null;
    const hexInp = pop.querySelector(".color-hex-inp");
    const chBoxes = pop.querySelectorAll(".color-rgb-grid .drag-num");
    const chInputs = pop.querySelectorAll("input[data-ch]");

    function applyChannelMeta() {
      const isByte = unitMode === "byte";
      chBoxes.forEach(function (box, idx) {
        box.dataset.min = "0";
        box.dataset.max = isByte ? "255" : "1";
        box.dataset.step = isByte ? "1" : "0.01";
        box.dataset.int = isByte ? "true" : "false";
        const inp = chInputs[idx];
        if (inp) {
          inp.min = "0";
          inp.max = isByte ? "255" : "1";
          inp.step = isByte ? "1" : "0.01";
        }
      });
    }

    function syncUI(fire, skipActive) {
      const rgb = hsvToRgb(hsv[0], hsv[1], hsv[2]);
      const pure = hsvToRgb(hsv[0], 1, 1);
      const pureHex = toHex(pure[0], pure[1], pure[2]);
      const hex = toHex(rgb[0], rgb[1], rgb[2]);
      svPad.style.background =
        "linear-gradient(to top, #000, transparent), linear-gradient(to right, #fff, " + pureHex + ")";
      svThumb.style.left = (hsv[1] * 100) + "%";
      svThumb.style.top = ((1 - hsv[2]) * 100) + "%";
      hueThumb.style.left = (hsv[0] * 100) + "%";
      if (alphaGrad && alphaThumb) {
        alphaGrad.style.background = "linear-gradient(90deg, transparent, " + hex + ")";
        alphaThumb.style.left = (alpha * 100) + "%";
      }
      const isByte = unitMode === "byte";
      const fmt = function (v) { return isByte ? String(Math.round(v * 255)) : v.toFixed(2); };
      if (!skipActive || document.activeElement !== chInputs[0]) chInputs[0].value = fmt(rgb[0]);
      if (!skipActive || document.activeElement !== chInputs[1]) chInputs[1].value = fmt(rgb[1]);
      if (!skipActive || document.activeElement !== chInputs[2]) chInputs[2].value = fmt(rgb[2]);
      if (hasAlpha && chInputs[3] && (!skipActive || document.activeElement !== chInputs[3])) chInputs[3].value = fmt(alpha);
      if (!skipActive || document.activeElement !== hexInp) hexInp.value = hex.toUpperCase();
      if (isHdr) {
        const evInp = pop.querySelector(".hdr-ev-inp");
        const evFill = pop.querySelector(".hdr-ev-slider .prop-slider-fill");
        if (evInp && (!skipActive || document.activeElement !== evInp)) evInp.value = intensity.toFixed(1);
        if (evFill) evFill.style.width = Math.max(0, Math.min(100, ((intensity - 0.1) / 7.9) * 100)) + "%";
      }
      if (fire && cfg.onChange) {
        const out = hasAlpha ? [rgb[0], rgb[1], rgb[2], alpha] : [rgb[0], rgb[1], rgb[2]];
        cfg.onChange(out, hex.toUpperCase(), intensity);
      }
    }

    function bindDrag(el, onMove) {
      el.addEventListener("pointerdown", function (e) {
        e.preventDefault();
        el.setPointerCapture(e.pointerId);
        const update = function (ev) {
          const r = el.getBoundingClientRect();
          const nx = Math.max(0, Math.min(1, (ev.clientX - r.left) / r.width));
          const ny = Math.max(0, Math.min(1, (ev.clientY - r.top) / r.height));
          onMove(nx, ny);
        };
        update(e);
        const move = function (ev) { update(ev); };
        const up = function () {
          el.removeEventListener("pointermove", move);
          el.removeEventListener("pointerup", up);
        };
        el.addEventListener("pointermove", move);
        el.addEventListener("pointerup", up);
      });
    }

    bindDrag(svPad, function (nx, ny) { hsv[1] = nx; hsv[2] = 1 - ny; syncUI(true, false); });
    bindDrag(hueBar, function (nx) { hsv[0] = nx; syncUI(true, false); });
    if (alphaBar) bindDrag(alphaBar, function (nx) { alpha = nx; syncUI(true, false); });

    pop.querySelectorAll("[data-cmode]").forEach(function (btn) {
      btn.addEventListener("click", function () {
        unitMode = btn.dataset.cmode;
        pop.querySelectorAll("[data-cmode]").forEach(function (b) { b.classList.toggle("active", b === btn); });
        applyChannelMeta();
        syncUI(false, false);
      });
    });

    if (isHdr) {
      const evInp = pop.querySelector(".hdr-ev-inp");
      evInp.addEventListener("input", function () {
        intensity = Math.max(0.1, Math.min(8, parseFloat(evInp.value) || 1));
        syncUI(true, true);
      });
    }

    function readChannels(fromCommit) {
      const scale = unitMode === "byte" ? 255 : 1;
      const clamp01 = function (v) { return Math.max(0, Math.min(1, (parseFloat(v) || 0) / scale)); };
      const r = clamp01(chInputs[0].value);
      const g = clamp01(chInputs[1].value);
      const b = clamp01(chInputs[2].value);
      hsv = rgbToHsv(r, g, b);
      if (hasAlpha && chInputs[3]) alpha = clamp01(chInputs[3].value);
      syncUI(true, !fromCommit);
    }
    chInputs.forEach(function (inp) {
      inp.addEventListener("input", function () { readChannels(false); });
      inp.addEventListener("change", function () { readChannels(true); });
    });

    function readHex(fromCommit) {
      const parsed = parseHex(hexInp.value);
      if (parsed) {
        hexInp.classList.remove("is-invalid");
        hsv = rgbToHsv(parsed[0], parsed[1], parsed[2]);
        syncUI(true, !fromCommit);
      } else if (fromCommit) {
        hexInp.classList.remove("is-invalid");
        syncUI(false, false);
      } else {
        hexInp.classList.add("is-invalid");
      }
    }
    hexInp.addEventListener("input", function () { readHex(false); });
    hexInp.addEventListener("change", function () { readHex(true); });

    applyChannelMeta();
    syncUI(false, false);
    positionFloating(pop, triggerEl.getBoundingClientRect());
    state.activePopup = pop;
  }

  /* --- Unified Dark Modal Dialog Stack (replaces alert/confirm/prompt) --- */
  function closeTopModal() {
    const top = state.modalStack.pop();
    if (top) {
      top.el.remove();
      if (top.onCancel) top.onCancel();
    }
  }

  function openModal(opts) {
    closePopup();
    hideTooltip();
    const backdrop = document.createElement("div");
    backdrop.className = "modal-backdrop";
    if (opts.id) backdrop.id = opts.id;
    backdrop.setAttribute("role", "dialog");
    backdrop.setAttribute("aria-modal", "true");
    backdrop.innerHTML =
      '<div class="modal-card' + (opts.wide ? " wide" : "") + '">' +
        '<div class="modal-header">' +
          '<h3 class="modal-title">' + (opts.icon ? NS.icon(opts.icon, "md") : "") + escHtml(opts.title) + "</h3>" +
          '<button type="button" class="btn ghost sm icon-only modal-x" aria-label="关闭弹窗">' + NS.icon("close", "sm") + "</button>" +
        "</div>" +
        '<div class="modal-body"></div>' +
        '<div class="modal-footer">' +
          (opts.footerHint ? '<span class="modal-footer-hint">' + escHtml(opts.footerHint) + "</span>" : "") +
        "</div>" +
      "</div>";

    const body = backdrop.querySelector(".modal-body");
    const footer = backdrop.querySelector(".modal-footer");
    if (typeof opts.body === "string") body.innerHTML = opts.body;
    else if (opts.body instanceof Node) body.appendChild(opts.body);

    const entry = { el: backdrop, onCancel: opts.onCancel };
    const closeSelf = function (isCancel) {
      const idx = state.modalStack.indexOf(entry);
      if (idx >= 0) state.modalStack.splice(idx, 1);
      backdrop.remove();
      if (isCancel && opts.onCancel) opts.onCancel();
    };

    backdrop.querySelector(".modal-x").addEventListener("click", function () { closeSelf(true); });
    backdrop.addEventListener("mousedown", function (e) { if (e.target === backdrop) closeSelf(true); });

    (opts.actions || []).forEach(function (act) {
      const b = document.createElement("button");
      b.type = "button";
      b.className = "btn " + (act.variant || "");
      b.textContent = act.label;
      if (act.id) b.id = act.id;
      b.addEventListener("click", function () {
        if (act.onClick) {
          const keep = act.onClick(backdrop, function () { closeSelf(false); });
          if (keep === false) return;
        }
        closeSelf(!!act.isCancel);
      });
      footer.appendChild(b);
    });

    document.body.appendChild(backdrop);
    state.modalStack.push(entry);
    const focusable = backdrop.querySelector("input, textarea, button:not(.modal-x)");
    if (focusable) setTimeout(function () { focusable.focus(); }, 15);
    return backdrop;
  }

  /* --- Global Interactive DragNumber & Slider Delegation --- */
  function attachNumericDelegation() {
    document.addEventListener("pointerdown", function (e) {
      const handle = e.target.closest(".drag-num-handle");
      if (handle) {
        const box = handle.closest(".drag-num");
        const inp = box && box.querySelector("input");
        if (!inp || box.classList.contains("disabled") || box.classList.contains("readonly")) return;
        e.preventDefault();
        const startX = e.clientX;
        const startVal = parseFloat(inp.value) || 0;
        const step = parseFloat(box.dataset.step) || (box.dataset.int === "true" ? 1 : 0.1);
        const min = box.dataset.min !== undefined ? parseFloat(box.dataset.min) : -Infinity;
        const max = box.dataset.max !== undefined ? parseFloat(box.dataset.max) : Infinity;
        const isInt = box.dataset.int === "true";
        box.classList.add("dragging");
        handle.setPointerCapture(e.pointerId);

        const cancel = function () {
          inp.value = isInt ? String(Math.round(startVal)) : startVal.toFixed(2);
          inp.dispatchEvent(new Event("input", { bubbles: true }));
          cleanup();
          notify("已按 Esc 取消拖拽并回滚至原值 " + inp.value, "info");
        };
        const move = function (ev) {
          const mult = ev.shiftKey ? 0.1 : ev.altKey ? 10 : 1;
          const dx = ev.clientX - startX;
          let next = startVal + dx * step * 0.25 * mult;
          next = Math.max(min, Math.min(max, next));
          inp.value = isInt ? String(Math.round(next)) : next.toFixed(2);
          inp.dispatchEvent(new Event("input", { bubbles: true }));
        };
        const cleanup = function () {
          box.classList.remove("dragging");
          handle.removeEventListener("pointermove", move);
          handle.removeEventListener("pointerup", up);
          if (state.activeDragCancel === cancel) state.activeDragCancel = null;
        };
        const up = function () {
          cleanup();
          inp.dispatchEvent(new Event("change", { bubbles: true }));
        };
        state.activeDragCancel = cancel;
        handle.addEventListener("pointermove", move);
        handle.addEventListener("pointerup", up);
        return;
      }

      const track = e.target.closest(".prop-slider-track-wrap");
      if (track) {
        const wrap = track.closest(".prop-slider");
        const inp = wrap && wrap.querySelector("input");
        const fill = track.querySelector(".prop-slider-fill");
        if (!inp || wrap.classList.contains("disabled")) return;
        e.preventDefault();
        const startVal = parseFloat(inp.value) || 0;
        const min = parseFloat(wrap.dataset.min || "0");
        const max = parseFloat(wrap.dataset.max || "1");
        const isLog = wrap.dataset.log === "true";
        const isInt = wrap.dataset.int === "true";
        track.classList.add("dragging");
        track.setPointerCapture(e.pointerId);

        const applyPct = function (pct) {
          pct = Math.max(0, Math.min(1, pct));
          let val;
          if (isLog && min > 0) val = min * Math.pow(max / min, pct);
          else val = min + (max - min) * pct;
          if (isInt) val = Math.round(val);
          if (fill) fill.style.width = (pct * 100) + "%";
          inp.value = isInt ? String(val) : val.toFixed(2);
          inp.dispatchEvent(new Event("input", { bubbles: true }));
        };
        const update = function (ev) {
          const r = track.getBoundingClientRect();
          applyPct((ev.clientX - r.left) / r.width);
        };
        const cancel = function () {
          const pct = isLog && min > 0
            ? Math.log(Math.max(min, startVal) / min) / Math.log(max / min)
            : (startVal - min) / (max - min);
          applyPct(pct);
          cleanup();
          notify("已按 Esc 取消滑块调整并回滚", "info");
        };
        const cleanup = function () {
          track.classList.remove("dragging");
          track.removeEventListener("pointermove", update);
          track.removeEventListener("pointerup", up);
          if (state.activeDragCancel === cancel) state.activeDragCancel = null;
        };
        const up = function () {
          cleanup();
          inp.dispatchEvent(new Event("change", { bubbles: true }));
        };
        state.activeDragCancel = cancel;
        update(e);
        track.addEventListener("pointermove", update);
        track.addEventListener("pointerup", up);
      }
    });

    // Int Stepper buttons
    document.addEventListener("click", function (e) {
      const stepBtn = e.target.closest(".drag-num-step-btn");
      if (!stepBtn) return;
      const box = stepBtn.closest(".drag-num");
      const inp = box && box.querySelector("input");
      if (!inp || box.classList.contains("disabled") || box.classList.contains("readonly")) return;
      const delta = (stepBtn.dataset.dir === "up" ? 1 : -1) * (parseFloat(box.dataset.step) || 1);
      const min = box.dataset.min !== undefined ? parseFloat(box.dataset.min) : -Infinity;
      const max = box.dataset.max !== undefined ? parseFloat(box.dataset.max) : Infinity;
      const next = Math.max(min, Math.min(max, (parseFloat(inp.value) || 0) + delta));
      inp.value = box.dataset.int === "true" ? String(Math.round(next)) : next.toFixed(2);
      inp.dispatchEvent(new Event("input", { bubbles: true }));
      inp.dispatchEvent(new Event("change", { bubbles: true }));
    });

    // Bidirectional Slider numeric input -> left fill bar sync
    document.addEventListener("input", function (e) {
      const inp = e.target;
      if (!inp || inp.tagName !== "INPUT") return;
      const wrap = inp.closest(".prop-slider");
      if (!wrap) return;
      const fill = wrap.querySelector(".prop-slider-fill");
      if (!fill) return;
      const min = parseFloat(wrap.dataset.min || "0");
      const max = parseFloat(wrap.dataset.max || "1");
      const isLog = wrap.dataset.log === "true";
      const val = parseFloat(inp.value);
      if (isNaN(val) || max === min) return;
      const clamped = Math.max(min, Math.min(max, val));
      const pct = isLog && min > 0
        ? Math.log(Math.max(min, clamped) / min) / Math.log(max / min)
        : (clamped - min) / (max - min);
      fill.style.width = (Math.max(0, Math.min(1, pct)) * 100) + "%";
    });
  }

  /* --- Global Compact Tooltip & Rich Tooltip Delegation --- */
  let tipEl = null;
  let tipTimer = 0;
  let tipOwner = null;
  function hideTooltip() {
    clearTimeout(tipTimer);
    tipOwner = null;
    if (tipEl) { tipEl.remove(); tipEl = null; }
  }
  function attachTooltipDelegation() {
    document.addEventListener("pointerover", function (e) {
      const richTarget = e.target.closest("[data-rich-title]");
      const tipTarget = !richTarget && e.target.closest("[data-tip]");
      const target = richTarget || tipTarget;
      if (!target) return;
      if (target === tipOwner) return;
      hideTooltip();
      tipOwner = target;
      tipTimer = setTimeout(function () {
        if (!target.isConnected || tipOwner !== target) return;
        const rect = target.getBoundingClientRect();
        if (rect.width === 0 && rect.height === 0) return;
        if (richTarget) {
          tipEl = document.createElement("div");
          tipEl.className = "rich-tooltip-pop";
          tipEl.innerHTML =
            '<div class="rich-tooltip-head">' +
              '<span class="rich-tooltip-title">' + escHtml(richTarget.dataset.richTitle) + "</span>" +
              '<span class="rich-tooltip-key">' + escHtml(richTarget.dataset.richKey || "field") + "</span>" +
            "</div>" +
            '<div class="rich-tooltip-desc">' + escHtml(richTarget.dataset.richDesc || "") + "</div>" +
            '<div class="rich-tooltip-meta">' + escHtml(richTarget.dataset.richMeta || "Shift 0.1× 精细 · Alt 10× 快速 · Esc 取消") + "</div>";
        } else {
          tipEl = document.createElement("div");
          tipEl.className = "fx-tooltip";
          tipEl.innerHTML =
            "<span>" + escHtml(tipTarget.dataset.tip) + "</span>" +
            (tipTarget.dataset.kbd ? '<span class="fx-tooltip-kbd">' + escHtml(tipTarget.dataset.kbd) + "</span>" : "");
        }
        positionFloating(tipEl, rect);
      }, richTarget ? 220 : 320);
    });
    document.addEventListener("pointerout", function (e) {
      const target = e.target.closest("[data-tip], [data-rich-title]");
      if (!target) return;
      if (e.relatedTarget && target.contains(e.relatedTarget)) return;
      hideTooltip();
    });
    document.addEventListener("pointerdown", hideTooltip);
    document.addEventListener("scroll", hideTooltip, true);
  }

  /* --- Global Chrome Sync & Esc Arbitration --- */
  function applyGlobalChrome() {
    document.body.classList.toggle("mockup-immersive", state.immersive);
    document.body.classList.toggle("native-editor", state.host === "native");

    document.querySelectorAll(".mockup-nav-btn").forEach(function (btn) {
      btn.classList.toggle("active", btn.dataset.view === state.view);
    });
    document.querySelectorAll(".mockup-view-pane").forEach(function (pane) {
      pane.hidden = pane.dataset.view !== state.view;
    });

    const frame = document.getElementById("mockup-viewport-frame");
    if (frame) {
      if (state.width === "auto") {
        frame.style.width = "100%";
        frame.classList.remove("is-constrained");
      } else {
        frame.style.width = state.width + "px";
        frame.classList.add("is-constrained");
      }
      const shell = frame.querySelector(".app-shell");
      const effW = state.width === "auto" ? (frame.clientWidth || window.innerWidth) : Number(state.width);
      if (shell) shell.classList.toggle("is-narrow", effW <= 920);
    }

    const hostSel = document.getElementById("sim-host");
    const runSel = document.getElementById("sim-runtime");
    const widthSel = document.getElementById("sim-width");
    if (hostSel) hostSel.value = state.host;
    if (runSel) runSel.value = state.runtime;
    if (widthSel) widthSel.value = state.width;
  }

  function initGlobalEvents() {
    document.addEventListener("mousedown", function (e) {
      if (state.activePopup && !state.activePopup.contains(e.target) && !e.target.closest("[data-keeps-popup]")) {
        closePopup();
      }
    });

    // Strict Esc Layer Arbitration + H Immersive Toggle + Ctrl+K Command Palette
    document.addEventListener("keydown", function (e) {
      const inField = e.target && (e.target.tagName === "INPUT" || e.target.tagName === "TEXTAREA");
      if ((e.ctrlKey || e.metaKey) && e.key.toLowerCase() === "k") {
        e.preventDefault();
        if (NS.openCommandPalette) NS.openCommandPalette();
        return;
      }
      if (!inField && !e.ctrlKey && !e.metaKey && !e.altKey && e.key.toLowerCase() === "h") {
        setState({ immersive: !state.immersive });
        return;
      }
      if (e.key === "Escape") {
        if (state.activeDragCancel) { state.activeDragCancel(); return; }
        if (state.activePopup) { closePopup(); return; }
        if (state.modalStack.length) { closeTopModal(); return; }
        if (NS.workbenchEscHandler && NS.workbenchEscHandler()) return;
        if (state.runtime === "playing" || state.runtime === "paused") {
          setState({ runtime: "editing" });
          notify("已按 Esc 退出 Play Mode，恢复编辑场景", "info");
        }
      }
    });

    attachNumericDelegation();
    attachTooltipDelegation();
  }

  NS.state = state;
  NS.setState = setState;
  NS.subscribe = subscribe;
  NS.escHtml = escHtml;
  NS.notify = notify;
  NS.openMenu = openMenu;
  NS.closePopup = closePopup;
  NS.hideTooltip = hideTooltip;
  NS.openSelectPopover = openSelectPopover;
  NS.openBitflagsPopover = openBitflagsPopover;
  NS.openColorPicker = openColorPicker;
  NS.openModal = openModal;
  NS.closeTopModal = closeTopModal;
  NS.initGlobalEvents = initGlobalEvents;
  NS.applyGlobalChrome = applyGlobalChrome;
})(window);
