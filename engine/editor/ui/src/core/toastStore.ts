import { create } from "zustand";

export type ToastLevel = "info" | "ok" | "warn" | "error";

export interface ToastAction {
  label: string;
  onClick: () => void;
}

export interface ToastItem {
  id: number;
  level: ToastLevel;
  message: string;
  durationMs: number;
  action?: ToastAction;
  createdAt: number;
}

export interface PushToastOptions {
  level?: ToastLevel;
  durationMs?: number;
  action?: ToastAction;
}

const MAX_TOASTS = 5;
export const DEFAULT_TOAST_DURATION_MS = 3500;
export const ERROR_TOAST_DURATION_MS = 5500;

interface ToastStoreState {
  items: ToastItem[];
  push: (message: string, options?: PushToastOptions) => number;
  dismiss: (id: number) => void;
  pause: (id: number) => void;
  resume: (id: number) => void;
  clear: () => void;
}

let nextToastId = 1;
const timers = new Map<number, ReturnType<typeof setTimeout>>();

function clearTimer(id: number): void {
  const handle = timers.get(id);
  if (handle !== undefined) {
    clearTimeout(handle);
    timers.delete(id);
  }
}

function scheduleDismiss(id: number, durationMs: number): void {
  clearTimer(id);
  if (durationMs <= 0) return;
  const handle = setTimeout(() => {
    timers.delete(id);
    useToastStore.getState().dismiss(id);
  }, durationMs);
  timers.set(id, handle);
}

export const useToastStore = create<ToastStoreState>((set, get) => ({
  items: [],

  push: (message, options) => {
    const level: ToastLevel = options?.level ?? "info";
    const durationMs =
      options?.durationMs ?? (level === "error" ? ERROR_TOAST_DURATION_MS : DEFAULT_TOAST_DURATION_MS);
    const id = nextToastId++;
    const item: ToastItem = {
      id,
      level,
      message,
      durationMs,
      action: options?.action,
      createdAt: Date.now(),
    };

    set((state) => {
      const next = [...state.items, item];
      while (next.length > MAX_TOASTS) {
        const dropped = next.shift();
        if (dropped) clearTimer(dropped.id);
      }
      return { items: next };
    });

    scheduleDismiss(id, durationMs);
    return id;
  },

  dismiss: (id) => {
    clearTimer(id);
    set((state) => ({
      items: state.items.filter((item) => item.id !== id),
    }));
  },

  pause: (id) => {
    clearTimer(id);
  },

  resume: (id) => {
    const item = get().items.find((t) => t.id === id);
    if (!item || item.durationMs <= 0) return;
    scheduleDismiss(id, Math.min(item.durationMs, 2000));
  },

  clear: () => {
    for (const id of timers.keys()) clearTimer(id);
    set({ items: [] });
  },
}));

export const toast = {
  push: (message: string, options?: PushToastOptions) => useToastStore.getState().push(message, options),
  info: (message: string, options?: Omit<PushToastOptions, "level">) =>
    useToastStore.getState().push(message, { ...options, level: "info" }),
  ok: (message: string, options?: Omit<PushToastOptions, "level">) =>
    useToastStore.getState().push(message, { ...options, level: "ok" }),
  warn: (message: string, options?: Omit<PushToastOptions, "level">) =>
    useToastStore.getState().push(message, { ...options, level: "warn" }),
  error: (message: string, options?: Omit<PushToastOptions, "level">) =>
    useToastStore.getState().push(message, { ...options, level: "error" }),
  dismiss: (id: number) => useToastStore.getState().dismiss(id),
  clear: () => useToastStore.getState().clear(),
};
