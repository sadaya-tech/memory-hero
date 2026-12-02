import { useEffect, useRef, useState } from "react";
import { invoke, isTauri } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { Link } from "react-router";
import { AlertTriangle, FileSearch, Pause, Play, Search, Square, Undo2, Wrench } from "lucide-react";
import { Button } from "@/components/ui/button";
import { Table, TableBody, TableCell, TableHead, TableHeader, TableRow } from "@/components/ui/table";
import { StatusBadge } from "@/components/disk/StatusBadge";
import { ConfirmWriteDialog } from "@/components/disk/ConfirmWriteDialog";
import { Term } from "@/components/Term";
import { formatBytes, formatDuration } from "@/lib/format";
import { locale, t } from "@/lib/i18n";
import type { Disk, PartitionCandidate, ScanOutcome, ScanProgress } from "@/lib/types";
import { useApp } from "@/store/app";

/** Planning figure for the time estimate before a scan starts (typical HDD sequential read). */
export const ASSUMED_BYTES_PER_SEC = 100e6;

const sourceLabel = (source: string) =>
  ({
    boot: "Boot sector",
    "backup-boot": t("Boot sector cadangan (yang utama rusak)", "Backup boot sector (primary is damaged)"),
    "gpt-backup": t("Tabel GPT cadangan", "Backup GPT table"),
  })[source] ?? source;

