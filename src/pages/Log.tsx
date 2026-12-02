import { useState } from "react";
import { invoke, isTauri } from "@tauri-apps/api/core";
import { AlertTriangle, FileCode, FileText, Trash2 } from "lucide-react";
import { Button } from "@/components/ui/button";
import { Table, TableBody, TableCell, TableHead, TableHeader, TableRow } from "@/components/ui/table";
import { StatusBadge } from "@/components/disk/StatusBadge";
import { t } from "@/lib/i18n";
import { formatTime, statusLabel, toHtml, toText } from "@/lib/log";
import type { Status } from "@/lib/types";
import { useApp } from "@/store/app";
import { PageHeader } from "./PageHeader";

const BADGE: Record<string, Status> = { ok: "ok", warn: "warn", error: "crit" };

export function Log() {
  const log = useApp((s) => s.log);
  const disks = useApp((s) => s.disks);
  const clearLog = useApp((s) => s.clearLog);
  const [saved, setSaved] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [confirmClear, setConfirmClear] = useState(false);

  async function save(ext: "txt" | "html") {
    setError(null);
    setSaved(null);
    const contents = ext === "txt" ? toText(log) : toHtml(log, disks);
    const name = `DiskRescue-log-${new Date().toISOString().slice(0, 19).replace(/[:T]/g, "-")}.${ext}`;
    if (!isTauri()) {
      // Plain browser (dev): a normal download.
      const a = document.createElement("a");
      a.href = URL.createObjectURL(new Blob([contents], { type: ext === "txt" ? "text/plain" : "text/html" }));
      a.download = name;
      a.click();
      URL.revokeObjectURL(a.href);
      return;
    }
    try {
      setSaved(await invoke<string>("save_export", { name, contents }));
    } catch (e) {
      setError(String(e));
    }
  }

  return (
    <div className="mx-auto flex max-w-6xl flex-col gap-6 p-8">
      <PageHeader title="Log" subtitle={t("Catatan setiap pemindaian, pemulihan, image, dan perubahan pada disk.", "A record of every scan, recovery, image and change made to a disk.")} />
      <section className="flex flex-col gap-4 rounded-xl border bg-card p-5">
        <div className="flex flex-wrap items-center gap-2">
          <Button variant="outline" onClick={() => void save("txt")} disabled={!log.length}><FileText aria-hidden />{t("Ekspor .txt", "Export .txt")}</Button>
          <Button variant="outline" onClick={() => void save("html")} disabled={!log.length}><FileCode aria-hidden />{t("Ekspor laporan HTML", "Export HTML report")}</Button>
          <span className="flex-1" />
          {confirmClear ? (
            <>
              <span className="text-sm">{t(`Hapus semua ${log.length} catatan?`, `Delete all ${log.length} entries?`)}</span>
              <Button variant="outline" onClick={() => setConfirmClear(false)}>{t("Batal", "Cancel")}</Button>
              <Button variant="destructive" onClick={() => { clearLog(); setConfirmClear(false); }}>{t("Hapus", "Delete")}</Button>
            </>
          ) : (
            <Button variant="outline" onClick={() => setConfirmClear(true)} disabled={!log.length}><Trash2 aria-hidden />{t("Hapus log", "Clear log")}</Button>
          )}
        </div>
        {saved && <p className="text-sm">{t("Tersimpan di", "Saved to")} <span className="font-mono">{saved}</span></p>}
        {error && (
          <p role="alert" className="flex gap-2 text-sm text-crit">
            <AlertTriangle className="mt-0.5 size-4 shrink-0" aria-hidden />
            {error}
          </p>
        )}
        {log.length === 0 ? (
          <p className="text-sm text-muted-foreground">{t("Belum ada aksi. Pemindaian, pemulihan file, image disk, dan perubahan tabel partisi akan tercatat di sini.", "No actions yet. Scans, file recovery, disk images and partition table changes will be recorded here.")}</p>
        ) : (
          <div className="max-h-[70vh] overflow-y-auto rounded-lg border">
            <Table>
              <TableHeader>
                <TableRow>
                  <TableHead className="pl-4">{t("Waktu", "Time")}</TableHead>
                  <TableHead>{t("Aksi", "Action")}</TableHead>
                  <TableHead>Status</TableHead>
                  <TableHead className="pr-4">Detail</TableHead>
                </TableRow>
              </TableHeader>
              <TableBody>
                {[...log].reverse().map((e, i) => (
                  <TableRow key={`${e.time}-${i}`}>
                    <TableCell className="whitespace-nowrap pl-4 align-top font-mono text-xs">{formatTime(e.time)}</TableCell>
                    <TableCell className="align-top">{e.action}</TableCell>
                    <TableCell className="align-top"><StatusBadge status={BADGE[e.status]} label={statusLabel(e.status)} /></TableCell>
                    <TableCell className="whitespace-normal break-words pr-4 align-top text-muted-foreground">{e.detail}</TableCell>
                  </TableRow>
                ))}
              </TableBody>
            </Table>
          </div>
        )}
      </section>
    </div>
  );
}
