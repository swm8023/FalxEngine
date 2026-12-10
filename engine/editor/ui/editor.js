import { createEngine, orbitControls } from "./engine.js";
import { download } from "./zip.js";
import { ProjectStorage } from "./modules/storage.js";
import { createContentBrowser } from "./modules/content-browser.js";
import { createAssetTabs } from "./modules/asset-tabs.js";
import { renderInspector } from "./modules/inspector.js";

const $ = id => document.getElementById(id);
const statusEl = $("status"), logsEl = $("logs"), canvas = $("viewport");

function log(message, isError = false) {
  statusEl.textContent = message;
  const line = document.createElement("div");
  if (isError) line.className = "log-err";
  line.textContent = `[${new Date().toLocaleTimeString()}] ${message}`;
  logsEl.appendChild(line);
  logsEl.scrollTop = logsEl.scrollHeight;
}

let engine, storage, browser, tabs;
let selectedEntityId = null;
let selectedAsset = null;

function renderHierarchy(state) {
  const list = $("objects");
  const sceneSelect = $("scene-select");
  const scenes = (state.assets || []).filter(a => a.kind === "Scene" && !a.builtin);
  sceneSelect.innerHTML = scenes
    .map(s => `<option value="${s.uid}"${s.uid === state.activeScene ? " selected" : ""}>${s.packagePath.split("/").at(-1)}</option>`)
    .join("");

  const entities = state.scene?.entities || [];
  const childrenByParent = new Map();
  for (const e of entities) {
    const key = e.parent || 0;
    if (!childrenByParent.has(key)) childrenByParent.set(key, []);
    childrenByParent.get(key).push(e);
  }

  list.innerHTML = "";
  function renderNode(e, depth) {
    const row = document.createElement("div");
    row.className = "tree-row" + (e.id === selectedEntityId ? " selected" : "");
    row.style.paddingLeft = (6 + depth * 14) + "px";
    row.dataset.id = String(e.id);
    row.draggable = true;
    const tag = e.light ? "Light" : e.camera ? "Cam" : e.environment ? "Env" : e.mesh_renderer ? "Mesh" : "Node";
    row.innerHTML = `<button class="vis-btn" title="切换显隐">${e.visible ? "👁" : "·"}</button><span class="row-name"></span><span class="badge">${tag}</span>`;
    row.querySelector(".row-name").textContent = e.name;
    row.querySelector(".vis-btn").onclick = ev => {
      ev.stopPropagation();
      try { engine.call("editor_set_visibility", e.id, !e.visible); refresh(); }
      catch (err) { log(err.message, true); }
    };
    row.onclick = () => {
      selectedEntityId = e.id;
      selectedAsset = null;
      browser.clearSelection();
      refresh(false);
    };
    row.ondragstart = ev => ev.dataTransfer.setData("application/x-falx-entity", String(e.id));
    row.ondragover = ev => ev.preventDefault();
    row.ondrop = ev => {
      ev.preventDefault();
      const draggedId = Number(ev.dataTransfer.getData("application/x-falx-entity"));
      if (draggedId && draggedId !== e.id) {
        try { engine.call("editor_reparent_entity", draggedId, e.id); refresh(); }
        catch (err) { log(err.message, true); }
      }
      const assetRaw = ev.dataTransfer.getData("application/x-falx-asset");
      if (assetRaw) {
        const asset = JSON.parse(assetRaw);
        if (asset.kind === "Mesh") {
          try { engine.call("editor_add_entity", "mesh", e.id, asset.uid); refresh(); }
          catch (err) { log(err.message, true); }
        } else if (asset.kind === "Material" && e.mesh_renderer) {
          try { engine.call("editor_set_entity_material", e.id, 0, asset.uid); refresh(); }
          catch (err) { log(err.message, true); }
        }
      }
    };
    list.appendChild(row);
    for (const child of childrenByParent.get(e.id) || []) renderNode(child, depth + 1);
  }
  for (const root of childrenByParent.get(0) || []) renderNode(root, 0);
}

