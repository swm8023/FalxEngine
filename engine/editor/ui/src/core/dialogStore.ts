import { create } from "zustand";

export interface ConfirmDialogOptions {
  title?: string;
  message: string;
  details?: string[];
  confirmLabel?: string;
  cancelLabel?: string;
  danger?: boolean;
  icon?: string;
  ownerDocument?: Document | null;
}

export interface PromptDialogOptions {
  title?: string;
  message?: string;
  label?: string;
  defaultValue?: string;
  placeholder?: string;
  confirmLabel?: string;
  cancelLabel?: string;
  validate?: (value: string) => string | null;
  ownerDocument?: Document | null;
}

export type ActiveDialogRequest =
  | {
      id: number;
      kind: "confirm";
      options: ConfirmDialogOptions;
      resolve: (confirmed: boolean) => void;
    }
  | {
      id: number;
      kind: "prompt";
      options: PromptDialogOptions;
      resolve: (value: string | null) => void;
    };

interface DialogStoreState {
  active: ActiveDialogRequest | null;
  queue: ActiveDialogRequest[];
  enqueue: (req: ActiveDialogRequest) => void;
  settleActive: (result: boolean | string | null) => void;
  cancelAll: () => void;
}

let nextDialogId = 1;

export const useDialogStore = create<DialogStoreState>((set, get) => ({
  active: null,
  queue: [],

  enqueue: (req) => {
    set((state) => {
      if (!state.active) return { active: req };
      return { queue: [...state.queue, req] };
    });
  },

  settleActive: (result) => {
    const current = get().active;
    if (!current) return;
    set((state) => {
      const [next, ...rest] = state.queue;
      return { active: next ?? null, queue: rest };
    });
    if (current.kind === "confirm") {
      current.resolve(Boolean(result));
    } else {
      current.resolve(typeof result === "string" ? result : null);
    }
  },

  cancelAll: () => {
    const { active, queue } = get();
    set({ active: null, queue: [] });
    const all = active ? [active, ...queue] : queue;
    for (const req of all) {
      if (req.kind === "confirm") req.resolve(false);
      else req.resolve(null);
    }
  },
}));

/**
 * Unified dark Confirm dialog replacing `window.confirm`.
 * Returns a Promise resolving to `true` when confirmed and `false` when cancelled/dismissed.
 */
export function confirmDialog(options: ConfirmDialogOptions | string): Promise<boolean> {
  const normalized: ConfirmDialogOptions =
    typeof options === "string" ? { message: options } : options;
  return new Promise<boolean>((resolve) => {
    useDialogStore.getState().enqueue({
      id: nextDialogId++,
      kind: "confirm",
      options: normalized,
      resolve,
    });
  });
}

/**
 * Unified dark Prompt dialog replacing `window.prompt`.
 * Returns a Promise resolving to the entered string when confirmed and `null` when cancelled/dismissed.
 */
export function promptDialog(
  options: PromptDialogOptions | string,
  defaultValue?: string
): Promise<string | null> {
  const normalized: PromptDialogOptions =
    typeof options === "string"
      ? { title: options, label: options, defaultValue }
      : options;
  return new Promise<string | null>((resolve) => {
    useDialogStore.getState().enqueue({
      id: nextDialogId++,
      kind: "prompt",
      options: normalized,
      resolve,
    });
  });
}
