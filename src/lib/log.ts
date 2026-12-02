import { formatBytes } from "./format";
import { getLang, locale, t } from "./i18n";
import type { Disk } from "./types";

export interface LogEntry {
  /** ISO timestamp */
  time: string;
  action: string;
  status: "ok" | "warn" | "error";
  detail: string;
}

export function statusLabel(s: LogEntry["status"]) {
  return { ok: t("Berhasil", "Succeeded"), warn: t("Perlu perhatian", "Needs attention"), error: t("Gagal", "Failed") }[s];
}

export function formatTime(iso: string) {
  return new Date(iso).toLocaleString(locale(), { dateStyle: "medium", timeStyle: "medium" });
}

export function toText(entries: LogEntry[]): string {
  const lines = entries.map((e) => `[${formatTime(e.time)}] ${statusLabel(e.status).toUpperCase()} · ${e.action}\n    ${e.detail}`);
  return `${t("DiskRescue — log aksi", "DiskRescue — action log")}\n${t("Dibuat", "Created")} ${formatTime(new Date().toISOString())}\n\n${lines.join("\n\n")}\n`;
}

const esc = (s: string) => s.replace(/[&<>"']/g, (c) => `&#${c.charCodeAt(0)};`);

/** Standalone report: opens in any browser, no external assets. */
export function toHtml(entries: LogEntry[], disks: Disk[]): string {
  const color = { ok: "#15803d", warn: "#b45309", error: "#b91c1c" };
  const diskRows = disks
    .map((d) => `<tr><td>Disk ${d.number}</td><td>${esc(d.model)}</td><td>${esc(d.serial)}</td><td>${formatBytes(d.sizeBytes)}</td><td>${esc(d.diagnosis.title)}</td></tr>`)
    .join("");
  const logRows = entries
    .map((e) => `<tr><td>${esc(formatTime(e.time))}</td><td>${esc(e.action)}</td><td style="color:${color[e.status]};font-weight:600">${statusLabel(e.status)}</td><td>${esc(e.detail)}</td></tr>`)
    .join("");
  return `<!doctype html>
<html lang="${getLang()}"><head><meta charset="utf-8"><meta name="viewport" content="width=device-width,initial-scale=1">
<title>${t("Laporan DiskRescue", "DiskRescue report")}</title>
<style>body{font:14px/1.5 system-ui,sans-serif;color:#111;max-width:1000px;margin:2rem auto;padding:0 1rem}
table{border-collapse:collapse;width:100%;margin-bottom:2rem}th,td{text-align:left;padding:.4rem .6rem;border-bottom:1px solid #ddd;vertical-align:top}
th{background:#f3f4f6}h1{margin-bottom:0}.muted{color:#555}</style></head>
<body><h1>${t("Laporan DiskRescue", "DiskRescue report")}</h1><p class="muted">${t("Dibuat", "Created")} ${esc(formatTime(new Date().toISOString()))}</p>
<h2>${t("Disk", "Disks")}</h2><table><tr><th>Disk</th><th>Model</th><th>Serial</th><th>${t("Ukuran", "Size")}</th><th>${t("Kondisi", "Condition")}</th></tr>${diskRows}</table>
<h2>${t("Aksi", "Actions")}</h2><table><tr><th>${t("Waktu", "Time")}</th><th>${t("Aksi", "Action")}</th><th>Status</th><th>Detail</th></tr>${logRows}</table>
</body></html>
`;
}
