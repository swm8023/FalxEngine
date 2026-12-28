import type { RuntimeHandle } from "./projectStorage";
import { download } from "../../../../launchers/web/host/download.js";

export interface ProjectInfo {
  protocol: number;
  project_id: string;
  revision: string;
  name: string;
  engine_version: string;
  entry_scene: string;
  editor_startup_scene: string;
  read_only: boolean;
  project_label: string;
}

export interface IndexSlice {
  project_id: string;
  revision: string;
  registry: unknown;
  versions?: Record<string, string>;
  removed_uids?: string[];
  invalidated_uids?: string[];
}
export interface DocumentSlice extends IndexSlice {
  files: Record<string, string>;
  file_hashes: Record<string, string>;
  behavior_schemas?: Record<string, unknown>;
}
export interface CatalogSlice extends IndexSlice {
  folders: Record<string, number>;
}

export async function fetchRootDocument(
  signal?: AbortSignal,
  report: (message: string, target: "project" | "scene") => void = () => {},
  settingsOnly = false,
): Promise<ProjectInfo & DocumentSlice> {
  const info = await download<ProjectInfo>("/api/project/bootstrap", r => r.json(), {
    signal, onRetry: n => report(`工程连接重试 ${n}/3`, "project"),
  });
  if (info.protocol !== 2 || !info.project_id || !info.revision) throw new Error("工程协议或版本无效");
  report("正在读取启动场景", "scene");
  // The project service includes settings and manifest references on root=1.
  // A built-in has no source file and cannot recursively pull a scene document.
  const uid = settingsOnly ? "d7b6e9ed-5167-5e12-8de7-6ee235e18c49" : info.editor_startup_scene || info.entry_scene;
  const query = new URLSearchParams({ uid, root: "1", revision: info.revision });
  const doc = await download<DocumentSlice>("/api/project/document?" + query, r => r.json(), {
    signal, onRetry: n => report(`启动场景重试 ${n}/3`, "scene"),
  }).catch(error => { throw new Error(`读取启动场景 ${uid} 失败 · ${error.message}`); });
  if (doc.project_id !== info.project_id || doc.revision !== info.revision) {
    throw new Error("工程身份或版本已改变，请重新连接");
  }
  return { ...info, ...doc };
}

export function baseHashes(all: Record<string, string> | undefined, writes: string[], deletes: string[]) {
  return Object.fromEntries([...writes, ...deletes]
    .filter(path => all && Object.hasOwn(all, path))
    .map(path => [path, all![path]]));
}

// The transport may be unable to cancel compilation (for example, a native
// builder). Only the live request may hand a module and its aliases to Play.
export async function startPlaySession(
  engine: Pick<RuntimeHandle, "projectId" | "loadGameplay" | "input" | "call">,
  signal: AbortSignal,
) {
  const index = await download<{
    project_id: string; revision: string;
    scenes: Record<string, string>; ui_layouts: Record<string, string>;
  }>("/api/project/gameplay", r => r.json(), { signal });
  signal.throwIfAborted();
  if (index.project_id !== engine.projectId) throw new Error("工程已切换，请重新连接");
  await engine.loadGameplay?.(index.revision, signal);
  signal.throwIfAborted();
  engine.input(JSON.stringify(index));
  engine.call("editor_play_start");
}