export function LostPartitionScan({ disk }: { disk: Disk }) {
  const gaps = disk.partitions.filter((p) => p.fileSystem === null);
  const gapBytes = gaps.reduce((s, g) => s + g.sizeBytes, 0);
  const [scope, setScope] = useState<"gaps" | "all">(gaps.length > 0 ? "gaps" : "all");
  const [running, setRunning] = useState(false);
  const [paused, setPaused] = useState(false);
  const [progress, setProgress] = useState<ScanProgress | null>(null);
  const [outcome, setOutcome] = useState<ScanOutcome | null>(null);
  const [error, setError] = useState<string | null>(null);
  const startedAt = useRef(0);
  const runningRef = useRef(false);

  useEffect(() => {
    if (!isTauri()) return;
    const unlisten = listen<ScanProgress>("scan-progress", (e) => setProgress(e.payload));
    return () => {
      void unlisten.then((f) => f());
      // Leaving the page stops the scan, so it does not keep the disk busy unseen.
      if (runningRef.current) void invoke("cancel_scan");
    };
  }, []);

  const scanBytes = scope === "gaps" ? gapBytes : disk.sizeBytes;

  async function start() {
    setOutcome(null);
    setError(null);
    setPaused(false);
    setProgress({ doneBytes: 0, totalBytes: scanBytes, badSectors: 0, found: 0 });
    startedAt.current = performance.now();
    setRunning(true);
    runningRef.current = true;
    useApp.setState({ runningOperation: t(`Mencari partisi hilang di Disk ${disk.number}`, `Searching for lost partitions on Disk ${disk.number}`) });
    try {
      const ranges = scope === "gaps" ? gaps.map((g) => [g.offsetBytes, g.sizeBytes]) : [];
      const o = await invoke<ScanOutcome>("scan_partitions", { source: { kind: "disk", number: disk.number }, ranges });
      setOutcome(o);
      const lost = o.candidates.filter((c) => !c.inTable).length;
      useApp.getState().addLog({
        action: t(`Cari partisi hilang Disk ${disk.number}`, `Lost partition search, Disk ${disk.number}`),
        status: o.cancelled || o.badSectors ? "warn" : "ok",
        detail: t(
          `${scope === "gaps" ? "Ruang kosong" : "Seluruh disk"}: ${o.candidates.length} partisi ditemukan, ${lost} tidak ada di tabel${o.badSectors ? `, ${o.badSectors} sektor tidak terbaca` : ""}${o.cancelled ? ", dihentikan sebelum selesai" : ""}.`,
          `${scope === "gaps" ? "Unallocated space" : "Whole disk"}: ${o.candidates.length} partition(s) found, ${lost} not in the table${o.badSectors ? `, ${o.badSectors} unreadable sector(s)` : ""}${o.cancelled ? ", stopped before finishing" : ""}.`,
        ),
      });
    } catch (e) {
      setError(String(e));
      useApp.getState().addLog({ action: t(`Cari partisi hilang Disk ${disk.number}`, `Lost partition search, Disk ${disk.number}`), status: "error", detail: String(e) });
    } finally {
      setRunning(false);
      runningRef.current = false;
      useApp.setState({ runningOperation: null });
    }
  }

  function togglePause() {
    void invoke("pause_scan", { paused: !paused });
    setPaused(!paused);
  }

  return (
    <section className="rounded-xl border bg-card p-5">
      <h2 className="flex items-center gap-2 font-medium">
        <Search className="size-4 text-muted-foreground" aria-hidden />
        {t("Cari partisi hilang", "Find lost partitions")}
      </h2>
      <p className="mt-2 text-sm leading-relaxed text-muted-foreground">
        {t("Memindai disk untuk mencari", "Scans the disk for NTFS, exFAT and FAT32")}{" "}
        <Term tip={t("Sektor pertama sebuah partisi yang berisi informasi ukuran dan jenis filesystem. Windows juga menyimpan salinan cadangannya.", "The first sector of a partition, holding its size and filesystem type. Windows also keeps a backup copy.")}>
          {t("boot sector", "boot sectors")}
        </Term>{" "}
        {t("NTFS, exFAT, dan FAT32 yang tidak tercatat di tabel partisi. Hanya membaca, tidak ada yang ditulis ke disk.", "that are not in the partition table. Read-only: nothing is written to the disk.")}
      </p>

      {!running && (
        <div className="mt-4 flex flex-col gap-3">
          {gaps.length > 0 && (
            <fieldset className="flex flex-col gap-2 text-sm">
              <legend className="sr-only">{t("Bagian yang dipindai", "Area to scan")}</legend>
              <ScopeOption checked={scope === "gaps"} onChange={() => setScope("gaps")} label={t(`Ruang kosong saja (${formatBytes(gapBytes)})`, `Unallocated space only (${formatBytes(gapBytes)})`)}
                hint={t(`Disarankan. Partisi yang terhapus biasanya ada di sini. Perkiraan ${formatDuration(gapBytes / ASSUMED_BYTES_PER_SEC)}.`, `Recommended. Deleted partitions are usually here. About ${formatDuration(gapBytes / ASSUMED_BYTES_PER_SEC)}.`)} />
              <ScopeOption checked={scope === "all"} onChange={() => setScope("all")} label={t(`Seluruh disk (${formatBytes(disk.sizeBytes)})`, `Whole disk (${formatBytes(disk.sizeBytes)})`)}
                hint={t(`Lebih teliti. Perkiraan ${formatDuration(disk.sizeBytes / ASSUMED_BYTES_PER_SEC)}.`, `More thorough. About ${formatDuration(disk.sizeBytes / ASSUMED_BYTES_PER_SEC)}.`)} />
            </fieldset>
          )}
          {gaps.length === 0 && (
            <p className="text-sm text-muted-foreground">
              {t(
                `Seluruh disk akan dipindai (${formatBytes(disk.sizeBytes)}, perkiraan ${formatDuration(disk.sizeBytes / ASSUMED_BYTES_PER_SEC)}).`,
                `The whole disk will be scanned (${formatBytes(disk.sizeBytes)}, about ${formatDuration(disk.sizeBytes / ASSUMED_BYTES_PER_SEC)}).`,
              )}
            </p>
          )}
          <div className="flex items-center gap-3">
            <Button onClick={start} disabled={!isTauri()}>
              <Search aria-hidden />
              {outcome ? t("Pindai lagi", "Scan again") : t("Mulai pindai", "Start scan")}
            </Button>
            {!isTauri() && <span className="text-sm text-muted-foreground">{t("Hanya tersedia di aplikasi Windows.", "Only available in the Windows app.")}</span>}
          </div>
        </div>
      )}

      {running && progress && <Running foundLabel={t("Boot sector ditemukan", "Boot sectors found")} progress={progress} paused={paused} startedAt={startedAt.current} onPause={togglePause} onStop={() => void invoke("cancel_scan")} />}

      {error && (
        <p role="alert" className="mt-4 flex gap-2 text-sm text-crit">
          <AlertTriangle className="mt-0.5 size-4 shrink-0" aria-hidden />
          {error}
        </p>
      )}

      {outcome && !running && <Results outcome={outcome} disk={disk} />}
    </section>
  );
}

function ScopeOption({ checked, onChange, label, hint }: { checked: boolean; onChange: () => void; label: string; hint: string }) {
  return (
    <label className="flex cursor-pointer gap-3 rounded-lg border p-3 has-[:checked]:border-primary has-[:focus-visible]:ring-2 has-[:focus-visible]:ring-ring">
      <input type="radio" name="scan-scope" className="mt-1 accent-primary" checked={checked} onChange={onChange} />
      <span>
        <span className="font-medium">{label}</span>
        <span className="block text-muted-foreground">{hint}</span>
      </span>
    </label>
  );
}

