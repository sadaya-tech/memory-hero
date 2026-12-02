import { useEffect, useRef, useState } from "react";
import { useLocation, useSearchParams } from "react-router";
import { invoke, isTauri } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { AlertTriangle, Copy } from "lucide-react";
import { Button } from "@/components/ui/button";
import { FolderInput } from "@/components/FolderInput";
import { Running } from "@/components/disk/LostPartitionScan";
import { destProblem } from "@/lib/dest";
import { formatBytes } from "@/lib/format";
import { locale, t } from "@/lib/i18n";
import type { Disk, ImagingOutcome, ScanProgress } from "@/lib/types";
import { useApp } from "@/store/app";
import { PageHeader } from "./PageHeader";

/** Same disk + same folder → same file name, which is what lets a stopped run resume. */
export function imageName(d: Disk) {
  return `Disk-${d.model}-${d.serial}`.replace(/[^\w.-]+/g, "_") + ".img";
}

export function Imaging() {
  const disks = useApp((s) => s.disks);
  const [params] = useSearchParams();
  const [diskNo, setDiskNo] = useState<number | undefined>(params.get("disk") ? Number(params.get("disk")) : disks[0]?.number);
  const disk = disks.find((d) => d.number === diskNo);
  const [dest, setDest] = useState("");
  const [running, setRunning] = useState(false);
  const [paused, setPaused] = useState(false);
  const [progress, setProgress] = useState<ScanProgress | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [result, setResult] = useState<ImagingOutcome | null>(null);
  const startedAt = useRef(0);
  const busy = useRef(false);

  useEffect(() => {
    if (disks.length && !disk) setDiskNo(disks[0].number);
  }, [disks, disk]);

  // Kept mounted between visits; "Create disk image" links arrive as new params.
  const { pathname } = useLocation();
  const paramDisk = params.get("disk");
  useEffect(() => {
    if (pathname === "/imaging" && !running && paramDisk) setDiskNo(Number(paramDisk));
    // eslint-disable-next-line react-hooks/exhaustive-deps -- only when the link changes
  }, [pathname, paramDisk]);

  useEffect(() => {
    if (!isTauri()) return;
    const unlisten = listen<ScanProgress>("scan-progress", (e) => setProgress(e.payload));
    return () => {
      void unlisten.then((f) => f());
      if (busy.current) void invoke("cancel_scan");
    };
  }, []);

  const destError = destProblem(dest, disk);
  const file = disk && !destError ? `${dest.trim().replace(/[\\/]+$/, "")}\\${imageName(disk)}` : null;

  async function start() {
    if (!disk || !file) return;
    setError(null);
    setResult(null);
    setPaused(false);
    setProgress({ doneBytes: 0, totalBytes: disk.sizeBytes, badSectors: 0, found: 0 });
    startedAt.current = performance.now();
    setRunning(true);
    busy.current = true;
    useApp.setState({ runningOperation: `Image Disk ${disk.number}` });
    try {
      const o = await invoke<ImagingOutcome>("image_disk", { number: disk.number, dest: file, diskId: `${disk.model} ${disk.serial}` });
      setResult(o);
      const complete = !o.cancelled && o.pendingBytes === 0;
      useApp.getState().addLog({
        action: `Image Disk ${disk.number}`,
        status: complete && !o.badSectors ? "ok" : "warn",
        detail: t(
          `${complete ? "Selesai" : `Belum selesai, sisa ${formatBytes(o.pendingBytes)}`}${o.resumed ? " (dilanjutkan)" : ""}: ${file}${o.badSectors ? `. ${o.badSectors} sektor tidak terbaca, daftar di ${o.mapPath}` : ""}.`,
          `${complete ? "Complete" : `Not finished, ${formatBytes(o.pendingBytes)} left`}${o.resumed ? " (resumed)" : ""}: ${file}${o.badSectors ? `. ${o.badSectors} unreadable sector(s), listed in ${o.mapPath}` : ""}.`,
        ),
      });
    } catch (e) {
      setError(String(e));
      useApp.getState().addLog({ action: `Image Disk ${disk.number}`, status: "error", detail: String(e) });
    } finally {
      setRunning(false);
      busy.current = false;
      useApp.setState({ runningOperation: null });
    }
  }

  function togglePause() {
    void invoke("pause_scan", { paused: !paused });
    setPaused(!paused);
  }

  return (
    <div className="mx-auto flex max-w-6xl flex-col gap-6 p-8">
      <PageHeader title="Disk Imaging" subtitle={t("Salin seluruh disk ke satu file .img di disk lain. Disk sumber hanya dibaca.", "Copy a whole disk into one .img file on another disk. The source disk is only read.")} />

      <section className="rounded-xl border bg-card p-5">
        <h2 className="font-medium">{t("Buat image", "Create image")}</h2>
        <p className="mt-1 text-sm text-muted-foreground">
          {t(
            "Untuk disk yang mulai rusak: salin sekali selagi masih bisa dibaca, lalu pulihkan file dari salinannya. Bagian yang gagal dibaca dilewati dulu dan dicoba ulang per sektor di akhir. Jika terhenti, jalankan lagi dengan disk dan folder yang sama untuk melanjutkan.",
            "For a disk that is starting to fail: copy it once while it still reads, then recover files from the copy. Areas that fail are skipped first and retried sector by sector at the end. If it stops, run it again with the same disk and folder to continue.",
          )}
        </p>
        <div className="mt-4 grid gap-4 sm:grid-cols-2">
          <label className="flex flex-col gap-1.5 text-sm">
            {t("Disk sumber", "Source disk")}
            <select className="h-9 rounded-md border bg-transparent px-2 dark:bg-input/30" value={diskNo ?? ""} disabled={running}
              onChange={(e) => setDiskNo(Number(e.target.value))}>
              {disks.map((d) => <option key={d.number} value={d.number}>Disk {d.number} · {d.model} · {formatBytes(d.sizeBytes)}</option>)}
            </select>
          </label>
          <div className="flex flex-col gap-1.5 text-sm">
            <label htmlFor="image-dest">{t("Folder tujuan", "Destination folder")}</label>
            <FolderInput id="image-dest" placeholder={t("E:\\Image Disk", "E:\\Disk Images")} label={t("Folder tujuan", "Destination folder")}
              invalid={!!dest && !!destError} value={dest} disabled={running} onChange={setDest} />
            {dest && destError && <p className="text-crit">{destError}</p>}
          </div>
        </div>
        {disk && (
          <p className="mt-3 text-sm text-muted-foreground">
            {t(`Butuh ruang kosong ${formatBytes(disk.sizeBytes)} di tujuan.`, `Needs ${formatBytes(disk.sizeBytes)} of free space at the destination.`)}{file && <> File: <span className="font-mono">{file}</span></>}
          </p>
        )}
        {!running && (
          <div className="mt-4 flex items-center gap-3">
            <Button onClick={start} disabled={!isTauri() || !file}>
              <Copy aria-hidden />
              {t("Mulai / lanjutkan image", "Start / resume image")}
            </Button>
            {!isTauri() && <span className="text-sm text-muted-foreground">{t("Hanya tersedia di aplikasi Windows.", "Only available in the Windows app.")}</span>}
          </div>
        )}
        {running && progress && (
          <Running foundLabel={t("Area ditunda", "Areas deferred")} progress={progress} paused={paused} startedAt={startedAt.current} onPause={togglePause} onStop={() => void invoke("cancel_scan")} />
        )}
        {error && (
          <p role="alert" className="mt-4 flex gap-2 text-sm text-crit">
            <AlertTriangle className="mt-0.5 size-4 shrink-0" aria-hidden />
            {error}
          </p>
        )}
        {result && file && <Summary o={result} file={file} />}
      </section>
    </div>
  );
}

