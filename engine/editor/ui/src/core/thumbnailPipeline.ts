import type { EngineBridge } from "./engineBridge";
import type { AssetRecord, MaterialData, ResourceKind, ThumbnailIndexMap } from "./types";

export interface ThumbnailResult {
  url: string;
  source: "cache" | "generated" | "vector";
  cachePath?: string;
}

export interface ThumbnailGenerator {
  kind: ResourceKind;
  persistPng: boolean;
  generate: (asset: AssetRecord, bridge: EngineBridge) => Promise<Blob | string>;
}

const MAX_CONCURRENCY = 3;
const MAX_LRU = 256;

function canvasToPngBlob(canvas: HTMLCanvasElement): Promise<Blob> {
  return new Promise((resolve, reject) => {
    canvas.toBlob((blob) => {
      if (blob) resolve(blob);
      else reject(new Error("canvas toBlob failed"));
    }, "image/png");
  });
}

function vectorSvgDataUrl(kind: ResourceKind): string {
  let svg = "";
  if (kind === "Mesh") {
    svg = `<svg viewBox="0 0 120 120" width="120" height="120" xmlns="http://www.w3.org/2000/svg">
      <defs><linearGradient id="gM" x1="0" y1="0" x2="1" y2="1"><stop offset="0%" stop-color="#1e293b"/><stop offset="100%" stop-color="#0f141c"/></linearGradient></defs>
      <rect width="120" height="120" fill="url(#gM)"/>
      <g stroke="#38bdf8" stroke-width="1.6" fill="rgba(56,189,248,0.12)" stroke-linejoin="round">
        <polygon points="60,22 92,40 92,78 60,96 28,78 28,40"/>
        <polyline points="28,40 60,58 92,40" fill="none"/>
        <line x1="60" y1="58" x2="60" y2="96"/>
      </g></svg>`;
  } else if (kind === "Scene") {
    svg = `<svg viewBox="0 0 120 120" width="120" height="120" xmlns="http://www.w3.org/2000/svg">
      <defs><linearGradient id="gS" x1="0" y1="0" x2="0" y2="1"><stop offset="0%" stop-color="#1b2638"/><stop offset="100%" stop-color="#10141c"/></linearGradient></defs>
      <rect width="120" height="120" fill="url(#gS)"/>
      <path d="M16 86 L46 44 L66 70 L80 54 L104 86 Z" fill="rgba(96,165,250,0.22)" stroke="#60a5fa" stroke-width="1.8" stroke-linejoin="round"/>
      <circle cx="84" cy="34" r="9" fill="rgba(250,204,21,0.28)" stroke="#facc15" stroke-width="1.6"/>
    </svg>`;
  } else if (kind === "AnimationClip") {
    svg = `<svg viewBox="0 0 120 120" width="120" height="120" xmlns="http://www.w3.org/2000/svg">
      <rect width="120" height="120" fill="#171622"/>
      <path d="M20 78 C38 78 40 34 60 34 C80 34 82 78 100 78" fill="none" stroke="#f472b6" stroke-width="2.2"/>
      <circle cx="20" cy="78" r="4" fill="#f472b6"/>
      <circle cx="60" cy="34" r="4" fill="#fff" stroke="#f472b6" stroke-width="2"/>
      <circle cx="100" cy="78" r="4" fill="#f472b6"/>
    </svg>`;
  } else if (kind === "ShaderLibrary") {
    svg = `<svg viewBox="0 0 120 120" width="120" height="120" xmlns="http://www.w3.org/2000/svg">
      <defs><linearGradient id="gSh" x1="0" y1="0" x2="1" y2="1"><stop offset="0%" stop-color="#2b1d14"/><stop offset="100%" stop-color="#12141a"/></linearGradient></defs>
      <rect width="120" height="120" fill="url(#gSh)"/>
      <polygon points="60,22 92,42 92,78 60,98 28,78 28,42" fill="rgba(251,146,60,0.14)" stroke="#fb923c" stroke-width="1.8"/>
      <path d="M44 52 L36 60 L44 68 M76 52 L84 60 L76 68 M64 46 L56 74" fill="none" stroke="#fdba74" stroke-width="2.2" stroke-linecap="round" stroke-linejoin="round"/>
    </svg>`;
  } else if (kind === "Material") {
    svg = `<svg viewBox="0 0 120 120" width="120" height="120" xmlns="http://www.w3.org/2000/svg">
      <defs>
        <radialGradient id="gMat" cx="38%" cy="34%" r="58%">
          <stop offset="0%" stop-color="#ddd6fe"/>
          <stop offset="45%" stop-color="#8b5cf6"/>
          <stop offset="100%" stop-color="#1e1b4b"/>
        </radialGradient>
      </defs>
      <rect width="120" height="120" fill="#14161e"/>
      <ellipse cx="60" cy="96" rx="28" ry="6" fill="rgba(0,0,0,0.45)"/>
      <circle cx="60" cy="56" r="34" fill="url(#gMat)" stroke="rgba(167,139,250,0.5)" stroke-width="1.5"/>
    </svg>`;
  } else {
    svg = `<svg viewBox="0 0 120 120" width="120" height="120" xmlns="http://www.w3.org/2000/svg">
      <rect width="120" height="120" fill="#151921"/>
      <rect x="34" y="28" width="52" height="64" rx="5" fill="rgba(148,163,184,0.12)" stroke="#94a3b8" stroke-width="1.6"/>
    </svg>`;
  }
  return "data:image/svg+xml;charset=utf-8," + encodeURIComponent(svg);
}

