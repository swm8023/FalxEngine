import { createServer } from "vite";

// The CLI owns the only writer. Also handle EOF in CI, where Vite skips it.
process.stdin.once("end", () => process.exit(0));
process.stdin.resume();

const port = Number(process.argv[2]);
const host = process.argv[3] || "0.0.0.0";

const server = await createServer({
  configFile: "engine/editor/ui/vite.config.ts",
  server: { host, port, strictPort: true },
});
await server.listen();
const localUrl = server.resolvedUrls?.local?.[0] || `http://127.0.0.1:${port}/`;
const netUrls = server.resolvedUrls?.network || [];
const suffix = netUrls.length ? ` (network: ${netUrls.join(", ")})` : "";
console.log(`Falx Editor (Vite HMR) at ${localUrl}${suffix}`);