function refresh(updateTabs = true) {
  const state = engine.state();
  $("project-name").textContent = state.name;
  $("saved-state").textContent = state.dirty ? "未保存" : "已保存";
  $("storage-name").textContent = storage.label;
  $("undo").disabled = !state.undo;
  $("redo").disabled = !state.redo;
  renderHierarchy(state);
  browser.render(state);
  renderInspector({
    containerEl: $("inspector-body"),
    deleteBtn: $("delete-object"),
    state,
    selectedEntityId,
    selectedAsset,
    engine,
    onOpenAsset: a => tabs.openAssetTab(a),
    onPlaceMesh: uid => {
      try { engine.call("editor_add_entity", "mesh", 0, uid); refresh(); }
      catch (err) { log(err.message, true); }
    },
    onStateChanged: u => refresh(u),
    log,
  });
  if (updateTabs && tabs.getActiveTab() === "scene") {
    // Main scene already synced by Wasm service.
  }
}

async function exportTarget(target, ext) {
  try {
    log(`正在导出 ${target.toUpperCase()}…`);
    engine.call("editor_zip_bytes");
    const zipBytes = engine.output();
    const response = await fetch(`/api/export/${target}`, {
      method: "POST",
      headers: { "Content-Type": "application/zip" },
      body: zipBytes,
    });
    if (!response.ok) throw new Error(await response.text() || `导出失败 HTTP ${response.status}`);
    const blob = await response.blob();
    const name = (engine.state().name || "game").replace(/[^\w.-]+/g, "_");
    download(blob, `${name}-${target}.${ext}`, blob.type || "application/octet-stream");
    log(`导出 ${target.toUpperCase()} 完成`);
  } catch (err) {
    log(`导出失败: ${err.message}`, true);
  }
}

