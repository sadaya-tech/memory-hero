import { t } from "./i18n";
import type { FoundFile, RecoveryChance } from "./types";

export type Kind = "photo" | "video" | "audio" | "document" | "archive" | "other";

const KINDS: Record<Exclude<Kind, "other">, string[]> = {
  photo: ["jpg", "jpeg", "png", "gif", "bmp", "tif", "tiff", "webp", "heic", "heif", "dng", "cr2", "cr3", "nef", "arw", "raf", "orf", "rw2"],
  video: ["mp4", "mov", "avi", "mkv", "wmv", "flv", "m4v", "3gp", "mpg", "mpeg", "webm", "mts", "m2ts"],
  audio: ["mp3", "wav", "m4a", "aac", "flac", "ogg", "wma", "opus", "amr"],
  document: ["pdf", "doc", "docx", "xls", "xlsx", "ppt", "pptx", "odt", "ods", "odp", "rtf", "txt", "csv"],
  archive: ["zip", "rar", "7z", "tar", "gz", "bz2", "xz"],
};

export const kindLabel = (k: Kind) =>
  ({
    photo: t("Foto", "Photos"),
    video: t("Video", "Videos"),
    audio: t("Audio", "Audio"),
    document: t("Dokumen", "Documents"),
    archive: t("Arsip", "Archives"),
    other: t("Lainnya", "Other"),
  })[k];

/** Lower-case extension without the dot; "" when the name has none. */
export const extOf = (name: string) => {
  const i = name.lastIndexOf(".");
  return i > 0 ? name.slice(i + 1).toLowerCase() : "";
};

export function kindOf(name: string): Kind {
  const e = extOf(name);
  return (Object.keys(KINDS) as (keyof typeof KINDS)[]).find((k) => KINDS[k].includes(e)) ?? "other";
}

const RANK: Record<RecoveryChance, number> = { good: 0, partial: 1, fragmented: 2, unknown: 3, poor: 4 };

/**
 * One file per group of copies, keeping the copy with the best recovery chance.
 * Deep Scan: same type, size and content fingerprint. Quick Scan: same folder, name and size
 * (several deleted records of one path). Deep Scan results from old sessions have no fingerprint,
 * but their names (f<sector>.ext) are unique, so they are never merged.
 */
export function dedupe(files: FoundFile[]): FoundFile[] {
  const at = new Map<string, number>();
  const out: FoundFile[] = [];
  for (const f of files) {
    const key = f.hash !== undefined ? `h|${extOf(f.name)}|${f.size}|${f.hash}` : `n|${f.dir.toLowerCase()}/${f.name.toLowerCase()}|${f.size}`;
    const i = at.get(key);
    if (i === undefined) {
      at.set(key, out.length);
      out.push(f);
    } else if (RANK[f.chance] < RANK[out[i].chance]) {
      out[i] = f;
    }
  }
  return out;
}