/** Lightweight Radiance .hdr (RGBE + RLE) decoder -> tone-mapped 128x128 Canvas PNG */
function decodeRadianceHdrToCanvas(bytes: Uint8Array): HTMLCanvasElement | null {
  try {
    let pos = 0;
    const readLine = (): string => {
      const start = pos;
      while (pos < bytes.length && bytes[pos] !== 0x0a) pos++;
      const line = new TextDecoder().decode(bytes.subarray(start, pos)).replace(/\r$/, "");
      if (pos < bytes.length && bytes[pos] === 0x0a) pos++;
      return line;
    };
    const sig = readLine();
    if (!sig.startsWith("#?")) return null;
    while (pos < bytes.length) {
      const line = readLine();
      if (line === "") break;
    }
    const resLine = readLine();
    const match = /-Y\s+(\d+)\s+\+X\s+(\d+)/.exec(resLine);
    if (!match) return null;
    const height = Number(match[1]);
    const width = Number(match[2]);
    if (!width || !height || width > 8192 || height > 8192) return null;

    const rgbe = new Uint8Array(width * height * 4);
    for (let y = 0; y < height; y++) {
      const rowOffset = y * width * 4;
      if (
        pos + 4 <= bytes.length &&
        bytes[pos] === 2 &&
        bytes[pos + 1] === 2 &&
        ((bytes[pos + 2] << 8) | bytes[pos + 3]) === width
      ) {
        pos += 4;
        for (let ch = 0; ch < 4; ch++) {
          let x = 0;
          while (x < width && pos < bytes.length) {
            const count = bytes[pos++];
            if (count > 128) {
              const run = count - 128;
              const val = bytes[pos++];
              for (let k = 0; k < run && x < width; k++, x++) {
                rgbe[rowOffset + x * 4 + ch] = val;
              }
            } else {
              for (let k = 0; k < count && x < width && pos < bytes.length; k++, x++) {
                rgbe[rowOffset + x * 4 + ch] = bytes[pos++];
              }
            }
          }
        }
      } else {
        const len = Math.min(width * 4, bytes.length - pos);
        rgbe.set(bytes.subarray(pos, pos + len), rowOffset);
        pos += len;
      }
    }

    const outSize = 128;
    const canvas = document.createElement("canvas");
    canvas.width = outSize;
    canvas.height = outSize;
    const ctx = canvas.getContext("2d")!;
    const img = ctx.createImageData(outSize, outSize);
    for (let dy = 0; dy < outSize; dy++) {
      const sy = Math.min(height - 1, Math.floor((dy / outSize) * height));
      for (let dx = 0; dx < outSize; dx++) {
        const sx = Math.min(width - 1, Math.floor((dx / outSize) * width));
        const si = (sy * width + sx) * 4;
        const e = rgbe[si + 3];
        let r = 0, g = 0, b = 0;
        if (e > 0) {
          const scale = Math.pow(2, e - 136);
          r = rgbe[si] * scale;
          g = rgbe[si + 1] * scale;
          b = rgbe[si + 2] * scale;
        }
        // Reinhard tone-map + sRGB gamma
        const tm = (v: number) => Math.pow(v / (1 + v), 1 / 2.2);
        const di = (dy * outSize + dx) * 4;
        img.data[di] = Math.min(255, Math.round(tm(r) * 255));
        img.data[di + 1] = Math.min(255, Math.round(tm(g) * 255));
        img.data[di + 2] = Math.min(255, Math.round(tm(b) * 255));
        img.data[di + 3] = 255;
      }
    }
    ctx.putImageData(img, 0, 0);
    return canvas;
  } catch {
    return null;
  }
}

