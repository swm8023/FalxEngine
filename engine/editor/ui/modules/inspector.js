export function renderInspector({
  containerEl,
  deleteBtn,
  state,
  selectedEntityId,
  selectedAsset,
  engine,
  onOpenAsset,
  onPlaceMesh,
  onStateChanged,
  log,
}) {
  const entities = state.scene?.entities || [];
  const entity = entities.find(e => e.id === selectedEntityId);
  const assets = state.assets || [];

  if (entity) {
    deleteBtn.disabled = false;
    const materials = assets.filter(a => a.kind === "Material");
    const ibls = assets.filter(a => a.kind === "Ibl");
    const anims = assets.filter(a => a.kind === "AnimationClip");
    const deg = r => Number(((r * 180) / Math.PI).toFixed(1));
    const rad = d => (Number(d) * Math.PI) / 180;

    let html = `
      <div class="prop-group">
        <h3>节点</h3>
        <label class="field">名称<input id="ins-name" value="${escapeAttr(entity.name)}"></label>
        <label class="field">父节点
          <select id="ins-parent">
            <option value="0">(根节点)</option>
            ${entities.filter(o => o.id !== entity.id).map(o => `<option value="${o.id}"${entity.parent === o.id ? " selected" : ""}>${escapeHtml(o.name)}</option>`).join("")}
          </select>
        </label>
        <label class="field-row"><span>可见性</span><input id="ins-visible" type="checkbox"${entity.visible ? " checked" : ""}></label>
      </div>
      <div class="prop-group">
        <h3>Transform</h3>
        <div class="triple">
          <label>Pos X<input id="px" type="number" step="0.1" value="${entity.position[0]}"></label>
          <label>Pos Y<input id="py" type="number" step="0.1" value="${entity.position[1]}"></label>
          <label>Pos Z<input id="pz" type="number" step="0.1" value="${entity.position[2]}"></label>
        </div>
        <div class="triple">
          <label>Rot X°<input id="rx" type="number" step="5" value="${deg(entity.rotation[0])}"></label>
          <label>Rot Y°<input id="ry" type="number" step="5" value="${deg(entity.rotation[1])}"></label>
          <label>Rot Z°<input id="rz" type="number" step="5" value="${deg(entity.rotation[2])}"></label>
        </div>
        <div class="triple">
          <label>Scale X<input id="sx" type="number" step="0.1" value="${entity.scale[0]}"></label>
          <label>Scale Y<input id="sy" type="number" step="0.1" value="${entity.scale[1]}"></label>
          <label>Scale Z<input id="sz" type="number" step="0.1" value="${entity.scale[2]}"></label>
        </div>
      </div>`;

    if (entity.mesh_renderer) {
      const mr = entity.mesh_renderer;
      const curMat = mr.materials?.[0] || "";
      html += `
        <div class="prop-group">
          <h3>MeshRenderer</h3>
          <div class="muted">Mesh UID: ${mr.mesh.slice(0, 12)}…</div>
          <label class="field">材质槽 0
            <select id="ins-mat0">
              <option value="">使用模型默认材质</option>
              ${materials.map(m => `<option value="${m.uid}"${m.uid === curMat ? " selected" : ""}>${escapeHtml(m.packagePath)}</option>`).join("")}
            </select>
          </label>
          <label class="field-row"><span>投射阴影</span><input id="ins-cast" type="checkbox"${mr.cast_shadow ? " checked" : ""}></label>
          <label class="field-row"><span>接收阴影</span><input id="ins-recv" type="checkbox"${mr.receive_shadow ? " checked" : ""}></label>
        </div>`;
    }

    if (entity.light) {
      const l = entity.light;
      html += `
        <div class="prop-group">
          <h3>Light (${l.kind})</h3>
          <label class="field">强度<input id="ins-lint" type="number" step="0.2" min="0" value="${l.intensity}"></label>
          <label class="field">范围<input id="ins-lrange" type="number" step="1" min="0.5" value="${l.range}"></label>
          <label class="field-row"><span>投射阴影</span><input id="ins-lshad" type="checkbox"${l.cast_shadow ? " checked" : ""}></label>
        </div>`;
    }

    if (entity.environment) {
      const env = entity.environment;
      html += `
        <div class="prop-group">
          <h3>Environment & IBL</h3>
          <label class="field">HDRI / IBL 资产
            <select id="ins-ibl">
              <option value="">无 (仅环境光)</option>
              ${ibls.map(i => `<option value="${i.uid}"${i.uid === env.ibl ? " selected" : ""}>${escapeHtml(i.packagePath)}</option>`).join("")}
            </select>
          </label>
          <label class="field">IBL 强度<input id="ins-iblint" type="number" step="0.1" min="0" value="${env.ibl_intensity}"></label>
          <label class="field">天空盒亮度<input id="ins-skyint" type="number" step="0.1" min="0" value="${env.skybox_intensity}"></label>
        </div>`;
    }

    html += `
      <div class="prop-group">
        <h3>Transform Animator</h3>
        <label class="field">动画片段
          <select id="ins-anim">
            <option value="">无</option>
            ${anims.map(a => `<option value="${a.uid}"${a.uid === entity.animator?.clip ? " selected" : ""}>${escapeHtml(a.packagePath)}</option>`).join("")}
          </select>
        </label>
      </div>`;

    containerEl.innerHTML = html;

    containerEl.querySelector("#ins-name").onchange = ev => {
      try { engine.call("editor_rename_entity", entity.id, ev.target.value); onStateChanged(); }
      catch (err) { log(err.message, true); }
    };
    containerEl.querySelector("#ins-parent").onchange = ev => {
      try { engine.call("editor_reparent_entity", entity.id, Number(ev.target.value)); onStateChanged(); }
      catch (err) { log(err.message, true); }
    };
    containerEl.querySelector("#ins-visible").onchange = ev => {
      try { engine.call("editor_set_visibility", entity.id, ev.target.checked); onStateChanged(); }
      catch (err) { log(err.message, true); }
    };
    const commitTransform = () => {
      const n = id => Number(containerEl.querySelector("#" + id).value);
      try {
        engine.call("editor_transform", entity.id, n("px"), n("py"), n("pz"), rad(n("rx")), rad(n("ry")), rad(n("rz")), n("sx"), n("sy"), n("sz"));
        onStateChanged();
      } catch (err) { log(err.message, true); }
    };
    for (const id of ["px", "py", "pz", "rx", "ry", "rz", "sx", "sy", "sz"]) {
      containerEl.querySelector("#" + id).onchange = commitTransform;
    }

    if (entity.mesh_renderer) {
      containerEl.querySelector("#ins-mat0").onchange = ev => {
        try { engine.call("editor_set_entity_material", entity.id, 0, ev.target.value); onStateChanged(); }
        catch (err) { log(err.message, true); }
      };
      const commitShad = () => {
        try {
          engine.call("editor_set_entity_shadows", entity.id, containerEl.querySelector("#ins-cast").checked, containerEl.querySelector("#ins-recv").checked);
          onStateChanged();
        } catch (err) { log(err.message, true); }
      };
      containerEl.querySelector("#ins-cast").onchange = commitShad;
      containerEl.querySelector("#ins-recv").onchange = commitShad;
    }

    if (entity.light) {
      const commitLight = () => {
        const next = {
          ...entity.light,
          intensity: Number(containerEl.querySelector("#ins-lint").value),
          range: Number(containerEl.querySelector("#ins-lrange").value),
          cast_shadow: containerEl.querySelector("#ins-lshad").checked,
        };
        try { engine.input(JSON.stringify(next)); engine.call("editor_set_entity_light", entity.id); onStateChanged(); }
        catch (err) { log(err.message, true); }
      };
      for (const id of ["ins-lint", "ins-lrange", "ins-lshad"]) containerEl.querySelector("#" + id).onchange = commitLight;
    }

    if (entity.environment) {
      const commitEnv = () => {
        const next = {
          ...entity.environment,
          ibl: containerEl.querySelector("#ins-ibl").value || null,
          ibl_intensity: Number(containerEl.querySelector("#ins-iblint").value),
          skybox_intensity: Number(containerEl.querySelector("#ins-skyint").value),
        };
        try { engine.input(JSON.stringify(next)); engine.call("editor_set_entity_environment", entity.id); onStateChanged(); }
        catch (err) { log(err.message, true); }
      };
      for (const id of ["ins-ibl", "ins-iblint", "ins-skyint"]) containerEl.querySelector("#" + id).onchange = commitEnv;
    }

    containerEl.querySelector("#ins-anim").onchange = ev => {
      const clip = ev.target.value;
      try {
        engine.input(clip ? JSON.stringify({ clip, speed: 1.0, playing: true, looping: true }) : "");
        engine.call("editor_set_entity_animator", entity.id);
        onStateChanged();
      } catch (err) { log(err.message, true); }
    };
    return;
  }

  deleteBtn.disabled = true;
  if (selectedAsset) {
    containerEl.innerHTML = `
      <div class="prop-group">
        <h3>资产信息</h3>
        <div><strong>${escapeHtml(selectedAsset.packagePath)}</strong></div>
        <div class="muted">类型: ${selectedAsset.kind}</div>
        <div class="muted">UID: ${selectedAsset.uid}</div>
        <div class="muted">源文件: ${escapeHtml(selectedAsset.sourceFile)}</div>
        <div class="muted">伴生 .meta: ${selectedAsset.hasMeta ? "有" : "无 (原生 TOML)"}</div>
        <div style="display:flex;gap:6px;flex-wrap:wrap;margin-top:6px;">
          <button class="primary" id="ins-open-asset">打开编辑器</button>
          ${selectedAsset.kind === "Mesh" ? '<button id="ins-place-mesh">放入场景</button>' : ""}
          ${!selectedAsset.builtin && !selectedAsset.subName ? '<button id="ins-move-asset">移动/重命名</button><button class="danger" id="ins-del-asset">删除资产</button>' : ""}
        </div>
      </div>`;
    containerEl.querySelector("#ins-open-asset").onclick = () => onOpenAsset(selectedAsset);
    const placeBtn = containerEl.querySelector("#ins-place-mesh");
    if (placeBtn) placeBtn.onclick = () => onPlaceMesh(selectedAsset.uid);
    const moveBtn = containerEl.querySelector("#ins-move-asset");
    if (moveBtn) moveBtn.onclick = () => {
      const next = prompt("输入新的工程相对路径 (assets/...)", selectedAsset.sourceFile);
      if (!next || next === selectedAsset.sourceFile) return;
      try {
        engine.call("editor_move_asset", selectedAsset.uid, next);
        const newPkg = engine.decoder.decode(engine.output());
        log(`已移动资产至 ${newPkg}（UID 引用保持不断链）`);
        onStateChanged();
      } catch (err) { log(err.message, true); }
    };
    const delBtn = containerEl.querySelector("#ins-del-asset");
    if (delBtn) delBtn.onclick = () => {
      try {
        engine.call("editor_delete_asset", selectedAsset.uid, false);
        const refs = JSON.parse(engine.decoder.decode(engine.output()));
        if (refs.length) {
          if (!confirm(`该资产被 ${refs.join(", ")} 引用，确认强制删除？`)) return;
          engine.call("editor_delete_asset", selectedAsset.uid, true);
        }
        log(`已删除资产 ${selectedAsset.packagePath}`);
        onStateChanged();
      } catch (err) { log(err.message, true); }
    };
    return;
  }

  containerEl.innerHTML = `<div id="empty-selection">选择场景节点或资产以查看与编辑属性</div>`;
}

function escapeHtml(s) {
  return String(s).replace(/&/g, "&amp;").replace(/</g, "&lt;").replace(/>/g, "&gt;");
}
function escapeAttr(s) {
  return escapeHtml(s).replace(/"/g, "&quot;");
}
