import { t } from "./i18n";
import type { Disk, QuickScanOutcome } from "./types";

/** A finished scan saved as .drsession, so a big disk does not need scanning again. */
export interface Session {
  version: 1;
  savedAt: string;
  disk: { model: string; serial: string; sizeBytes: number };
  mode: "quick" | "deep";
  volume: { key: string; label: string; offset: number; size: number; fs?: string | null };
  scan: QuickScanOutcome;
}

export function sessionName(s: Session) {
  return `Sesi-${s.disk.model}-${s.mode}-${s.savedAt.slice(0, 19)}`.replace(/[^\w.-]+/g, "_") + ".drsession";
}

/** Throws a user-facing message when the file is not a usable session. */
export function parseSession(json: string): Session {
  let s: Session;
  try {
    s = JSON.parse(json);
  } catch {
    throw new Error(t("File sesi rusak (bukan JSON yang valid).", "The session file is damaged (not valid JSON)."));
  }
  const ok =
    s?.version === 1 &&
    typeof s.disk?.serial === "string" &&
    typeof s.disk?.model === "string" &&
    (s.mode === "quick" || s.mode === "deep") &&
    typeof s.volume?.offset === "number" &&
    typeof s.volume?.size === "number" &&
    Array.isArray(s.scan?.files);
  if (!ok) throw new Error(t("File ini bukan sesi DiskRescue, atau dibuat oleh versi yang tidak dikenali.", "This is not a DiskRescue session, or it was made by an unknown version."));
  return s;
}

/** The connected disk the session was made from; disk numbers can change between runs. */
export function sessionDisk(s: Session, disks: Disk[]): Disk | undefined {
  return disks.find((d) => d.model === s.disk.model && d.serial === s.disk.serial && d.sizeBytes === s.disk.sizeBytes);
}