export function Running({ progress: p, paused, startedAt, onPause, onStop, foundLabel, unit = "bytes" }: {
  progress: ScanProgress; paused: boolean; startedAt: number; onPause: () => void; onStop: () => void; foundLabel: string;
  /** "files": found counts saved files and the bar shows bytes written */
  unit?: "bytes" | "files";
}) {
  const pct = p.totalBytes ? (p.doneBytes / p.totalBytes) * 100 : 0;
  const elapsed = (performance.now() - startedAt) / 1000;
  const speed = elapsed > 0 ? p.doneBytes / elapsed : 0;
  const eta = speed > 0 ? (p.totalBytes - p.doneBytes) / speed : null;
  const stats: [string, string][] = [
    [unit === "files" ? t("Tersalin", "Copied") : t("Terbaca", "Read"), `${formatBytes(p.doneBytes)} / ${formatBytes(p.totalBytes)}`],
    [t("Kecepatan", "Speed"), `${(speed / 1e6).toFixed(1)} MB/s`],
    [t("Sisa waktu", "Time left"), paused ? t("Dijeda", "Paused") : eta === null ? "—" : formatDuration(eta)],
    [t("Sektor rusak", "Bad sectors"), p.badSectors.toLocaleString(locale())],
    [foundLabel, p.found.toLocaleString(locale())],
  ];
  return (
    <div className="mt-4 flex flex-col gap-4">
      <div>
        <div className="mb-1 flex justify-between text-sm">
          <span>{paused ? t("Dijeda", "Paused") : t("Memindai…", "Scanning…")}</span>
          <span className="font-mono">{pct.toFixed(1)}%</span>
        </div>
        <div className="h-3 overflow-hidden rounded-full bg-muted" role="progressbar" aria-valuenow={Math.round(pct)} aria-valuemin={0} aria-valuemax={100}>
          <div className="h-full bg-primary transition-[width] duration-200" style={{ width: `${pct}%` }} />
        </div>
      </div>
      <dl className="grid grid-cols-2 gap-x-6 gap-y-2 text-sm sm:grid-cols-5">
        {stats.map(([k, v], i) => (
          <div key={k}>
            <dt className="text-muted-foreground">{k}</dt>
            <dd className={i === 3 && p.badSectors > 0 ? "font-mono text-crit" : "font-mono"}>{v}</dd>
          </div>
        ))}
      </dl>
      <div className="flex gap-2">
        <Button variant="outline" onClick={onPause}>
          {paused ? <Play aria-hidden /> : <Pause aria-hidden />}
          {paused ? t("Lanjutkan", "Resume") : t("Jeda", "Pause")}
        </Button>
        <Button variant="outline" onClick={onStop}>
          <Square aria-hidden />
          {t("Hentikan", "Stop")}
        </Button>
      </div>
      <p className="text-sm text-muted-foreground">
        {t(
          "Layar dan komputer dijaga tetap menyala sampai proses selesai. Jangan menutup laptop atau menidurkan komputer: proses akan terputus.",
          "The screen and computer are kept awake until this finishes. Do not close the laptop lid or put the computer to sleep: the operation would be interrupted.",
        )}
      </p>
    </div>
  );
}

interface Pending {
  label: string;
  impact: string;
  run: () => Promise<void>;
}

