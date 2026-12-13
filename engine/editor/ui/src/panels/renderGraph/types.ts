import type { RgDebugScope, RgSnapshot } from "@/core/renderGraphBinary";

export type RgViewMode = "dag" | "timeline" | "pool";

export type RgSelection =
  | { kind: "pass"; id: number }
  | { kind: "resource"; id: number }
  | { kind: "edge"; index: number }
  | null;

export interface RgPanelContextProps {
  snapshot: RgSnapshot;
  selection: RgSelection;
  onSelect: (sel: RgSelection) => void;
  showCulled: boolean;
  searchQuery: string;
}

export function getScopePath(snapshot: RgSnapshot, scopeId: number): string {
  const parts: string[] = [];
  let cur: number | null = scopeId;
  let guard = 0;
  while (cur !== null && cur < snapshot.scopes.length && guard < 16) {
    const scope: RgDebugScope = snapshot.scopes[cur];
    parts.push(scope.name);
    cur = scope.parent;
    guard += 1;
  }
  return parts.reverse().join(" / ");
}
