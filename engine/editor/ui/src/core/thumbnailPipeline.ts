import type { EngineBridge } from "./engineBridge";
import type { AssetRecord, ResourceKind } from "./types";

export interface ThumbnailResult {
  url: string;
  source: "cache" | "vector";
  cachePath?: string;
}

interface ThumbnailJob {
  controller: AbortController;
  users: number;
  promise: Promise<ThumbnailResult | undefined>;
}

const MAX_CONCURRENCY = 4;
const MAX_LRU = 256;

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
  } else if (kind === "AnimationGraph") {
    svg = `<svg viewBox="0 0 120 120" xmlns="http://www.w3.org/2000/svg">
      <rect width="120" height="120" fill="#101e25"/>
      <g fill="#184044" stroke="#5eead4" stroke-width="2">
        <path fill="none" d="M38 34H60Q67 34 67 41V78Q67 86 74 86H92M67 49V41Q67 34 74 34H92"/>
        <rect x="14" y="24" width="34" height="20" rx="5"/>
        <rect x="80" y="24" width="26" height="20" rx="5"/>
        <rect x="80" y="76" width="26" height="20" rx="5"/>
      </g><path d="M28 29l8 5-8 5z" fill="#5eead4"/>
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
  } else if (kind === "Texture") {
    svg = `<svg viewBox="0 0 120 120" width="120" height="120" xmlns="http://www.w3.org/2000/svg">
      <rect width="120" height="120" fill="#131c1a"/>
      <rect x="20" y="20" width="80" height="80" rx="6" fill="rgba(52,211,153,0.14)" stroke="#34d399" stroke-width="1.6"/>
      <circle cx="44" cy="46" r="8" fill="rgba(52,211,153,0.4)"/>
      <path d="M24 88 L48 60 L66 76 L80 62 L96 88 Z" fill="rgba(52,211,153,0.3)"/>
    </svg>`;
  } else if (kind === "Ibl") {
    svg = `<svg viewBox="0 0 120 120" width="120" height="120" xmlns="http://www.w3.org/2000/svg">
      <defs><linearGradient id="gH" x1="0" y1="0" x2="0" y2="1"><stop offset="0%" stop-color="#1c2b48"/><stop offset="50%" stop-color="#f3c68f"/><stop offset="100%" stop-color="#181a1f"/></linearGradient></defs>
      <rect width="120" height="120" fill="url(#gH)"/>
      <circle cx="42" cy="44" r="14" fill="rgba(255,248,225,0.75)"/>
    </svg>`;
  } else {
    svg = `<svg viewBox="0 0 120 120" width="120" height="120" xmlns="http://www.w3.org/2000/svg">
      <rect width="120" height="120" fill="#151921"/>
      <rect x="34" y="28" width="52" height="64" rx="5" fill="rgba(148,163,184,0.12)" stroke="#94a3b8" stroke-width="1.6"/>
    </svg>`;
  }
  return "data:image/svg+xml;charset=utf-8," + encodeURIComponent(svg);
}

/**
 * Backend-served thumbnail pipeline: fetches pre-generated PNG thumbnails from
 * `/.falx/thumbnails/<uid>.png` for Texture/Ibl/Material/Mesh assets and renders instant SVG icons
 * for Scene/AnimationClip/ShaderLibrary. Zero raw project source reads.
 */
export class ThumbnailPipeline {
  private readonly lru = new Map<string, ThumbnailResult>();
  private readonly inflight = new Map<string, ThumbnailJob>();
  private readonly queue = new Set<() => void>();
  private activeJobs = 0;
  private loadedCount = 0;
  private listeners = new Set<() => void>();

  subscribe(fn: () => void): () => void {
    this.listeners.add(fn);
    return () => this.listeners.delete(fn);
  }

  private emit(): void {
    this.listeners.forEach((fn) => fn());
  }

  getStats(): { loaded: number } {
    return { loaded: this.loadedCount };
  }

  resetForProject(): void {
    for (const entry of this.lru.values()) {
      if (entry.url.startsWith("blob:")) URL.revokeObjectURL(entry.url);
    }
    this.lru.clear();
    for (const job of this.inflight.values()) job.controller.abort();
    this.inflight.clear();
    this.loadedCount = 0;
    this.emit();
  }

  private cacheKey(asset: AssetRecord): string {
    return `${asset.uid}:${asset.contentHash || "0"}`;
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

  private runWithLimit<T>(signal: AbortSignal, fn: () => Promise<T>): Promise<T | undefined> {
    return new Promise((resolve, reject) => {
      const cancel = () => {
        this.queue.delete(start);
        resolve(undefined);
      };
      const start = () => {
        signal.removeEventListener("abort", cancel);
        this.queue.delete(start);
        this.activeJobs++;
        fn().then(resolve, reject).finally(() => {
          this.activeJobs--;
          this.queue.values().next().value?.();
        });
      };
      if (this.activeJobs < MAX_CONCURRENCY) start();
      else {
        this.queue.add(start);
        signal.addEventListener("abort", cancel, { once: true });
      }
    });
  }

  getCachedSync(asset: AssetRecord): ThumbnailResult | undefined {
    const key = this.cacheKey(asset);
    const hit = this.lru.get(key);
    if (hit) {
      this.lru.delete(key);
      this.lru.set(key, hit);
    }
    return hit;
  }

  async resolve(asset: AssetRecord, bridge: EngineBridge, signal?: AbortSignal) {
    if (signal?.aborted) return;
    const key = this.cacheKey(asset);
    const cached = this.getCachedSync(asset);
    if (cached) return cached;

    const usesBackendPng =
      bridge.mode !== "mock" &&
      !asset.builtin &&
      (asset.kind === "Texture" ||
        asset.kind === "Ibl" ||
        asset.kind === "Material" ||
        asset.kind === "Mesh" ||
        asset.kind === "AnimationClip" ||
        asset.kind === "AnimationGraph");

    if (!usesBackendPng) {
      const res: ThumbnailResult = { url: vectorSvgDataUrl(asset.kind), source: "vector" };
      this.putLru(key, res);
      return res;
    }

    let job = this.inflight.get(key);
    if (!job) {
      const controller = new AbortController();
      const promise = this.fetchThumbnail(asset, key, controller.signal).finally(() => {
        if (this.inflight.get(key)?.controller === controller) this.inflight.delete(key);
      });
      job = { controller, users: 0, promise };
      this.inflight.set(key, job);
    }
    // A tile and the inspector can independently hold the same read.
    job.users++;
    const release = () => {
      if (--job.users === 0 && this.inflight.get(key) === job) {
        this.inflight.delete(key);
        job.controller.abort();
      }
    };
    signal?.addEventListener("abort", release, { once: true });
    try {
      const result = await job.promise;
      if (signal?.aborted) return;
      return result;
    } finally {
      signal?.removeEventListener("abort", release);
    }
  }

  private fetchThumbnail(asset: AssetRecord, key: string, signal: AbortSignal) {
    return this.runWithLimit(signal, async (): Promise<ThumbnailResult | undefined> => {
      const cachePath = `.falx/thumbnails/${asset.uid}.png`;
      try {
        const qs = asset.contentHash ? `?v=${encodeURIComponent(asset.contentHash)}` : "";
        const resp = await fetch(`/${cachePath}${qs}`, {
          signal,
          priority: "low",
          credentials: "same-origin",
          cache: "no-store",
        });
        if (!resp.ok) throw new Error(`HTTP ${resp.status}`);
        const blob = await resp.blob();
        if (signal.aborted) return;
        const url = URL.createObjectURL(blob);
        const res: ThumbnailResult = { url, source: "cache", cachePath };
        this.putLru(key, res);
        this.loadedCount += 1;
        this.emit();
        return res;
      } catch {
        if (signal.aborted) return;
        const res: ThumbnailResult = { url: vectorSvgDataUrl(asset.kind), source: "vector" };
        this.putLru(key, res);
        return res;
      }
    });
  }
}

export const thumbnailPipeline = new ThumbnailPipeline();
