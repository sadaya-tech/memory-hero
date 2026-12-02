import { t } from "./i18n";
const UNITS = ["B", "KB", "MB", "GB", "TB", "PB"];

/** Decimal units, matching how drive vendors label capacity. */
export function formatBytes(bytes: number, digits = 1): string {
  if (bytes < 1000) return `${bytes} B`;
  const i = Math.min(Math.floor(Math.log10(bytes) / 3), UNITS.length - 1);
  return `${(bytes / 1000 ** i).toFixed(digits)} ${UNITS[i]}`;
}

/** Rough durations for ETAs: "< 1 menit", "12 menit", "2 jam 5 menit". */
export function formatDuration(seconds: number): string {
  const m = Math.round(seconds / 60);
  if (m < 1) return t("< 1 menit", "< 1 min");
  if (m < 60) return t(`${m} menit`, `${m} min`);
  return t(`${Math.floor(m / 60)} jam`, `${Math.floor(m / 60)} h`) + (m % 60 ? t(` ${m % 60} menit`, ` ${m % 60} min`) : "");
}