function Summary({ o, file }: { o: ImagingOutcome; file: string }) {
  const complete = !o.cancelled && o.pendingBytes === 0;
  return (
    <div className="mt-4 flex flex-col gap-2 text-sm">
      <p className="font-medium">
        {complete ? t("Image selesai", "Image complete") : t("Image belum selesai", "Image not finished")}
        {o.resumed && t(" (dilanjutkan dari sesi sebelumnya)", " (resumed from an earlier run)")}: <span className="font-mono">{file}</span>
      </p>
      {!complete && <p className="text-warn">{t(`Sisa ${formatBytes(o.pendingBytes)}. Tekan tombol lagi dengan disk dan folder yang sama untuk melanjutkan.`, `${formatBytes(o.pendingBytes)} left. Press the button again with the same disk and folder to continue.`)}</p>}
      {o.badSectors > 0
        ? <p className="text-crit">{t(`${o.badSectors.toLocaleString(locale())} sektor tidak terbaca dan diisi nol di image. Daftarnya ada di`, `${o.badSectors.toLocaleString(locale())} unreadable sector(s) were filled with zeros in the image. The list is in`)} <span className="font-mono">{o.mapPath}</span>.</p>
        : complete && <p className="text-ok">{t("Semua sektor terbaca.", "Every sector was read.")}</p>}
    </div>
  );
}
