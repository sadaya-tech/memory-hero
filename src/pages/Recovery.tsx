import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { useLocation, useSearchParams } from "react-router";
import { convertFileSrc, invoke, isTauri } from "@tauri-apps/api/core";
import { open } from "@tauri-apps/plugin-dialog";
import { listen } from "@tauri-apps/api/event";
import { AlertTriangle, ArrowDown, ArrowUp, ArrowUpDown, FileSearch, FolderDown, FolderOpen, Save } from "lucide-react";
import { Button } from "@/components/ui/button";
import { Input } from "@/components/ui/input";
import { Table, TableBody, TableCell, TableHead, TableHeader, TableRow } from "@/components/ui/table";
import { StatusBadge } from "@/components/disk/StatusBadge";
import { FilePreview } from "@/components/FilePreview";
import { FolderInput } from "@/components/FolderInput";
import { ASSUMED_BYTES_PER_SEC, Running } from "@/components/disk/LostPartitionScan";
import { destProblem } from "@/lib/dest";
import { dedupe, extOf, kindLabel, kindOf, type Kind } from "@/lib/filetype";
import { formatBytes, formatDuration } from "@/lib/format";
import { locale, t } from "@/lib/i18n";
import { parseSession, sessionDisk, sessionName, type Session } from "@/lib/session";
import type { DeepScanOutcome, Disk, FoundFile, Partition, QuickScanOutcome, RecoverOutcome, RecoveryChance, ScanProgress, Status } from "@/lib/types";
import { cn } from "@/lib/utils";
import { useApp } from "@/store/app";
import { PageHeader } from "./PageHeader";

/** Rows rendered at once; selection still covers every match. */
const MAX_ROWS = 500;

const chance = (c: RecoveryChance): { status: Status; label: string } =>
  ({
    good: { status: "ok" as Status, label: t("Bagus", "Good") },
    partial: { status: "warn" as Status, label: t("Sebagian", "Partial") },
    poor: { status: "crit" as Status, label: t("Kemungkinan tertimpa", "Likely overwritten") },
    fragmented: { status: "warn" as Status, label: t("Mungkin terfragmentasi", "Maybe fragmented") },
    unknown: { status: "unknown" as Status, label: t("Tidak diketahui", "Unknown") },
  })[c];

interface Volume {
  key: string;
  label: string;
  offset: number;
  size: number;
  fs?: string | null;
}

type Mode = "quick" | "deep";

/** What Deep Scan (src-tauri/src/carve.rs) can find, as the extensions it reports. */
const DEEP_TYPES = ["jpg", "png", "webp", "pdf", "docx", "xlsx", "pptx", "zip", "mp4", "mov", "avi", "wav"];

/** `Disk.number` of an image file opened as the source; its path is kept in `serial`. */
const IMAGE = -1;

/** An image file as a read-only "disk", so volumes, sessions and the destination check work unchanged. */
async function imageDisk(path: string): Promise<Disk> {
  const l = await invoke<{ sizeBytes: number; partitions: Partition[] }>("image_layout", { path });
  return {
    number: IMAGE, model: path.split(/[\\/]/).pop() || path, serial: path, firmware: "", busType: "Unknown", mediaType: "Unknown",
    sizeBytes: l.sizeBytes, logicalSectorSize: 512, physicalSectorSize: 512, partitionStyle: "RAW", isOffline: false, isReadOnly: true,
    isSystem: false, healthScore: null, partitions: l.partitions, smart: [], trim: null,
    diagnosis: { status: "unknown", title: "", whatHappened: "", recommendation: "" },
  };
}

const sourceOf = (d: Disk) => (d.number === IMAGE ? { kind: "image", path: d.serial } : { kind: "disk", number: d.number });
const sourceName = (d: Disk) => (d.number === IMAGE ? d.model : `Disk ${d.number}`);

function volumesOf(disk: Disk | undefined, extra: { offset: number; size: number; fs: string } | null, mode: Mode): Volume[] {
  const vols: Volume[] = (disk?.partitions ?? [])
    .filter((p) => p.fileSystem !== null || mode === "deep")
    .map((p) => ({
      key: String(p.offsetBytes),
      offset: p.offsetBytes,
      size: p.sizeBytes,
      fs: p.fileSystem,
      label: p.fileSystem === null
        ? t(`Ruang kosong di ${formatBytes(p.offsetBytes)} · ${formatBytes(p.sizeBytes)}`, `Unallocated at ${formatBytes(p.offsetBytes)} · ${formatBytes(p.sizeBytes)}`)
        : `${p.driveLetter ? `${p.driveLetter}: ` : ""}${p.label ?? p.typeName} · ${p.fileSystem} · ${formatBytes(p.sizeBytes)}`,
    }));
  if (extra && !vols.some((v) => v.offset === extra.offset)) {
    vols.unshift({ key: String(extra.offset), ...extra, label: t(`Partisi ${extra.fs} hilang di ${formatBytes(extra.offset)} · ${formatBytes(extra.size)}`, `Lost ${extra.fs} partition at ${formatBytes(extra.offset)} · ${formatBytes(extra.size)}`) });
  }
  if (disk && mode === "deep") vols.push({ key: "all", offset: 0, size: disk.sizeBytes, label: t(`Seluruh disk · ${formatBytes(disk.sizeBytes)}`, `Whole disk · ${formatBytes(disk.sizeBytes)}`) });
  return vols;
}