function renderFallbackHdriCanvas(): HTMLCanvasElement {
  const c = document.createElement("canvas");
  c.width = 128;
  c.height = 128;
  const ctx = c.getContext("2d")!;
  const g = ctx.createLinearGradient(0, 0, 0, 128);
  g.addColorStop(0, "#1c2b48");
  g.addColorStop(0.45, "#51709c");
  g.addColorStop(0.54, "#f3c68f");
  g.addColorStop(0.6, "#3e3b3a");
  g.addColorStop(1, "#181a1f");
  ctx.fillStyle = g;
  ctx.fillRect(0, 0, 128, 128);
  const sun = ctx.createRadialGradient(40, 44, 2, 40, 44, 26);
  sun.addColorStop(0, "rgba(255,248,225,1)");
  sun.addColorStop(1, "rgba(255,214,150,0)");
  ctx.fillStyle = sun;
  ctx.fillRect(0, 0, 128, 128);
  return c;
}

function renderPbrMaterialSphereCanvas(mat: MaterialData, albedoImg?: ImageData | null): HTMLCanvasElement {
  const s = 128;
  const c = document.createElement("canvas");
  c.width = s;
  c.height = s;
  const ctx = c.getContext("2d")!;

  const bg = ctx.createRadialGradient(s * 0.5, s * 0.35, 8, s * 0.5, s * 0.5, s * 0.72);
  bg.addColorStop(0, "#262c36");
  bg.addColorStop(1, "#101318");
  ctx.fillStyle = bg;
  ctx.fillRect(0, 0, s, s);

  ctx.fillStyle = "rgba(0,0,0,0.45)";
  ctx.beginPath();
  ctx.ellipse(s * 0.5, s * 0.85, s * 0.28, s * 0.06, 0, 0, Math.PI * 2);
  ctx.fill();

  const br0 = Math.max(0, Math.min(1, mat.base_color[0])) * 255;
  const bg0 = Math.max(0, Math.min(1, mat.base_color[1])) * 255;
  const bb0 = Math.max(0, Math.min(1, mat.base_color[2])) * 255;
  const er = Math.max(0, Math.min(1, mat.emissive_factor?.[0] ?? 0)) * 255;
  const eg = Math.max(0, Math.min(1, mat.emissive_factor?.[1] ?? 0)) * 255;
  const eb = Math.max(0, Math.min(1, mat.emissive_factor?.[2] ?? 0)) * 255;
  const metal = Math.max(0, Math.min(1, mat.metallic ?? 0));
  const rough = Math.max(0.05, Math.min(1, mat.roughness ?? 0.5));

  const img = ctx.getImageData(0, 0, s, s);
  const d = img.data;
  const cx = s * 0.5;
  const cy = s * 0.47;
  const R = s * 0.35;
  const lx = -0.45, ly = -0.58, lz = 0.68;
  const rx = 0.65, ry = 0.3, rz = 0.5;
  const shininess = Math.pow(2, (1 - rough) * 8 + 1.5);

  for (let y = 0; y < s; y++) {
    for (let x = 0; x < s; x++) {
      const dx = (x - cx) / R;
      const dy = (y - cy) / R;
      const r2 = dx * dx + dy * dy;
      if (r2 > 1) continue;
      const dz = Math.sqrt(1 - r2);
      const edgeAlpha = r2 > 0.94 ? Math.max(0, (1 - r2) / 0.06) : 1;

      let br = br0, bgc = bg0, bb = bb0;
      if (albedoImg) {
        const u = 0.5 + Math.atan2(dx, dz) / (2 * Math.PI);
        const v = 0.5 - Math.asin(Math.max(-1, Math.min(1, dy))) / Math.PI;
        const tx = Math.min(albedoImg.width - 1, Math.max(0, Math.floor(u * albedoImg.width)));
        const ty = Math.min(albedoImg.height - 1, Math.max(0, Math.floor(v * albedoImg.height)));
        const ti = (ty * albedoImg.width + tx) * 4;
        br = (br * albedoImg.data[ti]) / 255;
        bgc = (bgc * albedoImg.data[ti + 1]) / 255;
        bb = (bb * albedoImg.data[ti + 2]) / 255;
      }

      const ndotl = Math.max(0, dx * lx + dy * ly + dz * lz);
      const rim = Math.pow(1 - dz, 2.6) * Math.max(0.2, dx * rx + dy * ry + dz * rz);
      const hx = lx, hy = ly, hz = lz + 1;
      const hl = Math.hypot(hx, hy, hz);
      const ndoth = Math.max(0, (dx * hx + dy * hy + dz * hz) / hl);
      const spec = Math.pow(ndoth, shininess) * (0.25 + (1 - rough) * 1.35);

      const envBand = 0.25 + 0.55 * Math.max(0, -dy * 0.8 + 0.35) + 0.2 * Math.sin(dx * 3.1);
      const diffFactor = (1 - metal * 0.82) * (0.22 + ndotl * 0.88);
      const specR = (255 * (1 - metal) + br * metal) * (spec + metal * envBand * (1 - rough * 0.65) * 0.72);
      const specG = (255 * (1 - metal) + bgc * metal) * (spec + metal * envBand * (1 - rough * 0.65) * 0.72);
      const specB = (255 * (1 - metal) + bb * metal) * (spec + metal * envBand * (1 - rough * 0.65) * 0.72);

      const idx = (y * s + x) * 4;
      const pr = Math.min(255, br * diffFactor + specR + rim * 75 + er * 0.85);
      const pg = Math.min(255, bgc * diffFactor + specG + rim * 100 + eg * 0.85);
      const pb = Math.min(255, bb * diffFactor + specB + rim * 140 + eb * 0.85);
      d[idx] = Math.round(d[idx] * (1 - edgeAlpha) + pr * edgeAlpha);
      d[idx + 1] = Math.round(d[idx + 1] * (1 - edgeAlpha) + pg * edgeAlpha);
      d[idx + 2] = Math.round(d[idx + 2] * (1 - edgeAlpha) + pb * edgeAlpha);
      d[idx + 3] = 255;
    }
  }
  ctx.putImageData(img, 0, 0);
  return c;
}

