import { strict as assert } from "node:assert";
import { createHash } from "node:crypto";
import { once } from "node:events";
import { readFile } from "node:fs/promises";
import { createServer } from "node:http";
import test from "node:test";
import { chromium } from "playwright";

test("Web cloud cache isolates projects, repairs corrupt records and discards cancelled reads", async t => {
  let requests = 0, fail = false, stall = false;
  const path = ".falx/cache/web/a1000001-0000-4000-8000-000000000001.fcook";
  const server = createServer(async (req, res) => {
    if (req.url === "/") return res.end("<html></html>");
    if (req.url === "/" + path) {
      requests++;
      if (stall) return;
      const bytes = Buffer.from([requests]);
      res.writeHead(200, {
        "Content-Length": bytes.length,
        ETag: fail ? '"broken"' : '"' + createHash("sha256").update(bytes).digest("hex") + '"',
      });
      return res.end(bytes);
    }
    if (["/file-system.js", "/download.js", "/cloud-cache.js", "/zstd-pool.js"].includes(req.url)) {
      res.setHeader("Content-Type", "text/javascript");
      return res.end(await readFile(new URL("../launchers/web/host" + req.url, import.meta.url)));
    }
    res.writeHead(404).end();
  });
  server.listen(0, "127.0.0.1");
  await once(server, "listening");
  t.after(() => { server.closeAllConnections(); server.close(); });
  const browser = await chromium.launch({ channel: process.env.FALX_BROWSER_CHANNEL || "msedge", headless: true });
  t.after(() => browser.close());
  const page = await browser.newPage();
  await page.goto("http://127.0.0.1:" + server.address().port);
  await page.evaluate(async path => {
    const { CloudFileSystem } = await import("./cloud-cache.js");
    window.read = async namespace => {
      const fs = new CloudFileSystem("./", namespace.repeat(64));
      window.controller = new AbortController();
      return (await fs.readAll(path, controller.signal))[0];
    };
  }, path);
  const load = key => page.evaluate(k => window.read(k), key);
  assert.equal(await load("a"), 1);
  assert.equal(await load("a"), 1);
  assert.equal(requests, 1);
  assert.equal(await load("b"), 2);
  await page.evaluate(path => new Promise((resolve, reject) => {
    const req = indexedDB.open("falx-cloud-v1");
    req.onsuccess = () => {
      const tx = req.result.transaction("assets", "readwrite");
      tx.objectStore("assets").put({bytes: new Uint8Array([1]), length: 1, digest: "bad"}, "a".repeat(64) + "/" + path);
      tx.oncomplete = resolve;
      tx.onabort = reject;
    };
    req.onerror = reject;
  }), path);
  fail = true;
  await assert.rejects(load("a"), /校验/);
  assert.equal(requests, 4);
  fail = false;
  assert.equal(await load("a"), 5);
  assert.equal(await load("a"), 5);
  stall = true;
  const request = once(server, "request");
  const cancelled = assert.rejects(load("c"), /AbortError|aborted/);
  await request;
  await page.evaluate(() => window.controller.abort());
  await cancelled;
  stall = false;
  assert.equal(await load("c"), 7);
  assert.equal(requests, 7);
});
