export function createContentBrowser({
  foldersEl,
  assetsEl,
  searchEl,
  filterEl,
  importBtn,
  importInput,
  newMatBtn,
  newSceneBtn,
  engine,
  onSelectAsset,
  onOpenAsset,
  onPlaceMesh,
  onStateChanged,
  log,
}) {
  let currentFolder = "/assets";
  let selectedUid = null;

  function render(state) {
    const allAssets = (state.assets || []).filter(a => !a.builtin);
    const folderSet = new Set(["/assets"]);
    for (const a of allAssets) {
      if (a.subName) continue;
      const parts = a.packagePath.split("/").slice(1, -1);
      let acc = "";
      for (const p of parts) {
        acc += "/" + p;
        folderSet.add(acc);
      }
    }
    const folders = Array.from(folderSet).sort();
    if (!folderSet.has(currentFolder)) currentFolder = "/assets";

    foldersEl.innerHTML = "";
    for (const f of folders) {
      const el = document.createElement("div");
      el.className = "folder-item" + (f === currentFolder ? " active" : "");
      const depth = f.split("/").length - 2;
      el.style.paddingLeft = (6 + depth * 12) + "px";
      el.textContent = f === "/assets" ? "assets" : f.split("/").at(-1);
      el.dataset.folder = f;
      el.onclick = () => { currentFolder = f; render(state); };
      foldersEl.appendChild(el);
    }

    const q = (searchEl.value || "").trim().toLowerCase();
    const kindFilter = filterEl.value || "all";
    const visible = allAssets.filter(a => {
      if (kindFilter !== "all" && a.kind !== kindFilter) return false;
      if (q) return a.packagePath.toLowerCase().includes(q) || a.uid.includes(q);
      if (currentFolder === "/assets") return true;
      return a.packagePath.startsWith(currentFolder + "/");
    });

    assetsEl.innerHTML = "";
    for (const a of visible) {
      const card = document.createElement("div");
      card.className = "asset-card" + (a.uid === selectedUid ? " selected" : "");
      card.draggable = true;
      card.dataset.uid = a.uid;
      card.dataset.kind = a.kind;
      card.dataset.packagePath = a.packagePath;
      const shortName = a.packagePath.split("/").at(-1);
      card.innerHTML = `<span class="kind-tag">${a.kind}${a.subName ? " · sub" : ""}</span><span class="asset-name"></span><span class="asset-path"></span>`;
      card.querySelector(".asset-name").textContent = shortName;
      card.querySelector(".asset-path").textContent = a.packagePath;

      card.onclick = () => {
        selectedUid = a.uid;
        onSelectAsset(a);
        render(state);
      };
      card.ondblclick = () => {
        selectedUid = a.uid;
        onOpenAsset(a);
      };
      card.ondragstart = ev => {
        ev.dataTransfer.setData("application/x-falx-asset", JSON.stringify({ uid: a.uid, kind: a.kind, packagePath: a.packagePath }));
      };
      assetsEl.appendChild(card);
    }
  }

  async function importFiles(fileList) {
    const relFolder = currentFolder.replace(/^\//, "");
    for (const file of fileList) {
      try {
        const buf = new Uint8Array(await file.arrayBuffer());
        engine.input(buf);
        engine.call("editor_import_asset", relFolder, file.name);
        const uid = engine.decoder.decode(engine.output());
        log(`已导入资产 ${file.name} (${uid.slice(0, 8)}…)`);
      } catch (err) {
        log(`导入失败 ${file.name}: ${err.message}`, true);
      }
    }
    onStateChanged();
  }

  searchEl.oninput = () => onStateChanged(false);
  filterEl.onchange = () => onStateChanged(false);
  importBtn.onclick = () => importInput.click();
  importInput.onchange = async () => {
    if (importInput.files?.length) await importFiles(importInput.files);
    importInput.value = "";
  };
  assetsEl.ondragover = ev => { ev.preventDefault(); assetsEl.classList.add("drag-over"); };
  assetsEl.ondragleave = () => assetsEl.classList.remove("drag-over");
  assetsEl.ondrop = async ev => {
    ev.preventDefault();
    assetsEl.classList.remove("drag-over");
    if (ev.dataTransfer?.files?.length) await importFiles(ev.dataTransfer.files);
  };

  newMatBtn.onclick = () => {
    const name = prompt("新建材质名称", "new_material");
    if (!name) return;
    try {
      engine.call("editor_create_material", currentFolder.replace(/^\//, ""), name);
      const uid = engine.decoder.decode(engine.output());
      log(`已创建材质 ${name} (${uid.slice(0, 8)}…)`);
      onStateChanged();
    } catch (err) {
      log(err.message, true);
    }
  };

  newSceneBtn.onclick = () => {
    const name = prompt("新建场景名称", "level_02");
    if (!name) return;
    try {
      engine.call("editor_create_scene", currentFolder.replace(/^\//, ""), name);
      log(`已创建场景 ${name}`);
      onStateChanged();
    } catch (err) {
      log(err.message, true);
    }
  };

  return {
    render,
    getSelectedUid: () => selectedUid,
    clearSelection: () => { selectedUid = null; },
    placeMesh: uid => onPlaceMesh(uid),
  };
}