async function decodeImageBytesToCanvas(bytes: Uint8Array, size = 128): Promise<HTMLCanvasElement> {
  const copy = new Uint8Array(bytes.byteLength);
  copy.set(bytes);
  const blob = new Blob([copy.buffer]);
  const bitmap = await createImageBitmap(blob);
  const canvas = document.createElement("canvas");
  canvas.width = size;
  canvas.height = size;
  const ctx = canvas.getContext("2d")!;
  ctx.drawImage(bitmap, 0, 0, size, size);
  bitmap.close();
  return canvas;
}

export class ThumbnailPipeline {
  private readonly generators = new Map<ResourceKind, ThumbnailGenerator>();
  private readonly lru = new Map<string, ThumbnailResult>();
  private readonly pendingPngs = new Map<string, { uid: string; hash: string; path: string; bytes: Uint8Array }>();
  private readonly inflight = new Map<string, Promise<ThumbnailResult>>();
  private readonly queue: Array<() => void> = [];
  private activeJobs = 0;

  private indexLoadedForBridge: EngineBridge | null = null;
  private indexPromise: Promise<void> | null = null;
  private diskIndex: ThumbnailIndexMap = {};
  private indexFlushTimer: number | null = null;
  private cacheHits = 0;
  private generatedCount = 0;
  private listeners = new Set<() => void>();

  constructor() {
    this.registerDefaults();
  }

  subscribe(fn: () => void): () => void {
    this.listeners.add(fn);
    return () => this.listeners.delete(fn);
  }

  private emit(): void {
    this.listeners.forEach((fn) => fn());
  }

  getStats(): { hits: number; generated: number; cachedEntries: number } {
    return {
      hits: this.cacheHits,
      generated: this.generatedCount,
      cachedEntries: Object.keys(this.diskIndex).length,
    };
  }

