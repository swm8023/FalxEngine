import { createHash, randomBytes, timingSafeEqual } from "node:crypto";
import { createConnection, isIP } from "node:net";
import { homedir } from "node:os";
import { join, resolve } from "node:path";

const id = "falx";
const prefix = `/${id}`;
const base = prefix + "/";

function registrationEndpoint() {
  const home = resolve(process.env.FALX_WHEELMAKER_DIR || join(homedir(), ".wheelmaker"));
  if (process.platform !== "win32") return join(home, ".tmp", "ipc", "app-registration.sock");
  const hash = createHash("sha256").update(home.toLowerCase()).digest("hex").slice(0, 24);
  return `\\\\.\\pipe\\wheelmaker-app-registration-${hash}`;
}

function loopbackTarget({ address, port }) {
  if (address === "::" || address === "::1") return `http://[::1]:${port}`;
  if (address === "0.0.0.0") address = "127.0.0.1";
  if (address.startsWith("127.")) return `http://${address}:${port}`;
}

// A registration belongs to one live IPC connection. Hub restarts reset the version.
function register(server, onPublication) {
  const target = loopbackTarget(server.address());
  if (!target) {
    console.warn("Wheelmaker: editor is not listening on loopback, skipping forwarding.");
    return;
  }
  const endpoint = registrationEndpoint();
  let retry;
  let delay = 1000;
  let socket;
  function connect() {
    let version = 0;
    let buffer = "";
    socket = createConnection(endpoint, () => {
      socket.write(JSON.stringify({ operation: "open", requestId: 1, id, target }) + "\n");
    });
    socket.setTimeout(5000, () => socket.destroy());
    socket.setEncoding("utf8");
    socket.on("data", chunk => {
      buffer += chunk;
      try {
        let end;
        while ((end = buffer.indexOf("\n")) >= 0) {
          const line = buffer.slice(0, end);
          buffer = buffer.slice(end + 1);
          if (Buffer.byteLength(line) >= 8192) throw new Error("oversized Hub message");
          const { type, requestId, code, error, registration: r } = JSON.parse(line);
          if (code) throw new Error(`${code}: ${error}`);
          const validType = version ? type === "state" : type === "response" && requestId === 1;
          if (!validType || r?.id !== id || r.target !== target || !Number.isSafeInteger(r.version) || r.version < 1) {
            throw new Error("invalid Hub registration response");
          }
          if (r.version <= version) continue;
          version = r.version;
          socket.setTimeout(0);
          delay = 1000;
          if (r.error) console.warn("Wheelmaker:", r.error);
          onPublication(r.state === "ready" ? new URL(r.publicUrl) : null);
        }
        if (Buffer.byteLength(buffer) >= 8192) throw new Error("oversized Hub message");
      } catch (error) {
        socket.destroy(error);
      }
    });
    socket.on("error", error => {
      if (!["ENOENT", "ECONNREFUSED"].includes(error.code)) console.warn("Wheelmaker:", error.message);
    });
    socket.on("close", () => {
      onPublication(null);
      if (!server.listening) return;
      retry = setTimeout(connect, delay);
      delay = Math.min(delay * 2, 30000);
    });
  }
  server.once("close", () => {
    clearTimeout(retry);
    socket.destroy();
  });
  connect();
}

export function wheelmaker() {
  const password = process.env.FALX_WHEELMAKER_PASSWORD || randomBytes(18).toString("base64url");
  const expected = Buffer.from("Basic " + Buffer.from(`falx:${password}`).toString("base64"));
  return {
    name: "falx-wheelmaker",
    config: () => ({ base }),
    configureServer({ httpServer, config, middlewares }) {
      const { allowedHosts, proxy, host } = config.server;
      const backend = Object.keys(proxy).map(pattern => new RegExp(pattern));
      let gateway;
      httpServer.once("listening", () => {
        register(httpServer, url => {
          gateway = null;
          if (!url) return;
          if (url.protocol !== "https:" || url.pathname !== base) throw new Error("unexpected Gateway URL");
          gateway = url;
          if (allowedHosts !== true && !allowedHosts.includes(url.hostname)) allowedHosts.push(url.hostname);
          console.log(`Wheelmaker ready: ${url.href} (user: falx)`);
          if (!process.env.FALX_WHEELMAKER_PASSWORD) console.log(`Wheelmaker password: ${password}`);
        });
      });

      // Gateway preserves Host and the entire path. Never trust forwarded headers
      // or let a gateway request fall through to the unauthenticated local API.
      function route(req) {
        const authority = req.headers.host?.toLowerCase();
        const prefixed = req.url.startsWith(base);
        if (gateway && authority === gateway.host) {
          if (!prefixed || (req.headers.origin && req.headers.origin !== gateway.origin)) return 403;
          const auth = Buffer.from(req.headers.authorization || "");
          if (auth.length !== expected.length || !timingSafeEqual(auth, expected)) return 401;
          delete req.headers.authorization;
          delete req.headers.cookie;
        } else {
          const name = authority?.replace(/:\d+$/, "").replace(/^\[|\]$/g, "");
          if (!name || !(isIP(name) || name === "localhost" || name === host)) return 403;
        }
        // Vite proxies run before its base middleware. Only the Rust routes need
        // stripping here. Local root requests keep their original browser URL.
        const path = prefixed ? req.url.slice(prefix.length) : req.url;
        req.url = backend.some(re => re.test(path)) ? path : prefix + path;
        return 0;
      }

      middlewares.use((req, res, next) => {
        if (req.url === prefix || req.url.startsWith(prefix + "?")) {
          res.writeHead(308, { Location: base + req.url.slice(prefix.length) }).end();
          return;
        }
        const status = route(req);
        if (!status) return next();
        if (status === 401) res.setHeader("WWW-Authenticate", 'Basic realm="Falx Editor", charset="UTF-8"');
        res.writeHead(status).end();
      });
      // Upgrades bypass Connect. Check before both Vite HMR and the profiler proxy.
      httpServer.prependListener("upgrade", (req, socket) => {
        const status = route(req);
        if (!status) return;
        req.url = "/"; // No subsequent upgrade handler may match this request.
        socket.end(`HTTP/1.1 ${status} Access denied\r\nConnection: close\r\n\r\n`);
      });
    },
  };
}
