import { createEngine, orbitControls } from "./engine.js";
import { HttpFileSystem, LocalFileSystem, MAX_READ } from "./file-system.js";
import { download } from "./zip.js";
const $ = selector => document.querySelector(selector);
const logs = $("#logs"), loading = $("#loading");
let engine, controls, state, selected = 1, storage = null, version = null, busy = false, revision = 0;
function log(message, error = false) {
  const line = document.createElement("div"); line.className = "log" + (error ? " error" : "");
  const time = document.createElement("time"); time.textContent = new Date().toLocaleTimeString();
  line.append(time, document.createTextNode(message)); logs.append(line);
  while (logs.children.length > 64) logs.firstChild.remove();
  logs.scrollTop = logs.scrollHeight; $("#status").textContent = message;
}
function refresh(resetCamera = false) {
  state = engine.state();
  $("#project-name").textContent = state.name;
  $("#saved-state").textContent = state.dirty ? "未保存" : "已保存";
  document.title = (state.dirty ? "● " : "") + state.name + " · Falx Editor";
  $("#object-count").textContent = state.objects.length;
  $("#undo").disabled = !state.undo; $("#redo").disabled = !state.redo;
  if (!state.objects.some(object => object.id === selected)) selected = state.objects[0]?.id ?? null;
  const list = $("#objects"); list.replaceChildren();
  for (const object of state.objects) {
    const button = document.createElement("button");
    button.className = "object" + (object.id === selected ? " selected" : "");
    button.setAttribute("role", "option"); button.setAttribute("aria-selected", String(object.id === selected));
    button.dataset.id = object.id;
    const icon = document.createElement("span"); icon.className = "object-icon"; icon.textContent = object.primitive === 0 ? "◇" : "▱";
    button.append(icon, document.createTextNode(object.name));
    button.onclick = () => { selected = object.id; refresh(); };
    list.append(button);
  }
  const object = state.objects.find(object => object.id === selected);
  $("#properties").hidden = !object; $("#empty-selection").hidden = Boolean(object); $("#delete-object").disabled = !object;
  if (object) {
    $("#selection-name").textContent = object.name;
    for (const [prefix, values] of [["p", object.position], ["r", object.rotation.map(v => v * 180 / Math.PI)], ["s", object.scale]]) {
      values.forEach((value, index) => $("#" + prefix + "xyz"[index]).value = Number(value.toFixed(3)));
    }
    $("#material-color").value = "#" + object.color.slice(0, 3).map(v => Math.round(v * 255).toString(16).padStart(2, "0")).join("");
  }
  $("#camera-info").textContent = "Eye  " + state.eye.map(v => v.toFixed(2)).join("  ") + "\nLook " + state.lookAt.map(v => v.toFixed(2)).join("  ");
  if (resetCamera) controls?.reset(state.eye, state.lookAt);
}
function edit(name, ...args) {
  try { engine.call(name, ...args); revision++; refresh(); }
  catch (error) { log(error.message, true); refresh(); }
}
async function operation(work) {
  if (!engine || busy) return;
  busy = true;
  document.querySelectorAll("header button").forEach(button => button.disabled = true);
  try { await work(); } catch (error) { if (error.name !== "AbortError") log(error.message, true); }
  finally { busy = false; document.querySelectorAll("header button").forEach(button => button.disabled = false); }
}
function discardAllowed() { return !state.dirty || confirm("当前工程有未保存修改，继续打开其他工程？"); }
function sourceBytes() { engine.call("editor_save_bytes"); return engine.output(); }
function openSource(bytes, nextStorage, metadata, label, expectedRevision) {
  if (revision !== expectedRevision) throw new Error("读取期间场景发生变化，请重新打开工程");
  engine.input(bytes); engine.call("editor_open");
  revision++; storage = nextStorage; version = metadata?.version ?? null;
  $("#storage-name").textContent = label; refresh(true); log("已打开工程 · " + state.name);
}
$("#new-project").onclick = () => { if (engine) $("#new-dialog").showModal(); };
$("#new-dialog").addEventListener("close", () => {
  if ($("#new-dialog").returnValue !== "create" || !discardAllowed()) return;
  operation(async () => {
    engine.input($("#new-name").value); engine.call("editor_new"); revision++;
    storage = null; version = null; $("#storage-name").textContent = "浏览器内存"; refresh(true); log("已创建工程 · " + state.name);
  });
});
$("#open-file").onclick = () => { if (engine && discardAllowed()) $("#project-file").click(); };
$("#project-file").onchange = event => operation(async () => {
  const file = event.target.files[0]; if (!file) return;
  if (file.size > MAX_READ) throw new Error("工程文件超过首版读取上限");
  const before = revision;
  openSource(new Uint8Array(await file.arrayBuffer()), null, null, file.name, before);
  event.target.value = "";
});
$("#open-directory").onclick = () => operation(async () => {
  if (!discardAllowed()) return;
  if (!globalThis.showDirectoryPicker) throw new Error("当前浏览器不支持目录访问，可以使用打开文件和下载工程");
  const directory = await showDirectoryPicker({ mode: "readwrite" });
  const nextStorage = new LocalFileSystem(directory), before = revision;
  const metadata = await nextStorage.metadata("project.falx");
  if (metadata.length > MAX_READ) throw new Error("工程文件过大");
  const bytes = await nextStorage.readRange("project.falx", 0, metadata.length);
  openSource(bytes, nextStorage, metadata, directory.name, before);
});
$("#http-open").onclick = () => { if (engine) $("#http-dialog").showModal(); };
$("#http-dialog").addEventListener("close", () => {
  if ($("#http-dialog").returnValue !== "open") return;
  operation(async () => {
    if (!discardAllowed()) return;
    const nextStorage = new HttpFileSystem($("#http-url").value, {
      writable: $("#http-writable").checked,
      credentials: $("#http-credentials").checked ? "include" : "same-origin",
    });
    const before = revision, metadata = await nextStorage.metadata("project.falx");
    if (metadata.length > MAX_READ) throw new Error("工程文件过大");
    const bytes = await nextStorage.readRange("project.falx", 0, metadata.length);
    openSource(bytes, nextStorage, metadata, nextStorage.base.href, before);
  });
});
$("#save-project").onclick = () => operation(async () => {
  let destination = storage;
  if (!destination) {
    if (!globalThis.showDirectoryPicker) throw new Error("当前浏览器不支持目录写入，请使用下载工程");
    destination = new LocalFileSystem(await showDirectoryPicker({ mode: "readwrite" }));
  }
  const bytes = sourceBytes();
  await destination.write("project.falx", bytes, version);
  const metadata = await destination.metadata("project.falx");
  engine.input(bytes); engine.call("editor_ack_save");
  storage = destination; version = metadata.version;
  $("#storage-name").textContent = destination.directory?.name || destination.base.href;
  refresh(); log("工程已写入 · " + state.name);
});
$("#download-project").onclick = () => operation(async () => {
  download(sourceBytes(), "project.falx");
  log("已生成工程下载 · project.falx");
});
function exportGame(target) {
  return operation(async () => {
    const snapshot = sourceBytes();
    const name = state.name.replace(/[^\p{L}\p{N}_-]/gu, "_") || "Game";
    const response = await fetch(new URL("api/export/" + target, location.href), {
      method: "POST",
      headers: { "Content-Type": "application/octet-stream" },
      body: snapshot,
    });
    if (!response.ok) throw new Error(await response.text() || "导出失败 · HTTP " + response.status);
    const suffix = target === "android" ? ".apk" : ".zip";
    download(new Uint8Array(await response.arrayBuffer()), name + "-" + target + suffix, response.headers.get("Content-Type"));
    const message = {
      android: "APK 已导出 · 可安装到 ARM64 Android 设备",
      dx12: "DX12 包已导出 · 解压后启动 FalxGame.exe",
      vulkan: "Vulkan 包已导出 · 解压后启动 FalxGame.exe",
      web: "Web 包已导出 · 解压后部署到静态服务器",
    };
    log(message[target]);
  });
}
$("#export-web").onclick = () => exportGame("web");
$("#export-dx12").onclick = () => exportGame("dx12");
$("#export-vulkan").onclick = () => exportGame("vulkan");
$("#export-android").onclick = () => exportGame("android");
$("#add-cube").onclick = () => edit("editor_add", 0);
$("#add-plane").onclick = () => edit("editor_add", 1);
$("#delete-object").onclick = () => { if (selected !== null) edit("editor_delete", selected); };
$("#undo").onclick = () => { edit("editor_undo"); controls.reset(state.eye, state.lookAt); };
$("#redo").onclick = () => { edit("editor_redo"); controls.reset(state.eye, state.lookAt); };
for (const input of document.querySelectorAll(".triple input")) input.onchange = () => {
  const values = ["px", "py", "pz", "rx", "ry", "rz", "sx", "sy", "sz"].map(id => Number($("#" + id).value));
  values.splice(3, 3, ...values.slice(3, 6).map(v => v * Math.PI / 180));
  edit("editor_transform", selected, ...values);
};
$("#material-color").onchange = event => {
  const value = event.target.value;
  edit("editor_color", selected, ...[1, 3, 5].map(start => parseInt(value.slice(start, start + 2), 16) / 255));
};
$("#clear-log").onclick = () => logs.replaceChildren();
addEventListener("beforeunload", event => { if (state?.dirty) { event.preventDefault(); event.returnValue = ""; } });
try {
  engine = await createEngine($("#viewport"), "./editor-runtime.js", log);
  engine.input("MyGame"); engine.call("editor_new");
  controls = orbitControls($("#viewport"), engine, () => edit("editor_commit_camera"));
  refresh(true);
  loading.hidden = true;
  log("WebGPU 已就绪 · 工程可在当前浏览器编辑和导出");
  let previous = engine.exports.engine_frames();
  setInterval(() => { const current = engine.exports.engine_frames(); $("#frame-stats").textContent = "WebGPU · " + (current - previous) + " fps"; previous = current; }, 1000);
} catch (error) {
  loading.textContent = error.message; log(error.message, true);
  document.querySelectorAll("button").forEach(button => button.disabled = true);
}
