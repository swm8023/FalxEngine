/**
 * Centralized Overlay & Esc Layer Arbitration Stack.
 *
 * Guarantees strict top-most Esc dismissal order across Modals, Command Palette,
 * Context Menus, Popovers, and Focus Mode, and exposes overlay presence checks
 * so global viewport shortcuts (Delete, Q/W/E/R/G/F) never leak through open overlays.
 *
 * Zero React/DOM runtime dependencies so unit tests run directly under `node --test`.
 */

export type LayerKind = "modal" | "palette" | "context-menu" | "popover" | "focus-mode";

export interface LayerEntry {
  id: string;
  kind: LayerKind;
  /** Optional ownerDocument for multi-window popouts (PanelWindows). */
  ownerDocument?: Document | null;
  /**
   * Called when Escape targets this layer.
   * Return `false` to refuse dismissal (e.g. busy modal) while STILL consuming Escape
   * so lower layers (such as Focus Mode) are not dismissed underneath.
   */
  onDismiss: () => boolean | void;
}

interface StoredLayer extends LayerEntry {
  seq: number;
  tier: number;
}

function tierForKind(kind: LayerKind): number {
  return kind === "focus-mode" ? 0 : 1;
}

function isOverlayKind(kind: LayerKind): boolean {
  return kind !== "focus-mode";
}

function isModalKind(kind: LayerKind): boolean {
  return kind === "modal" || kind === "palette";
}

class LayerStackImpl {
  private entries: StoredLayer[] = [];
  private seqCounter = 0;

  push(entry: LayerEntry): () => void {
    this.remove(entry.id);
    const stored: StoredLayer = {
      ...entry,
      seq: ++this.seqCounter,
      tier: tierForKind(entry.kind),
    };
    this.entries.push(stored);
    return () => {
      this.remove(entry.id);
    };
  }

  remove(id: string): void {
    const idx = this.entries.findIndex((e) => e.id === id);
    if (idx !== -1) this.entries.splice(idx, 1);
  }

  private matching(ownerDocument?: Document | null): StoredLayer[] {
    const list = ownerDocument
      ? this.entries.filter((e) => !e.ownerDocument || e.ownerDocument === ownerDocument)
      : this.entries;
    return [...list].sort((a, b) => (b.tier - a.tier) || (b.seq - a.seq));
  }

  peek(ownerDocument?: Document | null): LayerEntry | undefined {
    return this.matching(ownerDocument)[0];
  }

  /**
   * Dismisses the top-most layer for the given document.
   * Returns `true` if a layer existed and consumed Escape (even if it refused to close).
   */
  dismissTop(ownerDocument?: Document | null): boolean {
    const top = this.peek(ownerDocument);
    if (!top) return false;
    top.onDismiss();
    return true;
  }

  hasOpenOverlay(ownerDocument?: Document | null): boolean {
    return this.matching(ownerDocument).some((e) => isOverlayKind(e.kind));
  }

  hasOpenModal(ownerDocument?: Document | null): boolean {
    return this.matching(ownerDocument).some((e) => isModalKind(e.kind));
  }

  list(ownerDocument?: Document | null): LayerEntry[] {
    return this.matching(ownerDocument);
  }

  size(): number {
    return this.entries.length;
  }

  clear(): void {
    this.entries = [];
  }
}

export const layerStack = new LayerStackImpl();

const LEGACY_OVERLAY_SELECTOR =
  '.prop-popover, .popup-menu, .modal-backdrop, [role="dialog"][aria-modal="true"]';

/**
 * Checks both the centralized layerStack and any legacy DOM popovers/menus
 * (including HTML Popover API `:popover-open` such as SceneToolbar/NavigationSettings).
 */
export function isAnyOverlayOpen(doc?: Document | null): boolean {
  const targetDoc = doc ?? (typeof document !== "undefined" ? document : null);
  if (layerStack.hasOpenOverlay(targetDoc)) return true;
  if (!targetDoc || typeof targetDoc.querySelector !== "function") return false;
  if (targetDoc.querySelector(LEGACY_OVERLAY_SELECTOR)) return true;
  try {
    if (targetDoc.querySelector(":popover-open")) return true;
  } catch {
    // Environments without :popover-open support can safely ignore.
  }
  return false;
}

/**
 * Returns true if the keyboard event target is an editable field where
 * single-key viewport/canvas shortcuts must not fire.
 */
export function isEditableEventTarget(target: EventTarget | null): boolean {
  if (!target || typeof target !== "object") return false;
  const el = target as {
    tagName?: string;
    isContentEditable?: boolean;
    getAttribute?: (name: string) => string | null;
  };
  if (el.isContentEditable) return true;
  const tag = typeof el.tagName === "string" ? el.tagName.toUpperCase() : "";
  if (tag === "INPUT" || tag === "TEXTAREA" || tag === "SELECT") return true;
  if (typeof el.getAttribute === "function" && el.getAttribute("contenteditable") === "true") {
    return true;
  }
  return false;
}

export interface ShortcutGuardContext {
  activeTabId: string;
  isReadOnly: boolean;
  playStatus: string;
  overlayOpen: boolean;
  editableTarget: boolean;
}

/**
 * Determines whether single-key scene editing shortcuts (Delete, Q/W/E/R/G/F)
 * are allowed to execute in the current workbench context.
 */
export function canRunSceneShortcut(
  kind: "delete" | "transform" | "guide" | "focus",
  ctx: ShortcutGuardContext
): boolean {
  if (ctx.editableTarget || ctx.overlayOpen) return false;
  if (ctx.activeTabId !== "scene") return false;
  if (ctx.playStatus !== "editing") return false;
  if (kind === "delete" && ctx.isReadOnly) return false;
  return true;
}