function Results({ outcome: o, disk }: { outcome: ScanOutcome; disk: Disk }) {
  /** candidate offset → backup file of the sectors it replaced */
  const [restored, setRestored] = useState<Map<number, string>>(new Map());
  const [pending, setPending] = useState<Pending | null>(null);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const lost = o.candidates.filter((c) => !c.inTable && !restored.has(c.offsetBytes)).length;
  const fromBackup = o.candidates.filter((c) => c.source === "gpt-backup");

  async function write(label: string, call: () => Promise<string>) {
    setPending(null);
    setError(null);
    setBusy(true);
    useApp.setState({ runningOperation: `${label} (Disk ${disk.number})` });
    try {
      useApp.getState().addLog({ action: `${label} (Disk ${disk.number})`, status: "ok", detail: await call() });
      await useApp.getState().refresh();
    } catch (e) {
      setError(String(e));
      useApp.getState().addLog({ action: `${label} (Disk ${disk.number})`, status: "error", detail: String(e) });
    } finally {
      setBusy(false);
      useApp.setState({ runningOperation: null });
    }
  }

  function askRestore(c: PartitionCandidate) {
    const whole = c.source === "gpt-backup";
    setPending({
      label: t("Kembalikan partisi", "Restore partition"),
      impact: whole
        ? t(
            `Tabel GPT utama di awal disk akan dibangun ulang dari salinan cadangan di akhir disk, sehingga ${fromBackup.length} partisi di dalamnya kembali terlihat. Isi partisi tidak disentuh. Sektor lama disimpan dulu ke file cadangan, jadi langkah ini bisa dibatalkan.`,
            `The primary GPT at the start of the disk will be rebuilt from the backup copy at the end, so the ${fromBackup.length} partition(s) in it become visible again. Partition contents are not touched. The old sectors are saved to a backup file first, so this can be undone.`,
          )
        : t(
            `Partisi ${c.fileSystem} di ${formatBytes(c.offsetBytes)} (${formatBytes(c.sizeBytes)}) akan ditambahkan ke tabel partisi ${o.table.style === "RAW" ? "MBR baru" : o.table.style}. Hanya sektor tabel partisi yang diubah; isi partisi tidak disentuh. Sektor lama disimpan dulu ke file cadangan, jadi langkah ini bisa dibatalkan.`,
            `The ${c.fileSystem} partition at ${formatBytes(c.offsetBytes)} (${formatBytes(c.sizeBytes)}) will be added to the ${o.table.style === "RAW" ? "new MBR" : o.table.style} partition table. Only partition table sectors change; partition contents are not touched. The old sectors are saved to a backup file first, so this can be undone.`,
          ) +
          (c.source === "backup-boot"
            ? t(
                " Boot sector utama partisi ini rusak, jadi Windows kemungkinan tetap melihatnya sebagai RAW; salin file pentingnya lewat Cari file dulu.",
                " This partition's primary boot sector is damaged, so Windows will probably still show it as RAW; copy the important files out with Find files first.",
              )
            : ""),
      run: () =>
        write(t("Mengembalikan partisi", "Restoring partition"), async () => {
          const backup = await invoke<string>("restore_partition", {
            number: disk.number,
            want: { offsetBytes: c.offsetBytes, sizeBytes: c.sizeBytes, fileSystem: c.fileSystem },
          });
          setRestored((m) => new Map([...m, ...(whole ? fromBackup : [c]).map((x) => [x.offsetBytes, backup] as const)]));
          return whole
            ? t(`Tabel GPT utama dibangun ulang dari cadangan. Cadangan sektor lama: ${backup}.`, `Primary GPT rebuilt from the backup. Old sectors saved to: ${backup}.`)
            : t(
                `Partisi ${c.fileSystem} di ${formatBytes(c.offsetBytes)} (${formatBytes(c.sizeBytes)}) ditambahkan ke tabel. Cadangan sektor lama: ${backup}.`,
                `${c.fileSystem} partition at ${formatBytes(c.offsetBytes)} (${formatBytes(c.sizeBytes)}) added to the table. Old sectors saved to: ${backup}.`,
              );
        }),
    });
  }

  function askUndo(backup: string) {
    setPending({
      label: t("Batalkan pemulihan partisi", "Undo partition restore"),
      impact: t(
        `Sektor tabel partisi dikembalikan persis seperti sebelum partisi dipulihkan (dari ${backup}). Isi partisi tidak disentuh.`,
        `The partition table sectors are put back exactly as they were before the restore (from ${backup}). Partition contents are not touched.`,
      ),
      run: () =>
        write(t("Membatalkan pemulihan partisi", "Undoing partition restore"), async () => {
          await invoke("undo_restore", { number: disk.number, backup });
          setRestored((m) => new Map([...m].filter(([, b]) => b !== backup)));
          return t(`Sektor tabel partisi dikembalikan dari ${backup}.`, `Partition table sectors put back from ${backup}.`);
        }),
    });
  }

  return (
    <div className="mt-4 flex flex-col gap-3 text-sm">
      {o.cancelled && <p className="text-warn">{t("Pemindaian dihentikan. Hasil di bawah hanya dari bagian yang sudah dipindai.", "Scan stopped. The results below only cover the part that was scanned.")}</p>}
      {o.table.fromBackup && (
        <p>{t("Tabel GPT utama rusak, tetapi tabel cadangan di akhir disk masih utuh. Partisi di bawah ini bisa dikembalikan dari tabel cadangan tersebut.", "The primary GPT is damaged, but the backup table at the end of the disk is intact. The partitions below can be restored from it.")}</p>
      )}
      {o.badSectors > 0 && (
        <p className="text-crit">
          {t(
            `Ada ${o.badSectors.toLocaleString(locale())} sektor yang tidak bisa dibaca. Sebaiknya buat image disk ini dulu sebelum langkah berikutnya.`,
            `${o.badSectors.toLocaleString(locale())} sector(s) could not be read. Make an image of this disk before going further.`,
          )}
        </p>
      )}
      <p className="font-medium">
        {o.candidates.length === 0
          ? t("Tidak ditemukan partisi di bagian yang dipindai.", "No partitions found in the scanned area.")
          : lost === 0
            ? t("Semua partisi yang ditemukan sudah tercatat di tabel partisi.", "Every partition found is already in the partition table.")
            : t(`${lost} partisi hilang ditemukan.`, `${lost} lost partition(s) found.`)}
      </p>
      {o.candidates.length > 0 && (
        <div className="rounded-lg border">
          <Table>
            <TableHeader>
              <TableRow>
                <TableHead className="pl-4">Filesystem</TableHead>
                <TableHead className="text-right">Offset</TableHead>
                <TableHead className="text-right">{t("Ukuran", "Size")}</TableHead>
                <TableHead>{t("Ditemukan dari", "Found via")}</TableHead>
                <TableHead>Status</TableHead>
                <TableHead className="pr-4"><span className="sr-only">{t("Aksi", "Actions")}</span></TableHead>
              </TableRow>
            </TableHeader>
            <TableBody>
              {o.candidates.map((c) => {
                const backup = restored.get(c.offsetBytes);
                return (
                  <TableRow key={c.offsetBytes}>
                    <TableCell className="pl-4">{c.fileSystem}</TableCell>
                    <TableCell className="text-right font-mono">{formatBytes(c.offsetBytes)}</TableCell>
                    <TableCell className="text-right font-mono">{formatBytes(c.sizeBytes)}</TableCell>
                    <TableCell>{sourceLabel(c.source)}</TableCell>
                    <TableCell>
                      {c.inTable ? <StatusBadge status="ok" label={t("Ada di tabel", "In table")} />
                        : backup ? <StatusBadge status="ok" label={t("Dikembalikan", "Restored")} />
                        : <StatusBadge status="warn" label={t("Hilang", "Lost")} />}
                    </TableCell>
                    <TableCell className="pr-4">
                      <div className="flex justify-end gap-2">
                        {!c.inTable && !backup && (
                          <Button asChild size="sm" variant="outline">
                            <Link to={`/recovery?disk=${disk.number}&offset=${c.offsetBytes}&size=${c.sizeBytes}&fs=${c.fileSystem}`}><FileSearch aria-hidden />{t("Cari file", "Find files")}</Link>
                          </Button>
                        )}
                        {!c.inTable && !backup && (
                          <Button size="sm" variant="outline" disabled={busy || disk.isSystem} onClick={() => askRestore(c)}>
                            <Wrench aria-hidden />{t("Kembalikan", "Restore")}
                          </Button>
                        )}
                        {backup && (
                          <Button size="sm" variant="outline" disabled={busy} onClick={() => askUndo(backup)}>
                            <Undo2 aria-hidden />{t("Batalkan", "Undo")}
                          </Button>
                        )}
                      </div>
                    </TableCell>
                  </TableRow>
                );
              })}
            </TableBody>
          </Table>
        </div>
      )}
      {error && (
        <p role="alert" className="flex gap-2 text-crit">
          <AlertTriangle className="mt-0.5 size-4 shrink-0" aria-hidden />
          {error}
        </p>
      )}
      {restored.size > 0 && (
        <p>
          {t(
            "Partisi sudah tercatat lagi di tabel. Jika belum muncul di File Explorer, cabut-pasang disk atau restart. Cadangan sektor lama:",
            "The partition is back in the table. If it does not show up in File Explorer yet, replug the disk or restart. Old sectors saved to:",
          )}{" "}
          <span className="font-mono">{[...new Set(restored.values())].join(", ")}</span>
        </p>
      )}
      {lost > 0 && (
        <p className="text-muted-foreground">
          {disk.isSystem
            ? t("Ini disk sistem (tempat Windows berjalan), jadi DiskRescue tidak mengubah tabel partisinya.", "This is the system disk (where Windows runs), so DiskRescue does not change its partition table.")
            : t(
                "Jika ragu, cari file dulu dan salin ke disk lain sebelum mengembalikan partisi. Jangan membuat partisi baru atau memformat disk ini.",
                "If unsure, find the files and copy them to another disk before restoring the partition. Do not create new partitions or format this disk.",
              )}
        </p>
      )}
      {pending && (
        <ConfirmWriteDialog disk={disk} actionLabel={pending.label} impact={pending.impact} open onOpenChange={(open) => !open && setPending(null)}
          onConfirm={() => void pending.run()} />
      )}
    </div>
  );
}
