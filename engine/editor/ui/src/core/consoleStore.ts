import { create } from "zustand";

export type LogLevel = "info" | "warn" | "error";

export interface LogEntry {
  id: number;
  time: string;
  level: LogLevel;
  message: string;
}

interface ConsoleState {
  entries: LogEntry[];
  statusMessage: string;
  unreadErrors: number;
  levelFilter: "all" | LogLevel;
  searchQuery: string;
  push: (message: string, level?: LogLevel) => void;
  clear: () => void;
  clearUnreadErrors: () => void;
  setLevelFilter: (filter: "all" | LogLevel) => void;
  setSearchQuery: (q: string) => void;
}

let seq = 1;

export const useConsoleStore = create<ConsoleState>((set) => ({
  entries: [],
  statusMessage: "正在启动",
  unreadErrors: 0,
  levelFilter: "all",
  searchQuery: "",

  push: (message, level = "info") =>
    set((s) => {
      const time = new Date().toTimeString().slice(0, 8);
      const next = [...s.entries, { id: seq++, time, level, message }];
      if (next.length > 500) next.splice(0, next.length - 500);
      return {
        entries: next,
        statusMessage: message,
        unreadErrors: level === "error" ? s.unreadErrors + 1 : s.unreadErrors,
      };
    }),

  clear: () => set({ entries: [], unreadErrors: 0 }),
  clearUnreadErrors: () => set({ unreadErrors: 0 }),
  setLevelFilter: (levelFilter) => set({ levelFilter }),
  setSearchQuery: (searchQuery) => set({ searchQuery }),
}));
