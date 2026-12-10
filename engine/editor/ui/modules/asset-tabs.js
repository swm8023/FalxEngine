const FORMATS = [
  "bc7_rgba_unorm_srgb", "bc7_rgba_unorm",
  "bc3_rgba_unorm_srgb", "bc3_rgba_unorm",
  "bc1_rgba_unorm_srgb", "bc1_rgba_unorm",
  "bc5_rg_unorm", "bc4_r_unorm",
  "astc4x4_unorm_srgb", "astc4x4_unorm",
  "astc6x6_unorm_srgb", "astc6x6_unorm",
  "rgba8_unorm_srgb", "rgba8_unorm",
];

export function createAssetTabs({
  tabsEl,
  viewportWrapEl,
  textureViewEl,
  texTitleEl,
  texPlatformEl,
  texChannelEl,
  texMipEl,
  texStatsEl,
  texCanvasEl,
  texMetaFormEl,
  modelBarEl,
  materialBarEl,
  engine,
  onStateChanged,
  log,
}) {
  const tabs = [{ id: "scene", kind: "scene", label: "主场景", uid: "" }];
  let activeId = "scene";
  let lastTexInspection = null;
  let materialShape = "sphere";

  function renderTabs() {
    tabsEl.innerHTML = "";
    for (const tab of tabs) {
      const btn = document.createElement("button");
      btn.className = "tab" + (tab.id === activeId ? " active" : "");
      btn.dataset.tab = tab.id;
      btn.setAttribute("role", "tab");
      btn.textContent = tab.label;
      if (tab.id !== "scene") {
        const close = document.createElement("span");
        close.className = "close-tab";
        close.textContent = "×";
        close.onclick = ev => {
          ev.stopPropagation();
          closeTab(tab.id);
        };
        btn.appendChild(close);
      }
      btn.onclick = () => activateTab(tab.id);
      tabsEl.appendChild(btn);
    }
  }

  function openAssetTab(asset) {
    if (asset.kind === "Scene") {
      try {
        engine.call("editor_switch_scene", asset.uid);
        activateTab("scene");
        onStateChanged();
      } catch (err) { log(err.message, true); }
      return;
    }
    const kindMap = { Texture: "texture", Mesh: "model", Material: "material" };
    const tabKind = kindMap[asset.kind];
    if (!tabKind) return;
    const id = `${tabKind}:${asset.uid}`;
    if (!tabs.some(t => t.id === id)) {
      const prefix = tabKind === "texture" ? "贴图" : tabKind === "model" ? "模型" : "材质";
      tabs.push({ id, kind: tabKind, label: `${prefix}: ${asset.packagePath.split("/").at(-1)}`, uid: asset.uid, packagePath: asset.packagePath });
    }
    activateTab(id);
  }

  function closeTab(id) {
    const idx = tabs.findIndex(t => t.id === id);
    if (idx <= 0) return;
    tabs.splice(idx, 1);
    if (activeId === id) activateTab("scene");
    else renderTabs();
  }

  function activateTab(id) {
    activeId = id;
    const tab = tabs.find(t => t.id === id) || tabs[0];
    renderTabs();
    modelBarEl.hidden = true;
    materialBarEl.hidden = true;
    textureViewEl.hidden = true;
    viewportWrapEl.hidden = false;

    try {
      if (tab.kind === "scene") {
        engine.call("editor_activate_preview", "scene", "", "", "");
      } else if (tab.kind === "texture") {
        viewportWrapEl.hidden = true;
        textureViewEl.hidden = false;
        refreshTextureEditor(tab.uid, 0);
      } else if (tab.kind === "model") {
        refreshModelEditor(tab.uid);
      } else if (tab.kind === "material") {
        refreshMaterialEditor(tab.uid);
      }
    } catch (err) {
      log(`打开标签页失败: ${err.message}`, true);
    }
  }

  function drawTextureCanvas(insp) {
    const w = insp.preview_width, h = insp.preview_height;
    texCanvasEl.width = w;
    texCanvasEl.height = h;
    const ctx = texCanvasEl.getContext("2d");
    const img = ctx.createImageData(w, h);
    const ch = texChannelEl.value;
    const src = insp.preview_rgba;
    for (let i = 0; i < w * h; i++) {
      const r = src[i * 4], g = src[i * 4 + 1], b = src[i * 4 + 2], a = src[i * 4 + 3];
      if (ch === "r") { img.data[i * 4] = r; img.data[i * 4 + 1] = r; img.data[i * 4 + 2] = r; img.data[i * 4 + 3] = 255; }
      else if (ch === "g") { img.data[i * 4] = g; img.data[i * 4 + 1] = g; img.data[i * 4 + 2] = g; img.data[i * 4 + 3] = 255; }
      else if (ch === "b") { img.data[i * 4] = b; img.data[i * 4 + 1] = b; img.data[i * 4 + 2] = b; img.data[i * 4 + 3] = 255; }
      else if (ch === "a") { img.data[i * 4] = a; img.data[i * 4 + 1] = a; img.data[i * 4 + 2] = a; img.data[i * 4 + 3] = 255; }
      else { img.data[i * 4] = r; img.data[i * 4 + 1] = g; img.data[i * 4 + 2] = b; img.data[i * 4 + 3] = a; }
    }
    ctx.putImageData(img, 0, 0);
  }

  function refreshTextureEditor(uid, mipLevel = 0) {
    const platform = texPlatformEl.value || "web";
    engine.call("editor_inspect_texture", uid, platform, mipLevel);
    const insp = JSON.parse(engine.decoder.decode(engine.output()));
    lastTexInspection = insp;
    texTitleEl.textContent = insp.package_path;
    texStatsEl.textContent = `${insp.width}×${insp.height} · ${insp.cooked_format} · ${insp.mip_count} mips · ${(insp.compressed_bytes / 1024).toFixed(1)} KiB`;

    texMipEl.innerHTML = "";
    for (let m = 0; m < insp.mip_count; m++) {
      const opt = document.createElement("option");
      opt.value = String(m);
      opt.textContent = `Mip ${m} (${Math.max(1, insp.width >> m)}×${Math.max(1, insp.height >> m)})`;
      if (m === insp.preview_mip) opt.selected = true;
      texMipEl.appendChild(opt);
    }
    drawTextureCanvas(insp);

    const meta = insp.meta;
    const fmtOpts = selected => FORMATS.map(f => `<option value="${f}"${f === selected ? " selected" : ""}>${f}</option>`).join("");
    texMetaFormEl.innerHTML = `
      <div class="prop-group">
        <h3>通用导入规则 (.meta)</h3>
        <label class="field">色彩空间
          <select id="tm-cs">
            <option value="srgb"${meta.color_space === "srgb" ? " selected" : ""}>sRGB</option>
            <option value="linear"${meta.color_space === "linear" ? " selected" : ""}>Linear</option>
          </select>
        </label>
        <label class="field-row"><span>生成 Mipmap</span><input id="tm-mips" type="checkbox"${meta.generate_mips ? " checked" : ""}></label>
        <label class="field">最大尺寸<input id="tm-max" type="number" min="16" max="8192" step="16" value="${meta.max_size}"></label>
      </div>
      <div class="prop-group">
        <h3>分平台压缩格式</h3>
        <label class="field">PC (DX12/Vulkan)<select id="tm-pc">${fmtOpts(meta.platforms?.pc?.format || "bc7_rgba_unorm_srgb")}</select></label>
        <label class="field">Android (Vulkan)<select id="tm-android">${fmtOpts(meta.platforms?.android?.format || "astc4x4_unorm_srgb")}</select></label>
        <label class="field">Web (WebGPU)<select id="tm-web">${fmtOpts(meta.platforms?.web?.format || "bc3_rgba_unorm_srgb")}</select></label>
        <button class="primary" id="tm-apply">应用并按平台 Lazy Re-cook</button>
      </div>`;
    texMetaFormEl.querySelector("#tm-apply").onclick = () => {
      try {
        const nextMeta = {
          color_space: texMetaFormEl.querySelector("#tm-cs").value,
          generate_mips: texMetaFormEl.querySelector("#tm-mips").checked,
          max_size: Number(texMetaFormEl.querySelector("#tm-max").value) || 2048,
          sampler: meta.sampler,
          platforms: {
            pc: { format: texMetaFormEl.querySelector("#tm-pc").value, max_size: null },
            android: { format: texMetaFormEl.querySelector("#tm-android").value, max_size: null },
            web: { format: texMetaFormEl.querySelector("#tm-web").value, max_size: null },
          },
        };
        engine.input(JSON.stringify(nextMeta));
        engine.call("editor_update_texture_meta", uid, texPlatformEl.value);
        log(`已更新贴图 .meta 并触发 ${texPlatformEl.value} 平台 Lazy Re-cook`);
        refreshTextureEditor(uid, 0);
        onStateChanged(false);
      } catch (err) {
        log(err.message, true);
      }
    };
  }

  texPlatformEl.onchange = () => {
    const tab = tabs.find(t => t.id === activeId);
    if (tab?.kind === "texture") refreshTextureEditor(tab.uid, 0);
  };
  texMipEl.onchange = () => {
    const tab = tabs.find(t => t.id === activeId);
    if (tab?.kind === "texture") refreshTextureEditor(tab.uid, Number(texMipEl.value));
  };
  texChannelEl.onchange = () => {
    if (lastTexInspection) drawTextureCanvas(lastTexInspection);
  };

  function refreshModelEditor(uid, animUid = "") {
    engine.call("editor_inspect_model", uid);
    const info = JSON.parse(engine.decoder.decode(engine.output()));
    engine.call("editor_activate_preview", "model", uid, "", animUid);
    const state = engine.state();
    const materials = (state.assets || []).filter(a => a.kind === "Material");

    modelBarEl.hidden = false;
    modelBarEl.innerHTML = `
      <strong>${info.package_path}</strong>
      <span class="muted">顶点 ${info.vertex_count} · 三角面 ${info.triangle_count} · 子资产 ${info.sub_assets.length}</span>
      <select id="me-anim">
        <option value="">无动画预览</option>
        ${info.animations.map(([name, auid, dur]) => `<option value="${auid}"${auid === animUid ? " selected" : ""}>动画: ${name} (${dur.toFixed(1)}s)</option>`).join("")}
      </select>
      <select id="me-slot-mat">
        <option value="">槽位 0 使用默认材质</option>
        ${materials.map(m => `<option value="${m.uid}"${info.material_slots[0]?.current_material === m.uid ? " selected" : ""}>${m.packagePath}</option>`).join("")}
      </select>
      <button id="me-extract-btn">提取子资产</button>`;
    modelBarEl.querySelector("#me-anim").onchange = ev => refreshModelEditor(uid, ev.target.value);
    modelBarEl.querySelector("#me-slot-mat").onchange = ev => {
      if (!info.material_slots[0]) return;
      try {
        engine.call("editor_override_model_slot", uid, info.material_slots[0].slot_key, ev.target.value);
        log("已重定向模型材质槽并原地热更新");
        refreshModelEditor(uid, animUid);
        onStateChanged(false);
      } catch (err) { log(err.message, true); }
    };
    modelBarEl.querySelector("#me-extract-btn").onclick = () => {
      const target = info.sub_assets.find(s => s.kind === "Material" || s.kind === "AnimationClip");
      if (!target) { log("该模型没有可提取的内嵌材质或动画"); return; }
      try {
        engine.call("editor_extract_model_sub", uid, target.sub_name, "assets/extracted");
        log(`已提取子资产 ${target.sub_name} 到 assets/extracted/`);
        onStateChanged();
      } catch (err) { log(err.message, true); }
    };
  }

  function refreshMaterialEditor(uid) {
    engine.call("editor_get_material", uid);
    const mat = JSON.parse(engine.decoder.decode(engine.output()));
    engine.call("editor_activate_preview", "material", uid, materialShape, "");
    const state = engine.state();
    const textures = (state.assets || []).filter(a => a.kind === "Texture");

    const hexColor = "#" + mat.base_color.slice(0, 3).map(v => Math.round(Math.max(0, Math.min(1, v)) * 255).toString(16).padStart(2, "0")).join("");
    const texSelect = (id, label, cur) => `<label>${label}
      <select id="${id}">
        <option value="">无</option>
        ${textures.map(t => `<option value="${t.uid}"${t.uid === cur ? " selected" : ""}>${t.packagePath}</option>`).join("")}
      </select></label>`;

    materialBarEl.hidden = false;
    materialBarEl.innerHTML = `
      <strong>材质编辑器</strong>
      <button id="mat-shape">${materialShape === "sphere" ? "切换立方体" : "切换球体"}</button>
      <label>颜色<input id="mat-color" type="color" value="${hexColor}"></label>
      <label>金属度<input id="mat-metal" type="range" min="0" max="1" step="0.02" value="${mat.metallic}"></label>
      <label>粗糙度<input id="mat-rough" type="range" min="0.04" max="1" step="0.02" value="${mat.roughness}"></label>
      <label>法线强度<input id="mat-norm" type="range" min="0" max="2" step="0.05" value="${mat.normal_scale}"></label>
      <label>双面<input id="mat-ds" type="checkbox"${mat.double_sided ? " checked" : ""}></label>
      ${texSelect("mat-t-base", "BaseColor", mat.base_color_texture)}
      ${texSelect("mat-t-norm", "Normal", mat.normal_texture)}
      ${texSelect("mat-t-mr", "MR", mat.metallic_roughness_texture)}`;

    const commit = () => {
      const hex = materialBarEl.querySelector("#mat-color").value;
      mat.base_color = [
        parseInt(hex.slice(1, 3), 16) / 255,
        parseInt(hex.slice(3, 5), 16) / 255,
        parseInt(hex.slice(5, 7), 16) / 255,
        1.0,
      ];
      mat.metallic = Number(materialBarEl.querySelector("#mat-metal").value);
      mat.roughness = Number(materialBarEl.querySelector("#mat-rough").value);
      mat.normal_scale = Number(materialBarEl.querySelector("#mat-norm").value);
      mat.double_sided = materialBarEl.querySelector("#mat-ds").checked;
      mat.base_color_texture = materialBarEl.querySelector("#mat-t-base").value || null;
      mat.normal_texture = materialBarEl.querySelector("#mat-t-norm").value || null;
      mat.metallic_roughness_texture = materialBarEl.querySelector("#mat-t-mr").value || null;
      try {
        engine.input(JSON.stringify(mat));
        engine.call("editor_update_material", uid);
        onStateChanged(false);
      } catch (err) { log(err.message, true); }
    };

    materialBarEl.querySelector("#mat-shape").onclick = () => {
      materialShape = materialShape === "sphere" ? "cube" : "sphere";
      refreshMaterialEditor(uid);
    };
    for (const sel of ["#mat-color", "#mat-metal", "#mat-rough", "#mat-norm", "#mat-ds", "#mat-t-base", "#mat-t-norm", "#mat-t-mr"]) {
      materialBarEl.querySelector(sel).oninput = commit;
      materialBarEl.querySelector(sel).onchange = commit;
    }
  }

  renderTabs();
  return { openAssetTab, activateTab, getActiveTab: () => activeId };
}
