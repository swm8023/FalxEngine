import test from "node:test";
import assert from "node:assert/strict";
import { spawn } from "node:child_process";
import { createHash } from "node:crypto";
import { once } from "node:events";
import { mkdir, mkdtemp, rm } from "node:fs/promises";
import http from "node:http";
import net from "node:net";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { createInterface } from "node:readline";

const gateway = "apps.example.test";
const password = "test-only-password";
const authorization = "Basic " + Buffer.from("falx:" + password).toString("base64");

async function start(t, { disabled = false, generatedPassword = false } = {}) {
  // Use a private Hub endpoint even on machines running a real Wheelmaker Hub.
  const home = await mkdtemp(join(tmpdir(), "falx-hub-"));
  const ipc = join(home, ".tmp", "ipc");
  await mkdir(ipc, { recursive: true });
  const hash = createHash("sha256").update(home.toLowerCase()).digest("hex").slice(0, 24);
  const endpoint = process.platform === "win32"
    ? `\\\\.\\pipe\\wheelmaker-app-registration-${hash}` : join(ipc, "app-registration.sock");
  const hub = net.createServer();
  let connections = 0;
  hub.on("connection", () => { connections++; });
  if (disabled) {
    hub.listen(endpoint);
    await once(hub, "listening");
  }
  const backend = http.createServer((req, res) => {
    res.end(JSON.stringify({ url: req.url, method: req.method, host: req.headers.host,
      origin: req.headers.origin, auth: req.headers.authorization }));
  });
  backend.on("upgrade", (req, socket) => {
    socket.end("HTTP/1.1 200 OK\r\nConnection: close\r\n\r\n" + req.url);
  });
  backend.listen(0, "127.0.0.1");
  await once(backend, "listening");
  const env = { ...process.env, FALX_EDITOR_API: "http://127.0.0.1:" + backend.address().port,
    FALX_WHEELMAKER_DIR: home, FALX_WHEELMAKER_PASSWORD: generatedPassword ? "" : password };
  if (disabled) env.FALX_WHEELMAKER = "0";
  else delete env.FALX_WHEELMAKER;
  const child = spawn(process.execPath, ["engine/editor/ui/dev.mjs", "0", "127.0.0.1"], { windowsHide: true, env });
  t.after(async () => {
    if (child.exitCode === null) child.kill();
    backend.close();
    hub.close();
    await rm(home, { recursive: true, force: true });
  });
  let errors = "";
  child.stderr.on("data", chunk => { errors += chunk; });
  const output = createInterface({ input: child.stdout })[Symbol.asyncIterator]();
  async function waitFor(pattern) {
    while (true) {
      const { value, done } = await output.next();
      assert.ok(!done, "Editor exited: " + errors);
      const match = value.match(pattern);
      if (match) return match;
    }
  }
  const [, port] = await waitFor(/Falx Editor .*http:\/\/127\.0\.0\.1:(\d+)/);
  const target = "http://127.0.0.1:" + port;
  assert.ok(Number(port) > 0);
  assert.match(await (await fetch(target)).text(), /Falx Editor/);
  assert.equal((await (await fetch(target + "/api/project/bootstrap")).json()).url, "/api/project/bootstrap");

  async function open() {
    const pending = once(hub, "connection", { signal: AbortSignal.timeout(5000) });
    if (!hub.listening) hub.listen(endpoint);
    const [socket] = await pending;
    const [line] = await once(createInterface({ input: socket }), "line");
    assert.deepEqual(JSON.parse(line), { operation: "open", id: "falx", requestId: 1, target });
    return socket;
  }
  async function register() {
    const socket = await open();
    const registration = { id: "falx", target, version: 1, state: "pending" };
    socket.write(JSON.stringify({ type: "response", requestId: 1, registration }) + "\n");
    const state = (version, status) => JSON.stringify({ type: "state", registration: {
      ...registration, version, state: status, publicUrl: `https://${gateway}/falx/`,
    } }) + "\n";
    socket.write(state(3, "ready") + state(2, "pending"));
    await waitFor(/https:\/\/apps\.example\.test\/falx\//);
    return socket;
  }
  function request(path, headers = {}, method = "GET") {
    return new Promise((resolve, reject) => {
      const req = http.request(target + path, { method, headers: { host: gateway, ...headers } }, res => {
        let body = "";
        res.on("data", chunk => { body += chunk; });
        res.on("end", () => resolve({ status: res.statusCode, headers: res.headers, body }));
      });
      req.on("error", reject);
      req.end();
    });
  }
  return { child, open, register, request, waitFor, connections: () => connections };
}

test("editor registers its listening port, reconnects after Hub loss and releases on CLI EOF", { timeout: 20000 }, async t => {
  const { child, register, request, waitFor } = await start(t, { generatedPassword: true });
  const first = await register();
  const [, secret] = await waitFor(/Wheelmaker password: (\S+)/);
  first.destroy();
  const second = await register();
  const auth = "Basic " + Buffer.from("falx:" + secret).toString("base64");
  assert.equal((await request("/falx/", { authorization: auth })).status, 200);
  const closed = once(second, "end");
  child.stdin.end();
  await closed;
});

test("a registration conflict does not publish the editor or stop the local server", { timeout: 15000 }, async t => {
  const { open, request, register } = await start(t);
  const first = await open();
  first.end(JSON.stringify({ type: "response", requestId: 1, code: "conflict", error: "already registered" }) + "\n");
  assert.equal((await request("/falx/", { authorization })).status, 403);
  await register();
  assert.equal((await request("/falx/", { authorization })).status, 200);
});

test("FALX_WHEELMAKER=0 leaves an available Hub untouched", { timeout: 10000 }, async t => {
  const { child, connections } = await start(t, { disabled: true });
  child.stdin.end();
  await once(child, "exit");
  assert.equal(connections(), 0);
});

test("gateway protects HTTP and WebSocket routes and preserves the prefix in the browser", { timeout: 15000 }, async t => {
  const { register, request } = await start(t);
  await register();
  const upgrade = { Connection: "Upgrade", Upgrade: "websocket" };
  const origin = "https://" + gateway;
  assert.equal((await request("/falx?mock=1")).headers.location, "/falx/?mock=1");
  for (const path of ["/falx/", "/falx/api/project/archive.zip", "/falx/@vite/client"]) {
    assert.equal((await request(path)).status, 401);
  }
  assert.equal((await request("/falx/api/project/files", { authorization: "Basic bad" }, "PUT")).status, 401);
  assert.equal((await request("/falx/api/project/files", { authorization, origin: "https://other.example.test" }, "PUT")).status, 403);
  assert.equal((await request("/api/project/bootstrap", { authorization })).status, 403);
  assert.equal((await request("/falx/", { host: "other.example.test", authorization })).status, 403);
  const page = await request("/falx/", { authorization });
  assert.equal(page.status, 200);
  assert.match(page.body, /src="\/falx\/@vite\/client"/);
  assert.match(page.body, /src="\/falx\/src\/main.tsx"/);
  assert.match((await request("/falx/src/main.tsx", { authorization })).body, /\/falx\//);
  for (const path of ["/engine.js", "/editor-runtime_bg.wasm", "/.falx/cache/web/a.fcook",
    "/.falx/thumbnails/a.png?v=123", "/api/project/bootstrap", "/api/project/files"]) {
    const method = path.endsWith("files") ? "PUT" : "GET";
    const result = await request("/falx" + path, { authorization, origin }, method);
    assert.deepEqual(JSON.parse(result.body), { url: path, method, host: gateway, origin });
  }
  assert.equal((await request("/falx/api/profiler/ws", upgrade)).status, 401);
  assert.equal((await request("/falx/", { ...upgrade, "Sec-WebSocket-Protocol": "vite-hmr" })).status, 401);
  assert.equal((await request("/falx/api/profiler/ws", { ...upgrade, authorization, origin })).body, "/api/profiler/ws");
});
