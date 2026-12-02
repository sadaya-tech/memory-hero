import { create } from "zustand";
import { invoke, isTauri } from "@tauri-apps/api/core";
import { getLang, setLangValue, type Lang } from "@/lib/i18n";
import { mockDisks, mockProblemDevices } from "@/lib/mock";
import type { LogEntry } from "@/lib/log";
import type { Disk, ProblemDevice } from "@/lib/types";

type Theme = "dark" | "light";

interface AppState {
  disks: Disk[];
  problemDevices: ProblemDevice[];
  loading: boolean;
  /** last enumeration failure, shown on the Disk page */
  error: string | null;
  isAdmin: boolean;
  runningOperation: string | null;
  theme: Theme;
  refresh: () => Promise<void>;
  rescanDevices: () => Promise<void>;
  setTheme: (t: Theme) => void;
  lang: Lang;
  /** also switches the backend, then reloads disks so diagnosis texts follow */
  setLang: (l: Lang) => Promise<void>;
  /** oldest first; kept in localStorage */
  log: LogEntry[];
  addLog: (e: Omit<LogEntry, "time">) => void;
  clearLog: () => void;
}

const LOG_KEY = "action-log";
/** Enough for months of use while keeping localStorage small. */
const LOG_MAX = 2000;

function loadLog(): LogEntry[] {
  try {
    const v: unknown = JSON.parse(localStorage.getItem(LOG_KEY) ?? "[]");
    return Array.isArray(v) ? v : [];
  } catch {
    return [];
  }
}

function applyTheme(t: Theme) {
  document.documentElement.classList.toggle("dark", t === "dark");
}

const savedTheme: Theme = localStorage.getItem("theme") === "light" ? "light" : "dark";
applyTheme(savedTheme);

// Outside Tauri (plain `pnpm dev` in a browser) the UI runs on mock data.
const native = isTauri();

export const useApp = create<AppState>((set, get) => ({
  disks: native ? [] : mockDisks,
  problemDevices: native ? [] : mockProblemDevices,
  loading: false,
  error: null,
  isAdmin: true, // corrected by init() below; the manifest already forces elevation
  runningOperation: null,
  theme: savedTheme,
  refresh: async () => {
    set({ loading: true, error: null });
    try {
      if (native) {
        const r = await invoke<{ disks: Disk[]; problemDevices: ProblemDevice[] }>("list_disks");
        set({ disks: r.disks, problemDevices: r.problemDevices });
      } else {
        await new Promise((r) => setTimeout(r, 600));
        set({ disks: mockDisks, problemDevices: mockProblemDevices });
      }
    } catch (e) {
      set({ error: String(e) });
    } finally {
      set({ loading: false });
    }
  },
  rescanDevices: async () => {
    set({ loading: true, error: null });
    try {
      if (native) await invoke("rescan_devices");
    } catch (e) {
      set({ error: String(e), loading: false });
      return;
    }
    await get().refresh();
  },
  log: loadLog(),
  addLog: (e) => {
    const log = [...get().log, { ...e, time: new Date().toISOString() }].slice(-LOG_MAX);
    localStorage.setItem(LOG_KEY, JSON.stringify(log));
    set({ log });
  },
  clearLog: () => {
    localStorage.removeItem(LOG_KEY);
    set({ log: [] });
  },
  lang: getLang(),
  setLang: async (lang) => {
    setLangValue(lang);
    if (native) await invoke("set_language", { english: lang === "en" });
    set({ lang });
    await get().refresh();
  },
  setTheme: (theme) => {
    applyTheme(theme);
    localStorage.setItem("theme", theme);
    set({ theme });
  },
}));

if (native) {
  // Before the first list_disks, so diagnosis texts arrive in the chosen language.
  void invoke("set_language", { english: getLang() === "en" });
  invoke<boolean>("is_admin").then((isAdmin) => useApp.setState({ isAdmin }));
  void useApp.getState().refresh();
}
