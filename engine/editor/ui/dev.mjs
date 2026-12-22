import { createServer } from "vite";
import { wheelmaker } from "./wheelmaker.mjs";

// The CLI owns the only writer. Also handle EOF in CI, where Vite skips it.
process.stdin.once("end", () => process.exit(0));
process.stdin.resume();

const port = Number(process.argv[2]);
const host = process.argv[3] || "0.0.0.0";

const server = await createServer({
  configFile: "engine/editor/ui/vite.config.ts",
  plugins: process.env.FALX_WHEELMAKER === "0" ? [] : [wheelmaker()],
  server: { host, port, strictPort: true },
});
await server.listen(port);
// Keep the existing local entry point, including for the Windows WebView.
const rootUrl = url => new URL("/", url).href;
const localUrl = rootUrl(server.resolvedUrls?.local?.[0] || `http://127.0.0.1:${server.httpServer.address().port}/`);
const netUrls = (server.resolvedUrls?.network || []).map(rootUrl);
const suffix = netUrls.length ? ` (network: ${netUrls.join(", ")})` : "";
console.log(`Falx Editor (Vite HMR) at ${localUrl}${suffix}`);
