import assert from "node:assert/strict";
import test from "node:test";
import { gameplayLoader } from "../../../../launchers/web/host/gameplay.js";
import { fetchRootDocument, baseHashes, startPlaySession } from "./projectRequests.ts";

test("startup reads only the editor scene before device initialization resolves", async t => {
  const info = {
    protocol: 2, project_id: "example", revision: "r1",
    entry_scene: "game", editor_startup_scene: "editor",
  };
  const requested = [];
  let retry = true;
  t.mock.method(globalThis, "fetch", async (url, options) => {
    assert.equal(options.cache, "no-store");
    requested.push(url);
    if (url.endsWith("/bootstrap")) return Response.json(info);
    if (retry) {
      retry = false;
      return new Response("connection dropped", { status: 503 });
    }
    return Response.json({
      project_id: "example", revision: "r1", files: {"editor.scene.toml":"scene"},
      registry: {}, file_hashes: {},
    });
  });
  const stages = [];
  const pending = fetchRootDocument(undefined, stage => stages.push(stage));
  assert.equal((await pending).files["editor.scene.toml"], "scene");
  assert.equal(requested.length, 3);
  assert.equal(requested[0], "/api/project/bootstrap");
  assert.match(requested[1], /document\?uid=editor&root=1&revision=r1/);
  assert.equal(requested[1], requested[2]);
  assert.ok(stages.some(s => s.includes("场景")));
});

test("Map startup requests settings without naming a model or opening the source scene", async t => {
  const requested = [];
  const info = { protocol: 2, project_id: "demo", revision: "r1", entry_scene: "game" };
  t.mock.method(globalThis, "fetch", async url => {
    requested.push(url);
    return Response.json(url.endsWith("/bootstrap") ? info : { ...info, files: {} });
  });
  await fetchRootDocument(undefined, undefined, true);
  assert.deepEqual(requested, ["/api/project/bootstrap", "/api/project/document?root=1&revision=r1"]);
});

test("a missing startup document never silently opens the game entry", async t => {
  const urls = [];
  t.mock.method(globalThis, "fetch", async url => {
    urls.push(url);
    return url.endsWith("/bootstrap")
      ? Response.json({ protocol: 2, project_id: "example", revision: "r1", editor_startup_scene: "editor", entry_scene: "game" })
      : new Response("missing", { status: 404 });
  });
  await assert.rejects(fetchRootDocument(), /启动场景 editor.*404/);
  assert.equal(urls.length, 2);
  assert.match(urls[1], /uid=editor/);
});

test("a project switch between the summary and document invalidates the open", async t => {
  t.mock.method(globalThis, "fetch", async url => Response.json(
    url.endsWith("/bootstrap")
      ? { protocol: 2, project_id: "a", revision: "r1", entry_scene: "default" }
      : { project_id: "b", revision: "r1" }
  ));
  await assert.rejects(fetchRootDocument(), /工程身份或版本已改变/);
});

test("partial save transmits versions for submitted existing paths only", () => {
  const all = {a:"1", b:"2", other:"3"};
  assert.deepEqual(baseHashes(all, ["a","new"], ["b"]), {a:"1", b:"2"});
  assert.deepEqual(baseHashes(all, ["new"], []), {});
});

test("a late module cannot start a canceled Play or replace the next session", async t => {
  const index = { project_id: "p", revision: "v1", scenes: { "/assets/a":"first" }, ui_layouts: {} };
  t.mock.method(globalThis, "fetch", async () => Response.json(index));
  const wait = Promise.withResolvers();
  const downloading = Promise.withResolvers();
  const calls = [];
  let input;
  const engine = {
    projectId: "p",
    loadGameplay: async (revision, signal) => {
      if (revision === "v1") {
        downloading.resolve(signal);
        await wait.promise;
      }
    },
    input: json => { input = JSON.parse(json); },
    call: name => calls.push([name, input.revision]),
  };
  const cancel = new AbortController();
  const first = startPlaySession(engine, cancel.signal);
  const signal = await downloading.promise;
  cancel.abort();
  assert.ok(signal.aborted);
  index.revision = "v2";
  await startPlaySession(engine, new AbortController().signal);
  wait.resolve();
  await assert.rejects(first, { name: "AbortError" });
  assert.deepEqual(calls, [["editor_play_start", "v2"]]);
});

test("a canceled browser module never selects a stale gameplay factory", async t => {
  const pending = Promise.withResolvers();
  t.mock.method(WebAssembly, "compile", () => pending.promise);
  const selected = [];
  const install = gameplayLoader({
    falx_gameplay_abi: () => 1,
    falx_gameplay_select: slot => selected.push(slot),
  }, {});
  const cancel = new AbortController();
  const first = install(new Uint8Array(64), 1, "prior", cancel.signal);
  cancel.abort();
  await install(new Uint8Array(), 1, "current");
  pending.resolve({});
  await assert.rejects(first, { name: "AbortError" });
  assert.deepEqual(selected, [0]);
});