/** Carved hits shown in the same table as Quick Scan results; the folder groups them by type. */
function carvedAsFiles(o: DeepScanOutcome): FoundFile[] {
  return o.files.map((f) => ({ id: f.offset, name: `f${Math.floor(f.offset / 512)}.${f.ext}`, dir: f.ext, size: f.size, modified: null, deleted: !f.exists, chance: "unknown", hash: f.hash }));
}

export function Recovery() {
  const disks = useApp((s) => s.disks);
  const [params] = useSearchParams();
  const lostFromUrl = () => (params.get("offset") ? { offset: Number(params.get("offset")), size: Number(params.get("size") ?? 0), fs: params.get("fs") ?? "NTFS" } : null);
  const [lost, setLost] = useState(lostFromUrl);
  const [diskNo, setDiskNo] = useState<number | undefined>(params.get("disk") ? Number(params.get("disk")) : disks[0]?.number);
  const [image, setImage] = useState<Disk | null>(null);
  const disk = diskNo === IMAGE ? image ?? undefined : disks.find((d) => d.number === diskNo);
  const [mode, setMode] = useState<Mode>("quick");
  const volumes = volumesOf(disk, lost, mode);
  const [volKey, setVolKey] = useState<string | undefined>(lost ? String(lost.offset) : undefined);
  const vol = volumes.find((v) => v.key === volKey) ?? volumes.find((v) => v.fs === "NTFS") ?? volumes[0];
  const [includeExisting, setIncludeExisting] = useState(false);
  const [deepTypes, setDeepTypes] = useState<string[]>(DEEP_TYPES);

  const [phase, setPhase] = useState<"idle" | "scanning" | "recovering">("idle");
  const [paused, setPaused] = useState(false);
  const [progress, setProgress] = useState<ScanProgress | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [scan, setScan] = useState<QuickScanOutcome | null>(null);
  const [scannedVol, setScannedVol] = useState<Volume | null>(null);
  const [scannedMode, setScannedMode] = useState<Mode>("quick");
  const [query, setQuery] = useState("");
  const [sizeSort, setSizeSort] = useState<"desc" | "asc" | null>(null);
  /** "all", a Kind, or "ext:<ext>" */
  const [typeFilter, setTypeFilter] = useState("all");
  const [hideDupes, setHideDupes] = useState(true);
  const [selected, setSelected] = useState<Set<number>>(new Set());
  const [dest, setDest] = useState("");
  const [recovered, setRecovered] = useState<RecoverOutcome | null>(null);
  const [preview, setPreview] = useState<FoundFile | null>(null);
  const [sessions, setSessions] = useState<string[]>([]);
  const [sessionPick, setSessionPick] = useState("");
  const [savedSession, setSavedSession] = useState<string | null>(null);
  const startedAt = useRef(0);
  const busy = useRef(false);

  const loadSessionList = () => {
    if (isTauri()) void invoke<string[]>("list_sessions").then(setSessions).catch(() => setSessions([]));
  };
  useEffect(loadSessionList, []);

  // The page stays mounted (keep-alive), so links like "Find files" arrive as new params.
  const { pathname } = useLocation();
  const paramDisk = params.get("disk");
  const paramOffset = params.get("offset");
  useEffect(() => {
    if (pathname !== "/recovery" || phase !== "idle") return;
    if (paramDisk) setDiskNo(Number(paramDisk));
    if (paramOffset) {
      setLost(lostFromUrl());
      setMode("quick");
      setVolKey(paramOffset);
    }
    // eslint-disable-next-line react-hooks/exhaustive-deps -- only when the link changes, not when a job ends
  }, [pathname, paramDisk, paramOffset]);

  useEffect(() => {
    if (!disks.length || disk) return;
    setDiskNo(disks[0].number);
  }, [disks, disk]);

  useEffect(() => {
    if (!isTauri()) return;
    const unlisten = listen<ScanProgress>("scan-progress", (e) => setProgress(e.payload));
    return () => {
      void unlisten.then((f) => f());
      if (busy.current) void invoke("cancel_scan");
    };
  }, []);

  async function job<T>(kind: "scanning" | "recovering", label: string, call: () => Promise<T>): Promise<T | null> {
    setError(null);
    setPaused(false);
    setProgress({ doneBytes: 0, totalBytes: 0, badSectors: 0, found: 0 });
    startedAt.current = performance.now();
    setPhase(kind);
    busy.current = true;
    useApp.setState({ runningOperation: label });
    try {
      return await call();
    } catch (e) {
      setError(String(e));
      useApp.getState().addLog({ action: label, status: "error", detail: String(e) });
      return null;
    } finally {
      setPhase("idle");
      busy.current = false;
      useApp.setState({ runningOperation: null });
    }
  }

  // The backend runs one disk job at a time, so previews queue behind each other.
  const previewQueue = useRef<Promise<unknown>>(Promise.resolve());
  const previewTarget = useMemo(() => {
    if (!disk || !scannedVol || !preview) return null;
    const file = scannedMode === "quick"
      ? { kind: "ntfs", offset: scannedVol.offset, size: scannedVol.size, id: preview.id }
      : { kind: "carved", offset: preview.id, size: preview.size };
    return { source: sourceOf(disk), file };
  }, [disk, scannedVol, scannedMode, preview]);
  const loadPreview = useCallback(
    (max: number) => {
      if (!previewTarget) return Promise.reject(new Error("no file"));
      const p = previewQueue.current.catch(() => {}).then(() => invoke<ArrayBuffer>("preview_file", { ...previewTarget, max }));
      previewQueue.current = p;
      return p;
    },
    [previewTarget],
  );
  const openVideo = useCallback(
    async (mime: string) => {
      if (!previewTarget) throw new Error("no file");
      await invoke("open_video_preview", { ...previewTarget, mime });
      // A new URL per file, so the player never reuses a cached range of the previous video.
      return convertFileSrc(`${previewTarget.file.offset}-${preview?.id}-${Date.now()}`, "preview");
    },
    [previewTarget, preview],
  );

  async function startScan() {
    if (!disk || !vol) return;
    setScan(null);
    setRecovered(null);
    setSelected(new Set());
    setPreview(null);
    setTypeFilter("all");
    const source = sourceOf(disk);
    const r =
      mode === "quick"
        ? await job("scanning", `Quick Scan ${sourceName(disk)}`, () =>
            invoke<QuickScanOutcome>("quick_scan", { source, offset: vol.offset, size: vol.size, includeExisting }),
          )
        : await job("scanning", `Deep Scan ${sourceName(disk)}`, async () => {
            const o = await invoke<DeepScanOutcome>("deep_scan", { source, ranges: vol.key === "all" ? [] : [[vol.offset, vol.size]], types: deepTypes });
            return { ...o, files: carvedAsFiles(o) };
          });
    if (r) {
      useApp.getState().addLog({
        action: `${mode === "quick" ? "Quick" : "Deep"} Scan ${sourceName(disk)}`,
        status: r.cancelled || r.badSectors ? "warn" : "ok",
        detail: t(
          `${vol.label}: ${r.files.length.toLocaleString(locale())} file ditemukan${r.badSectors ? `, ${r.badSectors} sektor tidak terbaca` : ""}${r.cancelled ? ", dihentikan sebelum selesai" : ""}.`,
          `${vol.label}: ${r.files.length.toLocaleString(locale())} file(s) found${r.badSectors ? `, ${r.badSectors} unreadable sector(s)` : ""}${r.cancelled ? ", stopped before finishing" : ""}.`,
        ),
      });
      setScan(r);
      setScannedVol(vol);
      setScannedMode(mode);
    }
  }

  async function openSession() {
    const name = sessionPick || sessions[0];
    if (!name) return;
    setError(null);
    try {
      const s = parseSession(await invoke<string>("load_session", { name }));
      let d = sessionDisk(s, image ? [...disks, image] : disks);
      // Image sessions keep the image path as the serial; reopen it if it is still there.
      if (!d && /^([A-Za-z]:[\\/]|\\\\)/.test(s.disk.serial)) {
        const img = await imageDisk(s.disk.serial).catch(() => null);
        if (img && sessionDisk(s, [img])) {
          setImage(img);
          d = img;
        }
      }
      if (!d)
        throw new Error(
          t(
            `Disk dari sesi ini (${s.disk.model}, serial ${s.disk.serial}) tidak terhubung. Hubungkan disk itu dulu, lalu buka sesinya lagi.`,
            `The disk from this session (${s.disk.model}, serial ${s.disk.serial}) is not connected. Connect it, then open the session again.`,
          ),
        );
      setDiskNo(d.number);
      setMode(s.mode);
      setVolKey(s.volume.key);
      setScan(s.scan);
      setScannedVol(s.volume);
      setScannedMode(s.mode);
      setSelected(new Set());
      setPreview(null);
      setRecovered(null);
      setSavedSession(null);
      setTypeFilter("all");
      useApp.getState().addLog({
        action: t(`Membuka sesi ${name}`, `Opened session ${name}`),
        status: "ok",
        detail: t(
          `${sourceName(d)}, ${s.volume.label}: ${s.scan.files.length.toLocaleString(locale())} file dari pemindaian ${new Date(s.savedAt).toLocaleString(locale())}.`,
          `${sourceName(d)}, ${s.volume.label}: ${s.scan.files.length.toLocaleString(locale())} file(s) from the scan of ${new Date(s.savedAt).toLocaleString(locale())}.`,
        ),
      });
    } catch (e) {
      setError(e instanceof Error ? e.message : String(e));
    }
  }

  async function saveSession() {
    if (!disk || !scan || !scannedVol) return;
    const s: Session = {
      version: 1,
      savedAt: new Date().toISOString(),
      disk: { model: disk.model, serial: disk.serial, sizeBytes: disk.sizeBytes },
      mode: scannedMode,
      volume: scannedVol,
      scan,
    };
    try {
      const path = await invoke<string>("save_export", { name: sessionName(s), contents: JSON.stringify(s) });
      setSavedSession(path);
      useApp.getState().addLog({
        action: t("Menyimpan sesi", "Saved session"),
        status: "ok",
        detail: t(`${scan.files.length.toLocaleString(locale())} file dari ${sourceName(disk)} disimpan ke ${path}.`, `${scan.files.length.toLocaleString(locale())} file(s) from ${sourceName(disk)} saved to ${path}.`),
      });
      loadSessionList();
    } catch (e) {
      setError(String(e));
    }
  }

  // Files that still exist are hidden unless asked for (Quick Scan only returns them when asked).
  // APFS Quick Scan only lists files that still exist (for copying off a Mac disk), so never hide them.
  const apfsList = scannedMode === "quick" && scannedVol?.fs === "APFS";
  const visible = useMemo(() => (includeExisting || apfsList ? scan?.files ?? [] : (scan?.files ?? []).filter((f) => f.deleted)), [scan, includeExisting, apfsList]);
  // Hidden copies are left out of `shown`, so they are never selected or recovered twice.
  const shown = useMemo(() => (hideDupes ? dedupe(visible) : visible), [visible, hideDupes]);
  const hiddenExisting = (scan?.files.length ?? 0) - visible.length;
  const hiddenDupes = visible.length - shown.length;
  const types = useMemo(() => {
    const kinds = new Map<Kind, Map<string, number>>();
    for (const f of shown) {
      const exts = kinds.get(kindOf(f.name)) ?? new Map<string, number>();
      kinds.set(kindOf(f.name), exts.set(extOf(f.name), (exts.get(extOf(f.name)) ?? 0) + 1));
    }
    return (["photo", "video", "audio", "document", "archive", "other"] as Kind[])
      .filter((k) => kinds.has(k))
      .map((k) => ({ kind: k, exts: [...kinds.get(k)!].sort((a, b) => b[1] - a[1]) }));
  }, [shown]);
  const matches = useMemo(() => {
    const q = query.trim().toLowerCase();
    const ofType = typeFilter === "all" ? shown : shown.filter((f) => (typeFilter.startsWith("ext:") ? `ext:${extOf(f.name)}` : kindOf(f.name)) === typeFilter);
    const found = q ? ofType.filter((f) => `${f.dir}/${f.name}`.toLowerCase().includes(q)) : ofType;
    // Sorted before the row cap, so "largest first" shows the largest of all matches.
    return sizeSort ? [...found].sort((a, b) => (sizeSort === "asc" ? a.size - b.size : b.size - a.size)) : found;
  }, [shown, query, sizeSort, typeFilter]);
  const picked = useMemo(() => shown.filter((f) => selected.has(f.id)), [shown, selected]);
  const allMatchesPicked = matches.length > 0 && matches.every((f) => selected.has(f.id));
  const destError = destProblem(dest, disk);

  function toggle(ids: number[], on: boolean) {
    setSelected((prev) => {
      const next = new Set(prev);
      for (const id of ids) on ? next.add(id) : next.delete(id);
      return next;
    });
  }

  async function startRecover() {
    if (!disk || !scannedVol || destError) return;
    setRecovered(null);
    const source = sourceOf(disk);
    const path = (f: FoundFile) => `${f.dir.replace(/^\?/, t("_folder tidak diketahui", "_unknown folder"))}/${f.name}`;
    const r = await job("recovering", t(`Memulihkan ${picked.length} file`, `Recovering ${picked.length} file(s)`), () =>
      scannedMode === "quick"
        ? invoke<RecoverOutcome>("recover_files", {
            source, offset: scannedVol.offset, size: scannedVol.size, dest: dest.trim(),
            files: picked.map((f) => ({ id: f.id, path: path(f) })),
          })
        : invoke<RecoverOutcome>("recover_carved", {
            source, dest: dest.trim(),
            files: picked.map((f) => ({ offset: f.id, size: f.size, path: path(f) })),
          }),
    );
    if (r) {
      setRecovered(r);
      useApp.getState().addLog({
        action: t(`Memulihkan file dari ${sourceName(disk)}`, `Recovered files from ${sourceName(disk)}`),
        status: r.cancelled || r.failed.length || r.badSectors ? "warn" : "ok",
        detail: t(
          `${r.saved} dari ${picked.length} file disimpan ke ${dest.trim()}${r.failed.length ? `, ${r.failed.length} gagal` : ""}${r.badSectors ? `, ${r.badSectors} sektor tidak terbaca` : ""}${r.cancelled ? ", dihentikan sebelum selesai" : ""}.`,
          `${r.saved} of ${picked.length} file(s) saved to ${dest.trim()}${r.failed.length ? `, ${r.failed.length} failed` : ""}${r.badSectors ? `, ${r.badSectors} unreadable sector(s)` : ""}${r.cancelled ? ", stopped before finishing" : ""}.`,
        ),
      });
    }
  }

  async function pickImage() {
    const path = await open({ title: t("Pilih file image disk", "Choose a disk image file"), filters: [{ name: "Disk image", extensions: ["img", "dd", "raw", "bin", "iso"] }] });
    if (typeof path !== "string") return;
    setError(null);
    try {
      setImage(await imageDisk(path));
      setDiskNo(IMAGE);
      setVolKey(undefined);
    } catch (e) {
      setError(String(e));
    }
  }

  function togglePause() {
    void invoke("pause_scan", { paused: !paused });
    setPaused(!paused);
  }

  return (
    <div className="mx-auto flex max-w-6xl flex-col gap-6 p-8">
      <PageHeader title="Recovery" subtitle={t("Cari file yang terhapus atau hilang, lalu salin ke disk lain. Disk sumber hanya dibaca.", "Find deleted or lost files and copy them to another disk. The source disk is only read.")} />

      <section className="rounded-xl border bg-card p-5">
        <h2 className="font-medium">{t("1. Pilih cara dan sumber", "1. Choose method and source")}</h2>
        <fieldset className="mt-4 grid gap-2 text-sm sm:grid-cols-2" disabled={phase !== "idle"}>
          <legend className="sr-only">{t("Cara memindai", "Scan method")}</legend>
          <ModeOption checked={mode === "quick"} onChange={() => { setMode("quick"); setVolKey(undefined); }} label="Quick Scan"
            hint={t("Membaca daftar file NTFS, FAT32, exFAT, atau HFS+ (Mac). Cepat, dan nama serta folder asli ikut kembali. Coba ini dulu.", "Reads the NTFS, FAT32, exFAT or HFS+ (Mac) file list. Fast, and original names and folders come back. Try this first.")} />
          <ModeOption checked={mode === "deep"} onChange={() => { setMode("deep"); setVolKey(undefined); }} label="Deep Scan"
            hint={t("Mencari foto, video, dokumen, dan arsip dari isinya, untuk partisi yang terformat atau rusak parah. Lambat; nama file asli tidak kembali.", "Finds photos, videos, documents and archives by their content, for formatted or badly damaged partitions. Slow; original file names do not come back.")} />
        </fieldset>
        <div className="mt-4 grid gap-4 sm:grid-cols-2">
          <label className="flex flex-col gap-1.5 text-sm">
            {t("Disk atau file image", "Disk or image file")}
            <select className="h-9 rounded-md border bg-transparent px-2 dark:bg-input/30" value={diskNo ?? ""} disabled={phase !== "idle"}
              onChange={(e) => {
                if (e.target.value === "pick") return void pickImage();
                setDiskNo(Number(e.target.value));
                setVolKey(undefined);
              }}>
              {disks.map((d) => <option key={d.number} value={d.number}>Disk {d.number} · {d.model} · {formatBytes(d.sizeBytes)}</option>)}
              {image && <option value={IMAGE}>{t("Image", "Image")} · {image.model} · {formatBytes(image.sizeBytes)}</option>}
              {isTauri() && <option value="pick">{t("Pilih file image (.img)…", "Choose an image file (.img)…")}</option>}
            </select>
          </label>
          <label className="flex flex-col gap-1.5 text-sm">
            {t("Partisi", "Partition")}
            <select className="h-9 rounded-md border bg-transparent px-2 dark:bg-input/30" value={vol?.key ?? ""} disabled={phase !== "idle" || !volumes.length}
              onChange={(e) => setVolKey(e.target.value)}>
              {volumes.map((v) => <option key={v.key} value={v.key}>{v.label}</option>)}
            </select>
          </label>
        </div>
        {mode === "deep" && vol && (
          <fieldset className="mt-4 text-sm" disabled={phase !== "idle"}>
            <legend>{t("Jenis yang dicari", "File types to find")}</legend>
            <div className="mt-2 flex flex-wrap gap-x-4 gap-y-2">
              <label className="flex items-center gap-1.5 font-medium">
                <input type="checkbox" className="accent-primary" checked={deepTypes.length === DEEP_TYPES.length}
                  onChange={(e) => setDeepTypes(e.target.checked ? DEEP_TYPES : [])} />
                {t("Semua", "All")}
              </label>
              {DEEP_TYPES.map((e) => (
                <label key={e} className="flex items-center gap-1.5">
                  <input type="checkbox" className="accent-primary" checked={deepTypes.includes(e)}
                    onChange={(ev) => setDeepTypes(ev.target.checked ? DEEP_TYPES.filter((x) => x === e || deepTypes.includes(x)) : deepTypes.filter((x) => x !== e))} />
                  {e.toUpperCase()}
                </label>
              ))}
            </div>
            <p className="mt-2 text-muted-foreground">
              {deepTypes.length === 0
                ? t("Pilih minimal satu jenis file.", "Choose at least one file type.")
                : t(
                    `Perkiraan ${formatDuration(vol.size / ASSUMED_BYTES_PER_SEC)}. Seluruh area tetap dibaca, jadi memilih lebih sedikit jenis tidak mempercepat pemindaian, tapi hasilnya lebih ringkas.`,
                    `About ${formatDuration(vol.size / ASSUMED_BYTES_PER_SEC)}. The whole area is still read, so fewer types do not make the scan faster, but the results are shorter.`,
                  )}
            </p>
          </fieldset>
        )}
        {disk && !volumes.length && (
          <p className="mt-3 text-sm text-muted-foreground">
            {disk.number === IMAGE
              ? t("Tidak ada partisi yang dikenali di image ini. Pakai Deep Scan untuk mencari file dari isinya.", "No recognised partitions in this image. Use Deep Scan to find files by their content.")
              : t("Disk ini tidak punya partisi. Cari partisi hilang dulu di tab Partisi pada halaman disk.", "This disk has no partitions. First look for lost partitions in the Partitions tab of the disk page.")}
          </p>
        )}
        {mode === "quick" && vol?.fs === "APFS" && (
          <p className="mt-3 text-sm text-muted-foreground">
            {t(
              "APFS: Quick Scan menampilkan file yang masih ada, untuk menyalinnya dari disk Mac. Mencari file APFS yang terhapus belum tersedia; untuk itu pakai Deep Scan.",
              "APFS: Quick Scan lists files that still exist, to copy them off a Mac disk. Finding deleted APFS files is not available yet; use Deep Scan for that.",
            )}
          </p>
        )}
        {(vol?.fs === "APFS Encrypted" || vol?.fs === "CoreStorage") && (
          <p role="alert" className="mt-3 flex gap-2 rounded-lg border border-warn/40 bg-warn/10 p-3 text-sm">
            <AlertTriangle className="mt-0.5 size-4 shrink-0 text-warn" aria-hidden />
            <span>
              <strong className="font-medium">{vol.fs === "CoreStorage" ? t("Mungkin terenkripsi (FileVault).", "Possibly encrypted (FileVault).") : t("Volume ini terenkripsi (FileVault).", "This volume is encrypted (FileVault).")}</strong>{" "}
              {t(
                "Tanpa password login macOS atau Recovery Key isinya tidak bisa dibaca; Deep Scan hanya akan menemukan data acak. Disk dari Mac dengan chip T2 atau Apple Silicon tidak bisa dipulihkan dari luar Mac-nya.",
                "Without the macOS login password or Recovery Key its contents cannot be read; Deep Scan would only find random data. Disks from Macs with a T2 chip or Apple Silicon cannot be recovered outside their own Mac.",
              )}
            </span>
          </p>
        )}
        {disk?.trim && (
          <p role="alert" className="mt-3 flex gap-2 rounded-lg border border-warn/40 bg-warn/10 p-3 text-sm">
            <AlertTriangle className="mt-0.5 size-4 shrink-0 text-warn" aria-hidden />
            <span>
              <strong className="font-medium">{t("Peluang pulih rendah karena TRIM.", "Low chance of recovery because of TRIM.")}</strong>{" "}
              {t(
                "Disk ini SSD dan Windows mengirim perintah TRIM, sehingga SSD biasanya sudah mengosongkan isi file terhapus beberapa saat setelah dihapus. File yang ditemukan mungkin hanya berisi nol. Hentikan pemakaian disk ini sekarang supaya sisa data tidak ikut terhapus.",
                "This disk is an SSD and Windows sends it TRIM commands, so the SSD usually wipes a deleted file's contents shortly after deletion. Found files may contain only zeros. Stop using this disk now so the remaining data is not wiped too.",
              )}
            </span>
          </p>
        )}
        <label className="mt-4 flex items-start gap-2 text-sm">
          <input type="checkbox" className="mt-1 accent-primary" checked={includeExisting} onChange={(e) => setIncludeExisting(e.target.checked)} />
          <span>
            {t("Tampilkan juga file yang tidak terhapus", "Also show files that were not deleted")}
            <span className="block text-muted-foreground">
              {mode === "quick"
                ? t("Pilih ini untuk partisi yang tidak bisa dibuka Windows (RAW) atau yang hilang dari tabel partisi.", "Choose this for partitions Windows cannot open (RAW) or that are missing from the partition table.")
                : t("Deep Scan mengenali file yang masih ada hanya di partisi NTFS yang masih terbaca. Di partisi yang terformat, RAW, atau hilang, semua hasil dianggap terhapus.", "Deep Scan can only recognise files that still exist on NTFS partitions that are still readable. On formatted, RAW or lost partitions every result counts as deleted.")}
            </span>
          </span>
        </label>
        {phase === "idle" && (
          <div className="mt-4 flex items-center gap-3">
            <Button onClick={startScan} disabled={!isTauri() || !vol || (mode === "deep" && deepTypes.length === 0)}>
              <FileSearch aria-hidden />
              {scan ? t("Pindai lagi", "Scan again") : mode === "quick" ? t("Mulai Quick Scan", "Start Quick Scan") : t("Mulai Deep Scan", "Start Deep Scan")}
            </Button>
            {!isTauri() && <span className="text-sm text-muted-foreground">{t("Hanya tersedia di aplikasi Windows.", "Only available in the Windows app.")}</span>}
          </div>
        )}
        {phase === "idle" && sessions.length > 0 && (
          <div className="mt-4 flex flex-wrap items-center gap-3 border-t pt-4 text-sm">
            <label htmlFor="session-pick">{t("Atau buka hasil pemindaian tersimpan:", "Or open a saved scan:")}</label>
            <select id="session-pick" className="h-9 max-w-md rounded-md border bg-transparent px-2 dark:bg-input/30" value={sessionPick || sessions[0]}
              onChange={(e) => setSessionPick(e.target.value)}>
              {sessions.map((n) => <option key={n} value={n}>{n}</option>)}
            </select>
            <Button variant="outline" onClick={() => void openSession()}><FolderOpen aria-hidden />{t("Buka sesi", "Open session")}</Button>
          </div>
        )}
        {phase === "scanning" && progress && (
          <Running foundLabel={mode === "deep" || !includeExisting ? t("File terhapus ditemukan", "Deleted files found") : t("File ditemukan", "Files found")} progress={progress} paused={paused} startedAt={startedAt.current} onPause={togglePause} onStop={() => void invoke("cancel_scan")} />
        )}
        {error && (
          <p role="alert" className="mt-4 flex gap-2 text-sm text-crit">
            <AlertTriangle className="mt-0.5 size-4 shrink-0" aria-hidden />
            {error}
          </p>
        )}
      </section>

      {scan && (
        <section className="flex flex-col gap-4 rounded-xl border bg-card p-5">
          <div className="flex flex-wrap items-center justify-between gap-3">
            <h2 className="font-medium">{t("2. Pilih file", "2. Choose files")}</h2>
            {isTauri() && scan.files.length > 0 && (
              <Button variant="outline" size="sm" onClick={() => void saveSession()} disabled={phase !== "idle"}><Save aria-hidden />{t("Simpan sesi", "Save session")}</Button>
            )}
          </div>
          {savedSession && (
            <p className="text-sm">
              {t("Sesi tersimpan di", "Session saved to")} <span className="font-mono">{savedSession}</span>.{" "}
              {t("Buka lagi dari langkah 1 kapan saja, selama disk yang sama terhubung.", "Open it again from step 1 at any time while the same disk is connected.")}
            </p>
          )}
          {scan.cancelled && <p className="text-sm text-warn">{t("Pemindaian dihentikan. Daftar di bawah hanya dari bagian yang sudah dipindai.", "Scan stopped. The list below only covers the part that was scanned.")}</p>}
          {scan.badSectors > 0 && (
            <p className="text-sm text-crit">
              {scan.badSectors.toLocaleString(locale())}{" "}
              {t(
                "sektor tidak bisa dibaca. Sebagian file mungkin rusak; sebaiknya buat image disk ini sebelum memulihkan banyak file.",
                "sector(s) could not be read. Some files may be damaged; make an image of this disk before recovering many files.",
              )}
            </p>
          )}
          {shown.length === 0 ? (
            <p className="text-sm">
              {hiddenExisting > 0
                ? t(`Tidak ada file terhapus. ${hiddenExisting.toLocaleString(locale())} file yang ditemukan masih ada (tidak terhapus); centang "Tampilkan juga file yang tidak terhapus" untuk melihatnya.`, `No deleted files. ${hiddenExisting.toLocaleString(locale())} file(s) found still exist (not deleted); tick "Also show files that were not deleted" to see them.`)
                : scannedMode === "quick"
                ? t("Tidak ada file yang ditemukan di daftar file partisi ini. Coba Deep Scan.", "No files found in this partition's file list. Try Deep Scan.")
                : t("Tidak ada file yang dikenali di bagian yang dipindai.", "No recognizable files in the scanned area.")}
            </p>
          ) : (
            <>
              <div className="flex flex-wrap items-center gap-3">
                <Input className="max-w-sm" placeholder={t("Cari nama atau folder…", "Search name or folder…")} aria-label={t("Cari file", "Search files")} value={query} onChange={(e) => setQuery(e.target.value)} />
                <select className="h-9 rounded-md border bg-transparent px-2 text-sm dark:bg-input/30" aria-label={t("Jenis file", "File type")} value={typeFilter}
                  onChange={(e) => setTypeFilter(e.target.value)}>
                  <option value="all">{t("Semua jenis", "All types")} ({shown.length.toLocaleString(locale())})</option>
                  {types.map(({ kind, exts }) => [
                    <option key={kind} value={kind}>{kindLabel(kind)} ({exts.reduce((s, [, n]) => s + n, 0).toLocaleString(locale())})</option>,
                    ...exts.map(([e, n]) => (
                      <option key={`ext:${e}`} value={`ext:${e}`}>{"   "}{e ? `.${e}` : t("tanpa ekstensi", "no extension")} ({n.toLocaleString(locale())})</option>
                    )),
                  ])}
                </select>
                <label className="flex items-center gap-2 text-sm">
                  <input type="checkbox" className="accent-primary" checked={hideDupes} onChange={(e) => setHideDupes(e.target.checked)} />
                  {t("Sembunyikan duplikat", "Hide duplicates")}
                </label>
                <span className="text-sm text-muted-foreground">
                  {t(`${matches.length.toLocaleString(locale())} dari ${shown.length.toLocaleString(locale())} file`, `${matches.length.toLocaleString(locale())} of ${shown.length.toLocaleString(locale())} files`)}
                  {hiddenExisting > 0 && t(` · ${hiddenExisting.toLocaleString(locale())} file yang masih ada disembunyikan`, ` · ${hiddenExisting.toLocaleString(locale())} existing file(s) hidden`)}
                  {hiddenDupes > 0 && t(` · ${hiddenDupes.toLocaleString(locale())} duplikat disembunyikan`, ` · ${hiddenDupes.toLocaleString(locale())} duplicate(s) hidden`)}
                  {matches.length > MAX_ROWS && t(` · menampilkan ${MAX_ROWS} pertama, persempit dengan pencarian`, ` · showing the first ${MAX_ROWS}, narrow it down with search`)}
                </span>
              </div>
              <div className={cn("grid items-start gap-4", preview && "lg:grid-cols-[minmax(0,1fr)_minmax(0,24rem)]")}>
              <div className="max-h-[60vh] min-w-0 overflow-y-auto rounded-lg border">
                <Table>
                  <TableHeader>
                    <TableRow>
                      <TableHead className="w-10 pl-4">
                        <input type="checkbox" className="accent-primary" aria-label={t("Pilih semua file yang cocok", "Select all matching files")} checked={allMatchesPicked}
                          onChange={(e) => toggle(matches.map((f) => f.id), e.target.checked)} />
                      </TableHead>
                      <TableHead>{t("Nama", "Name")}</TableHead>
                      <TableHead>Folder</TableHead>
                      <TableHead className="text-right" aria-sort={sizeSort === "asc" ? "ascending" : sizeSort === "desc" ? "descending" : "none"}>
                        <button
                          type="button"
                          className="inline-flex items-center gap-1 rounded hover:text-foreground focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring"
                          onClick={() => setSizeSort(sizeSort === null ? "desc" : sizeSort === "desc" ? "asc" : null)}
                          title={t("Urutkan berdasarkan ukuran", "Sort by size")}
                        >
                          {t("Ukuran", "Size")}
                          {sizeSort === "desc" ? <ArrowDown className="size-3.5" aria-hidden /> : sizeSort === "asc" ? <ArrowUp className="size-3.5" aria-hidden /> : <ArrowUpDown className="size-3.5 opacity-50" aria-hidden />}
                        </button>
                      </TableHead>
                      {scannedMode === "quick" && <TableHead>{t("Diubah", "Modified")}</TableHead>}
                      {scannedMode === "quick" && <TableHead className="pr-4">{t("Peluang pulih", "Recovery chance")}</TableHead>}
                    </TableRow>
                  </TableHeader>
                  <TableBody>
                    {matches.slice(0, MAX_ROWS).map((f) => (
                      <FileRow key={f.id} f={f} deep={scannedMode === "deep"} checked={selected.has(f.id)} onChange={(on) => toggle([f.id], on)}
                        active={preview?.id === f.id} onPreview={() => setPreview(f)} />
                    ))}
                  </TableBody>
                </Table>
              </div>
              {preview && <FilePreview name={preview.name} size={preview.size} load={loadPreview} openVideo={openVideo} onClose={() => setPreview(null)} />}
              </div>
            </>
          )}
        </section>
      )}

      {scan && shown.length > 0 && (
        <section className="flex flex-col gap-4 rounded-xl border bg-card p-5">
          <h2 className="font-medium">{t("3. Simpan ke", "3. Save to")}</h2>
          <p className="text-sm text-muted-foreground">
            {t(
              "Folder tujuan harus berada di disk lain, supaya file yang dipulihkan tidak menimpa data yang masih ingin diselamatkan. File yang sudah ada di tujuan tidak akan ditimpa.",
              "The destination must be on another disk, so recovered files cannot overwrite data you still want back. Files already at the destination are never overwritten.",
            )}
          </p>
          <div className="flex flex-wrap items-start gap-3">
            <div className="flex min-w-72 flex-1 flex-col gap-1.5">
              <FolderInput placeholder={t("E:\\Hasil Pemulihan", "E:\\Recovered")} label={t("Folder tujuan", "Destination folder")} invalid={!!dest && !!destError}
                value={dest} onChange={setDest} disabled={phase !== "idle"} />
              {dest && destError && <p className="text-sm text-crit">{destError}</p>}
            </div>
            <Button onClick={startRecover} disabled={phase !== "idle" || !picked.length || !!destError}>
              <FolderDown aria-hidden />
              {t(`Pulihkan ${picked.length.toLocaleString(locale())} file`, `Recover ${picked.length.toLocaleString(locale())} file(s)`)} ({formatBytes(picked.reduce((s, f) => s + f.size, 0))})
            </Button>
          </div>
          {phase === "recovering" && progress && (
            <Running unit="files" foundLabel={t("File tersimpan", "Files saved")} progress={progress} paused={paused} startedAt={startedAt.current} onPause={togglePause} onStop={() => void invoke("cancel_scan")} />
          )}
          {recovered && <RecoverSummary o={recovered} dest={dest.trim()} />}
        </section>
      )}
    </div>
  );
}