  registerGenerator(gen: ThumbnailGenerator): void {
    this.generators.set(gen.kind, gen);
  }

  resetForProject(): void {
    for (const entry of this.lru.values()) {
      if (entry.url.startsWith("blob:")) URL.revokeObjectURL(entry.url);
    }
    this.lru.clear();
    this.pendingPngs.clear();
    this.inflight.clear();
    this.indexLoadedForBridge = null;
    this.indexPromise = null;
    this.diskIndex = {};
    this.cacheHits = 0;
    this.generatedCount = 0;
    this.emit();
  }

  private registerDefaults(): void {
    this.registerGenerator({
      kind: "Texture",
      persistPng: true,
      generate: async (asset, bridge) => {
        const raw = bridge.readProjectFile(asset.sourceFile);
        if (raw && raw.length > 0) {
          const canvas = await decodeImageBytesToCanvas(raw, 128);
          return canvasToPngBlob(canvas);
        }
        const insp = bridge.inspectTexture(asset.uid, "web", 1);
        const src = document.createElement("canvas");
        src.width = insp.preview_width;
        src.height = insp.preview_height;
        const sctx = src.getContext("2d")!;
        const img = sctx.createImageData(insp.preview_width, insp.preview_height);
        img.data.set(insp.preview_rgba);
        sctx.putImageData(img, 0, 0);
        const out = document.createElement("canvas");
        out.width = 128;
        out.height = 128;
        out.getContext("2d")!.drawImage(src, 0, 0, 128, 128);
        return canvasToPngBlob(out);
      },
    });

    this.registerGenerator({
      kind: "Ibl",
      persistPng: true,
      generate: async (asset, bridge) => {
        const raw = bridge.readProjectFile(asset.sourceFile);
        const canvas = (raw ? decodeRadianceHdrToCanvas(raw) : null) || renderFallbackHdriCanvas();
        return canvasToPngBlob(canvas);
      },
    });

    this.registerGenerator({
      kind: "Material",
      persistPng: true,
      generate: async (asset, bridge) => {
        const mat = bridge.getMaterial(asset.uid);
        let albedoData: ImageData | null = null;
        if (mat.base_color_texture) {
          const texAsset = bridge.getState().assets.find((a) => a.uid === mat.base_color_texture);
          const raw = texAsset ? bridge.readProjectFile(texAsset.sourceFile) : null;
          if (raw && raw.length > 0) {
            try {
              const tc = await decodeImageBytesToCanvas(raw, 64);
              albedoData = tc.getContext("2d")!.getImageData(0, 0, 64, 64);
            } catch {
              albedoData = null;
            }
          }
        }
        const canvas = renderPbrMaterialSphereCanvas(mat, albedoData);
        return canvasToPngBlob(canvas);
      },
    });

    for (const kind of ["Mesh", "Scene", "AnimationClip"] as const) {
      this.registerGenerator({
        kind,
        persistPng: false,
        generate: async () => vectorSvgDataUrl(kind),
      });
    }
  }

  private putLru(key: string, val: ThumbnailResult): void {
    if (this.lru.has(key)) this.lru.delete(key);
    this.lru.set(key, val);
    while (this.lru.size > MAX_LRU) {
      const oldestKey = this.lru.keys().next().value;
      if (!oldestKey) break;
      const old = this.lru.get(oldestKey);
      if (old?.url.startsWith("blob:")) URL.revokeObjectURL(old.url);
      this.lru.delete(oldestKey);
    }
  }

  private ensureIndex(bridge: EngineBridge): Promise<void> {
    if (this.indexLoadedForBridge === bridge && this.indexPromise) {
      return this.indexPromise;
    }
    this.indexLoadedForBridge = bridge;
    this.indexPromise = bridge
      .readThumbnailIndex()
      .then((idx) => {
        this.diskIndex = idx || {};
      })
      .catch(() => {
        this.diskIndex = {};
      });
    return this.indexPromise;
  }

  private scheduleIndexFlush(bridge: EngineBridge): void {
    if (!bridge.canWriteThumbnails) return;
    if (this.indexFlushTimer !== null) window.clearTimeout(this.indexFlushTimer);
    this.indexFlushTimer = window.setTimeout(() => {
      this.indexFlushTimer = null;
      void bridge.writeThumbnailIndex(this.diskIndex).catch(() => {});
    }, 350);
  }