async function boot() {
  try {
    engine = await createEngine(canvas, "./editor-runtime.js", log);
    await engine.loadEditorShaders("./shaders.fshader");
    $("loading").hidden = true;
    $("frame-stats").textContent = canvas.dataset.backend || "WebGPU";
    storage = new ProjectStorage(engine, log);
    tabs = createAssetTabs({
      tabsEl: $("editor-tabs"),
      viewportWrapEl: $("viewport-3d-wrap"),
      textureViewEl: $("texture-editor-view"),
      texTitleEl: $("tex-title"),
      texPlatformEl: $("tex-platform"),
      texChannelEl: $("tex-channel"),
      texMipEl: $("tex-mip"),
      texStatsEl: $("tex-stats"),
      texCanvasEl: $("tex-canvas"),
      texMetaFormEl: $("tex-meta-form"),
      modelBarEl: $("model-editor-bar"),
      materialBarEl: $("material-editor-bar"),
      engine,
      onStateChanged: u => refresh(u),
      log,
    });
    browser = createContentBrowser({
      foldersEl: $("cb-folders"),
      assetsEl: $("cb-assets"),
      searchEl: $("cb-search"),
      filterEl: $("cb-filter"),
      importBtn: $("cb-import"),
      importInput: $("asset-import-input"),
      newMatBtn: $("cb-new-material"),
      newSceneBtn: $("cb-new-scene"),
      engine,
      onSelectAsset: a => { selectedAsset = a; selectedEntityId = null; refresh(false); },
      onOpenAsset: a => tabs.openAssetTab(a),
      onPlaceMesh: uid => { engine.call("editor_add_entity", "mesh", 0, uid); refresh(); },
      onStateChanged: u => refresh(u),
      log,
    });

    engine.input("MyGame");
    engine.call("editor_new");
    orbitControls(canvas, engine, () => {
      if (tabs.getActiveTab() === "scene") {
        try { engine.call("editor_commit_camera"); refresh(false); } catch {}
      }
    });

    // Bottom dock switcher
    document.querySelectorAll(".dock-tab").forEach(btn => {
      btn.onclick = () => {
        document.querySelectorAll(".dock-tab").forEach(b => b.classList.remove("active"));
        btn.classList.add("active");
        const isBrowser = btn.dataset.dock === "browser";
        $("content-browser").hidden = !isBrowser;
        $("cb-actions").hidden = !isBrowser;
        $("console-panel").hidden = isBrowser;
        $("clear-log").hidden = isBrowser;
      };
    });
    $("clear-log").onclick = () => { logsEl.innerHTML = ""; };

    // Scene toolbar actions
    $("scene-select").onchange = ev => {
      try { engine.call("editor_switch_scene", ev.target.value); selectedEntityId = null; refresh(); }
      catch (err) { log(err.message, true); }
    };
    const addBind = (id, kind) => {
      $(id).onclick = () => {
        try { engine.call("editor_add_entity", kind, selectedEntityId || 0, ""); refresh(); }
        catch (err) { log(err.message, true); }
      };
    };
    addBind("add-cube", "cube");
    addBind("add-sphere", "sphere");
    addBind("add-plane", "plane");
    addBind("add-dir-light", "directional_light");
    addBind("add-point-light", "point_light");
    addBind("add-empty", "empty");

    $("delete-object").onclick = () => {
      if (!selectedEntityId) return;
      try { engine.call("editor_delete_entity", selectedEntityId); selectedEntityId = null; refresh(); }
      catch (err) { log(err.message, true); }
    };
    $("undo").onclick = () => { try { engine.call("editor_undo"); refresh(); } catch (err) { log(err.message, true); } };
    $("redo").onclick = () => { try { engine.call("editor_redo"); refresh(); } catch (err) { log(err.message, true); } };

    // Project persistence buttons
    const newDialog = $("new-dialog");
    $("new-project").onclick = () => newDialog.showModal();
    newDialog.onclose = () => {
      if (newDialog.returnValue !== "create") return;
      engine.input($("new-name").value || "MyGame");
      engine.call("editor_new");
      storage.fs = null;
      storage.kind = "memory";
      storage.label = "OPFS / 内存";
      selectedEntityId = null;
      selectedAsset = null;
      tabs.activateTab("scene");
      refresh();
      log("已新建目录工程");
    };

    $("open-directory").onclick = async () => {
      try {
        if (!window.showDirectoryPicker) throw new Error("当前浏览器不支持 File System Access API");
        const dir = await window.showDirectoryPicker({ mode: "readwrite" });
        await storage.openLocalDirectory(dir);
        selectedEntityId = null;
        selectedAsset = null;
        tabs.activateTab("scene");
        refresh();
        log(`已打开本地目录工程 ${dir.name}`);
      } catch (err) {
        if (err.name !== "AbortError") log(err.message, true);
      }
    };

    $("open-zip").onclick = () => $("project-zip-input").click();
    $("project-zip-input").onchange = async () => {
      const file = $("project-zip-input").files?.[0];
      if (!file) return;
      try {
        await storage.openZip(await file.arrayBuffer(), file.name);
        selectedEntityId = null;
        selectedAsset = null;
        tabs.activateTab("scene");
        refresh();
        log(`已导入工程归档 ${file.name}`);
      } catch (err) { log(err.message, true); }
      $("project-zip-input").value = "";
    };

    const httpDialog = $("http-dialog");
    $("http-open").onclick = () => httpDialog.showModal();
    httpDialog.onclose = async () => {
      if (httpDialog.returnValue !== "open") return;
      try {
        await storage.openHttpDirectory($("http-url").value, {
          writable: $("http-writable").checked,
          credentials: $("http-credentials").checked ? "include" : "same-origin",
        });
        selectedEntityId = null;
        selectedAsset = null;
        tabs.activateTab("scene");
        refresh();
        log("已打开 HTTP 目录工程");
      } catch (err) { log(err.message, true); }
    };

    $("save-project").onclick = async () => {
      try {
        await storage.save(window.showDirectoryPicker ? () => window.showDirectoryPicker({ mode: "readwrite" }) : null);
        refresh(false);
        log("工程已保存");
      } catch (err) {
        if (err.name !== "AbortError") log(err.message, true);
      }
    };
    $("download-zip").onclick = () => {
      try { storage.downloadZip(); log("已下载工程 ZIP 归档"); }
      catch (err) { log(err.message, true); }
    };

    $("export-web").onclick = () => exportTarget("web", "zip");
    $("export-dx12").onclick = () => exportTarget("dx12", "zip");
    $("export-vulkan").onclick = () => exportTarget("vulkan", "zip");
    $("export-android").onclick = () => exportTarget("android", "apk");

    refresh();
    log("FalxEditor 就绪");
  } catch (err) {
    $("loading").textContent = "初始化失败: " + err.message;
    log("初始化失败: " + err.message, true);
  }
}

boot();