function FileRow({ f, deep, checked, onChange, active, onPreview }: {
  f: FoundFile; deep: boolean; checked: boolean; onChange: (on: boolean) => void; active: boolean; onPreview: () => void;
}) {
  const c = chance(f.chance);
  return (
    <TableRow data-state={active ? "selected" : undefined}>
      <TableCell className="pl-4">
        <input type="checkbox" className="accent-primary" aria-label={t(`Pilih ${f.name}`, `Select ${f.name}`)} checked={checked} onChange={(e) => onChange(e.target.checked)} />
      </TableCell>
      <TableCell className="max-w-64 truncate" title={f.name}>
        <button type="button" className="max-w-full truncate text-left hover:underline focus-visible:underline focus-visible:outline-none" onClick={onPreview}
          aria-label={t(`Pratinjau ${f.name}`, `Preview ${f.name}`)}>
          {f.name}
        </button>
        {!f.deleted && <span className="ml-2 text-xs text-muted-foreground">{t("(tidak terhapus)", "(not deleted)")}</span>}
      </TableCell>
      <TableCell className="max-w-72 truncate text-muted-foreground" title={f.dir}>{f.dir.startsWith("?") ? t("Folder tidak diketahui", "Unknown folder") : `\\${f.dir.replaceAll("/", "\\")}`}</TableCell>
      <TableCell className="text-right font-mono">{formatBytes(f.size)}</TableCell>
      {!deep && (
        <>
          <TableCell className="whitespace-nowrap">{f.modified ? new Date(f.modified).toLocaleString(locale(), { dateStyle: "medium", timeStyle: "short" }) : "—"}</TableCell>
          <TableCell className="pr-4"><StatusBadge status={c.status} label={c.label} /></TableCell>
        </>
      )}
    </TableRow>
  );
}