  private enqueue<T>(task: () => Promise<T>): Promise<T> {
    return new Promise((resolve, reject) => {
      const run = () => {
        this.activeJobs++;
        task()
          .then(resolve, reject)
          .finally(() => {
            this.activeJobs--;
            const next = this.queue.shift();
            if (next) next();
          });
      };
      if (this.activeJobs < MAX_CONCURRENCY) run();
      else this.queue.push(run);
    });
  }

  getCachedSync(asset: AssetRecord): ThumbnailResult | undefined {
    const key = `${asset.uid}_${asset.contentHash}`;
    return this.lru.get(key);
  }

  async resolve(asset: AssetRecord, bridge: EngineBridge): Promise<ThumbnailResult> {
    const key = `${asset.uid}_${asset.contentHash}`;
    const mem = this.lru.get(key);
    if (mem) return mem;

    const existing = this.inflight.get(key);
    if (existing) return existing;

    const job = (async (): Promise<ThumbnailResult> => {
      const gen = this.generators.get(asset.kind);
      if (!gen || !gen.persistPng) {
        const result: ThumbnailResult = { url: vectorSvgDataUrl(asset.kind), source: "vector" };
        this.putLru(key, result);
        return result;
      }

      await this.ensureIndex(bridge);
      const expectedPath = `.falx/thumbnails/${asset.uid}_${asset.contentHash}.png`;

      // 1. Check persisted .falx/thumbnails/ cache via existing storage channel
      const indexed = this.diskIndex[asset.uid];
      if (indexed && indexed.hash === asset.contentHash) {
        try {
          const cachedBytes = await bridge.readThumbnailBytes(indexed.path);
          if (cachedBytes && cachedBytes.length > 8) {
            const copy = new Uint8Array(cachedBytes.byteLength);
            copy.set(cachedBytes);
            const url = URL.createObjectURL(new Blob([copy.buffer], { type: "image/png" }));
            const res: ThumbnailResult = { url, source: "cache", cachePath: indexed.path };
            this.putLru(key, res);
            this.cacheHits++;
            this.emit();
            return res;
          }
        } catch {
          // Cache miss or decode fallback — proceed to lazy generation
        }
      }

      // 2. Lazy generate under bounded concurrency
      return this.enqueue(async () => {
        try {
          const produced = await gen.generate(asset, bridge);
          if (typeof produced === "string") {
            const res: ThumbnailResult = { url: produced, source: "vector" };
            this.putLru(key, res);
            return res;
          }
          const url = URL.createObjectURL(produced);
          const res: ThumbnailResult = { url, source: "generated", cachePath: expectedPath };
          this.putLru(key, res);
          this.generatedCount++;

          const bytes = new Uint8Array(await produced.arrayBuffer());
          if (bridge.canWriteThumbnails) {
            const wrote = await bridge.writeThumbnailBytes(expectedPath, bytes).catch(() => false);
            if (wrote) {
              this.diskIndex[asset.uid] = { hash: asset.contentHash, path: expectedPath };
              this.scheduleIndexFlush(bridge);
            }
          } else {
            this.pendingPngs.set(key, { uid: asset.uid, hash: asset.contentHash, path: expectedPath, bytes });
          }
          this.emit();
          return res;
        } catch {
          const fallback: ThumbnailResult = { url: vectorSvgDataUrl(asset.kind), source: "vector" };
          this.putLru(key, fallback);
          return fallback;
        }
      });
    })().finally(() => {
      this.inflight.delete(key);
    });

    this.inflight.set(key, job);
    return job;
  }

  async flushPendingToDisk(bridge: EngineBridge): Promise<void> {
    if (!bridge.canWriteThumbnails || this.pendingPngs.size === 0) return;
    let wroteAny = false;
    for (const [key, item] of Array.from(this.pendingPngs.entries())) {
      const ok = await bridge.writeThumbnailBytes(item.path, item.bytes).catch(() => false);
      if (ok) {
        this.diskIndex[item.uid] = { hash: item.hash, path: item.path };
        this.pendingPngs.delete(key);
        wroteAny = true;
      }
    }
    if (wroteAny) {
      await bridge.writeThumbnailIndex(this.diskIndex).catch(() => false);
      this.emit();
    }
  }
}

export const thumbnailPipeline = new ThumbnailPipeline();