function RecoverSummary({ o, dest }: { o: RecoverOutcome; dest: string }) {
  return (
    <div className="flex flex-col gap-2 text-sm">
      <p className="font-medium">{t(`${o.saved.toLocaleString(locale())} file tersimpan di ${dest}.`, `${o.saved.toLocaleString(locale())} file(s) saved to ${dest}.`)}</p>
      {o.cancelled && <p className="text-warn">{t("Pemulihan dihentikan sebelum semua file selesai.", "Recovery stopped before all files were done.")}</p>}
      {o.badSectors > 0 && <p className="text-crit">{t(`${o.badSectors.toLocaleString(locale())} sektor tidak terbaca dan diisi nol; file yang terkena mungkin tidak bisa dibuka.`, `${o.badSectors.toLocaleString(locale())} unreadable sector(s) were filled with zeros; affected files may not open.`)}</p>}
      {o.failed.length > 0 && (
        <details>
          <summary className="cursor-pointer text-crit">{t(`${o.failed.length} file gagal dipulihkan`, `${o.failed.length} file(s) could not be recovered`)}</summary>
          <ul className="mt-2 flex flex-col gap-1">
            {o.failed.map((f, i) => <li key={i}><span className="font-mono">{f.path}</span>: {f.reason}</li>)}
          </ul>
        </details>
      )}
    </div>
  );
}

function ModeOption({ checked, onChange, label, hint }: { checked: boolean; onChange: () => void; label: string; hint: string }) {
  return (
    <label className="flex cursor-pointer gap-3 rounded-lg border p-3 has-[:checked]:border-primary has-[:focus-visible]:ring-2 has-[:focus-visible]:ring-ring">
      <input type="radio" name="scan-mode" className="mt-1 accent-primary" checked={checked} onChange={onChange} />
      <span>
        <span className="font-medium">{label}</span>
        <span className="block text-muted-foreground">{hint}</span>
      </span>
    </label>
  );
}
